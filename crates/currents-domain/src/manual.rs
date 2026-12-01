//! Owner observations of manual assets and liabilities (C11). An observation
//! records a dated value with its method, evidence and ownership share. It
//! posts nothing; the position query (C09) reads it.
use crate::aggregation::{Governed, governing_share};
use crate::catalog::{CatalogEngine, unit};
use crate::replay::Transition;
use currents_types::{
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    ids::CommitSeq,
    ledger::{AccountComponentV1, Lifecycle, UnitKind},
    manual::{ManualObservationV1, ManualPositionV1},
    policy::OwnershipShareV1,
    recognition::AccountOriginV1,
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::{Date, SourceValue, TemporalValue},
};
use std::collections::BTreeSet;

pub struct ManualEngine;

/// Every manual observation the state holds, in ID order.
pub(crate) fn observations(state: &DomainState) -> impl Iterator<Item = &ManualObservationV1> {
    state.records().of::<ManualObservationV1>()
}

/// The request a committed observation records.
fn request_of(observation: &ManualObservationV1) -> ManualPositionV1 {
    ManualPositionV1 {
        schema_version: observation.schema_version,
        id: observation.id,
        prior_observation: observation.prior_observation,
        component: observation.component,
        amount: observation.amount,
        as_of: observation.as_of.clone(),
        method: observation.method.clone(),
        evidence: observation.evidence.clone(),
        ownership_share: observation.ownership_share.clone(),
    }
}

/// Whether `share` is the share that governs `root` on `day`. An unknown
/// perimeter accepts any share, and a known perimeter that leaves the
/// account out accepts none.
fn governs(
    state: &DomainState,
    root: &AccountComponentV1,
    day: Date,
    share: &OwnershipShareV1,
) -> Result<bool, EngineError> {
    Ok(match governing_share(state, root, day)? {
        // Each side of a governing share comes from a `u64`, so the
        // cross products fit in a `u128`.
        Governed::Share((numerator, denominator)) => {
            let cross = |a: CommitSeq, b: i128| {
                u128::try_from(b)
                    .ok()
                    .and_then(|b| u128::from(a.0).checked_mul(b))
            };
            let left = cross(share.numerator, denominator);
            left.is_some() && left == cross(share.denominator, numerator)
        }
        Governed::Unknown => true,
        Governed::Outside => false,
    })
}

impl ManualEngine {
    /// Record an owner's dated observation of one external asset or
    /// liability. The plan holds that one observation and has no accounting
    /// effect. An observation that names a prior one replaces it.
    pub fn observe(
        state: &DomainState,
        request: &ManualPositionV1,
    ) -> Result<DecisionPlan, EngineError> {
        crate::catalog::version(request.schema_version)?;
        let Some(root) = state.records().find(request.component) else {
            return Err(EngineError::refused("component").naming(request.component));
        };
        let current = CatalogEngine::current(state, root.id)?;
        let unit = unit(state, root.unit_id)?;
        let TemporalValue::Date { civil, .. } = &request.as_of else {
            return Err(EngineError::refused("as_of"));
        };
        let mut evidence = BTreeSet::new();
        if state.records().contains_key(&request.id.into()) {
            return Err(EngineError::refused("id").naming(request.id));
        }
        // The catalog declares only assets and liabilities external.
        if current.origin != AccountOriginV1::External
            || current.catalog.lifecycle == Lifecycle::Closed
            || unit.kind == UnitKind::Security
        {
            return Err(EngineError::refused("component").naming(request.component));
        }
        if request.amount.unit_id != root.unit_id {
            return Err(EngineError::refused("amount.unit_id"));
        }
        if request.amount.scale > unit.exponent {
            return Err(EngineError::refused("amount.scale"));
        }
        if request.method.trim().is_empty() {
            return Err(EngineError::refused("method"));
        }
        if !request.evidence.iter().all(|id| {
            evidence.insert(*id)
                && matches!(
                    state.records().get(id),
                    Some(
                        AuthoritativeRecordV1::ImportReceipt(_)
                            | AuthoritativeRecordV1::ObservationVersion(_)
                    )
                )
        }) {
            return Err(EngineError::refused("evidence"));
        }
        if let SourceValue::Known(share) = &request.ownership_share
            && (share.denominator.0 == 0
                || share.numerator > share.denominator
                || !governs(state, root, *civil, share)?)
        {
            return Err(EngineError::refused("ownership_share"));
        }
        // A revision names the current observation of the same component, so
        // a revision chain never forks.
        if let Some(prior) = request.prior_observation {
            let same = state
                .records()
                .find(prior)
                .is_some_and(|o| o.component == request.component);
            if !same || observations(state).any(|o| o.prior_observation == Some(prior)) {
                return Err(EngineError::refused("prior_observation").naming(prior));
            }
        }
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::ManualObservation(
                ManualObservationV1 {
                    id: request.id,
                    schema_version: request.schema_version,
                    prior_observation: request.prior_observation,
                    component: request.component,
                    amount: request.amount,
                    as_of: request.as_of.clone(),
                    method: request.method.clone(),
                    evidence: request.evidence.clone(),
                    ownership_share: request.ownership_share.clone(),
                },
            )],
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Manual observation only".into(),
            }),
        })
    }
}

/// Replay admits `observation` only as the plan `observe` derives again
/// from the prior prefix. The next projection must hold exactly this record,
/// and no other observation in it may replace the same prior one.
pub(crate) fn readmit(
    transition: &mut Transition,
    observation: &ManualObservationV1,
) -> Result<DecisionPlan, EngineError> {
    let next = transition.next();
    let held = next.records().find(observation.id) == Some(observation);
    let forks = observation.prior_observation.is_some_and(|replaced| {
        observations(next)
            .filter(|o| o.prior_observation == Some(replaced))
            .count()
            != 1
    });
    if !held || forks {
        return Err(EngineError::refused("id").naming(observation.id));
    }
    ManualEngine::observe(transition.prior(), &request_of(observation))
}
