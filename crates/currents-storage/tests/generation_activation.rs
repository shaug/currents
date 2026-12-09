//! C13 generation registry and its crash-safe marker switch, with synthetic
//! history in each generation.
#[path = "support/receipts.rs"]
mod receipts;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_storage::{
    EncryptedStore, GenerationFault, GenerationFaults, GenerationMarkerV1, GenerationRegistry,
    GenerationStep, HistoryAppend, KeyId, ReplayReport, RetainedGeneration, StagedGeneration,
};
use currents_types::{
    errors::{EngineError, ErrorClass, SafeNextAction},
    ids::{CommitSeq, DatasetId, InstanceId},
};
use receipts::{command, receipt};
use refusal::refuses;
use std::{
    io::{BufRead, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// The steps of `activate` in order. A fault at a step stops before it runs.
const STEPS: [GenerationStep; 7] = [
    GenerationStep::Database,
    GenerationStep::GenerationDirectory,
    GenerationStep::Generations,
    GenerationStep::MarkerWrite,
    GenerationStep::MarkerFlush,
    GenerationStep::Rename,
    GenerationStep::RegistryDirectory,
];
/// The index of the rename in `STEPS`. A stop at any later step leaves the
/// new marker in place.
const RENAME: usize = 5;
/// Synthetic keys A, B and C, and the IDs the host gives them.
const A: u8 = 0xa1;
const B: u8 = 0xb2;
const C: u8 = 0xc3;

fn key(name: u8) -> DatasetKey {
    DatasetKey::new([name; 32])
}
fn dataset() -> DatasetId {
    DatasetId::new(uuid::Uuid::from_u128(0x0310_0001)).unwrap()
}
fn instance() -> InstanceId {
    InstanceId::new(uuid::Uuid::from_u128(0x0310_0002)).unwrap()
}

/// The head and full audit of a store's history.
type History = (CommitSeq, ReplayReport);
async fn history(store: &EncryptedStore) -> History {
    let reader = store.history();
    (
        reader.head().await.unwrap(),
        reader.audit_report().await.unwrap(),
    )
}
/// Prepares a generation under key `name`, appends `commits` commits of
/// synthetic evidence and closes its store. Each count gives its own records.
async fn staged(
    registry: &GenerationRegistry,
    name: u8,
    commits: u64,
) -> (StagedGeneration, History) {
    let (staged, store) = registry
        .prepare(key(name), KeyId([name; 16]), instance())
        .await
        .unwrap();
    for n in 1..=commits {
        let id = u128::from(commits * 100 + n);
        let data = format!("generation {commits} commit {n}").into_bytes();
        let evidence = store.stage(&data).await.unwrap();
        store
            .writer()
            .synthetic_append_records(HistoryAppend {
                prior_head: CommitSeq(n - 1),
                records: vec![receipt(id, evidence.digest(), data.len(), true)],
                decisions: vec![],
                result: command(id),
                staged: vec![evidence],
            })
            .await
            .unwrap();
    }
    let appended = history(&store).await;
    store.close().await.unwrap();
    (staged, appended)
}
/// A new registry at `dir` whose active generation holds one commit under key A.
async fn with_first(dir: &Path) -> (GenerationRegistry, GenerationMarkerV1, History) {
    let mut registry = GenerationRegistry::create(dir, dataset()).unwrap();
    let (staged, appended) = staged(&registry, A, 1).await;
    let marker = registry.activate(staged).unwrap();
    (registry, marker, appended)
}
/// The history of the generation `registry` marks, opened with key `name`.
async fn active_history(registry: &GenerationRegistry, name: u8) -> History {
    let store = registry.open_active(key(name)).await.unwrap();
    let found = history(&store).await;
    store.close().await.unwrap();
    found
}
fn generation_dir(dir: &Path, marker: &GenerationMarkerV1) -> PathBuf {
    dir.join("generations").join(marker.generation.to_string())
}
fn reopen(dir: &Path) -> Result<GenerationRegistry, EngineError> {
    GenerationRegistry::open(dir, dataset())
}
fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn cur_031_1_registry() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    drop(GenerationRegistry::create(&dir, dataset()).unwrap());
    refuses(GenerationRegistry::create(&dir, dataset()), "dir");
    let mut registry = reopen(&dir).unwrap();
    assert_eq!(registry.active(), None);

    let (staged, appended) = staged(&registry, A, 2).await;
    let prepared = staged.marker().clone();
    let marker = registry.activate(staged).unwrap();
    assert_eq!(marker, prepared);
    let m = &marker;
    assert_eq!(
        (m.format, m.dataset_id, m.key_id, m.instance_id),
        (1, dataset(), KeyId([A; 16]), instance())
    );
    drop(registry);

    let registry = reopen(&dir).unwrap();
    assert_eq!(registry.active(), Some(&marker));
    assert_eq!(active_history(&registry, A).await, appended);
    refuses(
        registry.open_active(key(B)).await.map(drop),
        ErrorClass::IntegrityFailure,
    );

    let generation = generation_dir(&dir, &marker);
    for directory in [dir.clone(), dir.join("generations"), generation.clone()] {
        assert_eq!(mode(&directory), 0o700, "{directory:?}");
    }
    for file in [
        dir.join("CURRENT"),
        dir.join("lock"),
        generation.join("GENERATION"),
    ] {
        assert_eq!(mode(&file), 0o600, "{file:?}");
    }
}

#[tokio::test]
async fn cur_031_1_exclusive() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    let first = GenerationRegistry::create(&dir, dataset()).unwrap();
    refuses(reopen(&dir), ErrorClass::Locked);
    drop(first);
    reopen(&dir).unwrap();
}

