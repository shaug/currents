//! CUR-033: the host backs a dataset up into its registry's destination,
//! checks that a recorded backup restores, and a restore of an archive older
//! than the newest recorded backup is labeled rolled back. Each dataset is
//! the synthetic household that one encrypted service commits into a
//! registry's active generation.
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_protocol::OperationV1;
// The lifecycle support names the service crate this way.
use currents_service::{
    self as service_api, ArchiveCoordinator, ArchiveReport, BackupCoordinator,
    GenerationCoordinator, Service, SnapshotV1,
};
use currents_storage::{
    BackupAction, BackupFailureV1, BackupPolicy, BackupRecordV1, Degraded, EncryptedStore,
    GenerationRegistry, KeyId, ProtectionRecordV1, ProtectionReport, RecoveryKey, RestoreCheckV1,
    RollbackV1,
};
use currents_types::{
    errors::{EngineError, ErrorClass},
    ids::{CommitSeq, DatasetId, Digest, InstanceId},
    policy::{PolicyChangeV1, SetDatasetPolicyV1},
    time::{DateBasis, DateScope, OffsetDateTime, SourceValue},
};
use std::{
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
use support_financial::*;

/// The key every fixture's store opens with, and the keys rotation and
/// restore stage generations under.
const FIRST: u8 = 0x10;
const SECOND: u8 = 0x20;
const THIRD: u8 = 0x30;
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
/// destination beside it.
struct Dataset {
    dir: tempfile::TempDir,
    root: PathBuf,
    backups: PathBuf,
}
impl Dataset {
    /// A registry whose active generation holds the household, which the
    /// returned fixture's service runs, with `backups` as its destination.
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
        let database = (root.join("generations"))
            .join(first.generation.to_string())
            .join("dataset.db");
        let f = generations::household(&database).await;
        let backups = dir.path().join("backups");
        std::fs::create_dir(&backups).unwrap();
        registry.set_backup_destination(&backups).unwrap();
        let d = Self { dir, root, backups };
        (d, registry, f)
    }
    /// Drops `registry`'s handle and reads the registry again from disk.
    fn reopen(&self, registry: GenerationRegistry) -> GenerationRegistry {
        drop(registry);
        GenerationRegistry::open(&self.root, dataset()).unwrap()
    }
    /// The names of the files in the destination, sorted.
    fn files(&self) -> Vec<String> {
        let mut names: Vec<_> = (std::fs::read_dir(&self.backups).unwrap())
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// Backs the fixture's service up at a basis through `through`, at `now`.
async fn back_up(
    registry: &mut GenerationRegistry,
    f: &support::Fixture,
    through: CommitSeq,
    now: OffsetDateTime,
) -> Result<BackupRecordV1, EngineError> {
    let basis = generations::read_basis(through);
    BackupCoordinator::back_up(registry, &f.service, f.ctx(), basis, &recovery(), now).await
}

/// The report of a full verification of `archive` with `key`.
async fn verified(archive: &Path, key: &RecoveryKey) -> ArchiveReport {
    let verified = ArchiveCoordinator::verify_full(archive, key).await.unwrap();
    let report = verified.report().clone();
    verified.close().await;
    report
}

/// Evaluates the registry's protection at `head` and `now`, with a stored
/// recovery key, and checks its action and degraded reasons.
#[track_caller]
fn judged(
    registry: &GenerationRegistry,
    head: CommitSeq,
    now: OffsetDateTime,
    action: BackupAction,
    degraded: &[Degraded],
) -> ProtectionReport {
    let state = registry.protection_state(head, true).unwrap();
    let report = BackupPolicy::evaluate(&state, now);
    assert_eq!((report.action, &report.degraded[..]), (action, degraded));
    report
}

/// Revises the dataset policy after revision `prior`, as command `n`.
async fn revise_policy(f: &mut support::Fixture, n: u128, prior: Option<u32>) {
    let policy = SetDatasetPolicyV1 {
        // The household's genesis policy.
        policy_id: fixture::id(104),
        prior_version: prior,
        effective_scope: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        ownership_perimeter: None,
        source_priority: None,
        freshness_thresholds: None,
        reporting_currency: Some(PolicyChangeV1 {
            value: SourceValue::Unknown,
            basis: generations::read_basis(f.state().through()),
        }),
    };
    submit(f, n, OperationV1::SetDatasetPolicy(policy)).await;
}

/// Launches `service` into a new encrypted shadow and returns what
/// `launch` returned.
async fn launch(service: &Service) -> Option<CommitSeq> {
    let dir = tempfile::tempdir().unwrap();
    let shadow = EncryptedStore::open(&dir.path().join("replay.db"), key(0x55), CipherProfileV1)
        .await
        .unwrap();
    service.launch(shadow).await.unwrap()
}

/// The snapshot state hash of the service's verified projection.
fn state_hash(f: &support::Fixture) -> Digest {
    let (state, trail) = f.service.verified_projection_and_trail().unwrap();
    SnapshotV1::of(dataset(), &state, &trail)
        .unwrap()
        .state_hash
}

#[tokio::test]
async fn cur_033_2_back_up() {
    let (d, mut registry, f) = Dataset::new().await;
    let head = f.state().through();
    let backup = back_up(&mut registry, &f, head, t()).await.unwrap();
    let active = registry.active().unwrap().clone();
    assert_eq!(
        (backup.generation, backup.instance_id, backup.cutoff),
        (active.generation, active.instance_id, head)
    );
    assert_eq!(
        (backup.recovery_key_id, backup.completed_at),
        (KeyId(recovery().id()), t())
    );
    // The one file is the backup's, with no `.partial` file beside it.
    let name = backup.archive.file_name().unwrap().to_str().unwrap();
    assert_eq!(backup.archive, d.backups.join(name));
    assert_eq!(d.files(), [name]);
    let prefix = format!("currents-{}-{}-", dataset(), head.0);
    let random = (name.strip_prefix(&prefix))
        .and_then(|rest| rest.strip_suffix(".cur"))
        .unwrap();
    assert_eq!(random.len(), 16);
    assert!(
        random
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    let report = verified(&backup.archive, &recovery()).await;
    assert_eq!(
        (report.archive_digest, report.journal_hash),
        (backup.archive_digest, backup.journal_hash)
    );

    registry = d.reopen(registry);
    assert_eq!(
        registry.protection().unwrap().backups,
        std::slice::from_ref(&backup)
    );
    let report = judged(
        &registry,
        head,
        t(),
        BackupAction::Wait,
        &[Degraded::SameDevice],
    );
    assert_eq!(report.current, Some(backup));
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_033_2_failure() {
    use Degraded::{BackupFailed, Overdue, SameDevice};
    let (d, mut registry, f) = Dataset::new().await;
    let head = f.state().through();
    let stale = back_up(&mut registry, &f, CommitSeq(head.0 - 1), t()).await;
    refuses(stale, ErrorClass::StaleBasis);
    assert_eq!(d.files(), Vec::<String>::new());
    let record = registry.protection().unwrap();
    assert!(record.backups.is_empty());
    assert_eq!(
        record.last_failure,
        Some(BackupFailureV1 {
            at: t(),
            class: ErrorClass::StaleBasis,
        })
    );
    let degraded = [SameDevice, Overdue, BackupFailed];
    judged(&registry, head, t(), BackupAction::BackUp, &degraded);

    std::fs::remove_dir(&d.backups).unwrap();
    let missing = back_up(&mut registry, &f, head, t() + HOUR).await;
    let error = refuses(missing, "destination");
    assert_eq!(error.class, ErrorClass::InvalidReference);
    let record = registry.protection().unwrap();
    assert!(record.backups.is_empty());
    assert_eq!(
        record.last_failure,
        Some(BackupFailureV1 {
            at: t() + HOUR,
            class: ErrorClass::InvalidReference,
        })
    );

    std::fs::create_dir(&d.backups).unwrap();
    let now = t() + 2 * HOUR;
    let backup = back_up(&mut registry, &f, head, now).await.unwrap();
    let report = judged(&registry, head, now, BackupAction::Wait, &[SameDevice]);
    assert_eq!(report.current, Some(backup));
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_033_2_restore_check() {
    let (_d, mut registry, f) = Dataset::new().await;
    let head = f.state().through();
    let backup = back_up(&mut registry, &f, head, t()).await.unwrap();
    let now = t() + HOUR;
    let report = BackupCoordinator::check_restore(&mut registry, &backup, &recovery(), now)
        .await
        .unwrap();
    assert_eq!(
        (report.cutoff, report.archive_digest, report.journal_hash),
        (backup.cutoff, backup.archive_digest, backup.journal_hash)
    );
    let checked = Some(RestoreCheckV1 {
        at: now,
        archive_digest: backup.archive_digest,
    });
    assert_eq!(registry.protection().unwrap().last_restore_check, checked);

    let later = t() + 2 * HOUR;
    let other = RecoveryKey::new([0x34; 16], [0x64; 32]);
    let wrong = BackupCoordinator::check_restore(&mut registry, &backup, &other, later).await;
    let error = refuses(wrong, "key");
    assert_eq!(error.class, ErrorClass::InvalidReference);
    assert_eq!(registry.protection().unwrap().last_restore_check, checked);
    let unrecorded = BackupRecordV1 {
        cutoff: CommitSeq(head.0 - 1),
        ..backup.clone()
    };
    let unknown =
        BackupCoordinator::check_restore(&mut registry, &unrecorded, &recovery(), later).await;
    let error = refuses(unknown, "archive");
    assert_eq!(error.class, ErrorClass::InvalidReference);
    assert_eq!(registry.protection().unwrap().last_restore_check, checked);

    // An archive overwritten after its first 4,096-byte page opens under
    // the key and then fails its checks.
    let mut bytes = std::fs::read(&backup.archive).unwrap();
    assert!(bytes.len() > 2 * 4096);
    bytes[4096..].fill(0xa5);
    std::fs::write(&backup.archive, bytes).unwrap();
    let damaged =
        BackupCoordinator::check_restore(&mut registry, &backup, &recovery(), later).await;
    refuses(damaged, ErrorClass::IntegrityFailure);
    assert_eq!(registry.protection().unwrap().last_restore_check, checked);
    // A deleted archive is storage the check cannot reach.
    std::fs::remove_file(&backup.archive).unwrap();
    let missing =
        BackupCoordinator::check_restore(&mut registry, &backup, &recovery(), later).await;
    refuses(missing, ErrorClass::StorageFailure);
    assert_eq!(registry.protection().unwrap().last_restore_check, checked);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_033_2_loss_restore() {
    let (d, mut registry, mut f) = Dataset::new().await;
    let head = f.state().through();
    let backup = back_up(&mut registry, &f, head, t()).await.unwrap();
    let hash = state_hash(&f);
    f.service.close().await.unwrap();
    // The device loses the registry; the destination survives.
    drop(registry);
    std::fs::remove_dir_all(&d.root).unwrap();

    let root = d.dir.path().join("new-registry");
    let mut registry = GenerationRegistry::create(&root, dataset()).unwrap();
    let staged = GenerationCoordinator::restore(
        &mut registry,
        None,
        &backup.archive,
        &recovery(),
        key(SECOND),
        key_id(SECOND),
    )
    .await
    .unwrap();
    let report = GenerationCoordinator::activate(&mut registry, staged).unwrap();
    assert_ne!(report.instance_id, source_instance());
    assert_eq!(report.through, backup.cutoff);
    let store = registry.open_active(key(SECOND)).await.unwrap();
    f.service = f.with_store(store, report.instance_id).await;
    assert_eq!(launch(&f.service).await, None);
    assert_eq!(state_hash(&f), hash);
    let empty = ProtectionRecordV1 {
        format: 1,
        dataset_id: dataset(),
        destination: None,
        backups: vec![],
        last_failure: None,
        last_restore_check: None,
        rollback: None,
        removed: vec![],
    };
    assert_eq!(registry.protection().unwrap(), empty);
    let degraded = [Degraded::NoDestination, Degraded::Overdue];
    judged(&registry, head, t(), BackupAction::Wait, &degraded);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_033_3_no_pruning() {
    let (d, mut registry, mut f) = Dataset::new().await;
    let mut backups = vec![];
    for (n, prior) in [(63_300, None), (63_301, Some(1))] {
        let now = t() + HOUR * backups.len() as u32;
        let head = f.state().through();
        backups.push(back_up(&mut registry, &f, head, now).await.unwrap());
        revise_policy(&mut f, n, prior).await;
    }
    let head = f.state().through();
    let third = back_up(&mut registry, &f, head, t() + 2 * HOUR).await;
    backups.push(third.unwrap());
    assert_eq!(d.files().len(), 3);
    assert_eq!(registry.protection().unwrap().backups, backups);
    let mut bytes = vec![];
    for backup in &backups {
        let report = verified(&backup.archive, &recovery()).await;
        assert_eq!(report.archive_digest, backup.archive_digest);
        bytes.push(std::fs::read(&backup.archive).unwrap());
    }

    let fourth = back_up(&mut registry, &f, head, t() + 3 * HOUR)
        .await
        .unwrap();
    assert_eq!(fourth.cutoff, backups[2].cutoff);
    assert_ne!(fourth.archive, backups[2].archive);
    assert_eq!(d.files().len(), 4);
    assert_eq!(registry.protection().unwrap().backups.len(), 4);
    for (backup, bytes) in backups.iter().zip(bytes) {
        assert_eq!(std::fs::read(&backup.archive).unwrap(), bytes);
    }
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_033_5_rollback_label() {
    let (d, mut registry, mut f) = Dataset::new().await;
    let h1 = f.state().through();
    let older = back_up(&mut registry, &f, h1, t()).await.unwrap();
    revise_policy(&mut f, 63_500, None).await;
    let h2 = f.state().through();
    let newer = back_up(&mut registry, &f, h2, t() + HOUR).await.unwrap();

    let staged = GenerationCoordinator::restore(
        &mut registry,
        Some(&f.service),
        &older.archive,
        &recovery(),
        key(SECOND),
        key_id(SECOND),
    )
    .await
    .unwrap();
    let restored = GenerationCoordinator::activate(&mut registry, staged).unwrap();
    registry = d.reopen(registry);
    let label = Some(RollbackV1 {
        instance_id: restored.instance_id,
        through: h1,
        newer: newer.clone(),
    });
    let now = t() + 2 * HOUR;
    let report = BackupPolicy::evaluate(&registry.protection_state(h1, true).unwrap(), now);
    assert_eq!(report.rollback, label);

    // A rotation keeps the instance, so the label stays.
    let store = registry.open_active(key(SECOND)).await.unwrap();
    f.service = f.with_store(store, restored.instance_id).await;
    let staged = GenerationCoordinator::rotate_data_key(
        &mut registry,
        &f.service,
        key(SECOND),
        key(THIRD),
        key_id(THIRD),
    )
    .await
    .unwrap();
    GenerationCoordinator::activate(&mut registry, staged).unwrap();
    registry = d.reopen(registry);
    let report = BackupPolicy::evaluate(&registry.protection_state(h1, true).unwrap(), now);
    assert_eq!(report.rollback, label);

    // A fresh registry that records both backups and restores the newer one,
    // and an empty one that restores the older one, label nothing.
    for (name, archive, recorded) in [
        ("fresh", &newer.archive, vec![older.clone(), newer.clone()]),
        ("empty", &older.archive, vec![]),
    ] {
        let mut fresh = GenerationRegistry::create(&d.dir.path().join(name), dataset()).unwrap();
        fresh
            .update_protection(|record| record.backups = recorded)
            .unwrap();
        let staged = GenerationCoordinator::restore(
            &mut fresh,
            None,
            archive,
            &recovery(),
            key(SECOND),
            key_id(SECOND),
        )
        .await
        .unwrap();
        let report = GenerationCoordinator::activate(&mut fresh, staged).unwrap();
        let state = fresh.protection_state(report.through, true).unwrap();
        assert_eq!(state.record.rollback, None);
        assert_eq!(BackupPolicy::evaluate(&state, now).rollback, None);
    }
}
