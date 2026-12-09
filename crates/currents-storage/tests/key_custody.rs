//! CUR-032 storage custody: datasets live only under the owner's
//! Application Support directory, the registry refuses symlinks and files
//! others can use, every database file is owner-only, and a plaintext file
//! in place of a dataset is refused and left as it was.
#[path = "support/receipts.rs"]
mod receipts;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_cipher::DatasetKey;
use currents_storage::{
    EncryptedStore, GenerationMarkerV1, GenerationRegistry, HistoryAppend, KeyId, PrivateRoot,
    StagedGeneration,
};
use currents_types::{
    errors::{EngineError, ErrorClass},
    ids::{CommitSeq, DatasetId, InstanceId},
};
use receipts::{command, receipt};
use refusal::refuses;
use sqlx::{ConnectOptions, Connection, sqlite::SqliteConnectOptions};
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

/// The synthetic key of every registry here.
const A: u8 = 0xa1;

fn key() -> DatasetKey {
    DatasetKey::new([A; 32])
}
fn dataset() -> DatasetId {
    DatasetId::new(uuid::Uuid::from_u128(0x0320_0001)).unwrap()
}
fn instance() -> InstanceId {
    InstanceId::new(uuid::Uuid::from_u128(0x0320_0002)).unwrap()
}
fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}
fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}
fn generation_dir(dir: &Path, marker: &GenerationMarkerV1) -> PathBuf {
    dir.join("generations").join(marker.generation.to_string())
}
fn reopen(dir: &Path) -> Result<GenerationRegistry, EngineError> {
    GenerationRegistry::open(dir, dataset())
}
async fn open_active(registry: &GenerationRegistry) -> Result<(), EngineError> {
    registry.open_active(key()).await?.close().await
}

/// A generation prepared in `registry` whose open store holds one commit
/// of synthetic evidence.
async fn committed(registry: &GenerationRegistry) -> (StagedGeneration, EncryptedStore) {
    let (staged, store) = registry
        .prepare(key(), KeyId([A; 16]), instance())
        .await
        .unwrap();
    let data = b"synthetic custody commit".to_vec();
    let evidence = store.stage(&data).await.unwrap();
    store
        .writer()
        .synthetic_append_records(HistoryAppend {
            prior_head: CommitSeq(0),
            records: vec![receipt(1, evidence.digest(), data.len(), true)],
            decisions: vec![],
            result: command(1),
            staged: vec![evidence],
        })
        .await
        .unwrap();
    (staged, store)
}
/// A new registry at `dir` whose active generation holds one commit.
async fn with_commit(dir: &Path) -> (GenerationRegistry, GenerationMarkerV1) {
    let mut registry = GenerationRegistry::create(dir, dataset()).unwrap();
    let (staged, store) = committed(&registry).await;
    store.close().await.unwrap();
    let marker = registry.activate(staged).unwrap();
    (registry, marker)
}

/// Every file under `path`, by its path relative to `path`, with its bytes.
fn contents(path: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    if path.is_file() {
        return vec![(PathBuf::new(), std::fs::read(path).unwrap())];
    }
    let mut found = vec![];
    for entry in std::fs::read_dir(path).unwrap() {
        let entry = entry.unwrap().path();
        let name = PathBuf::from(entry.file_name().unwrap());
        found.extend(
            contents(&entry)
                .into_iter()
                .map(|(inner, bytes)| (name.join(inner), bytes)),
        );
    }
    found.sort();
    found
}

/// Moves `path` to `copy`, puts a symlink to `copy` in its place, checks
/// that `refused` answers `InvalidReference` naming `dir` without changing
/// the copy, and moves `copy` back.
async fn refused_as_link<F: Future<Output = Result<(), EngineError>>>(
    path: &Path,
    copy: &Path,
    refused: impl FnOnce() -> F,
) {
    std::fs::rename(path, copy).unwrap();
    symlink(copy, path).unwrap();
    let before = contents(copy);
    refuses(refused().await, "dir");
    assert_eq!(contents(copy), before, "{path:?}");
    std::fs::remove_file(path).unwrap();
    std::fs::rename(copy, path).unwrap();
}

#[tokio::test]
async fn cur_032_2_plaintext_substitute() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    let (registry, marker) = with_commit(&dir).await;
    let database = generation_dir(&dir, &marker).join("dataset.db");
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", database.display()));
    }
    let mut plaintext = SqliteConnectOptions::new()
        .filename(&database)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    sqlx::raw_sql("CREATE TABLE synthetic(note TEXT); INSERT INTO synthetic VALUES('plain');")
        .execute(&mut plaintext)
        .await
        .unwrap();
    plaintext.close().await.unwrap();
    chmod(&database, 0o600);
    let substitute = std::fs::read(&database).unwrap();
    assert!(substitute.starts_with(b"SQLite format 3\0"));

    refuses(open_active(&registry).await, ErrorClass::IntegrityFailure);
    assert_eq!(std::fs::read(&database).unwrap(), substitute);
}

