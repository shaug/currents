//! C13 full archives, written from synthetic encrypted stores.
#[path = "support/receipts.rs"]
mod receipts;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_cipher::{CipherPool, CipherProfileV1, DatasetKey, RecoveryKey, open_archive_pool};
use currents_storage::{
    ArchiveContainer, ArchiveFaults, ArchiveLimits, ArchiveManifestV1, ArchiveSetV1,
    EncryptedStore, HistoryAppend, ReplayReport,
};
use currents_types::{
    errors::{ErrorClass, SafeNextAction},
    ids::{CommitSeq, Count, Digest},
    schema::Schema,
};
use receipts::{command, receipt};
use refusal::refuses;
use sha2::{Digest as _, Sha256};
use sqlx::{AssertSqlSafe, Connection, SqliteConnection};
use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
};

const SQLITE_HEADER: &[u8] = b"SQLite format 3\0";
const COMMITS: u64 = 3;
const EVIDENCE: usize = 12 * 1024;

fn key() -> RecoveryKey {
    RecoveryKey::new([0x29; 16], [0x52; 32])
}
async fn open(path: &Path) -> EncryptedStore {
    EncryptedStore::open(path, DatasetKey::new([0x61; 32]), CipherProfileV1)
        .await
        .unwrap()
}
/// A store whose every commit holds one receipt for `EVIDENCE` bytes of
/// synthetic evidence.
async fn seeded(path: &Path) -> EncryptedStore {
    let store = open(path).await;
    for n in 1..=COMMITS {
        let data: Vec<u8> = (0..EVIDENCE).map(|i| (i as u64 * n % 251) as u8).collect();
        let staged = store.stage(&data).await.unwrap();
        store
            .writer()
            .synthetic_append_records(HistoryAppend {
                prior_head: CommitSeq(n - 1),
                records: vec![receipt(u128::from(n), staged.digest(), EVIDENCE, true)],
                decisions: vec![],
                result: command(u128::from(n)),
                staged: vec![staged],
            })
            .await
            .unwrap();
    }
    store
}
/// The source's head and full audit, which an export must leave unchanged.
async fn state(store: &EncryptedStore) -> (CommitSeq, ReplayReport) {
    let history = store.history();
    (
        history.head().await.unwrap(),
        history.audit_report().await.unwrap(),
    )
}
fn partial(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_owned();
    name.push(".partial");
    name.into()
}
/// The names in `directory`, sorted.
fn entries(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}
fn encrypted(path: &Path) -> bool {
    let bytes = std::fs::read(path).unwrap();
    bytes.len() >= 16 && &bytes[..16] != SQLITE_HEADER
}
fn small_chunks() -> ArchiveLimits {
    ArchiveLimits {
        chunk_bytes: 4096,
        ..ArchiveLimits::default()
    }
}

#[tokio::test]
async fn cur_029_2() {
    if let Some(path) = std::env::var_os("CUR029_REOPEN_CHILD") {
        let mut source = ArchiveContainer::open_full(Path::new(&path), &key())
            .await
            .unwrap();
        let mut records = 0;
        while source.next_record().await.unwrap().is_some() {
            records += 1;
        }
        let manifest = serde_json::to_string(source.manifest()).unwrap();
        println!("CUR029_REOPENED {records} {manifest}");
        source.close().await;
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(&dir.path().join("source.db")).await;
    let (_, audit) = state(&store).await;
    let out = tempfile::tempdir().unwrap();
    let destination = out.path().join("full.archive");
    let report =
        ArchiveContainer::write_full(&store.history(), &destination, &key(), small_chunks())
            .await
            .unwrap();
    assert_eq!(entries(out.path()), ["full.archive.partial"]);
    ArchiveContainer::publish(&destination).unwrap();
    assert_eq!(entries(out.path()), ["full.archive"]);
    let bytes = std::fs::read(&destination).unwrap();
    assert!(encrypted(&destination));
    assert_eq!(report.encrypted_bytes, bytes.len() as u64);
    assert_eq!(
        report.archive_digest.0,
        <[u8; 32]>::from(Sha256::digest(&bytes))
    );
    assert_eq!(report.records, COMMITS);
    let manifest = &report.manifest;
    assert_eq!(manifest.cutoff, CommitSeq(COMMITS));
    assert_eq!(manifest.records.count, Count(COMMITS));
    assert_eq!(manifest.key_id.0, key().id());
    assert_eq!(
        (
            manifest.domain_hash,
            manifest.posting_hash,
            manifest.identity_map_hash
        ),
        (
            audit.domain_hash,
            audit.posting_hash,
            audit.identity_map_hash
        )
    );
    assert_eq!(
        (&manifest.native_head, manifest.native_leaf_hash),
        (&audit.native_head, audit.native_leaf_hash)
    );

    let again =
        ArchiveContainer::write_full(&store.history(), &destination, &key(), small_chunks()).await;
    refuses(again, "destination");
    assert_eq!(std::fs::read(&destination).unwrap(), bytes);
    assert_eq!(entries(out.path()), ["full.archive"]);
    store.close().await.unwrap();

    let isolated = tempfile::tempdir().unwrap();
    let copy = isolated.path().join("copy.archive");
    std::fs::copy(&destination, &copy).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "cur_029_2", "--nocapture"])
        .env("CUR029_REOPEN_CHILD", &copy)
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let line = stdout
        .lines()
        .find_map(|line| line.strip_prefix("CUR029_REOPENED "))
        .unwrap();
    let (records, reopened) = line.split_once(' ').unwrap();
    assert_eq!(records, COMMITS.to_string());
    let reopened: ArchiveManifestV1 = serde_json::from_str(reopened).unwrap();
    assert_eq!(&reopened, manifest);
}

