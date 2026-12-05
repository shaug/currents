//! Occurrence matches (C12, technical design section 9). A match allocates
//! part of one actual or pending economic leg to one planned leg of an
//! expected occurrence. Each leg's amount is conserved across its active
//! matches, and residuals are kept per planned leg, never across both sides
//! of a transfer. The service builds the occurrence; the domain never expands
//! a calendar.
use crate::activity_predicate::civil_date;
use crate::dependencies::current_index;
use currents_types::{
    amount::Amount,
    errors::EngineError,
    evidence::BalanceKindV1,
    ids::{AdoptionId, LegId, PlannedLegId, RecordId},
    ledger::{FinancialLegV1, RecognitionKind},
    planning::{
        OccurrenceKeyV1, OccurrenceMatchV1, OccurrenceV1, PlanningAmountsV1, StartingInclusionV1,
    },
    recognition::{ActivityAdoptionV1, PendingExpiryV1},
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{Date, DateBasis},
};
use std::collections::BTreeMap;

pub struct MatchEngine;

/// The active key of a stored occurrence key, or `None` when a later
/// commitment revision skipped or retired that occurrence. The service
/// builds it from the commitment's revisions with `resolve_occurrence`.
pub type ActiveKey<'a> =
    &'a dyn Fn(&OccurrenceKeyV1) -> Result<Option<OccurrenceKeyV1>, EngineError>;

/// Where an economic leg stands in its lifecycle now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lifecycle {
    /// A live Activity recognition lists the leg.
    Posted,
    /// A pending adoption lists the leg, and no expiry or posted adoption
    /// has consumed that adoption.
    Pending,
    /// Neither: the leg was reversed, expired or replaced by a posted leg.
    /// Its matches consume nothing, except those a posted leg carries.
    Released,
}

/// The boundary a forecast's starting amount stands at: the kind of balance
/// it is, and the last day it includes by `basis`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartingBoundary {
    pub kind: BalanceKindV1,
    pub as_of: Date,
    pub basis: DateBasis,
}

/// One planned leg's expectation after its active matches, at a starting
/// boundary. Every amount is in the planned leg's unit and direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consumption {
    /// The planned leg's base amount.
    pub expected: Amount,
    /// Posted allocations the starting amount already holds. They reduce the
    /// expectation and are not applied again.
    pub included: Amount,
    /// Posted allocations after the boundary, each applied once.
    pub applied: Amount,
    /// Pending allocations. Their exposure stands in for the expectation
    /// they consume, so the two never add.
    pub pending: Amount,
    /// Allocations the starting amount may or may not hold. A forecast shows
    /// both alternatives, never one point estimate.
    pub unknown: Amount,
    /// What remains expected, never past zero.
    pub residual: Amount,
    /// Allocations beyond the expectation.
    pub variance: Amount,
    /// The occurrence fell due before the boundary and is not satisfied. It
    /// stays visible, and only an explicit carried-forward assumption puts it
    /// in a forecast's days.
    pub overdue: bool,
}

