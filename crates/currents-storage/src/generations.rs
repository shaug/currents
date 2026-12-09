//! C13 generation registry: one directory per dataset generation and a
//! `CURRENT` marker naming the active one. `docs/encrypted-storage.md`
//! describes the layout and the activation order.
use crate::{ArchiveKeyIdV1, EncryptedStore, schema};
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_types::{
    errors::{EngineError, ErrorClass, SafeNextAction},
    ids::{DatasetId, InstanceId},
};
use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// The marker format this build reads and writes.
const FORMAT: u32 = 1;
const LOCK: &str = "lock";
const CURRENT: &str = "CURRENT";
const NEXT: &str = "CURRENT.next";
const GENERATIONS: &str = "generations";
const MARKER: &str = "GENERATION";
const DATABASE: &str = "dataset.db";

/// A generation's random ID, which also names its directory.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct GenerationId(uuid::Uuid);
impl std::fmt::Display for GenerationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The host's nonsecret name for a dataset key. It is written as 32
/// lowercase hex digits, as an archive's recovery key ID is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyId(pub [u8; 16]);
impl serde::Serialize for KeyId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        ArchiveKeyIdV1(self.0).serialize(s)
    }
}
impl<'de> serde::Deserialize<'de> for KeyId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        ArchiveKeyIdV1::deserialize(d).map(|id| Self(id.0))
    }
}

/// A generation's identity, which `CURRENT` and its own `GENERATION` file hold.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerationMarkerV1 {
    pub format: u32,
    pub dataset_id: DatasetId,
    pub generation: GenerationId,
    pub key_id: KeyId,
    pub instance_id: InstanceId,
}

/// One generation directory's marker, and whether `CURRENT` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetainedGeneration {
    pub marker: GenerationMarkerV1,
    pub active: bool,
}

/// A prepared generation that no marker names yet. Dropping it without
/// `activate` leaves its directory in place.
#[derive(Debug)]
pub struct StagedGeneration {
    marker: GenerationMarkerV1,
}
impl StagedGeneration {
    pub fn marker(&self) -> &GenerationMarkerV1 {
        &self.marker
    }
}

/// The steps of `activate`, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerationStep {
    /// Flushes `dataset.db` and any `-wal` or `-shm` file.
    Database,
    GenerationDirectory,
    Generations,
    MarkerWrite,
    MarkerFlush,
    Rename,
    RegistryDirectory,
}

