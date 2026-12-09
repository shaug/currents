//! CUR-029: `currents-verify` checks a full archive offline and rebuilds its
//! dataset. The public fixture key is not suitable for private data.
#[path = "../../currents-storage/tests/support/closure.rs"]
#[allow(dead_code)]
mod fixture;
use currents_accounting::{AccountingAdapter, ClosureControl};
use currents_cipher::{CipherProfileV1, DatasetKey, RecoveryKey, open_archive_pool};
use currents_service::{ArchiveCoordinator, ArchiveReport};
use currents_storage::{ArchiveLimits, EncryptedStore, HistoryAppend};
use currents_types::{
    ids::{CommandId, CommitSeq, Digest},
    records::AuthoritativeRecordV1,
    results::{CommandResultV1, CommandState, EffectsV1},
};
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// The verifier's fixed archive key: ID and secret.
const KEY_ID: [u8; 16] = [0x61; 16];
const SECRET: [u8; 32] = [0x61; 32];

/// A synthetic history of one metadata commit, exported to `archive.cur` with
/// the verifier's key.
struct Exported {
    dir: tempfile::TempDir,
    store: EncryptedStore,
    archive: PathBuf,
    report: ArchiveReport,
}
impl Exported {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = EncryptedStore::open(
            &dir.path().join("source.db"),
            DatasetKey::new([0x61; 32]),
            CipherProfileV1,
        )
        .await
        .unwrap();
        metadata(&store).await;
        let archive = dir.path().join("archive.cur");
        let report = export(&store, &archive, &RecoveryKey::new(KEY_ID, SECRET)).await;
        Self {
            dir,
            store,
            archive,
            report,
        }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    async fn close(self) {
        self.store.close().await.unwrap();
    }
}

async fn export(store: &EncryptedStore, archive: &Path, key: &RecoveryKey) -> ArchiveReport {
    ArchiveCoordinator::export_full(&store.history(), archive, key, ArchiveLimits::default())
        .await
        .unwrap()
}

