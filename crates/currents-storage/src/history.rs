//! Ordered immutable history, with bounded prefix iteration and independent checkpoints.
use crate::{CommitFailure, StagedBatchHandle, Writer, schema, staging};
use currents_accounting::{AtomicFailure, verify_native_checkpoint};
use currents_cipher::{CipherPool, Rejection};
#[cfg(any(test, feature = "synthetic-test-fixtures"))]
use currents_types::{
    accounting::AccountingIndex,
    ids::ManifestId,
    results::{AccountingIntent, MetadataDeclarationV1, NoEffectV1},
    state::DomainState,
};
use currents_types::{
    accounting::{AccountingPrefixV1, FrozenAccountingManifestV1, MAX_COMMIT_ITEMS},
    errors::{EngineError, ErrorClass},
    ids::{CommandId, CommitSeq, Digest, UnitCatalogId},
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1},
    results::{CommandResultV1, CommandState, DomainCommitV1},
};
use sha2::{Digest as _, Sha256};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use std::collections::BTreeMap;

pub(crate) const MAX_COMMIT: usize = 64 * 1_048_576;
const MAX_OBSERVATIONS: usize = 10_000;
// Shared with the private schema query-plan regression so it explains the reader SQL.
// Each reads one table's rows for a whole commit; the reader groups them by item.
pub(crate) const COMMIT_ITEMS: &str =
    "SELECT position,digest,kind FROM currents_items WHERE seq=? ORDER BY position";
pub(crate) const COMMIT_REFERENCES: &str =
    "SELECT position,target_kind,target_id,target_version FROM currents_references WHERE seq=?";
pub(crate) const COMMIT_DEFINITIONS: &str =
    "SELECT position,kind,id,version FROM currents_definitions WHERE seq=?";
pub(crate) const COMMIT_CONTENTS: &str =
    "SELECT position,digest FROM currents_content_refs WHERE seq=?";
