//! CUR-049: a synthetic canary and the keys never leave the service through
//! an output channel, and generated hostile bytes at the request decoder,
//! the file parser and the archive verifier get a refusal, never a panic.
//! All input is synthetic.
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_protocol::{
    ArchivePathV1, ArchiveRequestV1, MAX_MESSAGE_BYTES, MaintenanceRequestV1,
    MaintenanceResponseV1, RequestV1, ResponseV1, VerifyRequestV1, command_digest, decode,
    encode_request,
};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, ArchiveCoordinator, ImportEvidence};
use currents_storage::{ArchiveLimits, RecoveryKey};
use currents_types::{
    errors::{ErrorClass, Health},
    evidence::{ImportContext, ImportFormat, ImportRowIds, ParserProfile, SourceIdentityV1},
    ids::{CommitSeq, DatasetId, UnitId},
    ledger::{UnitDefinition, UnitKind},
    results::CommandState,
};
use proptest::{
    prelude::*,
    sample::{Index, select},
    strategy::ValueTree,
    test_runner::{Config, TestCaseError, TestRunner},
};
use serde_json::json;
use std::{fs, path::Path, sync::Arc};
use support::Fixture;
use support_financial::{bootstrap, open, submit_import};
use tokio::sync::Semaphore;

/// The text canary the imported file holds.
const CANARY: &str = "CUR049-SYNTHETIC-CANARY";
/// The dataset key every `Fixture` opens its store with.
const DATASET_KEY: [u8; 32] = [0x10; 32];
const RECOVERY_SECRET: [u8; 32] = [0xc4; 32];
/// Set in the child process `cur_049_1_canary_channels` starts: the
/// directory that holds its dataset, archive and temporary directories.
const CHILD: &str = "CURRENTS_CUR049_CHILD";

fn recovery_key() -> RecoveryKey {
    RecoveryKey::new([0x49; 16], RECOVERY_SECRET)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `bytes` holds the text canary, a key or a key's lowercase hex.
fn found(bytes: &[u8]) -> bool {
    let canaries = [
        CANARY.as_bytes().to_vec(),
        DATASET_KEY.to_vec(),
        hex(&DATASET_KEY).into_bytes(),
        RECOVERY_SECRET.to_vec(),
        hex(&RECOVERY_SECRET).into_bytes(),
    ];
    (canaries.iter()).any(|canary| bytes.windows(canary.len()).any(|part| part == canary))
}

/// Fails, naming `channel`, when `bytes` holds the text canary, a key or a
/// key's lowercase hex. The message never shows the bytes.
#[track_caller]
fn clean(channel: &str, bytes: &[u8]) {
    assert!(!found(bytes), "private canary found in {channel}");
}

/// Scans every file under `directory`.
fn scan(directory: &Path) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            scan(&path);
        } else {
            clean(&path.display().to_string(), &fs::read(&path).unwrap());
        }
    }
}

/// The names in `directory`, sorted.
fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// A proptest runner with the default case count that writes no failure file.
fn runner() -> TestRunner {
    TestRunner::new(Config {
        failure_persistence: None,
        ..Config::default()
    })
}

fn profile(format: ImportFormat) -> ParserProfile {
    ParserProfile {
        format,
        parser_version: "1".into(),
        unit: UnitDefinition {
            id: fixture::id::<UnitId>(1),
            exponent: 2,
            native_code: "USD".into(),
            kind: UnitKind::Currency,
        },
    }
}

/// An import context under receipt `n + 2` for `rows` rows.
fn context(n: u32, rows: u32) -> ImportContext {
    ImportContext {
        receipt_id: fixture::id(n + 2),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-02T12:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..rows)
            .map(|row| ImportRowIds {
                observation: fixture::id(n + 10 * row),
                product: fixture::id(n + 10 * row + 1),
                facet: fixture::id(n + 10 * row + 3),
            })
            .collect(),
    }
}

/// A one-row synthetic CSV whose original ID and description hold `text`.
fn csv(text: &str) -> Vec<u8> {
    format!(
        "original_id,amount,unit,effective,description\n{text},-96,USD,2026-11-01,synthetic {text} purchase\n"
    )
    .into_bytes()
}

