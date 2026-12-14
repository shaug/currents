//! CUR-036: each session the owner host binds holds a capability that lists
//! what it may send and expires an hour after the bind, and a command's
//! result goes only to the client that submitted it. Each test opens one
//! synthetic dataset under a temporary `Library/Application Support`
//! directory and sends its requests through the C ABI.
#[path = "support/abi.rs"]
#[allow(dead_code)]
mod abi;
use abi::*;
use currents_ffi::{Status, advance_clock};
use currents_types::time::{OffsetDateTime, RecordedInstant};
use serde_json::{Value, json};
use std::time::Duration;

/// A capability's lifetime, in seconds.
const LIFETIME: u64 = 60 * 60;
/// The client IDs of the app, the CLI and the importer.
const APP: u64 = 800;
const CLI: u64 = 801;
const IMPORTER: u64 = 802;

/// A history query at commit `head`, evaluated at `instant`.
fn query(head: u64, instant: &str) -> Value {
    let day = json!({"basis": "Effective", "end": "2026-11-09", "start": "2026-11-09"});
    json!({"kind": "Query", "value": {"kind": "QueryHistory", "value": {
        "basis": {"dataset_id": DATASET, "effective_scope": day, "evaluation_instant": instant,
            "query_semantics_version": 1, "selection_policy_version": 1,
            "through_commit": head.to_string(), "unit_catalog_version": 1},
        "filter": {"accounts": [], "categories": [], "components": [], "dates": day,
            "listing": "Legs", "page_cursor": null, "parties": [], "tags": []},
    }}})
}

/// The `Preview` of `body`.
fn previewing(body: Value) -> Value {
    json!({"kind": "Preview", "value": body})
}

/// The `kind` request, `GetCommandResult` or `Cancel`, for command `n`
/// with `digest`.
fn lookup(kind: &str, n: u64, digest: &Value) -> Value {
    json!({"kind": kind, "value": {"command_id": id(n), "dataset_id": DATASET, "digest": digest}})
}

/// The first chunk of a two-byte evidence file.
fn chunk() -> Value {
    json!({"kind": "StageEvidence", "value": {
        "bytes": "00", "dataset_id": DATASET, "file": "36".repeat(32), "length": "2",
        "offset": "0",
    }})
}

#[test]
fn cur_036_fresh_authorization_time() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let session = bind(service, APP, 1, full());
    // A saved basis may name an instant before the capability expires.
    let before = OffsetDateTime::now_utc() + Duration::from_secs(LIFETIME - 1);
    let before = serde_json::to_value(RecordedInstant(before)).unwrap();
    let saved = query(0, before.as_str().unwrap());
    let same = query(0, "2026-11-09T12:00:00Z");

    assert_eq!(advance_clock(service, LIFETIME - 1), Status::Ok);
    let answer = send(session, same.clone());
    assert_eq!(answer["kind"], "Query", "{answer}");
    let answer = send(session, previewing(body(10, 0)));
    assert_eq!(answer["kind"], "Preview", "{answer}");
    let digest = answer["value"]["digest"].clone();

    assert_eq!(advance_clock(service, 1), Status::Ok);
    unauthorized(send(session, same.clone()));
    unauthorized(send(session, saved));
    unauthorized(send_bytes(session, &submit(10, 0, 1)));
    unauthorized(send(session, lookup("GetCommandResult", 10, &digest)));

    let renewed = bind(service, APP, 2, full());
    let answer = send(renewed, same);
    assert_eq!(answer["kind"], "Query", "{answer}");
    finish(service);
}