fn canonical<T: serde::Serialize>(v: &T) -> Result<Vec<u8>, EngineError> {
    serde_json_canonicalizer::to_vec(v).map_err(|_| EngineError::invalid())
}
fn hash(bytes: &[u8]) -> Digest {
    Digest(Sha256::digest(bytes).into())
}
fn seq(v: CommitSeq) -> Result<i64, EngineError> {
    i64::try_from(v.0).map_err(|_| EngineError::invalid())
}
fn atomic(e: AtomicFailure) -> CommitFailure {
    match e {
        AtomicFailure::RolledBack(e) => CommitFailure::DefinitelyRolledBack(e),
        AtomicFailure::Unknown(id) => CommitFailure::OutcomeUnknown(id),
    }
}
fn failed(e: EngineError) -> CommitFailure {
    CommitFailure::DefinitelyRolledBack(e)
}
fn checked_record(bytes: &[u8], command: CommandId) -> Result<DomainCommitV1, EngineError> {
    let mut value: DomainCommitV1 = serde_json::from_slice(bytes).map_err(|_| schema::failure())?;
    if canonical(&value)? != bytes
        || value.command_result.command_id != command
        || value.command_result.state != CommandState::Committed
        || value.command_result.commit != Some(value.seq)
    {
        return Err(schema::failure());
    }
    let saved = value.digest;
    value.digest = Digest::default();
    if hash(&canonical(&value)?) != saved {
        return Err(schema::failure());
    }
    value.digest = saved;
    Ok(value)
}
fn checked_command(
    bytes: &[u8],
    command: CommandId,
    digest: Digest,
) -> Result<DomainCommitV1, EngineError> {
    let value = checked_record(bytes, command)?;
    if value.command_result.digest != digest {
        return Err(EngineError::invalid());
    }
    Ok(value)
}
// The same provenance bindings apply to admission and persisted authority audit.
fn decision_bindings_match(
    decision: &DecisionEnvelopeV1,
    commit: &DomainCommitV1,
    position: usize,
) -> bool {
    decision.commit == commit.seq
        && decision.item_position as usize == position
        && decision.command_id == commit.command_result.command_id
        && decision.command_digest == commit.command_result.digest
}
fn item_counts_within_limits(
    records: &[AuthoritativeRecordV1],
    decisions: &[DecisionEnvelopeV1],
) -> bool {
    records.len().saturating_add(decisions.len()) <= MAX_COMMIT_ITEMS
        && records
            .iter()
            .filter(|r| matches!(r, AuthoritativeRecordV1::ObservationVersion(_)))
            .count()
            <= MAX_OBSERVATIONS
}
fn closure_manifest(
    records: &[AuthoritativeRecordV1],
) -> Result<&FrozenAccountingManifestV1, EngineError> {
    let mut manifests = records.iter().filter_map(|record| match record {
        AuthoritativeRecordV1::FrozenAccountingManifest(manifest) => Some(manifest),
        _ => None,
    });
    let manifest = manifests.next().ok_or_else(EngineError::invalid)?;
    if manifests.next().is_some() {
        return Err(EngineError::invalid());
    }
    Ok(manifest)
}
fn staged_tokens(input: &HistoryAppend) -> Vec<uuid::Uuid> {
    input.staged.iter().map(|staged| staged.token).collect()
}
fn closure_retry_matches(
    input: &HistoryAppend,
    previous: &DomainCommitV1,
) -> Result<(), EngineError> {
    if canonical(&input.records)? != canonical(&previous.records)?
        || canonical(&input.decisions)? != canonical(&previous.decisions)?
    {
        return Err(EngineError::invalid());
    }
    Ok(())
}
/// Storage-ready typed inputs only. C05 freezing and C03 command lifecycle are separate.
/// An append spends its staged handles: their staging rows are discarded when
/// the call returns, whatever its outcome.
pub struct HistoryAppend {
    pub prior_head: CommitSeq,
    pub records: Vec<AuthoritativeRecordV1>,
    pub decisions: Vec<DecisionEnvelopeV1>,
    pub result: CommandResultV1,
    pub staged: Vec<StagedBatchHandle>,
}
impl Writer {
    /// Test support: appends a commit and its frozen closure without the plan,
    /// freeze and evidence checks `commit` makes, so tests can build history
    /// that `commit` would refuse. Production code commits through `commit`.
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub async fn synthetic_append(
        &self,
        input: HistoryAppend,
        batch: currents_accounting::PreparedNativeOperations,
        control: &currents_accounting::ClosureControl,
    ) -> Result<DomainCommitV1, CommitFailure> {
        self.append_closure(input, batch, control, |_| Ok(())).await
    }
    /// Test support: appends `input` as a commit with no accounting effect. It
    /// adds the manifest of an empty frozen batch at `input.prior_head`, so a
    /// retry of the same input carries the same manifest.
    #[cfg(any(test, feature = "synthetic-test-fixtures"))]
    #[doc(hidden)]
    pub async fn synthetic_append_records(
        &self,
        input: HistoryAppend,
    ) -> Result<DomainCommitV1, CommitFailure> {
        let intent = AccountingIntent::NoEffect(NoEffectV1 {
            reason: "synthetic".into(),
        });
        self.synthetic_append_intent(input, &intent).await
    }
    /// Test support: like `synthetic_append_records`, but the commit declares
    /// the native calendar and policy, so a rejected append has a native
    /// effect to roll back.
    #[cfg(any(test, feature = "synthetic-test-fixtures"))]
    #[doc(hidden)]
    pub async fn synthetic_append_native(
        &self,
        input: HistoryAppend,
    ) -> Result<DomainCommitV1, CommitFailure> {
        let intent = AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
            accounts: vec![],
            units: vec![],
        });
        self.synthetic_append_intent(input, &intent).await
    }
    #[cfg(any(test, feature = "synthetic-test-fixtures"))]
    async fn synthetic_append_intent(
        &self,
        input: HistoryAppend,
        intent: &AccountingIntent,
    ) -> Result<DomainCommitV1, CommitFailure> {
        let (input, closure) = self.synthetic_frozen(input, intent).await?;
        self.append_closure(
            input,
            closure,
            &currents_accounting::ClosureControl::default(),
            |_| Ok(()),
        )
        .await
    }
    /// Adds the manifest of `intent` frozen at `input.prior_head` to `input`,
    /// and returns the closure that executes it.
    #[cfg(any(test, feature = "synthetic-test-fixtures"))]
    pub(crate) async fn synthetic_frozen(
        &self,
        mut input: HistoryAppend,
        intent: &AccountingIntent,
    ) -> Result<(HistoryAppend, currents_accounting::PreparedNativeOperations), CommitFailure> {
        use currents_accounting::AccountingAdapter;
        let prefix = self
            .synthetic_prefix(input.prior_head)
            .await
            .map_err(failed)?;
        let mut index = AccountingIndex::empty(prefix.native_head.clone());
        index.prefix = prefix.clone();
        let state = DomainState::new(index);
        let batch = Self::freeze(intent, &state).map_err(failed)?;
        let seed = hash(
            &[
                b"synthetic manifest".as_slice(),
                input.result.command_id.uuid().as_bytes(),
            ]
            .concat(),
        );
        let id =
            uuid::Uuid::from_slice(&seed.0[..16]).map_err(|_| failed(EngineError::invalid()))?;
        input
            .records
            .push(AuthoritativeRecordV1::FrozenAccountingManifest(
                AccountingAdapter::manifest(
                    ManifestId::new(id).ok_or_else(|| failed(EngineError::invalid()))?,
                    &batch,
                )
                .map_err(failed)?,
            ));
        let closure = AccountingAdapter::prepare_closure(&batch).map_err(failed)?;
        Ok((input, closure))
    }
    /// The accounting prefix after commit `through`, or the current tip when
    /// that commit does not exist.
    #[cfg(any(test, feature = "synthetic-test-fixtures"))]
    async fn synthetic_prefix(
        &self,
        through: CommitSeq,
    ) -> Result<AccountingPrefixV1, EngineError> {
        let read = |seq: u64| async move {
            let bytes: Option<Vec<u8>> =
                sqlx::query_scalar("SELECT canonical FROM currents_commits WHERE seq=?")
                    .bind(i64::try_from(seq).map_err(|_| EngineError::invalid())?)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(|error| schema::pool_failure(&self.rejection, error))?;
            bytes
                .map(|bytes| {
                    serde_json::from_slice::<DomainCommitV1>(&bytes).map_err(|_| schema::failure())
                })
                .transpose()
        };
        if through.0 > 0 {
            return match read(through.0).await? {
                Some(commit) => Ok(AccountingPrefixV1 {
                    through: commit.seq,
                    domain_digest: commit.digest,
                    native_head: commit.native_head_after,
                }),
                None => self.audited_prefix().await,
            };
        }
        // Every commit's manifest names the prefix it starts from, so the
        // first one holds the empty prefix with the native genesis head.
        match read(1).await? {
            Some(first) => Ok(closure_manifest(&first.records)?.preconditions.clone()),
            None => self.audited_prefix().await,
        }
    }
    /// A moved handle can never publish again, so its staging rows are dead
    /// once the append returns. Cleanup cannot change the append's outcome; the
    /// next open removes rows a failed cleanup leaves behind.
    async fn discard_staging(&self, tokens: &[uuid::Uuid]) {
        let _ = staging::discard(&self.pool, &self.rejection, tokens).await;
    }
    /// Lookup is evidence of a committed result only. Absence is not proof that
    /// admitted work settled; callers must await it or reopen/audit after a crash.
    pub async fn command_result(
        &self,
        command: CommandId,
        digest: Digest,
    ) -> Result<Option<DomainCommitV1>, EngineError> {
        let value = self.command_record(command).await?;
        if value
            .as_ref()
            .is_some_and(|commit| commit.command_result.digest != digest)
        {
            return Err(EngineError::invalid());
        }
        Ok(value)
    }
    /// Trusted service lookup. Authorize the returned scope before comparing the
    /// caller's digest, so an unauthorized caller cannot probe command identity.
    pub async fn command_record(
        &self,
        command: CommandId,
    ) -> Result<Option<DomainCommitV1>, EngineError> {
        let bytes: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT canonical FROM currents_commits WHERE command_id=?")
                .bind(command.uuid().as_bytes().as_slice())
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| schema::pool_failure(&self.rejection, error))?;
        bytes
            .map(|bytes| checked_record(&bytes, command))
            .transpose()
    }
    /// C04 closure execution; C05 supplies the opaque validated instructions.
    /// The instruction bytes are staged here and discarded with the input's
    /// own staged handles. `check` sees the new commit's stored bytes once
    /// its native closure and references are written, before COMMIT; an
    /// error rolls the commit back. A cancel request stops the commit only
    /// until `check` starts. A retry that finds the command committed skips
    /// it.
    pub(crate) async fn append_closure(
        &self,
        input: HistoryAppend,
        batch: currents_accounting::PreparedNativeOperations,
        control: &currents_accounting::ClosureControl,
        check: impl FnOnce(&[u8]) -> Result<(), EngineError> + Send,
    ) -> Result<DomainCommitV1, CommitFailure> {
        let mut tokens = staged_tokens(&input);
        let outcome = self
            .append_closure_once(input, batch, control, &mut tokens, check)
            .await;
        self.discard_staging(&tokens).await;
        outcome
    }
    async fn append_closure_once(
        &self,
        mut input: HistoryAppend,
        batch: currents_accounting::PreparedNativeOperations,
        control: &currents_accounting::ClosureControl,
        tokens: &mut Vec<uuid::Uuid>,
        check: impl FnOnce(&[u8]) -> Result<(), EngineError> + Send,
    ) -> Result<DomainCommitV1, CommitFailure> {
        control.claim().map_err(failed)?;
        let result = async {
            batch.validate_limits().map_err(failed)?;
            let manifest = closure_manifest(&input.records).map_err(failed)?;
            let frozen = currents_accounting::AccountingAdapter::from_manifest(
                manifest,
                batch.instruction_bytes(),
            )
            .map_err(failed)?;
            if frozen.result_expectations.native_operation_count.0
                != batch.operation_count().map_err(failed)? as u64
            {
                return Err(failed(EngineError::invalid()));
            }
            if let Some(previous) = self
                .command_result(input.result.command_id, input.result.digest)
                .await
                .map_err(failed)?
            {
                closure_retry_matches(&input, &previous).map_err(failed)?;
                return Ok(previous);
            }
            control.check_cancelled().map_err(failed)?;
            let staged = staging::stage(&self.pool, &self.rejection, batch.instruction_bytes())
                .await
                .map_err(failed)?;
            tokens.push(staged.token);
            input.staged.push(staged);
            self.append_inner(input, &batch, control, check).await
        }
        .await;
        control.settle();
        result
    }
    async fn append_inner(
        &self,
        input: HistoryAppend,
        batch: &currents_accounting::PreparedNativeOperations,
        control: &currents_accounting::ClosureControl,
        check: impl FnOnce(&[u8]) -> Result<(), EngineError> + Send,
    ) -> Result<DomainCommitV1, CommitFailure> {
        if !item_counts_within_limits(&input.records, &input.decisions) {
            return Err(failed(EngineError::invalid()));
        }
        for staged in &input.staged {
            staging::verify(&self.pool, &self.rejection, staged)
                .await
                .map_err(failed)?;
        }
        let mut tx = self
            .accounting
            .begin_authority(input.result.command_id)
            .await
            .map_err(|error| match error {
                AtomicFailure::RolledBack(error) => failed(schema::checked(&self.rejection, error)),
                unknown => atomic(unknown),
            })?;
        // Retry resolution precedes stale-head validation and every native effect.
        let retry = tx.command(input.result.command_id).await;
        match retry {
            Ok(Some(bytes)) => {
                let previous =
                    checked_command(&bytes, input.result.command_id, input.result.digest);
                tx.rollback().await.map_err(atomic)?;
                let previous = previous.map_err(failed)?;
                closure_retry_matches(&input, &previous).map_err(failed)?;
                return Ok(previous);
            }
            Err(error) => {
                tx.rollback().await.map_err(atomic)?;
                return Err(failed(error));
            }
            Ok(None) => {}
        }
        let work = async {
            let previous = tx.tip().await?;
            let previous: Option<DomainCommitV1> = previous
                .map(|b| serde_json::from_slice(&b).map_err(|_| schema::failure()))
                .transpose()?;
            let prior = previous.as_ref().map_or(CommitSeq(0), |c| c.seq);
            if prior != input.prior_head {
                return Err(EngineError::invalid());
            }
            let manifest = closure_manifest(&input.records)?;
            let prefix = AccountingPrefixV1 {
                through: prior,
                domain_digest: previous
                    .as_ref()
                    .map_or(Digest::default(), |commit| commit.digest),
                native_head: tx.native_head(),
            };
            if manifest.preconditions != prefix {
                return Err(EngineError::invalid());
            }
            tx.apply_closure(batch, control).await?;
            let next = CommitSeq(prior.0.checked_add(1).ok_or_else(EngineError::invalid)?);
            let number = seq(next)?;
            let mut result = input.result.clone();
            if result.state != CommandState::Committed {
                return Err(EngineError::invalid());
            }
            result.commit = Some(next);
            let mut commit = DomainCommitV1 {
                seq: next,
                previous_digest: previous.as_ref().map_or(Digest::default(), |c| c.digest),
                records: input.records,
                decisions: input.decisions,
                native_head_after: tx.native_head(),
                command_result: result,
                digest: Digest::default(),
            };
            for (offset, d) in commit.decisions.iter().enumerate() {
                if !decision_bindings_match(d, &commit, commit.records.len().saturating_add(offset))
                {
                    return Err(EngineError::invalid());
                }
            }
            let bytes = canonical(&commit)?;
            if bytes.len() > MAX_COMMIT {
                return Err(EngineError::invalid());
            }
            commit.digest = hash(&bytes);
            let stored = canonical(&commit)?;

            tx.insert_commit(
                number,
                &commit.previous_digest.0,
                &commit.digest.0,
                &stored,
                commit.command_result.command_id.uuid().as_bytes(),
            )
            .await?;
            let mut items = commit.records.clone();
            items.extend(
                commit
                    .decisions
                    .iter()
                    .cloned()
                    .map(AuthoritativeRecordV1::Decision),
            );
            let mut metadata = Vec::with_capacity(items.len());
            for (position, item) in items.iter().enumerate() {
                let bytes = canonical(item)?;
                if bytes.len() > staging::CHUNK {
                    return Err(EngineError::invalid());
                }
                let meta = crate::references::describe_in(&items, item)?;
                if meta.prefixes.iter().any(|p| *p > next.0) {
                    return Err(EngineError::invalid());
                }
                if let AuthoritativeRecordV1::Decision(d) = item
                    && !decision_bindings_match(d, &commit, position)
                {
                    return Err(EngineError::invalid());
                }
                tx.insert_item(number, position as i64, &meta.kind, &hash(&bytes).0)
                    .await?;
                for definition in &meta.definitions {
                    if definition.family
                        && tx
                            .definition(&definition.kind, &definition.id, Some(definition.version))
                            .await?
                            .is_some()
                    {
                        continue;
                    }
                    tx.insert_definition(
                        &definition.kind,
                        &definition.id,
                        definition.version,
                        number,
                        position as i64,
                    )
                    .await?;
                }
                metadata.push(meta);
            }
            // All same-commit definitions now exist in this dataset's authority
            // transaction. Invalid result references roll back its native effect too.
            let mut probes = Probes::default();
            let effects: Vec<Probed> =
                crate::references::command_effects(&commit.command_result.effects)
                    .map(|reference| probes.add(reference))
                    .collect();
            let mut references = Vec::with_capacity(metadata.len());
            let mut catalogs = BTreeMap::new();
            for meta in &metadata {
                let mut probed = Vec::with_capacity(meta.references.len());
                for reference in &meta.references {
                    let reference = if reference.kinds == ["DatasetCatalog"] {
                        let catalog = match catalogs.get(&reference.id) {
                            Some(catalog) => *catalog,
                            None => {
                                let catalog =
                                    declared_catalog(tx.dataset_commit(&reference.id).await?)?;
                                catalogs.insert(reference.id.clone(), catalog);
                                catalog
                            }
                        };
                        catalog_reference(reference, catalog)
                    } else {
                        reference.clone()
                    };
                    probed.push(probes.add(reference));
                }
                references.push(probed);
            }
            let mut answers = Answers {
                versions: Vec::new(),
                records: Vec::new(),
            };
            for chunk in probes.chunks() {
                let chunk: Vec<(&str, &str, Option<i64>)> = chunk
                    .iter()
                    .map(|(kind, id, version)| (kind.as_str(), id.as_str(), *version))
                    .collect();
                answers.versions.extend(tx.definitions(&chunk).await?);
            }
            for chunk in probes.record_chunks() {
                let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
                answers.records.extend(
                    tx.record_definitions(&ids, &crate::references::RECORDS, number)
                        .await?,
                );
            }
            if !probes.answered(&answers) {
                return Err(EngineError::invalid());
            }
            for probed in &effects {
                if probed.single(&answers).is_none() {
                    return Err(EngineError::invalid());
                }
            }
            for staged in &input.staged {
                tx.promote_content(
                    staged.token.as_bytes(),
                    &staged.digest.0,
                    staged.size as i64,
                    number,
                )
                .await?;
            }
            // One statement writes every reference: a commit can name many.
            let mut rows = Vec::new();
            for (position, (meta, probed)) in metadata.iter().zip(&references).enumerate() {
                for probed in probed {
                    let (kind, version) =
                        probed.single(&answers).ok_or_else(EngineError::invalid)?;
                    rows.push((position as i64, kind, probed.reference.id.as_str(), version));
                }
                for content in &meta.contents {
                    let size = tx
                        .content_size(&content.digest.0)
                        .await?
                        .ok_or_else(EngineError::invalid)?;
                    if content.size.is_some_and(|v| v != size) {
                        return Err(EngineError::invalid());
                    }
                    tx.insert_content_reference(number, position as i64, &content.digest.0)
                        .await?;
                }
            }
            if !rows.is_empty() {
                tx.insert_references(number, &rows).await?;
            }
            // The last cancel point comes before `check`, which may move the
            // caller's projection over the commit.
            control.before_commit().await?;
            control.submit_commit()?;
            check(&stored)?;
            Ok::<_, EngineError>(commit)
        }
        .await;
        match work {
            Ok(commit) => {
                tx.commit_controlled(control).await.map_err(atomic)?;
                Ok(commit)
            }
            Err(e) => {
                tx.rollback().await.map_err(atomic)?;
                Err(failed(e))
            }
        }
    }
}
#[derive(Clone)]
pub struct HistoryReader {
    pub(crate) pool: SqlitePool,
    pub(crate) rejection: Rejection,
    /// A forensic reader's replay evidence reports native ledger damage in
    /// `problems`, so replay can rebuild from intact authority. A store's
    /// own reader fails with that damage instead.
    pub(crate) forensic: bool,
}
impl HistoryReader {
    pub(crate) fn new(pool: &CipherPool) -> Self {
        Self {
            pool: pool.pool().clone(),
            rejection: pool.rejection().clone(),
            forensic: false,
        }
    }
    /// The reader of a read-only source under evidence inspection.
    pub(crate) fn forensic(pool: &CipherPool) -> Self {
        Self {
            forensic: true,
            ..Self::new(pool)
        }
    }
    pub(crate) async fn audited_tip(&self) -> Result<Option<DomainCommitV1>, EngineError> {
        let mut stream = self.stream_prefix(self.head().await?).await?;
        let mut tip = None;
        while let Some(commit) = stream.next().await? {
            tip = Some(commit);
        }
        Ok(tip)
    }
    /// The last commit's sequence number, without verifying any commit.
    pub async fn head(&self) -> Result<CommitSeq, EngineError> {
        let head: i64 = sqlx::query_scalar("SELECT coalesce(max(seq),0) FROM currents_commits")
            .fetch_one(&self.pool)
            .await
            .map_err(|error| schema::pool_failure(&self.rejection, error))?;
        Ok(CommitSeq(
            u64::try_from(head).map_err(|_| schema::failure())?,
        ))
    }
    /// Fails unless the history still ends at `tip`, a commit a verified pass
    /// just read: nothing was appended and the last row still holds it.
    pub(crate) async fn still_ends_at(
        &self,
        tip: Option<&DomainCommitV1>,
    ) -> Result<(), EngineError> {
        let through = tip.map_or(CommitSeq(0), |c| c.seq);
        if self.head().await? != through {
            return Err(schema::failure());
        }
        if let Some(tip) = tip {
            let stored: Vec<u8> =
                sqlx::query_scalar("SELECT canonical FROM currents_commits WHERE seq=?")
                    .bind(seq(through)?)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(|error| schema::pool_failure(&self.rejection, error))?
                    .ok_or_else(schema::failure)?;
            if stored != canonical(tip)? {
                return Err(schema::failure());
            }
        }
        Ok(())
    }
    /// The domain digest the commit at `at` records, without verifying it,
    /// or `None` when history holds no such commit.
    pub async fn digest_at(&self, at: CommitSeq) -> Result<Option<Digest>, EngineError> {
        let digest: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT digest FROM currents_commits WHERE seq=?")
                .bind(seq(at)?)
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| schema::pool_failure(&self.rejection, error))?;
        digest
            .map(|bytes| bytes.try_into().map(Digest).map_err(|_| schema::failure()))
            .transpose()
    }
    /// A fixed database snapshot. Each next() holds at most one bounded commit.
    pub async fn stream_prefix(&self, through: CommitSeq) -> Result<HistoryStream, EngineError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|error| schema::pool_failure(&self.rejection, error))?;
        let head: i64 = sqlx::query_scalar("SELECT coalesce(max(seq),0) FROM currents_commits")
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| schema::pool_failure(&self.rejection, error))?;
        if seq(through)? > head {
            return Err(schema::failure());
        }
        Ok(HistoryStream {
            tx,
            next: 1,
            through: seq(through)?,
            previous: Digest::default(),
            catalogs: BTreeMap::new(),
        })
    }
    /// Like `stream_prefix`, but starts after a commit the caller already
    /// verified. `previous` is that commit's digest, so the chain check still
    /// links every yielded commit to it.
    pub async fn stream_after(
        &self,
        after: CommitSeq,
        previous: Digest,
        through: CommitSeq,
    ) -> Result<HistoryStream, EngineError> {
        if after.0 > through.0 {
            return Err(EngineError::invalid());
        }
        let mut stream = self.stream_prefix(through).await?;
        stream.next = seq(after)?
            .checked_add(1)
            .ok_or_else(EngineError::invalid)?;
        stream.previous = previous;
        Ok(stream)
    }
    /// Test support: reads the prefix whole, bounded to 64 MiB in total.
    /// Production readers use `stream_prefix`.
    #[cfg(any(test, feature = "synthetic-test-fixtures"))]
    #[doc(hidden)]
    pub async fn read_prefix(
        &self,
        through: CommitSeq,
    ) -> Result<Vec<DomainCommitV1>, EngineError> {
        let mut stream = self.stream_prefix(through).await?;
        let mut result = Vec::new();
        let mut bytes = 0usize;
        while let Some(c) = stream.next().await? {
            bytes = bytes
                .checked_add(canonical(&c)?.len())
                .ok_or_else(schema::failure)?;
            if bytes > MAX_COMMIT {
                return Err(EngineError::invalid());
            }
            result.push(c);
        }
        Ok(result)
    }
    /// Test support: checks that the commit at `through` has `digest`.
    #[cfg(any(test, feature = "synthetic-test-fixtures"))]
    #[doc(hidden)]
    pub async fn verify_checkpoint(
        &self,
        through: CommitSeq,
        digest: Digest,
    ) -> Result<(), EngineError> {
        let mut stream = self.stream_prefix(through).await?;
        while stream.next().await?.is_some() {}
        if stream.previous != digest {
            return Err(schema::failure());
        }
        Ok(())
    }
    /// Verify content in the pinned snapshot before yielding bounded chunks.
    pub async fn stream_content(
        &self,
        through: CommitSeq,
        digest: Digest,
    ) -> Result<ContentStream, EngineError> {
        let prefix = self.stream_prefix(through).await?;
        let mut tx = prefix.tx;
        verify_blob(&mut tx, digest, seq(through)?, None, None).await?;
        Ok(ContentStream {
            tx,
            digest,
            next: 0,
        })
    }
    /// Whether a commit through `through` retains the content `digest` names.
    /// `stream_content` still verifies the bytes.
    pub async fn retains(&self, through: CommitSeq, digest: Digest) -> Result<bool, EngineError> {
        let found: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM currents_blobs WHERE digest=? AND first_seq<=?")
                .bind(digest.0.as_slice())
                .bind(seq(through)?)
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| schema::pool_failure(&self.rejection, error))?;
        Ok(found.is_some())
    }
    /// Test support: how many contents the commits through `through` retain.
    #[cfg(any(test, feature = "synthetic-test-fixtures"))]
    #[doc(hidden)]
    pub async fn content_count(&self, through: CommitSeq) -> Result<u64, EngineError> {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM currents_blobs WHERE first_seq<=?")
            .bind(seq(through)?)
            .fetch_one(&self.pool)
            .await
            .map_err(|error| schema::pool_failure(&self.rejection, error))?;
        u64::try_from(n).map_err(|_| schema::failure())
    }
}
pub struct HistoryStream {
    tx: Transaction<'static, Sqlite>,
    next: i64,
    through: i64,
    previous: Digest,
    /// Each dataset's unit catalog, by dataset ID. A dataset's declaration
    /// never changes, so one lookup serves the rest of the stream.
    catalogs: BTreeMap<String, UnitCatalogId>,
}
impl HistoryStream {
    /// The stream's read transaction, so a caller reads other rows from the
    /// same snapshot.
    pub(crate) fn transaction(&mut self) -> &mut sqlx::SqliteConnection {
        &mut self.tx
    }
    pub async fn next(&mut self) -> Result<Option<DomainCommitV1>, EngineError> {
        if self.next > self.through {
            return Ok(None);
        }
        let row=sqlx::query("SELECT canonical,checkpoint,digest,previous_digest,command_id FROM currents_commits WHERE seq=?").bind(self.next).fetch_optional(&mut *self.tx).await.map_err(schema::sql_failure)?.ok_or_else(schema::failure)?;
        let bytes: Vec<u8> = row.try_get("canonical").map_err(|_| schema::failure())?;
        if bytes.len() > MAX_COMMIT {
            return Err(schema::failure());
        }
        let mut c: DomainCommitV1 =
            serde_json::from_slice(&bytes).map_err(|_| schema::failure())?;
        if !item_counts_within_limits(&c.records, &c.decisions)
            || canonical(&c)? != bytes
            || seq(c.seq).map_err(|_| schema::failure())? != self.next
            || c.previous_digest != self.previous
            || c.command_result.commit != Some(c.seq)
            || c.command_result.state != CommandState::Committed
        {
            return Err(schema::failure());
        }
        let stored = c.digest;
        c.digest = Digest::default();
        if hash(&canonical(&c)?) != stored {
            return Err(schema::failure());
        }
        c.digest = stored;
        let digest: Vec<u8> = row.try_get("digest").map_err(|_| schema::failure())?;
        let prev: Vec<u8> = row
            .try_get("previous_digest")
            .map_err(|_| schema::failure())?;
        let command: Vec<u8> = row.try_get("command_id").map_err(|_| schema::failure())?;
        if digest != stored.0
            || prev != c.previous_digest.0
            || command != c.command_result.command_id.uuid().as_bytes()
        {
            return Err(schema::failure());
        }
        let checkpoint: String = row.try_get("checkpoint").map_err(|_| schema::failure())?;
        verify_native_checkpoint(&c.native_head_after, &checkpoint)
            .map_err(|_| schema::failure())?;
        let mut items = c.records.clone();
        items.extend(
            c.decisions
                .iter()
                .cloned()
                .map(AuthoritativeRecordV1::Decision),
        );
        let mut rows = CommitRows::read(&mut self.tx, self.next, items.len()).await?;
        // Keep only verified byte counts, never payloads. Entries are bounded by
        // content references in this size-bounded commit, and are discarded on
        // every return (including failure), not retained for the whole archive.
        let mut verified_content = BTreeMap::new();
        let mut probes = Probes::default();
        let mut described = describe(
            &mut self.tx,
            &items,
            self.next,
            &mut probes,
            &mut self.catalogs,
        )
        .await
        .into_iter();
        let effects: Vec<Probed> = crate::references::command_effects(&c.command_result.effects)
            .map(|reference| probes.add(reference))
            .collect();
        // A failed lookup surfaces where the first answer is needed, as before.
        let looked_up = definition_versions(&mut self.tx, &probes, self.next).await;
        let answers = || looked_up.as_ref().map_err(Clone::clone);
        for (position, (item, row)) in items.iter().zip(&rows.items).enumerate() {
            let bytes = canonical(item)?;
            if bytes.len() > staging::CHUNK {
                return Err(schema::failure());
            }
            let Described {
                meta,
                references,
                families,
            } = described.next().ok_or_else(schema::failure)??;
            if meta.prefixes.iter().any(|p| *p > c.seq.0) {
                return Err(schema::failure());
            }
            if let AuthoritativeRecordV1::Decision(decision) = item
                && !decision_bindings_match(decision, &c, position)
            {
                return Err(schema::failure());
            }
            if row.digest != hash(&bytes).0 || row.kind != meta.kind {
                return Err(schema::failure());
            }
            let mut expected_references = Vec::new();
            for probed in references {
                let probed = probed?;
                let (kind, version) = probed.single(answers()?).ok_or_else(schema::failure)?;
                expected_references.push((kind.to_owned(), probed.reference.id.clone(), version));
            }
            let mut actual_references = std::mem::take(&mut rows.references[position]);
            expected_references.sort();
            actual_references.sort();
            if expected_references != actual_references {
                return Err(schema::failure());
            }
            // An item defines each key here unless it is a family member,
            // which may instead reuse a definition from an earlier commit.
            let mut expected_definitions = Vec::new();
            for (definition, family) in meta.definitions.iter().zip(families) {
                let key = (
                    definition.kind.clone(),
                    definition.id.clone(),
                    definition.version,
                );
                let here = rows.definitions[position].contains(&key);
                let defined = match family {
                    Some(probed) => probed.single(answers()?).is_some(),
                    None => here,
                };
                if !defined {
                    return Err(schema::failure());
                }
                if here {
                    expected_definitions.push(key);
                }
            }
            let mut actual_definitions = std::mem::take(&mut rows.definitions[position]);
            expected_definitions.sort();
            expected_definitions.dedup();
            actual_definitions.sort();
            if expected_definitions != actual_definitions {
                return Err(schema::failure());
            }
            let mut expected_content: Vec<Vec<u8>> =
                meta.contents.iter().map(|c| c.digest.0.to_vec()).collect();
            let mut actual_content = std::mem::take(&mut rows.contents[position]);
            expected_content.sort();
            actual_content.sort();
            if expected_content != actual_content {
                return Err(schema::failure());
            }
            for content in meta.contents {
                let size = verify_blob(
                    &mut self.tx,
                    content.digest,
                    self.next,
                    content.size,
                    verified_content.get(&content.digest).copied(),
                )
                .await?;
                verified_content.insert(content.digest, size);
            }
        }
        // Resolve against this commit's prefix, not the requested stream cutoff:
        // a later definition must never legitimize an earlier command result.
        for probed in &effects {
            if probed.single(answers()?).is_none() {
                return Err(schema::failure());
            }
        }
        self.previous = stored;
        self.next = self.next.checked_add(1).ok_or_else(schema::failure)?;
        Ok(Some(c))
    }
}
/// One stored item's metadata, with each reference ready to resolve and a
/// probe for each family definition, in definition order.
struct Described {
    meta: crate::references::Metadata,
    references: Vec<Result<Probed, EngineError>>,
    families: Vec<Option<Probed>>,
}
/// One stored item's row.
struct ItemRow {
    digest: Vec<u8>,
    kind: String,
}
type Key = (String, String, i64);
/// One commit's stored rows, one statement per table, grouped by item position.
struct CommitRows {
    items: Vec<ItemRow>,
    references: Vec<Vec<Key>>,
    definitions: Vec<Vec<Key>>,
    contents: Vec<Vec<Vec<u8>>>,
}
impl CommitRows {
    /// Fails unless the commit stores exactly `count` items, at positions
    /// `0..count`, and every other row belongs to one of them.
    async fn read(
        tx: &mut Transaction<'static, Sqlite>,
        seq: i64,
        count: usize,
    ) -> Result<Self, EngineError> {
        let items: Vec<(i64, Vec<u8>, String)> = sqlx::query_as(COMMIT_ITEMS)
            .bind(seq)
            .fetch_all(&mut **tx)
            .await
            .map_err(schema::sql_failure)?;
        if items.len() != count
            || items
                .iter()
                .enumerate()
                .any(|(index, item)| usize::try_from(item.0) != Ok(index))
        {
            return Err(schema::failure());
        }
        let references: Vec<(i64, String, String, i64)> = sqlx::query_as(COMMIT_REFERENCES)
            .bind(seq)
            .fetch_all(&mut **tx)
            .await
            .map_err(schema::sql_failure)?;
        let definitions: Vec<(i64, String, String, i64)> = sqlx::query_as(COMMIT_DEFINITIONS)
            .bind(seq)
            .fetch_all(&mut **tx)
            .await
            .map_err(schema::sql_failure)?;
        let contents: Vec<(i64, Vec<u8>)> = sqlx::query_as(COMMIT_CONTENTS)
            .bind(seq)
            .fetch_all(&mut **tx)
            .await
            .map_err(schema::sql_failure)?;
        Ok(Self {
            items: items
                .into_iter()
                .map(|(_, digest, kind)| ItemRow { digest, kind })
                .collect(),
            references: by_position(
                count,
                references
                    .into_iter()
                    .map(|(position, kind, id, version)| (position, (kind, id, version))),
            )?,
            definitions: by_position(
                count,
                definitions
                    .into_iter()
                    .map(|(position, kind, id, version)| (position, (kind, id, version))),
            )?,
            contents: by_position(count, contents)?,
        })
    }
}
/// Groups rows by item position. A row outside `0..count` is damage.
fn by_position<T>(
    count: usize,
    rows: impl IntoIterator<Item = (i64, T)>,
) -> Result<Vec<Vec<T>>, EngineError> {
    let mut grouped: Vec<Vec<T>> = (0..count).map(|_| Vec::new()).collect();
    for (position, row) in rows {
        usize::try_from(position)
            .ok()
            .and_then(|position| grouped.get_mut(position))
            .ok_or_else(schema::failure)?
            .push(row);
    }
    Ok(grouped)
}
/// Describe a stored commit's items and collect their definition probes before
/// the item loop. It stops at the first failure, which the loop then reports
/// when it reaches that item, so errors keep their item order and class.
async fn describe(
    tx: &mut Transaction<'static, Sqlite>,
    items: &[AuthoritativeRecordV1],
    through: i64,
    probes: &mut Probes,
    catalogs: &mut BTreeMap<String, UnitCatalogId>,
) -> Vec<Result<Described, EngineError>> {
    let mut described = Vec::with_capacity(items.len());
    for item in items {
        let meta = match crate::references::describe_in(items, item) {
            Ok(meta) => meta,
            Err(error) => {
                described.push(Err(match error.class {
                    // Supported stored records are authority, not repairable caller input.
                    // Preserve unsupported-version and any other distinct error classes.
                    ErrorClass::InvalidReference => schema::failure(),
                    _ => error,
                }));
                break;
            }
        };
        let mut references = Vec::with_capacity(meta.references.len());
        let mut failed = false;
        for reference in &meta.references {
            let reference = if reference.kinds == ["DatasetCatalog"] {
                let catalog = match catalogs.get(&reference.id) {
                    Some(catalog) => Ok(*catalog),
                    None => sqlx::query_as("SELECT c.canonical, d.position FROM currents_definitions d JOIN currents_commits c ON c.seq=d.seq WHERE d.kind='Dataset' AND d.id=? AND d.version=0 AND d.seq<=?").bind(&reference.id).bind(through).fetch_optional(&mut **tx).await.map_err(schema::sql_failure).and_then(declared_catalog),
                };
                if let Ok(catalog) = catalog {
                    catalogs.insert(reference.id.clone(), catalog);
                }
                catalog.map(|catalog| catalog_reference(reference, catalog))
            } else {
                Ok(reference.clone())
            };
            failed = reference.is_err();
            references.push(reference.map(|reference| probes.add(reference)));
            if failed {
                break;
            }
        }
        let families = if failed {
            vec![]
        } else {
            meta.definitions
                .iter()
                .map(|definition| {
                    definition.family.then(|| {
                        probes.add(crate::references::Reference {
                            kinds: vec![definition.kind.clone()],
                            id: definition.id.clone(),
                            version: Some(definition.version),
                        })
                    })
                })
                .collect()
        };
        described.push(Ok(Described {
            meta,
            references,
            families,
        }));
        if failed {
            break;
        }
    }
    described
}
/// Answer every probe and record ID at the commit's own prefix, one statement
/// per chunk.
async fn definition_versions(
    tx: &mut Transaction<'static, Sqlite>,
    probes: &Probes,
    through: i64,
) -> Result<Answers, EngineError> {
    let mut answers = Answers {
        versions: Vec::new(),
        records: Vec::new(),
    };
    for chunk in probes.chunks() {
        let json = serde_json::to_string(chunk).map_err(|_| schema::failure())?;
        let found: Vec<Option<i64>> = sqlx::query_scalar(DEFINITION_VERSIONS)
            .bind(json)
            .bind(through)
            .fetch_all(&mut **tx)
            .await
            .map_err(schema::sql_failure)?;
        if found.len() != chunk.len() {
            return Err(schema::failure());
        }
        answers.versions.extend(found);
    }
    let kinds =
        serde_json::to_string(&*crate::references::RECORDS).map_err(|_| schema::failure())?;
    for chunk in probes.record_chunks() {
        let ids = serde_json::to_string(chunk).map_err(|_| schema::failure())?;
        let found: Vec<RecordDefinition> = sqlx::query_as(RECORD_DEFINITIONS)
            .bind(ids)
            .bind(&kinds)
            .bind(through)
            .fetch_all(&mut **tx)
            .await
            .map_err(schema::sql_failure)?;
        if found.len() != chunk.len() {
            return Err(schema::failure());
        }
        answers.records.extend(found);
    }
    Ok(answers)
}
async fn verify_blob(
    tx: &mut Transaction<'static, Sqlite>,
    digest: Digest,
    through: i64,
    expected: Option<i64>,
    // A successful full verification in this commit and this pinned transaction.
    verified_byte_count: Option<i64>,
) -> Result<i64, EngineError> {
    let size: Option<i64> =
        sqlx::query_scalar("SELECT byte_count FROM currents_blobs WHERE digest=? AND first_seq<=?")
            .bind(digest.0.as_slice())
            .bind(through)
            .fetch_optional(&mut **tx)
            .await
            .map_err(schema::sql_failure)?;
    let size = size.ok_or_else(schema::failure)?;
    if expected.is_some_and(|v| v != size) {
        return Err(schema::failure());
    }
    // Visibility and the current reference's expected size must be checked even
    // when an earlier reference already verified all chunks for this digest.
    if let Some(verified) = verified_byte_count {
        return if verified == size {
            Ok(verified)
        } else {
            Err(schema::failure())
        };
    }
    let mut total = 0usize;
    let mut index = 0i64;
    let mut hash = Sha256::new();
    loop {
        let row = sqlx::query(
            "SELECT bytes,chunk_digest FROM currents_chunks WHERE digest=? AND position=?",
        )
        .bind(digest.0.as_slice())
        .bind(index)
        .fetch_optional(&mut **tx)
        .await
        .map_err(schema::sql_failure)?;
        let Some(row) = row else { break };
        let bytes: Vec<u8> = row.try_get("bytes").map_err(|_| schema::failure())?;
        let chunk: Vec<u8> = row.try_get("chunk_digest").map_err(|_| schema::failure())?;
        #[cfg(test)]
        tests::record_chunk_verification();
        if bytes.len() > staging::CHUNK || Sha256::digest(&bytes).as_slice() != chunk {
            return Err(schema::failure());
        }
        total = total.saturating_add(bytes.len());
        if total > staging::MAX_FILE {
            return Err(schema::failure());
        }
        hash.update(bytes);
        index = index.saturating_add(1);
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM currents_chunks WHERE digest=?")
        .bind(digest.0.as_slice())
        .fetch_one(&mut **tx)
        .await
        .map_err(schema::sql_failure)?;
    if count != index || total as i64 != size || <[u8; 32]>::from(hash.finalize()) != digest.0 {
        return Err(schema::failure());
    }
    Ok(total as i64)
}

/// Streaming bytes from an already verified immutable content object and snapshot.
pub struct ContentStream {
    tx: Transaction<'static, Sqlite>,
    digest: Digest,
    next: i64,
}
impl ContentStream {
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, EngineError> {
        let bytes =
            sqlx::query_scalar("SELECT bytes FROM currents_chunks WHERE digest=? AND position=?")
                .bind(self.digest.0.as_slice())
                .bind(self.next)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(schema::sql_failure)?;
        self.next = self.next.checked_add(1).ok_or_else(schema::failure)?;
        Ok(bytes)
    }
}

/// The unit catalog a dataset declares, from the commit that declares the
/// dataset and the declaration's position in it.
fn declared_catalog(row: Option<(Vec<u8>, i64)>) -> Result<UnitCatalogId, EngineError> {
    let (bytes, position) = row.ok_or_else(EngineError::invalid)?;
    let commit: DomainCommitV1 = serde_json::from_slice(&bytes).map_err(|_| schema::failure())?;
    match usize::try_from(position)
        .ok()
        .and_then(|position| commit.records.get(position))
    {
        Some(AuthoritativeRecordV1::Dataset(dataset)) => Ok(dataset.unit_catalog),
        _ => Err(schema::failure()),
    }
}
/// A read basis's catalog version names a version of its dataset's catalog.
fn catalog_reference(
    reference: &crate::references::Reference,
    catalog: UnitCatalogId,
) -> crate::references::Reference {
    crate::references::Reference {
        kinds: vec!["UnitCatalogVersion".into()],
        id: catalog.to_string(),
        version: reference.version,
    }
}

mod definitions;
pub(crate) use definitions::RECORD_DEFINITIONS;
use definitions::{Answers, DEFINITION_VERSIONS, Probed, Probes, RecordDefinition};

#[cfg(test)]
mod audit_parity_tests;
#[cfg(test)]
mod decision_bindings_tests;
#[cfg(test)]
mod effects_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod lookup_tests;