fn paused() {
    println!("CUR029_PAUSED");
    std::io::stdout().flush().unwrap();
}
#[tokio::test]
async fn cur_029_4_kill() {
    if let Some(dir) = std::env::var_os("CUR029_KILL_CHILD") {
        let dir = PathBuf::from(dir);
        let store = open(&dir.join("source.db")).await;
        let faults = ArchiveFaults {
            pause_after_chunk: Some((1, paused)),
            ..ArchiveFaults::default()
        };
        let destination = dir.join("out").join("full.archive");
        let result = ArchiveContainer::write_full_with_faults(
            &store.history(),
            &destination,
            &key(),
            small_chunks(),
            faults,
        )
        .await;
        panic!("the paused export returned {result:?}");
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.db");
    let store = seeded(&source).await;
    let before = state(&store).await;
    store.close().await.unwrap();
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let destination = out.join("full.archive");

    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "cur_029_4_kill", "--nocapture"])
        .env("CUR029_KILL_CHILD", dir.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            if line.unwrap_or_default().contains("CUR029_PAUSED") {
                let _ = send.send(());
                return;
            }
        }
    });
    let paused = receive
        .recv_timeout(std::time::Duration::from_secs(20))
        .is_ok();
    child.kill().unwrap();
    child.wait().unwrap();
    reader.join().unwrap();
    assert!(paused, "the child never paused between chunks");

    assert_eq!(entries(&out), ["full.archive.partial"]);
    assert!(encrypted(&partial(&destination)));
    let store = open(&source).await;
    assert_eq!(state(&store).await, before);
    ArchiveContainer::write_full(&store.history(), &destination, &key(), small_chunks())
        .await
        .unwrap();
    assert_eq!(entries(&out), ["full.archive.partial"]);
    store.close().await.unwrap();
}

#[tokio::test]
async fn cur_029_4_disk_full() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(&dir.path().join("source.db")).await;
    let before = state(&store).await;
    let out = tempfile::tempdir().unwrap();
    let destination = out.path().join("full.archive");
    let faults = ArchiveFaults {
        max_page_count: Some(12),
        ..ArchiveFaults::default()
    };
    let full = ArchiveContainer::write_full_with_faults(
        &store.history(),
        &destination,
        &key(),
        small_chunks(),
        faults,
    )
    .await;
    let error = refuses(full, ErrorClass::StorageFailure);
    assert_eq!(error.next_action, SafeNextAction::RetrySameCommand);
    assert!(!destination.exists());
    for name in entries(out.path()) {
        assert_eq!(name, "full.archive.partial");
        assert!(encrypted(&partial(&destination)));
    }
    assert_eq!(state(&store).await, before);
    store.close().await.unwrap();
}

#[tokio::test]
async fn cur_029_4_space_shortage() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(&dir.path().join("source.db")).await;
    let before = state(&store).await;
    let out = tempfile::tempdir().unwrap();
    let faults = ArchiveFaults {
        free_bytes: Some(64 * 1024),
        ..ArchiveFaults::default()
    };
    let short = ArchiveContainer::write_full_with_faults(
        &store.history(),
        &out.path().join("full.archive"),
        &key(),
        ArchiveLimits::default(),
        faults,
    )
    .await;
    let error = refuses(short, ErrorClass::StorageFailure);
    assert_eq!(error.next_action, SafeNextAction::RetrySameCommand);
    assert!(entries(out.path()).is_empty());
    assert_eq!(state(&store).await, before);
    store.close().await.unwrap();
}