impl MatchEngine {
    /// Plan one match. `occurrence` is the occurrence the service resolves
    /// from the commitment's revisions, and the match must name its key. The
    /// economic leg must be live and on the planned leg's account, and the
    /// allocation must share its unit and direction. All active matches on
    /// the leg together cannot allocate more than the leg moves. A match with
    /// the same occurrence, planned leg and economic leg is the allocation's
    /// next version and invalidates the one before it, including a pending
    /// match that the posted leg carries and one stored under a key that
    /// `key` maps to the occurrence's. A stored match decides no starting
    /// inclusion, so `inclusion` must be `Unknown`.
    pub fn set(
        state: &DomainState,
        m: &OccurrenceMatchV1,
        occurrence: &OccurrenceV1,
        key: ActiveKey<'_>,
    ) -> Result<DecisionPlan, EngineError> {
        let id = RecordId::from(m.id);
        if state.records().contains_key(&id) {
            return Err(EngineError::refused("id").naming(id));
        }
        if occurrence.key != m.occurrence {
            return Err(EngineError::refused("occurrence"));
        }
        if m.inclusion != StartingInclusionV1::Unknown {
            return Err(EngineError::refused("inclusion"));
        }
        let planned = (occurrence.legs.iter())
            .find(|leg| leg.id == m.planned_leg)
            .ok_or_else(|| EngineError::refused("planned_leg"))?;
        let leg: &FinancialLegV1 = (state.records().find(m.economic_leg))
            .ok_or_else(|| EngineError::refused("economic_leg"))?;
        let lifecycle = lifecycle(state, leg.id)?;
        if lifecycle == Lifecycle::Released || leg.account_id != planned.account_id {
            return Err(EngineError::refused("economic_leg"));
        }
        if m.pending != (lifecycle == Lifecycle::Pending) {
            return Err(EngineError::refused("pending"));
        }
        let expected = base(&planned.amounts);
        let sign = m.amount.coefficient().signum();
        if m.amount.unit_id() != leg.movement.unit_id()
            || m.amount.unit_id() != expected.unit_id()
            || sign == 0
            || sign != leg.movement.coefficient().signum()
            || sign != expected.coefficient().signum()
        {
            return Err(EngineError::refused("amount"));
        }
        let active = active(state, key)?;
        let prior = active.iter().map(|(a, _)| a).find(|a| {
            a.occurrence == m.occurrence
                && a.planned_leg == m.planned_leg
                && a.economic_leg == m.economic_leg
        });
        let version = prior.map_or(Some(1), |p| p.allocation_version.checked_add(1));
        if version != Some(m.allocation_version) {
            return Err(EngineError::refused("allocation_version"));
        }
        let mut allocated = m.amount;
        for (a, _) in &active {
            if a.economic_leg == m.economic_leg && Some(a.id) != prior.map(|p| p.id) {
                allocated = allocated.checked_add(&a.amount, "amount")?;
            }
        }
        if past(leg.movement, allocated)?.is_some() {
            return Err(EngineError::refused("amount"));
        }
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::OccurrenceMatch(m.clone())],
            invalidations: prior.map(|p| p.id.into()).into_iter().collect(),
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "An occurrence match changes planning expectations only".into(),
            }),
        })
    }

    /// The starting-balance inclusion map at `boundary`: each active match,
    /// in ID order, with `pending` and `inclusion` decided for it there. Each
    /// names its occurrence's active key, which `key` gives, and a match
    /// whose occurrence was skipped or retired is not active. A pending match
    /// that a posted leg carries names that leg and amount. A
    /// posted or statement balance holds the posted legs dated on or before
    /// its day and no pending leg. An available balance may already hold a
    /// pending leg dated by then, so that leg's inclusion is unknown. A leg
    /// with no civil date by the boundary's basis, and every leg against a
    /// balance of another kind, is unknown too.
    pub fn inclusion_map(
        state: &DomainState,
        boundary: &StartingBoundary,
        key: ActiveKey<'_>,
    ) -> Result<Vec<OccurrenceMatchV1>, EngineError> {
        use BalanceKindV1::{Available, Posted, Statement};
        use StartingInclusionV1::{AfterStartingBoundary, IncludedInStartingBalance, Unknown};
        let mut map = vec![];
        for (m, lifecycle) in active(state, key)? {
            let leg: &FinancialLegV1 = (state.records().find(m.economic_leg))
                .ok_or_else(|| EngineError::refused("economic_leg").naming(m.id))?;
            let pending = lifecycle == Lifecycle::Pending;
            let day = civil_date(boundary.basis, &leg.effective, &leg.posting);
            let inclusion = match (boundary.kind, day) {
                (Posted | Available | Statement, Some(day)) if day > boundary.as_of => {
                    AfterStartingBoundary
                }
                (Posted | Statement, Some(_)) if pending => AfterStartingBoundary,
                (Available, Some(_)) if pending => Unknown,
                (Posted | Available | Statement, Some(_)) => IncludedInStartingBalance,
                _ => Unknown,
            };
            map.push(OccurrenceMatchV1 {
                pending,
                inclusion,
                ..m
            });
        }
        Ok(map)
    }

    /// What remains of `planned_leg` of `occurrence` after the matches in
    /// `map` that name the occurrence's key and that planned leg. `map` is an
    /// inclusion map at the boundary dated `as_of`. A partial payment of a
    /// fixed or variable leg leaves the rest open; only the full expected
    /// amount closes it.
    pub fn consume(
        occurrence: &OccurrenceV1,
        planned_leg: PlannedLegId,
        map: &[OccurrenceMatchV1],
        as_of: Date,
    ) -> Result<Consumption, EngineError> {
        use StartingInclusionV1::{AfterStartingBoundary, IncludedInStartingBalance, Unknown};
        let planned = (occurrence.legs.iter())
            .find(|leg| leg.id == planned_leg)
            .ok_or_else(|| EngineError::refused("planned_leg"))?;
        let expected = base(&planned.amounts);
        let zero = Amount::zero(expected.unit_id());
        let mut c = Consumption {
            expected,
            included: zero,
            applied: zero,
            pending: zero,
            unknown: zero,
            residual: zero,
            variance: zero,
            overdue: false,
        };
        let mut matched = zero;
        for m in map {
            if m.occurrence != occurrence.key || m.planned_leg != planned_leg {
                continue;
            }
            let bucket = match (m.inclusion, m.pending) {
                (Unknown, _) => &mut c.unknown,
                (IncludedInStartingBalance, _) => &mut c.included,
                (AfterStartingBoundary, true) => &mut c.pending,
                (AfterStartingBoundary, false) => &mut c.applied,
            };
            *bucket = bucket.checked_add(&m.amount, "amount")?;
            matched = matched.checked_add(&m.amount, "amount")?;
        }
        match past(expected, matched)? {
            Some(beyond) => c.variance = beyond,
            None => c.residual = expected.checked_add(&matched.checked_neg()?, "amount")?,
        }
        c.overdue = occurrence.due_date.0 < as_of && c.residual.coefficient() != 0;
        Ok(c)
    }
}

