//! Private storage boundary. Financial behavior is implemented by its owning tickets.
mod writer;
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub use writer::UncheckedBasis;
pub use writer::{
    CommitBasis, CommitControl, CommitFailure, CommitReceipt, PreparedCommit, Writer,
};
mod cipher;
mod schema;
pub use cipher::EncryptedStore;
pub use schema::SchemaAttestation;
mod history;
mod references;
mod staging;
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub use history::HistoryAppend;
pub use history::{ContentStream, HistoryReader, HistoryStream};
pub use staging::StagedBatchHandle;

mod audit;
pub use audit::{EvidenceHashes, ReplayEvidence, ReplayReport};

mod rebuild;
pub use rebuild::FrozenCommit;

mod forensic;
pub use forensic::{ForensicStore, ReadOnlyStore};

mod archive;
pub use archive::{
    ArchiveCipherV1, ArchiveContainer, ArchiveContentV1, ArchiveKeyIdV1, ArchiveKindV1,
    ArchiveLimits, ArchiveManifestV1, ArchiveProfileV1, ArchiveSetV1, ContainerReport,
    ValidatedArchiveSource,
};
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub use archive::{ArchiveFaults, ArchiveOmission};
// Archive and generation callers name their keys without their own cipher
// dependency.
pub use currents_cipher::{DatasetKey, RecoveryKey};

mod scratch;
pub use scratch::ScratchDirectory;

mod backup;
mod generations;
pub use backup::{
    BACKUP_INTERVAL, BackupAction, BackupFailureV1, BackupPolicy, BackupRecordV1, Degraded,
    DestinationState, ProtectionRecordV1, ProtectionReport, ProtectionState, RemovedGenerationV1,
    RestoreCheckV1, RollbackV1,
};
mod retention;
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub use generations::{GenerationFault, GenerationFaults, GenerationStep};
pub use generations::{
    GenerationId, GenerationMarkerV1, GenerationRegistry, KeyId, PrivateRoot, RetainedGeneration,
    StagedGeneration,
};
pub use retention::{DeletionPlan, PlannedArchive, Removal};