#[tokio::test]
async fn cur_029_limits() {
    let dir = tempfile::tempdir().unwrap();
    let store = seeded(&dir.path().join("source.db")).await;
    let out = tempfile::tempdir().unwrap();
    let destination = out.path().join("full.archive");
    let (history, key) = (store.history(), key());
    let write = |limits| ArchiveContainer::write_full(&history, &destination, &key, limits);
    let few = ArchiveLimits {
        records: COMMITS - 1,
        ..ArchiveLimits::default()
    };
    refuses(write(few).await, "records");
    let small = ArchiveLimits {
        encrypted_bytes: 16 * 1024,
        ..ArchiveLimits::default()
    };
    refuses(write(small).await, "encrypted_bytes");
    let wide = ArchiveLimits {
        chunk_bytes: 2 * 1_048_576,
        ..ArchiveLimits::default()
    };
    refuses(write(wide).await, "chunk_bytes");
    assert!(entries(out.path()).is_empty());
    let enough = ArchiveLimits {
        records: COMMITS,
        ..ArchiveLimits::default()
    };
    assert_eq!(write(enough).await.unwrap().records, COMMITS);
    store.close().await.unwrap();
}

/// The checked-in schema is the one `ArchiveManifestV1` generates.
#[test]
fn archive_manifest_schema() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../schemas/archive/v1/manifest.json"
    );
    let generated = serde_json::to_string_pretty(&ArchiveManifestV1::schema()).unwrap() + "\n";
    assert_eq!(std::fs::read_to_string(path).unwrap(), generated);
}

/// A small archive that `open_full` accepts, published as `valid.archive`.
async fn valid(dir: &Path) -> PathBuf {
    let store = seeded(&dir.join("source.db")).await;
    let destination = dir.join("valid.archive");
    ArchiveContainer::write_full(&store.history(), &destination, &key(), small_chunks())
        .await
        .unwrap();
    ArchiveContainer::publish(&destination).unwrap();
    store.close().await.unwrap();
    ArchiveContainer::open_full(&destination, &key())
        .await
        .unwrap()
        .close()
        .await;
    destination
}
/// A copy of `valid` named `name`, open for writing through the archive
/// write open.
async fn copy(valid: &Path, name: &str) -> (PathBuf, CipherPool) {
    let path = valid.with_file_name(name);
    std::fs::copy(valid, &path).unwrap();
    let pool = open_archive_pool(&path, &key(), CipherProfileV1, 1)
        .await
        .unwrap();
    (path, pool)
}
/// A copy of `valid` named `name` after `sql` runs on it.
async fn altered(valid: &Path, name: &str, sql: &'static str) -> PathBuf {
    let (path, pool) = copy(valid, name).await;
    sqlx::raw_sql(sql).execute(pool.pool()).await.unwrap();
    pool.close().await;
    path
}
/// A connection to `path` under the archive's secret and `page_size`, which
/// keys the file itself instead of using the archive opens.
async fn raw(path: &Path, page_size: u32) -> SqliteConnection {
    let mut connection = SqliteConnection::connect_with(&currents_cipher::connection_options(path))
        .await
        .unwrap();
    sqlx::raw_sql(AssertSqlSafe(format!(
        "PRAGMA key=\"x'{SECRET}'\"; PRAGMA cipher_page_size={page_size};"
    )))
    .execute(&mut connection)
    .await
    .unwrap();
    connection
}
const SECRET: &str = "5252525252525252525252525252525252525252525252525252525252525252";
/// Fails unless `open_full` refuses `path` as damaged stored data.
async fn rejected(path: &Path, key: &RecoveryKey) {
    let opened = ArchiveContainer::open_full(path, key)
        .await
        .map(|source| source.path().to_owned());
    let error = refuses(opened, ErrorClass::IntegrityFailure);
    assert_eq!(error.next_action, SafeNextAction::Recover);
}
/// Replaces the stored manifest with `change` applied to it.
async fn rewrite(pool: &CipherPool, change: impl FnOnce(&mut ArchiveManifestV1)) {
    let bytes: Vec<u8> = sqlx::query_scalar("SELECT canonical FROM archive_manifest")
        .fetch_one(pool.pool())
        .await
        .unwrap();
    let mut manifest: ArchiveManifestV1 = serde_json::from_slice(&bytes).unwrap();
    change(&mut manifest);
    sqlx::query("UPDATE archive_manifest SET canonical=?")
        .bind(serde_json_canonicalizer::to_vec(&manifest).unwrap())
        .execute(pool.pool())
        .await
        .unwrap();
}
/// Restates the manifest's blob set, chunk count and evidence total from
/// the rows, so the manifest agrees with an altered evidence table.
async fn restate(pool: &CipherPool) {
    let rows: Vec<(Vec<u8>, i64)> =
        sqlx::query_as("SELECT digest,byte_count FROM archive_blobs ORDER BY digest")
            .fetch_all(pool.pool())
            .await
            .unwrap();
    let mut hash = Sha256::new();
    hash.update(b"currents/archive/blobs/v1\0");
    for (digest, bytes) in &rows {
        let member = [digest.as_slice(), &(*bytes as u64).to_be_bytes()].concat();
        hash.update((member.len() as u64).to_be_bytes());
        hash.update(&member);
    }
    let chunks: i64 = sqlx::query_scalar("SELECT count(*) FROM archive_chunks")
        .fetch_one(pool.pool())
        .await
        .unwrap();
    rewrite(pool, |manifest| {
        manifest.blobs = ArchiveSetV1 {
            count: Count(rows.len() as u64),
            digest: Digest(hash.finalize().into()),
        };
        manifest.chunks = Count(chunks as u64);
        manifest.evidence_bytes = Count(rows.iter().map(|(_, n)| *n as u64).sum());
    })
    .await;
}

