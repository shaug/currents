//! CUR-033: the owner removes a generation the dataset no longer uses once a
//! backup taken from the active generation is on record, and deletes the
//! whole dataset with the confirmation of a fresh plan. Each dataset is the
//! synthetic household that one encrypted service commits into a registry's
//! active generation.
use currents_cipher::{CipherProfileV1, DatasetKey};
// The lifecycle support names the service crate this way.
use currents_service::{
    self as service_api, BackupCoordinator, DeletionReport, GenerationCoordinator,
};
use currents_storage::{
    BackupRecordV1, EncryptedStore, GenerationId, GenerationRegistry, KeyId, RecoveryKey, Removal,
    RemovedGenerationV1,
};
use currents_types::{
    errors::{EngineError, ErrorClass},
    ids::{CommitSeq, DatasetId, InstanceId},
    time::OffsetDateTime,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/generations.rs"]
#[allow(dead_code)]
mod generations;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use refusal::refuses;

/// The key every fixture's store opens with, and the key rotation and
/// restore stage generations under.
const FIRST: u8 = 0x10;
const SECOND: u8 = 0x20;
const HOUR: Duration = Duration::from_secs(60 * 60);

fn key(name: u8) -> DatasetKey {
    DatasetKey::new([name; 32])
}
fn key_id(name: u8) -> KeyId {
    KeyId([name; 16])
}
fn recovery() -> RecoveryKey {
    RecoveryKey::new([0x33; 16], [0x63; 32])
}
fn dataset() -> DatasetId {
    support::id(1000)
}
/// The instance every fixture's service starts as.
fn source_instance() -> InstanceId {
    support::id(999)
}
/// The host's time of the first backup.
fn t() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_900_000_000).unwrap()
}

