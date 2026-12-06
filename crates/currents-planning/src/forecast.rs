//! The C12 base forecast: each account's daily balances over a horizon, from
//! inputs the service gathers. It reads no state or clock and writes nothing.
use crate::calendar::horizon_end;
use currents_types::{
    amount::Amount,
    errors::EngineError,
    evidence::{CoverageStatus, CoverageV1},
    ids::{AccountId, ForecastRunId, RecordId},
    measure::Money,
    planning::{
        AssumptionStatusV1, CivilDateV1, ExpandedForecastInputsV1, ForecastAssumptionStatusV1,
        ForecastCalendarDataV1, ForecastDailyBalanceV1, ForecastMinimumV1, ForecastMonthsV1,
        ForecastOutputV1, ForecastRequestV1, ForecastRunV1, ForecastStartingPositionV1,
        ForecastVariantV1, OccurrenceKeyV1, OccurrenceV1, PlannedLegConsumptionV1,
        StartingInclusionV1, StartingUncertaintyKindV1, StartingUncertaintyV1,
    },
    time::{Date, DateBasis, DateScope, SourceValue},
};
use sha2::{Digest as _, Sha256};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
};

/// The version of the rules `run` follows, which a run records.
const ALGORITHM_VERSION: u32 = 1;

/// Runs forecasts over gathered inputs.
pub struct ForecastEngine;
impl ForecastEngine {
    /// The base forecast of `request` over `inputs`, which the service
    /// gathers at `request.basis`. Equal requests and inputs give an equal
    /// run, including its ID.
    pub fn run(
        request: &ForecastRequestV1,
        inputs: &ExpandedForecastInputsV1,
    ) -> Result<ForecastRunV1, EngineError> {
        let calendar_data = check(request, inputs)?;
        let months = match request.months {
            ForecastMonthsV1::One => 1,
            ForecastMonthsV1::Three => 3,
            ForecastMonthsV1::Twelve => 12,
        };
        let start = request.start.0;
        let end = horizon_end(start, months)?;
        let mut days = vec![start];
        while let Some(next) = days.last().and_then(|d| d.next_day()).filter(|d| *d <= end) {
            days.push(next);
        }
        let output = base(inputs, &days)?;
        Ok(ForecastRunV1 {
            id: run_id(request, inputs)?,
            request: request.clone(),
            expanded_inputs: inputs.clone(),
            calendar_data,
            algorithm_version: ALGORITHM_VERSION,
            outputs: vec![output],
        })
    }
}

/// Refuses inputs that do not belong to the request and its scenario, and
/// returns the calendar data the input commitments share.
fn check(
    request: &ForecastRequestV1,
    inputs: &ExpandedForecastInputsV1,
) -> Result<ForecastCalendarDataV1, EngineError> {
    let scenario = &inputs.scenario;
    if scenario.revision.identity != request.scenario {
        return Err(EngineError::refused("scenario").naming(scenario.id));
    }
    let first =
        (inputs.commitments.first()).ok_or_else(|| EngineError::refused("commitment_versions"))?;
    for c in &inputs.commitments {
        if c.calendar_data != first.calendar_data
            || !scenario.commitments.contains(&c.revision.identity)
        {
            return Err(EngineError::refused("commitments").naming(c.id));
        }
    }
    for a in &inputs.assumptions {
        if !scenario.assumptions.contains(&a.revision.identity) {
            return Err(EngineError::refused("assumptions").naming(a.id));
        }
    }
    let input = |key: &OccurrenceKeyV1| {
        (inputs.commitments.iter()).any(|c| c.revision.identity == key.commitment_id)
    };
    for o in &inputs.occurrences {
        if !input(&o.key) {
            return Err(EngineError::refused("occurrences").naming(o.key.commitment_id));
        }
    }
    for c in &inputs.consumptions {
        if !input(&c.occurrence) {
            return Err(EngineError::refused("consumptions").naming(c.occurrence.commitment_id));
        }
        account(inputs, c)?;
    }
    let mut seen = BTreeSet::new();
    if !(inputs.starting_positions.iter()).all(|p| seen.insert(p.account)) {
        return Err(EngineError::refused("starting_positions"));
    }
    Ok((*first.calendar_data).clone())
}