#[test]
fn cur_036_operation_scope() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let policy = json!({
        "command_id": id(20), "dataset_id": DATASET, "expected_head": "0",
        "protocol_version": 1, "operation": {"kind": "SetDatasetPolicy", "value": {
            "effective_scope": {"basis": "Effective", "end": "2026-11-09", "start": "2026-11-09"},
            "freshness_thresholds": null, "ownership_perimeter": null, "policy_id": id(21),
            "prior_version": null, "reporting_currency": null, "source_priority": null,
        }},
    });
    let imports = json!({"reads": false, "accounts": "Every", "operations": {"Only": ["PublishImport"]}, "approves": false});
    let importer = bind(service, IMPORTER, 1, imports);
    unauthorized(send(importer, query(0, "2026-11-09T12:00:00Z")));
    unauthorized(send(importer, previewing(policy)));
    let staged = send(importer, chunk());
    assert_eq!(staged["kind"], "Staged", "{staged}");
    assert_eq!(staged["value"]["received"], "1", "{staged}");

    let nothing =
        json!({"reads": false, "accounts": "Every", "operations": {"Only": []}, "approves": false});
    let helper = bind(service, 803, 2, nothing.clone());
    let digest = json!("36".repeat(32));
    for request in [
        query(0, "2026-11-09T12:00:00Z"),
        previewing(body(10, 0)),
        chunk(),
        lookup("GetCommandResult", 10, &digest),
        lookup("Cancel", 10, &digest),
    ] {
        unauthorized(send(helper, request));
    }

    let mut added = context(803, 3, nothing);
    added["scope"]["fields"] = json!([]);
    let (status, _) = c::bind(service, &serde_json::to_vec(&added).unwrap());
    assert_eq!(status, Status::InvalidArgument);
    finish(service);
}

#[test]
fn cur_036_4() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let app = bind(service, APP, 1, full());
    let digest = preview(app, 10, 0);
    committed(&send_bytes(app, &submit(10, 0, 1)), 10, 1);

    // Another client with full scope learns nothing of the commit, even
    // with the command's ID and digest.
    let cli = bind(service, CLI, 2, full());
    for response in [
        send(cli, lookup("GetCommandResult", 10, &digest)),
        send(cli, lookup("Cancel", 10, &digest)),
        send_bytes(cli, &submit(10, 0, 2)),
    ] {
        let refused = unauthorized(response);
        assert_eq!(refused["value"]["affected_scope"], json!([]), "{refused}");
        assert!(refused["value"]["detail"].is_null(), "{refused}");
    }

    // The app's next session, as after a reconnect, reads its result.
    let reconnected = bind(service, APP, 3, full());
    let result = send(reconnected, lookup("GetCommandResult", 10, &digest));
    committed(&result, 10, 1);
    committed(&send_bytes(reconnected, &submit(10, 0, 3)), 10, 1);
    finish(service);
}

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;

/// Accounts A and B, and the expense account each leg is recognized against.
const A: u32 = 10;
const B: u32 = 60;
const EXPENSE: u32 = 30;

