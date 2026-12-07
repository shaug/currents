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
    ids::{CommitmentId, LegId, PlannedLegId, RecordId},
    ledger::{FinancialLegV1, RecognitionKind},
    planning::{
        OccurrenceKeyV1, OccurrenceMatchV1, OccurrenceV1, PlanningAmountsV1, StartingInclusionV1,
    },
    recognition::ActivityAdoptionV1,
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{Date, DateBasis},
};
use std::collections::{BTreeMap, BTreeSet};

pub struct MatchEngine;

/// The active key of a stored occurrence key, or `None` when a later
/// commitment revision skipped or retired that occurrence. The service
/// builds it from the commitment's revisions with `resolve_occurrence`.
pub type ActiveKey<'a> =
    &'a dyn Fn(&OccurrenceKeyV1) -> Result<Option<OccurrenceKeyV1>, EngineError>;

/// Where an economic leg stands in its lifecycle now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lifecycle {
    /// A live Activity recognition lists the leg.
    Posted,
    /// A pending adoption lists the leg, and no expiry or posted adoption
    /// has consumed that adoption.
    Pending,
    /// Neither: the leg was reversed, expired or replaced by a posted leg.
    /// Its matches consume nothing, except those a posted leg carries.
    Released,
}

/// How an active match stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    /// On a posted leg.
    Posted,
    /// On a pending leg.
    Pending,
    /// Carried from a hold to the posted leg that replaced it.
    Carried,
    /// On a hold that posted as several legs that could each carry it. It
    /// keeps its own leg and amount, and its inclusion is unknown, until a
    /// match on one of those legs versions it.
    Unresolved,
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
    /// the leg together cannot allocate more than the leg moves, and an
    /// unresolved match counts against each leg that could resolve it. A
    /// match with the same occurrence, planned leg and economic leg is the
    /// allocation's next version and invalidates the one before it,
    /// including a pending match that the posted leg carries or that stays
    /// unresolved on its hold, and one stored under a key that `key` maps to
    /// the occurrence's. A next version with amount zero releases the match:
    /// it allocates nothing and is not active, but when no active match
    /// holds the allocation, the latest zero version on the economic leg is
    /// the prior of the next match. A zero amount with no active prior is
    /// refused. A stored match decides no starting inclusion, so
    /// `inclusion` must be `Unknown`. It reads only the matches on the
    /// economic leg, the hold legs it replaced and the legs those holds
    /// posted as, so matches on other legs add nothing to its cost.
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
        // A hold of several legs on one account is matched once it posts.
        if lifecycle == Lifecycle::Pending && hold_legs_on_account(state, leg) > 1 {
            return Err(EngineError::refused("economic_leg"));
        }
        let expected = base(&planned.amounts);
        let sign = m.amount.coefficient().signum();
        // A zero amount has no direction to check.
        if m.amount.unit_id() != leg.movement.unit_id()
            || m.amount.unit_id() != expected.unit_id()
            || (sign != 0
                && (sign != leg.movement.coefficient().signum()
                    || sign != expected.coefficient().signum()))
        {
            return Err(EngineError::refused("amount"));
        }
        let mut stored = BTreeMap::new();
        for id in touching(state, leg)? {
            stored.extend(state.records().matching(id).map(|m| (m.id, m)));
        }
        let active = active(state, key, stored.into_values())?;
        let mut prior = None;
        for (a, standing) in &active {
            if a.occurrence != m.occurrence || a.planned_leg != m.planned_leg {
                continue;
            }
            if a.economic_leg == m.economic_leg
                || (*standing == Standing::Unresolved
                    && matched_legs(state, a)?.contains(&m.economic_leg))
            {
                prior = Some((a.id, a.allocation_version));
                break;
            }
        }
        if prior.is_none() {
            if sign == 0 {
                return Err(EngineError::refused("amount"));
            }
            prior = released(state, m, key)?.map(|z| (z.id, z.allocation_version));
        }
        let version = prior.map_or(Some(1), |(_, version)| version.checked_add(1));
        if version != Some(m.allocation_version) {
            return Err(EngineError::refused("allocation_version"));
        }
        // An unresolved match counts against every posted leg that could
        // resolve it.
        let mut allocated = m.amount;
        for (a, standing) in &active {
            if Some(a.id) == prior.map(|(id, _)| id) {
                continue;
            }
            let on_leg = a.economic_leg == m.economic_leg
                || (*standing == Standing::Unresolved
                    && matched_legs(state, a)?.contains(&m.economic_leg));
            if on_leg {
                allocated = allocated.checked_add(&a.amount, "amount")?;
            }
        }
        if past(leg.movement, allocated)?.is_some() {
            return Err(EngineError::refused("amount"));
        }
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::OccurrenceMatch(m.clone())],
            invalidations: prior.map(|(id, _)| id.into()).into_iter().collect(),
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "An occurrence match changes planning expectations only".into(),
            }),
        })
    }

    /// The starting-balance inclusion map at `boundary`: each active match,
    /// in ID order, with `pending` and `inclusion` decided for it there. Each
    /// names its occurrence's active key, which `key` gives, and a match
    /// whose occurrence was skipped or retired is not active. A pending match
    /// that a posted leg carries names that leg and amount. A posted or
    /// statement balance holds the posted legs dated on or before its day and
    /// no pending leg. An available balance may already hold a pending leg
    /// dated by then, so that leg's inclusion is unknown, and so is a posted
    /// leg's whose hold is dated by then and whose posting is not, however
    /// its match came to name it. A leg
    /// with no civil date by the boundary's basis, a match whose hold posted
    /// as several legs, and every leg against a balance of another kind are
    /// unknown too.
    pub fn inclusion_map(
        state: &DomainState,
        boundary: &StartingBoundary,
        key: ActiveKey<'_>,
    ) -> Result<Vec<OccurrenceMatchV1>, EngineError> {
        use BalanceKindV1::{Available, Posted, Statement};
        use StartingInclusionV1::{AfterStartingBoundary, IncludedInStartingBalance, Unknown};
        let mut map = vec![];
        let dated = |leg: &FinancialLegV1| civil_date(boundary.basis, &leg.effective, &leg.posting);
        // The map holds every active match, so it reads every stored match.
        // It reads them by kind rather than through the leg index, which
        // would only list the same matches leg by leg and need re-sorting
        // into ID order.
        let stored = state.records().of::<OccurrenceMatchV1>();
        for (m, standing) in active(state, key, stored)? {
            let leg: &FinancialLegV1 = (state.records().find(m.economic_leg))
                .ok_or_else(|| EngineError::refused("economic_leg").naming(m.id))?;
            let day = dated(leg);
            let pending = match standing {
                Standing::Pending => true,
                Standing::Unresolved => m.pending,
                Standing::Posted | Standing::Carried => false,
            };
            let held_by_then = matches!(standing, Standing::Posted | Standing::Carried)
                && (holds(state, leg).into_iter())
                    .any(|hold| dated(hold).is_none_or(|d| d <= boundary.as_of));
            let inclusion = match (boundary.kind, day) {
                _ if standing == Standing::Unresolved => Unknown,
                (Available, Some(day)) if day > boundary.as_of && held_by_then => Unknown,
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

/// Each match of `stored` that is not invalidated or zero, whose occurrence
/// `key` still resolves and whose economic leg is not released, with how it
/// stands, in ID order. `stored` comes in ID order, and what a match takes is
/// right when `stored` holds every match on the legs `touching` names for
/// its leg.
/// Each names its occurrence's active key. A match on a hold that posted as
/// one live leg on the hold's account and in its direction is carried to that
/// leg, with the posted amount when it allocated the whole hold or more than
/// the posted leg moves, and its own amount otherwise. A hold that posted as
/// several such legs leaves its match unresolved, and one that posted as
/// none, or expired, releases it.
///
/// No leg's matches ever allocate more than it moves, whatever revisions,
/// postings and corrections came before. Each match takes at most what its
/// leg has left: matches on their own legs first, then carried ones, each in
/// ID order. The unresolved matches of one hold together take at most what
/// those legs have left between them. A match with nothing left is not
/// active.
fn active<'s>(
    state: &DomainState,
    key: ActiveKey<'_>,
    stored: impl IntoIterator<Item = &'s OccurrenceMatchV1>,
) -> Result<Vec<(OccurrenceMatchV1, Standing)>, EngineError> {
    let mut active = vec![];
    let mut used = Used::default();
    let mut released = vec![];
    // Each stored key resolves once, however many matches name it.
    let mut keys: BTreeMap<(CommitmentId, u32, u64), Option<OccurrenceKeyV1>> = BTreeMap::new();
    for stored in stored {
        if state.invalidated().contains_key(&stored.id.into()) || stored.amount.coefficient() == 0 {
            continue;
        }
        let k = &stored.occurrence;
        let slot = (k.commitment_id, k.series_generation, k.ordinal.0);
        let resolved = match keys.get(&slot) {
            Some(resolved) => resolved.clone(),
            None => {
                let resolved = key(k)?;
                keys.insert(slot, resolved.clone());
                resolved
            }
        };
        let Some(occurrence) = resolved else {
            continue;
        };
        let m = OccurrenceMatchV1 {
            occurrence,
            ..stored.clone()
        };
        let standing = match lifecycle(state, m.economic_leg)? {
            Lifecycle::Released => {
                released.push(m);
                continue;
            }
            Lifecycle::Posted => Standing::Posted,
            Lifecycle::Pending => Standing::Pending,
        };
        let leg: &FinancialLegV1 = (state.records().find(m.economic_leg))
            .ok_or_else(|| EngineError::refused("economic_leg").naming(m.id))?;
        let Some(amount) = used.take(leg.id, leg.movement, m.amount)? else {
            continue;
        };
        active.push((OccurrenceMatchV1 { amount, ..m }, standing));
    }
    for m in released {
        let sign = m.amount.coefficient().signum();
        let Some((held, legs)) = successors(state, m.economic_leg, sign)? else {
            continue;
        };
        match legs.as_slice() {
            [] => {}
            [leg] => {
                let wanted = if m.amount == held.movement || past(leg.movement, m.amount)?.is_some()
                {
                    leg.movement
                } else {
                    m.amount
                };
                if let Some(amount) = used.take(leg.id, leg.movement, wanted)? {
                    let carried = OccurrenceMatchV1 {
                        economic_leg: leg.id,
                        amount,
                        pending: false,
                        ..m
                    };
                    active.push((carried, Standing::Carried));
                }
            }
            _ => {
                // The hold's leg stands for what its posted legs have left.
                let mut room = Amount::zero(held.movement.unit_id());
                for leg in &legs {
                    room = room.checked_add(&used.left(leg.id, leg.movement)?, "amount")?;
                }
                if let Some(amount) = used.take(held.id, room, m.amount)? {
                    active.push((OccurrenceMatchV1 { amount, ..m }, Standing::Unresolved));
                }
            }
        }
    }
    active.sort_by_key(|(m, _)| m.id);
    Ok(active)
}

/// The zero version on `m`'s economic leg that released the allocation of
/// `m`'s occurrence and planned leg: one not invalidated whose stored key
/// `key` maps to `m`'s. Versions of one allocation form a chain, so at most
/// one is not invalidated; the latest is taken.
fn released<'s>(
    state: &'s DomainState,
    m: &OccurrenceMatchV1,
    key: ActiveKey<'_>,
) -> Result<Option<&'s OccurrenceMatchV1>, EngineError> {
    let mut found: Option<&OccurrenceMatchV1> = None;
    for z in state.records().matching(m.economic_leg) {
        if z.amount.coefficient() != 0
            || z.planned_leg != m.planned_leg
            || state.invalidated().contains_key(&z.id.into())
            || found.is_some_and(|f| f.allocation_version >= z.allocation_version)
        {
            continue;
        }
        if key(&z.occurrence)?.as_ref() == Some(&m.occurrence) {
            found = Some(z);
        }
    }
    Ok(found)
}

