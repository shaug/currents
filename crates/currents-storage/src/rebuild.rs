//! Storage-only frozen replay I/O. No policy evaluation or service dependency.
use crate::{EncryptedStore, HistoryReader, StagedBatchHandle, history::HistoryAppend};
use currents_accounting::{AccountingAdapter, ClosureControl};
use currents_types::{
    accounting::{AccountingBatchV1, AccountingIndex, FrozenAccountingManifestV1},
    errors::EngineError,
    ids::{CommitSeq, Digest},
    records::AuthoritativeRecordV1,
    results::DomainCommitV1,
    state::{DomainState, Records},
};
use std::collections::BTreeSet;

/// One commit's frozen instructions, read against the prior prefix before
/// the projection moves over the commit.
pub struct FrozenCommit {
    prior_through: CommitSeq,
    instructions: Vec<u8>,
    batch: AccountingBatchV1,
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
        Ok(Self {
            prior_through: prior.through(),
            instructions,
            batch,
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
        index: &mut AccountingIndex,
        commit: &DomainCommitV1,
        records: &Records,
    ) -> Result<(), EngineError> {
        AccountingAdapter::advance_in_place(
            index,
            self.prior_through,
            commit,
            &self.instructions,
            records,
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
        let manifest = frozen_manifest(commit)?;
        let instructions = self
            .content_bytes(commit.seq, manifest.instructions.digest)
            .await?;
        FrozenCommit::parse(prior, manifest, instructions)
    }

    /// Test support: replays exactly one already accepted commit, including
    /// every retained blob. Returns the accounting index only after the
    /// destination commit is identical, and adds the commit to `hashes`.
    #[cfg(any(test, feature = "synthetic-test-fixtures"))]
    #[doc(hidden)]
    pub async fn rebuild_commit(
        &self,
        destination: &EncryptedStore,
        state: &DomainState,
        commit: &DomainCommitV1,
        hashes: &mut crate::EvidenceHashes,
    ) -> Result<AccountingIndex, EngineError> {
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
        let mut staged = Vec::new();
        for digest in content_digests(commit)? {
            let bytes = self.content_bytes(commit.seq, digest).await?;
            staged.push(destination.stage(&bytes).await?);
        }
        append_copy(
            destination,
            commit,
            frozen.prior_through,
            &frozen.batch,
            staged,
        )
        .await?;
        hashes.add(commit, std::slice::from_ref(&frozen.batch))
    }
}

/// The one frozen accounting manifest every commit holds.
pub(crate) fn frozen_manifest(
    commit: &DomainCommitV1,
) -> Result<&FrozenAccountingManifestV1, EngineError> {
    let mut manifests = commit.records.iter().filter_map(|record| match record {
        AuthoritativeRecordV1::FrozenAccountingManifest(m) => Some(m),
        _ => None,
    });
    let (Some(manifest), None) = (manifests.next(), manifests.next()) else {
        return Err(crate::schema::failure());
    };
    Ok(manifest)
}

/// The digest of each evidence object the commit's records name, once each,
/// in the order they first appear.
pub(crate) fn content_digests(commit: &DomainCommitV1) -> Result<Vec<Digest>, EngineError> {
    let mut seen = BTreeSet::new();
    let mut digests = Vec::new();
    for record in &commit.records {
        for content in crate::references::describe(record)?.contents {
            if seen.insert(content.digest.0) {
                digests.push(content.digest);
            }
        }
    }
    Ok(digests)
}

/// Appends `commit`, accepted in another store, to `destination` after
/// `prior_head`, with its `staged` evidence and the closure of its frozen
/// `batch`, and requires the stored commit to be identical.
pub(crate) async fn append_copy(
    destination: &EncryptedStore,
    commit: &DomainCommitV1,
    prior_head: CommitSeq,
    batch: &AccountingBatchV1,
    staged: Vec<StagedBatchHandle>,
) -> Result<(), EngineError> {
    let input = HistoryAppend {
        prior_head,
        records: commit.records.clone(),
        decisions: commit.decisions.clone(),
        result: commit.command_result.clone(),
        staged,
    };
    let written = destination
        .writer()
        .append_closure(
            input,
            AccountingAdapter::prepare_closure(batch)?,
            &ClosureControl::default(),
            |_| Ok(()),
        )
        .await;
    // A busy destination is retryable; any other failed copy is damage.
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
    Ok(())
}