/// Each match that is not invalidated, whose occurrence `key` still resolves
/// and whose economic leg is not released, with that leg's lifecycle, in ID
/// order. Each names its occurrence's active key. A match on a pending leg
/// that a posted adoption replaced is carried to the posted leg. It allocates
/// the posted amount when it allocated the whole pending leg or more than the
/// posted leg moves, and its own amount otherwise, capped at what the posted
/// leg's own matches and earlier carried matches leave of it.
fn active(
    state: &DomainState,
    key: ActiveKey<'_>,
) -> Result<Vec<(OccurrenceMatchV1, Lifecycle)>, EngineError> {
    let mut active = vec![];
    let mut used: BTreeMap<LegId, Amount> = BTreeMap::new();
    let mut released = vec![];
    for stored in state.records().of::<OccurrenceMatchV1>() {
        if state.invalidated().contains_key(&stored.id.into()) {
            continue;
        }
        let Some(occurrence) = key(&stored.occurrence)? else {
            continue;
        };
        let m = OccurrenceMatchV1 {
            occurrence,
            ..stored.clone()
        };
        let lifecycle = lifecycle(state, m.economic_leg)?;
        if lifecycle == Lifecycle::Released {
            released.push(m);
            continue;
        }
        let total = match used.get(&m.economic_leg) {
            Some(total) => total.checked_add(&m.amount, "amount")?,
            None => m.amount,
        };
        used.insert(m.economic_leg, total);
        active.push((m, lifecycle));
    }
    for m in released {
        let Some((held, leg)) = carried(state, &m)? else {
            continue;
        };
        let wanted = if m.amount == held.movement || past(leg.movement, m.amount)?.is_some() {
            leg.movement
        } else {
            m.amount
        };
        let prior = used
            .get(&leg.id)
            .copied()
            .unwrap_or(Amount::zero(leg.movement.unit_id()));
        let left = leg.movement.checked_add(&prior.checked_neg()?, "amount")?;
        if left.coefficient().signum() != leg.movement.coefficient().signum() {
            continue;
        }
        let amount = match past(left, wanted)? {
            Some(_) => left,
            None => wanted,
        };
        used.insert(leg.id, prior.checked_add(&amount, "amount")?);
        let carried = OccurrenceMatchV1 {
            economic_leg: leg.id,
            amount,
            pending: false,
            ..m
        };
        active.push((carried, Lifecycle::Posted));
    }
    active.sort_by_key(|(m, _)| m.id);
    Ok(active)
}

