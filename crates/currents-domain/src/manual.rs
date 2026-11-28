//! Owner observations of manual assets and liabilities (C11). An observation
//! records a dated value with its method, evidence and ownership share. It
//! posts nothing and changes no position.
use crate::catalog::{CatalogEngine, unit};
use crate::policy::PolicyEngine;
use currents_types::*;
use std::collections::BTreeSet;

pub struct ManualEngine;

fn invalid() -> EngineError {
    EngineError::invalid()
}

fn observations(state: &DomainState) -> impl Iterator<Item = &ManualObservationV1> {
    state.records.values().filter_map(|record| match record {
        AuthoritativeRecordV1::ManualObservation(observation) => Some(observation),
        _ => None,
    })
}

/// The request a committed observation records.
fn request_of(observation: &ManualObservationV1) -> RecordManualPositionV1 {
    RecordManualPositionV1 {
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

/// Whether `share` is the share that governs `root` on `day`: the governing
/// perimeter's entry for its account, or the catalog share when no revision
/// sets the perimeter. An unknown perimeter accepts any share, and a known
/// perimeter that leaves the account out accepts none.
fn governs(
    state: &DomainState,
    root: &AccountComponentV1,
    day: Date,
    share: &OwnershipShareV1,
) -> Result<bool, EngineError> {
    let (numerator, denominator) = match PolicyEngine::governing(state, day)?.ownership_perimeter {
        PolicySettingV1::NotSet => (root.ownership.numerator, root.ownership.denominator),
        PolicySettingV1::Set {
            value: SourceValue::Known(entries),
            ..
        } => match entries.iter().find(|e| e.account_id == root.account_id) {
            Some(entry) => (entry.numerator, entry.denominator),
            None => return Ok(false),
        },
        PolicySettingV1::Set { .. } => return Ok(true),
    };
    let wide = |n: CommitSeq| u128::from(n.0);
    Ok(wide(share.numerator).checked_mul(wide(denominator))
        == wide(numerator).checked_mul(wide(share.denominator)))
}

impl ManualEngine {
    /// Record an owner's dated observation of one external asset or
    /// liability. The plan holds that one observation and has no accounting
    /// effect. An observation that names a prior one replaces it.
    pub fn observe(
        state: &DomainState,
        request: &RecordManualPositionV1,
    ) -> Result<DecisionPlan, EngineError> {
        crate::catalog::version(request.schema_version)?;
        let Some(AuthoritativeRecordV1::AccountComponent(root)) =
            state.records.get(&request.component)
        else {
            return Err(invalid());
        };
        let current = CatalogEngine::current(state, root.id)?;
        let unit = unit(state, root.unit_id)?;
        let TemporalValue::Date { civil, .. } = &request.as_of else {
            return Err(invalid());
        };
        let mut evidence = BTreeSet::new();
        if request.id.0.is_nil()
            || state.records.contains_key(&request.id)
            // The catalog declares only assets and liabilities external.
            || current.origin != AccountOriginV1::External
            || current.catalog.lifecycle == Lifecycle::Closed
            || unit.kind == UnitKind::Security
            || request.amount.unit_id != root.unit_id
            || request.amount.scale > unit.exponent
            || request.method.trim().is_empty()
            || !request.evidence.iter().all(|id| {
                evidence.insert(*id)
                    && matches!(
                        state.records.get(id),
                        Some(
                            AuthoritativeRecordV1::ImportReceipt(_)
                                | AuthoritativeRecordV1::ObservationVersion(_)
                        )
                    )
            })
        {
            return Err(invalid());
        }
        if let SourceValue::Known(share) = &request.ownership_share
            && (share.denominator.0 == 0
                || share.numerator > share.denominator
                || !governs(state, root, *civil, share)?)
        {
            return Err(invalid());
        }
        // A revision names the current observation of the same component, so
        // a revision chain never forks.
        if let Some(prior) = request.prior_observation {
            let same = matches!(
                state.records.get(&prior),
                Some(AuthoritativeRecordV1::ManualObservation(o)) if o.component == request.component
            );
            if !same || observations(state).any(|o| o.prior_observation == Some(prior)) {
                return Err(invalid());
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
/// from the prior prefix. The projection must hold exactly this record, and
/// no other observation in it may replace the same prior one.
pub(crate) fn readmit(
    prior: &DomainState,
    next: &DomainState,
    observation: &ManualObservationV1,
) -> Result<DecisionPlan, EngineError> {
    let held = matches!(
        next.records.get(&observation.id),
        Some(AuthoritativeRecordV1::ManualObservation(o)) if o == observation
    );
    let forks = observation.prior_observation.is_some_and(|replaced| {
        observations(next)
            .filter(|o| o.prior_observation == Some(replaced))
            .count()
            != 1
    });
    if !held || forks {
        return Err(invalid());
    }
    ManualEngine::observe(prior, &request_of(observation))
}