/// The input occurrence `c` names and the account of the planned leg it
/// names on that occurrence.
fn account<'a>(
    inputs: &'a ExpandedForecastInputsV1,
    c: &PlannedLegConsumptionV1,
) -> Result<(&'a OccurrenceV1, AccountId), EngineError> {
    let refused = || EngineError::refused("consumptions").naming(c.occurrence.commitment_id);
    let occurrence = (inputs.occurrences.iter())
        .find(|o| o.key == c.occurrence)
        .ok_or_else(refused)?;
    let leg = (occurrence.legs.iter())
        .find(|leg| leg.id == c.planned_leg)
        .ok_or_else(refused)?;
    Ok((occurrence, leg.account_id))
}

/// What one account with a starting position holds while a run builds.
struct Account<'a> {
    position: &'a ForecastStartingPositionV1,
    labels: BTreeSet<StartingUncertaintyKindV1>,
    /// The amounts dated after the boundary, each with its date.
    moves: Vec<(Date, Amount)>,
}

fn base(inputs: &ExpandedForecastInputsV1, days: &[Date]) -> Result<ForecastOutputV1, EngineError> {
    let mut accounts: BTreeMap<AccountId, Account<'_>> = (inputs.starting_positions.iter())
        .map(|p| {
            let labels = p.uncertainty.iter().copied().collect();
            let account = Account {
                position: p,
                labels,
                moves: vec![],
            };
            (p.account, account)
        })
        .collect();
    let mut covered: BTreeSet<AccountId> = accounts.keys().copied().collect();
    for c in &inputs.commitments {
        let exception_legs = c.exceptions.iter().flat_map(|e| e.action.legs());
        covered.extend(
            c.legs
                .iter()
                .chain(exception_legs)
                .map(|leg| leg.account_id),
        );
    }
    let mut overdue: Vec<OccurrenceKeyV1> = vec![];
    for c in &inputs.consumptions {
        let (occurrence, id) = account(inputs, c)?;
        let Some(a) = accounts.get_mut(&id) else {
            continue;
        };
        let as_of = a.position.as_of.0;
        if c.unknown.coefficient() != 0 {
            a.labels.insert(StartingUncertaintyKindV1::UnknownInclusion);
        }
        if let SourceValue::Known(start) = &a.position.amount
            && start.unit_id() != c.residual.unit_id()
        {
            a.labels.insert(StartingUncertaintyKindV1::UnitMismatch);
        }
        if let Some(next) = as_of.next_day() {
            a.moves.push((next, c.applied));
            a.moves.push((next, c.pending));
        }
        if c.residual.coefficient() == 0 {
            continue;
        }
        let range = &occurrence.settlement_range;
        let base_date = (occurrence.due_date.0)
            .max(range.earliest.0)
            .min(range.latest.0);
        if base_date > as_of {
            a.moves.push((base_date, c.residual));
        } else if !overdue.contains(&c.occurrence) {
            overdue.push(c.occurrence.clone());
        }
    }
    overdue.sort_by_key(|k| (k.commitment_id, k.series_generation, k.ordinal.0));

    let mut output = ForecastOutputV1 {
        variant: ForecastVariantV1::Base,
        daily_balances: vec![],
        minimum_balances: vec![],
        coverage: vec![],
        unknown_accounts: vec![],
        omitted_accounts: vec![],
        starting_position_uncertainty: vec![],
        inclusion_maps: (accounts.values())
            .flat_map(|a| a.position.inclusion_map.iter().cloned())
            .collect(),
        assumptions: (inputs.scenario.assumptions.iter())
            .map(|identity| ForecastAssumptionStatusV1 {
                assumption: *identity,
                status: if (inputs.assumptions.iter()).any(|a| a.revision.identity == *identity) {
                    AssumptionStatusV1::Listed
                } else {
                    AssumptionStatusV1::Missing
                },
            })
            .collect(),
        matching_conflicts: (inputs.matches.iter())
            .filter(|m| m.inclusion == StartingInclusionV1::Unknown)
            .map(|m| RecordId::from(m.id))
            .collect(),
        overdue,
    };
    let mut known_days = 0_usize;
    for id in &covered {
        let Some(a) = accounts.get_mut(id) else {
            output.omitted_accounts.push(*id);
            continue;
        };
        output
            .starting_position_uncertainty
            .extend((a.labels.iter()).map(|kind| StartingUncertaintyV1 {
                account: *id,
                kind: *kind,
            }));
        use StartingUncertaintyKindV1::{
            UnitMismatch, UnknownAmount, UnknownInclusion, UnknownOwnership,
        };
        let start = match &a.position.amount {
            SourceValue::Known(start) if !a.labels.contains(&UnknownAmount) => *start,
            _ => {
                output.unknown_accounts.push(*id);
                continue;
            }
        };
        let blocked = [UnknownOwnership, UnknownInclusion, UnitMismatch]
            .iter()
            .any(|kind| a.labels.contains(kind));
        let balances = if blocked {
            vec![SourceValue::Unknown; days.len()]
        } else {
            balances(start, a.position.as_of.0, &mut a.moves, days)?
        };
        let known = balances
            .iter()
            .filter(|b| matches!(b, SourceValue::Known(_)));
        known_days = (known_days.checked_add(known.count())).ok_or_else(EngineError::precision)?;
        output.minimum_balances.push(minimum(*id, &balances, days)?);
        output
            .daily_balances
            .extend(
                days.iter()
                    .zip(balances)
                    .map(|(day, amount)| ForecastDailyBalanceV1 {
                        account: *id,
                        date: CivilDateV1(*day),
                        amount,
                    }),
            );
    }
    let all_days = (covered.len().checked_mul(days.len())).ok_or_else(EngineError::precision)?;
    output.coverage.push(CoverageV1 {
        scope: DateScope {
            start: days.first().copied(),
            end: days.last().copied(),
            basis: DateBasis::Effective,
        },
        status: match known_days {
            0 => CoverageStatus::Unknown,
            n if n == all_days => CoverageStatus::Complete,
            _ => CoverageStatus::Partial,
        },
    });
    Ok(output)
}

