//! CUR-029 and CUR-039: `currents-verify` checks an owner's full archive
//! offline with the recovery key typed on standard input. Every key here is
//! synthetic.
#[path = "../../currents-storage/tests/support/closure.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_accounting::{AccountingAdapter, ClosureControl};
use currents_cipher::{CipherProfileV1, DatasetKey, RecoveryKey, open_archive_pool};
use currents_service::{ArchiveCoordinator, ArchiveReport};
use currents_storage::{ArchiveContainer, ArchiveLimits, EncryptedStore, HistoryAppend};
use currents_types::{
    errors::ErrorClass,
    ids::{CommandId, CommitSeq, Digest},
    records::AuthoritativeRecordV1,
    results::{CommandResultV1, CommandState, EffectsV1},
};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

/// The public fixture key's ID and secret, which `FIXTURE` is exported under.
const KEY_ID: [u8; 16] = [0x61; 16];
const SECRET: [u8; 32] = [0x61; 32];

/// A random synthetic key ID.
fn random_id() -> [u8; 16] {
    *uuid::Uuid::new_v4().as_bytes()
}
/// A random synthetic secret.
fn random_secret() -> [u8; 32] {
    let mut secret = [0; 32];
    secret[..16].copy_from_slice(&random_id());
    secret[16..].copy_from_slice(&random_id());
    secret
}

/// A synthetic history of one metadata commit, exported to `archive.cur`
/// under `id` and `secret`.
struct Exported {
    dir: tempfile::TempDir,
    store: EncryptedStore,
    archive: PathBuf,
    report: ArchiveReport,
}
impl Exported {
    async fn new(id: [u8; 16], secret: [u8; 32]) -> Self {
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
        let report = export(&store, &archive, &RecoveryKey::new(id, secret)).await;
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

/// Runs the verifier with `args` and writes `typed` and a newline to its
/// standard input. Returns its output and process ID.
fn run<A: AsRef<OsStr>>(args: &[A], typed: &str) -> (Output, u32) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_currents-verify"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut stdin = child.stdin.take().unwrap();
    // A verifier that refuses its arguments exits before it reads the key.
    let _ = writeln!(stdin, "{typed}");
    drop(stdin);
    (child.wait_with_output().unwrap(), pid)
}
fn verify(archive: &Path, typed: &str) -> Output {
    run(&[archive], typed).0
}

/// The 64 lowercase hex digits of `secret`.
fn digits(secret: [u8; 32]) -> String {
    secret.iter().map(|b| format!("{b:02x}")).collect()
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

/// The names in `dir`.
fn names(dir: &Path) -> BTreeSet<std::ffi::OsString> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect()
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
const KEY: &str = "key: InvalidReference, next action CorrectInput";
const WRONG_KEY: &str = "decrypt: IntegrityFailure, next action Recover";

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
    let exported = Exported::new(KEY_ID, SECRET).await;
    let archive = &exported.archive;
    let typed = digits(SECRET);
    let before = std::fs::read(archive).unwrap();
    if let Ok(path) = std::env::var("CURRENTS_CUR029_ARCHIVE_OUTPUT") {
        std::fs::write(path, &before).unwrap();
    }

    fails(&verify(&exported.path("missing.cur"), &typed), READ);

    let foreign = exported.path("foreign.cur");
    export(
        &exported.store,
        &foreign,
        &RecoveryKey::new(KEY_ID, [0x62; 32]),
    )
    .await;
    let foreign_before = std::fs::read(&foreign).unwrap();
    fails(&verify(&foreign, &typed), WRONG_KEY);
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
    fails(
        &verify(&altered, &typed),
        "verify: IntegrityFailure, next action Recover",
    );
    assert_eq!(std::fs::read(&altered).unwrap(), altered_before);

    let output = verify(archive, &typed);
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
    assert_eq!(std::fs::read(archive).unwrap(), before);
    exported.close().await;
}

#[tokio::test]
async fn cur_029_6_paths() {
    let exported = Exported::new(KEY_ID, SECRET).await;
    let archive = &exported.archive;
    let typed = digits(SECRET);
    let before = std::fs::read(archive).unwrap();

    let archive_link = exported.path("archive-link.cur");
    std::os::unix::fs::symlink(archive, &archive_link).unwrap();
    fails(&verify(&archive_link, &typed), READ);
    assert_eq!(std::fs::read_link(&archive_link).unwrap(), *archive);

    fails(&verify(exported.dir.path(), &typed), READ);

    let (bare, _) = run::<&str>(&[], &typed);
    fails(&bare, READ);

    assert_eq!(std::fs::read(archive).unwrap(), before);
    exported.close().await;
}

/// The owner's archive under a random secret and key ID, verified with the
/// secret's digits typed in groups of four.
#[tokio::test]
async fn cur_039_2() {
    let secret = random_secret();
    let exported = Exported::new(random_id(), secret).await;
    let archive = &exported.archive;
    let typed = digits(secret);
    let grouped = typed
        .to_uppercase()
        .as_bytes()
        .chunks(4)
        .map(|group| std::str::from_utf8(group).unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    let before = std::fs::read(archive).unwrap();
    let files = names(exported.dir.path());

    let (output, pid) = run(&[archive], &grouped);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(stderr, "");
    let report = &exported.report;
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!(
            "verified archive kind=Full records={} cutoff={} journal={} domain={}\n",
            report.records,
            report.cutoff.0,
            hex(report.journal_hash),
            hex(report.domain_hash),
        )
    );
    assert_eq!(names(exported.dir.path()), files);
    let scratch = format!("currents-scratch-{pid}-");
    for name in names(&std::env::temp_dir()) {
        assert!(!name.to_string_lossy().starts_with(&scratch), "{name:?}");
    }

    fails(&verify(archive, &digits(random_secret())), WRONG_KEY);

    for bad in [&typed[1..], &format!("g{}", &typed[1..])] {
        let output = verify(archive, bad);
        fails(&output, KEY);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains(bad), "{stderr}");
        assert!(!stderr.bytes().any(|b| b.is_ascii_digit()), "{stderr}");
    }