/// The leg a match allocates now: its own, or the posted leg it is carried
/// to. `None` when the match consumes nothing.
pub(crate) fn matched_leg(
    state: &DomainState,
    m: &OccurrenceMatchV1,
) -> Result<Option<LegId>, EngineError> {
    Ok(match lifecycle(state, m.economic_leg)? {
        Lifecycle::Released => carried(state, m)?.map(|(_, leg)| leg.id),
        _ => Some(m.economic_leg),
    })
}

/// The pending leg of `m`, a match on a released leg, and the posted leg
/// that replaced it: the one live leg on the same account and in the same
/// direction of a posted adoption that names the pending adoption as its
/// prior. An expired hold carries nothing, nor does a posted adoption with no
/// such leg or several.
fn carried<'s>(
    state: &'s DomainState,
    m: &OccurrenceMatchV1,
) -> Result<Option<(&'s FinancialLegV1, &'s FinancialLegV1)>, EngineError> {
    let records = state.records();
    let Some(held) = records.find(m.economic_leg) else {
        return Ok(None);
    };
    let held: &FinancialLegV1 = held;
    let adoptions = || records.of::<ActivityAdoptionV1>();
    let Some(hold) = adoptions().find(|a| a.status.is_pending() && a.legs.contains(&held.id))
    else {
        return Ok(None);
    };
    if (records.of::<PendingExpiryV1>()).any(|e| e.pending_adoption == hold.id) {
        return Ok(None);
    }
    let sign = m.amount.coefficient().signum();
    for posted in adoptions().filter(|a| a.prior_pending() == Some(hold.id)) {
        let mut legs = vec![];
        for id in &posted.legs {
            let Some(leg) = records.find(*id) else {
                continue;
            };
            let leg: &FinancialLegV1 = leg;
            if leg.account_id == held.account_id
                && leg.movement.coefficient().signum() == sign
                && lifecycle(state, leg.id)? == Lifecycle::Posted
            {
                legs.push(leg);
            }
        }
        if let [leg] = legs.as_slice() {
            return Ok(Some((held, *leg)));
        }
    }
    Ok(None)
}

/// The lifecycle of `leg` in `state`, whose accounting index must be current.
fn lifecycle(state: &DomainState, leg: LegId) -> Result<Lifecycle, EngineError> {
    let reversed = &current_index(state)?.reversed;
    if (state.records().listing(leg))
        .any(|r| r.kind == RecognitionKind::Activity && !reversed.contains(&r.id))
    {
        return Ok(Lifecycle::Posted);
    }
    let pending = (state.records().of::<ActivityAdoptionV1>())
        .find(|a| a.status.is_pending() && a.legs.contains(&leg));
    Ok(match pending {
        Some(a) if !consumed(state, a.id) => Lifecycle::Pending,
        _ => Lifecycle::Released,
    })
}

/// Whether an expiry or a posted adoption has consumed pending adoption `id`.
fn consumed(state: &DomainState, id: AdoptionId) -> bool {
    (state.records().of::<PendingExpiryV1>()).any(|e| e.pending_adoption == id)
        || (state.records().of::<ActivityAdoptionV1>()).any(|a| a.prior_pending() == Some(id))
}

/// A planned leg's base amount: its nominal amount, or a range's base.
fn base(amounts: &PlanningAmountsV1) -> Amount {
    match amounts {
        PlanningAmountsV1::Nominal(nominal) => nominal.amount(),
        PlanningAmountsV1::Range(range) => range.base.amount(),
    }
}

/// How far `value` goes past `limit` in `limit`'s direction, or `None` when
/// it does not.
fn past(limit: Amount, value: Amount) -> Result<Option<Amount>, EngineError> {
    let beyond = value.checked_add(&limit.checked_neg()?, "amount")?;
    let sign = beyond.coefficient().signum();
    Ok((sign != 0 && sign == limit.coefficient().signum()).then_some(beyond))
}
