//! Verified projections rebuilt from the same writer's retained history,
//! without a replay destination.
use crate::admission::error;
use currents_domain::audit_trail::AuditTrail;
use currents_storage::Writer;
#[cfg(feature = "synthetic-test-fixtures")]
use currents_types::{
    accounting::AccountingIndexV1,
    ids::{CommitSeq, Digest},
    records::AuthoritativeRecordV1,
};
use currents_types::{
    accounting::AccountingPrefixV1,
    errors::{EngineError, ErrorClass},
    state::DomainState,
};

/// A verified projection and the trail of its recognition and identity
/// audits.
#[derive(Debug)]
pub(crate) struct Verified {
    pub(crate) state: DomainState,
    pub(crate) trail: AuditTrail,
}

/// Bounded synthetic pre-write proof for corrections.
/// Load only an authenticated existing prefix; caller-provided projections
/// are never inputs. No recording, staging, or destination is performed.
/// `current` is the writer's audited prefix, read by the caller.
#[cfg(feature = "synthetic-test-fixtures")]
async fn rehydrate(
    writer: &Writer,
    current: &AccountingPrefixV1,
    wanted: &AccountingPrefixV1,
) -> Result<DomainState, EngineError> {
    // The trusted tip and the history it is read from must agree.
    let integrity = || error(ErrorClass::IntegrityFailure);
    if wanted.through == CommitSeq(0)
        || wanted.through.0 > current.through.0
        || (wanted.through == current.through && wanted != current)
    {
        return Err(integrity());
    }
    let source = writer.retained_history();
    let mut stream = source.stream_prefix(wanted.through).await?;
    let first = stream.next().await?.ok_or_else(integrity)?;
    // Synthetic writer qualification intentionally supports a history that
    // starts with its retained C05 genesis declaration, not guessed metadata.
    let Some(genesis) = first.records.iter().find_map(|record| match record {
        AuthoritativeRecordV1::FrozenAccountingManifest(m) => Some(&m.preconditions),
        _ => None,
    }) else {
        return Err(EngineError::version());
    };
    if genesis.through != CommitSeq(0)
        || genesis.domain_digest != Digest::default()
        || genesis.native_head.semantics_version != 1
    {
        return Err(integrity());
    }
    let mut state = DomainState::new(AccountingIndexV1::empty(genesis.native_head.clone()));
    let mut trail = AuditTrail::verified(&state)?;
    let mut next = Some(first);
    while let Some(commit) = next {
        crate::replay::replay_step(&source, &mut state, &mut trail, &commit).await?;
        next = stream.next().await?;
    }
    exact(&state, wanted)?;
    Ok(state)
}

/// The trusted prior for a synthetic host commit, rebuilt from this writer's
/// audited history. A new command uses the live tip. A settled retry uses the
/// prior its commit was admitted at, not the new tip, so the same plan can be
/// derived again. C04 still requires exact persisted records and manifest.
#[cfg(feature = "synthetic-test-fixtures")]
pub(crate) async fn trusted_prior(
    writer: &Writer,
    prepared: &currents_storage::PreparedCommit,
) -> Result<(AccountingPrefixV1, DomainState), EngineError> {
    if !prepared.evidence.is_empty() {
        return Err(EngineError::refused("evidence"));
    }
    if prepared.result.commit.is_some() {
        return Err(EngineError::refused("result.commit"));
    }
    let frozen_prefix = &prepared.frozen_batch.preconditions;
    let current = writer.audited_prefix().await?;
    let trusted_tip = if let Some(existing) = writer
        .command_result(prepared.result.command_id, prepared.result.digest)
        .await?
    {
        let Some(AuthoritativeRecordV1::FrozenAccountingManifest(manifest)) =
            existing.records.last()
        else {
            return Err(error(ErrorClass::IntegrityFailure));
        };
        let mut submitted_result = prepared.result.clone();
        submitted_result.commit = Some(existing.seq);
        // A settled retry must name the prior its commit was admitted at.
        if existing.previous_digest != frozen_prefix.domain_digest
            || existing.seq.0.checked_sub(1) != Some(frozen_prefix.through.0)
            || &manifest.preconditions != frozen_prefix
        {
            return Err(EngineError::refused("frozen_batch.preconditions"));
        }
        if submitted_result != existing.command_result {
            return Err(EngineError::refused("result"));
        }
        manifest.preconditions.clone()
    } else {
        current.clone()
    };
    let prior = rehydrate(writer, &current, &trusted_tip).await?;
    Ok((trusted_tip, prior))
}

/// Move a verified projection and its trail forward in place over the
/// commits appended after it, with the same per-commit checks as
/// `rehydrate`. The service uses this after its own commit so the next
/// command does not need a full replay. A busy store leaves the pair at the
/// last commit it finished; after any other error the pair is unusable.
pub(crate) async fn advance(
    writer: &Writer,
    verified: &mut Verified,
    wanted: &AccountingPrefixV1,
) -> Result<(), EngineError> {
    let state = &mut verified.state;
    if wanted.through.0 <= state.through().0 {
        return Err(error(ErrorClass::IntegrityFailure));
    }
    let source = writer.retained_history();
    // The projection's digest is its last commit's digest, which links the next.
    let mut stream = source
        .stream_after(state.through(), state.domain_digest(), wanted.through)
        .await?;
    while let Some(commit) = stream.next().await? {
        crate::replay::replay_step(&source, state, &mut verified.trail, &commit).await?;
    }
    exact(state, wanted)
}

fn exact(state: &DomainState, wanted: &AccountingPrefixV1) -> Result<(), EngineError> {
    if state.through() != wanted.through
        || state.domain_digest() != wanted.domain_digest
        || state.accounting().map(|index| &index.prefix) != Some(wanted)
    {
        return Err(error(ErrorClass::IntegrityFailure));
    }
    Ok(())
}