    let csv = exported.path("accounts.csv");
    std::fs::write(&csv, "date,amount\n2026-01-02,12.34\n").unwrap();
    let output = verify(&csv, &typed);
    assert!(!output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("currents-verify: decrypt: "), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");

    let archive = archive.as_os_str();
    let other = exported.path("other.cur");
    for args in [
        vec![OsStr::new("--synthetic"), archive],
        vec![archive, other.as_os_str()],
        vec![OsStr::new("--key"), OsStr::new("x"), archive],
    ] {
        fails(&run(&args, &typed).0, READ);
    }

    assert_eq!(std::fs::read(&exported.archive).unwrap(), before);
    exported.close().await;
}

/// The committed archive under the public fixture key prints the line macOS
/// printed for it.
#[test]
fn cur_039_2_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive.cur");
    std::fs::copy(FIXTURE, &archive).unwrap();
    let output = verify(&archive, &digits(SECRET));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), FIXTURE_LINE);
}

/// `key_id` reads the manifest's key ID under any supplied ID and refuses
/// another secret.
#[tokio::test]
async fn cur_039_2_key_id() {
    let (id, secret) = (random_id(), random_secret());
    let exported = Exported::new(id, secret).await;
    let archive = &exported.archive;
    for supplied in [[0; 16], id, random_id()] {
        let key = RecoveryKey::new(supplied, secret);
        assert_eq!(ArchiveContainer::key_id(archive, &key).await.unwrap(), id);
    }
    let wrong = RecoveryKey::new(id, random_secret());
    let error = refusal::refuses(
        ArchiveContainer::key_id(archive, &wrong).await,
        ErrorClass::IntegrityFailure,
    );
    assert_eq!(
        error.next_action,
        currents_types::errors::SafeNextAction::Recover
    );
    exported.close().await;
}
