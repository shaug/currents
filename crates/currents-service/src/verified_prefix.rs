//! Verified projections rebuilt from the same writer's retained history,
//! without a replay destination.
use crate::admission::error;
use currents_domain::audit_trail::AuditTrail;
use currents_storage::{CommitBasis, FrozenCommit, Writer};
use currents_types::{
    accounting::{AccountingIndex, AccountingPrefixV1},
    errors::{EngineError, ErrorClass},
    ids::{CommitSeq, Digest},
    records::AuthoritativeRecordV1,
    results::DomainCommitV1,
    state::DomainState,
};

/// A verified projection and the trail of its recognition and identity
/// audits.
#[derive(Debug)]
pub(crate) struct Verified {
    pub(crate) state: DomainState,
    pub(crate) trail: AuditTrail,
}

/// A verified projection as a commit's basis. Its check runs replay's checks
/// of the commit, which move the projection over it in place.
pub(crate) struct Basis<'a> {
    pub(crate) verified: &'a mut Verified,
    pub(crate) retained: crate::replay::Retained,
    /// The check ran, so the projection may have moved.
    pub(crate) checked: bool,
}
impl CommitBasis for Basis<'_> {
    fn prior(&self) -> &DomainState {
        &self.verified.state
    }
    fn check(&mut self, commit: &DomainCommitV1, frozen: &FrozenCommit) -> Result<(), EngineError> {
        self.checked = true;
        let Verified { state, trail } = &mut *self.verified;
        crate::replay::apply(state, trail, commit, Ok(frozen), &self.retained).map_err(refused)
    }
}

/// A plan replay refuses is the planner's error, never the caller's input.
/// A busy store refuses nothing.
pub(crate) fn refused(e: EngineError) -> EngineError {
    if e == EngineError::unavailable() {
        e
    } else {
        error(ErrorClass::IntegrityFailure)
    }
}

/// The verified empty projection the history of `wanted` starts from. An
/// empty history starts at `wanted`'s own native head; otherwise the first
/// commit's manifest names the native head it started from.
pub(crate) async fn genesis(
    writer: &Writer,
    wanted: &AccountingPrefixV1,
) -> Result<Verified, EngineError> {
    let native_head = if wanted.through == CommitSeq(0) {
        wanted.native_head.clone()
    } else {
        let mut stream = writer
            .retained_history()
            .stream_prefix(CommitSeq(1))
            .await?;
        let first = stream
            .next()
            .await?
            .ok_or_else(|| error(ErrorClass::IntegrityFailure))?;
        // A history starts with its retained C05 genesis declaration, not
        // guessed metadata.
        let Some(start) = first.records.iter().find_map(|record| match record {
            AuthoritativeRecordV1::FrozenAccountingManifest(m) => Some(&m.preconditions),
            _ => None,
        }) else {
            return Err(EngineError::version());
        };
        if start.through != CommitSeq(0) || start.domain_digest != Digest::default() {
            return Err(error(ErrorClass::IntegrityFailure));
        }
        start.native_head.clone()
    };
    let state = DomainState::new(AccountingIndex::empty(native_head));
    let trail = AuditTrail::verified(&state)?;
    Ok(Verified { state, trail })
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
) -> Result<Verified, EngineError> {
    // The trusted tip and the history it is read from must agree.
    if wanted.through == CommitSeq(0)
        || wanted.through.0 > current.through.0
        || (wanted.through == current.through && wanted != current)
    {
        return Err(error(ErrorClass::IntegrityFailure));
    }
    let mut verified = genesis(writer, wanted).await?;
    advance(writer, &mut verified, wanted).await?;
    Ok(verified)
}

/// The trusted prior for a synthetic host commit, rebuilt from this writer's
/// audited history. A new command uses the live tip. A settled retry uses the
/// prior its commit was admitted at, not the new tip, so the same plan can be
/// derived again. C04 still requires exact persisted records and manifest.
/// Returns the prior with its audit trail, so a commit's check can move it.
#[cfg(feature = "synthetic-test-fixtures")]
pub(crate) async fn trusted_prior(
    writer: &Writer,
    prepared: &currents_storage::PreparedCommit,
) -> Result<(AccountingPrefixV1, Verified), EngineError> {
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
/// commits appended after it, with replay's per-commit checks, and check
/// that it ends exactly at `wanted`. The service rebuilds its pair from
/// `genesis` this way, and a launch moves a snapshot's pair to the tip. A
/// busy store leaves the pair at the last commit it finished; after any
/// other error the pair is unusable.
pub(crate) async fn advance(
    writer: &Writer,
    verified: &mut Verified,
    wanted: &AccountingPrefixV1,
) -> Result<(), EngineError> {
    let state = &mut verified.state;
    if wanted.through.0 < state.through().0 {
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

/// Synthetic tests only: commits `prepared` on `prior`, the verified state at
/// `tip`, through replay's before-COMMIT check, as `Service::execute` does.
/// The check reads relationship and commitment content from the writer's
/// history through `tip`, since a synthetic host commit stages no evidence.
#[cfg(feature = "synthetic-test-fixtures")]
pub(crate) async fn commit_checked(
    writer: &Writer,
    tip: &AccountingPrefixV1,
    prior: &mut Verified,
    prepared: currents_storage::PreparedCommit,
) -> Result<currents_storage::CommitReceipt, currents_storage::CommitFailure> {
    let retained = crate::replay::Retained::read(
        &writer.retained_history(),
        tip.through,
        &[],
        &prepared.decision_plan.records,
        &prior.state,
    )
    .await
    .map_err(|e| currents_storage::CommitFailure::DefinitelyRolledBack(refused(e)))?;
    let basis = Basis {
        verified: prior,
        retained,
        checked: false,
    };
    writer.commit(basis, prepared).await
}