/// What active matches have taken of each leg so far.
#[derive(Default)]
struct Used(BTreeMap<LegId, Amount>);
impl Used {
    /// What is left of `movement`, the most leg `id` can give, in its
    /// direction; zero when nothing is.
    fn left(&self, id: LegId, movement: Amount) -> Result<Amount, EngineError> {
        let taken = self.0.get(&id).copied();
        let taken = taken.unwrap_or(Amount::zero(movement.unit_id()));
        let left = movement.checked_add(&taken.checked_neg()?, "amount")?;
        Ok(
            if left.coefficient().signum() == movement.coefficient().signum() {
                left
            } else {
                Amount::zero(movement.unit_id())
            },
        )
    }
    /// Take `wanted` from leg `id`, capped at what is left of `movement`.
    /// `None` when nothing is left.
    fn take(
        &mut self,
        id: LegId,
        movement: Amount,
        wanted: Amount,
    ) -> Result<Option<Amount>, EngineError> {
        let left = self.left(id, movement)?;
        if left.coefficient() == 0 {
            return Ok(None);
        }
        let amount = if past(left, wanted)?.is_some() {
            left
        } else {
            wanted
        };
        let taken = match self.0.get(&id) {
            Some(taken) => taken.checked_add(&amount, "amount")?,
            None => amount,
        };
        self.0.insert(id, taken);
        Ok(Some(amount))
    }
}