#[tokio::test]
async fn cur_029_3_key_and_profile() {
    let dir = tempfile::tempdir().unwrap();
    let valid = valid(dir.path()).await;
    rejected(&valid, &RecoveryKey::new([0x30; 16], [0x53; 32])).await;
    // The same records under the same secret, in 1,024-byte pages.
    let small = dir.path().join("small-pages.archive");
    let mut source = raw(&valid, 4096).await;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "ATTACH DATABASE '{}' AS small KEY \"x'{SECRET}'\"; PRAGMA small.cipher_page_size=1024; SELECT sqlcipher_export('small'); DETACH DATABASE small;",
        small.display()
    )))
    .execute(&mut source)
    .await
    .unwrap();
    source.close().await.unwrap();
    let mut exported = raw(&small, 1024).await;
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM archive_records")
        .fetch_one(&mut exported)
        .await
        .unwrap();
    assert_eq!(records, COMMITS as i64);
    exported.close().await.unwrap();
    rejected(&small, &key()).await;
}

#[tokio::test]
async fn cur_029_3_schema_objects() {
    let dir = tempfile::tempdir().unwrap();
    let valid = valid(dir.path()).await;
    let trigger = altered(
        &valid,
        "trigger.archive",
        "CREATE TRIGGER added AFTER INSERT ON archive_records BEGIN SELECT 1; END;",
    )
    .await;
    rejected(&trigger, &key()).await;
    let view = altered(
        &valid,
        "view.archive",
        "CREATE VIEW added AS SELECT seq FROM archive_records;",
    )
    .await;
    rejected(&view, &key()).await;
    // A virtual-table row needs no module until something reads the table.
    let virtual_table = valid.with_file_name("virtual.archive");
    std::fs::copy(&valid, &virtual_table).unwrap();
    let mut connection = raw(&virtual_table, 4096).await;
    sqlx::raw_sql("PRAGMA writable_schema=ON; INSERT INTO sqlite_schema(type,name,tbl_name,rootpage,sql) VALUES('table','added','added',0,'CREATE VIRTUAL TABLE added USING missing_module(x)'); PRAGMA writable_schema=OFF;")
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();
    rejected(&virtual_table, &key()).await;
}

#[tokio::test]
async fn cur_029_3_unexpected_schema() {
    let dir = tempfile::tempdir().unwrap();
    let valid = valid(dir.path()).await;
    for (name, sql) in [
        ("table.archive", "CREATE TABLE added (n INTEGER) STRICT;"),
        ("index.archive", "CREATE INDEX added ON archive_records(digest);"),
        ("column.archive", "ALTER TABLE archive_blobs ADD COLUMN added INTEGER;"),
        ("missing.archive", "DROP TABLE archive_chunks;"),
        (
            "type.archive",
            "CREATE TABLE changed (slot INTEGER PRIMARY KEY CHECK(slot=0), canonical ANY NOT NULL) STRICT;
             INSERT INTO changed SELECT slot,canonical FROM archive_manifest;
             DROP TABLE archive_manifest;
             ALTER TABLE changed RENAME TO archive_manifest;",
        ),
    ] {
        rejected(&altered(&valid, name, sql).await, &key()).await;
    }
}