#[tokio::test]
async fn cur_031_1_marker_refusals() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    let (registry, marker, _) = with_first(&dir).await;
    drop(registry);
    let current = dir.join("CURRENT");
    let written = std::fs::read(&current).unwrap();
    let rewrite = |change: fn(&mut serde_json::Value)| {
        let mut value: serde_json::Value = serde_json::from_slice(&written).unwrap();
        change(&mut value);
        std::fs::write(&current, serde_json::to_vec(&value).unwrap()).unwrap();
    };

    // A newer format may add fields; its number alone decides the refusal.
    rewrite(|marker| {
        marker["format"] = 2.into();
        marker["added"] = true.into();
    });
    let newer = refuses(reopen(&dir), ErrorClass::UnsupportedVersion);
    assert_eq!(newer.next_action, SafeNextAction::Upgrade);

    rewrite(|marker| {
        marker["dataset_id"] = uuid::Uuid::from_u128(0x0310_0099).to_string().into();
    });
    refuses(reopen(&dir), ErrorClass::Unauthorized);

    std::fs::write(&current, b"{\"format\":1,\"generation\":").unwrap();
    let damaged = refuses(reopen(&dir), ErrorClass::IntegrityFailure);
    assert_eq!(damaged.next_action, SafeNextAction::Recover);

    std::fs::write(&current, &written).unwrap();
    let database = generation_dir(&dir, &marker).join("dataset.db");
    for suffix in ["", "-wal", "-shm"] {
        let mut path = database.clone().into_os_string();
        path.push(suffix);
        let _ = std::fs::remove_file(path);
    }
    let registry = reopen(&dir).unwrap();
    refuses(
        registry.open_active(key(A)).await.map(drop),
        ErrorClass::IntegrityFailure,
    );
    assert!(!database.exists());
}

