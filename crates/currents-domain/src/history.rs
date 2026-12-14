//! The history query (C09): the register of live legs that pass an
//! account, party, category, tag and date filter, in stable pages, with an
//! unknown-date bucket and the accounts whose range the household's sources
//! do not cover; or the balances, manual observations or ownership effects
//! of named components that the position response only counts.
use crate::activity_predicate::civil_date;
use crate::audit_trail::AuditTrail;
use crate::dependencies::{self, ClaimScope, covered, current_index, live};
use crate::organization::{ResolvedFieldV1, Resolver, descendants, matched};
use crate::paging::{Listing, PAGE_ITEMS, Pager};
use crate::position::{self, PositionEngine};
use currents_types::{
    amount::Amount,
    errors::EngineError,
    ids::{AccountId, AssociationId, ComponentId, LegId, ManualObservationId, ObservationId},
    ids::{OrganizationId, RecordId},
    ledger::{AccountComponentV1, FinancialLegV1},
    organization::{OrganizationFieldV1, OrganizationKindV1, OrganizationValueV1},
    queries::{
        HistoryFilterV1, HistoryItemV1, HistoryListingV1, HistoryResponseV1, IncompleteBucketV1,
        MissingInputV1,
    },
    reconciliation::ReconciliationKindV1,
    state::DomainState,
    time::{Date, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use std::collections::BTreeSet;

/// A leg's place in the register: dated legs by civil date, then unknown-date
/// legs, each group in leg ID order.
type Key = (bool, Option<Date>, LegId);

pub struct HistoryEngine;

impl HistoryEngine {
    /// One page of what `filter.listing` lists at `basis`, which must be the
    /// state's commit. `components` filters the evidence listings and
    /// `accounts`, `parties`, `categories` and `tags` filter the legs; a
    /// listing refuses a nonempty filter field it does not read.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        filter: &HistoryFilterV1,
    ) -> Result<HistoryResponseV1, EngineError> {
        Self::query_traced(state, basis, filter, None, None)
    }

    /// `query` for a prefix that `trail`, when given, describes, as
    /// `PositionEngine::query_traced` reads it. `visible`, when given, holds
    /// the only accounts the household holds: the `Legs` listing reads them
    /// as `catalog` reads them, and the other listings read their
    /// components as `PositionEngine::query_visible` reads them.
    pub fn query_traced(
        state: &DomainState,
        basis: &ReadBasis,
        filter: &HistoryFilterV1,
        visible: Option<&BTreeSet<AccountId>>,
        trail: Option<&AuditTrail>,
    ) -> Result<HistoryResponseV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(dependencies::stale());
        }
        if filter.listing == HistoryListingV1::Legs {
            if !filter.components.is_empty() {
                return Err(EngineError::refused("components"));
            }
            return Self::legs(state, basis, filter, visible);
        }
        let unread = [
            ("accounts", filter.accounts.is_empty()),
            ("parties", filter.parties.is_empty()),
            ("categories", filter.categories.is_empty()),
            ("tags", filter.tags.is_empty()),
        ];
        if let Some((field, _)) = unread.into_iter().find(|(_, empty)| !empty) {
            return Err(EngineError::refused(field));
        }
        let records = state.records();
        let shown = |c: &AccountComponentV1| visible.is_none_or(|v| v.contains(&c.account_id));
        for &id in &filter.components {
            if records.find(id).is_none_or(|c| !shown(c)) {
                return Err(EngineError::refused("components").naming(id));
            }
        }
        let named: BTreeSet<ComponentId> = if filter.components.is_empty() {
            let components = records.of::<AccountComponentV1>();
            components.filter(|c| shown(c)).map(|c| c.id).collect()
        } else {
            filter.components.iter().copied().collect()
        };
        let unpaged = HistoryFilterV1 {
            page_cursor: None,
            ..filter.clone()
        };
        let cursor = filter.page_cursor.as_deref();
        let dates = &filter.dates;
        let mut page = HistoryResponseV1 {
            basis: basis.clone(),
            items: vec![],
            unknown_date_bucket: vec![],
            incomplete_buckets: vec![],
            balances: vec![],
            manual_observations: vec![],
            ownership_effects: vec![],
            next_cursor: None,
        };
        match filter.listing {
            HistoryListingV1::Legs => {}
            HistoryListingV1::Balances => {
                // Component, then known dates before unknown ones, then ID.
                // A facet's place among its component's balances keeps two
                // facets of one version apart.
                type Key = (ComponentId, bool, Option<Date>, ObservationId, usize);
                let mut found: Vec<(Key, _)> = Vec::new();
                for (balance, place) in position::bound_balances(state, &named, visible)? {
                    let day = match balance.as_of {
                        TemporalValue::Date { civil, .. } => Some(civil),
                        _ => None,
                    };
                    if day.is_none_or(|day| inside(dates, day)) {
                        let key = (balance.component, day.is_none(), day, balance.id, place);
                        found.push((key, balance));
                    }
                }
                let pager = Pager::new(Listing::Balances, basis, &json!(unpaged))?;
                (page.balances, page.next_cursor) = paged(&pager, cursor, found)?;
            }
            HistoryListingV1::ManualObservations => {
                type Key = (ComponentId, Date, ManualObservationId);
                let found: Vec<(Key, _)> =
                    position::current_observations(state, &named, dates.end)?
                        .into_iter()
                        .filter(|(_, day)| inside(dates, *day))
                        .map(|(observation, day)| {
                            ((observation.component, day, observation.id), observation)
                        })
                        .collect();
                let pager = Pager::new(Listing::ManualObservations, basis, &json!(unpaged))?;
                (page.manual_observations, page.next_cursor) = paged(&pager, cursor, found)?;
            }
            HistoryListingV1::OwnershipEffects => {
                let Some(day) = dates.end else {
                    return Err(EngineError::refused("dates"));
                };
                type Key = (ComponentId, AssociationId, LegId, LegId);
                let found: Vec<(Key, _)> =
                    PositionEngine::transfer_pairs(state, basis, day, visible, trail)?
                        .into_iter()
                        .filter(|p| {
                            named.contains(&p.effect.sending) || named.contains(&p.effect.receiving)
                        })
                        .map(|p| {
                            (
                                (p.effect.sending, p.effect.association, p.sent, p.received),
                                p.effect,
                            )
                        })
                        .collect();
                let pager = Pager::new(Listing::OwnershipEffects, basis, &json!(unpaged))?;
                (page.ownership_effects, page.next_cursor) = paged(&pager, cursor, found)?;
            }
        }
        Ok(page)
    }

    /// One page of the live legs `filter` selects at `basis`. A leg passes
    /// when every filter field passes; an empty list passes every leg. A leg
    /// with no civil date on the filter's basis goes to the unknown-date
    /// bucket. The first page lists each filtered account, or every account,
    /// whose range no source covers. With `visible`, an empty account list
    /// passes the legs on the visible accounts only.
    fn legs(
        state: &DomainState,
        basis: &ReadBasis,
        filter: &HistoryFilterV1,
        visible: Option<&BTreeSet<AccountId>>,
    ) -> Result<HistoryResponseV1, EngineError> {
        let records = state.records();
        let catalog = catalog(state, visible, &filter.accounts)?;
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
        let candidates: Vec<&FinancialLegV1> = match (accounts.is_empty(), visible) {
            (true, None) => records.of::<FinancialLegV1>().collect(),
            (true, Some(_)) => catalog.iter().flat_map(|a| records.legs_on(*a)).collect(),
            (false, _) => accounts.iter().flat_map(|a| records.legs_on(*a)).collect(),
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
            balances: vec![],
            manual_observations: vec![],
            ownership_effects: vec![],
            next_cursor,
        })
    }
}

