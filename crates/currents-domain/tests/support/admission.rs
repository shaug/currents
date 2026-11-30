//! Commits admitted as the service admits them: domain replay, the C05 native
//! index and its correspondence, then the recognition and association audits.
//! Include it beside `support/recognition.rs` as `fixture`.
use super::fixture::id;
use currents_accounting::AccountingAdapter;
use currents_domain::{ReplayEngine, associations::IdentityEngine, recognition::RecognitionEngine};
use currents_types::*;
use sha2::{Digest as _, Sha256};

/// One proposed commit and the frozen operations its manifest names.
pub struct Candidate {
    pub commit: DomainCommitV1,
    bytes: Vec<u8>,
    batch: AccountingBatchV1,
}

/// The commit after `state` that holds `records`, the manifest of `batch` and
/// the invalidations its result records.
fn candidate(
    state: &DomainState,
    mut records: Vec<AuthoritativeRecordV1>,
    invalidations: &[RecordId],
    batch: AccountingBatchV1,
) -> Candidate {
    let seq = CommitSeq(state.through.0 + 1);
    let n = u32::try_from(seq.0).unwrap();
    let manifest = AccountingAdapter::manifest(id(5000 + n), &batch).unwrap();
    records.push(AuthoritativeRecordV1::FrozenAccountingManifest(manifest));
    let mut commit = DomainCommitV1 {
        seq,
        previous_digest: state.domain_digest,
        records,
        decisions: vec![],
        native_head_after: NativeHead {
            semantics_version: 1,
            checkpoint: Digest([u8::try_from(seq.0 % 256).unwrap(); 32]),
        },
        command_result: CommandResultV1 {
            command_id: id::<CommandId>(6000 + n),
            digest: Digest([9; 32]),
            state: CommandState::Committed,
            commit: Some(seq),
            effects: EffectsV1 {
                records: vec![],
                accounts: vec![],
                amounts: vec![],
                invalidations: invalidations.to_vec(),
            },
            health: vec![],
        },
        digest: Digest([0; 32]),
    };
    if batch.operations.is_empty() {
        commit.native_head_after = state
            .accounting
            .as_ref()
            .unwrap()
            .prefix
            .native_head
            .clone();
    }
    commit.digest =
        Digest(Sha256::digest(serde_json_canonicalizer::to_vec(&commit).unwrap()).into());
    let bytes = AccountingAdapter::instruction_bytes(&batch).unwrap();
    Candidate {
        commit,
        bytes,
        batch,
    }
}

/// The commit of `plan` after `state`.
pub fn planned(state: &DomainState, plan: &DecisionPlan) -> Candidate {
    let batch = AccountingAdapter::freeze(&plan.accounting, state).unwrap();
    candidate(state, plan.records.clone(), &plan.invalidations, batch)
}

/// The state after admitting `c`, or the first refusal.
pub fn admit(state: &DomainState, c: &Candidate) -> Result<DomainState, EngineError> {
    let mut projection = state.clone();
    ReplayEngine::apply(&mut projection, &c.commit)?;
    let mut native = state.clone();
    AccountingAdapter::advance_index(&mut native, &c.commit, &c.bytes)?;
    let index = native
        .accounting
        .ok_or_else(|| EngineError::refused("accounting"))?;
    AccountingAdapter::verify_correspondence(&c.commit, &c.batch, &index)?;
    projection.accounting = Some(index);
    RecognitionEngine::audit(&projection)?;
    IdentityEngine::audit(&projection)?;
    Ok(projection)
}

/// The state after committing and admitting `plan`.
pub fn admitted(state: &DomainState, plan: &DecisionPlan) -> DomainState {
    admit(state, &planned(state, plan)).unwrap()
}