#[tokio::test]
async fn cur_031_1_io_faults() {
    for (index, &step) in STEPS.iter().enumerate() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("registry");
        let (mut registry, first, first_history) = with_first(&dir).await;
        let (second, second_history) = staged(&registry, B, 2).await;
        let second_marker = second.marker().clone();
        let faults = GenerationFaults {
            step,
            fault: GenerationFault::Fail,
        };
        refuses(
            registry.activate_with_faults(second, faults),
            ErrorClass::StorageFailure,
        );
        drop(registry);

        let registry = reopen(&dir).unwrap();
        let (marker, name, expected) = if index > RENAME {
            (second_marker, B, second_history)
        } else {
            (first, A, first_history)
        };
        assert_eq!(registry.active(), Some(&marker), "{step:?}");
        assert!(
            generation_dir(&dir, &marker).join("dataset.db").exists(),
            "{step:?}"
        );
        assert_eq!(active_history(&registry, name).await, expected, "{step:?}");
    }
}

fn paused() {
    println!("CUR031_PAUSED");
    std::io::stdout().flush().unwrap();
}
#[tokio::test]
async fn cur_031_1_kill() {
    if let Some(dir) = std::env::var_os("CUR031_KILL_CHILD") {
        let step: usize = std::env::var("CUR031_KILL_STEP").unwrap().parse().unwrap();
        let mut registry = reopen(Path::new(&dir)).unwrap();
        let (second, appended) = staged(&registry, B, 2).await;
        let marker = serde_json::to_string(second.marker()).unwrap();
        println!("CUR031_STAGED {marker} {appended:?}");
        let faults = GenerationFaults {
            step: STEPS[step],
            fault: GenerationFault::Pause(paused),
        };
        let result = registry.activate_with_faults(second, faults);
        panic!("the paused activation returned {result:?}");
    }
    for (index, &step) in STEPS.iter().enumerate() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("registry");
        let (registry, first, first_history) = with_first(&dir).await;
        drop(registry);

        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "cur_031_1_kill", "--nocapture"])
            .env("CUR031_KILL_CHILD", &dir)
            .env("CUR031_KILL_STEP", index.to_string())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut staged = None;
            for line in std::io::BufReader::new(stdout).lines() {
                let line = line.unwrap_or_default();
                if let Some(rest) = line.strip_prefix("CUR031_STAGED ") {
                    staged = Some(rest.to_owned());
                } else if line.contains("CUR031_PAUSED") {
                    let _ = send.send(staged.take());
                    return;
                }
            }
        });
        let staged = receive.recv_timeout(std::time::Duration::from_secs(20));
        child.kill().unwrap();
        child.wait().unwrap();
        reader.join().unwrap();
        let staged = staged
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("the child never paused at {step:?}"));
        let (second, second_history) = staged.split_once(' ').unwrap();
        let second: GenerationMarkerV1 = serde_json::from_str(second).unwrap();

        let registry = reopen(&dir).unwrap();
        let (marker, name, expected) = if index > RENAME {
            (second, B, second_history.to_owned())
        } else {
            (first, A, format!("{first_history:?}"))
        };
        assert_eq!(registry.active(), Some(&marker), "{step:?}");
        let found = active_history(&registry, name).await;
        assert_eq!(format!("{found:?}"), expected, "{step:?}");
    }
}

#[tokio::test]
async fn cur_031_1_retained() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("registry");
    let (mut registry, first, first_history) = with_first(&dir).await;
    let (second, _) = staged(&registry, B, 2).await;
    let second = registry.activate(second).unwrap();
    let (third, _) = staged(&registry, C, 3).await;
    let third = third.marker().clone();
    drop(registry);

    let registry = reopen(&dir).unwrap();
    let mut expected = vec![
        RetainedGeneration {
            marker: first.clone(),
            active: false,
        },
        RetainedGeneration {
            marker: second,
            active: true,
        },
        RetainedGeneration {
            marker: third,
            active: false,
        },
    ];
    expected.sort_by_key(|retained| retained.marker.generation);
    assert_eq!(registry.retained().unwrap(), expected);

    let path = generation_dir(&dir, &first).join("dataset.db");
    let store = EncryptedStore::open(&path, key(A), CipherProfileV1)
        .await
        .unwrap();
    assert_eq!(history(&store).await, first_history);
    store.close().await.unwrap();
}