/// A dataset's registry, open with its exclusive lock held until drop.
#[derive(Debug)]
pub struct GenerationRegistry {
    dir: PathBuf,
    dataset: DatasetId,
    active: Option<GenerationMarkerV1>,
    _lock: File,
}
impl GenerationRegistry {
    /// Makes the layout with no `CURRENT` and opens it. Refuses a directory
    /// that exists and is not empty.
    pub fn create(dir: &Path, dataset: DatasetId) -> Result<Self, EngineError> {
        match std::fs::read_dir(dir) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return Err(EngineError::refused("dir"));
                }
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                    .map_err(|_| EngineError::unavailable())?;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => private_dir(dir)?,
            Err(_) => return Err(EngineError::unavailable()),
        }
        private_dir(&dir.join(GENERATIONS))?;
        private_file(&dir.join(LOCK), &[])?;
        flush(dir)?;
        Self::open(dir, dataset)
    }

    /// Takes the registry's lock and reads `CURRENT`. A registry with no
    /// `CURRENT` opens with no active generation.
    pub fn open(dir: &Path, dataset: DatasetId) -> Result<Self, EngineError> {
        use rustix::fs::{FlockOperation, flock};
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join(LOCK))
            .map_err(|error| match error.kind() {
                ErrorKind::NotFound => EngineError::refused("dir"),
                _ => EngineError::unavailable(),
            })?;
        flock(&lock, FlockOperation::NonBlockingLockExclusive).map_err(|error| {
            if error == rustix::io::Errno::WOULDBLOCK {
                error_of(ErrorClass::Locked, SafeNextAction::Unlock)
            } else {
                EngineError::unavailable()
            }
        })?;
        let active = match std::fs::read(dir.join(CURRENT)) {
            Ok(bytes) => Some(decode(&bytes, dataset)?),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(_) => return Err(EngineError::unavailable()),
        };
        Ok(Self {
            dir: dir.to_owned(),
            dataset,
            active,
            _lock: lock,
        })
    }

    /// The dataset this registry holds.
    pub fn dataset(&self) -> DatasetId {
        self.dataset
    }

    pub fn active(&self) -> Option<&GenerationMarkerV1> {
        self.active.as_ref()
    }

    /// Opens the active generation's store. Refuses a registry with no
    /// active generation, and a marked generation whose `dataset.db` is
    /// missing, which `EncryptedStore::open` would otherwise create.
    pub async fn open_active(&self, key: DatasetKey) -> Result<EncryptedStore, EngineError> {
        let marker = self.active.as_ref().ok_or_else(EngineError::invalid)?;
        let path = self.generation(marker.generation).join(DATABASE);
        if !path.try_exists().map_err(|_| EngineError::unavailable())? {
            return Err(schema::failure());
        }
        EncryptedStore::open(&path, key, CipherProfileV1).await
    }

    /// Makes a new generation directory with its `GENERATION` file and an
    /// empty store under `key`.
    pub async fn prepare(
        &self,
        key: DatasetKey,
        key_id: KeyId,
        instance: InstanceId,
    ) -> Result<(StagedGeneration, EncryptedStore), EngineError> {
        let marker = GenerationMarkerV1 {
            format: FORMAT,
            dataset_id: self.dataset,
            generation: GenerationId(uuid::Uuid::new_v4()),
            key_id,
            instance_id: instance,
        };
        let dir = self.generation(marker.generation);
        private_dir(&dir)?;
        private_file(&dir.join(MARKER), &canonical(&marker)?)?;
        let store = EncryptedStore::open(&dir.join(DATABASE), key, CipherProfileV1).await?;
        Ok((StagedGeneration { marker }, store))
    }

    /// Selects `staged`, after the caller closed its store. An I/O error
    /// answers `StorageFailure`; the caller then reopens the registry to
    /// learn which generation the marker names.
    pub fn activate(
        &mut self,
        staged: StagedGeneration,
    ) -> Result<GenerationMarkerV1, EngineError> {
        self.activate_at(staged, |_| Ok(()))
    }

    /// Test support: `activate` with one fault.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub fn activate_with_faults(
        &mut self,
        staged: StagedGeneration,
        faults: GenerationFaults,
    ) -> Result<GenerationMarkerV1, EngineError> {
        self.activate_at(staged, |step| faults.at(step))
    }

    /// Runs each step after `before` allows it.
    fn activate_at(
        &mut self,
        staged: StagedGeneration,
        before: impl Fn(GenerationStep) -> Result<(), EngineError>,
    ) -> Result<GenerationMarkerV1, EngineError> {
        let generation = self.generation(staged.marker.generation);
        let marker = canonical(&staged.marker)?;
        let next = self.dir.join(NEXT);
        before(GenerationStep::Database)?;
        flush(&generation.join(DATABASE))?;
        for sidecar in ["dataset.db-wal", "dataset.db-shm"] {
            if generation.join(sidecar).exists() {
                flush(&generation.join(sidecar))?;
            }
        }
        before(GenerationStep::GenerationDirectory)?;
        flush(&generation)?;
        before(GenerationStep::Generations)?;
        flush(&self.dir.join(GENERATIONS))?;
        before(GenerationStep::MarkerWrite)?;
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&next)
            .and_then(|mut file| file.write_all(&marker))
            .map_err(|_| EngineError::unavailable())?;
        before(GenerationStep::MarkerFlush)?;
        flush(&next)?;
        before(GenerationStep::Rename)?;
        std::fs::rename(&next, self.dir.join(CURRENT)).map_err(|_| EngineError::unavailable())?;
        before(GenerationStep::RegistryDirectory)?;
        flush(&self.dir)?;
        self.active = Some(staged.marker.clone());
        Ok(staged.marker)
    }

    /// Every generation directory's marker, ordered by generation ID. A
    /// directory without a `GENERATION` file, which a crash inside `prepare`
    /// can leave, holds no generation.
    pub fn retained(&self) -> Result<Vec<RetainedGeneration>, EngineError> {
        let active = self.active.as_ref().map(|marker| marker.generation);
        let mut found = vec![];
        let entries = std::fs::read_dir(self.dir.join(GENERATIONS))
            .map_err(|_| EngineError::unavailable())?;
        for entry in entries {
            let entry = entry.map_err(|_| EngineError::unavailable())?;
            let bytes = match std::fs::read(entry.path().join(MARKER)) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(_) => return Err(EngineError::unavailable()),
            };
            let marker = decode(&bytes, self.dataset)?;
            found.push(RetainedGeneration {
                active: active == Some(marker.generation),
                marker,
            });
        }
        found.sort_by_key(|retained| retained.marker.generation);
        Ok(found)
    }

    fn generation(&self, id: GenerationId) -> PathBuf {
        self.dir.join(GENERATIONS).join(id.to_string())
    }
}

