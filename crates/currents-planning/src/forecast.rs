//! The C12 forecast: each account's daily balances over a horizon in the
//! base, downside and upside variants, from inputs the service gathers. It
//! reads no state or clock and writes nothing.
use crate::calendar::{calendar_order, horizon_end, statement_period};
use currents_types::{
    amount::Amount,
    errors::EngineError,
    evidence::{CoverageStatus, CoverageV1},
    ids::{AccountId, CommitmentId, ForecastRunId, LegId, PlannedLegId, RecordId, UnitId},
    measure::Money,
    planning::{
        AssumptionStatusV1, CardPaymentRuleV1, CivilDateV1, CommitmentKindV1, CommitmentV1,
        DerivedPaymentV1, ExpandedForecastInputsV1, ForecastAssumptionStatusV1,
        ForecastDailyBalanceV1, ForecastMinimumV1, ForecastMonthsV1, ForecastOutputV1,
        ForecastRequestV1, ForecastRunV1, ForecastSpendingV1, ForecastStartingPositionV1,
        ForecastVariantV1, OccurrenceKeyV1, OccurrenceV1, PlannedLegConsumptionV1, PlannedLegV1,
        PlanningAmountsV1, SettlementRuleV1, StartingInclusionV1, StartingUncertaintyKindV1,
        StartingUncertaintyV1, VariableDayV1,
    },
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    rounding::largest_remainder,
    state::DomainState,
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
    /// The `Base`, `Downside` and `Upside` forecasts of `request` over
    /// `inputs`, which the service gathers at `request.basis`. Equal requests
    /// and inputs give an equal run, including its ID.
    pub fn run(
        request: &ForecastRequestV1,
        inputs: &ExpandedForecastInputsV1,
    ) -> Result<ForecastRunV1, EngineError> {
        check(request, inputs)?;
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
        let base = output(inputs, &days, ForecastVariantV1::Base)?;
        let mut outputs = vec![];
        for variant in [ForecastVariantV1::Downside, ForecastVariantV1::Upside] {
            let mut other = output(inputs, &days, variant)?;
            other.opposite_accounts = opposite(&base, &other, &days)?;
            outputs.push(other);
        }
        outputs.insert(0, base);
        Ok(ForecastRunV1 {
            id: run_id(request, inputs)?,
            request: request.clone(),
            expanded_inputs: inputs.clone(),
            algorithm_version: ALGORITHM_VERSION,
            outputs,
        })
    }

    /// Plans `run` as a saved run. Its ID must name no record, and `state`
    /// must hold its basis and the scenario and revisions its request names.
    /// The plan checks neither its inputs nor its outputs, so a saved run
    /// stays valid under a later algorithm, rule or timezone change.
    pub fn save(state: &DomainState, run: &ForecastRunV1) -> Result<DecisionPlan, EngineError> {
        let records = state.records();
        if records.contains_key(&run.id.into()) {
            return Err(EngineError::refused("id").naming(run.id));
        }
        let request = &run.request;
        if request.basis.through_commit > state.through() {
            return Err(EngineError::refused("request.basis"));
        }
        if records.current(request.scenario).is_none() {
            return Err(EngineError::refused("request.scenario").naming(request.scenario));
        }
        for v in &request.commitment_versions {
            if !(records.revisions(v.identity)).any(|c| c.revision.version == v.version) {
                return Err(EngineError::refused("request.commitment_versions").naming(v.identity));
            }
        }
        for v in &request.assumption_versions {
            if !(records.revisions(v.identity)).any(|a| a.revision.version == v.version) {
                return Err(EngineError::refused("request.assumption_versions").naming(v.identity));
            }
        }
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::ForecastRun(run.clone())],
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "A saved forecast run changes planning records only".into(),
            }),
        })
    }
}

