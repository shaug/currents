//! C13 backup protection: the registry's `PROTECTION` record of a dataset's
//! backup destination and verified backups, and the policy that judges from
//! it whether a backup is due and why protection is degraded.
//! `docs/encrypted-storage.md` describes the file.
use crate::{
    GenerationId, GenerationMarkerV1, GenerationRegistry, KeyId,
    generations::{PROTECTION, canonical, decode, flush},
};
use currents_types::{
    errors::{EngineError, ErrorClass},
    ids::{CommitSeq, DatasetId, Digest, InstanceId},
    time::{Duration, OffsetDateTime, instant},
};
use std::{
    fs::OpenOptions,
    io::{ErrorKind, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// The record format this build reads and writes.
const FORMAT: u32 = 1;
const NEXT: &str = "PROTECTION.next";

/// How long after its last verified backup a changed dataset falls due.
pub const BACKUP_INTERVAL: Duration = Duration::hours(24);

/// One verified backup archive of a generation.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupRecordV1 {
    pub generation: GenerationId,
    pub instance_id: InstanceId,
    pub cutoff: CommitSeq,
    #[serde(with = "instant")]
    pub completed_at: OffsetDateTime,
    pub archive: PathBuf,
    pub archive_digest: Digest,
    pub journal_hash: Digest,
    pub recovery_key_id: KeyId,
}

/// The latest backup attempt that failed.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupFailureV1 {
    #[serde(with = "instant")]
    pub at: OffsetDateTime,
    pub class: ErrorClass,
}

/// The latest check that a recorded backup restores.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreCheckV1 {
    #[serde(with = "instant")]
    pub at: OffsetDateTime,
    pub archive_digest: Digest,
}

/// A restored instance whose history ends before a recorded backup's.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackV1 {
    pub instance_id: InstanceId,
    pub through: CommitSeq,
    pub newer: BackupRecordV1,
}

/// A generation `remove` took out of the registry, and when the host
/// retired its key.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemovedGenerationV1 {
    pub generation: GenerationId,
    pub key_id: KeyId,
    #[serde(with = "instant")]
    pub removed_at: OffsetDateTime,
    #[serde(with = "optional_instant")]
    pub key_retired_at: Option<OffsetDateTime>,
}
/// `instant`'s encoding of an optional time.
mod optional_instant {
    use currents_types::time::{OffsetDateTime, RecordedInstant};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(v: &Option<OffsetDateTime>, s: S) -> Result<S::Ok, S::Error> {
        v.map(RecordedInstant).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<OffsetDateTime>, D::Error> {
        Option::<RecordedInstant>::deserialize(d).map(|v| v.map(|v| v.0))
    }
}

/// The registry's `PROTECTION` file. It holds no key bytes and no financial
/// fields.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectionRecordV1 {
    pub format: u32,
    pub dataset_id: DatasetId,
    pub destination: Option<PathBuf>,
    pub backups: Vec<BackupRecordV1>,
    pub last_failure: Option<BackupFailureV1>,
    pub last_restore_check: Option<RestoreCheckV1>,
    pub rollback: Option<RollbackV1>,
    pub removed: Vec<RemovedGenerationV1>,
}

/// Where the recorded backup destination is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DestinationState {
    /// No destination is recorded.
    Unset,
    /// The recorded path is missing or not a directory.
    Unavailable,
    /// The destination is on the registry directory's device.
    SameDevice,
    OtherDevice,
}

/// What `BackupPolicy::evaluate` reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtectionState {
    /// The active generation's head.
    pub head: CommitSeq,
    pub active: GenerationMarkerV1,
    pub record: ProtectionRecordV1,
    pub destination: DestinationState,
    /// Whether the host stores the recovery key, so a backup can run
    /// without asking the owner for it.
    pub recovery_key_stored: bool,
}

/// What the host does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum BackupAction {
    Wait,
    BackUp,
    /// A backup is due and needs the owner to enter the recovery key.
    AskForRecoveryKey,
}

/// Why protection is degraded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Degraded {
    NoDestination,
    DestinationUnavailable,
    SameDevice,
    Overdue,
    RecoveryKeyNeeded,
    BackupFailed,
}

/// `BackupPolicy::evaluate`'s answer. Its JSON form is what the owner host
/// reads.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProtectionReport {
    pub action: BackupAction,
    /// In `Degraded`'s declaration order.
    pub degraded: Vec<Degraded>,
    /// The active instance's latest backup.
    pub current: Option<BackupRecordV1>,
    pub last_failure: Option<BackupFailureV1>,
    pub last_restore_check: Option<RestoreCheckV1>,
    /// The rollback record, when it names the active instance.
    pub rollback: Option<RollbackV1>,
}

