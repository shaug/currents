//! C13 full archives, written from synthetic encrypted stores.
#[path = "support/receipts.rs"]
mod receipts;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_cipher::{CipherProfileV1, DatasetKey, RecoveryKey};
use currents_storage::{
    ArchiveContainer, ArchiveFaults, ArchiveLimits, ArchiveManifestV1, EncryptedStore,
    HistoryAppend, ReplayReport,
};
use currents_types::{
    errors::{ErrorClass, SafeNextAction},
    ids::{CommitSeq, Count},
    schema::Schema,
};
use receipts::{command, receipt};
use refusal::refuses;
use sha2::{Digest as _, Sha256};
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
