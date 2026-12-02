//! Full frozen reconstruction into an explicit trusted-host destination.
use crate::service::calendar::restore;
use crate::verified_prefix::Verified;
use currents_domain::audit_trail::AuditTrail;
use currents_planning::commitments::CommitmentEngine;
use currents_storage::{
    EncryptedStore, EvidenceHashes, FrozenCommit, HistoryReader, ReplayEvidence, ReplayReport,
};
use currents_types::{
    accounting::AccountingIndexV1,
    associations::{RelationshipCaptureBatchV1, RelationshipParseBatchV1},
    commands::{DomainCommitV1, NativeHead},
    errors::{EngineError, ErrorClass, SafeNextAction},
    evidence::{ContentReferenceV1, EvidenceContentV1},
    ids::{CommitSeq, Digest},
    records::AuthoritativeRecordV1,
    state::DomainState,
};
#[cfg(feature = "synthetic-test-fixtures")]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

/// Asks a running replay to stop. Replay checks it when it starts, before
/// each commit, after the last commit and between its final audits, so a
/// cancel waits for at most one commit or one full-history check.
#[derive(Default)]
pub(crate) struct RecoveryControl {
    cancelled: AtomicBool,
    wake: Notify,
    #[cfg(feature = "synthetic-test-fixtures")]
    hold: AtomicBool,
    #[cfg(feature = "synthetic-test-fixtures")]
    held: AtomicUsize,
    /// Synthetic tests only: wakes waiters each time a held replay reaches a checkpoint.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub(crate) reached: Notify,
}
impl RecoveryControl {
    pub(crate) fn reset(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
    }
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.wake.notify_waiters();
    }
    async fn checkpoint(&self) -> Result<(), EngineError> {
        #[cfg(feature = "synthetic-test-fixtures")]
        {
            let notified = self.wake.notified();
            let mut notified = std::pin::pin!(notified);
            notified.as_mut().enable();
            if self.hold.load(Ordering::SeqCst) && !self.cancelled.load(Ordering::SeqCst) {
                self.held.fetch_add(1, Ordering::SeqCst);
                self.reached.notify_waiters();
                notified.await;
            }
        }
        self.check()
    }
    pub(crate) fn check(&self) -> Result<(), EngineError> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(EngineError {
                class: ErrorClass::Canceled,
                affected_scope: vec![],
                field: None,
                next_action: SafeNextAction::Recover,
            });
        }
        Ok(())
    }
    /// Synthetic tests only: while held, replay waits at each checkpoint
    /// until stepped, released or canceled.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub(crate) fn set_hold(&self, hold: bool) {
        self.hold.store(hold, Ordering::SeqCst);
        if !hold {
            self.held.store(0, Ordering::SeqCst);
            self.wake.notify_waiters();
        }
    }
    /// Lets a held replay continue to its next checkpoint.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub(crate) fn step(&self) {
        self.wake.notify_waiters();
    }
    /// How many checkpoints the replay has waited at since the hold began.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub(crate) fn held(&self) -> usize {
        self.held.load(Ordering::SeqCst)
    }
}