/// Publishes the synthetic CSV `bytes` as command `command`, with
/// observation `n`, and checks that it commits.
async fn import(f: &mut Fixture, command: u128, n: u32, bytes: Vec<u8>) {
    let input = BoundedEvidence::new("synthetic.csv", bytes, context(n, 1)).unwrap();
    let capture = FileParser::parse(input, profile(ImportFormat::SyntheticCsv)).unwrap();
    let evidence = ImportEvidence::new(capture).unwrap();
    let committed = submit_import(f, command, evidence).await;
    assert_eq!(committed.state, CommandState::Committed);
}

#[test]
fn cur_049_1_canary_channels() {
    if let Ok(work) = std::env::var(CHILD) {
        runtime().block_on(channels(Path::new(&work)));
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let temporary = work.path().join("tmp");
    fs::create_dir(&temporary).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "cur_049_1_canary_channels", "--nocapture"])
        .env(CHILD, work.path())
        .env("TMPDIR", &temporary)
        .output()
        .unwrap();
    clean("the child's stdout", &child.stdout);
    clean("the child's stderr", &child.stderr);
    // Neither output holds a canary, so either may be shown.
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(child.status.success(), "the child failed:\n{stderr}");
    assert!(
        stderr.contains("capture established"),
        "the child's tracing output did not reach its stderr"
    );
    let archives = work.path().join("archive");
    assert_eq!(names(&archives), ["canary.archive", "damaged.archive"]);
    assert!(!names(&work.path().join("dataset")).is_empty());
    scan(work.path());
    let scratch: Vec<_> = names(&temporary)
        .into_iter()
        .filter(|name| name.starts_with("currents-scratch-"))
        .collect();
    assert_eq!(scratch, Vec::<String>::new());
    // Control: the same scan finds the canary in the file the child imported.
    assert!(found(&csv(CANARY)), "the scan missed the imported canary");
}

/// The child's scenario: import the canary, refuse three requests that hold
/// it, export and verify an archive, refuse a damaged copy, then close.
async fn channels(work: &Path) {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(std::io::stderr)
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    tracing::info!("capture established");
    let (dataset, archives) = (work.join("dataset"), work.join("archive"));
    fs::create_dir(&dataset).unwrap();
    fs::create_dir(&archives).unwrap();
    let (mut f, _) = bootstrap(&dataset.join("canary.db")).await;
    import(&mut f, 49_001, 400, csv(CANARY)).await;

    let mut body = serde_json::to_value(f.body(49_002)).unwrap();
    body[CANARY] = json!(CANARY);
    let unknown_field = serde_json::to_vec(&json!({"kind": "Preview", "value": body})).unwrap();
    let oversized = (CANARY.bytes().cycle())
        .take(MAX_MESSAGE_BYTES + 1)
        .collect();
    for (channel, request) in [
        ("undecodable", format!("{CANARY} is not JSON").into_bytes()),
        ("unknown field", unknown_field),
        ("oversized", oversized),
    ] {
        let answer = f.service.dispatch(f.ctx(), &request).await;
        assert!(
            matches!(decode(&answer), Ok(ResponseV1::Error(_))),
            "the {channel} request did not answer Error"
        );
        clean(&format!("the answer to the {channel} request"), &answer);
    }

    let key = recovery_key();
    let named =
        |name: &str| ArchivePathV1::new(archives.join(name).to_str().unwrap().into()).unwrap();
    let verify = |name: &str| {
        MaintenanceRequestV1::Verify(VerifyRequestV1 {
            archive: named(name),
        })
    };
    let export = MaintenanceRequestV1::Export(ArchiveRequestV1 {
        basis: f.basis(f.state().through()),
        destination: named("canary.archive"),
    });
    for request in [export, verify("canary.archive")] {
        let answer = f.service.maintain(f.ctx(), request, Some(&key)).await;
        assert!(matches!(answer, MaintenanceResponseV1::Archive(_)));
    }
    // A byte past the cipher salt, in the first page every open reads.
    let mut damaged = fs::read(archives.join("canary.archive")).unwrap();
    damaged[32] ^= 0xff;
    fs::write(archives.join("damaged.archive"), damaged).unwrap();
    let answer = (f.service)
        .maintain(f.ctx(), verify("damaged.archive"), Some(&key))
        .await;
    let MaintenanceResponseV1::Error(error) = answer else {
        panic!("the damaged archive did not answer Error");
    };
    let refusal = serde_json::to_vec(&error).unwrap();
    clean("the refusal of the damaged archive", &refusal);
    f.service.close().await.unwrap();
}