/// Commits one metadata batch, as `crates/currents-storage/tests/replay.rs` does.
async fn metadata(store: &EncryptedStore) {
    let prefix = store.writer().audited_prefix().await.unwrap();
    let state = fixture::initial_state(prefix.native_head);
    let (batch, mut records) = fixture::metadata(&state);
    records.push(AuthoritativeRecordV1::FrozenAccountingManifest(
        AccountingAdapter::manifest(fixture::id(90000), &batch).unwrap(),
    ));
    store
        .writer()
        .synthetic_append(
            HistoryAppend {
                prior_head: CommitSeq(0),
                records,
                decisions: vec![],
                staged: vec![],
                result: CommandResultV1 {
                    command_id: fixture::id::<CommandId>(90001),
                    digest: Digest([1; 32]),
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
            },
            AccountingAdapter::prepare_closure(&batch).unwrap(),
            &ClosureControl::default(),
        )
        .await
        .unwrap();
}

fn verify(archive: &Path, destination: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_currents-verify"))
        .arg("--synthetic")
        .arg(archive)
        .arg(destination)
        .output()
        .unwrap()
}

/// Asserts that `output` is a failed run that printed only `line`.
fn fails(output: &Output, line: &str) {
    assert!(!output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        format!("currents-verify: {line}\n")
    );
}

/// Whether nothing, not even a dangling symlink, exists at `path`.
fn missing(path: &Path) -> bool {
    matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// Asserts that nothing exists at `destination` or beside it as its
/// `-wal` or `-shm` file.
fn absent(destination: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut path = destination.as_os_str().to_owned();
        path.push(suffix);
        let path = PathBuf::from(path);
        assert!(missing(&path), "{}", path.display());
    }
}

/// A digest as the success line writes it.
fn hex(digest: Digest) -> String {
    serde_json::to_value(digest)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

const READ: &str = "read: InvalidReference, next action CorrectInput";

/// An archive of `Exported`'s history, exported once on macOS arm64 and
/// committed, so every platform's CI verifies the same file. `cur_029_6`
/// writes a fresh export to the path in `CURRENTS_CUR029_ARCHIVE_OUTPUT` when
/// that variable is set.
const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/archive/v1/synthetic-full.cur"
);
/// The success line the verifier printed for `FIXTURE` on macOS arm64.
const FIXTURE_LINE: &str = "verified archive kind=Full records=1 cutoff=1 journal=c0aa835670e8af6e6d463365df93e9009000059a7a044fcc43eb041d5555fc8e domain=26596d2bbe9a7fe52bd8c6ff473be7bc3b9661a1412ad84a47846d3b4e68d176\n";

#[tokio::test]
async fn cur_029_6() {
    let exported = Exported::new().await;
    let archive = &exported.archive;
    let before = std::fs::read(archive).unwrap();
    if let Ok(path) = std::env::var("CURRENTS_CUR029_ARCHIVE_OUTPUT") {
        std::fs::write(path, &before).unwrap();
    }

    let missing = exported.path("missing.cur");
    let destination = exported.path("missing.db");
    fails(&verify(&missing, &destination), READ);
    absent(&destination);

    let foreign = exported.path("foreign.cur");
    export(
        &exported.store,
        &foreign,
        &RecoveryKey::new(KEY_ID, [0x62; 32]),
    )
    .await;
    let foreign_before = std::fs::read(&foreign).unwrap();
    let destination = exported.path("foreign.db");
    fails(
        &verify(&foreign, &destination),
        "decrypt: IntegrityFailure, next action Recover",
    );
    absent(&destination);
    assert_eq!(std::fs::read(&foreign).unwrap(), foreign_before);

    let altered = exported.path("altered.cur");
    std::fs::copy(archive, &altered).unwrap();
    let pool = open_archive_pool(
        &altered,
        &RecoveryKey::new(KEY_ID, SECRET),
        CipherProfileV1,
        1,
    )
    .await
    .unwrap();
    let changed = sqlx::query(
        "UPDATE archive_records SET canonical=CAST(canonical||x'20' AS BLOB) WHERE seq=1",
    )
    .execute(pool.pool())
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    pool.close().await;
    let altered_before = std::fs::read(&altered).unwrap();
    let destination = exported.path("altered.db");
    fails(
        &verify(&altered, &destination),
        "verify: IntegrityFailure, next action Recover",
    );
    absent(&destination);
    assert_eq!(std::fs::read(&altered).unwrap(), altered_before);

    let destination = exported.path("rebuilt.db");
    let output = verify(archive, &destination);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(stderr, "");
    let report = &exported.report;
    let (journal, domain) = (hex(report.journal_hash), hex(report.domain_hash));
    for digest in [&journal, &domain] {
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        format!(
            "verified archive kind=Full records={} cutoff={} journal={journal} domain={domain}\n",
            report.records, report.cutoff.0
        )
    );
    for debug in ["{", "Digest(", "ArchiveReport"] {
        assert!(!stdout.contains(debug), "{stdout}");
    }
    assert!(std::fs::metadata(&destination).unwrap().len() > 0);
    assert_eq!(std::fs::read(archive).unwrap(), before);
    exported.close().await;
}

#[tokio::test]
async fn cur_029_6_paths() {
    let exported = Exported::new().await;
    let archive = &exported.archive;
    let before = std::fs::read(archive).unwrap();
    let unchanged = |path: &Path, bytes: &[u8]| assert_eq!(std::fs::read(path).unwrap(), bytes);

    let existing = exported.path("existing.db");
    std::fs::write(&existing, b"existing").unwrap();
    fails(&verify(archive, &existing), READ);
    unchanged(&existing, b"existing");

    let linked = exported.path("linked.db");
    std::os::unix::fs::symlink(&existing, &linked).unwrap();
    fails(&verify(archive, &linked), READ);
    unchanged(&existing, b"existing");
    assert_eq!(std::fs::read_link(&linked).unwrap(), existing);

    let dangling = exported.path("dangling.db");
    let target = exported.path("target.db");
    std::os::unix::fs::symlink(&target, &dangling).unwrap();
    fails(&verify(archive, &dangling), READ);
    absent(&target);

    let fresh = exported.path("fresh.db");
    let wal = exported.path("fresh.db-wal");
    std::fs::write(&wal, b"stale").unwrap();
    fails(&verify(archive, &fresh), READ);
    unchanged(&wal, b"stale");
    assert!(missing(&fresh));

    fails(&verify(archive, archive), READ);

    let archive_link = exported.path("archive-link.cur");
    std::os::unix::fs::symlink(archive, &archive_link).unwrap();
    let destination = exported.path("from-link.db");
    fails(&verify(&archive_link, &destination), READ);
    absent(&destination);

    let bare = Command::new(env!("CARGO_BIN_EXE_currents-verify"))
        .output()
        .unwrap();
    fails(&bare, READ);

    unchanged(archive, &before);
    exported.close().await;
}

#[test]
fn cur_029_6_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive.cur");
    std::fs::copy(FIXTURE, &archive).unwrap();
    let output = verify(&archive, &dir.path().join("rebuilt.db"));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), FIXTURE_LINE);
}