/// Refuses inputs that do not belong to the request and its scenario,
/// commitments in different time zones, and a calendar list that is not
/// sorted and unique, lacks a commitment's calendar data or holds another
/// time zone.
fn check(
    request: &ForecastRequestV1,
    inputs: &ExpandedForecastInputsV1,
) -> Result<(), EngineError> {
    use ForecastVariantV1::{Base, Downside, Upside};
    let scenario = &inputs.scenario;
    if scenario.revision.identity != request.scenario {
        return Err(EngineError::refused("scenario").naming(scenario.id));
    }
    let first =
        (inputs.commitments.first()).ok_or_else(|| EngineError::refused("commitment_versions"))?;
    for c in &inputs.commitments {
        if c.calendar_data.timezone != first.calendar_data.timezone
            || !scenario.commitments.contains(&c.revision.identity)
        {
            return Err(EngineError::refused("commitments").naming(c.id));
        }
    }
    for a in &inputs.assumptions {
        if !scenario.assumptions.contains(&a.revision.identity) {
            return Err(EngineError::refused("assumptions").naming(a.id));
        }
        for variant in [Base, Downside, Upside] {
            exponent(inputs, amount(&a.amounts, variant).unit_id()).map_err(|e| e.naming(a.id))?;
        }
    }
    for actual in &inputs.assumption_actuals {
        if !(inputs.assumptions.iter()).any(|a| a.revision.identity == actual.assumption) {
            return Err(EngineError::refused("assumption_actuals").naming(actual.assumption));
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
    check_transfers(inputs)?;
    check_calendars(inputs, &first.calendar_data.timezone)
}

/// Refuses a calendar list that is unsorted, repeats an entry, lacks the
/// calendar data of an input commitment or holds a time zone other than
/// `timezone`.
fn check_calendars(inputs: &ExpandedForecastInputsV1, timezone: &str) -> Result<(), EngineError> {
    let list = &inputs.calendar_data;
    let sorted = (list.windows(2)).all(|w| calendar_order(&w[0]) < calendar_order(&w[1]));
    let zoned = list.iter().all(|d| d.timezone == timezone);
    let listed = (inputs.commitments.iter()).all(|c| list.contains(&*c.calendar_data));
    if !(sorted && zoned && listed) {
        return Err(EngineError::refused("calendar_data"));
    }
    Ok(())
}

/// Refuses a transfer or card payment whose legs' base amounts are in one
/// unit and do not sum to zero, a transfer whose legs span units without
/// exactly one sending and one receiving leg, a card payment whose legs span
/// units, a statement-balance payment without exactly one sending and one
/// receiving leg, and an occurrence whose receiving leg's range starts before
/// its sending leg's ends.
fn check_transfers(inputs: &ExpandedForecastInputsV1) -> Result<(), EngineError> {
    use CommitmentKindV1::{CardPayment, Transfer};
    for c in &inputs.commitments {
        if !matches!(c.kind, Transfer | CardPayment) {
            continue;
        }
        let refused = || EngineError::refused("commitments").naming(c.id);
        let statement = matches!(c.payment, Some(CardPaymentRuleV1::StatementBalance(_)));
        let replaced = (c.exceptions.iter()).map(|e| e.action.legs());
        for legs in std::iter::once(&c.legs[..]).chain(replaced) {
            let Some((first, rest)) = legs.split_first() else {
                continue;
            };
            let base = |l: &PlannedLegV1| amount(&l.amounts, ForecastVariantV1::Base);
            let one_way = |n| legs.iter().filter(|l| sign(l) == n).count() == 1;
            let paired = legs.len() == 2 && one_way(1) && one_way(-1);
            if rest
                .iter()
                .any(|l| base(l).unit_id() != base(first).unit_id())
            {
                if c.kind == CardPayment || !paired {
                    return Err(refused());
                }
                continue;
            }
            let mut sum = base(first);
            for leg in rest {
                sum = sum
                    .checked_add(&base(leg), "commitments")
                    .map_err(|_| refused())?;
            }
            if sum.coefficient() != 0 || (statement && !paired) {
                return Err(refused());
            }
        }
    }
    for o in &inputs.occurrences {
        let c = commitment(inputs, &o.key)?;
        if !matches!(c.kind, Transfer | CardPayment) {
            continue;
        }
        for r in o.legs.iter().filter(|l| sign(l) > 0) {
            for s in o.legs.iter().filter(|l| sign(l) < 0) {
                if leg_range(o, r).0 < leg_range(o, s).1 {
                    return Err(EngineError::refused("commitments").naming(c.id));
                }
            }
        }
    }
    Ok(())
}

/// The input commitment of an occurrence.
fn commitment<'a>(
    inputs: &'a ExpandedForecastInputsV1,
    key: &OccurrenceKeyV1,
) -> Result<&'a CommitmentV1, EngineError> {
    (inputs.commitments.iter())
        .find(|c| c.revision.identity == key.commitment_id)
        .ok_or_else(|| EngineError::refused("occurrences").naming(key.commitment_id))
}

