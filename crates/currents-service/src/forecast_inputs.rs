//! A forecast run's inputs, which the service gathers from its verified state
//! at the request's basis (C12). Gathering only reads the engines; it changes
//! none of their rules.
use currents_domain::{
    audit_trail::AuditTrail,
    catalog::{self, CatalogEngine},
    matches::{MatchEngine, StartingBoundary},
    position::PositionEngine,
    suggestion_inputs::{VariableLegs, variable_legs},
};
use currents_planning::{
    calendar::{CalendarEngine, calendar_order, horizon_end},
    commitments::{CommitmentEngine, generation_heads},
};
use currents_types::{
    amount::Amount,
    errors::{EngineError, ErrorClass},
    evidence::BalanceKindV1,
    ids::{AccountId, LegId, RecordId},
    ledger::{AccountComponentV1, FinancialLegV1, NormalSign, UnitDefinition},
    measure::Money,
    planning::{
        AssumptionActualV1, CivilDateV1, CommitmentV1, ExpandedForecastInputsV1,
        ForecastAssumptionV1, ForecastCalendarDataV1, ForecastMonthsV1, ForecastRequestV1,
        ForecastRunV1, ForecastStartingPositionV1, OccurrenceV1, PlannedLegConsumptionV1,
        PlanningAmountsV1, StartingUncertaintyKindV1, UnclassifiedLegV1, VariableLegV1,
    },
    queries::{AccountScope, AggregateObstructionV1, AggregateV1, MissingInputV1},
    records::RevisionV1,
    state::DomainState,
    time::{Date, DateBasis, SourceValue, TemporalValue},
};
use std::collections::{BTreeMap, BTreeSet, btree_map};

/// The calendar data of the last revision of each series generation in the
/// history up to each commitment revision `request` names that `state` holds,
/// once each. The service restores these calendars before it plans the run.
pub(crate) fn calendars(
    state: &DomainState,
    request: &ForecastRequestV1,
) -> Vec<ForecastCalendarDataV1> {
    let mut wanted: Vec<ForecastCalendarDataV1> = vec![];
    for v in &request.commitment_versions {
        let history = named(state.records().revisions(v.identity), v.version, |c| {
            &c.revision
        });
        for c in generation_heads(history.as_deref().unwrap_or_default()) {
            if !wanted.contains(&c.calendar_data) {
                wanted.push((*c.calendar_data).clone());
            }
        }
    }
    wanted
}

/// Refuses a saved `run` that differs from `gathered`, the run the planner
/// answers for its request: first on inputs, then on the first differing
/// field of the run.
pub(crate) fn check_saved(
    run: &ForecastRunV1,
    gathered: &ForecastRunV1,
) -> Result<(), EngineError> {
    let differs = if run.expanded_inputs != gathered.expanded_inputs {
        "expanded_inputs"
    } else if run.id != gathered.id {
        "id"
    } else if run.algorithm_version != gathered.algorithm_version {
        "algorithm_version"
    } else if run.outputs != gathered.outputs {
        "outputs"
    } else {
        return Ok(());
    };
    Err(EngineError::refused(differs).naming(run.id))
}

