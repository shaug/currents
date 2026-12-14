//! Spending, income and cash-flow reports and their monthly trends (C09,
//! CUR-020 reports): the live legs on a set of accounts in a date range,
//! summed by party, category or account in each leg's own unit, in stable
//! pages.
use crate::activity_predicate::civil_date;
use crate::aggregation::{moving_legs, transfer_heads};
use crate::catalog::unit_in;
use crate::dependencies::{self, current_index, live};
use crate::history::{catalog, paged, source_covered};
use crate::organization::{ResolvedFieldV1, Resolver};
use crate::paging::{Listing, Pager};
use crate::refunds;
use currents_types::{
    amount::Amount,
    errors::EngineError,
    ids::{AccountId, LegId, UnitId},
    ledger::FinancialLegV1,
    organization::{OrganizationFieldV1, OrganizationValueV1},
    planning::CivilDateV1,
    queries::{
        IncompleteBucketV1, MissingInputV1, RefundDatingV1, ReportAmountBasisV1,
        ReportDisclosureV1, ReportGroupV1, ReportGroupingV1, ReportKindV1, ReportMonthV1,
        ReportRequestV1, ReportResponseV1, ReportRowV1, TrendSummaryV1,
    },
    rounding::{half_even, largest_remainder},
    state::{DomainState, Records},
    time::{Date, DateScope, ReadBasis},
};
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// An entry's place in the report: dated rows, then unknown-date rows, then
/// summaries (the first field), each by month, then group, then unit. A
/// group ranks a party, category or account first, by ID, then
/// `Unresolved`, then `Unknown`.
type Key = (u8, Option<Date>, u8, Option<Uuid>, UnitId);

/// One entry of the report's one paged sequence, which serializes as the
/// row or summary it holds.
#[derive(Serialize)]
#[serde(untagged)]
enum Entry {
    Dated(ReportRowV1),
    Undated(ReportRowV1),
    Summary(TrendSummaryV1),
}

pub struct ReportEngine;

