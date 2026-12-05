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
    planning::{OccurrenceMatchV1, OccurrenceV1, PlanningAmountsV1, StartingInclusionV1},
    recognition::{ActivityAdoptionV1, PendingExpiryV1},
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{Date, DateBasis},
};

pub struct MatchEngine;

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
    /// match that the posted leg carries. A stored match decides no starting
    /// inclusion, so `inclusion` must be `Unknown`.
    pub fn set(
        state: &DomainState,
        m: &OccurrenceMatchV1,
        occurrence: &OccurrenceV1,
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
        let active = active(state)?;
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
    /// in ID order, with `pending` and `inclusion` decided for it there. A
    /// pending match that a posted leg carries names that leg and amount. A
    /// posted or statement balance holds the posted legs dated on or before
    /// its day and no pending leg. An available balance may already hold a
    /// pending leg dated by then, so that leg's inclusion is unknown. A leg
    /// with no civil date by the boundary's basis, and every leg against a
    /// balance of another kind, is unknown too.
    pub fn inclusion_map(
        state: &DomainState,
        boundary: &StartingBoundary,
    ) -> Result<Vec<OccurrenceMatchV1>, EngineError> {
        use BalanceKindV1::{Available, Posted, Statement};
        use StartingInclusionV1::{AfterStartingBoundary, IncludedInStartingBalance, Unknown};
        let mut map = vec![];
        for (m, lifecycle) in active(state)? {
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

/// Each match that is not invalidated and whose economic leg is not
/// released, with that leg's lifecycle, in ID order. A match on a pending leg
/// that a posted adoption replaced is carried to the posted leg.
fn active(state: &DomainState) -> Result<Vec<(OccurrenceMatchV1, Lifecycle)>, EngineError> {
    let mut active = vec![];
    for m in state.records().of::<OccurrenceMatchV1>() {
        if state.invalidated().contains_key(&m.id.into()) {
            continue;
        }
        match lifecycle(state, m.economic_leg)? {
            Lifecycle::Released => {
                if let Some(carried) = carried(state, m)? {
                    active.push((carried, Lifecycle::Posted));
                }
            }
            lifecycle => active.push((m.clone(), lifecycle)),
        }
    }
    Ok(active)
}

/// `m`, a match on a released pending leg, moved to the posted leg that
/// replaced it: the one live leg on the same account of the posted adoption
/// that names the pending adoption as its prior. It allocates the posted
/// amount when it allocated the whole pending leg or more than the posted leg
/// moves, and its own amount otherwise. An expired hold, or a posted
/// adoption with no such leg or several, carries nothing.
fn carried(
    state: &DomainState,
    m: &OccurrenceMatchV1,
) -> Result<Option<OccurrenceMatchV1>, EngineError> {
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
    let Some(posted) = adoptions().find(|a| a.prior_pending() == Some(hold.id)) else {
        return Ok(None);
    };
    let mut legs = (posted.legs.iter())
        .filter_map(|id| records.find(*id))
        .filter(|leg: &&FinancialLegV1| leg.account_id == held.account_id);
    let (Some(leg), None) = (legs.next(), legs.next()) else {
        return Ok(None);
    };
    if lifecycle(state, leg.id)? != Lifecycle::Posted
        || leg.movement.coefficient().signum() != m.amount.coefficient().signum()
    {
        return Ok(None);
    }
    let amount = if m.amount == held.movement || past(leg.movement, m.amount)?.is_some() {
        leg.movement
    } else {
        m.amount
    };
    Ok(Some(OccurrenceMatchV1 {
        economic_leg: leg.id,
        amount,
        pending: false,
        ..m.clone()
    }))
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
