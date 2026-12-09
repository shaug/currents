//! Private C04 ordered authority writer.
//! Full PreparedCommit/frozen_batch construction remains with C05/C03.
use currents_accounting::AtomicStore;
pub use currents_accounting::ClosureControl as CommitControl;
use currents_cipher::Rejection;
use currents_types::{
    accounting::{AccountingBatchV1, AccountingPrefixV1},
    errors::EngineError,
    evidence::EvidenceContent,
    ids::{CommandId, CommitSeq, Digest, ManifestId},
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1},
    results::{AccountingIntent, CommandResultV1, DecisionPlan, DomainCommitV1, NativeHead},
    state::DomainState,
};
use std::sync::Arc;

/// Commit uncertainty is not proof of rollback. Resolve it only by reopening/auditing.
#[derive(Debug)]
pub enum CommitFailure {
    DefinitelyRolledBack(EngineError),
    OutcomeUnknown(CommandId),
}

/// Private host/storage component. No public raw native handle, SQL or callback.
/// CUR-006 owns encrypted construction; this type exports no plaintext opener.
pub struct Writer {
    pub(crate) accounting: AtomicStore,
    pub(crate) pool: sqlx::SqlitePool,
    pub(crate) rejection: Rejection,
}

/// Private service-to-storage input. Stable command identity is in `result`;
/// live authorization is deliberately absent. C05 owns the frozen instructions.
pub struct PreparedCommit {
    pub evidence: Vec<EvidenceContent>,
    pub decision_plan: DecisionPlan,
    pub frozen_batch: AccountingBatchV1,
    pub prior_head: CommitSeq,
    pub result: CommandResultV1,
    pub decisions: Vec<DecisionEnvelopeV1>,
    pub manifest_id: ManifestId,
    pub control: Arc<CommitControl>,
}
pub struct CommitReceipt {
    pub commit: CommitSeq,
    pub native_head: NativeHead,
    pub domain_digest: Digest,
    pub result: CommandResultV1,
    /// The number of records and decisions the commit holds.
    pub records: u64,
}
/// The caller's verified state at a commit's prior head. `commit` freezes
/// the plan at `prior`, then calls `check` with the new commit and its
/// frozen instructions once the native closure and references are written,
/// before COMMIT. An error from `check` rolls the commit back.
pub trait CommitBasis {
    fn prior(&self) -> &DomainState;
    fn check(
        &mut self,
        commit: &DomainCommitV1,
        frozen: &crate::FrozenCommit,
    ) -> Result<(), EngineError>;
}
/// Synthetic tests only: a basis whose check accepts every commit. Replay
/// checks such a commit only at the next recovery.
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub struct UncheckedBasis<'a>(pub &'a DomainState);
#[cfg(feature = "synthetic-test-fixtures")]
impl CommitBasis for UncheckedBasis<'_> {
    fn prior(&self) -> &DomainState {
        self.0
    }
    fn check(&mut self, _: &DomainCommitV1, _: &crate::FrozenCommit) -> Result<(), EngineError> {
        Ok(())
    }
}
impl<B: CommitBasis> CommitBasis for &mut B {
    fn prior(&self) -> &DomainState {
        (**self).prior()
    }
    fn check(
        &mut self,
        commit: &DomainCommitV1,
        frozen: &crate::FrozenCommit,
    ) -> Result<(), EngineError> {
        (**self).check(commit, frozen)
    }
}
impl Writer {
    pub(crate) fn new(
        accounting: AtomicStore,
        pool: sqlx::SqlitePool,
        rejection: Rejection,
    ) -> Self {
        Self {
            accounting,
            pool,
            rejection,
        }
    }
    fn history(&self) -> crate::HistoryReader {
        crate::HistoryReader {
            pool: self.pool.clone(),
            rejection: self.rejection.clone(),
            forensic: false,
        }
    }
    /// Read-only retained history from this exact authority writer.
    pub fn retained_history(&self) -> crate::HistoryReader {
        self.history()
    }