/// The legs a match allocates now: its own, or the posted legs that could
/// carry it from its hold. None when the match consumes nothing.
pub(crate) fn matched_legs(
    state: &DomainState,
    m: &OccurrenceMatchV1,
) -> Result<Vec<LegId>, EngineError> {
    Ok(match lifecycle(state, m.economic_leg)? {
        Lifecycle::Released => {
            (successors(state, m.economic_leg, m.amount.coefficient().signum())?)
                .map_or_else(Vec::new, |(_, legs)| {
                    legs.iter().map(|leg| leg.id).collect()
                })
        }
        _ => vec![m.economic_leg],
    })
}

/// The commitment of each active match, by each leg the match allocates now.
/// `key` gives each stored occurrence key's active key.
pub(crate) fn commitments_by_leg(
    state: &DomainState,
    key: ActiveKey<'_>,
) -> Result<BTreeMap<LegId, BTreeSet<CommitmentId>>, EngineError> {
    let mut by_leg: BTreeMap<LegId, BTreeSet<CommitmentId>> = BTreeMap::new();
    let stored = state.records().of::<OccurrenceMatchV1>();
    for (m, _) in active(state, key, stored)? {
        for leg in matched_legs(state, &m)? {
            by_leg
                .entry(leg)
                .or_default()
                .insert(m.occurrence.commitment_id);
        }
    }
    Ok(by_leg)
}