/// Every account the catalog names, or only those `visible` holds when it
/// is given. An account in `named` outside that set is refused naming
/// `accounts` and the account's UUID, since an account ID is not a record
/// ID, so a hidden account reads as one that does not exist.
pub(crate) fn catalog(
    state: &DomainState,
    visible: Option<&BTreeSet<AccountId>>,
    named: &[AccountId],
) -> Result<BTreeSet<AccountId>, EngineError> {
    let catalog: BTreeSet<AccountId> = state
        .records()
        .of::<AccountComponentV1>()
        .map(|c| c.account_id)
        .filter(|account| visible.is_none_or(|visible| visible.contains(account)))
        .collect();
    for account in named {
        if !catalog.contains(account) {
            let refused = EngineError::refused("accounts");
            return Err(match RecordId::new(account.uuid()) {
                Some(id) => refused.naming(id),
                None => refused,
            });
        }
    }
    Ok(catalog)
}

/// One page of `found` after the item `cursor` records, sorted by key, and
/// the cursor of the next page.
pub(crate) fn paged<K: Ord + Serialize + DeserializeOwned, T: Serialize>(
    pager: &Pager,
    cursor: Option<&str>,
    mut found: Vec<(K, T)>,
) -> Result<(Vec<T>, Option<String>), EngineError> {
    let after: Option<K> = pager
        .after(cursor)?
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| EngineError::refused("page_cursor"))?;
    found.retain(|(key, _)| after.as_ref().is_none_or(|after| key > after));
    found.sort_by(|(a, _), (b, _)| a.cmp(b));
    let (page, next) = pager.page(
        found,
        |(key, _)| json!(key),
        |(_, item)| serde_json::to_vec(item).map_or(usize::MAX, |bytes| bytes.len()),
        |_| true,
    )?;
    Ok((page.into_iter().map(|(_, item)| item).collect(), next))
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
/// exact sum of its portions under the named categories, as `select` counts
/// it.
fn passes(
    resolver: &Resolver<'_>,
    leg: &FinancialLegV1,
    parties: &BTreeSet<OrganizationId>,
    categories: &BTreeSet<OrganizationId>,
    tags: &BTreeSet<OrganizationId>,
) -> Result<Option<Amount>, EngineError> {
    if !parties.is_empty() {
        let party = resolver.resolve(leg.id, OrganizationFieldV1::Party)?;
        let named = matches!(&party, ResolvedFieldV1::Known {
            value: OrganizationValueV1::Reference(value), ..
        } if parties.contains(value));
        if !named {
            return Ok(None);
        }
    }
    let mut amount = leg.movement;
    if !categories.is_empty() {
        let category = resolver.resolve(leg.id, OrganizationFieldV1::Category)?;
        match matched(leg.movement, &category, categories)? {
            Some(under) => amount = under,
            None => return Ok(None),
        }
    }
    if !tags.is_empty() {
        let tagged = resolver.resolve(leg.id, OrganizationFieldV1::Tag)?;
        if matched(leg.movement, &tagged, tags)?.is_none() {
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
pub(crate) fn source_covered(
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