/// The inputs of `request` from `state`, the state at its basis, which
/// `trail` describes. `calendars` holds the calendars `calendars` names,
/// which the service restores.
pub(crate) fn gather(
    request: &ForecastRequestV1,
    state: &DomainState,
    trail: &AuditTrail,
    calendars: &[CalendarEngine],
) -> Result<ExpandedForecastInputsV1, EngineError> {
    let records = state.records();
    let scenario = (records.current(request.scenario))
        .ok_or_else(|| EngineError::refused("scenario"))?
        .clone();
    // Each identity counts once, so a repeated one is refused.
    let mut histories: Vec<Vec<&CommitmentV1>> = vec![];
    let mut seen = BTreeSet::new();
    for v in &request.commitment_versions {
        let history = named(records.revisions(v.identity), v.version, |c| &c.revision)
            .filter(|_| scenario.commitments.contains(&v.identity) && seen.insert(v.identity))
            .ok_or_else(|| EngineError::refused("commitment_versions").naming(v.identity))?;
        histories.push(history);
    }
    // The run's calendar is the first named revision's. It gives the local
    // date of a balance an instant dates, so a run needs a commitment.
    let first = (histories.first().and_then(|h| h.last()))
        .ok_or_else(|| EngineError::refused("commitment_versions"))?;
    let calendar = (calendars.iter())
        .find(|k| k.calendar_data() == *first.calendar_data)
        .ok_or_else(|| crate::admission::error(ErrorClass::IntegrityFailure))?;
    let mut assumptions: Vec<ForecastAssumptionV1> = vec![];
    let mut seen = BTreeSet::new();
    for v in &request.assumption_versions {
        let history = named(records.revisions(v.identity), v.version, |a| &a.revision)
            .filter(|_| scenario.assumptions.contains(&v.identity) && seen.insert(v.identity))
            .ok_or_else(|| EngineError::refused("assumption_versions").naming(v.identity))?;
        assumptions.extend(history.last().map(|a| (*a).clone()));
    }
    // No position exists yet for a day after the requested date.
    if (request.basis.effective_scope.end).is_some_and(|end| request.start.0 > end) {
        return Err(EngineError::refused("start"));
    }

    let months = match request.months {
        ForecastMonthsV1::One => 1,
        ForecastMonthsV1::Three => 3,
        ForecastMonthsV1::Twelve => 12,
    };
    let mut commitments = vec![];
    let mut occurrences = vec![];
    let mut calendar_data: Vec<ForecastCalendarDataV1> = vec![];
    for history in &histories {
        let Some(revision) = history.last() else {
            continue;
        };
        // Each generation expands with the calendar its last revision saved.
        let mut held: Vec<CalendarEngine> = vec![];
        for c in generation_heads(history) {
            if !calendar_data.contains(&c.calendar_data) {
                calendar_data.push((*c.calendar_data).clone());
            }
            if held.iter().all(|k| k.calendar_data() != *c.calendar_data) {
                let calendar = (calendars.iter())
                    .find(|k| k.calendar_data() == *c.calendar_data)
                    .ok_or_else(|| crate::admission::error(ErrorClass::IntegrityFailure))?;
                held.push(calendar.clone());
            }
        }
        let expanded = CommitmentEngine::with_calendars(held).expand_history(
            history.iter().copied(),
            request.start.0,
            months,
        )?;
        occurrences.extend(expanded);
        commitments.push((*revision).clone());
    }
    calendar_data.sort_by(|a, b| calendar_order(a).cmp(&calendar_order(b)));

    let mut accounts: BTreeSet<AccountId> = (assumptions.iter()).map(|a| a.account).collect();
    for c in &commitments {
        let exception_legs = c.exceptions.iter().flat_map(|e| e.action.legs());
        accounts.extend(c.legs.iter().chain(exception_legs).map(|l| l.account_id));
    }
    let mut starting_positions = vec![];
    let mut boundaries = BTreeMap::new();
    for account in accounts {
        if let Some((position, basis)) = starting(state, trail, request, calendar, account)? {
            boundaries.insert(account, basis);
            starting_positions.push(position);
        }
    }
    let mut matches: Vec<_> = (starting_positions.iter())
        .flat_map(|p| p.inclusion_map.iter().cloned())
        .collect();
    matches.sort_by_key(|m| m.id);

    // Matches name active keys. An occurrence of an older version that a
    // later revision remaps consumes the matches on its remap target; one it
    // skips or retires consumes none.
    let key = crate::replay::active_keys(state);
    let mut consumptions = vec![];
    for o in &occurrences {
        let remapped = match key(&o.key)? {
            Some(active) if active != o.key => Some(OccurrenceV1 {
                key: active,
                ..o.clone()
            }),
            _ => None,
        };
        let consumed = remapped.as_ref().unwrap_or(o);
        for leg in &o.legs {
            let Some(p) = (starting_positions.iter()).find(|p| p.account == leg.account_id) else {
                continue;
            };
            let c = MatchEngine::consume(consumed, leg.id, &p.inclusion_map, p.as_of.0)?;
            consumptions.push(PlannedLegConsumptionV1 {
                occurrence: o.key.clone(),
                planned_leg: leg.id,
                expected: c.expected,
                included: c.included,
                applied: c.applied,
                pending: c.pending,
                unknown: c.unknown,
                residual: c.residual,
                variance: c.variance,
                overdue: c.overdue,
            });
        }
    }
    let end = horizon_end(request.start.0, months)?;
    let (assumption_actuals, unclassified_legs) =
        actuals(state, &assumptions, &starting_positions, &boundaries, end)?;
    let mut units = BTreeMap::new();
    for a in &assumptions {
        let amounts = match &a.amounts {
            PlanningAmountsV1::Nominal(m) => vec![m.unit_id()],
            PlanningAmountsV1::Range(r) => {
                vec![r.low.unit_id(), r.base.unit_id(), r.high.unit_id()]
            }
        };
        for unit in amounts {
            if let btree_map::Entry::Vacant(slot) = units.entry(unit) {
                slot.insert(catalog::unit(state, unit)?);
            }
        }
    }
    Ok(ExpandedForecastInputsV1 {
        scenario,
        commitments,
        occurrences,
        assumptions,
        starting_positions,
        matches,
        consumptions,
        assumption_actuals,
        unclassified_legs,
        units: units.into_values().collect::<Vec<UnitDefinition>>(),
        calendar_data,
    })
}

