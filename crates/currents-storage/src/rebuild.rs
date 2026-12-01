//! Storage-only frozen replay I/O. No policy evaluation or service dependency.
use crate::{EncryptedStore, HistoryReader, history::HistoryAppend};
use currents_accounting::{AccountingAdapter, ClosureControl};
use currents_types::{
    accounting::{
        AccountingBatchV1, AccountingIndexV1, DateConversionPolicyV1, FrozenAccountingManifestV1,
        FrozenNativeOperationV1,
    },
    commands::DomainCommitV1,
    errors::EngineError,
    ids::{CommitSeq, DatePolicyId},
    records::AuthoritativeRecordV1,
    state::{DomainState, Records},
};
use std::collections::{BTreeMap, BTreeSet};

/// One commit's frozen instructions, read against the prior prefix before
/// the projection moves over the commit.
pub struct FrozenCommit {
    prior_through: CommitSeq,
    instructions: Vec<u8>,
    batch: AccountingBatchV1,
    /// The prior prefix's date-policy record for each entry policy the
    /// accounting index lacks.
    declared: BTreeMap<(DatePolicyId, u32), DateConversionPolicyV1>,
}
impl FrozenCommit {
    /// The batch `manifest` freezes, read from its canonical
    /// `instructions` as replay reads it, against the `prior` prefix.
    pub(crate) fn parse(
        prior: &DomainState,
        manifest: &FrozenAccountingManifestV1,
        instructions: Vec<u8>,
    ) -> Result<Self, EngineError> {
        let batch = AccountingAdapter::from_manifest(manifest, &instructions)?;
        let mut declared = BTreeMap::new();
        if let Some(index) = prior.accounting() {
            for operation in &batch.operations {
                let FrozenNativeOperationV1::Entry(entry) = operation else {
                    continue;
                };
                let key = (entry.date_policy.id, entry.date_policy.version);
                if index.date_policies.contains_key(&key) || declared.contains_key(&key) {
                    continue;
                }
                if let Some(policy) = prior
                    .records()
                    .of::<DateConversionPolicyV1>()
                    .find(|p| (p.id, p.version) == key)
                {
                    declared.insert(key, policy.clone());
                }
            }
        }
        Ok(Self {
            prior_through: prior.through(),
            instructions,
            batch,
            declared,
        })
    }
    /// Move the accounting index of `state`, which already holds the
    /// commit's domain records, over the commit in place, and check the
    /// batch's correspondence with the moved index. On error the index is
    /// unchanged.
    pub fn advance(
        &self,
        state: &mut DomainState,
        commit: &DomainCommitV1,
    ) -> Result<(), EngineError> {
        state.advance_accounting(|index, records| {
            let index = index.ok_or_else(EngineError::invalid)?;
            self.advance_index(index, commit, records)
        })
    }
    /// Move `index` over the commit and check the batch against it.
    /// `records` holds every record the commit names from the prior prefix.
    fn advance_index(
        &self,
        index: &mut AccountingIndexV1,
        commit: &DomainCommitV1,
        records: &Records,
    ) -> Result<(), EngineError> {
        AccountingAdapter::advance_in_place(
            index,
            self.prior_through,
            commit,
            &self.instructions,
            |wanted| self.declared.get(&(wanted.id, wanted.version)).cloned(),
            |index| AccountingAdapter::verify_correspondence(commit, &self.batch, index, records),
        )
    }
}

impl HistoryReader {
    /// Read and parse the commit's frozen instructions against the `prior`
    /// prefix, without staging content or opening a destination.
    pub async fn frozen(
        &self,
        prior: &DomainState,
        commit: &DomainCommitV1,
    ) -> Result<FrozenCommit, EngineError> {
        let mut manifests = commit.records.iter().filter_map(|record| match record {
            AuthoritativeRecordV1::FrozenAccountingManifest(m) => Some(m),
            _ => None,
        });
        let (Some(manifest), None) = (manifests.next(), manifests.next()) else {
            return Err(crate::schema::failure());
        };
        let instructions = self
            .content_bytes(commit.seq, manifest.instructions.digest)
            .await?;
        FrozenCommit::parse(prior, manifest, instructions)
    }

    /// Validate frozen semantics against an authenticated commit without
    /// staging content, opening a destination, or applying native writes.
    pub async fn verify_retained_accounting(
        &self,
        state: &DomainState,
        commit: &DomainCommitV1,
    ) -> Result<AccountingIndexV1, EngineError> {
        let frozen = self.frozen(state, commit).await?;
        let mut index = state
            .accounting()
            .cloned()
            .ok_or_else(EngineError::invalid)?;
        frozen.advance_index(&mut index, commit, state.records())?;
        Ok(index)
    }

    /// Replay exactly one already accepted commit, including every retained blob.
    /// Returns the accounting index only after the destination commit is
    /// identical, and adds the commit to `hashes`.
    pub async fn rebuild_commit(
        &self,
        destination: &EncryptedStore,
        state: &DomainState,
        commit: &DomainCommitV1,
        hashes: &mut crate::EvidenceHashes,
    ) -> Result<AccountingIndexV1, EngineError> {
        let frozen = self.frozen(state, commit).await?;
        // Independently validate frozen semantics/ownership before writing any authority.
        let mut index = state
            .accounting()
            .cloned()
            .ok_or_else(EngineError::invalid)?;
        frozen.advance_index(&mut index, commit, state.records())?;
        self.write_frozen(destination, &frozen, commit, hashes)
            .await?;
        Ok(index)
    }

    /// Write one already accepted and checked commit to `destination`,
    /// including every retained blob, and add it to `hashes` once the
    /// destination commit is identical.
    pub async fn write_frozen(
        &self,
        destination: &EncryptedStore,
        frozen: &FrozenCommit,
        commit: &DomainCommitV1,
        hashes: &mut crate::EvidenceHashes,
    ) -> Result<(), EngineError> {
        let mut seen = BTreeSet::new();
        let mut staged = Vec::new();
        for record in &commit.records {
            let metadata = crate::references::describe(record)?;
            for content in metadata.contents {
                if seen.insert(content.digest.0) {
                    let bytes = self.content_bytes(commit.seq, content.digest).await?;
                    staged.push(destination.stage(&bytes).await?);
                }
            }
        }
        let input = HistoryAppend {
            prior_head: frozen.prior_through,
            records: commit.records.clone(),
            decisions: commit.decisions.clone(),
            result: commit.command_result.clone(),
            staged,
        };
        let written = destination
            .writer()
            .append_closure(
                input,
                AccountingAdapter::prepare_closure(&frozen.batch)?,
                &ClosureControl::default(),
                |_| Ok(()),
            )
            .await;
        // A busy destination is retryable; any other failed replay is damage.
        let written = written.map_err(|failure| match failure {
            crate::CommitFailure::DefinitelyRolledBack(error)
                if error == EngineError::unavailable() =>
            {
                error
            }
            _ => crate::schema::failure(),
        })?;
        if written != *commit {
            return Err(crate::schema::failure());
        }
        hashes.add(commit, std::slice::from_ref(&frozen.batch))
    }
}
