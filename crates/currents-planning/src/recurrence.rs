//! C12 recurrence suggestions: recurring commitments proposed from past legs,
//! following design section 9. It reads only its inputs, and a proposal
//! changes nothing.
use crate::calendar::{from_civil, to_civil};
use currents_types::{
    amount::Amount,
    errors::EngineError,
    ids::{AccountId, CommitmentId, OrganizationId, UnitId},
    planning::{
        CadenceV1, CivilDateV1, LegKindV1, RecurrenceInputsV1, RecurrenceLegV1,
        RecurrenceProposalV1,
    },
    rounding::half_even,
    time::{Date, DateBasis},
};
use jiff::Span;
use std::collections::{BTreeMap, BTreeSet};

/// A group examines at most its latest six legs.
const EXAMINED: usize = 6;
/// A group with fewer legs than this gives no proposal.
const REQUIRED: usize = 3;
/// The cadences, shortest first.
const CADENCES: [CadenceV1; 5] = [
    CadenceV1::Weekly,
    CadenceV1::Fortnightly,
    CadenceV1::Monthly,
    CadenceV1::Quarterly,
    CadenceV1::Annual,
];

/// Proposes recurring commitments from past legs.
pub struct RecurrenceEngine;
impl RecurrenceEngine {
    /// The proposals the legs in `inputs` support, in account, party, kind,
    /// unit and cadence order. A leg with no party gives none. Equal inputs
    /// give equal proposals.
    pub fn suggest(inputs: &RecurrenceInputsV1) -> Result<Vec<RecurrenceProposalV1>, EngineError> {
        let mut seen = BTreeSet::new();
        let mut groups: BTreeMap<Group, Vec<&RecurrenceLegV1>> = BTreeMap::new();
        for leg in &inputs.legs {
            if !seen.insert(leg.leg) {
                return Err(EngineError::refused("legs").naming(leg.leg));
            }
            let unit = leg.amount.unit_id();
            if !inputs.units.iter().any(|u| u.id == unit) {
                return Err(EngineError::refused("units").naming(leg.leg));
            }
            let Some(party) = leg.party else {
                continue;
            };
            let group = Group {
                account: leg.account,
                party,
                kind: leg.kind,
                unit,
                direction: leg.amount.coefficient().signum(),
                date_basis: leg.date_basis,
            };
            groups.entry(group).or_default().push(leg);
        }
        let mut proposals = vec![];
        for (group, mut legs) in groups {
            legs.sort_by_key(|l| (l.date.0, l.leg));
            let legs = &legs[legs.len().saturating_sub(EXAMINED)..];
            if legs.len() < REQUIRED {
                continue;
            }
            let mut fits = vec![];
            for cadence in CADENCES {
                if let Some(fit) = fit(cadence, legs)? {
                    fits.push(fit);
                }
            }
            let Some(least) = fits.iter().map(|f| f.date_error).min() else {
                continue;
            };
            let winners: Vec<&Fit> = fits.iter().filter(|f| f.date_error == least).collect();
            let kept: Vec<&&Fit> = (winners.iter())
                .filter(|f| !winners.iter().any(|g| longer(g.cadence, f.cadence)))
                .collect();
            let conflict = kept.len() > 1;
            let exponent = (inputs.units.iter())
                .find(|u| u.id == group.unit)
                .map(|u| u.exponent)
                .ok_or_else(|| EngineError::refused("units"))?;
            for fit in kept {
                proposals.push(proposal(&group, legs, fit, conflict, exponent)?);
            }
        }
        proposals.sort_by_key(|p| (p.account, p.party, p.kind, p.unit, p.cadence));
        Ok(proposals)
    }
}

/// The legs that may form one series.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Group {
    account: AccountId,
    party: OrganizationId,
    kind: LegKindV1,
    unit: UnitId,
    direction: i128,
    date_basis: DateBasis,
}

/// A cadence that fits a group's legs, with the expected date of each
/// period between them that holds no leg.
struct Fit {
    cadence: CadenceV1,
    missing: Vec<CivilDateV1>,
    date_error: u32,
}

/// Whether `long`'s period is a whole multiple of `short`'s, other than
/// `short` itself.
fn longer(long: CadenceV1, short: CadenceV1) -> bool {
    use CadenceV1::{Annual, Fortnightly, Monthly, Quarterly, Weekly};
    matches!(
        (long, short),
        (Fortnightly, Weekly) | (Quarterly | Annual, Monthly) | (Annual, Quarterly)
    )
}

/// A cadence's period in days, or in calendar months.
enum Period {
    Days(i32),
    Months(i32),
}
fn period(cadence: CadenceV1) -> Period {
    match cadence {
        CadenceV1::Weekly => Period::Days(7),
        CadenceV1::Fortnightly => Period::Days(14),
        CadenceV1::Monthly => Period::Months(1),
        CadenceV1::Quarterly => Period::Months(3),
        CadenceV1::Annual => Period::Months(12),
    }
}