/// The hold leg `leg`, the leg of a match whose amount has sign `sign`, and
/// the live legs on the hold's account and in that direction of every posted
/// adoption that names the hold's adoption as its prior. `None` when the leg
/// is no hold's, or the hold expired.
fn successors(
    state: &DomainState,
    leg: LegId,
    sign: i128,
) -> Result<Option<(&FinancialLegV1, Vec<&FinancialLegV1>)>, EngineError> {
    let records = state.records();
    let Some(held) = records.find(leg) else {
        return Ok(None);
    };
    let held: &FinancialLegV1 = held;
    let Some(hold) = records.adopting(held.id).find(|a| a.status.is_pending()) else {
        return Ok(None);
    };
    let mut posted = vec![];
    for record in records.consuming(hold.id) {
        match record {
            AuthoritativeRecordV1::PendingExpiry(_) => return Ok(None),
            AuthoritativeRecordV1::ActivityAdoption(a) => posted.push(a),
            _ => {}
        }
    }
    let mut legs = vec![];
    for id in posted.into_iter().flat_map(|a| &a.legs) {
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
    Ok(Some((held, legs)))
}

/// The legs whose matches decide what each match on live leg `leg` takes:
/// the leg itself, the hold legs it replaced and the legs those holds posted
/// as. A match takes from its own leg, from the one posted leg it is carried
/// to, or, unresolved, from its hold leg with room from each of the hold's
/// posted legs, so no match on another leg changes what these take.
fn touching(state: &DomainState, leg: &FinancialLegV1) -> Result<BTreeSet<LegId>, EngineError> {
    let sign = leg.movement.coefficient().signum();
    let mut legs = BTreeSet::from([leg.id]);
    for held in holds(state, leg) {
        legs.insert(held.id);
        if let Some((_, posted)) = successors(state, held.id, sign)? {
            legs.extend(posted.into_iter().map(|p| p.id));
        }
    }
    Ok(legs)
}

/// The hold legs that posted leg `leg` replaced: the legs on its account
/// and in its direction of the pending adoption its posted adoption names as
/// its prior.
fn holds<'s>(state: &'s DomainState, leg: &FinancialLegV1) -> Vec<&'s FinancialLegV1> {
    let records = state.records();
    let sign = leg.movement.coefficient().signum();
    (records.adopting(leg.id))
        .find(|a| a.posted().is_some())
        .and_then(ActivityAdoptionV1::prior_pending)
        .and_then(|id| records.find(id))
        .map_or_else(Vec::new, |hold: &ActivityAdoptionV1| {
            (hold.legs.iter())
                .filter_map(|id| records.find(*id))
                .filter(|h: &&FinancialLegV1| {
                    h.account_id == leg.account_id && h.movement.coefficient().signum() == sign
                })
                .collect()
        })
}

/// How many legs on `leg`'s account the pending adoption that lists `leg`
/// holds.
fn hold_legs_on_account(state: &DomainState, leg: &FinancialLegV1) -> usize {
    let records = state.records();
    (records.adopting(leg.id))
        .find(|a| a.status.is_pending())
        .map_or(0, |hold| {
            (hold.legs.iter())
                .filter_map(|id| records.find(*id))
                .filter(|h: &&FinancialLegV1| h.account_id == leg.account_id)
                .count()
        })
}

/// The lifecycle of `leg` in `state`, whose accounting index must be current.
pub(crate) fn lifecycle(state: &DomainState, leg: LegId) -> Result<Lifecycle, EngineError> {
    let reversed = &current_index(state)?.reversed;
    let records = state.records();
    if (records.listing(leg))
        .any(|r| r.kind == RecognitionKind::Activity && !reversed.contains(&r.id))
    {
        return Ok(Lifecycle::Posted);
    }
    let pending = records.adopting(leg).find(|a| a.status.is_pending());
    Ok(match pending {
        Some(a) if records.consuming(a.id).next().is_none() => Lifecycle::Pending,
        _ => Lifecycle::Released,
    })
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
