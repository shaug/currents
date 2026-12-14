//! Review dispositions (C09): the record that sets one on its targets, the
//! record that governs each target, and the paged review inbox, which lists
//! the governing records and the live legs no record names, and narrows
//! them by the filter's leg tests.
use crate::activity_predicate::civil_date;
use crate::dependencies::{current_index, live};
use crate::organization::{OrganizationEngine, ResolvedFieldV1};
use crate::paging::{Listing, Pager};
use crate::position::aliases;
use currents_types::{
    amount::Amount,
    errors::EngineError,
    ids::{AccountId, ComponentId, OrganizationId, RecordId, ReviewId, UnitId},
    ledger::FinancialLegV1,
    organization::{OrganizationFieldV1, OrganizationValueV1},
    queries::{ReviewFilterV1, ReviewItemV1, ReviewResponseV1, UnreviewedActivityV1},
    records::{AuthoritativeRecordV1, ReviewDisposition, ReviewRecordV1},
    requests::ReviewDispositionV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{DateBasis, ReadBasis},
    walk::{Walk, Walker},
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// The most targets one review record names.
const MAX_TARGETS: usize = 1_000;
/// The longest reason, in bytes.
const MAX_REASON: usize = 1_024;
/// A review page ends before its records' targets pass this many in total.
const PAGE_TARGETS: usize = 1_000;
/// The most days between the effective dates of two suspected duplicates.
const DUPLICATE_DAYS: u32 = 3;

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
        governing_of(state, state.records().of::<ReviewRecordV1>())
    }

    /// One page of the inbox items `filter` selects, at `basis`, which must
    /// be `state`'s commit. A governing record is listed whole and sorts by
    /// the smallest target it governs; a live leg that no record names is
    /// listed as unreviewed activity and sorts by its ID. On a tie, records
    /// come first, in review ID order. A target passes the filter when
    /// `targets` and `dispositions` select it and, when the filter sets a
    /// leg test, it is a live leg that passes every test it sets.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        filter: &ReviewFilterV1,
    ) -> Result<ReviewResponseV1, EngineError> {
        Self::query_visible(state, basis, filter, None)
    }

    /// `query` as if the household held only the accounts `visible` holds,
    /// when it is given: it lists the live legs on those accounts, and a
    /// review record with a target on another account reads as one that
    /// does not exist.
    pub fn query_visible(
        state: &DomainState,
        basis: &ReadBasis,
        filter: &ReviewFilterV1,
        visible: Option<&BTreeSet<AccountId>>,
    ) -> Result<ReviewResponseV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(crate::dependencies::stale());
        }
        if filter.min_amount.is_some_and(|min| min.coefficient() <= 0) {
            return Err(EngineError::refused("min_amount"));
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
        let reversed = &current_index(state)?.reversed;
        let legs: Vec<&FinancialLegV1> = state
            .records()
            .of::<FinancialLegV1>()
            .filter(|leg| visible.is_none_or(|visible| visible.contains(&leg.account_id)))
            .filter(|leg| live(state, reversed, leg))
            .collect();
        let passing = passing(state, &legs, filter)?;
        let targets: BTreeSet<_> = filter.targets.iter().collect();
        let selected = |target: &RecordId, disposition: ReviewDisposition| {
            (targets.is_empty() || targets.contains(target))
                && (filter.dispositions.is_empty() || filter.dispositions.contains(&disposition))
                && passing.as_ref().is_none_or(|p| p.contains(target))
        };
        // Each governing record's smallest governed target, and whether
        // it governs a selected target. Targets arrive in ID order.
        let reviews = state.records().of::<ReviewRecordV1>();
        let governing = governing_of(
            state,
            reviews.filter(|review| {
                visible.is_none_or(|visible| {
                    (review.targets.iter()).all(|target| !hidden(state, visible, *target))
                })
            }),
        );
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
        let unreviewed = legs
            .iter()
            .filter(|leg| {
                let target = RecordId::from(leg.id);
                !governing.contains_key(&target) && selected(&target, ReviewDisposition::Unreviewed)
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

/// The review record of `reviews` that governs each target they review: the
/// latest commit's record that names it.
fn governing_of<'s>(
    state: &DomainState,
    reviews: impl Iterator<Item = &'s ReviewRecordV1>,
) -> BTreeMap<RecordId, &'s ReviewRecordV1> {
    let mut governing = BTreeMap::new();
    for review in reviews {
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

/// Whether record `id` is on an account outside `visible`: it names such
/// an account, or it or a record it names is a leg or component on one, or
/// an observation that a leg on one allocates or an alias of a component on
/// one binds.
fn hidden(state: &DomainState, visible: &BTreeSet<AccountId>, id: RecordId) -> bool {
    let records = state.records();
    let Some(record) = records.get(&id) else {
        return false;
    };
    let mut named = Named::default();
    record.walk(&mut named);
    let outside = |account: &AccountId| !visible.contains(account);
    let on_outside = |component: &ComponentId| {
        records
            .find(*component)
            .is_some_and(|c| outside(&c.account_id))
    };
    named.accounts.iter().any(outside)
        || named.records.iter().any(|id| match records.get(id) {
            Some(AuthoritativeRecordV1::FinancialLeg(leg)) => outside(&leg.account_id),
            Some(AuthoritativeRecordV1::AccountComponent(c)) => outside(&c.account_id),
            Some(AuthoritativeRecordV1::ObservationVersion(o)) => {
                records.allocating(o.id).any(|leg| outside(&leg.account_id))
                    || aliases(state, None).into_iter().any(|(alias, component)| {
                        on_outside(&component)
                            && alias.source == o.source
                            && o.original_ids.contains(&alias.original_id)
                    })
            }
            _ => false,
        })
}

/// The accounts and records a walk reaches.
#[derive(Default)]
struct Named {
    accounts: BTreeSet<AccountId>,
    records: BTreeSet<RecordId>,
}

impl Walker for Named {
    fn account(&mut self, id: AccountId) {
        self.accounts.insert(id);
    }
    fn amount(&mut self, _: &Amount) {}
    fn basis(&mut self, _: &ReadBasis) {}
    fn record(&mut self, id: RecordId, _: Option<&'static str>) {
        self.records.insert(id);
    }
    fn unit(&mut self, _: UnitId) {}
}

/// An inbox item's sort key: its target, whether it is unreviewed activity,
/// and a record's review ID.
type Key = (RecordId, bool, Option<ReviewId>);

/// The live legs among `legs` that pass every leg test `filter` sets, or
/// `None` when it sets none.
fn passing(
    state: &DomainState,
    legs: &[&FinancialLegV1],
    filter: &ReviewFilterV1,
) -> Result<Option<BTreeSet<RecordId>>, EngineError> {
    let mut tests = Vec::new();
    if filter.new_counterparty {
        tests.push(first_of_party(state, legs)?);
    }
    if let Some(min) = &filter.min_amount {
        let large = legs
            .iter()
            .filter(|leg| leg.movement.unit_id() == min.unit_id() && at_least(&leg.movement, min));
        tests.push(large.map(|leg| leg.id.into()).collect());
    }
    if filter.suspected_duplicate {
        tests.push(duplicates(legs));
    }
    Ok(tests
        .into_iter()
        .reduce(|all, next| all.intersection(&next).copied().collect()))
}

/// Whether the absolute value of `movement` is at least `threshold`, a
/// positive amount in the same unit.
fn at_least(movement: &Amount, threshold: &Amount) -> bool {
    let scale = movement.scale().max(threshold.scale());
    // One amount is already at `scale`, so only the other can overflow, and
    // an amount that `i128` cannot hold at `scale` is the larger.
    match (
        movement.coefficient_at(scale),
        threshold.coefficient_at(scale),
    ) {
        (Ok(movement), Ok(threshold)) => movement.unsigned_abs() >= threshold.unsigned_abs(),
        (movement, _) => movement.is_err(),
    }
}

/// The legs among `legs` with a new counterparty: for each party, the leg
/// that resolves to it with the earliest civil effective date, the smaller
/// leg ID breaking a tie. A leg whose party is unknown, in conflict or
/// text, or whose effective date is not a civil date, takes no part.
fn first_of_party(
    state: &DomainState,
    legs: &[&FinancialLegV1],
) -> Result<BTreeSet<RecordId>, EngineError> {
    let resolver = OrganizationEngine::resolver(state);
    let mut first = BTreeMap::<OrganizationId, (_, _)>::new();
    for leg in legs {
        let Some(day) = civil_date(DateBasis::Effective, &leg.effective, &leg.posting) else {
            continue;
        };
        let party = OrganizationEngine::resolve(&resolver, leg.id, OrganizationFieldV1::Party)?;
        if let ResolvedFieldV1::Known {
            value: OrganizationValueV1::Reference(party),
            ..
        } = party
        {
            let earliest = first.entry(party).or_insert((day, leg.id));
            *earliest = (*earliest).min((day, leg.id));
        }
    }
    Ok(first.into_values().map(|(_, leg)| leg.into()).collect())
}

/// The legs among `legs` that look like duplicates: each shares its account
/// and exact movement with a leg of another event whose civil effective
/// date is at most `DUPLICATE_DAYS` from its own. A leg whose effective
/// date is not a civil date takes no part.
fn duplicates(legs: &[&FinancialLegV1]) -> BTreeSet<RecordId> {
    // Amounts carry no trailing zeros, so equal amounts have equal parts.
    let mut groups = BTreeMap::<(AccountId, UnitId, i128, u8), Vec<_>>::new();
    for leg in legs {
        if let Some(day) = civil_date(DateBasis::Effective, &leg.effective, &leg.posting) {
            let m = &leg.movement;
            let key = (leg.account_id, m.unit_id(), m.coefficient(), m.scale());
            groups.entry(key).or_default().push((day, *leg));
        }
    }
    let mut found = BTreeSet::new();
    for group in groups.values_mut() {
        group.sort_by_key(|(day, leg)| (*day, leg.id));
        for (i, (day, leg)) in group.iter().enumerate() {
            let later = group.iter().skip(i.saturating_add(1));
            let near = later.take_while(|(other, _)| {
                other.to_julian_day().abs_diff(day.to_julian_day()) <= DUPLICATE_DAYS
            });
            for (_, other) in near.filter(|(_, other)| other.event_id != leg.event_id) {
                found.insert(leg.id.into());
                found.insert(other.id.into());
            }
        }
    }
    found
}