/// `cadence`'s fit to `legs`, which are in date order, or `None` when an
/// adjacent pair is not a whole number of periods apart within the
/// cadence's tolerance.
fn fit(cadence: CadenceV1, legs: &[&RecurrenceLegV1]) -> Result<Option<Fit>, EngineError> {
    let period = period(cadence);
    let tolerance = match period {
        Period::Days(_) => 2,
        Period::Months(_) => 3,
    };
    let mut missing = vec![];
    let mut date_error = 0u32;
    for pair in legs.windows(2) {
        let (from, to) = (pair[0].date.0, pair[1].date.0);
        let mut best: Option<(i32, u32)> = None;
        for k in candidates(&period, from, to)? {
            let distance = days(step(&period, from, k)?, to)?.unsigned_abs();
            if best.is_none_or(|(_, d)| distance < d) {
                best = Some((k, distance));
            }
        }
        let Some((k, distance)) = best.filter(|(_, d)| *d <= tolerance) else {
            return Ok(None);
        };
        for n in 1..k {
            missing.push(CivilDateV1(step(&period, from, n)?));
        }
        date_error = date_error
            .checked_add(distance)
            .ok_or_else(EngineError::precision)?;
    }
    Ok(Some(Fit {
        cadence,
        missing,
        date_error,
    }))
}

/// The whole numbers of periods, each at least one, from `from` that could
/// land within a tolerance of `to`.
fn candidates(period: &Period, from: Date, to: Date) -> Result<Vec<i32>, EngineError> {
    let near = match period {
        Period::Days(n) => days(from, to)?.div_euclid(*n),
        Period::Months(n) => {
            let month = |d: Date| {
                d.year()
                    .checked_mul(12)
                    .and_then(|m| m.checked_add(i32::from(u8::from(d.month()))))
            };
            month(to)
                .zip(month(from))
                .and_then(|(t, f)| t.checked_sub(f))
                .ok_or_else(EngineError::precision)?
                .div_euclid(*n)
        }
    };
    Ok([near.checked_sub(1), Some(near), near.checked_add(1)]
        .into_iter()
        .flatten()
        .filter(|k| *k >= 1)
        .collect())
}

/// The date `k` periods after `from`. A month-based step counts calendar
/// months and clamps to the month's last day, and a date on its month's
/// last day steps to the last day of its target month.
fn step(period: &Period, from: Date, k: i32) -> Result<Date, EngineError> {
    match period {
        Period::Days(n) => n
            .checked_mul(k)
            .and_then(|d| from.to_julian_day().checked_add(d))
            .and_then(|d| Date::from_julian_day(d).ok())
            .ok_or_else(EngineError::precision),
        Period::Months(n) => {
            let start = to_civil(from)?;
            let span = (n.checked_mul(k))
                .and_then(|m| Span::new().try_months(m).ok())
                .ok_or_else(EngineError::precision)?;
            let mut date = (start.checked_add(span)).map_err(|_| EngineError::precision())?;
            if start.day() == start.days_in_month() {
                date = date.last_of_month();
            }
            from_civil(date)
        }
    }
}

/// The days from `from` to `to`.
fn days(from: Date, to: Date) -> Result<i32, EngineError> {
    (to.to_julian_day())
        .checked_sub(from.to_julian_day())
        .ok_or_else(EngineError::precision)
}

/// The proposal of `fit` over the group's examined `legs`. Amounts are
/// compared, and the median rounded, at the unit's `exponent`.
fn proposal(
    group: &Group,
    legs: &[&RecurrenceLegV1],
    fit: &Fit,
    conflict: bool,
    exponent: u8,
) -> Result<RecurrenceProposalV1, EngineError> {
    let mut amounts = (legs.iter())
        .map(|l| l.amount.coefficient_at(exponent))
        .collect::<Result<Vec<_>, _>>()?;
    amounts.sort_unstable();
    let amount = |c: i128| Amount::new(c, exponent, group.unit);
    let (lower, upper) = middle(&amounts).ok_or_else(EngineError::precision)?;
    let median = half_even(
        lower
            .checked_add(upper)
            .ok_or_else(EngineError::precision)?,
        2,
    )?;
    let (first, last) = legs
        .first()
        .zip(legs.last())
        .ok_or_else(EngineError::precision)?;
    let matched: Vec<&&RecurrenceLegV1> =
        legs.iter().filter(|l| !l.commitments.is_empty()).collect();
    let commitments: BTreeSet<CommitmentId> = (matched.iter())
        .flat_map(|l| l.commitments.iter().copied())
        .collect();
    Ok(RecurrenceProposalV1 {
        account: group.account,
        party: group.party,
        kind: group.kind,
        unit: group.unit,
        date_basis: group.date_basis,
        cadence: fit.cadence,
        conflict,
        support: legs.iter().map(|l| l.leg).collect(),
        first: first.date,
        last: last.date,
        missing: fit.missing.clone(),
        date_error: fit.date_error,
        median: amount(median)?,
        minimum: amount(*amounts.first().ok_or_else(EngineError::precision)?)?,
        maximum: amount(*amounts.last().ok_or_else(EngineError::precision)?)?,
        pending: legs.iter().filter(|l| l.pending).map(|l| l.leg).collect(),
        matched: matched.iter().map(|l| l.leg).collect(),
        commitments: commitments.into_iter().collect(),
    })
}

/// The two middle values of `sorted`, which are one value twice when its
/// length is odd.
fn middle(sorted: &[i128]) -> Option<(i128, i128)> {
    let upper = sorted.len().checked_div(2)?;
    let lower = if sorted.len().is_multiple_of(2) {
        upper.checked_sub(1)?
    } else {
        upper
    };
    Some((*sorted.get(lower)?, *sorted.get(upper)?))
}
