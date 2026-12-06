//! Spending, income and cash-flow reports (C09, CUR-020 reports): the live
//! legs on a set of accounts in a date range, summed by party, category or
//! account in each leg's own unit, in stable pages.
use crate::activity_predicate::civil_date;
use crate::aggregation::{moving_legs, transfer_heads};
use crate::dependencies::{self, current_index, live};
use crate::history::{catalog, source_covered};
use crate::organization::{ResolvedFieldV1, Resolver};
use crate::paging::{Listing, PAGE_ITEMS, Pager};
use currents_types::{
    amount::Amount,
    errors::EngineError,
    ids::{AccountId, UnitId},
    ledger::FinancialLegV1,
    organization::{OrganizationFieldV1, OrganizationValueV1},
    queries::{
        IncompleteBucketV1, MissingInputV1, ReportAmountBasisV1, ReportDisclosureV1, ReportGroupV1,
        ReportKindV1, ReportRequestV1, ReportResponseV1, ReportRowV1,
    },
    state::DomainState,
    time::ReadBasis,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// A row's place in the report: dated rows, then unknown-date rows, each by
/// group and then unit. A group ranks a party, category or account first,
/// by ID, then `Unresolved`, then `Unknown`.
type Key = (bool, u8, Option<Uuid>, UnitId);

pub struct ReportEngine;

impl ReportEngine {
    /// One page of the report `request` asks for at `basis`, which must be
    /// the state's commit. A spending report leaves out the moving legs of
    /// every current transfer, and cash flow reads every live leg. A leg
    /// with no civil date on the range's basis counts in `unknown_date`. The
    /// first page lists each read account whose range no source covers.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        request: &ReportRequestV1,
    ) -> Result<ReportResponseV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(dependencies::stale());
        }
        let dates = &request.dates;
        let (Some(start), Some(end)) = (dates.start, dates.end) else {
            return Err(EngineError::refused("dates"));
        };
        let catalog = catalog(state, &request.accounts)?;
        let accounts: BTreeSet<AccountId> = if request.accounts.is_empty() {
            catalog
        } else {
            request.accounts.iter().copied().collect()
        };
        let unpaged = ReportRequestV1 {
            page_cursor: None,
            ..request.clone()
        };
        let pager = Pager::new(Listing::Report, basis, &json!(unpaged))?;
        let after: Option<Key> = pager
            .after(request.page_cursor.as_deref())?
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| EngineError::refused("page_cursor"))?;

        let mut transfers = BTreeSet::new();
        if request.kind != ReportKindV1::CashFlowByAccount {
            for head in transfer_heads(state) {
                transfers.extend(moving_legs(state, &head)?.into_iter().map(|leg| leg.id));
            }
        }
        let records = state.records();
        let reversed = &current_index(state)?.reversed;
        let resolver = Resolver::new(records.into());
        let mut rows: BTreeMap<Key, ReportRowV1> = BTreeMap::new();
        for leg in accounts.iter().flat_map(|a| records.legs_on(*a)) {
            if !live(state, reversed, leg) || transfers.contains(&leg.id) {
                continue;
            }
            let day = civil_date(dates.basis, &leg.effective, &leg.posting);
            if day.is_some_and(|day| day < start || end < day) {
                continue;
            }
            for (group, amount) in groups(&resolver, request.kind, leg)? {
                let (rank, id) = rank(&group);
                let unit = amount.unit_id();
                let row = rows
                    .entry((day.is_none(), rank, id, unit))
                    .or_insert_with(|| empty(group, unit));
                add(row, amount)?;
            }
        }
        // A page holds at most `PAGE_ITEMS` rows; one more shows whether
        // another page follows.
        let entries = rows
            .into_iter()
            .filter(|(key, _)| after.is_none_or(|after| *key > after))
            .take(PAGE_ITEMS + 1);
        let (page, next_cursor) = pager.page(
            entries,
            |(key, _)| json!(key),
            |(_, row)| serde_json::to_vec(row).map_or(usize::MAX, |bytes| bytes.len()),
            |_| true,
        )?;
        let (unknown, dated): (Vec<_>, Vec<_>) = page.into_iter().partition(|((u, ..), _)| *u);

        let mut incomplete_buckets = Vec::new();
        if request.page_cursor.is_none() {
            for &account in &accounts {
                if !source_covered(state, account, dates)? {
                    incomplete_buckets.push(IncompleteBucketV1 {
                        accounts: vec![account],
                        scope: dates.clone(),
                        missing_inputs: vec![MissingInputV1::IncompleteCoverage],
                    });
                }
            }
        }
        Ok(ReportResponseV1 {
            basis: basis.clone(),
            disclosure: ReportDisclosureV1 {
                accounts: accounts.into_iter().collect(),
                date_basis: dates.basis,
                amounts: ReportAmountBasisV1::WholeLegPerUnit,
            },
            rows: dated.into_iter().map(|(_, row)| row).collect(),
            unknown_date: unknown.into_iter().map(|(_, row)| row).collect(),
            incomplete_buckets,
            next_cursor,
        })
    }
}