/// The sign of a leg's base amount.
fn sign(leg: &PlannedLegV1) -> i128 {
    amount(&leg.amounts, ForecastVariantV1::Base)
        .coefficient()
        .signum()
}

/// A leg's amount in a variant: the low bound of a range in `Downside`, the
/// high bound in `Upside`, and the base otherwise.
fn amount(amounts: &PlanningAmountsV1, variant: ForecastVariantV1) -> Amount {
    match (amounts, variant) {
        (PlanningAmountsV1::Nominal(nominal), _) => nominal.amount(),
        (PlanningAmountsV1::Range(r), ForecastVariantV1::Downside) => r.low.amount(),
        (PlanningAmountsV1::Range(r), ForecastVariantV1::Upside) => r.high.amount(),
        (PlanningAmountsV1::Range(r), ForecastVariantV1::Base) => r.base.amount(),
    }
}

/// A leg's settlement range: its own, which expansion resolves, unless that
/// is just its due date, in which case its occurrence's. A leg that repeats
/// its commitment's rule therefore settles in the commitment's range.
fn leg_range(o: &OccurrenceV1, leg: &PlannedLegV1) -> (Date, Date) {
    let due = o.due_date.0;
    match &leg.settlement {
        SettlementRuleV1::Range(r) if (r.earliest.0, r.latest.0) != (due, due) => {
            (r.earliest.0, r.latest.0)
        }
        _ => (o.settlement_range.earliest.0, o.settlement_range.latest.0),
    }
}

/// A leg's earliest, base and latest dates. The base date is the due date
/// clamped into the leg's range.
fn leg_dates(o: &OccurrenceV1, leg: &PlannedLegV1) -> (Date, Date, Date) {
    let (earliest, latest) = leg_range(o, leg);
    (earliest, o.due_date.0.max(earliest).min(latest), latest)
}

/// The key of one planned leg of one occurrence.
type Slot = (CommitmentId, u32, u64, PlannedLegId);
/// One planned leg in one variant: its amount, the date it settles and its
/// base date, which decides whether it is overdue.
struct Planned {
    amount: Amount,
    date: Date,
    base: Date,
}
type Legs = BTreeMap<Slot, Planned>;
fn slot(key: &OccurrenceKeyV1, leg: PlannedLegId) -> Slot {
    (key.commitment_id, key.series_generation, key.ordinal.0, leg)
}

/// Each planned leg's amount and date in one variant, and the variant's
/// statement-balance payments. An external leg takes the variant's bound,
/// and its outflow settles on its earliest date in `Downside` and its latest
/// in `Upside`, an inflow the other way round, but never before the start
/// when its base date is not. Every other leg keeps its base amount and
/// date, except that a statement-balance payment carries the variant's card
/// purchases in its statement period.
fn planned(
    inputs: &ExpandedForecastInputsV1,
    variant: ForecastVariantV1,
    days: &[Date],
) -> Result<(Legs, Vec<DerivedPaymentV1>), EngineError> {
    use CommitmentKindV1::{CardPurchase, Expense, Income};
    use ForecastVariantV1::{Base, Downside, Upside};
    let (Some(first), Some(last)) = (days.first(), days.last()) else {
        return Ok((Legs::new(), vec![]));
    };
    let mut legs = Legs::new();
    for o in &inputs.occurrences {
        let external = matches!(
            commitment(inputs, &o.key)?.kind,
            Expense | Income | CardPurchase
        );
        for leg in &o.legs {
            let (earliest, base, latest) = leg_dates(o, leg);
            let date = match (external, variant, sign(leg)) {
                (true, Downside, -1) | (true, Upside, 1) => earliest,
                (true, Downside, 1) | (true, Upside, -1) => latest,
                _ => base,
            };
            let date = if base < *first {
                base
            } else {
                date.max(*first)
            };
            let variant = if external { variant } else { Base };
            let amount = amount(&leg.amounts, variant);
            legs.insert(slot(&o.key, leg.id), Planned { amount, date, base });
        }
    }
    let mut derived = vec![];
    for o in &inputs.occurrences {
        let c = commitment(inputs, &o.key)?;
        let Some(CardPaymentRuleV1::StatementBalance(rule)) = &c.payment else {
            continue;
        };
        let refused = || EngineError::refused("commitments").naming(c.id);
        let card = o.legs.iter().find(|l| sign(l) > 0).ok_or_else(refused)?;
        let (from, to) = statement_period(o.due_date.0, rule.statement_day)?;
        let (from, to) = (from.max(*first), to.min(*last));
        let mut total = Amount::zero(amount(&card.amounts, Base).unit_id());
        for p in &inputs.occurrences {
            if commitment(inputs, &p.key)?.kind != CardPurchase {
                continue;
            }
            for leg in p.legs.iter().filter(|l| l.account_id == card.account_id) {
                let Some(purchase) = legs.get(&slot(&p.key, leg.id)) else {
                    continue;
                };
                if (from..=to).contains(&purchase.date) {
                    let a = &purchase.amount;
                    total = total.checked_add(a, "commitments").map_err(|_| refused())?;
                }
            }
        }
        let payment = total.checked_neg()?;
        for leg in &o.legs {
            if let Some(entry) = legs.get_mut(&slot(&o.key, leg.id)) {
                entry.amount = if leg.id == card.id { payment } else { total };
            }
        }
        derived.push(DerivedPaymentV1 {
            occurrence: o.key.clone(),
            amount: money(payment)?,
            period: DateScope {
                start: Some(from),
                end: Some(to),
                basis: DateBasis::Effective,
            },
        });
    }
    Ok((legs, derived))
}