impl ReportEngine {
    /// One page of the report `request` asks for at `basis`, which must be
    /// the state's commit. A party or category report leaves out the moving
    /// legs of every current transfer, and an account report reads every
    /// live leg. With `Restated`, a refund leg linked to its purchase counts
    /// at the purchase's date in the purchase's groups. A leg with no civil
    /// date on the range's basis counts in `unknown_date`. A trend sums each
    /// month apart and summarizes each group over the complete months. The
    /// first page lists the months and each read account's range that no
    /// source covers.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        request: &ReportRequestV1,
    ) -> Result<ReportResponseV1, EngineError> {
        Self::query_visible(state, basis, request, None)
    }

    /// `query` as if the household held only the accounts `visible` holds,
    /// when it is given: the catalog is `catalog`'s, and a transfer or a
    /// refund link with a leg on another account is not one, so its
    /// visible legs count as ordinary activity.
    pub fn query_visible(
        state: &DomainState,
        basis: &ReadBasis,
        request: &ReportRequestV1,
        visible: Option<&BTreeSet<AccountId>>,
    ) -> Result<ReportResponseV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(dependencies::stale());
        }
        let dates = &request.dates;
        let (Some(start), Some(end)) = (dates.start, dates.end) else {
            return Err(EngineError::refused("dates"));
        };
        let grouping = match request.kind {
            ReportKindV1::SpendingByParty => ReportGroupingV1::Party,
            ReportKindV1::SpendingByCategory => ReportGroupingV1::Category,
            ReportKindV1::CashFlowByAccount => ReportGroupingV1::Account,
            ReportKindV1::MonthlyTrend(grouping) => grouping,
        };
        let restated = request.refunds == RefundDatingV1::Restated;
        if restated && grouping == ReportGroupingV1::Account {
            return Err(EngineError::refused("refunds"));
        }
        let trend = matches!(request.kind, ReportKindV1::MonthlyTrend(_));
        let months = if trend { months(start, end)? } else { vec![] };
        let catalog = catalog(state, visible, &request.accounts)?;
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

        let records = state.records();
        let shown = |id: &LegId| {
            visible.is_none_or(|visible| {
                (records.find(*id)).is_some_and(|leg| visible.contains(&leg.account_id))
            })
        };
        let mut transfers = BTreeSet::new();
        if grouping != ReportGroupingV1::Account {
            for head in transfer_heads(state) {
                if head.legs.iter().all(shown) {
                    transfers.extend(moving_legs(state, &head)?.into_iter().map(|leg| leg.id));
                }
            }
        }
        let links = if restated {
            let families = refunds::linking(state).into_iter();
            refunds::links(families.filter(|family| family.legs.iter().all(shown)))
        } else {
            BTreeMap::new()
        };
        let reversed = &current_index(state)?.reversed;
        let resolver = Resolver::new(records.into());
        let mut rows: BTreeMap<Key, ReportRowV1> = BTreeMap::new();
        for leg in accounts.iter().flat_map(|a| records.legs_on(*a)) {
            if !live(state, reversed, leg) || transfers.contains(&leg.id) {
                continue;
            }
            // A linked refund counts where its purchase does.
            let purchase = links.get(&leg.id).and_then(|id| records.find(*id));
            let counted = purchase.unwrap_or(leg);
            let day = civil_date(dates.basis, &counted.effective, &counted.posting);
            if day.is_some_and(|day| day < start || end < day) {
                continue;
            }
            let month = match day {
                Some(day) if trend => Some(first_of(day)?),
                _ => None,
            };
            let mut found = groups(&resolver, grouping, counted)?;
            if purchase.is_some() {
                found = divide(records, leg.movement, found)?;
            }
            for (group, amount) in found {
                let (rank, id) = rank(&group);
                let unit = amount.unit_id();
                let row = rows
                    .entry((u8::from(day.is_none()), month, rank, id, unit))
                    .or_insert_with(|| empty(group, month, unit));
                add(row, amount)?;
            }
        }

        // Which months every read account's sources cover.
        let mut complete = Vec::with_capacity(months.len());
        let mut uncovered = Vec::new();
        for &month in &months {
            let scope = DateScope {
                start: Some(month),
                end: Some(last_of(month)?),
                basis: dates.basis,
            };
            let mut covered = true;
            for &account in &accounts {
                if !source_covered(state, account, &scope)? {
                    covered = false;
                    uncovered.push((account, scope.clone()));
                }
            }
            complete.push(covered);
        }
        if !trend {
            for &account in &accounts {
                if !source_covered(state, account, dates)? {
                    uncovered.push((account, dates.clone()));
                }
            }
        }
        let summaries = if trend {
            let complete: Vec<Date> = (months.iter().zip(&complete))
                .filter_map(|(month, complete)| complete.then_some(*month))
                .collect();
            summaries(records, &rows, &complete)?
        } else {
            vec![]
        };

        let mut found: Vec<(Key, Entry)> = rows
            .into_iter()
            .map(|(key, row)| match key.0 {
                0 => (key, Entry::Dated(row)),
                _ => (key, Entry::Undated(row)),
            })
            .collect();
        found.extend(summaries.into_iter().map(|summary| {
            let (rank, id) = rank(&summary.group);
            ((2, None, rank, id, summary.unit), Entry::Summary(summary))
        }));
        let (page, next_cursor) = paged(&pager, request.page_cursor.as_deref(), found)?;
        let mut response = ReportResponseV1 {
            basis: basis.clone(),
            disclosure: ReportDisclosureV1 {
                accounts: accounts.into_iter().collect(),
                date_basis: dates.basis,
                amounts: ReportAmountBasisV1::WholeLegPerUnit,
                refunds: request.refunds,
            },
            months: vec![],
            rows: vec![],
            unknown_date: vec![],
            summaries: vec![],
            incomplete_buckets: vec![],
            next_cursor,
        };
        for entry in page {
            match entry {
                Entry::Dated(row) => response.rows.push(row),
                Entry::Undated(row) => response.unknown_date.push(row),
                Entry::Summary(summary) => response.summaries.push(summary),
            }
        }
        if request.page_cursor.is_none() {
            response.months = (months.into_iter().zip(complete))
                .map(|(month, complete)| ReportMonthV1 {
                    month: CivilDateV1(month),
                    complete,
                })
                .collect();
            response.incomplete_buckets = (uncovered.into_iter())
                .map(|(account, scope)| IncompleteBucketV1 {
                    accounts: vec![account],
                    scope,
                    missing_inputs: vec![MissingInputV1::IncompleteCoverage],
                })
                .collect();
        }
        Ok(response)
    }
}

/// The first day of each month from `start` through `end`, which must start
/// on the first day of a month and end on the last day of one.
fn months(start: Date, end: Date) -> Result<Vec<Date>, EngineError> {
    if start.day() != 1 || last_of(end)? != end {
        return Err(EngineError::refused("dates"));
    }
    let mut months = Vec::new();
    let mut month = Some(start);
    while let Some(first) = month.filter(|first| *first <= end) {
        months.push(first);
        month = last_of(first)?.next_day();
    }
    Ok(months)
}

/// The first day of `day`'s month.
fn first_of(day: Date) -> Result<Date, EngineError> {
    day.replace_day(1).map_err(|_| EngineError::precision())
}

/// The last day of `day`'s month.
fn last_of(day: Date) -> Result<Date, EngineError> {
    day.replace_day(day.month().length(day.year()))
        .map_err(|_| EngineError::precision())
}