/// Writes the genesis of `home`'s created dataset: the fixture's dataset,
/// unit and policies, and an observation of a movement for each of A and B.
fn seed(home: &Home) {
    use currents_accounting::{AccountingAdapter, ClosureControl};
    use currents_storage::{DatasetKey, GenerationRegistry, HistoryAppend, PrivateRoot};
    use currents_types::{accounting::AccountingIndex, evidence::*, ids::*, records::*};
    use currents_types::{results::*, state::DomainState, time::SourceValue};
    let dataset = DatasetId::new(uuid::Uuid::parse_str(DATASET).unwrap()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let root = PrivateRoot::new(&home.support()).unwrap();
        let registry = GenerationRegistry::open(&root.registry(dataset).unwrap(), dataset).unwrap();
        let store = registry
            .open_active(DatasetKey::new([0x10; 32]))
            .await
            .unwrap();
        let mut state = fixture::monetary_state();
        state.records_mut().retain(|_, record| {
            !matches!(
                record,
                AuthoritativeRecordV1::AccountComponent(_)
                    | AuthoritativeRecordV1::AccountCatalogRevision(_)
            )
        });
        for n in [200, 240] {
            fixture::evidence(&mut state, n, -40, None);
        }
        let content = store.stage(b"synthetic movements").await.unwrap();
        let mut records = vec![];
        let mut source = None;
        for (_, record) in std::mem::take(state.records_mut()) {
            records.push(match record {
                AuthoritativeRecordV1::Dataset(mut d) => {
                    d.id = dataset;
                    AuthoritativeRecordV1::Dataset(d)
                }
                AuthoritativeRecordV1::ObservationVersion(mut o) => {
                    o.content_digest = content.digest();
                    source = Some(o.source.clone());
                    AuthoritativeRecordV1::ObservationVersion(o)
                }
                other => other,
            });
        }
        records.push(AuthoritativeRecordV1::ImportReceipt(ImportReceiptV1 {
            id: fixture::id(202),
            source: source.unwrap(),
            adapter_version: "cur040-synthetic/1".into(),
            parser_version: "1".into(),
            requested_coverage: vec![],
            reported_coverage: vec![],
            received_time: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
            result: ImportResult::Complete,
            cursor: SourceValue::Absent,
            contents: vec![ContentReferenceV1 {
                digest: content.digest(),
                byte_count: Count(19),
                media_type: "text/plain".into(),
            }],
        }));
        let mut declaration = MetadataDeclarationV1 {
            accounts: vec![],
            units: vec![],
        };
        for record in &records {
            if let AuthoritativeRecordV1::UnitCatalog(c) = record {
                declaration.units.extend(c.units.clone());
            }
        }
        let empty = store.writer().audited_prefix().await.unwrap().native_head;
        let native = DomainState::new(AccountingIndex::empty(empty));
        let intent = AccountingIntent::MetadataDeclaration(declaration);
        let batch = AccountingAdapter::freeze(&intent, &native).unwrap();
        let instructions = AccountingAdapter::instruction_bytes(&batch).unwrap();
        let staged = vec![content, store.stage(&instructions).await.unwrap()];
        let manifest = AccountingAdapter::manifest(fixture::id(990), &batch).unwrap();
        records.push(AuthoritativeRecordV1::FrozenAccountingManifest(manifest));
        let result = CommandResultV1 {
            command_id: fixture::id(100_001),
            digest: Digest([13; 32]),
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
        };
        let genesis = HistoryAppend {
            prior_head: CommitSeq(0),
            records,
            decisions: vec![],
            staged,
            result,
        };
        let closure = AccountingAdapter::prepare_closure(&batch).unwrap();
        (store.writer())
            .synthetic_append(genesis, closure, &ClosureControl::default())
            .await
            .unwrap();
        store.close().await.unwrap();
    });
}

/// The command at `head` that declares account `n`: the expense account,
/// or an external asset account.
fn account(n: u32, head: u64) -> Value {
    use currents_types::{ledger::*, recognition::*};
    let mut request = fixture::catalog();
    request.revision_id = fixture::id(n + 2);
    request.catalog.component_id = fixture::id(n + 1);
    request.catalog.account_id = fixture::id(n);
    request.ownership.account_id = fixture::id(n);
    if n == EXPENSE {
        request.catalog.account_class = AccountClass::Expense;
        request.origin = AccountOriginV1::Internal(InternalAccountV1 {
            role: ControlRoleV1::ExpenseFlow,
            created_at: fixture::date("2026-01-01"),
        });
    }
    command(
        n + 2,
        head,
        json!({"kind": "SetAccountCatalog", "value": request}),
    )
}

/// Command `n` at `head` that sends `operation`.
fn command(n: u32, head: u64, operation: Value) -> Value {
    json!({
        "command_id": id(u64::from(n)), "dataset_id": DATASET, "expected_head": head.to_string(),
        "protocol_version": 1, "operation": operation,
    })
}

/// The command at `head` that adopts the movement observation `n` reports
/// as a leg on `account`.
fn adoption(n: u32, account: u32, head: u64) -> Value {
    use fixture::TermsMut;
    let binding = currents_types::recognition::SourceFacetBindingV1 {
        observation: fixture::id(n),
        parse_product: fixture::id(n + 1),
        facet: fixture::id(900),
        amount: fixture::amount(-40),
    };
    let mut request = fixture::posted(binding, n + 100, EXPENSE);
    request.legs[0].leg.account_id = fixture::id(account);
    request.terms_mut().postings[0].account_id = fixture::id(account);
    command(n, head, json!({"kind": "AdoptActivity", "value": request}))
}

/// The accounts of the legs a `QueryHistory` at commit `head` lists for
/// November 2026.
fn listed(session: u64, head: u64) -> Vec<Value> {
    let mut request = query(head, "2026-11-09T12:00:00Z");
    let november = json!({"basis": "Effective", "end": "2026-11-30", "start": "2026-11-01"});
    request["value"]["value"]["filter"]["dates"] = november;
    let answer = send(session, request);
    let items = answer["value"]["output"]["value"]["items"]
        .as_array()
        .unwrap();
    items.iter().map(|item| item["account"].clone()).collect()
}