pub struct ReplayCoordinator;
impl ReplayCoordinator {
    /// Consumes and explicitly closes the destination on success and failure.
    /// A failure leaves that disposable destination untrusted, never activated.
    pub async fn rebuild(
        source: HistoryReader,
        destination: EncryptedStore,
    ) -> Result<ReplayReport, EngineError> {
        let result = async {
            let empty = empty_destination(&destination).await?;
            let replayed =
                Self::rebuild_inner(&source, &destination, empty, &RecoveryControl::default())
                    .await?;
            replayed.close(source.replay_evidence().await?)
        }
        .await
        .map(|(report, _)| report);
        let closed = destination.close().await;
        match result {
            Ok(report) => {
                closed?;
                Ok(report)
            }
            Err(error) => {
                let _ = closed;
                Err(error)
            }
        }
    }
    /// Replays the source into the destination, whose empty native head
    /// `empty_destination` returned, in one pass over the source history,
    /// then audits the destination once. The caller still has to check the
    /// source's closing evidence with `Replayed::close`.
    pub(crate) async fn rebuild_inner(
        source: &HistoryReader,
        destination: &EncryptedStore,
        empty: NativeHead,
        control: &RecoveryControl,
    ) -> Result<Replayed, EngineError> {
        let through = source.head().await?;
        control.checkpoint().await?;
        let mut state = DomainState::new(AccountingIndexV1::empty(empty));
        let mut trail = AuditTrail::verified(&state)?;
        let mut hashes = EvidenceHashes::new();
        let mut stream = source.stream_prefix(through).await?;
        while let Some(commit) = stream.next().await? {
            control.checkpoint().await?;
            let frozen = replay_step(source, &mut state, &mut trail, &commit).await?;
            source
                .write_frozen(destination, &frozen, &commit, &mut hashes)
                .await?;
        }
        drop(stream);
        control.checkpoint().await?;
        let report = destination.history().audit_report().await?;
        control.checkpoint().await?;
        Ok(Replayed {
            through,
            hashes: hashes.digests(),
            report,
            verified: Verified { state, trail },
        })
    }
}

/// The native head of an empty destination. Replay refuses any other
/// destination before it reads the source.
pub(crate) async fn empty_destination(
    destination: &EncryptedStore,
) -> Result<NativeHead, EngineError> {
    let empty = destination.writer().audited_prefix().await?;
    if empty.through != CommitSeq(0) {
        return Err(EngineError::refused("destination"));
    }
    Ok(empty.native_head)
}

/// One replay pass: the destination's audited report, the projection it
/// built with its audit trail, and the hashes of the source commits it read.
pub(crate) struct Replayed {
    through: CommitSeq,
    hashes: [Digest; 3],
    report: ReplayReport,
    verified: Verified,
}
impl Replayed {
    /// Checks the source's closing evidence, read after the replay. It must
    /// hold exactly the commits the replay read, so the source did not change
    /// while it ran, and it must correspond to the destination. The report
    /// keeps the source's native-projection problems.
    pub(crate) fn close(
        self,
        source: ReplayEvidence,
    ) -> Result<(ReplayReport, Verified), EngineError> {
        let mut report = self.report;
        if source.through != self.through
            || [
                source.domain_hash,
                source.posting_hash,
                source.identity_map_hash,
            ] != self.hashes
            || !source.matches(&report)
        {
            return Err(EngineError {
                class: ErrorClass::IntegrityFailure,
                affected_scope: vec![],
                field: None,
                next_action: SafeNextAction::Recover,
            });
        }
        report.problems = source.problems;
        Ok((report, self.verified))
    }
}

/// Move a verified projection over one commit in place, with replay's
/// per-commit checks: retained relationship content, commitments, domain
/// records, the accounting index and its correspondence with the frozen
/// batch, and the recognition and identity audits, which `trail` keeps from
/// revalidating every earlier adoption. Returns the commit's frozen
/// instructions for a destination write. A busy store leaves the state and
/// trail as they were; after any other error a caller discards them.
pub(crate) async fn replay_step(
    source: &HistoryReader,
    state: &mut DomainState,
    trail: &mut AuditTrail,
    commit: &DomainCommitV1,
) -> Result<FrozenCommit, EngineError> {
    verify_retained_relationships(source, commit).await?;
    verify_commitment(source, state, commit).await?;
    // Domain errors come first, as when the index was checked after them.
    // A busy store checked nothing, so the step stops before it changes
    // anything.
    let frozen = source.frozen(state, commit).await;
    if let Err(busy) = &frozen
        && *busy == EngineError::unavailable()
    {
        return Err(busy.clone());
    }
    currents_domain::ReplayEngine::apply_traced(state, commit, trail)?;
    let frozen = frozen?;
    frozen.advance(state, commit)?;
    trail.audit(state, commit)?;
    Ok(frozen)
}