    /// C05 pre-write binding for a C08 plan re-admitted by the service.
    /// Freshly freeze trusted intent; a well-formed but different batch cannot
    /// substitute another native interpretation of the same accepted prefix.
    pub fn verify_correction_freeze(
        prior: &DomainState,
        plan: &DecisionPlan,
        supplied: &AccountingBatchV1,
    ) -> Result<(), EngineError> {
        if !matches!(&plan.accounting, AccountingIntent::Corrections(c) if c.len() == 1)
            || !Self::is_fresh_freeze(prior, plan, supplied)?
        {
            return Err(EngineError::invalid());
        }
        Ok(())
    }

    /// C05 pre-write binding for a successor segment re-admitted by the service.
    /// The plan must hold one successor whose closure is the retired opening
    /// and whose opening and backfill are the replacement entries in order.
    /// The batch must be the fresh freeze of that intent at the prior prefix.
    pub fn verify_segment_freeze(
        prior: &DomainState,
        plan: &DecisionPlan,
        supplied: &AccountingBatchV1,
    ) -> Result<(), EngineError> {
        // The first correction retires the old opening for the new opening and
        // backfill; each later one issues one transfer recognition again.
        let AccountingIntent::Corrections(corrections) = &plan.accounting else {
            return Err(EngineError::invalid());
        };
        let mut segments = plan.records.iter().filter_map(|record| match record {
            AuthoritativeRecordV1::AccountingSegment(segment) => Some(segment),
            _ => None,
        });
        let (Some(successor), None) = (segments.next(), segments.next()) else {
            return Err(EngineError::invalid());
        };
        let Some((retire, reemissions)) = corrections.split_first() else {
            return Err(EngineError::invalid());
        };
        let entries: Vec<_> = std::iter::once(successor.opening)
            .chain(successor.included_activity.iter().copied())
            .collect();
        if successor.prior_segment.is_none()
            || !corrections
                .iter()
                .map(|c| c.active_recognition)
                .eq(successor.replacement_closure.iter().copied())
            || corrections.iter().any(|c| !c.remapping.is_empty())
            || !retire.replacement.iter().map(|r| r.id).eq(entries)
            || reemissions.iter().any(|c| c.replacement.len() != 1)
            || !Self::is_fresh_freeze(prior, plan, supplied)?
        {
            return Err(EngineError::invalid());
        }
        Ok(())
    }

    /// C05 freeze of trusted `intent` at the verified state `prior`. A planner
    /// proposes this batch; `commit` freezes the plan again at its own prior
    /// state and refuses any other batch.
    pub fn freeze(
        intent: &AccountingIntent,
        prior: &DomainState,
    ) -> Result<AccountingBatchV1, EngineError> {
        currents_accounting::AccountingAdapter::freeze(intent, prior)
    }

    /// Whether `supplied` is the batch the plan's accounting freezes to at `prior`.
    fn is_fresh_freeze(
        prior: &DomainState,
        plan: &DecisionPlan,
        supplied: &AccountingBatchV1,
    ) -> Result<bool, EngineError> {
        Ok(&Self::freeze(&plan.accounting, prior)? == supplied)
    }

