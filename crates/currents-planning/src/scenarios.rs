//! Pure scenario and forecast-assumption decisions, never journal writes.
use crate::follows;
use currents_types::{
    errors::EngineError,
    ids::{AssumptionId, RecordId},
    ledger::AccountComponentV1,
    planning::{ForecastAssumptionV1, ScenarioV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::{DomainState, KindId, Revised},
    time::DateScope,
};
use std::collections::BTreeSet;

/// Saves a scenario's revisions.
pub struct ScenarioEngine;
impl ScenarioEngine {
    /// Plans `scenario` as a new revision. Every commitment and assumption it
    /// names must have a current revision.
    pub fn set(state: &DomainState, scenario: &ScenarioV1) -> Result<DecisionPlan, EngineError> {
        let records = state.records();
        for commitment in &scenario.commitments {
            if records.current(*commitment).is_none() {
                return Err(EngineError::refused("commitments").naming(*commitment));
            }
        }
        for assumption in &scenario.assumptions {
            if records.current(*assumption).is_none() {
                return Err(EngineError::refused("assumptions").naming(*assumption));
            }
        }
        let prior = prior(state, scenario.id, &scenario.revision)?;
        let record = AuthoritativeRecordV1::Scenario(scenario.clone());
        Ok(plan(record, prior, "A scenario"))
    }
}

/// Saves a forecast assumption's revisions.
pub struct AssumptionEngine;
impl AssumptionEngine {
    /// Plans `assumption` as a new revision. Its account, category and
    /// excluded legs must be in the history, and its dates may not overlap a
    /// current assumption of another identity with the same account and
    /// category.
    pub fn set(
        state: &DomainState,
        assumption: &ForecastAssumptionV1,
    ) -> Result<DecisionPlan, EngineError> {
        let records = state.records();
        if !(records.of::<AccountComponentV1>()).any(|a| a.account_id == assumption.account) {
            return Err(EngineError::refused("account"));
        }
        if let Some(category) = assumption.category
            && records.current(category).is_none()
        {
            return Err(EngineError::refused("category").naming(category));
        }
        for leg in &assumption.exclusions {
            if records.find(*leg).is_none() {
                return Err(EngineError::refused("exclusions").naming(*leg));
            }
        }
        let prior = prior(state, assumption.id, &assumption.revision)?;
        // A new revision replaces its prior, so only other identities count.
        let others: BTreeSet<AssumptionId> = (records.of::<ForecastAssumptionV1>())
            .map(|a| a.revision.identity)
            .filter(|identity| *identity != assumption.revision.identity)
            .collect();
        for identity in others {
            if let Some(other) = records.current(identity)
                && other.account == assumption.account
                && other.category == assumption.category
                && overlaps(&other.dates, &assumption.dates)
            {
                return Err(EngineError::refused("dates").naming(other.id));
            }
        }
        let record = AuthoritativeRecordV1::ForecastAssumption(assumption.clone());
        Ok(plan(record, prior, "A forecast assumption"))
    }
}

/// The ID of the revision a new record stored under `id` replaces, after
/// checking that `id` names no record and that `revision` follows the
/// current revision of its identity.
fn prior<I: KindId>(
    state: &DomainState,
    id: I,
    revision: &RevisionV1<I>,
) -> Result<Option<RecordId>, EngineError>
where
    I::Record: Revised,
{
    let records = state.records();
    if records.contains_key(&id.into()) {
        return Err(EngineError::refused("id").naming(id));
    }
    let current =
        (records.revision_entries(revision.identity).next_back()).map(|(id, p)| (id, p.revision()));
    follows(current, id, revision)?;
    Ok(current.map(|(id, _)| id))
}

/// Whether two date scopes share a day. Both ends of a scope are inclusive,
/// and a missing end is open.
fn overlaps(a: &DateScope, b: &DateScope) -> bool {
    let ordered = |start: Option<_>, end: Option<_>| start.zip(end).is_none_or(|(s, e)| s <= e);
    ordered(a.start, b.end) && ordered(b.start, a.end)
}

/// A plan that saves `record`, invalidates the revision it replaces and
/// posts nothing.
fn plan(record: AuthoritativeRecordV1, prior: Option<RecordId>, kind: &str) -> DecisionPlan {
    DecisionPlan {
        records: vec![record],
        invalidations: prior.into_iter().collect(),
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: format!("{kind} changes planning inputs only"),
        }),
    }
}
