//! Review dispositions (C09): the record that sets one on its targets, the
//! record that governs each target, and the paged review inbox, which lists
//! the governing records and the live legs no record names.
use crate::dependencies::{current_index, live};
use crate::paging::{Listing, Pager};
use currents_types::{
    errors::EngineError,
    ids::{RecordId, ReviewId},
    ledger::FinancialLegV1,
    queries::{ReviewFilterV1, ReviewItemV1, ReviewResponseV1, UnreviewedActivityV1},
    records::{AuthoritativeRecordV1, ReviewDisposition, ReviewRecordV1},
    requests::ReviewDispositionV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::ReadBasis,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// The most targets one review record names.
const MAX_TARGETS: usize = 1_000;
/// The longest reason, in bytes.
const MAX_REASON: usize = 1_024;
/// A review page ends before its records' targets pass this many in total.
const PAGE_TARGETS: usize = 1_000;

pub struct ReviewEngine;

impl ReviewEngine {
    /// The plan that records review `id` with the request's targets,
    /// disposition and reason. It changes no accounting and invalidates
    /// nothing. Each target must name a record other than the dataset's
    /// own, once.
    pub fn set(
        state: &DomainState,
        id: ReviewId,
        request: &ReviewDispositionV1,
    ) -> Result<DecisionPlan, EngineError> {
        let targets = &request.targets;
        if targets.is_empty() || targets.len() > MAX_TARGETS {
            return Err(EngineError::refused("targets"));
        }
        let mut seen = BTreeSet::new();
        for target in targets {
            let record = state.records().get(target);
            if !seen.insert(target)
                || record.is_none_or(|r| matches!(r, AuthoritativeRecordV1::Dataset(_)))
            {
                return Err(EngineError::refused("targets").naming(*target));
            }
        }
        if request.reason.len() > MAX_REASON {
            return Err(EngineError::refused("reason"));
        }
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::Review(ReviewRecordV1 {
                id,
                targets: targets.clone(),
                disposition: request.disposition,
                reason: request.reason.clone(),
            })],
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Set a review disposition".into(),
            }),
        })
    }

    /// The review record that governs each reviewed target at `state`: the
    /// latest commit's record that names it. One commit holds at most one
    /// record per target.
    pub fn governing(state: &DomainState) -> BTreeMap<RecordId, &ReviewRecordV1> {
        let mut governing = BTreeMap::new();
        for review in state.records().of::<ReviewRecordV1>() {
            let commit = state.first_commit(review.id);
            for target in &review.targets {
                let latest = governing.entry(*target).or_insert((commit, review));
                if commit > latest.0 {
                    *latest = (commit, review);
                }
            }
        }
        governing
            .into_iter()
            .map(|(target, (_, review))| (target, review))
            .collect()
    }

    /// One page of the inbox items `filter` selects, at `basis`, which must
    /// be `state`'s commit. A governing record is listed whole and sorts by
    /// the smallest target it governs; a live leg that no record names is
    /// listed as unreviewed activity and sorts by its ID. On a tie, records
    /// come first, in review ID order.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        filter: &ReviewFilterV1,
    ) -> Result<ReviewResponseV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(crate::dependencies::stale());
        }
        let unpaged = ReviewFilterV1 {
            page_cursor: None,
            ..filter.clone()
        };
        let pager = Pager::new(Listing::Review, basis, &json!(unpaged))?;
        let after: Option<Key> = pager
            .after(filter.page_cursor.as_deref())?
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| EngineError::refused("page_cursor"))?;
        let targets: BTreeSet<_> = filter.targets.iter().collect();
        let selected = |target: &RecordId, disposition: ReviewDisposition| {
            (targets.is_empty() || targets.contains(target))
                && (filter.dispositions.is_empty() || filter.dispositions.contains(&disposition))
        };
        // Each governing record's smallest governed target, and whether
        // it governs a selected target. Targets arrive in ID order.
        let governing = Self::governing(state);
        let mut records: BTreeMap<ReviewId, (RecordId, &ReviewRecordV1, bool)> = BTreeMap::new();
        for (target, review) in &governing {
            let entry = records.entry(review.id).or_insert((*target, review, false));
            entry.2 |= selected(target, review.disposition);
        }
        let recorded = records
            .into_values()
            .filter(|(_, _, selected)| *selected)
            .map(|(smallest, review, _)| {
                let key = (smallest, false, Some(review.id));
                (key, ReviewItemV1::Recorded(review.clone()))
            });
        let reversed = &current_index(state)?.reversed;
        let unreviewed = state
            .records()
            .of::<FinancialLegV1>()
            .filter(|leg| {
                let target = RecordId::from(leg.id);
                !governing.contains_key(&target)
                    && selected(&target, ReviewDisposition::Unreviewed)
                    && live(state, reversed, leg)
            })
            .map(|leg| {
                let key = (leg.id.into(), true, None);
                let item = UnreviewedActivityV1 {
                    leg: leg.id,
                    account: leg.account_id,
                    amount: leg.movement,
                    effective: leg.effective.clone(),
                    posting: leg.posting.clone(),
                };
                (key, ReviewItemV1::Unreviewed(item))
            });
        let mut items: Vec<(Key, ReviewItemV1)> = recorded
            .chain(unreviewed)
            .filter(|(key, _)| after.is_none_or(|after| *key > after))
            .collect();
        items.sort_by_key(|(key, _)| *key);
        let mut listed = 0;
        let (page, next_cursor) = pager.page(
            items,
            |(key, _)| json!(key),
            |(_, item)| serde_json::to_vec(item).map_or(usize::MAX, |bytes| bytes.len()),
            |(_, item)| {
                let count = match item {
                    ReviewItemV1::Recorded(review) => review.targets.len(),
                    ReviewItemV1::Unreviewed(_) => 1,
                };
                listed = count.saturating_add(listed);
                listed <= PAGE_TARGETS
            },
        )?;
        Ok(ReviewResponseV1 {
            items: page.into_iter().map(|(_, item)| item).collect(),
            next_cursor,
        })
    }
}

/// An inbox item's sort key: its target, whether it is unreviewed activity,
/// and a record's review ID.
type Key = (RecordId, bool, Option<ReviewId>);
