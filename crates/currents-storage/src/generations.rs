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
    fs::{DirBuilder, File, Metadata, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// The marker format this build reads and writes.
const FORMAT: u32 = 1;
const LOCK: &str = "lock";
const CURRENT: &str = "CURRENT";
const NEXT: &str = "CURRENT.next";
pub(crate) const GENERATIONS: &str = "generations";
/// The backup record `backup.rs` reads and writes.
pub(crate) const PROTECTION: &str = "PROTECTION";
pub(crate) const MARKER: &str = "GENERATION";
const DATABASE: &str = "dataset.db";
/// The directory under the private root that holds every dataset's registry.
const DATASETS: &str = "Currents";

/// The owner's Application Support directory, the only place a production
/// dataset's registry lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivateRoot(PathBuf);
impl PrivateRoot {
    /// Resolves `application_support` and refuses a path that is not a
    /// directory or whose last two components are not `Library` and
    /// `Application Support`. Temporary, cloud-synced and build directories
    /// fail that test, and so does a symlink into one.
    pub fn new(application_support: &Path) -> Result<Self, EngineError> {
        let path = std::fs::canonicalize(application_support).map_err(|_| refused())?;
        let library = path.parent().and_then(Path::file_name);
        if !path.is_dir()
            || path.file_name() != Some("Application Support".as_ref())
            || library != Some("Library".as_ref())
        {
            return Err(refused());
        }
        Ok(Self(path))
    }

    /// `ROOT/Currents/DATASET_ID`, the directory of `dataset`'s registry.
    /// Creates `Currents` at 0700 when it is missing. Refuses a `Currents`
    /// or dataset directory that is a symlink or that others can use.
    pub fn registry(&self, dataset: DatasetId) -> Result<PathBuf, EngineError> {
        let datasets = self.0.join(DATASETS);
        match unlinked(&datasets)? {
            Some(found) => owner_only(&found)?,
            None => private_dir(&datasets)?,
        }
        let dir = datasets.join(dataset.to_string());
        if let Some(found) = unlinked(&dir)? {
            owner_only(&found)?;
        }
        Ok(dir)
    }

    /// The key ID that `dataset`'s `CURRENT` marker names. It reads the
    /// marker without the registry's lock and writes nothing, so it answers
    /// while the dataset is open. Refuses a dataset with no registry or no
    /// `CURRENT` with `dataset_id`, and a registry `open` would refuse.
    pub fn active_key_id(&self, dataset: DatasetId) -> Result<KeyId, EngineError> {
        let dir = self.0.join(DATASETS).join(dataset.to_string());
        let missing = || EngineError::refused("dataset_id");
        unlinked(&dir)?.ok_or_else(missing)?;
        private_registry(&dir)?;
        let current = dir.join(CURRENT);
        unlinked(&current)?.ok_or_else(missing)?;
        let bytes = std::fs::read(current).map_err(|_| EngineError::unavailable())?;
        let marker: GenerationMarkerV1 = decode(&bytes, FORMAT, dataset, marker_dataset)?;
        Ok(marker.key_id)
    }
}

/// A generation's random ID, which also names its directory.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct GenerationId(pub(crate) uuid::Uuid);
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
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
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
    /// that exists and is not empty, and one `open` would refuse.
    pub fn create(dir: &Path, dataset: DatasetId) -> Result<Self, EngineError> {
        if unlinked(dir)?.is_some() {
            private_registry(dir)?;
            let mut entries = std::fs::read_dir(dir).map_err(|_| EngineError::unavailable())?;
            if entries.next().is_some() {
                return Err(refused());
            }
        } else {
            private_dir(dir)?;
        }
        private_dir(&dir.join(GENERATIONS))?;
        private_file(&dir.join(LOCK), &[])?;
        flush(dir)?;
        Self::open(dir, dataset)
    }

    /// Takes the registry's lock and reads `CURRENT`. A registry with no
    /// `CURRENT` opens with no active generation. Refuses a registry
    /// directory that is a symlink, belongs to another user or that others
    /// can use, and a `lock`, `CURRENT`, `generations` or `PROTECTION` that
    /// is a symlink.
    pub fn open(dir: &Path, dataset: DatasetId) -> Result<Self, EngineError> {
        use rustix::fs::{FlockOperation, flock};
        private_registry(dir)?;
        for entry in [LOCK, CURRENT, GENERATIONS, PROTECTION] {
            unlinked(&dir.join(entry))?;
        }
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
            Ok(bytes) => Some(decode(&bytes, FORMAT, dataset, marker_dataset)?),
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

    /// The registry directory.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Opens the active generation's store. Refuses a registry with no
    /// active generation, and a marked generation whose `dataset.db` is
    /// missing, which `EncryptedStore::open` would otherwise create. Refuses
    /// a generation directory or `dataset.db` that is a symlink or that
    /// others can use.
    pub async fn open_active(&self, key: DatasetKey) -> Result<EncryptedStore, EngineError> {
        let marker = self.active.as_ref().ok_or_else(EngineError::invalid)?;
        let dir = self.generation(marker.generation);
        let path = dir.join(DATABASE);
        for entry in [&dir, &path] {
            owner_only(&unlinked(entry)?.ok_or_else(schema::failure)?)?;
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
        // SQLite gives `-wal` and `-shm` the database file's mode.
        private_file(&dir.join(DATABASE), &[])?;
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
    /// directory whose `GENERATION` file is missing or empty, which a crash
    /// inside `prepare` can leave, holds no generation; `orphans` lists it.
    pub fn retained(&self) -> Result<Vec<RetainedGeneration>, EngineError> {
        let active = self.active.as_ref().map(|marker| marker.generation);
        let mut found = vec![];
        for (_, bytes) in self.generation_dirs()? {
            let Some(bytes) = bytes else { continue };
            let marker = decode(&bytes, FORMAT, self.dataset, marker_dataset)?;
            found.push(RetainedGeneration {
                active: active == Some(marker.generation),
                marker,
            });
        }
        found.sort_by_key(|retained| retained.marker.generation);
        Ok(found)
    }

    /// Each directory in `generations/`, with its `GENERATION` bytes.
    pub(crate) fn generation_dirs(&self) -> Result<Vec<GenerationDir>, EngineError> {
        let entries = std::fs::read_dir(self.dir.join(GENERATIONS))
            .map_err(|_| EngineError::unavailable())?;
        let mut found = vec![];
        for entry in entries {
            let dir = entry.map_err(|_| EngineError::unavailable())?.path();
            let bytes = read_marker(&dir)?;
            found.push((dir, bytes));
        }
        Ok(found)
    }

    pub(crate) fn generation(&self, id: GenerationId) -> PathBuf {
        self.dir.join(GENERATIONS).join(id.to_string())
    }
}

/// A directory in `generations/`, and its `GENERATION` bytes, or `None` when
/// that file is missing or empty.
pub(crate) type GenerationDir = (PathBuf, Option<Vec<u8>>);

/// A generation directory's `GENERATION` bytes, or `None` when the file is
/// missing or empty.
pub(crate) fn read_marker(dir: &Path) -> Result<Option<Vec<u8>>, EngineError> {
    match std::fs::read(dir.join(MARKER)) {
        Ok(bytes) if bytes.is_empty() => Ok(None),
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(EngineError::unavailable()),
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

/// Reads a registry file that names its format and dataset. A format other
/// than `expected` answers `UnsupportedVersion` before the rest of the file
/// is decoded, and another dataset's file answers `Unauthorized`.
pub(crate) fn decode<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    expected: u32,
    dataset: DatasetId,
    dataset_of: fn(&T) -> DatasetId,
) -> Result<T, EngineError> {
    #[derive(serde::Deserialize)]
    struct Format {
        format: u32,
    }
    let Format { format } = serde_json::from_slice(bytes).map_err(|_| schema::failure())?;
    if format != expected {
        return Err(EngineError::version());
    }
    let decoded: T = serde_json::from_slice(bytes).map_err(|_| schema::failure())?;
    if dataset_of(&decoded) != dataset {
        return Err(error_of(
            ErrorClass::Unauthorized,
            SafeNextAction::Authenticate,
        ));
    }
    Ok(decoded)
}
fn marker_dataset(marker: &GenerationMarkerV1) -> DatasetId {
    marker.dataset_id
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
/// The refusal of a registry path that is not private.
fn refused() -> EngineError {
    EngineError::refused("dir")
}
/// The metadata of `path` itself, or `None` when it is missing. Refuses a
/// symlink.
pub(crate) fn unlinked(path: &Path) -> Result<Option<Metadata>, EngineError> {
    match std::fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_symlink() => Err(refused()),
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(EngineError::unavailable()),
    }
}
/// Refuses an entry with a group or other permission bit.
fn owner_only(found: &Metadata) -> Result<(), EngineError> {
    if found.permissions().mode() & 0o077 != 0 {
        return Err(refused());
    }
    Ok(())
}
/// Refuses a registry directory that is missing, a symlink, not a
/// directory, another user's, or open to others.
fn private_registry(dir: &Path) -> Result<(), EngineError> {
    let found = unlinked(dir)?.ok_or_else(refused)?;
    if !found.is_dir() || found.uid() != rustix::process::geteuid().as_raw() {
        return Err(refused());
    }
    owner_only(&found)
}
pub(crate) fn canonical<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, EngineError> {
    serde_json_canonicalizer::to_vec(value).map_err(|_| EngineError::invalid())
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
pub(crate) fn flush(path: &Path) -> Result<(), EngineError> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|_| EngineError::unavailable())
}
