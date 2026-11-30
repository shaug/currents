//! Explicit owner expiry of pending evidence. Never a clock, deletion or refund.
use crate::recognition::RecognitionEngine;
use currents_types::{
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    ids::RecordId,
    ledger::{AuthorityKind, DecisionKind},
    recognition::PendingExpiryV1,
    records::AuthoritativeRecordV1,
    state::DomainState,
};

pub struct PendingExpiryEngine;

pub(crate) fn validate(state: &DomainState, expiry: &PendingExpiryV1) -> Result<(), EngineError> {
    if expiry.schema_version != 1 {
        return Err(EngineError::version());
    }
    if RecordId::from(expiry.id) == expiry.pending_adoption.into() {
        return Err(EngineError::refused("id").naming(expiry.id));
    }
    if expiry.interpretation.authority != AuthorityKind::Owner {
        return Err(EngineError::refused("interpretation.authority"));
    }
    if expiry.interpretation.kind != DecisionKind::Interpretation {
        return Err(EngineError::refused("interpretation.kind"));
    }
    if expiry.interpretation.reason.trim().is_empty() || expiry.interpretation.reason.len() > 4096 {
        return Err(EngineError::refused("interpretation.reason"));
    }
    if expiry.interpretation.evidence.len() > 16384 {
        return Err(EngineError::refused("interpretation.evidence"));
    }
    let Some(pending) = state.records().find(expiry.pending_adoption) else {
        return Err(EngineError::refused("pending_adoption").naming(expiry.pending_adoption));
    };
    if pending.id != expiry.pending_adoption || !pending.status.is_pending() {
        return Err(EngineError::refused("pending_adoption").naming(pending.id));
    }
    let Some(policy) = state
        .dataset_policies()
        .get(&(expiry.governing_policy.id, expiry.governing_policy.version))
    else {
        return Err(EngineError::refused("governing_policy.id").naming(expiry.governing_policy.id));
    };
    if policy.id != expiry.governing_policy.id
        || policy.version == 0
        || policy.version != expiry.governing_policy.version
    {
        return Err(EngineError::refused("governing_policy.version").naming(policy.id));
    }
    for id in &expiry.interpretation.evidence {
        if !matches!(
            state.records().get(id),
            Some(
                AuthoritativeRecordV1::ObservationVersion(_)
                    | AuthoritativeRecordV1::ImportReceipt(_)
                    | AuthoritativeRecordV1::AddressedParseProduct(_)
            )
        ) {
            return Err(EngineError::refused("interpretation.evidence").naming(*id));
        }
    }
    Ok(())
}
impl PendingExpiryEngine {
    /// Owner chooses expiry explicitly. An incomplete feed or tombstone cannot
    /// call this without a new authorized interpretation of this exact target.
    pub fn expire(
        state: &DomainState,
        expiry: &PendingExpiryV1,
    ) -> Result<DecisionPlan, EngineError> {
        validate(state, expiry)?;
        if state.records().contains_key(&expiry.id.into())
            || !RecognitionEngine::pending(state)?
                .iter()
                .any(|p| p.id == expiry.pending_adoption)
        {
            return Err(EngineError::refused("id").naming(expiry.id));
        }
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::PendingExpiry(expiry.clone())],
            invalidations: vec![expiry.pending_adoption.into()],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Explicit pending evidence expiry; no financial reversal".into(),
            }),
        })
    }
}