/// Test faults for `activate_with_faults`.
#[cfg(feature = "synthetic-test-fixtures")]
#[derive(Clone, Copy, Debug)]
pub struct GenerationFaults {
    pub step: GenerationStep,
    pub fault: GenerationFault,
}
/// What happens in place of a step.
#[cfg(feature = "synthetic-test-fixtures")]
#[derive(Clone, Copy, Debug)]
pub enum GenerationFault {
    /// The step fails as an I/O error would.
    Fail,
    /// Calls the function and waits forever.
    Pause(fn()),
}
#[cfg(feature = "synthetic-test-fixtures")]
impl GenerationFaults {
    fn at(self, step: GenerationStep) -> Result<(), EngineError> {
        if step != self.step {
            return Ok(());
        }
        match self.fault {
            GenerationFault::Fail => Err(EngineError::unavailable()),
            GenerationFault::Pause(signal) => {
                signal();
                loop {
                    std::thread::park();
                }
            }
        }
    }
}

/// Reads a marker. A format this build does not read answers
/// `UnsupportedVersion` before the rest of the marker is decoded.
fn decode(bytes: &[u8], dataset: DatasetId) -> Result<GenerationMarkerV1, EngineError> {
    #[derive(serde::Deserialize)]
    struct Format {
        format: u32,
    }
    let Format { format } = serde_json::from_slice(bytes).map_err(|_| schema::failure())?;
    if format != FORMAT {
        return Err(EngineError::version());
    }
    let marker: GenerationMarkerV1 =
        serde_json::from_slice(bytes).map_err(|_| schema::failure())?;
    if marker.dataset_id != dataset {
        return Err(error_of(
            ErrorClass::Unauthorized,
            SafeNextAction::Authenticate,
        ));
    }
    Ok(marker)
}
fn error_of(class: ErrorClass, next_action: SafeNextAction) -> EngineError {
    EngineError {
        class,
        affected_scope: vec![],
        field: None,
        next_action,
        detail: None,
    }
}
fn canonical(marker: &GenerationMarkerV1) -> Result<Vec<u8>, EngineError> {
    serde_json_canonicalizer::to_vec(marker).map_err(|_| EngineError::invalid())
}
fn private_dir(path: &Path) -> Result<(), EngineError> {
    DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(|_| EngineError::unavailable())
}
/// Creates a new 0600 file holding `bytes` and flushes it.
fn private_file(path: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .map_err(|_| EngineError::unavailable())
}
/// Flushes a file or directory to storage.
fn flush(path: &Path) -> Result<(), EngineError> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|_| EngineError::unavailable())
}
