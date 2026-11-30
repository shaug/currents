//! The driver suite proves native joining. This independently proves the private
//! cipher boundary actually opts into it, using its real two-second deadline.
use super::*;
use sqlx::{Connection, Executor};
use std::{
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Instant,
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
}

#[test]
fn failed_open_waits_for_locked_initializer() {
    const CHILD: &str = "CURRENTS_CIPHER_SHUTDOWN_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::failed_open_waits_for_locked_initializer",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(
                    status.success(),
                    "private cipher shutdown regression failed"
                );
                return;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("private cipher native shutdown watchdog expired");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    let path = std::env::temp_dir().join(format!(
        "currents-cipher-shutdown-{}.db",
        std::process::id()
    ));
    let release_started = Arc::new(AtomicBool::new(false));
    let controller_path = path.clone();
    let controller_released = release_started.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let controller = thread::spawn(move || {
        runtime().block_on(async {
            let key = Arc::new(Mutex::new(Some(DatasetKey::new([19; 32]))));
            let mut conn = connection_options(&controller_path).connect().await.unwrap();
            initialize(&mut conn, &key, CipherProfileV1, false).await.unwrap();
            conn.execute("CREATE TABLE payload(value INTEGER); INSERT INTO payload VALUES(7); PRAGMA journal_mode=DELETE;")
                .await.unwrap();
            let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
                .fetch_one(&mut conn).await.unwrap();
            assert_eq!(journal, "delete");
            conn.execute("BEGIN EXCLUSIVE").await.unwrap();
            ready_tx.send(()).unwrap();
            // Independent native controller: the dropping Tokio thread may be blocked.
            thread::sleep(Duration::from_secs(3));
            controller_released.store(true, Ordering::Release);
            conn.execute("ROLLBACK").await.unwrap();
            conn.close().await.unwrap();
        });
    });
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let rt = runtime();
    rt.block_on(async {
        let result = open_pool(&path, DatasetKey::new([19; 32]), CipherProfileV1, 1).await;
        assert_eq!(
            result.err(),
            Some(CipherError::Unavailable),
            "fixture must exceed the real acquisition deadline"
        );
        assert!(
            release_started.load(Ordering::Acquire),
            "open_pool returned while native initialization was still locked"
        );
    });
    drop(rt);
    controller.join().unwrap();
    runtime().block_on(async {
        let pool = open_pool(&path, DatasetKey::new([19; 32]), CipherProfileV1, 1)
            .await
            .unwrap();
        let value: i64 = sqlx::query_scalar("SELECT value FROM payload")
            .fetch_one(pool.pool())
            .await
            .unwrap();
        assert_eq!(value, 7);
        pool.close().await;
    });
    std::fs::remove_file(path).unwrap();
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("currents-cipher-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    dir
}
fn key() -> DatasetKey {
    DatasetKey::new([19; 32])
}
fn wrong_key() -> DatasetKey {
    DatasetKey::new([70; 32])
}

/// Opens the file without a key, fails to read it and closes. Plain SQLite
/// still opens an existing WAL and checkpoints it if it closes last.
async fn rejected_unkeyed_open(path: &Path) {
    let mut unkeyed = connection_options(path).connect().await.unwrap();
    assert!(
        sqlx::query("SELECT count(*) FROM sqlite_schema")
            .fetch_all(&mut unkeyed)
            .await
            .is_err()
    );
    unkeyed.close().await.unwrap();
}

#[test]
fn close_leaves_nothing_for_a_rejected_open_to_write() {
    // Connections that return to a closing pool together also close together,
    // and each can miss SQLite's last-connection checkpoint.
    let dir = scratch("closed");
    for round in 0..10 {
        let path = dir.join(format!("closed-{round}.db"));
        runtime().block_on(async {
            let secured = open_pool(&path, key(), CipherProfileV1, 4).await.unwrap();
            let pool = secured.pool().clone();
            pool.execute("CREATE TABLE payload(value INTEGER); INSERT INTO payload VALUES(7);")
                .await
                .unwrap();
            let mut slots = Vec::new();
            for _ in 0..4 {
                slots.push(pool.acquire().await.unwrap());
            }
            drop(slots);
            secured.close().await;
        });
        let closed = std::fs::read(&path).unwrap();
        // A wrong-key open_pool retries until its 2 s deadline, so this uses
        // the keyless open, which would apply any frames the close left.
        runtime().block_on(rejected_unkeyed_open(&path));
        assert!(
            std::fs::read(&path).unwrap() == closed,
            "a rejected open changed a closed dataset"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rejected_key_does_not_apply_a_crash_wal() {
    const CHILD: &str = "CURRENTS_CIPHER_CRASH_WAL_DIR";
    if let Some(dir) = std::env::var_os(CHILD) {
        runtime().block_on(async {
            let path = Path::new(&dir).join("crash.db");
            let secured = open_pool(&path, key(), CipherProfileV1, 1).await.unwrap();
            secured
                .pool()
                .execute("CREATE TABLE payload(value INTEGER); INSERT INTO payload VALUES(7);")
                .await
                .unwrap();
            // Exit without closing, so the committed frames stay in the WAL.
            std::process::exit(0);
        });
    }
    let dir = scratch("crash");
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::rejected_key_does_not_apply_a_crash_wal"])
        .env(CHILD, &dir)
        .output()
        .unwrap()
        .status;
    assert!(status.success(), "crash fixture failed");
    let path = dir.join("crash.db");
    let wal = dir.join("crash.db-wal");
    let database = std::fs::read(&path).unwrap();
    let frames = std::fs::read(&wal).unwrap();
    assert!(!frames.is_empty(), "crash WAL not retained");
    runtime().block_on(async {
        assert_eq!(
            open_pool(&path, wrong_key(), CipherProfileV1, 1)
                .await
                .err(),
            Some(CipherError::Rejected)
        );
    });
    assert!(
        std::fs::read(&path).unwrap() == database,
        "a rejected key changed the database file"
    );
    assert!(
        std::fs::read(&wal).unwrap() == frames,
        "a rejected key changed the WAL"
    );
    runtime().block_on(async {
        let secured = open_pool(&path, key(), CipherProfileV1, 1).await.unwrap();
        let value: i64 = sqlx::query_scalar("SELECT value FROM payload")
            .fetch_one(secured.pool())
            .await
            .unwrap();
        assert_eq!(value, 7);
        secured.close().await;
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// The connection's worker updates its cached-statement count after it hands
/// back a statement's rows. A ping runs after that update, so the count read
/// next includes every earlier statement.
async fn cached(connection: &mut SqliteConnection) -> usize {
    connection.ping().await.unwrap();
    connection.cached_statements_size()
}

#[test]
fn pooled_connections_cache_statements() {
    let dir = scratch("cached");
    let path = dir.join("cached.db");
    runtime().block_on(async {
        let secured = open_pool(&path, key(), CipherProfileV1, 1).await.unwrap();
        let mut pooled = secured.pool().acquire().await.unwrap();
        let before = cached(&mut pooled).await;
        let _: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_schema WHERE type='table'")
            .fetch_one(&mut *pooled)
            .await
            .unwrap();
        assert_eq!(cached(&mut pooled).await, before + 1);
        drop(pooled);
        secured.close().await;
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_key_statement_is_never_cached() {
    let dir = scratch("uncached-key");
    let path = dir.join("uncached-key.db");
    runtime().block_on(async {
        let mut connection = connection_options(&path).connect().await.unwrap();
        apply_key(&mut connection, &Arc::new(Mutex::new(Some(key()))))
            .await
            .unwrap();
        assert_eq!(cached(&mut connection).await, 0);
        // The same connection caches the next statement, so the cache is on.
        let _: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_schema")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(cached(&mut connection).await, 1);
        connection.close().await.unwrap();
    });
    std::fs::remove_dir_all(dir).unwrap();
}
