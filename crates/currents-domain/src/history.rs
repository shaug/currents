//! The history register (C09): the live legs that pass an account, party,
//! category, tag and date filter, in stable pages, with an unknown-date
//! bucket and the accounts whose range the household's sources do not
//! cover.
use crate::activity_predicate::civil_date;
use crate::dependencies::{self, ClaimScope, covered, current_index, live};
use crate::organization::{ResolvedFieldV1, Resolver, descendants};
use crate::paging::{Listing, PAGE_ITEMS, Pager};
use currents_types::{
    amount::Amount,
    errors::EngineError,
    ids::{AccountId, LegId, OrganizationId, RecordId},
    ledger::{AccountComponentV1, FinancialLegV1},
    organization::{OrganizationFieldV1, OrganizationKindV1, OrganizationValueV1},
    queries::{
        HistoryFilterV1, HistoryItemV1, HistoryResponseV1, IncompleteBucketV1, MissingInputV1,
    },
    reconciliation::ReconciliationKindV1,
    state::DomainState,
    time::{Date, DateScope, ReadBasis, SourceValue},
};
use serde_json::json;
use std::collections::BTreeSet;

/// A leg's place in the register: dated legs by civil date, then unknown-date
/// legs, each group in leg ID order.
type Key = (bool, Option<Date>, LegId);

pub struct HistoryEngine;

impl HistoryEngine {
    /// One page of the live legs `filter` selects at `basis`, which must be
    /// the state's commit. A leg passes when every filter field passes; an
    /// empty list passes every leg. A leg with no civil date on the filter's
    /// basis goes to the unknown-date bucket. The first page lists each
    /// filtered account, or every account, whose range no source covers.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        filter: &HistoryFilterV1,
    ) -> Result<HistoryResponseV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(dependencies::stale());
        }
        let records = state.records();
        let catalog: BTreeSet<AccountId> = records
            .of::<AccountComponentV1>()
            .map(|c| c.account_id)
            .collect();
        // An account ID is not a record ID, so the refusal names its UUID.
        for account in &filter.accounts {
            if !catalog.contains(account) {
                let refused = EngineError::refused("accounts");
                return Err(match RecordId::new(account.uuid()) {
                    Some(id) => refused.naming(id),
                    None => refused,
                });
            }
        }
        let parties = definitions(state, "parties", &filter.parties)?;
        let categories = definitions(state, "categories", &filter.categories)?;
        let tags = definitions(state, "tags", &filter.tags)?;
        let unpaged = HistoryFilterV1 {
            page_cursor: None,
            ..filter.clone()
        };
        let pager = Pager::new(Listing::Legs, basis, &json!(unpaged))?;
        let after: Option<Key> = pager
            .after(filter.page_cursor.as_deref())?
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| EngineError::refused("page_cursor"))?;

        let reversed = &current_index(state)?.reversed;
        let accounts: BTreeSet<AccountId> = filter.accounts.iter().copied().collect();
        let candidates: Vec<&FinancialLegV1> = if accounts.is_empty() {
            records.of::<FinancialLegV1>().collect()
        } else {
            accounts.iter().flat_map(|a| records.legs_on(*a)).collect()
        };
        let resolver = Resolver::new(records.into());
        let dates = &filter.dates;
        let mut selected = Vec::new();
        for leg in candidates {
            if !live(state, reversed, leg) {
                continue;
            }
            let day = civil_date(dates.basis, &leg.effective, &leg.posting);
            if day.is_some_and(|day| !inside(dates, day)) {
                continue;
            }
            let Some(amount) = passes(&resolver, leg, &parties, &categories, &tags)? else {
                continue;
            };
            let key: Key = (day.is_none(), day, leg.id);
            if after.is_none_or(|after| key > after) {
                selected.push((key, leg, amount));
            }
        }
        selected.sort_by_key(|(key, ..)| *key);
        // A page holds at most `PAGE_ITEMS` legs; one more shows whether
        // another page follows.
        selected.truncate(PAGE_ITEMS + 1);
        let items = selected
            .into_iter()
            .map(|(key, leg, amount)| Ok((key, item(&resolver, leg, amount)?)))
            .collect::<Result<Vec<_>, EngineError>>()?;
        let (page, next_cursor) = pager.page(
            items,
            |(key, _)| json!(key),
            |(_, item)| serde_json::to_vec(item).map_or(usize::MAX, |bytes| bytes.len()),
            |_| true,
        )?;
        let (unknown, dated): (Vec<_>, Vec<_>) = page.into_iter().partition(|((u, ..), _)| *u);

        let mut incomplete_buckets = Vec::new();
        if filter.page_cursor.is_none() {
            let checked = if accounts.is_empty() {
                &catalog
            } else {
                &accounts
            };
            for &account in checked {
                if !source_covered(state, account, dates)? {
                    incomplete_buckets.push(IncompleteBucketV1 {
                        accounts: vec![account],
                        scope: dates.clone(),
                        missing_inputs: vec![MissingInputV1::IncompleteCoverage],
                    });
                }
            }
        }
        Ok(HistoryResponseV1 {
            basis: basis.clone(),
            items: dated.into_iter().map(|(_, item)| item).collect(),
            unknown_date_bucket: unknown.into_iter().map(|(_, item)| item).collect(),
            incomplete_buckets,
            next_cursor,
        })
    }
}

