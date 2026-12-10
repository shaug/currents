//! C13 key generations: rotation and restore build a new generation of a
//! dataset under a new key, verify it by full replay while the old one stays
//! selected, and then switch the registry's marker to it.
use crate::{ArchiveCoordinator, ReplayCoordinator, Service, admission::error, archive};
use currents_storage::{
    ArchiveContainer, DatasetKey, EncryptedStore, GenerationId, GenerationMarkerV1,
    GenerationRegistry, KeyId, RecoveryKey, RollbackV1,
};
use currents_types::{
    errors::{EngineError, ErrorClass},
    ids::{CommitSeq, InstanceId},
};
use std::path::Path;

/// A generation that full replay filled and verified, and the head it
/// replayed through. Dropping it without `activate` leaves the registry's
/// marker as it is and the generation's directory on disk.
#[derive(Debug)]
pub struct StagedGeneration {
    staged: currents_storage::StagedGeneration,
    through: CommitSeq,
    /// Whether `restore` made it.
    restored: bool,
}
impl StagedGeneration {
    pub fn marker(&self) -> &GenerationMarkerV1 {
        self.staged.marker()
    }
}

/// The generation `activate` selected, and the one it replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivationReport {
    pub generation: GenerationId,
    pub key_id: KeyId,
    pub instance_id: InstanceId,
    pub prior: Option<GenerationId>,
    pub through: CommitSeq,
}

/// Rotation and restore close the running service and stage a generation.
/// The host stores the new key before it calls `activate`. A staging failure
/// leaves the marker and the active generation unchanged, and the failed
/// generation's directory on disk.
pub struct GenerationCoordinator;
impl GenerationCoordinator {
    /// Closes `running`, then replays the active generation, opened with
    /// `current_key`, into a new generation under `new_key` with the same
    /// instance ID.
    pub async fn rotate_data_key(
        registry: &mut GenerationRegistry,
        running: &Service,
        current_key: DatasetKey,
        new_key: DatasetKey,
        new_key_id: KeyId,
    ) -> Result<StagedGeneration, EngineError> {
        running.close().await?;
        let instance = registry
            .active()
            .ok_or_else(|| EngineError::refused("registry"))?
            .instance_id;
        let source = registry.open_active(current_key).await?;
        let staged = async {
            let (staged, destination) = registry.prepare(new_key, new_key_id, instance).await?;
            let report = ReplayCoordinator::rebuild(source.history(), destination).await?;
            Ok(StagedGeneration {
                staged,
                through: report.through,
                restored: false,
            })
        }
        .await;
        close(source, staged).await
    }

    /// Refuses an archive of another dataset with `Unauthorized`. Otherwise
    /// closes `running` when given, then replays the full archive at
    /// `archive` into a new generation under `new_key` with a new random
    /// instance ID.
    pub async fn restore(
        registry: &mut GenerationRegistry,
        running: Option<&Service>,
        archive: &Path,
        recovery_key: &RecoveryKey,
        new_key: DatasetKey,
        new_key_id: KeyId,
    ) -> Result<StagedGeneration, EngineError> {
        let source = ArchiveContainer::open_full(archive, recovery_key)
            .await
            .map_err(archive::archive_failure)?;
        let dataset = source.manifest().dataset_id;
        source.close().await;
        if dataset != Some(registry.dataset()) {
            return Err(error(ErrorClass::Unauthorized));
        }
        if let Some(running) = running {
            running.close().await?;
        }
        let instance =
            InstanceId::new(uuid::Uuid::new_v4()).ok_or_else(EngineError::unavailable)?;
        let (staged, destination) = registry.prepare(new_key, new_key_id, instance).await?;
        let verified = ArchiveCoordinator::verify_into(archive, recovery_key, destination).await?;
        let through = verified.report().cutoff;
        verified.close().await;
        Ok(StagedGeneration {
            staged,
            through,
            restored: true,
        })
    }

    /// Switches the registry's marker to `staged`. Before it switches to a
    /// restored generation, it records in `PROTECTION` that the restored
    /// instance rolled back when a recorded backup's cutoff passes the
    /// restored `through`, naming the backup with the highest cutoff, and
    /// the latest `completed_at` among equals. Otherwise it clears the
    /// rollback. Activating a rotation leaves the rollback alone.
    pub fn activate(
        registry: &mut GenerationRegistry,
        staged: StagedGeneration,
    ) -> Result<ActivationReport, EngineError> {
        if staged.restored {
            let instance_id = staged.marker().instance_id;
            let through = staged.through;
            registry.update_protection(|record| {
                record.rollback = (record.backups.iter())
                    .filter(|backup| backup.cutoff > through)
                    .max_by_key(|backup| (backup.cutoff, backup.completed_at))
                    .map(|newer| RollbackV1 {
                        instance_id,
                        through,
                        newer: newer.clone(),
                    });
            })?;
        }
        let prior = registry.active().map(|marker| marker.generation);
        let marker = registry.activate(staged.staged)?;
        Ok(ActivationReport {
            generation: marker.generation,
            key_id: marker.key_id,
            instance_id: marker.instance_id,
            prior,
            through: staged.through,
        })
    }
}

/// Closes `store`, then returns `result`, or the close's error after a
/// success.
async fn close<T>(store: EncryptedStore, result: Result<T, EngineError>) -> Result<T, EngineError> {
    let closed = store.close().await;
    let value = result?;
    closed?;
    Ok(value)
}