/// The legs each assumption reads as actual spending, in assumption, date
/// and leg order, and the legs whose category is not known, in leg order.
/// The suggestions' variable-spending filter picks an account's legs. An
/// assumption whose account has a starting position reads those in its
/// category, or those with no known category when it has none, that the
/// starting amount does not hold, dated on or before `end` and inside its
/// dates, except its exclusions. The legs with no known category that pass
/// the same tests are unclassified, once each. `boundaries` gives the basis
/// that dates each position's boundary.
fn actuals(
    state: &DomainState,
    assumptions: &[ForecastAssumptionV1],
    starting_positions: &[ForecastStartingPositionV1],
    boundaries: &BTreeMap<AccountId, DateBasis>,
    end: Date,
) -> Result<(Vec<AssumptionActualV1>, Vec<UnclassifiedLegV1>), EngineError> {
    let key = crate::replay::active_keys(state);
    let mut by_account: BTreeMap<AccountId, VariableLegs> = BTreeMap::new();
    let mut found = vec![];
    let mut unclassified: BTreeMap<LegId, UnclassifiedLegV1> = BTreeMap::new();
    for a in assumptions {
        let Some(p) = (starting_positions.iter()).find(|p| p.account == a.account) else {
            continue;
        };
        let legs = match by_account.entry(a.account) {
            btree_map::Entry::Occupied(legs) => legs.into_mut(),
            btree_map::Entry::Vacant(slot) => slot.insert(variable_legs(state, a.account, &key)?),
        };
        // As for a match at a posted or statement boundary, the starting
        // amount holds no pending leg and no leg dated after `as_of` on the
        // boundary's basis.
        let basis = boundaries.get(&a.account).copied();
        let after = |l: &VariableLegV1| {
            let leg: Option<&FinancialLegV1> = state.records().find(l.leg);
            let dated = |leg: &FinancialLegV1| match basis {
                Some(DateBasis::Effective) => civil(&leg.effective),
                Some(DateBasis::Posting) => civil(&leg.posting),
                None => None,
            };
            l.pending || leg.and_then(dated).is_some_and(|day| day > p.as_of.0)
        };
        let within = |l: &VariableLegV1| after(l) && l.date.0 <= end && a.dates.contains(l.date.0);
        for l in legs.unknown.iter().filter(|l| within(l)) {
            unclassified.entry(l.leg).or_insert(UnclassifiedLegV1 {
                account: a.account,
                leg: l.leg,
                date: l.date,
                amount: l.amount,
            });
        }
        let read = match a.category {
            Some(category) => legs.in_category(category),
            None => &legs.unknown,
        };
        for l in read {
            if within(l) && !a.exclusions.contains(&l.leg) {
                found.push(AssumptionActualV1 {
                    assumption: a.revision.identity,
                    leg: l.leg,
                    date: l.date,
                    amount: l.amount,
                });
            }
        }
    }
    found.sort_by_key(|x| (x.assumption, x.date.0, x.leg));
    Ok((found, unclassified.into_values().collect()))
}

/// The revisions of one identity up to and including `version`, oldest
/// first, or `None` when no revision has that version.
fn named<'a, R: 'a, I: Copy>(
    revisions: impl Iterator<Item = &'a R>,
    version: u32,
    revision: impl Fn(&R) -> &RevisionV1<I>,
) -> Option<Vec<&'a R>> {
    let history: Vec<&R> = revisions
        .take_while(|r| revision(r).version <= version)
        .collect();
    let found = (history.last()).is_some_and(|r| revision(r).version == version);
    found.then_some(history)
}