/// The bytes of each request kind `each_request_kind_answers_through_bytes`
/// sends, with no approval, at commit `head`.
fn request_kinds(f: &Fixture, head: CommitSeq) -> Vec<Vec<u8>> {
    let mut body = f.body(49_100);
    body.expected_head = head;
    let digest = command_digest(&body).unwrap();
    let dataset_id = support::id::<DatasetId>(1000);
    let authorization = f.auth(None);
    [
        RequestV1::Preview(body.clone()),
        RequestV1::Submit {
            body: body.clone(),
            authorization,
        },
        RequestV1::Query(f.review_query(head, vec![support::id(700)])),
        RequestV1::GetCommandResult {
            dataset_id,
            command_id: body.command_id,
            digest,
        },
        RequestV1::Cancel {
            dataset_id,
            command_id: body.command_id,
            digest,
        },
    ]
    .iter()
    .map(|request| encode_request(request).unwrap())
    .collect()
}

/// How `edited` changes bytes: it truncates them, or replaces or inserts one
/// to eight bytes, at offsets each `Index` picks.
#[derive(Clone, Debug)]
enum Edit {
    Truncate(Index),
    Replace(Vec<(Index, u8)>),
    Insert(Vec<(Index, u8)>),
}
fn changes() -> impl Strategy<Value = Vec<(Index, u8)>> {
    prop::collection::vec((any::<Index>(), any::<u8>()), 1..=8)
}
fn edits() -> impl Strategy<Value = Edit> {
    prop_oneof![
        any::<Index>().prop_map(Edit::Truncate),
        changes().prop_map(Edit::Replace),
        changes().prop_map(Edit::Insert),
    ]
}
/// `bytes` with each change's byte XORed in; a zero byte counts as one, so
/// every change changes a byte.
fn replaced(mut bytes: Vec<u8>, changes: &[(Index, u8)]) -> Vec<u8> {
    if !bytes.is_empty() {
        for (at, byte) in changes {
            let at = at.index(bytes.len());
            bytes[at] ^= (*byte).max(1);
        }
    }
    bytes
}
fn edited(mut bytes: Vec<u8>, edit: &Edit) -> Vec<u8> {
    match edit {
        Edit::Truncate(at) => {
            let at = at.index(bytes.len().max(1));
            bytes.truncate(at);
            bytes
        }
        Edit::Replace(changes) => replaced(bytes, changes),
        Edit::Insert(changes) => {
            for (at, byte) in changes {
                bytes.insert(at.index(bytes.len() + 1), *byte);
            }
            bytes
        }
    }
}

/// JSON nested `depth` levels: an array where `arrays` holds `true`, else an
/// object, as the value of a `Preview` request when `wrapped`.
fn nested(depth: usize, arrays: &[bool], wrapped: bool) -> Vec<u8> {
    let kinds = &arrays[..depth];
    let mut text: String = (kinds.iter())
        .map(|&array| if array { "[" } else { "{\"a\":" })
        .collect();
    text.push('1');
    text.extend(
        kinds
            .iter()
            .rev()
            .map(|&array| if array { "]" } else { "}" }),
    );
    if wrapped {
        text = format!("{{\"kind\":\"Preview\",\"value\":{text}}}");
    }
    text.into_bytes()
}

/// Bytes a JSON string may not hold: invalid UTF-8, an encoded surrogate or
/// a lone surrogate escape.
const BAD_STRINGS: [&[u8]; 6] = [
    b"\xff",
    b"\xc3",
    b"\xed\xa0\x80",
    br"\ud800",
    br"\udfff",
    br"\ud800A",
];

/// `request` with `bad` inserted after the quote `at` picks.
fn bad_string(request: &[u8], at: Index, bad: &[u8]) -> Vec<u8> {
    let quotes: Vec<usize> = (request.iter().enumerate())
        .filter(|(_, b)| **b == b'"')
        .map(|(n, _)| n + 1)
        .collect();
    let at = quotes[at.index(quotes.len())];
    [&request[..at], bad, &request[at..]].concat()
}

/// `request` with its `kind` key repeated, first as `kind`.
fn repeated_key(request: &[u8], kind: &str) -> Vec<u8> {
    [format!("{{\"kind\":\"{kind}\",").as_bytes(), &request[1..]].concat()
}

/// The processed head a `Query` through `dispatch` answers.
async fn processed_head(f: &Fixture, query: &[u8]) -> CommitSeq {
    match decode(&f.service.dispatch(f.ctx(), query).await) {
        Ok(ResponseV1::Query(answer)) => answer.processed_head,
        other => panic!("the query answered {other:?}"),
    }
}

