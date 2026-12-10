//! C13 retention: removing generations the dataset no longer uses, recording
//! which of their keys the host retired, and planning whole-dataset
//! deletion. `docs/encrypted-storage.md` states the rules.
use crate::{
    GenerationId, GenerationRegistry, KeyId, RemovedGenerationV1, RetainedGeneration,
    generations::{GENERATIONS, MARKER, canonical, flush, read_marker, unlinked},
    schema,
};
use currents_types::{
    errors::{EngineError, ErrorClass, SafeNextAction},
    ids::Digest,
    time::OffsetDateTime,
};
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};

/// What `remove` removed: the generation's key ID, and whether no retained
/// generation still uses that key, so the host may retire it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Removal {
    pub key_id: KeyId,
    pub retire_key: bool,
}

/// A recorded backup archive, and whether its file exists.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PlannedArchive {
    pub path: PathBuf,
    pub reachable: bool,
}

/// Everything whole-dataset deletion would remove or leave for the host.
/// `confirmation` is the SHA-256 of the rest of the plan's canonical JSON.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct DeletionPlan {
    pub generations: Vec<RetainedGeneration>,
    pub orphans: Vec<GenerationId>,
    /// Each retained generation's key ID, then each removed generation's
    /// key ID the host has not retired, once each.
    pub dataset_keys: Vec<KeyId>,
    /// The recorded backups' recovery key IDs, once each.
    pub recovery_keys: Vec<KeyId>,
    /// Every recorded backup's archive, in record order.
    pub archives: Vec<PlannedArchive>,
    #[serde(skip)]
    pub confirmation: Digest,
}

impl GenerationRegistry {
    /// The generation directories whose `GENERATION` file is missing or
    /// empty, which a crash inside `prepare` leaves, ordered by ID.
    pub fn orphans(&self) -> Result<Vec<GenerationId>, EngineError> {
        let mut found = vec![];
        for (dir, marker) in self.generation_dirs()? {
            if marker.is_none() {
                let name = dir.file_name().and_then(|name| name.to_str());
                let id = name.and_then(|name| name.parse().ok());
                found.push(GenerationId(id.ok_or_else(schema::failure)?));
            }
        }
        found.sort();
        Ok(found)
    }

    /// Removes an orphan's directory and flushes `generations`. Refuses a
    /// directory that is missing, holds a non-empty `GENERATION` file, or is
    /// the one `CURRENT` names, with `InvalidReference` naming `generation`.
    pub fn remove_orphan(&mut self, orphan: GenerationId) -> Result<(), EngineError> {
        let dir = self.generation(orphan);
        let active = self.active().map(|marker| marker.generation);
        if unlinked(&dir)?.is_none() || active == Some(orphan) || read_marker(&dir)?.is_some() {
            return Err(EngineError::refused("generation"));
        }
        self.delete_generation(&dir)
    }

    /// Removes a retained generation the dataset no longer uses. Refuses, in
    /// this order, a generation `retained` does not list, the active one and
    /// one of another instance, each with `InvalidReference` naming
    /// `generation`, then, when `PROTECTION` records no backup taken from
    /// the active generation, with `IncompleteBasis` naming `backup`.
    /// Otherwise it records the removal at `now`, deletes the generation's
    /// `GENERATION` file and flushes its directory, so a crash leaves an
    /// orphan, then removes the directory and flushes `generations`.
    pub fn remove(
        &mut self,
        generation: GenerationId,
        now: OffsetDateTime,
    ) -> Result<Removal, EngineError> {
        let refused = || EngineError::refused("generation");
        let retained = self.retained()?;
        let target = (retained.iter())
            .find(|r| r.marker.generation == generation)
            .ok_or_else(refused)?;
        if target.active {
            return Err(refused());
        }
        let active = self.active().ok_or_else(refused)?;
        if active.instance_id != target.marker.instance_id {
            return Err(refused());
        }
        let record = self.protection()?;
        if !(record.backups.iter()).any(|backup| backup.generation == active.generation) {
            return Err(EngineError {
                class: ErrorClass::IncompleteBasis,
                next_action: SafeNextAction::InspectEvidence,
                ..EngineError::refused("backup")
            });
        }
        let key_id = target.marker.key_id;
        let retire_key = !(retained.iter())
            .any(|r| r.marker.generation != generation && r.marker.key_id == key_id);
        self.update_protection(|record| {
            if !record.removed.iter().any(|r| r.generation == generation) {
                record.removed.push(RemovedGenerationV1 {
                    generation,
                    key_id,
                    removed_at: now,
                    key_retired_at: None,
                });
            }
        })?;
        let dir = self.generation(generation);
        std::fs::remove_file(dir.join(MARKER)).map_err(|_| EngineError::unavailable())?;
        flush(&dir)?;
        self.delete_generation(&dir)?;
        Ok(Removal { key_id, retire_key })
    }

    /// Records that the host retired `key_id` at `now` on every removal that
    /// holds it. Refuses a key ID no removal holds with `InvalidReference`
    /// naming `key_id`.
    pub fn record_key_retired(
        &mut self,
        key_id: KeyId,
        now: OffsetDateTime,
    ) -> Result<(), EngineError> {
        let record = self.protection()?;
        if !record.removed.iter().any(|r| r.key_id == key_id) {
            return Err(EngineError::refused("key_id"));
        }
        self.update_protection(|record| {
            for removal in (record.removed.iter_mut()).filter(|r| r.key_id == key_id) {
                removal.key_retired_at = Some(now);
            }
        })?;
        Ok(())
    }

    /// What whole-dataset deletion would remove, and the keys the host
    /// would retire.
    pub fn deletion_plan(&self) -> Result<DeletionPlan, EngineError> {
        let generations = self.retained()?;
        let orphans = self.orphans()?;
        let record = self.protection()?;
        let unretired = (record.removed.iter())
            .filter(|r| r.key_retired_at.is_none())
            .map(|r| r.key_id);
        let dataset_keys = distinct(generations.iter().map(|r| r.marker.key_id).chain(unretired));
        let recovery_keys = distinct(record.backups.iter().map(|b| b.recovery_key_id));
        let archives: Vec<_> = (record.backups.iter())
            .map(|backup| PlannedArchive {
                path: backup.archive.clone(),
                reachable: backup.archive.is_file(),
            })
            .collect();
        let mut plan = DeletionPlan {
            generations,
            orphans,
            dataset_keys,
            recovery_keys,
            archives,
            confirmation: Digest([0; 32]),
        };
        plan.confirmation = Digest(Sha256::digest(canonical(&plan)?).into());
        Ok(plan)
    }

    /// Removes the registry directory and everything in it, then releases
    /// the lock.
    pub fn delete_registry(self) -> Result<(), EngineError> {
        std::fs::remove_dir_all(self.dir()).map_err(|_| EngineError::unavailable())?;
        match self.dir().parent() {
            Some(parent) => flush(parent),
            None => Ok(()),
        }
    }

    /// Removes a generation directory and flushes `generations`.
    fn delete_generation(&self, dir: &Path) -> Result<(), EngineError> {
        std::fs::remove_dir_all(dir).map_err(|_| EngineError::unavailable())?;
        flush(&self.dir().join(GENERATIONS))
    }
}

/// `ids` without repeats, in first-seen order.
fn distinct(ids: impl Iterator<Item = KeyId>) -> Vec<KeyId> {
    let mut found = vec![];
    for id in ids {
        if !found.contains(&id) {
            found.push(id);
        }
    }
    found
}