/// A temporary directory holding a dataset registry and the backup
/// destination `backups` beside it.
struct Dataset {
    dir: tempfile::TempDir,
    root: PathBuf,
    backups: PathBuf,
}
impl Dataset {
    /// A registry whose active generation G1, under key `FIRST`, holds the
    /// household, which the returned fixture's service runs, with `backups`
    /// as its destination.
    async fn new() -> (Self, GenerationRegistry, support::Fixture) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("registry");
        let mut registry = GenerationRegistry::create(&root, dataset()).unwrap();
        let (staged, store) = registry
            .prepare(key(FIRST), key_id(FIRST), source_instance())
            .await
            .unwrap();
        store.close().await.unwrap();
        let first = registry.activate(staged).unwrap();
        let f = generations::household(&database(&root, first.generation)).await;
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).unwrap();
        registry.set_backup_destination(&backups).unwrap();
        (Self { dir, root, backups }, registry, f)
    }
    fn reopen(&self) -> GenerationRegistry {
        GenerationRegistry::open(&self.root, dataset()).unwrap()
    }
}
fn database(root: &Path, generation: GenerationId) -> PathBuf {
    root.join("generations")
        .join(generation.to_string())
        .join("dataset.db")
}
/// The head of generation `generation`'s history, opened with key `name`.
async fn head(root: &Path, generation: GenerationId, name: u8) -> CommitSeq {
    let path = database(root, generation);
    let store = EncryptedStore::open(&path, key(name), CipherProfileV1)
        .await
        .unwrap();
    let head = store.history().head().await.unwrap();
    store.close().await.unwrap();
    head
}
/// Each file directly in `dir` and its bytes.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    (std::fs::read_dir(dir).unwrap())
        .map(|entry| {
            let path = entry.unwrap().path();
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect()
}

/// Backs the fixture's service up at its head, at `now`.
async fn back_up(
    registry: &mut GenerationRegistry,
    f: &support::Fixture,
    now: OffsetDateTime,
) -> BackupRecordV1 {
    let basis = generations::read_basis(f.state().through());
    BackupCoordinator::back_up(registry, &f.service, f.ctx(), basis, &recovery(), now)
        .await
        .unwrap()
}

/// Builds the fixture's service over the active generation, opened with key
/// `name`, as `instance`, and launches it into a new encrypted shadow.
async fn relaunch(
    f: &mut support::Fixture,
    registry: &GenerationRegistry,
    name: u8,
    instance: InstanceId,
) {
    let store = registry.open_active(key(name)).await.unwrap();
    f.service = f.with_store(store, instance).await;
    let dir = tempfile::tempdir().unwrap();
    let shadow = EncryptedStore::open(&dir.path().join("replay.db"), key(0x55), CipherProfileV1)
        .await
        .unwrap();
    assert_eq!(f.service.launch(shadow).await.unwrap(), None);
}

/// Checks that `result` refuses the generation.
#[track_caller]
fn refuses_generation<T: std::fmt::Debug>(result: Result<T, EngineError>) {
    let error = refuses(result, "generation");
    assert_eq!(error.class, ErrorClass::InvalidReference);
}

/// Sends the fixture's service a review query at commit `through`.
async fn answers(f: &support::Fixture, through: CommitSeq) -> Result<(), EngineError> {
    let query = f.review_query(through, vec![support::id(700)]);
    f.service.query(f.ctx(), query).await.map(drop)
}

#[tokio::test]
async fn cur_033_6_retirement_guard() {
    let (d, mut registry, mut f) = Dataset::new().await;
    let g1 = registry.active().unwrap().generation;
    let h1 = f.state().through();
    let staged = GenerationCoordinator::rotate_data_key(
        &mut registry,
        &f.service,
        key(FIRST),
        key(SECOND),
        key_id(SECOND),
    )
    .await
    .unwrap();
    let g2 = GenerationCoordinator::activate(&mut registry, staged)
        .unwrap()
        .generation;
    relaunch(&mut f, &registry, SECOND, source_instance()).await;

    let error = refuses(registry.remove(g1, t()), "backup");
    assert_eq!(error.class, ErrorClass::IncompleteBasis);
    assert_eq!(head(&d.root, g1, FIRST).await, h1);
    assert!(registry.protection().unwrap().removed.is_empty());

    back_up(&mut registry, &f, t()).await;
    let archives = files(&d.backups);
    let removed_at = t() + HOUR;
    let removal = registry.remove(g1, removed_at).unwrap();
    let removed = |key_id, retire_key| Removal { key_id, retire_key };
    assert_eq!(removal, removed(key_id(FIRST), true));
    assert!(!database(&d.root, g1).parent().unwrap().exists());
    drop(registry);
    registry = d.reopen();
    let retained: Vec<_> = (registry.retained().unwrap().into_iter())
        .map(|r| r.marker.generation)
        .collect();
    assert_eq!(retained, [g2]);
    let g1_removed = RemovedGenerationV1 {
        generation: g1,
        key_id: key_id(FIRST),
        removed_at,
        key_retired_at: None,
    };
    let record = registry.protection().unwrap();
    assert_eq!(record.removed, std::slice::from_ref(&g1_removed));
    assert_eq!(files(&d.backups), archives);
    refuses_generation(registry.remove(g2, removed_at));

    // A generation prepared under the active key and never activated.
    let (staged, store) = registry
        .prepare(key(SECOND), key_id(SECOND), source_instance())
        .await
        .unwrap();
    store.close().await.unwrap();
    let prepared = staged.marker().generation;
    let removal = registry.remove(prepared, removed_at).unwrap();
    assert_eq!(removal, removed(key_id(SECOND), false));

    let retired_at = t() + 2 * HOUR;
    registry
        .record_key_retired(key_id(FIRST), retired_at)
        .unwrap();
    let g1_retired = RemovedGenerationV1 {
        key_retired_at: Some(retired_at),
        ..g1_removed
    };
    assert_eq!(registry.protection().unwrap().removed[0], g1_retired);
    let unknown = registry.record_key_retired(KeyId([0x77; 16]), retired_at);
    let error = refuses(unknown, "key_id");
    assert_eq!(error.class, ErrorClass::InvalidReference);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_033_6_other_instance() {
    let (d, mut registry, mut f) = Dataset::new().await;
    let g1 = registry.active().unwrap().generation;
    let h1 = f.state().through();
    let backup = back_up(&mut registry, &f, t()).await;
    let staged = GenerationCoordinator::restore(
        &mut registry,
        Some(&f.service),
        &backup.archive,
        &recovery(),
        key(SECOND),
        key_id(SECOND),
    )
    .await
    .unwrap();
    let restored = GenerationCoordinator::activate(&mut registry, staged).unwrap();
    relaunch(&mut f, &registry, SECOND, restored.instance_id).await;
    back_up(&mut registry, &f, t() + HOUR).await;

    refuses_generation(registry.remove(g1, t() + 2 * HOUR));
    assert_eq!(head(&d.root, g1, FIRST).await, h1);
    assert!(registry.protection().unwrap().removed.is_empty());
    f.service.close().await.unwrap();
}

/// A dataset with a second generation under key `FIRST`, two backups in
/// destination D1 and one in D2, after D1 was renamed away. Returns the
/// renamed D1.
async fn three_backups() -> (Dataset, GenerationRegistry, support::Fixture, PathBuf) {
    let (d, mut registry, f) = Dataset::new().await;
    let (_, store) = registry
        .prepare(key(FIRST), key_id(FIRST), source_instance())
        .await
        .unwrap();
    store.close().await.unwrap();
    back_up(&mut registry, &f, t()).await;
    back_up(&mut registry, &f, t() + HOUR).await;
    let d2 = d.dir.path().join("d2");
    std::fs::create_dir(&d2).unwrap();
    registry.set_backup_destination(&d2).unwrap();
    back_up(&mut registry, &f, t() + 2 * HOUR).await;
    let moved = d.dir.path().join("d1-moved");
    std::fs::rename(&d.backups, &moved).unwrap();
    (d, registry, f, moved)
}

#[tokio::test]
async fn cur_033_4_delete_plan() {
    let (_d, mut registry, f, _) = three_backups().await;
    let backups = registry.protection().unwrap().backups;
    let plan = registry.deletion_plan().unwrap();
    let retained = registry.retained().unwrap();
    assert_eq!(retained.len(), 2);
    // D1's two archives are unreachable and D2's one is reachable.
    let archives: Vec<_> = (backups.iter().map(|backup| &backup.archive))
        .zip([false, false, true])
        .collect();
    let listed: Vec<_> = (plan.archives.iter())
        .map(|archive| (&archive.path, archive.reachable))
        .collect();
    assert_eq!(
        (&plan.generations, &plan.orphans, &listed),
        (&retained, &vec![], &archives)
    );
    assert_eq!(
        (&plan.dataset_keys[..], &plan.recovery_keys[..]),
        (&[key_id(FIRST)][..], &[KeyId(recovery().id())][..])
    );
    assert_eq!(registry.deletion_plan().unwrap(), plan);

    back_up(&mut registry, &f, t() + 3 * HOUR).await;
    let after = registry.deletion_plan().unwrap();
    assert_eq!(after.archives.len(), 4);
    assert_ne!(after.confirmation, plan.confirmation);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_033_4_delete() {
    let (d, mut registry, f, moved) = three_backups().await;
    let stale = registry.deletion_plan().unwrap().confirmation;
    back_up(&mut registry, &f, t() + 3 * HOUR).await;
    let plan = registry.deletion_plan().unwrap();
    let head = f.state().through();
    let d2 = d.dir.path().join("d2");
    let (d2_files, d1_files) = (files(&d2), files(&moved));

    let refused = GenerationCoordinator::delete_dataset(registry, Some(&f.service), stale).await;
    refuses(refused, ErrorClass::StaleBasis);
    registry = d.reopen();
    assert_eq!(registry.deletion_plan().unwrap(), plan);
    assert_eq!((files(&d2), files(&moved)), (d2_files, d1_files.clone()));
    answers(&f, head).await.unwrap();

    let report =
        GenerationCoordinator::delete_dataset(registry, Some(&f.service), plan.confirmation)
            .await
            .unwrap();
    let path = |n: usize| plan.archives[n].path.clone();
    assert!(path(2).starts_with(&d2) && path(3).starts_with(&d2));
    assert_eq!(
        report,
        DeletionReport {
            deleted: vec![path(2), path(3)],
            not_deleted: vec![path(0), path(1)],
            dataset_keys: plan.dataset_keys,
            recovery_keys: plan.recovery_keys,
        }
    );
    refuses(answers(&f, head).await, ErrorClass::Locked);
    assert!(!d.root.exists());
    assert!(files(&d2).is_empty());
    assert_eq!(files(&moved), d1_files);
}
