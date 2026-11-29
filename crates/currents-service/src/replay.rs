//! Full frozen reconstruction into an explicit trusted-host destination.
use currents_storage::{EncryptedStore, HistoryReader, ReplayReport};
use currents_types::*;
#[cfg(feature = "synthetic-test-fixtures")]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

/// Asks a running replay to stop. Replay checks it after its first source
/// check, before each commit and between its final audits, so a cancel waits
/// for at most one commit or one full-history check.
#[derive(Default)]
pub(crate) struct RecoveryControl {
    cancelled: AtomicBool,
    wake: Notify,
    #[cfg(feature = "synthetic-test-fixtures")]
    hold: AtomicBool,
    #[cfg(feature = "synthetic-test-fixtures")]
    held: AtomicUsize,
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
        let result = Self::rebuild_inner(&source, &destination, &RecoveryControl::default())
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
    pub(crate) async fn rebuild_inner(
        source: &HistoryReader,
        destination: &EncryptedStore,
        control: &RecoveryControl,
    ) -> Result<(ReplayReport, DomainState), EngineError> {
        let before = source.replay_evidence().await?;
        control.checkpoint().await?;
        let empty = destination.writer().audited_prefix().await?;
        if empty.through != CommitSeq(0) {
            return Err(EngineError::invalid());
        }
        let mut state = DomainState {
            accounting: Some(AccountingIndexV1::empty(empty.native_head)),
            ..DomainState::default()
        };
        let mut stream = source.stream_prefix(before.through).await?;
        while let Some(commit) = stream.next().await? {
            control.checkpoint().await?;
            verify_retained_relationships(source, &commit).await?;
            let mut projection = state.clone();
            currents_domain::ReplayEngine::apply(&mut projection, &commit)?;
            let next = source.rebuild_commit(destination, &state, &commit).await?;
            projection.accounting = Some(next);
            currents_domain::recognition::RecognitionEngine::audit(&projection)?;
            currents_domain::associations::IdentityEngine::audit(&projection)?;
            state = projection;
        }
        control.checkpoint().await?;
        let mut after = destination.history().audit_report().await?;
        after.problems = before.problems.clone();
        control.checkpoint().await?;
        if !before.matches(&after) || source.replay_evidence().await? != before {
            return Err(EngineError {
                class: ErrorClass::IntegrityFailure,
                affected_scope: vec![],
                next_action: SafeNextAction::Recover,
            });
        }
        Ok((after, state))
    }
}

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
                .ok_or_else(EngineError::invalid)?;
            if p.profile.byte_count.0 > 1_048_576 {
                return Err(EngineError::invalid());
            }
            let mut content = source.stream_content(commit.seq, p.profile.digest).await?;
            let mut bytes = Vec::new();
            while let Some(chunk) = content.next().await? {
                if bytes.len().saturating_add(chunk.len()) > 1_048_576 {
                    return Err(EngineError::invalid());
                }
                bytes.extend_from_slice(&chunk);
            }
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
                .ok_or_else(EngineError::invalid)?;
            if capture.raw.byte_count.0 > 1_048_576 {
                return Err(EngineError::invalid());
            }
            let mut content = source
                .stream_content(commit.seq, capture.raw.digest)
                .await?;
            let mut bytes = Vec::new();
            while let Some(chunk) = content.next().await? {
                if bytes.len().saturating_add(chunk.len()) > 1_048_576 {
                    return Err(EngineError::invalid());
                }
                bytes.extend_from_slice(&chunk);
            }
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
mod tests {
    use crate::test_support::Fixture;
    use currents_types::ErrorClass;
    #[tokio::test]
    async fn startup_requires_full_destination() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::unrecovered(dir.path().join("source.db")).await;
        let error = fixture.service.recover().await.unwrap_err();
        assert_eq!(error.class, ErrorClass::IncompleteBasis);
        fixture.service.close().await.unwrap();
    }
}

