//! A store that is busy reports a retryable failure, not damage, whether it is
//! opening or already open.
use super::*;
use currents_types::{
    errors::{ErrorClass, SafeNextAction},
    ids::{CommandId, CommitSeq, Digest},
    results::{AccountingIntent, CommandResultV1, CommandState, EffectsV1, NoEffectV1},
};
use sqlx::Executor;
use std::time::Duration;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
}
fn key() -> DatasetKey {
    DatasetKey::new([0x24; 32])
}

/// The one dataset path whose creation reports a timeout after the native
/// schema is written. Other tests in this process open other paths.
static TIME_OUT_CREATING: std::sync::Mutex<Option<std::path::PathBuf>> =
    std::sync::Mutex::new(None);
pub(super) fn creation_times_out(path: &Path) -> bool {
    let mut armed = TIME_OUT_CREATING.lock().unwrap();
    if armed.as_deref() == Some(path) {
        *armed = None;
        true
    } else {
        false
    }
}

/// The one dataset path whose creation finds the disk full before the
/// native ledger is written.
static FILL_DISK_CREATING: std::sync::Mutex<Option<std::path::PathBuf>> =
    std::sync::Mutex::new(None);
pub(super) fn creation_fills_disk(path: &Path) -> bool {
    let mut armed = FILL_DISK_CREATING.lock().unwrap();
    if armed.as_deref() == Some(path) {
        *armed = None;
        true
    } else {
        false
    }
}

/// A full disk while the native ledger is created is not the owner's input
/// to correct. The file holds part of a schema, so it must be recreated.
#[test]
fn a_full_disk_while_creating_asks_for_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full.db");
    *FILL_DISK_CREATING.lock().unwrap() = Some(path.clone());
    let error = runtime()
        .block_on(EncryptedStore::open(&path, key(), CipherProfileV1))
        .err()
        .expect("a full disk must fail the open");
    assert_eq!(
        error,
        EngineError {
            class: ErrorClass::StorageFailure,
            affected_scope: vec![],
            field: None,
            next_action: SafeNextAction::Recover,
            detail: None,
        }
    );
}

#[test]
fn locked_open_is_retryable_and_wrong_key_is_damage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locked.db");
    runtime().block_on(async {
        let store = EncryptedStore::open(&path, key(), CipherProfileV1)
            .await
            .unwrap();
        store.close().await.unwrap();
    });

    // Another connection holds an exclusive lock from the moment the opener
    // starts for twice the 2 s acquisition deadline. It runs on its own
    // thread: a timed-out opener waits on drop for its native initializer,
    // which waits for this lock.
    let (ready, locked) = std::sync::mpsc::channel();
    let (start, started) = std::sync::mpsc::channel();
    let holder_path = path.clone();
    let holder = std::thread::spawn(move || {
        runtime().block_on(async {
            let pool = open_pool(&holder_path, key(), CipherProfileV1, 1)
                .await
                .unwrap();
            let mut connection = pool.pool().acquire().await.unwrap();
            connection
                .execute("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE;")
                .await
                .unwrap();
            ready.send(()).unwrap();
            started.recv().unwrap();
            std::thread::sleep(Duration::from_secs(4));
            connection.execute("ROLLBACK").await.unwrap();
            drop(connection);
            pool.close().await;
        });
    });
    locked.recv_timeout(Duration::from_secs(10)).unwrap();
    let opener = runtime();
    start.send(()).unwrap();
    let error = opener
        .block_on(EncryptedStore::open(&path, key(), CipherProfileV1))
        .err()
        .expect("the lock must outlast the acquisition deadline");
    assert_eq!(
        error,
        EngineError {
            class: ErrorClass::StorageFailure,
            affected_scope: vec![],
            field: None,
            next_action: SafeNextAction::RetrySameCommand,
            detail: None,
        }
    );
    holder.join().unwrap();

    // The retry succeeds once the lock is gone.
    runtime().block_on(async {
        let store = EncryptedStore::open(&path, key(), CipherProfileV1)
            .await
            .unwrap();
        store.close().await.unwrap();
    });

    // A wrong key also ends in a pool timeout, and it stays damage.
    let error = runtime()
        .block_on(EncryptedStore::open(
            &path,
            DatasetKey::new([0x25; 32]),
            CipherProfileV1,
        ))
        .err()
        .expect("a wrong key must not open the store");
    assert_eq!(error.class, ErrorClass::IntegrityFailure);
}

