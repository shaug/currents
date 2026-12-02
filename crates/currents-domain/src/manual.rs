//! Owner observations of manual assets and liabilities (C11). An observation
//! records a dated value with its method, evidence and ownership share. It
//! posts nothing; the position query (C09) reads it.
use crate::aggregation::{Governed, governing_share};
use crate::catalog::{CatalogEngine, unit};
use crate::replay::Transition;
use currents_types::{
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    ids::Fraction,
    ledger::{AccountComponentV1, Lifecycle, UnitKind},
    manual::{ManualObservationV1, ManualPositionV1},
    recognition::AccountOriginV1,
    records::{AuthoritativeRecordV1, RevisionV1},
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
        id: observation.id,
        prior_observation: observation.revision.prior,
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
    share: Fraction,
) -> Result<bool, EngineError> {
    Ok(match governing_share(state, root, day)? {
        // Each side of a governing share comes from an `i64`, so the
        // cross products fit in an `i128`.
        Governed::Share((numerator, denominator)) => {
            i128::from(share.numerator()).checked_mul(denominator)
                == i128::from(share.denominator()).checked_mul(numerator)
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
        if request.amount.unit_id() != root.unit_id {
            return Err(EngineError::refused("amount.unit_id"));
        }
        if request.amount.scale() > unit.exponent {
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
            && (!share.is_share() || !governs(state, root, *civil, *share)?)
        {
            return Err(EngineError::refused("ownership_share"));
        }
        // A revision names the current observation of the same component.
        let revision = match request.prior_observation {
            None => RevisionV1::first(request.id),
            Some(prior) => state
                .records()
                .find(prior)
                .filter(|o| o.component == request.component)
                .and_then(|o| state.records().current(o.revision.identity))
                .filter(|current| current.id == prior)
                .and_then(|current| current.revision.after(prior))
                .ok_or_else(|| EngineError::refused("prior_observation").naming(prior))?,
        };
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::ManualObservation(
                ManualObservationV1 {
                    id: request.id,
                    revision,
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
/// from the prior prefix. The next projection must hold exactly this record.
pub(crate) fn readmit(
    transition: &mut Transition,
    observation: &ManualObservationV1,
) -> Result<DecisionPlan, EngineError> {
    let next = transition.next();
    if next.records().find(observation.id) != Some(observation) {
        return Err(EngineError::refused("id").naming(observation.id));
    }
    ManualEngine::observe(transition.prior(), &request_of(observation))
}
