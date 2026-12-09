//! C13 full archive export and verification through replay.
use crate::{ReplayCoordinator, replay::empty_destination};
use currents_protocol::ArchiveReportV1;
#[cfg(feature = "synthetic-test-fixtures")]
use currents_storage::ArchiveFaults;
use currents_storage::{
    ArchiveContainer, ArchiveKindV1, ArchiveLimits, ArchiveManifestV1, ContainerReport,
    EncryptedStore, HistoryReader, RecoveryKey, ReplayReport, ScratchDirectory,
    ValidatedArchiveSource,
};
use currents_types::{
    errors::{EngineError, ErrorClass, SafeNextAction},
    ids::{CommitSeq, Count, DatasetId, Digest},
};
use std::path::Path;

/// What an export wrote or a verification proved about one archive file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveReport {
    pub kind: ArchiveKindV1,
    pub dataset_id: Option<DatasetId>,
    pub cutoff: CommitSeq,
    pub records: u64,
    pub encrypted_bytes: u64,
    /// The SHA-256 of the archive file's bytes.
    pub archive_digest: Digest,
    /// The replay's hash of canonical ordered postings.
    pub journal_hash: Digest,
    pub domain_hash: Digest,
}

impl From<ArchiveReport> for ArchiveReportV1 {
    fn from(report: ArchiveReport) -> Self {
        Self {
            kind: report.kind,
            dataset_id: report.dataset_id,
            cutoff: report.cutoff,
            records: Count(report.records),
            encrypted_bytes: Count(report.encrypted_bytes),
            archive_digest: report.archive_digest,
            journal_hash: report.journal_hash,
            domain_hash: report.domain_hash,
        }
    }
}

/// A full archive whose replay matched its manifest. Only `verify_full` and
/// `verify_into` make one. Its source's record stream is read to the end.
pub struct VerifiedFullArchive {
    report: ArchiveReport,
    source: ValidatedArchiveSource,
}
impl VerifiedFullArchive {
    pub fn report(&self) -> &ArchiveReport {
        &self.report
    }
    pub fn source(&self) -> &ValidatedArchiveSource {
        &self.source
    }
    pub async fn close(self) {
        self.source.close().await;
    }
}

pub struct ArchiveCoordinator;
impl ArchiveCoordinator {
    /// Writes the source's history to `<destination>.partial`, verifies that
    /// file with `verify_full`, requires its manifest to be the one written,
    /// whose hashes are the source's `audit_report`, and only then publishes
    /// it. On any failure it publishes nothing and removes the partial file.
    pub async fn export_full(
        source: &HistoryReader,
        destination: &Path,
        key: &RecoveryKey,
        limits: ArchiveLimits,
    ) -> Result<ArchiveReport, EngineError> {
        let written = ArchiveContainer::write_full(source, destination, key, limits).await?;
        Self::publish_verified(destination, key, &written).await
    }
    /// Test support: `export_full`, writing with `faults`.
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub async fn export_full_with_faults(
        source: &HistoryReader,
        destination: &Path,
        key: &RecoveryKey,
        limits: ArchiveLimits,
        faults: ArchiveFaults,
    ) -> Result<ArchiveReport, EngineError> {
        let written =
            ArchiveContainer::write_full_with_faults(source, destination, key, limits, faults)
                .await?;
        Self::publish_verified(destination, key, &written).await
    }
    async fn publish_verified(
        destination: &Path,
        key: &RecoveryKey,
        written: &ContainerReport,
    ) -> Result<ArchiveReport, EngineError> {
        let published = async {
            let verified = Self::verify_full(&ArchiveContainer::partial(destination), key).await?;
            let same = *verified.source.manifest() == written.manifest
                && verified.report.archive_digest == written.archive_digest;
            let report = verified.report.clone();
            verified.close().await;
            if !same {
                return Err(integrity_failure());
            }
            ArchiveContainer::publish(destination)?;
            Ok(report)
        }
        .await;
        if published.is_err() {
            let _ = ArchiveContainer::discard(destination);
        }
        published
    }

    /// `verify_into` with a fresh store under a random key in a new
    /// owner-only scratch directory, which it removes before it returns.
    pub async fn verify_full(
        path: &Path,
        key: &RecoveryKey,
    ) -> Result<VerifiedFullArchive, EngineError> {
        let scratch = ScratchDirectory::create()?;
        let destination = scratch.store("replay.db").await?;
        Self::verify_into(path, key, destination).await
    }

