//! A store that cannot open in time reports a retryable failure, not damage.
use super::*;
use currents_types::{CommitSeq, ErrorClass, SafeNextAction};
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

    // Another connection holds an exclusive lock past the 2 s acquisition
    // deadline. It runs on its own thread: a timed-out opener waits on drop
    // for its native initializer, which waits for this lock.
    let (ready, locked) = std::sync::mpsc::channel();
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
            std::thread::sleep(Duration::from_secs(3));
            connection.execute("ROLLBACK").await.unwrap();
            drop(connection);
            pool.close().await;
        });
    });
    locked.recv_timeout(Duration::from_secs(10)).unwrap();
    let error = runtime()
        .block_on(EncryptedStore::open(&path, key(), CipherProfileV1))
        .err()
        .expect("the lock must outlast the acquisition deadline");
    assert_eq!(
        error,
        EngineError {
            class: ErrorClass::StorageFailure,
            affected_scope: vec![],
            next_action: SafeNextAction::RetrySameCommand,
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
            next_action: SafeNextAction::Recover,
        }
    );
}
