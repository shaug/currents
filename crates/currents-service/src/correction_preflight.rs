//! Exact-prefix trusted-host verification of a standalone correction. The
//! `CorrectRecognition` route commits through `Service::execute` instead.
use currents_domain::correction::CorrectionEngine;
use currents_storage::Writer;
use currents_types::{
    accounting::{AccountingBatchV1, AccountingPrefixV1},
    errors::{EngineError, ErrorClass},
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan},
    state::DomainState,
};

/// Verify a standalone correction against an independently verified prior and
/// current authority tip. This is read-only; the writer must still recheck
/// exact preconditions inside the authority transaction before applying it.
pub fn verify_correction_preflight(
    prior: &DomainState,
    trusted_tip: &AccountingPrefixV1,
    plan: &DecisionPlan,
    frozen: &AccountingBatchV1,
) -> Result<(), EngineError> {
    if prior.accounting().map(|index| &index.prefix) != Some(trusted_tip) {
        return Err(crate::admission::error(ErrorClass::IntegrityFailure));
    }
    if &frozen.preconditions != trusted_tip {
        return Err(EngineError::refused("frozen_batch.preconditions"));
    }
    // The plan derived again holds exactly the plan's records.
    let [
        AuthoritativeRecordV1::RecognitionCorrectionRevision(revision),
        records @ ..,
    ] = plan.records.as_slice()
    else {
        return Err(EngineError::refused("decision_plan.records"));
    };
    let AccountingIntent::Corrections(corrections) = &plan.accounting else {
        return Err(EngineError::refused("decision_plan.accounting"));
    };
    let [request] = corrections.as_slice() else {
        return Err(EngineError::refused("decision_plan.accounting"));
    };
    if CorrectionEngine::readmit(prior, revision, request, records)? != *plan {
        return Err(EngineError::refused("decision_plan"));
    }
    Writer::verify_correction_freeze(prior, plan, frozen)
}

/// Synthetic qualification of the trusted-host composition, never a dispatcher.
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub async fn synthetic_commit_verified_correction(
    writer: &Writer,
    prepared: currents_storage::PreparedCommit,
) -> Result<currents_storage::CommitReceipt, currents_storage::CommitFailure> {
    use currents_storage::CommitFailure::DefinitelyRolledBack;
    let (trusted_tip, mut prior) = crate::verified_prefix::trusted_prior(writer, &prepared)
        .await
        .map_err(DefinitelyRolledBack)?;
    verify_correction_preflight(
        &prior.state,
        &trusted_tip,
        &prepared.decision_plan,
        &prepared.frozen_batch,
    )
    .map_err(DefinitelyRolledBack)?;
    crate::verified_prefix::commit_checked(writer, &trusted_tip, &mut prior, prepared).await
}