    /// Opens the archive at `path`, loads its history into a store in a new
    /// owner-only scratch directory, and replays that history into the empty
    /// `destination` with `ReplayCoordinator::rebuild`'s per-commit checks.
    /// The replay's domain, posting, identity-map and native hashes and its
    /// cutoff must equal the manifest's. It closes `destination` and removes
    /// the scratch directory on success and failure; a failure leaves
    /// `destination` untrusted. A failed check of the archive's content is an
    /// `IntegrityFailure` with next action `Recover`.
    pub async fn verify_into(
        path: &Path,
        key: &RecoveryKey,
        destination: EncryptedStore,
    ) -> Result<VerifiedFullArchive, EngineError> {
        if let Err(error) = empty_destination(&destination).await {
            let _ = destination.close().await;
            return Err(error);
        }
        let scratch = match ScratchDirectory::create() {
            Ok(scratch) => scratch,
            Err(error) => {
                let _ = destination.close().await;
                return Err(error);
            }
        };
        let loaded = Self::load(path, key, &scratch).await;
        let Loaded {
            file,
            source,
            store,
        } = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                let _ = destination.close().await;
                return Err(archive_failure(error));
            }
        };
        let replayed = ReplayCoordinator::rebuild(store.history(), destination).await;
        let _ = store.close().await;
        drop(scratch);
        match replayed.and_then(|replay| report(file, source.manifest(), &replay)) {
            Ok(report) => Ok(VerifiedFullArchive { report, source }),
            Err(error) => {
                source.close().await;
                Err(archive_failure(error))
            }
        }
    }
    /// Opens the archive at `path` and loads its history into a new store
    /// in `scratch`.
    async fn load(
        path: &Path,
        key: &RecoveryKey,
        scratch: &ScratchDirectory,
    ) -> Result<Loaded, EngineError> {
        let file = ArchiveContainer::file_digest(path)?;
        let mut source = ArchiveContainer::open_full(path, key).await?;
        let loaded = match scratch.store("archive.db").await {
            Ok(store) => match source.load_into(&store).await {
                Ok(()) => Ok(store),
                Err(error) => {
                    let _ = store.close().await;
                    Err(error)
                }
            },
            Err(error) => Err(error),
        };
        match loaded {
            Ok(store) => Ok(Loaded {
                file,
                source,
                store,
            }),
            Err(error) => {
                source.close().await;
                Err(error)
            }
        }
    }
}

/// An archive opened and read to its end, with its file's size and digest,
/// and a store that holds its history.
struct Loaded {
    file: (u64, Digest),
    source: ValidatedArchiveSource,
    store: EncryptedStore,
}

/// The report of a replay that matches `manifest`, for the archive file of
/// `file`'s size and digest.
fn report(
    (encrypted_bytes, archive_digest): (u64, Digest),
    manifest: &ArchiveManifestV1,
    replay: &ReplayReport,
) -> Result<ArchiveReport, EngineError> {
    if !replay.problems.is_empty()
        || replay.through != manifest.cutoff
        || replay.domain_hash != manifest.domain_hash
        || replay.posting_hash != manifest.posting_hash
        || replay.identity_map_hash != manifest.identity_map_hash
        || replay.native_head != manifest.native_head
        || replay.native_leaf_hash != manifest.native_leaf_hash
    {
        return Err(integrity_failure());
    }
    Ok(ArchiveReport {
        kind: manifest.kind,
        dataset_id: manifest.dataset_id,
        cutoff: manifest.cutoff,
        records: manifest.records.count.0,
        encrypted_bytes,
        archive_digest,
        journal_hash: replay.posting_hash,
        domain_hash: replay.domain_hash,
    })
}

fn integrity_failure() -> EngineError {
    EngineError {
        class: ErrorClass::IntegrityFailure,
        affected_scope: vec![],
        field: None,
        next_action: SafeNextAction::Recover,
        detail: None,
    }
}
/// Storage that cannot be reached and an unsupported format version keep
/// their errors; every other failure means the archive's content failed a
/// check.
pub(crate) fn archive_failure(error: EngineError) -> EngineError {
    match error.class {
        ErrorClass::StorageFailure | ErrorClass::UnsupportedVersion => error,
        _ => integrity_failure(),
    }
}
