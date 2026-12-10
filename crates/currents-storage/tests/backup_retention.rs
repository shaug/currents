//! CUR-033 backup protection: the registry's `PROTECTION` record of a
//! dataset's destination and verified backups, and the policy that judges
//! from it whether a backup is due and why protection is degraded, and the
//! generation directories a crash inside `prepare` leaves behind.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_cipher::DatasetKey;
use currents_storage::{
    BackupAction, BackupFailureV1, BackupPolicy, BackupRecordV1, Degraded, DestinationState,
    GenerationId, GenerationMarkerV1, GenerationRegistry, KeyId, ProtectionRecordV1,
    ProtectionReport, ProtectionState, RestoreCheckV1, RollbackV1,
};
use currents_types::{
    errors::ErrorClass,
    ids::{CommitSeq, DatasetId, Digest, InstanceId},
    time::OffsetDateTime,
};
use refusal::refuses;
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    time::Duration,
};

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const SECOND: Duration = Duration::from_secs(1);

fn dataset() -> DatasetId {
    DatasetId::new(uuid::Uuid::from_u128(0x0330_0001)).unwrap()
}
fn instance() -> InstanceId {
    InstanceId::new(uuid::Uuid::from_u128(0x0330_0002)).unwrap()
}
fn other_instance() -> InstanceId {
    InstanceId::new(uuid::Uuid::from_u128(0x0330_0003)).unwrap()
}
/// T, the completion time of the active instance's newest backup.
fn t() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_900_000_000).unwrap()
}
/// The active generation of every policy state here.
fn marker() -> GenerationMarkerV1 {
    serde_json::from_value(serde_json::json!({
        "format": 1,
        "dataset_id": dataset(),
        "generation": uuid::Uuid::from_u128(0x0330_0004),
        "key_id": "a1".repeat(16),
        "instance_id": instance(),
    }))
    .unwrap()
}
fn backup(instance: InstanceId, cutoff: u64, completed_at: OffsetDateTime) -> BackupRecordV1 {
    BackupRecordV1 {
        generation: marker().generation,
        instance_id: instance,
        cutoff: CommitSeq(cutoff),
        completed_at,
        archive: PathBuf::from(format!("/synthetic/backups/{cutoff}.cur")),
        archive_digest: Digest([0xb1; 32]),
        journal_hash: Digest([0xb2; 32]),
        recovery_key_id: KeyId([0xb3; 16]),
    }
}
fn empty_record() -> ProtectionRecordV1 {
    ProtectionRecordV1 {
        format: 1,
        dataset_id: dataset(),
        destination: None,
        backups: vec![],
        last_failure: None,
        last_restore_check: None,
        rollback: None,
        removed: vec![],
    }
}
/// The active instance's newest backup, at cutoff 40 completed at T, with
/// an older one of the active instance and a newer one of another.
fn record() -> ProtectionRecordV1 {
    ProtectionRecordV1 {
        destination: Some(PathBuf::from("/synthetic/backups")),
        backups: vec![
            backup(instance(), 30, t() - 2 * DAY),
            backup(instance(), 40, t()),
            backup(other_instance(), 50, t() + HOUR),
        ],
        ..empty_record()
    }
}
fn state(
    record: ProtectionRecordV1,
    head: u64,
    destination: DestinationState,
    recovery_key_stored: bool,
) -> ProtectionState {
    ProtectionState {
        head: CommitSeq(head),
        active: marker(),
        record,
        destination,
        recovery_key_stored,
    }
}
/// Evaluates `state` at `now` and checks its action and degraded reasons.
#[track_caller]
fn judged(
    state: &ProtectionState,
    now: OffsetDateTime,
    action: BackupAction,
    degraded: &[Degraded],
) -> ProtectionReport {
    let report = BackupPolicy::evaluate(state, now);
    assert_eq!((report.action, &report.degraded[..]), (action, degraded));
    report
}

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}
fn reopen(dir: &Path) -> GenerationRegistry {
    GenerationRegistry::open(dir, dataset()).unwrap()
}
/// Makes `registry`'s first generation, with no commits, the active one.
async fn activate(registry: &mut GenerationRegistry) -> GenerationMarkerV1 {
    let (staged, store) = registry
        .prepare(DatasetKey::new([0xa1; 32]), KeyId([0xa1; 16]), instance())
        .await
        .unwrap();
    store.close().await.unwrap();
    registry.activate(staged).unwrap()
}

/// A dataset at head 40 with a destination on another device and a stored
/// recovery key.
fn unchanged(record: ProtectionRecordV1) -> ProtectionState {
    state(record, 40, DestinationState::OtherDevice, true)
}