#[test]
fn cur_049_2_request_bytes() {
    let rt = runtime();
    let f = rt.block_on(async {
        let f = Fixture::new().await;
        let body = f.body(49_000);
        let authorization = f.approve(&body).await;
        let committed = f.service.submit(f.ctx(), body, authorization).await;
        assert_eq!(committed.unwrap().state, CommandState::Committed);
        f
    });
    let head = CommitSeq(1);
    let kinds = request_kinds(&f, head);
    let query = kinds[2].clone();
    assert_eq!(rt.block_on(processed_head(&f, &query)), head);
    let inputs = prop_oneof![
        prop::collection::vec(any::<u8>(), 0..=64 * 1024),
        (select(kinds.clone()), edits()).prop_map(|(request, edit)| edited(request, &edit)),
        (
            60usize..=70,
            prop::collection::vec(any::<bool>(), 70),
            any::<bool>()
        )
            .prop_map(|(depth, arrays, wrapped)| nested(depth, &arrays, wrapped)),
        (
            select(kinds.clone()),
            any::<Index>(),
            select(BAD_STRINGS.to_vec())
        )
            .prop_map(|(request, at, bad)| bad_string(&request, at, bad)),
        (
            select(kinds.clone()),
            select(vec!["Preview", "Query", "Cancel"])
        )
            .prop_map(|(request, kind)| repeated_key(&request, kind)),
    ];
    let answer = |input: &[u8]| -> Result<(), TestCaseError> {
        let response = rt.block_on(f.service.dispatch(f.ctx(), input));
        let response: ResponseV1 =
            decode(&response).map_err(|_| TestCaseError::fail("the answer is not a ResponseV1"))?;
        if decode::<RequestV1>(input).is_err() {
            let ResponseV1::Error(error) = response else {
                return Err(TestCaseError::fail(format!("answered {response:?}")));
            };
            prop_assert!(
                matches!(
                    error.class,
                    ErrorClass::InvalidReference | ErrorClass::UnsupportedVersion
                ),
                "refused with {:?}",
                error.class
            );
        }
        Ok(())
    };
    runner().run(&inputs, |input| answer(&input)).unwrap();
    let mut oversized = kinds[0].clone();
    oversized.resize(MAX_MESSAGE_BYTES + 1, b' ');
    answer(&oversized).unwrap();
    assert_eq!(rt.block_on(processed_head(&f, &query)), head);
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    rt.block_on(f.service.close()).unwrap();
}

const MIB: usize = 1024 * 1024;
const CSV: &[u8] = include_bytes!("../../../fixtures/imports/synthetic-v1.csv");
const MANUAL: &[u8] = include_bytes!("../../../fixtures/imports/manual-states-v1.json");

/// `length` bytes of xorshift noise from `seed`.
fn noise(length: usize, mut seed: u64) -> Vec<u8> {
    seed |= 1;
    (0..length)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed.to_le_bytes()[0]
        })
        .collect()
}

/// `bytes` with `inserted` at the offset `at` picks.
fn inserted(bytes: &[u8], at: Index, inserted: &[u8]) -> Vec<u8> {
    let at = at.index(bytes.len() + 1);
    [&bytes[..at], inserted, &bytes[at..]].concat()
}

/// A CSV or manual JSON fixture changed in one hostile way.
fn hostile_fixtures() -> impl Strategy<Value = Vec<u8>> {
    let fixture = || select(vec![CSV.to_vec(), MANUAL.to_vec()]);
    prop_oneof![
        (fixture(), edits()).prop_map(|(bytes, edit)| edited(bytes, &edit)),
        (fixture(), any::<Index>()).prop_map(|(bytes, at)| inserted(&bytes, at, b"\"")),
        Just([CSV.trim_ascii_end(), b",extra\n"].concat()),
        (fixture(), any::<Index>()).prop_map(|(bytes, at)| inserted(&bytes, at, b"\xff\xfe")),
        Just(csv(&"x".repeat(MIB + 1))),
    ]
}

/// Whether `BoundedEvidence::new` must refuse `name` at any length.
fn unsafe_name(name: &str) -> bool {
    matches!(name, "" | "." | "..") || name.contains(['/', '\\', '\0'])
}