fn money(a: Amount) -> Result<Money, EngineError> {
    Money::new(a.coefficient(), a.scale(), a.unit_id())
}

/// What `expected` leaves after `matched`, never past zero.
fn rest(expected: Amount, matched: Amount) -> Result<Amount, EngineError> {
    let left = expected.checked_add(&matched.checked_neg()?, "consumptions")?;
    let sign = left.coefficient().signum();
    Ok(if sign == expected.coefficient().signum() {
        left
    } else {
        Amount::zero(expected.unit_id())
    })
}

/// Each paying account's external outflows dated in the horizon, as a
/// positive amount, and the loan payments with no principal leg. A loan
/// payment's interest is what its principal legs leave of its paying leg; a
/// loan payment in the horizon without a principal leg leaves its account's
/// spending unknown. `variable` holds the assumptions' moves, which count
/// on their accounts.
fn spending(
    inputs: &ExpandedForecastInputsV1,
    legs: &Legs,
    days: &[Date],
    variable: &[Move],
) -> Result<(Vec<ForecastSpendingV1>, Vec<OccurrenceKeyV1>), EngineError> {
    use CommitmentKindV1::{CardPurchase, DebtPayment, Expense, Income};
    type Spent = BTreeMap<AccountId, Option<Amount>>;
    let horizon = |date: &Date| days.first() <= Some(date) && Some(date) <= days.last();
    let add = |spent: &mut Spent, account: AccountId, outflow: Amount, date: &Date| {
        let unit = outflow.unit_id();
        let entry = spent.entry(account).or_insert(Some(Amount::zero(unit)));
        if let Some(sum) = entry
            && horizon(date)
            && outflow.coefficient() < 0
        {
            *sum = sum.checked_add(&outflow, "commitments")?;
        }
        Ok::<_, EngineError>(())
    };
    let mut spent = Spent::new();
    for (account, date, amount) in variable {
        add(&mut spent, *account, *amount, date)?;
    }
    let mut unknown = vec![];
    for o in &inputs.occurrences {
        let kind = commitment(inputs, &o.key)?.kind;
        let planned = |leg: &PlannedLegV1| {
            (legs.get(&slot(&o.key, leg.id))).ok_or_else(|| EngineError::refused("occurrences"))
        };
        match kind {
            Expense | Income | CardPurchase => {
                for leg in o.legs.iter().filter(|l| sign(l) < 0) {
                    let p = planned(leg)?;
                    add(&mut spent, leg.account_id, p.amount, &p.date)?;
                }
            }
            DebtPayment => {
                let Some(paying) = o.legs.iter().find(|l| sign(l) < 0) else {
                    continue;
                };
                let date = &planned(paying)?.date;
                if o.legs.len() == 1 {
                    unknown.push(o.key.clone());
                    if horizon(date) {
                        spent.insert(paying.account_id, None);
                    }
                    continue;
                }
                let mut interest = Amount::zero(planned(paying)?.amount.unit_id());
                for leg in &o.legs {
                    interest = interest.checked_add(&planned(leg)?.amount, "commitments")?;
                }
                add(&mut spent, paying.account_id, interest, date)?;
            }
            _ => {}
        }
    }
    unknown.sort_by_key(|k| (k.commitment_id, k.series_generation, k.ordinal.0));
    unknown.dedup();
    let spending = (spent.into_iter())
        .map(|(account, sum)| {
            let amount = match sum {
                Some(sum) => SourceValue::Known(money(sum.checked_neg()?)?),
                None => SourceValue::Unknown,
            };
            Ok(ForecastSpendingV1 { account, amount })
        })
        .collect::<Result<_, EngineError>>()?;
    Ok((spending, unknown))
}