/// `amount` divided among `groups` in proportion to their amounts by C10's
/// `LargestRemainder` rule at the unit's scale: each share rounds toward
/// zero, and the units left go one at a time to the largest fractional
/// remainders, ties to the earlier group. A split's groups are in category
/// order, so a tie goes to the lower category ID.
fn divide(
    records: &Records,
    amount: Amount,
    groups: Vec<(ReportGroupV1, Amount)>,
) -> Result<Vec<(ReportGroupV1, Amount)>, EngineError> {
    if let [(group, _)] = groups.as_slice() {
        return Ok(vec![(group.clone(), amount)]);
    }
    let unit = amount.unit_id();
    let exponent = unit_in(records.into(), unit)?.exponent;
    let total = amount.coefficient_at(exponent)?;
    let magnitude = |units: i128| units.checked_abs().ok_or_else(EngineError::precision);
    let weights = (groups.iter())
        .map(|(_, portion)| magnitude(portion.coefficient_at(exponent)?))
        .collect::<Result<Vec<i128>, EngineError>>()?;
    let shares = largest_remainder(magnitude(total)?, &weights, "refunds")?.shares;
    let mut divided = Vec::with_capacity(groups.len());
    for ((group, _), units) in groups.into_iter().zip(shares) {
        let signed = units
            .checked_mul(total.signum())
            .ok_or_else(EngineError::precision)?;
        divided.push((group, Amount::new(signed, exponent, unit)?));
    }
    Ok(divided)
}

/// One summary for each group and unit that has a row, in group and then
/// unit order, over `complete`, the trend's complete months.
fn summaries(
    records: &Records,
    rows: &BTreeMap<Key, ReportRowV1>,
    complete: &[Date],
) -> Result<Vec<TrendSummaryV1>, EngineError> {
    let mut groups = BTreeMap::new();
    for (&(_, _, rank, id, unit), row) in rows {
        groups.entry((rank, id, unit)).or_insert(&row.group);
    }
    let count = u32::try_from(complete.len()).map_err(|_| EngineError::precision())?;
    let mut summaries = Vec::with_capacity(groups.len());
    for ((rank, id, unit), group) in groups {
        let exponent = unit_in(records.into(), unit)?.exponent;
        let mut nets = Vec::with_capacity(complete.len());
        for &month in complete {
            let net = rows.get(&(0, Some(month), rank, id, unit));
            nets.push(net.map_or(Ok(0), |row| row.net.coefficient_at(exponent))?);
        }
        let average = |units: Option<i128>| {
            units
                .map(|units| Amount::new(units, exponent, unit))
                .transpose()
        };
        summaries.push(TrendSummaryV1 {
            group: group.clone(),
            unit,
            complete_months: count,
            median_net: average(median(&mut nets)?)?,
            mean_net: average(mean(&nets)?)?,
        });
    }
    Ok(summaries)
}

/// The median of `values`, or the mean of the two middle values when there
/// are an even number, rounded half to even; none when there are none.
fn median(values: &mut [i128]) -> Result<Option<i128>, EngineError> {
    values.sort_unstable();
    let middle = values.len() / 2;
    match (values.get(middle.wrapping_sub(1)), values.get(middle)) {
        (_, None) => Ok(None),
        (Some(low), Some(high)) if values.len().is_multiple_of(2) => mean(&[*low, *high]),
        (_, Some(value)) => Ok(Some(*value)),
    }
}

/// The mean of `values` rounded half to even; none when there are none.
fn mean(values: &[i128]) -> Result<Option<i128>, EngineError> {
    if values.is_empty() {
        return Ok(None);
    }
    let sum = (values.iter())
        .try_fold(0i128, |sum, value| sum.checked_add(*value))
        .ok_or_else(EngineError::precision)?;
    let count = i128::try_from(values.len()).map_err(|_| EngineError::precision())?;
    half_even(sum, count).map(Some)
}

/// The groups `leg` counts in under `grouping`, with the amount each receives:
/// its account, or its resolved party or category. A `Known` reference
/// names its definition, a split gives each portion to its category, no
/// value is `Unknown`, and any other value, such as a conflict or text that
/// names no definition, is `Unresolved`.
fn groups(
    resolver: &Resolver<'_>,
    grouping: ReportGroupingV1,
    leg: &FinancialLegV1,
) -> Result<Vec<(ReportGroupV1, Amount)>, EngineError> {
    let field = match grouping {
        ReportGroupingV1::Account => {
            return Ok(vec![(ReportGroupV1::Account(leg.account_id), leg.movement)]);
        }
        ReportGroupingV1::Party => OrganizationFieldV1::Party,
        ReportGroupingV1::Category => OrganizationFieldV1::Category,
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

/// A row of `group` in `month` and `unit` that no leg has added to yet.
fn empty(group: ReportGroupV1, month: Option<Date>, unit: UnitId) -> ReportRowV1 {
    let zero = Amount::zero(unit);
    ReportRowV1 {
        group,
        month: month.map(CivilDateV1),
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