#[cfg(test)]
mod independence {
    use super::*;
    use crate::{
        CommandPlan, CommandPlanner, Service, ServiceProfile,
        test_support::{Fixture, id, recover_service},
    };
    use currents_cipher::{CipherProfileV1, DatasetKey};
    use currents_protocol::*;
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
            _: &AccountingPrefixV1,
        ) -> Result<CommandPlan, EngineError> {
            panic!("replay must not apply current command rules")
        }
        fn query(
            &self,
            _: &QueryV1,
            _: &AccountingPrefixV1,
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
            .submit(fixture.ctx(), body.clone(), fixture.approve(&body))
            .await
            .unwrap();
        fixture.service.close().await.unwrap();
        let store = EncryptedStore::open(&path, DatasetKey::new([0x10; 32]), CipherProfileV1)
            .await
            .unwrap();
        let service = Service::new(
            store,
            DatasetId(id(1000).0),
            InstanceId(id(999).0),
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
                .records
                .is_empty()
        );
        let body = fixture.body(91);
        fixture
            .service
            .submit(fixture.ctx(), body.clone(), fixture.approve(&body))
            .await
            .unwrap();
        // The service moves its verified projection past its own commit, so
        // current queries work without another full replay.
        let advanced = fixture.service.verified_projection().unwrap();
        assert_eq!(advanced.through, CommitSeq(1));
        let Some(AuthoritativeRecordV1::DatasetPolicy(policy)) = advanced.records.get(&id(700))
        else {
            panic!("advanced projection must contain accepted policy content");
        };
        assert_eq!(policy.freshness_seconds, CommitSeq(300));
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
    #[tokio::test]
    async fn unsupported_semantics_never_enable_financial_commands() {
        let fixture = Fixture::new().await;
        let dir = tempfile::tempdir().unwrap();
        let source = EncryptedStore::open(
            &dir.path().join("source.db"),
            DatasetKey::new([0x22; 32]),
            CipherProfileV1,
        )
        .await
        .unwrap();
        source
            .writer()
            .append(currents_storage::HistoryAppend {
                prior_head: CommitSeq(0),
                records: vec![AuthoritativeRecordV1::Association(AssociationV1 {
                    id: id(50000),
                    kind: RelationshipKind::Transfer,
                    legs: vec![],
                    allocations: vec![],
                    survivor: None,
                    corrections: vec![],
                    reason: "unimplemented association semantics".into(),
                })],
                decisions: vec![],
                staged: vec![],
                native: None,
                result: CommandResultV1 {
                    command_id: CommandId(id(50001).0),
                    digest: Digest([2; 32]),
                    state: CommandState::Committed,
                    commit: None,
                    effects: EffectsV1 {
                        records: vec![],
                        accounts: vec![],
                        amounts: vec![],
                        invalidations: vec![],
                    },
                    health: vec![],
                },
            })
            .await
            .unwrap();
        let service = Service::new(
            source,
            DatasetId(id(1000).0),
            InstanceId(id(999).0),
            ServiceProfile::Synthetic,
            fixture.host.clone(),
            Arc::new(UnavailableAmbient),
            fixture.clock.clone(),
        )
        .await
        .unwrap();
        let destination = EncryptedStore::open(
            &dir.path().join("destination.db"),
            DatasetKey::new([0x23; 32]),
            CipherProfileV1,
        )
        .await
        .unwrap();
        let error = service.recover_into(destination).await.unwrap_err();
        assert_eq!(error.class, ErrorClass::UnsupportedVersion);
        assert_eq!(service.replay_health().unwrap(), Health::MigrationRequired);
        assert_eq!(
            service
                .preview(fixture.ctx(), fixture.body(90))
                .unwrap_err()
                .class,
            ErrorClass::ResultUnknown
        );
        service.close().await.unwrap();
        let readonly = currents_storage::ReadOnlyStore::open(
            &dir.path().join("source.db"),
            DatasetKey::new([0x22; 32]),
            CipherProfileV1,
        )
        .await
        .unwrap();
        let forensic = readonly.into_forensic(error);
        assert_eq!(forensic.failure().class, ErrorClass::UnsupportedVersion);
        forensic.close().await;
        fixture.service.close().await.unwrap();
    }
}