/// The accounts whose balance on the horizon's last day is higher in a
/// `Downside` output, or lower in an `Upside` one, than in `base`.
fn opposite(
    base: &ForecastOutputV1,
    other: &ForecastOutputV1,
    days: &[Date],
) -> Result<Vec<AccountId>, EngineError> {
    let last = |o: &ForecastOutputV1| -> BTreeMap<AccountId, Money> {
        (o.daily_balances.iter())
            .filter(|b| Some(&b.date.0) == days.last())
            .filter_map(|b| match b.amount {
                SourceValue::Known(m) => Some((b.account, m)),
                _ => None,
            })
            .collect()
    };
    let before = last(base);
    let worse = match other.variant {
        ForecastVariantV1::Downside => Ordering::Greater,
        ForecastVariantV1::Upside => Ordering::Less,
        ForecastVariantV1::Base => return Ok(vec![]),
    };
    let mut accounts = vec![];
    for (account, balance) in last(other) {
        if let Some(b) = before.get(&account)
            && balance.checked_cmp(b, "consumptions")? == worse
        {
            accounts.push(account);
        }
    }
    Ok(accounts)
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

fn output(
    inputs: &ExpandedForecastInputsV1,
    days: &[Date],
    variant: ForecastVariantV1,
) -> Result<ForecastOutputV1, EngineError> {
    let (legs, derived_payments) = planned(inputs, variant, days)?;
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
    let (variable_days, variable) = allocate(inputs, &mut accounts, days, variant)?;
    let (spending, unknown_principal) = spending(inputs, &legs, days, &variable)?;
    let mut covered: BTreeSet<AccountId> = accounts.keys().copied().collect();
    covered.extend(inputs.assumptions.iter().map(|a| a.account));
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
        let leg = (legs.get(&slot(&occurrence.key, c.planned_leg)))
            .ok_or_else(|| EngineError::refused("consumptions"))?;
        let residual = if leg.amount == c.expected {
            c.residual
        } else {
            let mut matched = c.included;
            for part in [&c.applied, &c.pending, &c.unknown] {
                matched = matched.checked_add(part, "consumptions")?;
            }
            rest(leg.amount, matched)?
        };
        if residual.coefficient() == 0 {
            continue;
        }
        // The base date decides whether a residual is overdue; one that is
        // not moves on its variant date, but never on or before `as_of`.
        if leg.base > as_of {
            let date = as_of.next_day().map_or(leg.date, |next| leg.date.max(next));
            a.moves.push((date, residual));
        } else if !overdue.contains(&c.occurrence) {
            overdue.push(c.occurrence.clone());
        }
    }
    overdue.sort_by_key(|k| (k.commitment_id, k.series_generation, k.ordinal.0));

    let mut output = ForecastOutputV1 {
        variant,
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
        unknown_principal,
        derived_payments,
        spending,
        opposite_accounts: vec![],
        variable_days,
        variable_warnings: {
            let mut legs: Vec<LegId> = (inputs.unclassified_legs.iter()).map(|l| l.leg).collect();
            legs.sort();
            legs.dedup();
            legs
        },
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

/// An amount one account moves on one date.
type Move = (AccountId, Date, Amount);

/// Each assumption's days in `variant`, in assumption and date order, and
/// the moves they add to their accounts: each actual on its own date and
/// each day's residual. An actual in the other direction from the share
/// consumes none of it and is all variance. A day after its account's `as_of`, on or before the
/// horizon's last day and inside the assumption's dates gets its share of
/// the month. An assumption whose account has no starting position spreads
/// nothing. One in another unit than its account's starting amount or one of
/// its actuals labels the account `UnitMismatch` and spreads nothing.
fn allocate(
    inputs: &ExpandedForecastInputsV1,
    accounts: &mut BTreeMap<AccountId, Account<'_>>,
    days: &[Date],
    variant: ForecastVariantV1,
) -> Result<(Vec<VariableDayV1>, Vec<Move>), EngineError> {
    let (Some(first), Some(end)) = (days.first(), days.last()) else {
        return Ok((vec![], vec![]));
    };
    let mut rows = vec![];
    let mut moves = vec![];
    for a in &inputs.assumptions {
        let Some(account) = accounts.get_mut(&a.account) else {
            continue;
        };
        let monthly = amount(&a.amounts, variant);
        let unit = monthly.unit_id();
        let actuals: Vec<_> = (inputs.assumption_actuals.iter())
            .filter(|x| x.assumption == a.revision.identity)
            .collect();
        let start = match &account.position.amount {
            SourceValue::Known(start) => Some(start.unit_id()),
            _ => None,
        };
        if start.is_some_and(|u| u != unit) || actuals.iter().any(|x| x.amount.unit_id() != unit) {
            account
                .labels
                .insert(StartingUncertaintyKindV1::UnitMismatch);
            continue;
        }
        let exponent = exponent(inputs, unit)?;
        // An actual the starting amount does not hold but that is dated on
        // or before `as_of`, such as a pending leg, moves on the day after
        // and consumes no share, because its day has none.
        let as_of = account.position.as_of.0;
        let after = as_of.next_day().ok_or_else(EngineError::precision)?;
        let mut added = vec![];
        for x in &actuals {
            added.push((x.date.0.max(after), x.amount));
        }
        let mut month = Some(first.replace_day(1).map_err(|_| EngineError::precision())?);
        while let Some(day_one) = month.filter(|d| d <= end) {
            let shares = daily_shares(monthly, exponent, day_one)?;
            month = shares.last().and_then(|(d, _)| d.next_day());
            for (day, share) in shares {
                if day <= as_of || day > *end || !a.dates.contains(day) {
                    continue;
                }
                let mut actual = Amount::zero(unit);
                for x in actuals.iter().filter(|x| x.date.0 == day) {
                    actual = actual.checked_add(&x.amount, "assumption_actuals")?;
                }
                // Only spending in the share's direction consumes it; an
                // inflow such as a refund leaves the share whole.
                let residual = if actual.coefficient().signum() == share.coefficient().signum() {
                    rest(share, actual)?
                } else {
                    share
                };
                let consumed = share.checked_add(&residual.checked_neg()?, "assumptions")?;
                let variance = actual.checked_add(&consumed.checked_neg()?, "assumptions")?;
                if residual.coefficient() != 0 {
                    added.push((day, residual));
                }
                rows.push(VariableDayV1 {
                    assumption: a.revision.identity,
                    account: a.account,
                    category: a.category,
                    date: CivilDateV1(day),
                    share,
                    actual,
                    residual,
                    variance,
                });
            }
        }
        account.moves.extend(added.iter().copied());
        moves.extend(
            added
                .into_iter()
                .map(|(day, amount)| (a.account, day, amount)),
        );
    }
    rows.sort_by_key(|r| (r.assumption, r.date.0));
    Ok((rows, moves))
}

/// The exponent of `unit`'s definition in the inputs.
fn exponent(inputs: &ExpandedForecastInputsV1, unit: UnitId) -> Result<u8, EngineError> {
    (inputs.units.iter())
        .find(|u| u.id == unit)
        .map(|u| u.exponent)
        .ok_or_else(|| EngineError::refused("units"))
}

/// `monthly` split over each day of the month that starts on `day_one`, in
/// equal shares at the unit's `exponent` decimal places, or the amount's
/// own when it has more, by largest remainder, so a tie goes to the earlier
/// day.
fn daily_shares(
    monthly: Amount,
    exponent: u8,
    day_one: Date,
) -> Result<Vec<(Date, Amount)>, EngineError> {
    let mut month = vec![day_one];
    while let Some(next) = (month.last().and_then(|d| d.next_day())).filter(|d| d.day() != 1) {
        month.push(next);
    }
    let scale = exponent.max(monthly.scale());
    let total = monthly.coefficient_at(scale)?;
    let magnitude = total.checked_abs().ok_or_else(EngineError::precision)?;
    let split = largest_remainder(magnitude, &vec![1; month.len()], "assumptions")?;
    (month.into_iter().zip(split.shares))
        .map(|(day, units)| {
            let signed = (units.checked_mul(total.signum())).ok_or_else(EngineError::precision)?;
            Ok((day, Amount::new(signed, scale, monthly.unit_id())?))
        })
        .collect()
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