    /// `basis` holds the verified state at `prepared.prior_head`. The frozen
    /// batch must be the plan's accounting frozen at that state; any other
    /// batch is refused with `IntegrityFailure` before anything is staged or
    /// written. The basis's check runs inside the transaction, before COMMIT.
    pub async fn commit(
        &self,
        mut basis: impl CommitBasis + Send,
        prepared: PreparedCommit,
    ) -> Result<CommitReceipt, CommitFailure> {
        let prior = basis.prior();
        if prepared.decision_plan.invalidations != prepared.result.effects.invalidations
            || prepared.frozen_batch.preconditions.through != prepared.prior_head
            || prepared
                .decision_plan
                .records
                .iter()
                .any(|r| matches!(r, AuthoritativeRecordV1::FrozenAccountingManifest(_)))
        {
            return Err(CommitFailure::DefinitelyRolledBack(EngineError::invalid()));
        }
        if !Self::is_fresh_freeze(prior, &prepared.decision_plan, &prepared.frozen_batch)
            .unwrap_or(false)
        {
            return Err(CommitFailure::DefinitelyRolledBack(crate::schema::failure()));
        }
        // This private path accepts only exactly referenced, bounded content.
        let mut required = std::collections::BTreeMap::new();
        for record in &prepared.decision_plan.records {
            for content in crate::references::describe(record)
                .map_err(CommitFailure::DefinitelyRolledBack)?
                .contents
            {
                required.entry(content.digest).or_insert(content.size);
            }
        }
        if !prepared.evidence.is_empty() {
            use sha2::{Digest as _, Sha256};
            let mut supplied = std::collections::BTreeSet::new();
            for content in &prepared.evidence {
                if content.bytes.len() > crate::staging::MAX_FILE
                    || Digest(Sha256::digest(&content.bytes).into()) != content.digest
                    || !supplied.insert(content.digest)
                    || !required.contains_key(&content.digest)
                    || required[&content.digest]
                        .is_some_and(|n| n < 0 || n as usize != content.bytes.len())
                {
                    return Err(CommitFailure::DefinitelyRolledBack(EngineError::invalid()));
                }
            }
            if supplied.len() != required.len() {
                return Err(CommitFailure::DefinitelyRolledBack(EngineError::invalid()));
            }
        }
        let manifest = currents_accounting::AccountingAdapter::manifest(
            prepared.manifest_id,
            &prepared.frozen_batch,
        )
        .map_err(CommitFailure::DefinitelyRolledBack)?;
        let batch = currents_accounting::AccountingAdapter::prepare_closure(&prepared.frozen_batch)
            .map_err(CommitFailure::DefinitelyRolledBack)?;
        let frozen =
            crate::FrozenCommit::parse(prior, &manifest, batch.instruction_bytes().to_vec())
                .map_err(CommitFailure::DefinitelyRolledBack)?;
        let mut records = prepared.decision_plan.records;
        records.push(AuthoritativeRecordV1::FrozenAccountingManifest(manifest));
        let mut staged = Vec::new();
        let mut tokens = Vec::new();
        for content in &prepared.evidence {
            if let Err(error) = prepared.control.check_cancelled() {
                crate::staging::discard(&self.pool, &self.rejection, &tokens)
                    .await
                    .map_err(CommitFailure::DefinitelyRolledBack)?;
                return Err(CommitFailure::DefinitelyRolledBack(error));
            }
            match crate::staging::stage(&self.pool, &self.rejection, &content.bytes).await {
                Ok(handle) => {
                    tokens.push(handle.token);
                    staged.push(handle);
                }
                Err(error) => {
                    crate::staging::discard(&self.pool, &self.rejection, &tokens)
                        .await
                        .map_err(CommitFailure::DefinitelyRolledBack)?;
                    return Err(CommitFailure::DefinitelyRolledBack(error));
                }
            }
        }
        let commit = self
            .append_closure(
                crate::history::HistoryAppend {
                    prior_head: prepared.prior_head,
                    records,
                    decisions: prepared.decisions,
                    result: prepared.result,
                    staged,
                },
                batch,
                &prepared.control,
                // The check reads the commit as history stores it, as
                // replay does.
                |stored| {
                    let commit =
                        serde_json::from_slice(stored).map_err(|_| crate::schema::failure())?;
                    basis.check(&commit, &frozen)
                },
            )
            .await?;
        let records = commit.records.len().saturating_add(commit.decisions.len()) as u64;
        Ok(CommitReceipt {
            commit: commit.seq,
            native_head: commit.native_head_after,
            domain_digest: commit.digest,
            result: commit.command_result,
            records,
        })
    }
    /// Store `bytes` as the dataset's one replay snapshot, which ends at
    /// commit `through`, in place of any earlier one. Storage never decodes
    /// them.
    pub async fn write_snapshot(
        &self,
        through: CommitSeq,
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        let through = i64::try_from(through.0).map_err(|_| EngineError::invalid())?;
        sqlx::query(
            "INSERT INTO currents_snapshot(slot,through,bytes) VALUES(0,?,?) \
             ON CONFLICT(slot) DO UPDATE SET through=excluded.through, bytes=excluded.bytes",
        )
        .bind(through)
        .bind(bytes)
        .execute(&self.pool)
        .await
        .map_err(|error| crate::schema::pool_failure(&self.rejection, error))?;
        Ok(())
    }
    /// The stored replay snapshot's `through` and bytes, as `write_snapshot`
    /// stored them, or `None` when the dataset holds none.
    pub async fn read_snapshot(&self) -> Result<Option<(CommitSeq, Vec<u8>)>, EngineError> {
        let row: Option<(i64, Vec<u8>)> =
            sqlx::query_as("SELECT through,bytes FROM currents_snapshot WHERE slot=0")
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| crate::schema::pool_failure(&self.rejection, error))?;
        row.map(|(through, bytes)| {
            let through = u64::try_from(through).map_err(|_| crate::schema::failure())?;
            Ok((CommitSeq(through), bytes))
        })
        .transpose()
    }
    /// The stored replay snapshot's `through`, without its bytes, or `None`
    /// when the dataset holds none.
    pub async fn snapshot_through(&self) -> Result<Option<CommitSeq>, EngineError> {
        let through: Option<i64> =
            sqlx::query_scalar("SELECT through FROM currents_snapshot WHERE slot=0")
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| crate::schema::pool_failure(&self.rejection, error))?;
        through
            .map(|through| u64::try_from(through).map(CommitSeq))
            .transpose()
            .map_err(|_| crate::schema::failure())
    }
    /// The number of records and decisions in the commits after `after`.
    pub async fn records_after(&self, after: CommitSeq) -> Result<u64, EngineError> {
        let after = i64::try_from(after.0).map_err(|_| EngineError::invalid())?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM currents_items WHERE seq>?")
            .bind(after)
            .fetch_one(&self.pool)
            .await
            .map_err(|error| crate::schema::pool_failure(&self.rejection, error))?;
        u64::try_from(count).map_err(|_| crate::schema::failure())
    }
    /// Complete structural authority audit followed by a locked exact-tip/native
    /// comparison. This is not C06 financial replay or a production-ready claim.
    pub async fn audited_prefix(&self) -> Result<AccountingPrefixV1, EngineError> {
        let audited = self.history().audited_tip().await?;
        self.prefix_at(audited).await
    }
    /// The C06 evidence and the exact-tip/native comparison of
    /// `audited_prefix`, from one verified pass over the history.
    pub async fn audited_evidence(
        &self,
    ) -> Result<(AccountingPrefixV1, crate::ReplayEvidence), EngineError> {
        let (evidence, tip) = self.history().evidence_and_tip().await?;
        Ok((self.prefix_at(tip).await?, evidence))
    }
    /// The prefix that ends at the stored tip commit, compared under the
    /// writer lock with the native head, without a pass over the history.
    /// A launch from a snapshot verifies the commits after the snapshot
    /// against it.
    pub async fn tip_prefix(&self) -> Result<AccountingPrefixV1, EngineError> {
        self.locked_prefix(None).await
    }
    /// The prefix that ends at `audited`, the tip a verified pass just read,
    /// compared under the writer lock with the stored tip and native head.
    async fn prefix_at(
        &self,
        audited: Option<DomainCommitV1>,
    ) -> Result<AccountingPrefixV1, EngineError> {
        self.locked_prefix(Some(audited)).await
    }
    /// The prefix that ends at the stored tip, which must hold `audited`
    /// when it is given, compared under the writer lock with the native head.
    async fn locked_prefix(
        &self,
        audited: Option<Option<DomainCommitV1>>,
    ) -> Result<AccountingPrefixV1, EngineError> {
        let mut tx = self
            .accounting
            .begin_audit()
            .await
            .map_err(|error| match error {
                // A busy file is retryable; anything else that stops the
                // audit's transaction is damage.
                currents_accounting::AtomicFailure::RolledBack(error)
                    if error == EngineError::unavailable() =>
                {
                    crate::schema::checked(&self.rejection, error)
                }
                _ => crate::schema::failure(),
            })?;
        let result = async {
            let tip = tx
                .tip()
                .await?
                .map(|b| {
                    serde_json::from_slice::<DomainCommitV1>(&b)
                        .map_err(|_| crate::schema::failure())
                })
                .transpose()?;
            if audited.is_some_and(|audited| audited != tip)
                || tip
                    .as_ref()
                    .is_some_and(|c| c.native_head_after != tx.native_head())
            {
                return Err(crate::schema::failure());
            }
            Ok(AccountingPrefixV1 {
                through: tip.as_ref().map_or(CommitSeq(0), |c| c.seq),
                domain_digest: tip.as_ref().map_or(Digest::default(), |c| c.digest),
                native_head: tx.native_head(),
            })
        }
        .await;
        tx.rollback().await.map_err(|_| crate::schema::failure())?;
        result
    }
}