/// Synthetic tests only: replays `commit` onto `state` and `trail` with
/// `replay_step`'s per-commit checks, and writes it to `destination`, which
/// holds the replay of every earlier commit.
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub async fn synthetic_replay_commit(
    source: &HistoryReader,
    state: &mut DomainState,
    trail: &mut AuditTrail,
    commit: &DomainCommitV1,
    destination: &EncryptedStore,
) -> Result<(), EngineError> {
    let frozen = replay_step(source, state, trail, commit).await?;
    source
        .write_frozen(destination, &frozen, commit, &mut EvidenceHashes::new())
        .await
}

/// The bytes of `content`, retained through `seq`, when they are at most
/// `limit` bytes long. A refusal names `field`, the caller's path to
/// `content`.
pub(crate) async fn retained(
    source: &HistoryReader,
    seq: CommitSeq,
    content: &ContentReferenceV1,
    limit: usize,
    field: &'static str,
) -> Result<Vec<u8>, EngineError> {
    if !usize::try_from(content.byte_count.0).is_ok_and(|n| n <= limit) {
        return Err(EngineError::refused(field));
    }
    let mut stream = source.stream_content(seq, content.digest).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await? {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err(EngineError::refused(field));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Derive a commitment again from the prior projection `prior`: restore its
/// calendar with the service's retained-calendar source and run
/// `CommitmentEngine`'s checks. A commitment owns its whole commit.
async fn verify_commitment(
    source: &HistoryReader,
    prior: &DomainState,
    commit: &DomainCommitV1,
) -> Result<(), EngineError> {
    let Some(commitment) = commit.records.iter().find_map(|record| match record {
        AuthoritativeRecordV1::Commitment(c) => Some(c),
        _ => None,
    }) else {
        return Ok(());
    };
    let calendar = restore(source, commit.seq, &commitment.calendar_data).await?;
    let engine = CommitmentEngine::new(calendar);
    currents_domain::ReplayEngine::check_plan(commit, &engine.set(prior, commitment)?)
}

/// The largest retained relationship source replay reads.
const RELATIONSHIP_BYTES: usize = 1_048_576;

pub(crate) async fn verify_retained_relationships(
    source: &HistoryReader,
    commit: &DomainCommitV1,
) -> Result<(), EngineError> {
    // Verify descriptive typed rows against the actual authenticated raw
    // object before any destination publication or projection activation.
    for record in &commit.records {
        if let AuthoritativeRecordV1::RelationshipParseRevision(p) = record {
            let receipt = commit
                .records
                .iter()
                .find_map(|r| match r {
                    AuthoritativeRecordV1::ImportReceipt(r) if r.id == p.receipt_id => Some(r),
                    _ => None,
                })
                .ok_or_else(|| EngineError::refused("receipt_id").naming(p.id))?;
            let bytes = retained(
                source,
                commit.seq,
                &p.profile,
                RELATIONSHIP_BYTES,
                "profile",
            )
            .await?;
            currents_domain::relationship_parse::ValidatedRelationshipParseV1::new(
                RelationshipParseBatchV1 {
                    receipt: receipt.clone(),
                    revision: p.clone(),
                    contents: vec![EvidenceContentV1 {
                        digest: p.profile.digest,
                        bytes,
                    }],
                },
            )?;
        }
        if let AuthoritativeRecordV1::RelationshipCapture(capture) = record {
            let receipt = commit
                .records
                .iter()
                .find_map(|r| match r {
                    AuthoritativeRecordV1::ImportReceipt(r) if r.id == capture.receipt_id => {
                        Some(r)
                    }
                    _ => None,
                })
                .ok_or_else(|| EngineError::refused("receipt_id").naming(capture.id))?;
            let bytes =
                retained(source, commit.seq, &capture.raw, RELATIONSHIP_BYTES, "raw").await?;
            currents_domain::relationship_evidence::ValidatedRelationshipCaptureV1::new(
                RelationshipCaptureBatchV1 {
                    receipt: receipt.clone(),
                    capture: capture.clone(),
                    contents: vec![EvidenceContentV1 {
                        digest: capture.raw.digest,
                        bytes,
                    }],
                },
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod independence {
    use super::*;
    use crate::{
        CommandPlan, CommandPlanner, Service, ServiceProfile,
        test_support::{Fixture, id, recover_service},
    };
    use currents_cipher::{CipherProfileV1, DatasetKey};
    use currents_protocol::{CommandBodyV1, QueryResponseV1, QueryV1, TrustedClock};
    use currents_types::{
        errors::Health,
        ids::{DatasetId, InstanceId, Seconds},
        time::OffsetDateTime,
    };
    use std::sync::Arc;
    struct UnavailableAmbient;
    impl TrustedClock for UnavailableAmbient {
        fn now(&self) -> OffsetDateTime {
            panic!("replay must not read the clock")
        }
    }
    impl CommandPlanner for UnavailableAmbient {
        fn prepare(
            &self,
            _: &CommandBodyV1,
            _: &DomainState,
            _: &AuditTrail,
            _: Option<&crate::ImportEvidence>,
            _: Option<currents_planning::calendar::CalendarEngine>,
        ) -> Result<CommandPlan, EngineError> {
            panic!("replay must not apply current command rules")
        }
        fn query(
            &self,
            _: &QueryV1,
            _: &DomainState,
            _: &AuditTrail,
        ) -> Result<QueryResponseV1, EngineError> {
            panic!("replay must not ask current query policy")
        }
    }
    #[tokio::test]
    async fn replay_never_consults_current_clock_or_rules() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.db");
        let fixture = Fixture::at_path(path.clone()).await;
        let body = fixture.body(10);
        fixture
            .service
            .submit(fixture.ctx(), body.clone(), fixture.approve(&body).await)
            .await
            .unwrap();
        fixture.service.close().await.unwrap();
        let store = EncryptedStore::open(&path, DatasetKey::new([0x10; 32]), CipherProfileV1)
            .await
            .unwrap();
        let service = Service::new(
            store,
            id::<DatasetId>(1000),
            id::<InstanceId>(999),
            ServiceProfile::Synthetic,
            fixture.host.clone(),
            Arc::new(UnavailableAmbient),
            Arc::new(UnavailableAmbient),
        )
        .await
        .unwrap();
        recover_service(&service).await;
        assert_eq!(service.replay_health().unwrap(), Health::Healthy);
        service.close().await.unwrap();
    }
    #[tokio::test]
    async fn commits_keep_the_verified_projection_current() {
        let fixture = Fixture::new().await;
        assert!(
            fixture
                .service
                .verified_projection()
                .unwrap()
                .records()
                .is_empty()
        );
        let body = fixture.body(91);
        fixture
            .service
            .submit(fixture.ctx(), body.clone(), fixture.approve(&body).await)
            .await
            .unwrap();
        // The service moves its verified projection past its own commit, so
        // current queries work without another full replay.
        let advanced = fixture.service.verified_projection().unwrap();
        assert_eq!(advanced.through(), CommitSeq(1));
        let Some(AuthoritativeRecordV1::DatasetPolicy(policy)) = advanced.records().get(&id(700))
        else {
            panic!("advanced projection must contain accepted policy content");
        };
        assert_eq!(policy.freshness_seconds, Seconds(300));
        assert_eq!(policy.policies.timezone_data, "synthetic");
        let mut query = fixture.query();
        query.basis.through_commit = CommitSeq(1);
        fixture.service.query(fixture.ctx(), query).await.unwrap();
        // A full replay into a fresh destination produces the same state.
        recover_service(&fixture.service).await;
        let replayed = fixture.service.verified_projection().unwrap();
        assert_eq!(format!("{replayed:?}"), format!("{advanced:?}"));
        fixture.service.close().await.unwrap();
    }
}