/// Every definition at or beneath the first versions `ids` names, which
/// must be of the kind `field` filters: parties name no children. A
/// definition of another kind, or not a first version, is refused naming
/// `field` and the ID.
fn definitions(
    state: &DomainState,
    field: &'static str,
    ids: &[OrganizationId],
) -> Result<BTreeSet<OrganizationId>, EngineError> {
    let records = state.records();
    let mut under = BTreeSet::new();
    for &id in ids {
        let kind = records
            .find(id)
            .filter(|o| o.revision.prior.is_none())
            .map(|o| &o.kind);
        match (field, kind) {
            ("parties", Some(OrganizationKindV1::Party)) => {
                under.insert(id);
            }
            ("categories", Some(OrganizationKindV1::Category { .. }))
            | ("tags", Some(OrganizationKindV1::Tag { .. })) => {
                under.extend(descendants(records, id));
            }
            _ => return Err(EngineError::refused(field).naming(id)),
        }
    }
    Ok(under)
}

/// `day` falls inside `dates`, whose absent bounds are open.
fn inside(dates: &DateScope, day: Date) -> bool {
    dates.start.is_none_or(|start| start <= day) && dates.end.is_none_or(|end| day <= end)
}

/// The amount `leg` lists when its party, category and tags pass, or none.
/// Its movement, except that under a category filter a split lists the
/// exact sum of its portions under the named categories.
fn passes(
    resolver: &Resolver<'_>,
    leg: &FinancialLegV1,
    parties: &BTreeSet<OrganizationId>,
    categories: &BTreeSet<OrganizationId>,
    tags: &BTreeSet<OrganizationId>,
) -> Result<Option<Amount>, EngineError> {
    let reference = |resolved: &ResolvedFieldV1, under: &BTreeSet<OrganizationId>| {
        matches!(resolved, ResolvedFieldV1::Known {
            value: OrganizationValueV1::Reference(value), ..
        } if under.contains(value))
    };
    if !parties.is_empty()
        && !reference(
            &resolver.resolve(leg.id, OrganizationFieldV1::Party)?,
            parties,
        )
    {
        return Ok(None);
    }
    let mut amount = leg.movement;
    if !categories.is_empty() {
        let resolved = resolver.resolve(leg.id, OrganizationFieldV1::Category)?;
        if let ResolvedFieldV1::Split { portions, .. } = &resolved {
            let mut sum = None;
            for portion in portions.iter().filter(|p| categories.contains(&p.category)) {
                sum = Some(match sum {
                    None => portion.amount,
                    Some(sum) => portion.amount.checked_add(&sum, "portions")?,
                });
            }
            let Some(sum) = sum else {
                return Ok(None);
            };
            amount = sum;
        } else if !reference(&resolved, categories) {
            return Ok(None);
        }
    }
    if !tags.is_empty() {
        let tagged = match resolver.resolve(leg.id, OrganizationFieldV1::Tag)? {
            ResolvedFieldV1::Tags { tags: held, .. } => held.iter().any(|t| tags.contains(t)),
            _ => false,
        };
        if !tagged {
            return Ok(None);
        }
    }
    Ok(Some(amount))
}

/// The register's item for `leg` listing `amount`: the records behind its
/// resolved party, category and tags, sorted, and the observation versions
/// its allocations name, as recorded, in allocation order.
fn item(
    resolver: &Resolver<'_>,
    leg: &FinancialLegV1,
    amount: Amount,
) -> Result<HistoryItemV1, EngineError> {
    let mut organization = BTreeSet::new();
    for field in [
        OrganizationFieldV1::Party,
        OrganizationFieldV1::Category,
        OrganizationFieldV1::Tag,
    ] {
        match resolver.resolve(leg.id, field)? {
            ResolvedFieldV1::Known { sources, .. }
            | ResolvedFieldV1::Conflict { sources, .. }
            | ResolvedFieldV1::Tags { sources, .. }
            | ResolvedFieldV1::Split { sources, .. } => organization.extend(sources),
            ResolvedFieldV1::Unknown => {}
        }
    }
    Ok(HistoryItemV1 {
        leg: leg.id,
        account: leg.account_id,
        amount: SourceValue::Known(amount),
        effective: leg.effective.clone(),
        posting: leg.posting.clone(),
        organization: organization.into_iter().collect(),
        evidence: leg
            .allocations
            .iter()
            .map(|a| RecordId::from(a.observation))
            .collect(),
    })
}

/// Whether the sources in `account`'s current catalog aliases cover `dates`:
/// both bounds are present, and a receipt from one of them reports the whole
/// range complete on its basis and no later receipt contradicts it, as C09's
/// `IncompleteInterval` rule decides for an Activity claim.
fn source_covered(
    state: &DomainState,
    account: AccountId,
    dates: &DateScope,
) -> Result<bool, EngineError> {
    let (Some(start), Some(end)) = (dates.start, dates.end) else {
        return Ok(false);
    };
    let catalog = dependencies::catalog(state, account)?;
    let sources: BTreeSet<_> = catalog.aliases.iter().map(|a| &a.source).collect();
    let receipts: Vec<RecordId> = sources
        .into_iter()
        .flat_map(|source| state.records().receipts_from(source))
        .map(|receipt| receipt.id.into())
        .collect();
    let scope = ClaimScope {
        kind: ReconciliationKindV1::Activity,
        account,
        start: Some(start),
        end,
        basis: dates.basis,
        evidence: &receipts,
    };
    Ok(covered(state, &scope))
}
