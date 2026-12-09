//! C06 typed full-correspondence report.
use currents_accounting::AtomicStore;
use currents_types::{
    accounting::{AccountingBatchV1, FrozenNativeOperationV1},
    errors::EngineError,
    ids::{CommitSeq, Digest},
    records::AuthoritativeRecordV1,
    results::{DomainCommitV1, NativeHead},
};
use sha2::{Digest as _, Sha256};
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayReport {
    pub through: CommitSeq,
    pub domain_hash: Digest,
    pub posting_hash: Digest,
    pub native_head: NativeHead,
    pub native_leaf_hash: Digest,
    pub identity_map_hash: Digest,
    pub problems: Vec<EngineError>,
}
/// Source evidence distinguishes an unavailable native-cache observation from a
/// verified leaf digest. A successful reconstructed report always has real hashes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayEvidence {
    pub through: CommitSeq,
    pub domain_hash: Digest,
    pub posting_hash: Digest,
    pub native_head: NativeHead,
    pub native_leaf_hash: Option<Digest>,
    pub identity_map_hash: Digest,
    pub problems: Vec<EngineError>,
}
impl ReplayEvidence {
    pub fn matches(&self, report: &ReplayReport) -> bool {
        self.through == report.through
            && self.domain_hash == report.domain_hash
            && self.posting_hash == report.posting_hash
            && self.native_head == report.native_head
            && self.identity_map_hash == report.identity_map_hash
            && self
                .native_leaf_hash
                .is_none_or(|hash| hash == report.native_leaf_hash)
    }
}
fn framed<T: serde::Serialize>(hash: &mut Sha256, value: &T) -> Result<(), EngineError> {
    let bytes = serde_json_canonicalizer::to_vec(value).map_err(|_| crate::schema::failure())?;
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
    Ok(())
}
/// The ordered C06 hashes of a history, built one verified commit at a time,
/// so a replay can compute them from the commits it already reads.
pub struct EvidenceHashes {
    domain: Sha256,
    postings: Sha256,
    identities: Sha256,
}
impl Default for EvidenceHashes {
    fn default() -> Self {
        Self::new()
    }
}
impl EvidenceHashes {
    pub fn new() -> Self {
        let mut domain = Sha256::new();
        domain.update(b"currents/domain/v1\0");
        let mut postings = Sha256::new();
        postings.update(b"currents/postings/v1\0");
        let mut identities = Sha256::new();
        identities.update(b"currents/identities/v1\0");
        Self {
            domain,
            postings,
            identities,
        }
    }
    /// `batches` holds the frozen batch of each manifest in `commit`, in
    /// record order.
    pub fn add(
        &mut self,
        commit: &DomainCommitV1,
        batches: &[AccountingBatchV1],
    ) -> Result<(), EngineError> {
        framed(&mut self.domain, commit)?;
        framed(
            &mut self.identities,
            &(&commit.command_result, &commit.native_head_after),
        )?;
        let mut batches = batches.iter();
        for record in &commit.records {
            match record {
                AuthoritativeRecordV1::Recognition(recognition) => {
                    framed(&mut self.postings, recognition)?
                }
                AuthoritativeRecordV1::FrozenAccountingManifest(_) => {
                    let batch = batches.next().ok_or_else(crate::schema::failure)?;
                    for operation in &batch.operations {
                        if let FrozenNativeOperationV1::Entry(entry) = operation {
                            framed(&mut self.postings, entry)?;
                        }
                    }
                }
                _ => {}
            }
        }
        if batches.next().is_some() {
            return Err(crate::schema::failure());
        }
        Ok(())
    }
    /// The domain, posting and identity-map hashes, in that order.
    pub fn digests(self) -> [Digest; 3] {
        [
            Digest(self.domain.finalize().into()),
            Digest(self.postings.finalize().into()),
            Digest(self.identities.finalize().into()),
        ]
    }
    fn finish(
        self,
        through: CommitSeq,
        native_head: NativeHead,
        native_leaf_hash: Option<Digest>,
        problems: Vec<EngineError>,
    ) -> ReplayEvidence {
        let [domain_hash, posting_hash, identity_map_hash] = self.digests();
        ReplayEvidence {
            through,
            domain_hash,
            posting_hash,
            native_head,
            native_leaf_hash,
            identity_map_hash,
            problems,
        }
    }
}
impl crate::HistoryReader {
    pub async fn audit_report(&self) -> Result<ReplayReport, EngineError> {
        let report = self.replay_evidence().await?;
        if let Some(error) = report.problems.first() {
            return Err(error.clone());
        }
        Ok(ReplayReport {
            through: report.through,
            domain_hash: report.domain_hash,
            posting_hash: report.posting_hash,
            native_head: report.native_head,
            native_leaf_hash: report.native_leaf_hash.ok_or_else(crate::schema::failure)?,
            identity_map_hash: report.identity_map_hash,
            problems: report.problems,
        })
    }
    /// Authority remains mandatory. A forensic reader labels disposable native
    /// projection errors; a store's own reader fails with them.
    pub async fn replay_evidence(&self) -> Result<ReplayEvidence, EngineError> {
        self.evidence_and_tip().await.map(|(evidence, _)| evidence)
    }
    /// One verified pass over the history yields the hashes and the tip.
    pub(crate) async fn evidence_and_tip(
        &self,
    ) -> Result<(ReplayEvidence, Option<DomainCommitV1>), EngineError> {
        crate::schema::attest(&self.pool)
            .await
            .map_err(|error| crate::schema::checked(&self.rejection, error))?;
        let failure = |error| crate::schema::pool_failure(&self.rejection, error);
        let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(&self.pool)
            .await
            .map_err(failure)?;
        if integrity != "ok" {
            return Err(crate::schema::failure());
        }
        let through = self.head().await?;
        let mut hashes = EvidenceHashes::new();
        let mut tip = None;
        let mut stream = self.stream_prefix(through).await?;
        while let Some(commit) = stream.next().await? {
            let mut batches = Vec::new();
            for record in &commit.records {
                if let AuthoritativeRecordV1::FrozenAccountingManifest(manifest) = record {
                    let bytes = self
                        .content_bytes(through, manifest.instructions.digest)
                        .await?;
                    batches.push(currents_accounting::AccountingAdapter::from_manifest(
                        manifest, &bytes,
                    )?);
                }
            }
            hashes.add(&commit, &batches)?;
            tip = Some(commit);
        }
        drop(stream);
        let accounting = AtomicStore::from_existing_pool(self.pool.clone()).await;
        let observed = match &accounting {
            Ok(accounting) => accounting.read_history_leaves().await.ok(),
            Err(_) => None,
        };
        let native_head = tip
            .as_ref()
            .map(|c| c.native_head_after.clone())
            .or_else(|| observed.as_ref().map(|(head, _)| head.clone()))
            .ok_or_else(crate::schema::failure)?;
        let native_leaf_hash = observed
            .as_ref()
            .filter(|(head, _)| *head == native_head)
            .map(|(_, hash)| *hash);
        let native_audit = match &accounting {
            Ok(accounting) => accounting.audit_history().await,
            Err(error) => Err(error.clone()),
        };
        let mut problems = vec![];
        match native_audit {
            Ok((head, leaves))
                if head == native_head
                    && Some(leaves) == native_leaf_hash
                    && observed
                        .as_ref()
                        .is_some_and(|(observed, _)| *observed == native_head) => {}
            _ => problems.push(crate::schema::failure()),
        }
        // The pass verified every commit through `tip`; the history must still
        // end there, so the native audit above saw the same prefix.
        self.still_ends_at(tip.as_ref()).await?;
        if !self.forensic
            && let Some(problem) = problems.first()
        {
            return Err(problem.clone());
        }
        Ok((
            hashes.finish(through, native_head, native_leaf_hash, problems),
            tip,
        ))
    }
    /// Bounded full content for frozen instructions and one evidence object.
    pub async fn content_bytes(
        &self,
        through: CommitSeq,
        digest: Digest,
    ) -> Result<Vec<u8>, EngineError> {
        let mut stream = self.stream_content(through, digest).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await? {
            if bytes.len().saturating_add(chunk.len()) > crate::staging::MAX_FILE {
                return Err(EngineError::invalid());
            }
            bytes.extend(chunk);
        }
        Ok(bytes)
    }
}