/// The groups `leg` counts in under `kind`, with the amount each receives:
/// its account, or its resolved party or category. A `Known` reference
/// names its definition, a split gives each portion to its category, no
/// value is `Unknown`, and any other value, such as a conflict or text that
/// names no definition, is `Unresolved`.
fn groups(
    resolver: &Resolver<'_>,
    kind: ReportKindV1,
    leg: &FinancialLegV1,
) -> Result<Vec<(ReportGroupV1, Amount)>, EngineError> {
    let field = match kind {
        ReportKindV1::CashFlowByAccount => {
            return Ok(vec![(ReportGroupV1::Account(leg.account_id), leg.movement)]);
        }
        ReportKindV1::SpendingByParty => OrganizationFieldV1::Party,
        ReportKindV1::SpendingByCategory => OrganizationFieldV1::Category,
    };
    Ok(match resolver.resolve(leg.id, field)? {
        ResolvedFieldV1::Known {
            value: OrganizationValueV1::Reference(id),
            ..
        } => {
            let group = match field {
                OrganizationFieldV1::Party => ReportGroupV1::Party(id),
                _ => ReportGroupV1::Category(id),
            };
            vec![(group, leg.movement)]
        }
        ResolvedFieldV1::Split { portions, .. } if field == OrganizationFieldV1::Category => {
            (portions.iter())
                .map(|p| (ReportGroupV1::Category(p.category), p.amount))
                .collect()
        }
        ResolvedFieldV1::Unknown => vec![(ReportGroupV1::Unknown, leg.movement)],
        _ => vec![(ReportGroupV1::Unresolved, leg.movement)],
    })
}

/// The rank and ID that order `group` among a report's rows.
fn rank(group: &ReportGroupV1) -> (u8, Option<Uuid>) {
    match group {
        ReportGroupV1::Party(id) | ReportGroupV1::Category(id) => (0, Some(id.uuid())),
        ReportGroupV1::Account(id) => (0, Some(id.uuid())),
        ReportGroupV1::Unresolved => (1, None),
        ReportGroupV1::Unknown => (2, None),
    }
}

/// A row of `group` in `unit` that no leg has added to yet.
fn empty(group: ReportGroupV1, unit: UnitId) -> ReportRowV1 {
    let zero = Amount::zero(unit);
    ReportRowV1 {
        group,
        outflow: zero,
        inflow: zero,
        net: zero,
        legs: 0,
    }
}

/// Adds one leg's `amount` to `row`: to `outflow` when negative, to
/// `inflow` when positive, and to `net` either way.
fn add(row: &mut ReportRowV1, amount: Amount) -> Result<(), EngineError> {
    if amount.coefficient() < 0 {
        row.outflow = row.outflow.checked_add(&amount, "rows")?;
    } else if amount.coefficient() > 0 {
        row.inflow = row.inflow.checked_add(&amount, "rows")?;
    }
    row.net = row.net.checked_add(&amount, "rows")?;
    row.legs = row.legs.saturating_add(1);
    Ok(())
}