/// Judges whether a backup is due and why protection is degraded.
pub struct BackupPolicy;
impl BackupPolicy {
    /// A pure function of `state` and the host's wall-clock `now`. A backup
    /// is due when the active instance has none, or when its latest backup's
    /// cutoff differs from the head and that backup completed
    /// `BACKUP_INTERVAL` or more before `now`, or after it.
    pub fn evaluate(state: &ProtectionState, now: OffsetDateTime) -> ProtectionReport {
        let instance = state.active.instance_id;
        let record = &state.record;
        let current = record
            .backups
            .iter()
            .filter(|backup| backup.instance_id == instance)
            .max_by_key(|backup| backup.completed_at)
            .cloned();
        let due = current.as_ref().is_none_or(|backup| {
            let interval_end = backup.completed_at.checked_add(BACKUP_INTERVAL);
            backup.cutoff != state.head
                && (backup.completed_at > now || interval_end.is_none_or(|end| end <= now))
        });
        let failed = record.last_failure.as_ref().is_some_and(|failure| {
            current
                .as_ref()
                .is_none_or(|backup| failure.at > backup.completed_at)
        });
        let mut degraded = match state.destination {
            DestinationState::Unset => vec![Degraded::NoDestination],
            DestinationState::Unavailable => vec![Degraded::DestinationUnavailable],
            DestinationState::SameDevice => vec![Degraded::SameDevice],
            DestinationState::OtherDevice => vec![],
        };
        if due {
            degraded.push(Degraded::Overdue);
            if !state.recovery_key_stored {
                degraded.push(Degraded::RecoveryKeyNeeded);
            }
        }
        if failed {
            degraded.push(Degraded::BackupFailed);
        }
        let reachable = matches!(
            state.destination,
            DestinationState::SameDevice | DestinationState::OtherDevice
        );
        let action = if !reachable || !due {
            BackupAction::Wait
        } else if state.recovery_key_stored {
            BackupAction::BackUp
        } else {
            BackupAction::AskForRecoveryKey
        };
        ProtectionReport {
            action,
            degraded,
            current,
            last_failure: record.last_failure.clone(),
            last_restore_check: record.last_restore_check.clone(),
            rollback: record
                .rollback
                .clone()
                .filter(|rollback| rollback.instance_id == instance),
        }
    }
}

impl GenerationRegistry {
    /// Reads `PROTECTION`, or an empty record for this dataset when the
    /// file is missing. Another dataset's record answers `Unauthorized`,
    /// another format `UnsupportedVersion`, and bytes that do not decode
    /// `IntegrityFailure`.
    pub fn protection(&self) -> Result<ProtectionRecordV1, EngineError> {
        match std::fs::read(self.dir().join(PROTECTION)) {
            Ok(bytes) => decode(
                &bytes,
                FORMAT,
                self.dataset(),
                |record: &ProtectionRecordV1| record.dataset_id,
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(ProtectionRecordV1 {
                format: FORMAT,
                dataset_id: self.dataset(),
                destination: None,
                backups: vec![],
                last_failure: None,
                last_restore_check: None,
                rollback: None,
                removed: vec![],
            }),
            Err(_) => Err(EngineError::unavailable()),
        }
    }

    /// Applies `change` to the record and replaces `PROTECTION` with the
    /// result: writes `PROTECTION.next` at 0600, flushes it, renames it over
    /// `PROTECTION` and flushes the registry directory. A failure before the
    /// rename leaves the old record.
    pub fn update_protection(
        &mut self,
        change: impl FnOnce(&mut ProtectionRecordV1),
    ) -> Result<ProtectionRecordV1, EngineError> {
        let mut record = self.protection()?;
        change(&mut record);
        let bytes = canonical(&record)?;
        let next = self.dir().join(NEXT);
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&next)
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(|_| EngineError::unavailable())?;
        flush(&next)?;
        std::fs::rename(&next, self.dir().join(PROTECTION))
            .map_err(|_| EngineError::unavailable())?;
        flush(self.dir())?;
        Ok(record)
    }

    /// Records `dir` as the backup destination, without a trailing `/` or
    /// `/.`. Refuses a relative path, a path ending in `..`, a path that is
    /// missing, not a directory or a symlink, and a path inside the registry
    /// directory, each with `InvalidReference` naming `destination`.
    pub fn set_backup_destination(&mut self, dir: &Path) -> Result<(), EngineError> {
        let refused = || EngineError::refused("destination");
        // `lstat` follows a final symlink named with a trailing `/` or `/.`,
        // so the check reads the entry by its parent and its own name.
        let dir = match (dir.parent(), dir.file_name()) {
            (Some(parent), Some(name)) if dir.is_absolute() => parent.join(name),
            _ => return Err(refused()),
        };
        let found = std::fs::symlink_metadata(&dir).map_err(|_| refused())?;
        if !found.is_dir() {
            return Err(refused());
        }
        let resolved = std::fs::canonicalize(&dir).map_err(|_| refused())?;
        let registry = std::fs::canonicalize(self.dir()).map_err(|_| EngineError::unavailable())?;
        if resolved.starts_with(registry) {
            return Err(refused());
        }
        self.update_protection(|record| record.destination = Some(dir))?;
        Ok(())
    }

    /// The record with the active generation, `head`, whether the host
    /// stores the recovery key, and where the destination is. A registry
    /// with no active generation answers `InvalidReference` naming
    /// `registry`.
    pub fn protection_state(
        &self,
        head: CommitSeq,
        recovery_key_stored: bool,
    ) -> Result<ProtectionState, EngineError> {
        let active = self
            .active()
            .cloned()
            .ok_or_else(|| EngineError::refused("registry"))?;
        let record = self.protection()?;
        let destination = match &record.destination {
            None => DestinationState::Unset,
            Some(path) => match std::fs::metadata(path) {
                Ok(found) if found.is_dir() => {
                    let registry =
                        std::fs::metadata(self.dir()).map_err(|_| EngineError::unavailable())?;
                    if found.dev() == registry.dev() {
                        DestinationState::SameDevice
                    } else {
                        DestinationState::OtherDevice
                    }
                }
                _ => DestinationState::Unavailable,
            },
        };
        Ok(ProtectionState {
            head,
            active,
            record,
            destination,
            recovery_key_stored,
        })
    }
}
