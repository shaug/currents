//! C13 backups: the host backs a dataset up by exporting it into the
//! registry's recorded destination, and checks a recorded backup by
//! replaying it under a recovery key the owner enters. The registry's
//! `PROTECTION` file records each result.
use crate::{ArchiveCoordinator, ArchiveReport, Service, admission::error};
use currents_protocol::{
    ArchivePathV1, ArchiveRequestV1, MaintenanceRequestV1, MaintenanceResponseV1, RequestContext,
};
use currents_storage::{
    ArchiveContainer, BackupFailureV1, BackupRecordV1, GenerationRegistry, KeyId, RecoveryKey,
    RestoreCheckV1,
};
use currents_types::{
    errors::{EngineError, ErrorClass},
    time::{OffsetDateTime, ReadBasis},
};

/// Backs datasets up and checks that their backups restore. Backups are
/// never deleted.
pub struct BackupCoordinator;
impl BackupCoordinator {
    /// Exports `running`'s history at `basis` through `maintain(Export)`
    /// into a new file in the registry's destination, named `currents-`,
    /// the dataset ID, `-`, the basis's commit, `-`, 16 random hex digits
    /// and `.cur`. It records and returns a backup of the active generation
    /// and instance with the report's cutoff, archive digest and journal
    /// hash. A missing destination, or one that is not a directory, answers
    /// `InvalidReference` naming `destination`. Any refusal records a
    /// failure of its class at `now` and adds no backup.
    pub async fn back_up(
        registry: &mut GenerationRegistry,
        running: &Service,
        ctx: RequestContext,
        basis: ReadBasis,
        key: &RecoveryKey,
        now: OffsetDateTime,
    ) -> Result<BackupRecordV1, EngineError> {
        match Self::export(registry, running, ctx, basis, key, now).await {
            Ok(backup) => {
                registry.update_protection(|record| record.backups.push(backup.clone()))?;
                Ok(backup)
            }
            Err(refusal) => {
                let class = refusal.class;
                registry.update_protection(|record| {
                    record.last_failure = Some(BackupFailureV1 { at: now, class });
                })?;
                Err(refusal)
            }
        }
    }
    async fn export(
        registry: &GenerationRegistry,
        running: &Service,
        ctx: RequestContext,
        basis: ReadBasis,
        key: &RecoveryKey,
        now: OffsetDateTime,
    ) -> Result<BackupRecordV1, EngineError> {
        let refused = || EngineError::refused("destination");
        let dir = (registry.protection()?.destination)
            .filter(|dir| dir.is_dir())
            .ok_or_else(refused)?;
        let active =
            (registry.active().cloned()).ok_or_else(|| EngineError::refused("registry"))?;
        // A v4 UUID fixes its version bits in the high half and its variant
        // bits in the low half, so the halves' XOR is 64 random bits.
        let (high, low) = uuid::Uuid::new_v4().as_u64_pair();
        let name = format!(
            "currents-{}-{}-{:016x}.cur",
            registry.dataset(),
            basis.through_commit.0,
            high ^ low
        );
        let archive = dir.join(name);
        let destination = (archive.to_str())
            .and_then(|path| ArchivePathV1::new(path.into()))
            .ok_or_else(refused)?;
        let request = MaintenanceRequestV1::Export(ArchiveRequestV1 { basis, destination });
        let report = match running.maintain(ctx, request, Some(key)).await {
            MaintenanceResponseV1::Archive(report) => report,
            MaintenanceResponseV1::Error(refusal) => return Err(refusal),
            MaintenanceResponseV1::Rebuilt(_) => return Err(error(ErrorClass::IntegrityFailure)),
        };
        Ok(BackupRecordV1 {
            generation: active.generation,
            instance_id: active.instance_id,
            cutoff: report.cutoff,
            completed_at: now,
            archive,
            archive_digest: report.archive_digest,
            journal_hash: report.journal_hash,
            recovery_key_id: KeyId(key.id()),
        })
    }

    /// Replays `backup`'s archive with `verify_full` under `key` and, when
    /// the archive's digest is the one recorded, records the check at `now`
    /// and returns the report. A backup the registry does not record answers
    /// `InvalidReference` naming `archive`, and a key the archive does not
    /// open under `InvalidReference` naming `key`. A missing or unreadable
    /// archive answers `StorageFailure`, and one that opens but fails replay
    /// or has another digest `IntegrityFailure`. A failure records nothing.
    pub async fn check_restore(
        registry: &mut GenerationRegistry,
        backup: &BackupRecordV1,
        key: &RecoveryKey,
        now: OffsetDateTime,
    ) -> Result<ArchiveReport, EngineError> {
        if !registry.protection()?.backups.contains(backup) {
            return Err(EngineError::refused("archive"));
        }
        ArchiveContainer::check_key(&backup.archive, key).await?;
        let verified = ArchiveCoordinator::verify_full(&backup.archive, key).await?;
        let report = verified.report().clone();
        verified.close().await;
        if report.archive_digest != backup.archive_digest {
            return Err(error(ErrorClass::IntegrityFailure));
        }
        registry.update_protection(|record| {
            record.last_restore_check = Some(RestoreCheckV1 {
                at: now,
                archive_digest: report.archive_digest,
            });
        })?;
        Ok(report)
    }
}