/// File names of at most 200 bytes, with the empty, dot, separator, NUL and
/// non-ASCII names among them.
fn file_names() -> impl Strategy<Value = String> {
    let special = || {
        select(vec![
            "", ".", "..", "/", "\\", "\0", "../", "é", "\u{540d}", " ",
        ])
    };
    prop_oneof![
        special().prop_map(str::to_owned),
        "[A-Za-z0-9._-]{1,200}",
        ("[a-z.]{0,90}", special(), "[a-z.]{0,90}")
            .prop_map(|(before, inside, after)| format!("{before}{inside}{after}")),
        "\\PC{0,50}",
    ]
    .prop_filter("a name fits in 200 bytes", |name| name.len() <= 200)
}

#[test]
fn cur_049_2_import_bytes() {
    let files = prop_oneof![
        prop::collection::vec(any::<u8>(), 0..4096),
        (0..=2 * MIB, any::<u64>()).prop_map(|(length, seed)| noise(length, seed)),
        hostile_fixtures(),
    ];
    let formats = [
        ImportFormat::SyntheticCsv,
        ImportFormat::SyntheticManual,
        ImportFormat::InertText,
    ];
    let inputs = (file_names(), files, 0..=3u32);
    let checked = runner().run(&inputs, |(name, bytes, rows)| {
        for format in formats {
            let bounded = BoundedEvidence::new(&name, bytes.clone(), context(500, rows));
            if unsafe_name(&name) {
                prop_assert!(
                    matches!(&bounded, Err(error) if error.class == ErrorClass::InvalidReference),
                    "accepted the name {name:?}"
                );
            }
            let parsed = bounded.and_then(|input| FileParser::parse(input, profile(format)));
            if let Ok(batch) = parsed {
                prop_assert!(
                    batch.contents[0].bytes == bytes,
                    "{format:?} changed the file"
                );
                prop_assert!(batch.observations.len() <= 10_000);
            }
        }
        Ok(())
    });
    checked.unwrap();
}

#[test]
fn cur_049_2_archive_bytes() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("full.archive");
    let key = recovery_key();
    rt.block_on(async {
        let path = dir.path().join("three-commits.db");
        let (mut f, _) = bootstrap(&path).await;
        import(&mut f, 49_201, 600, csv("synthetic-first")).await;
        import(&mut f, 49_202, 700, csv("synthetic-second")).await;
        assert_eq!(f.state().through(), CommitSeq(3));
        let source = open(&path).await;
        let limits = ArchiveLimits::default();
        ArchiveCoordinator::export_full(&source.history(), &archive, &key, limits)
            .await
            .unwrap();
        let verified = ArchiveCoordinator::verify_full(&archive, &key).await;
        verified.unwrap().close().await;
        source.close().await.unwrap();
        f.service.close().await.unwrap();
    });
    let bytes = fs::read(&archive).unwrap();
    let damage = prop_oneof![
        changes().prop_map(Edit::Replace),
        any::<Index>().prop_map(Edit::Truncate),
    ];
    // A copy whose first page the cipher rejects waits out the pool's
    // two-second acquire timeout, so 16 copies verify at a time. More
    // contend for SQLCipher's locked memory and finish no sooner.
    let limit = Arc::new(Semaphore::new(16));
    let mut generator = runner();
    let copies = tempfile::tempdir().unwrap();
    let checks: Vec<_> = (0..64)
        .map(|case| {
            let damage = damage.new_tree(&mut generator).unwrap().current();
            let directory = copies.path().join(case.to_string());
            fs::create_dir(&directory).unwrap();
            let copy = directory.join("copy.archive");
            let written = edited(bytes.clone(), &damage);
            fs::write(&copy, &written).unwrap();
            let key = recovery_key();
            let limit = limit.clone();
            let verified = rt.spawn(async move {
                let _permit = limit.acquire().await.unwrap();
                match ArchiveCoordinator::verify_full(&copy, &key).await {
                    Ok(verified) => {
                        verified.close().await;
                        false
                    }
                    Err(_) => true,
                }
            });
            (damage, directory, written, verified)
        })
        .collect();
    for (damage, directory, written, verified) in checks {
        let refused = rt.block_on(verified).unwrap();
        assert!(refused, "verified an archive with {damage:?}");
        let copy = directory.join("copy.archive");
        assert!(
            fs::read(copy).unwrap() == written,
            "{damage:?} changed the copy"
        );
        assert_eq!(names(&directory), ["copy.archive"], "{damage:?}");
    }
}