#[test]
fn cur_033_1_due() {
    use BackupAction::{AskForRecoveryKey, BackUp, Wait};
    use Degraded::{Overdue, RecoveryKeyNeeded};
    let key = |head| state(record(), head, DestinationState::OtherDevice, true);
    let report = judged(&key(40), t() + 30 * DAY, Wait, &[]);
    assert_eq!(report.current, Some(backup(instance(), 40, t())));
    judged(&key(41), t() + DAY - SECOND, Wait, &[]);
    judged(&key(41), t() + DAY, BackUp, &[Overdue]);
    judged(&key(41), t() - SECOND, BackUp, &[Overdue]);

    let foreign = unchanged(ProtectionRecordV1 {
        backups: vec![backup(other_instance(), 40, t())],
        ..record()
    });
    let report = judged(&foreign, t(), BackUp, &[Overdue]);
    assert_eq!(report.current, None);

    let no_key = |head| state(record(), head, DestinationState::OtherDevice, false);
    let due = [Overdue, RecoveryKeyNeeded];
    judged(&no_key(41), t() + DAY, AskForRecoveryKey, &due);
    judged(&no_key(40), t() + 30 * DAY, Wait, &[]);
}

#[test]
fn cur_033_1_degraded() {
    use BackupAction::Wait;
    use Degraded::*;
    let recent = t() + HOUR;
    for (destination, reason) in [
        (DestinationState::Unset, NoDestination),
        (DestinationState::Unavailable, DestinationUnavailable),
        (DestinationState::SameDevice, SameDevice),
    ] {
        judged(
            &state(record(), 40, destination, true),
            recent,
            Wait,
            &[reason],
        );
    }
    let unset = state(record(), 41, DestinationState::Unset, true);
    judged(&unset, t() + DAY, Wait, &[NoDestination, Overdue]);

    let failed = |at| {
        unchanged(ProtectionRecordV1 {
            last_failure: Some(BackupFailureV1 {
                at,
                class: ErrorClass::StorageFailure,
            }),
            ..record()
        })
    };
    let later = failed(t() + SECOND);
    let report = judged(&later, recent, Wait, &[BackupFailed]);
    assert_eq!(report.last_failure, later.record.last_failure);
    judged(&failed(t() - SECOND), recent, Wait, &[]);

    let rollback = |instance| {
        unchanged(ProtectionRecordV1 {
            last_restore_check: Some(RestoreCheckV1 {
                at: t(),
                archive_digest: Digest([0xb1; 32]),
            }),
            rollback: Some(RollbackV1 {
                instance_id: instance,
                through: CommitSeq(35),
                newer: backup(other_instance(), 50, t() + HOUR),
            }),
            ..record()
        })
    };
    let active = rollback(instance());
    let report = judged(&active, recent, Wait, &[]);
    assert_eq!(report.rollback, active.record.rollback);
    assert_eq!(report.last_restore_check, active.record.last_restore_check);
    let other = rollback(other_instance());
    assert_eq!(BackupPolicy::evaluate(&other, recent).rollback, None);
}

#[tokio::test]
async fn cur_033_1_record() {
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    let protection = dir.join("PROTECTION");
    let mut registry = GenerationRegistry::create(&dir, dataset()).unwrap();
    assert!(!protection.exists());
    assert_eq!(registry.protection().unwrap(), empty_record());

    let destination = root.path().join("backups");
    std::fs::create_dir(&destination).unwrap();
    registry.set_backup_destination(&destination).unwrap();
    let marker = activate(&mut registry).await;
    let recorded = BackupRecordV1 {
        generation: marker.generation,
        ..backup(instance(), 0, t())
    };
    let written = registry
        .update_protection(|record| record.backups.push(recorded.clone()))
        .unwrap();
    assert_eq!(
        written,
        ProtectionRecordV1 {
            destination: Some(destination.clone()),
            backups: vec![recorded],
            ..empty_record()
        }
    );
    drop(registry);
    assert_eq!(reopen(&dir).protection().unwrap(), written);
    assert_eq!(mode(&protection), 0o600);
    assert!(!dir.join("PROTECTION.next").exists());

    let copy = root.path().join("copy");
    std::fs::rename(&protection, &copy).unwrap();
    symlink(&copy, &protection).unwrap();
    refuses(GenerationRegistry::open(&dir, dataset()), "dir");
    std::fs::remove_file(&protection).unwrap();
    std::fs::rename(&copy, &protection).unwrap();

    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&protection).unwrap()).unwrap();
    let other = DatasetId::new(uuid::Uuid::from_u128(0x0330_0005)).unwrap();
    for (field, value, class) in [
        (
            "dataset_id",
            serde_json::json!(other),
            ErrorClass::Unauthorized,
        ),
        (
            "format",
            serde_json::json!(2),
            ErrorClass::UnsupportedVersion,
        ),
    ] {
        let original = std::mem::replace(&mut stored[field], value);
        std::fs::write(&protection, serde_json::to_vec(&stored).unwrap()).unwrap();
        refuses(reopen(&dir).protection(), class);
        stored[field] = original;
    }
    std::fs::write(&protection, b"").unwrap();
    refuses(reopen(&dir).protection(), ErrorClass::IntegrityFailure);
}