/// The starting position of `account` from its own position query at the
/// request's basis, with the basis that dates its boundary, or `None` when
/// the account has neither a selected posted or statement balance nor an
/// anchored balance. A query of one account lists only that account's
/// missing inputs and obstructions. `calendar` gives the local date of a
/// balance an instant dates.
fn starting(
    state: &DomainState,
    trail: &AuditTrail,
    request: &ForecastRequestV1,
    calendar: &CalendarEngine,
    account: AccountId,
) -> Result<Option<(ForecastStartingPositionV1, DateBasis)>, EngineError> {
    use BalanceKindV1::{Posted, Statement};
    let scope = AccountScope {
        accounts: vec![account],
        components: vec![],
    };
    let position = PositionEngine::query_traced(state, &request.basis, &scope, Some(trail))?;
    let component = (state.records().of::<AccountComponentV1>())
        .find(|c| c.account_id == account)
        .ok_or_else(|| EngineError::refused("scope"))?;
    let sign = CatalogEngine::current(state, component.id)?
        .catalog
        .normal_sign;
    let selected = |id: RecordId| position.selected_basis.contains(&id);
    // The selected source balance with the latest date: its civil date, or
    // its instant's local date. The query can select an instant whose local
    // date is after the requested date; such a balance is skipped.
    let requested = request.basis.effective_scope.end;
    let mut dated = vec![];
    for a in (position.assertions.iter())
        .filter(|a| matches!(a.kind, Posted | Statement) && selected(a.id.into()))
    {
        let day = match &a.as_of {
            TemporalValue::Date { civil, .. } => *civil,
            TemporalValue::Instant { utc, .. } => calendar.local_date(*utc)?,
            TemporalValue::Unknown { .. } => continue,
        };
        if requested.is_none_or(|end| day <= end) {
            dated.push((day, a));
        }
    }
    let source = dated.into_iter().max_by_key(|(day, _)| *day);
    let (amount, boundary, selected_basis) = if let Some((as_of, a)) = source {
        // A source reports a credit-normal balance as the amount owed, and
        // planned legs move in journal sign.
        let amount = match sign {
            NormalSign::Debit => a.amount,
            NormalSign::Credit => a.amount.checked_neg()?,
        };
        let boundary = StartingBoundary {
            kind: a.kind,
            as_of,
            basis: DateBasis::Posting,
        };
        let basis = position.selected_basis.clone();
        (SourceValue::Known(amount), boundary, basis)
    } else if let Some(anchored) = position.anchored_balance.first()
        && let Some(as_of) = civil(&anchored.through)
    {
        // An anchored balance is in journal sign already and holds the legs
        // dated by their effective date.
        let boundary = StartingBoundary {
            kind: Posted,
            as_of,
            basis: DateBasis::Effective,
        };
        (
            anchored.amount.clone(),
            boundary,
            anchored.dependencies.clone(),
        )
    } else {
        return Ok(None);
    };

    let mut uncertainty = vec![];
    let blocking = [
        MissingInputV1::Conflict,
        MissingInputV1::ManualConflict,
        MissingInputV1::UnresolvedLoanPayment,
    ];
    if source.is_none() && (position.missing_inputs.iter()).any(|code| blocking.contains(code)) {
        uncertainty.push(StartingUncertaintyKindV1::UnknownAmount);
    }
    let obstructions = match &position.aggregate {
        AggregateV1::KnownSubtotal { obstructions, .. }
        | AggregateV1::Indeterminate { obstructions, .. } => obstructions.as_slice(),
        AggregateV1::Exact(_) | AggregateV1::Range { .. } => &[],
    };
    if obstructions.contains(&AggregateObstructionV1::UnknownOwnership) {
        uncertainty.push(StartingUncertaintyKindV1::UnknownOwnership);
    }
    if (request.basis.effective_scope.end).is_some_and(|day| boundary.as_of < day) {
        uncertainty.push(StartingUncertaintyKindV1::BoundaryBeforeStart);
    }

    let key = crate::replay::active_keys(state);
    let on_account = |m: &currents_types::planning::OccurrenceMatchV1| {
        let leg: Option<&FinancialLegV1> = state.records().find(m.economic_leg);
        leg.is_some_and(|l| l.account_id == account)
    };
    let inclusion_map = MatchEngine::inclusion_map(state, &boundary, &key)?
        .into_iter()
        .filter(on_account)
        .collect();
    let position = ForecastStartingPositionV1 {
        account,
        as_of: CivilDateV1(boundary.as_of),
        amount: money(amount)?,
        selected_basis,
        inclusion_map,
        uncertainty,
    };
    Ok(Some((position, boundary.basis)))
}

/// The civil date `time` names, if it names one.
fn civil(time: &TemporalValue) -> Option<Date> {
    match time {
        TemporalValue::Date { civil, .. } => Some(*civil),
        _ => None,
    }
}

/// `amount` as money, or the same unknown or missing value.
fn money(amount: SourceValue<Amount>) -> Result<SourceValue<Money>, EngineError> {
    Ok(match amount {
        SourceValue::Known(a) => {
            SourceValue::Known(Money::new(a.coefficient(), a.scale(), a.unit_id())?)
        }
        SourceValue::Missing => SourceValue::Missing,
        SourceValue::Unknown => SourceValue::Unknown,
        SourceValue::Null => SourceValue::Null,
        SourceValue::Absent => SourceValue::Absent,
        SourceValue::Deleted => SourceValue::Deleted,
    })
}