#[test]
fn a_rejected_later_connection_stays_damage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("damaged.db");
    runtime().block_on(async {
        let store = EncryptedStore::open(&path, key(), CipherProfileV1)
            .await
            .unwrap();
        // Move every page into the file, then damage page 1 there. Open
        // connections keep working; a new one fails its checks.
        let pool = store.pool.pool().clone();
        let mut first = pool.acquire().await.unwrap();
        let (busy, _, _): (i64, i64, i64) = sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
            .fetch_one(&mut *first)
            .await
            .unwrap();
        assert_eq!(busy, 0, "page 1 must be in the file, not in the WAL");
        let mut bytes = std::fs::read(&path).unwrap();
        for byte in &mut bytes[64..128] {
            *byte ^= 0xff;
        }
        std::fs::write(&path, bytes).unwrap();
        // Hold every connection, then close one. The pool then has room,
        // so each later read must open a new connection, whatever size the
        // pool reached while the store opened.
        let mut held = vec![first];
        while held.len() < pool.size() as usize {
            held.push(pool.acquire().await.unwrap());
        }
        held.pop().unwrap().close().await.unwrap();
        let error = store
            .history()
            .stream_prefix(CommitSeq(0))
            .await
            .err()
            .expect("a damaged file must not be read");
        assert_eq!(error.class, ErrorClass::IntegrityFailure);
        // The audit's schema read meets the same rejection.
        let error = store
            .history()
            .audit_report()
            .await
            .expect_err("a damaged file must not be audited");
        assert_eq!(error.class, ErrorClass::IntegrityFailure);
        // So do a command lookup and staging: their timeout is damage too.
        let error = store
            .writer()
            .command_record(CommandId::new(uuid::Uuid::from_u128(1)).unwrap())
            .await
            .expect_err("a damaged file must not be read");
        assert_eq!(error.class, ErrorClass::IntegrityFailure);
        let error = store
            .stage(b"synthetic")
            .await
            .err()
            .expect("a damaged file must not stage");
        assert_eq!(error.class, ErrorClass::IntegrityFailure);
        drop(held);
        store.close().await.unwrap();
    });
}

#[test]
fn a_timeout_while_creating_asks_for_recovery_not_retry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("created.db");
    *TIME_OUT_CREATING.lock().unwrap() = Some(path.clone());
    let error = runtime()
        .block_on(EncryptedStore::open(&path, key(), CipherProfileV1))
        .err()
        .expect("the injected timeout must fail the open");
    assert_eq!(
        error,
        EngineError {
            class: ErrorClass::StorageFailure,
            affected_scope: vec![],
            field: None,
            next_action: SafeNextAction::Recover,
            detail: None,
        }
    );
}

/// Hold every connection of the store's pool past the 2 s acquisition
/// deadline. A command lookup and staging then time out on the pool, which is
/// retryable, and both work once the connections are back.
#[test]
fn a_full_pool_is_retryable_not_damage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full.db");
    runtime().block_on(async {
        let store = EncryptedStore::open(&path, key(), CipherProfileV1)
            .await
            .unwrap();
        let pool = store.pool.pool().clone();
        let mut held = vec![];
        while held.len() < pool.options().get_max_connections() as usize {
            held.push(pool.acquire().await.unwrap());
        }
        let command = CommandId::new(uuid::Uuid::from_u128(1)).unwrap();
        assert_eq!(
            store.writer().command_record(command).await.err(),
            Some(EngineError::unavailable())
        );
        assert_eq!(
            store.stage(b"synthetic").await.err(),
            Some(EngineError::unavailable())
        );
        drop(held);
        assert_eq!(store.writer().command_record(command).await.unwrap(), None);
        store.stage(b"synthetic").await.unwrap();
        store.close().await.unwrap();
    });
}

/// One connection holds the write lock while the others wait for it only
/// 50 ms, so a write meets `SQLITE_BUSY`. Staging, an append and the audited
/// prefix report that as retryable, and all three work once the lock is gone.
#[test]
fn a_held_write_lock_is_retryable_not_damage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locked.db");
    runtime().block_on(async {
        let store = EncryptedStore::open(&path, key(), CipherProfileV1)
            .await
            .unwrap();
        // Freeze the append before the lock is held, so its own start meets it.
        let intent = AccountingIntent::NoEffect(NoEffectV1 {
            reason: "synthetic".into(),
        });
        let (append, closure) = store
            .writer()
            .synthetic_frozen(empty_append(), &intent)
            .await
            .unwrap();
        let pool = store.pool.pool().clone();
        let mut held = vec![];
        while held.len() < pool.options().get_max_connections() as usize {
            let mut connection = pool.acquire().await.unwrap();
            connection.execute("PRAGMA busy_timeout=50").await.unwrap();
            held.push(connection);
        }
        let mut writer = held.pop().unwrap();
        drop(held);
        writer.execute("BEGIN IMMEDIATE").await.unwrap();

        let busy = EngineError::unavailable();
        assert_eq!(store.stage(b"synthetic").await.err(), Some(busy.clone()));
        assert_eq!(
            store.writer().audited_prefix().await.err(),
            Some(busy.clone())
        );
        match store
            .writer()
            .append_closure(append, closure, &Default::default(), |_| Ok(()))
            .await
        {
            Err(crate::CommitFailure::DefinitelyRolledBack(error)) => assert_eq!(error, busy),
            Err(crate::CommitFailure::OutcomeUnknown(_)) => panic!("a busy begin never applies"),
            Ok(_) => panic!("the write lock is held"),
        }

        writer.execute("ROLLBACK").await.unwrap();
        drop(writer);
        store.stage(b"synthetic").await.unwrap();
        assert_eq!(
            store.writer().audited_prefix().await.unwrap().through,
            CommitSeq(0)
        );
        store.close().await.unwrap();
    });
}

/// A history append with no records of its own, so only storage can fail it.
fn empty_append() -> crate::HistoryAppend {
    crate::HistoryAppend {
        prior_head: CommitSeq(0),
        records: vec![],
        decisions: vec![],
        result: CommandResultV1 {
            command_id: CommandId::new(uuid::Uuid::from_u128(2)).unwrap(),
            digest: Digest([2; 32]),
            state: CommandState::Committed,
            commit: None,
            effects: EffectsV1 {
                records: vec![],
                accounts: vec![],
                amounts: vec![],
                invalidations: vec![],
            },
            health: vec![],
            rule_runs: vec![],
        },
        staged: vec![],
    }
}