#[tokio::test]
async fn cur_032_4_private_root() {
    let home = tempfile::tempdir().unwrap();
    let library = home.path().join("Library");
    let support = library.join("Application Support");
    let cloud = library.join("Mobile Documents/com~apple~CloudDocs");
    let storage = library.join("CloudStorage/Synthetic");
    let target = home.path().join("target");
    for directory in [&support, &cloud, &storage, &target] {
        std::fs::create_dir_all(directory).unwrap();
    }
    let temporary = tempfile::tempdir().unwrap();
    for refused in [&cloud, &storage, temporary.path(), &target] {
        refuses(PrivateRoot::new(refused), "dir");
    }
    let linked = tempfile::tempdir().unwrap();
    std::fs::create_dir(linked.path().join("Library")).unwrap();
    let linked_support = linked.path().join("Library/Application Support");
    symlink(&cloud, &linked_support).unwrap();
    refuses(PrivateRoot::new(&linked_support), "dir");

    let root = PrivateRoot::new(&support).unwrap();
    let resolved = std::fs::canonicalize(&support).unwrap();
    let datasets = resolved.join("Currents");
    let dir = root.registry(dataset()).unwrap();
    assert_eq!(dir, datasets.join(dataset().to_string()));
    assert_eq!(mode(&datasets), 0o700);
    drop(GenerationRegistry::create(&dir, dataset()).unwrap());
    assert_eq!(root.registry(dataset()).unwrap(), dir);

    // A dataset directory that is a symlink to another directory in the root.
    let elsewhere = resolved.join("Elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    chmod(&elsewhere, 0o700);
    let other = DatasetId::new(uuid::Uuid::from_u128(0x0320_0003)).unwrap();
    symlink(&elsewhere, datasets.join(other.to_string())).unwrap();
    refuses(root.registry(other), "dir");

    // A `Currents` that is a symlink to another directory in the root.
    let second = tempfile::tempdir().unwrap();
    let second_support = second.path().join("Library/Application Support");
    std::fs::create_dir_all(second_support.join("Elsewhere")).unwrap();
    chmod(&second_support.join("Elsewhere"), 0o700);
    symlink(
        second_support.join("Elsewhere"),
        second_support.join("Currents"),
    )
    .unwrap();
    let second_root = PrivateRoot::new(&second_support).unwrap();
    refuses(second_root.registry(dataset()), "dir");
}

#[tokio::test]
async fn cur_032_4_symlinks() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    let (registry, marker) = with_commit(&dir).await;
    drop(registry);
    let copy = root.path().join("copy");
    for entry in ["lock", "CURRENT", "generations"] {
        refused_as_link(&dir.join(entry), &copy, || async { reopen(&dir).map(drop) }).await;
    }

    let registry = reopen(&dir).unwrap();
    let generation = generation_dir(&dir, &marker);
    for path in [generation.clone(), generation.join("dataset.db")] {
        refused_as_link(&path, &copy, || open_active(&registry)).await;
    }
    open_active(&registry).await.unwrap();
}

#[tokio::test]
async fn cur_032_4_file_modes() {
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    let mut registry = GenerationRegistry::create(&dir, dataset()).unwrap();
    let (staged, store) = committed(&registry).await;
    let generation = dir
        .join("generations")
        .join(staged.marker().generation.to_string());
    let database = generation.join("dataset.db");
    // The sidecars exist while the store is open.
    let sidecars =
        ["-wal", "-shm"].map(|suffix| PathBuf::from(format!("{}{suffix}", database.display())));
    for sidecar in &sidecars {
        assert_eq!(mode(sidecar), 0o600, "{sidecar:?}");
    }
    store.close().await.unwrap();
    registry.activate(staged).unwrap();
    for directory in [&dir, &dir.join("generations"), &generation] {
        assert_eq!(mode(directory), 0o700, "{directory:?}");
    }
    for file in [
        dir.join("lock"),
        dir.join("CURRENT"),
        generation.join("GENERATION"),
        database.clone(),
    ] {
        assert_eq!(mode(&file), 0o600, "{file:?}");
    }
    drop(registry);

    chmod(&dir, 0o755);
    refuses(reopen(&dir), "dir");
    chmod(&dir, 0o700);
    chmod(&database, 0o644);
    let registry = reopen(&dir).unwrap();
    refuses(open_active(&registry).await, "dir");
}