#[test]
fn cur_040_read_scope_abi() {
    let _serial = serial();
    let home = Home::new();
    finish(home.open("Create"));
    seed(&home);
    let service = home.open("Open");
    let app = bind(service, APP, 1, full());
    let commands = [
        account(A, 1),
        account(EXPENSE, 2),
        account(B, 3),
        adoption(200, A, 4),
        adoption(240, B, 5),
    ];
    for (seq, body) in (2u64..).zip(commands) {
        let answer = send(app, previewing(body.clone()));
        assert_eq!(answer["kind"], "Preview", "{answer}");
        let answer = send_bytes(app, &submitting(body, 1, "synthetic"));
        assert_eq!(answer["value"]["commit"], seq.to_string(), "{answer}");
    }

    let a = json!(fixture::id::<currents_types::ids::AccountId>(A));
    let b = json!(fixture::id::<currents_types::ids::AccountId>(B));
    let reader = |accounts: Value| json!({"reads": true, "accounts": accounts, "operations": {"Only": []}, "approves": false});
    let only = bind(service, CLI, 2, reader(json!({"Only": [a]})));
    assert_eq!(listed(only, 6), std::slice::from_ref(&a));
    let every = bind(service, CLI, 3, reader(json!("Every")));
    assert_eq!(listed(every, 6), [a.clone(), b.clone()]);

    let added = context(CLI, 4, reader(json!({"Only": [a], "fields": []})));
    let (status, _) = c::bind(service, &serde_json::to_vec(&added).unwrap());
    assert_eq!(status, Status::InvalidArgument);

    // The directory lists the components of the accounts a session reads.
    let accounts = |session: u64| -> Vec<Value> {
        let answer = send(session, directory(None));
        assert_eq!(answer["kind"], "Directory", "{answer}");
        (answer["value"]["entries"].as_array().unwrap().iter())
            .filter(|entry| entry["kind"] == "Component")
            .map(|entry| entry["value"]["account_id"].clone())
            .collect()
    };
    assert_eq!(accounts(only), std::slice::from_ref(&a));
    let listed = accounts(every);
    assert!(listed.contains(&a) && listed.contains(&b), "{listed:?}");
    finish(service);
}

/// A `Directory` request for the page after `cursor`.
fn directory(cursor: Option<&str>) -> Value {
    json!({"kind": "Directory", "value": {"page_cursor": cursor}})
}

/// A history query whose basis takes its dataset, commit and versions from
/// the `Directory` answer `page`.
fn query_from(page: &Value) -> Value {
    let mut request = query(0, "2026-11-09T12:00:00Z");
    let basis = &mut request["value"]["value"]["basis"];
    for field in [
        "dataset_id",
        "through_commit",
        "query_semantics_version",
        "selection_policy_version",
        "unit_catalog_version",
    ] {
        basis[field] = page[field].clone();
    }
    request
}

#[test]
fn cur_037_directory_scope() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let app = bind(service, APP, 1, full());
    let answer = send(app, directory(None));
    assert_eq!(answer["kind"], "Directory", "{answer}");
    assert_eq!(answer["value"]["dataset_id"], DATASET, "{answer}");
    let queried = send(app, query_from(&answer["value"]));
    assert_eq!(queried["kind"], "Query", "{queried}");

    let imports = json!({"reads": false, "accounts": "Every", "operations": {"Only": ["PublishImport"]}, "approves": false});
    let nothing =
        json!({"reads": false, "accounts": "Every", "operations": {"Only": []}, "approves": false});
    unauthorized(send(bind(service, IMPORTER, 2, imports), directory(None)));
    unauthorized(send(bind(service, 803, 3, nothing), directory(None)));

    assert_eq!(advance_clock(service, LIFETIME), Status::Ok);
    unauthorized(send(app, directory(None)));
    let renewed = bind(service, APP, 4, full());
    let answer = send(renewed, directory(None));
    assert_eq!(answer["kind"], "Directory", "{answer}");
    finish(service);
}