#[tokio::test]
async fn cur_033_1_destination() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    let mut registry = GenerationRegistry::create(&dir, dataset()).unwrap();
    refuses(registry.protection_state(CommitSeq(0), true), "registry");

    let destination = root.path().join("backups");
    std::fs::create_dir(&destination).unwrap();
    registry.set_backup_destination(&destination).unwrap();
    let file = root.path().join("file");
    std::fs::write(&file, b"synthetic").unwrap();
    let link = root.path().join("link");
    symlink(&destination, &link).unwrap();
    let inside = dir.join("backups");
    std::fs::create_dir(&inside).unwrap();
    let link_slash = PathBuf::from(format!("{}/", link.display()));
    for refused in [
        Path::new("relative/backups"),
        &root.path().join("missing"),
        &file,
        &link,
        &link_slash,
        &link.join("."),
        &destination.join(".."),
        &inside,
        &dir,
    ] {
        refuses(registry.set_backup_destination(refused), "destination");
        assert_eq!(
            registry.protection().unwrap().destination.as_ref(),
            Some(&destination),
            "{refused:?}"
        );
    }
    registry
        .set_backup_destination(&destination.join("."))
        .unwrap();
    let recorded = registry.protection().unwrap().destination;
    assert_eq!(recorded, Some(destination.clone()));

    let marker = activate(&mut registry).await;
    let state = registry.protection_state(CommitSeq(7), false).unwrap();
    assert_eq!(
        (state.head, &state.active, state.recovery_key_stored),
        (CommitSeq(7), &marker, false)
    );
    assert_eq!(state.destination, DestinationState::SameDevice);
    std::fs::remove_dir(&destination).unwrap();
    let state = registry.protection_state(CommitSeq(7), true).unwrap();
    assert_eq!(state.destination, DestinationState::Unavailable);
    registry
        .update_protection(|record| record.destination = None)
        .unwrap();
    let state = registry.protection_state(CommitSeq(7), true).unwrap();
    assert_eq!(state.destination, DestinationState::Unset);
}

#[tokio::test]
async fn cur_033_6_orphans() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    let mut registry = GenerationRegistry::create(&dir, dataset()).unwrap();
    let g1 = activate(&mut registry).await.generation;
    let generation = |n: u128| -> GenerationId {
        serde_json::from_value(serde_json::json!(uuid::Uuid::from_u128(n))).unwrap()
    };
    let path = |id: GenerationId| dir.join("generations").join(id.to_string());
    // A holds an empty `GENERATION` file and B holds none.
    let (a, b) = (generation(0x0330_0010), generation(0x0330_0011));
    for id in [b, a] {
        std::fs::create_dir(path(id)).unwrap();
    }
    std::fs::write(path(a).join("GENERATION"), b"").unwrap();
    let retained = registry.retained().unwrap();
    let listed: Vec<_> = retained.iter().map(|r| r.marker.generation).collect();
    assert_eq!(listed, [g1]);
    assert_eq!(registry.orphans().unwrap(), [a, b]);

    registry.remove_orphan(a).unwrap();
    assert!(!path(a).exists());
    assert_eq!(registry.orphans().unwrap(), [b]);

    let (staged, store) = registry
        .prepare(DatasetKey::new([0xa2; 32]), KeyId([0xa2; 16]), instance())
        .await
        .unwrap();
    store.close().await.unwrap();
    let prepared = staged.marker().generation;
    for refused in [g1, prepared, a] {
        let error = refuses(registry.remove_orphan(refused), "generation");
        assert_eq!(error.class, ErrorClass::InvalidReference);
    }
    assert!(path(g1).exists() && path(prepared).exists());

    let broken = generation(0x0330_0012);
    std::fs::create_dir(path(broken)).unwrap();
    std::fs::write(path(broken).join("GENERATION"), b"{").unwrap();
    refuses(registry.retained(), ErrorClass::IntegrityFailure);
}