/// Each day's balance: unknown before `as_of`, and from then on `start` plus
/// every move dated on or before the day.
fn balances(
    start: Money,
    as_of: Date,
    moves: &mut [(Date, Amount)],
    days: &[Date],
) -> Result<Vec<SourceValue<Money>>, EngineError> {
    moves.sort_by_key(|(date, _)| *date);
    let mut moves = moves.iter().peekable();
    let mut balance = start.amount();
    let mut result = Vec::with_capacity(days.len());
    for day in days {
        while let Some((_, amount)) = moves.next_if(|(date, _)| date <= day) {
            balance = balance.checked_add(amount, "consumptions")?;
        }
        result.push(if *day < as_of {
            SourceValue::Unknown
        } else {
            let money = Money::new(balance.coefficient(), balance.scale(), balance.unit_id())?;
            SourceValue::Known(money)
        });
    }
    Ok(result)
}

/// The lowest balance and the first day it occurs, unknown unless every
/// day's balance is known.
fn minimum(
    account: AccountId,
    balances: &[SourceValue<Money>],
    days: &[Date],
) -> Result<ForecastMinimumV1, EngineError> {
    let mut lowest: Option<(Date, Money)> = None;
    for (day, balance) in days.iter().zip(balances) {
        let SourceValue::Known(amount) = balance else {
            lowest = None;
            break;
        };
        let lower = match &lowest {
            Some((_, low)) => amount.checked_cmp(low, "consumptions")? == Ordering::Less,
            None => true,
        };
        if lower {
            lowest = Some((*day, *amount));
        }
    }
    let (date, amount) = match lowest {
        Some((day, amount)) => (
            SourceValue::Known(CivilDateV1(day)),
            SourceValue::Known(amount),
        ),
        None => (SourceValue::Unknown, SourceValue::Unknown),
    };
    Ok(ForecastMinimumV1 {
        account,
        date,
        amount,
    })
}

/// An RFC 9562 version 8 UUID from the SHA-256 of the request and inputs.
fn run_id(
    request: &ForecastRequestV1,
    inputs: &ExpandedForecastInputsV1,
) -> Result<ForecastRunId, EngineError> {
    let bytes = serde_json::to_vec(&(request, inputs)).map_err(|_| EngineError::refused("id"))?;
    let mut hash = Sha256::new();
    hash.update(b"currents/forecast-run/v1\0");
    hash.update(&bytes);
    let digest: [u8; 32] = hash.finalize().into();
    let mut custom = [0; 16];
    custom.copy_from_slice(&digest[..16]);
    ForecastRunId::new(uuid::Builder::from_custom_bytes(custom).into_uuid())
        .ok_or_else(|| EngineError::refused("id"))
}