#[tokio::test]
async fn cur_029_3_oversized_fields() {
    let dir = tempfile::tempdir().unwrap();
    let valid = valid(dir.path()).await;
    let manifest = altered(
        &valid,
        "manifest.archive",
        "PRAGMA ignore_check_constraints=ON; UPDATE archive_manifest SET canonical=zeroblob(65537);",
    )
    .await;
    rejected(&manifest, &key()).await;
    let record = altered(
        &valid,
        "record.archive",
        "PRAGMA ignore_check_constraints=ON; UPDATE archive_records SET canonical=zeroblob(67108865) WHERE seq=2;",
    )
    .await;
    rejected(&record, &key()).await;
    // One blob's first two chunks joined into one chunk of twice the
    // archive's chunk size, with every digest and count still in agreement.
    let (chunk, pool) = copy(&valid, "chunk.archive").await;
    let digest: Vec<u8> = sqlx::query_scalar("SELECT min(digest) FROM archive_blobs")
        .fetch_one(pool.pool())
        .await
        .unwrap();
    let parts: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT bytes FROM archive_chunks WHERE digest=? AND position<2 ORDER BY position",
    )
    .bind(&digest)
    .fetch_all(pool.pool())
    .await
    .unwrap();
    for sql in [
        "DELETE FROM archive_chunks WHERE digest=?1 AND position=1",
        "UPDATE archive_chunks SET position=position-1 WHERE digest=?1 AND position>1",
    ] {
        sqlx::query(sql)
            .bind(&digest)
            .execute(pool.pool())
            .await
            .unwrap();
    }
    sqlx::query("UPDATE archive_chunks SET bytes=? WHERE digest=? AND position=0")
        .bind(parts.concat())
        .bind(&digest)
        .execute(pool.pool())
        .await
        .unwrap();
    restate(&pool).await;
    pool.close().await;
    rejected(&chunk, &key()).await;
}

#[tokio::test]
async fn cur_029_3_relations() {
    let dir = tempfile::tempdir().unwrap();
    let valid = valid(dir.path()).await;
    for (name, sql) in [
        ("gap.archive", "DELETE FROM archive_records WHERE seq=2;"),
        (
            "missing-chunk.archive",
            "DELETE FROM archive_chunks WHERE position=1 AND digest=(SELECT min(digest) FROM archive_blobs);",
        ),
        // A fourth chunk that repeats the third past the blob's length.
        (
            "overlap.archive",
            "INSERT INTO archive_chunks SELECT digest,3,bytes FROM archive_chunks WHERE position=2 AND digest=(SELECT min(digest) FROM archive_blobs);",
        ),
    ] {
        rejected(&altered(&valid, name, sql).await, &key()).await;
    }
    // A manifest chunk count past any row count SQLite can hold.
    let (count, pool) = copy(&valid, "count.archive").await;
    rewrite(&pool, |manifest| manifest.chunks = Count(1 << 63)).await;
    pool.close().await;
    rejected(&count, &key()).await;
    // A record names a blob the archive no longer holds; the manifest
    // agrees with what remains.
    let (absent, pool) = copy(&valid, "absent.archive").await;
    sqlx::raw_sql(
        "DELETE FROM archive_chunks WHERE digest=(SELECT min(digest) FROM archive_blobs);
         DELETE FROM archive_blobs WHERE digest=(SELECT min(digest) FROM archive_blobs);",
    )
    .execute(pool.pool())
    .await
    .unwrap();
    restate(&pool).await;
    pool.close().await;
    rejected(&absent, &key()).await;
    // A blob with intact bytes that no record names.
    let (unnamed, pool) = copy(&valid, "unnamed.archive").await;
    let bytes = b"synthetic unnamed evidence";
    let digest = Sha256::digest(bytes).to_vec();
    sqlx::query("INSERT INTO archive_blobs(digest,byte_count) VALUES(?,?)")
        .bind(&digest)
        .bind(bytes.len() as i64)
        .execute(pool.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO archive_chunks(digest,position,bytes) VALUES(?,0,?)")
        .bind(&digest)
        .bind(bytes.as_slice())
        .execute(pool.pool())
        .await
        .unwrap();
    restate(&pool).await;
    pool.close().await;
    rejected(&unnamed, &key()).await;
}
