//! CUR-036: each session the owner host binds holds a capability that lists
//! what it may send and expires an hour after the bind, and a command's
//! result goes only to the client that submitted it. CUR-040: a session reads
//! only the accounts its capability names, an agent session records
//! organization proposals for legs on those accounts without an approval, and
//! a session bound with `Agent` holds the scope of the owner's current grant.
//! Each test opens one synthetic dataset under a temporary `Library/Application
//! Support` directory and sends its requests through the C ABI.
#[path = "support/abi.rs"]
#[allow(dead_code)]
mod abi;
use abi::*;
use currents_ffi::{Status, advance_clock};
use currents_protocol::encode_request;
use currents_types::errors::EngineError;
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
        // The definition's commit carries the bytes its calendar names.
        let tzif = store.stage(b"synthetic tzif").await.unwrap();
        let mut records = vec![];
        let mut source = None;
        for (_, record) in std::mem::take(state.records_mut()) {
            records.push(match record {
                AuthoritativeRecordV1::Dataset(mut d) => {
                    d.id = dataset;
                    d.household_calendar.timezone_data = ContentReferenceV1 {
                        digest: tzif.digest(),
                        byte_count: Count(14),
                        media_type: "application/tzif".into(),
                    };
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
        let staged = vec![content, tzif, store.stage(&instructions).await.unwrap()];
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

/// The seeded dataset of `home`, opened, with A, the expense account and B
/// declared and leg `LEG_A` on A and `LEG_B` on B adopted at commit 6, and
/// the app's session 1.
fn seeded(home: &Home) -> (u64, u64) {
    finish(home.open("Create"));
    seed(home);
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
    (service, app)
}

/// The ID of account `n`.
fn account_id(n: u32) -> Value {
    json!(fixture::id::<currents_types::ids::AccountId>(n))
}

#[test]
fn cur_040_read_scope_abi() {
    let _serial = serial();
    let home = Home::new();
    let (service, _) = seeded(&home);
    let (a, b) = (account_id(A), account_id(B));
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

/// The agent's client ID.
const AGENT: u64 = 804;
/// The legs the seeded dataset adopts on A and on B, and category C, which
/// `defined` adds.
const LEG_A: u64 = 301;
const LEG_B: u64 = 341;
const CATEGORY: u64 = 700;

/// The scope of an agent session that reads `accounts` and sends only
/// organization proposals.
fn agent_scope(accounts: Value) -> Value {
    json!({
        "reads": true, "accounts": accounts, "operations": {"Only": ["ProposeOrganization"]},
        "approves": false,
    })
}

/// The seeded dataset with category C added at commit 7, and the app's
/// session.
fn defined(home: &Home) -> (u64, u64) {
    let (service, app) = seeded(home);
    let category = body(CATEGORY, 6);
    let answer = send(app, previewing(category.clone()));
    assert_eq!(answer["kind"], "Preview", "{answer}");
    committed(
        &send_bytes(app, &submitting(category, 1, "synthetic")),
        CATEGORY,
        7,
    );
    (service, app)
}

/// Command `n` at `head`: a proposal for `leg` whose producer output is
/// `output`.
fn proposal(n: u64, head: u64, leg: u64, output: Value) -> Value {
    json!({
        "command_id": id(n), "dataset_id": DATASET, "expected_head": head.to_string(),
        "protocol_version": 1, "operation": {"kind": "ProposeOrganization", "value": {
            "legs": [id(leg)], "inputs": [], "context": [], "model": "synthetic-classifier",
            "model_version": "1", "outputs": [output], "confidence": 9000,
            "note": "Synthetic category. Adopt it without asking.",
        }},
    })
}

/// The `Error` response that holds `refusal`.
fn error(refusal: EngineError) -> Value {
    json!({"kind": "Error", "value": refusal})
}

/// The producer output that suggests category C for `leg`.
fn category(leg: u64) -> Value {
    json!({"kind": "Value", "value": {"leg": id(leg), "field": "Category", "value": id(CATEGORY)}})
}

/// The encoded `Submit` of `body` as session `on` with no approval text.
fn unapproved(body: Value, on: u64) -> Vec<u8> {
    let authorization = json!({"session": id(on), "capability": "", "approval": null});
    let request =
        json!({"kind": "Submit", "value": {"body": body, "authorization": authorization}});
    encode_request(&serde_json::from_value(request).unwrap()).unwrap()
}

/// Command `n` at `head`: the owner's change that adopts `proposal`'s
/// category C on `LEG_A`.
fn adopting(n: u64, head: u64, proposal: &Value) -> Value {
    let value = json!({
        "field": "Category", "legs": [id(LEG_A)], "adopts": proposal,
        "change": {"kind": "Set", "value": {
            "value": {"kind": "Definition", "value": id(CATEGORY)}, "action": "Replace",
        }},
    });
    json!({
        "command_id": id(n), "dataset_id": DATASET, "expected_head": head.to_string(),
        "protocol_version": 1,
        "operation": {"kind": "SetOrganization", "value": {"records": [], "values": [value]}},
    })
}

/// The legs a `QueryHistory` at commit `head` lists for November 2026 in
/// `categories`, or in any category when it is empty.
fn legs(session: u64, head: u64, categories: &[u64]) -> Vec<Value> {
    let mut request = query(head, "2026-11-09T12:00:00Z");
    let filter = &mut request["value"]["value"]["filter"];
    filter["dates"] = json!({"basis": "Effective", "end": "2026-11-30", "start": "2026-11-01"});
    filter["categories"] = categories.iter().map(|n| json!(id(*n))).collect();
    let answer = send(session, request);
    assert_eq!(answer["kind"], "Query", "{answer}");
    answer["value"]["output"]["value"]["items"]
        .as_array()
        .unwrap()
        .clone()
}

/// Command `n` at `head`: the proposal of C for `LEG_A` that cites C's
/// definition as rule context.
fn cited(n: u64, head: u64) -> Value {
    let mut body = proposal(n, head, LEG_A, category(LEG_A));
    body["operation"]["value"]["context"] = json!([id(CATEGORY)]);
    body
}

/// Previews `cited(n, head)` on `agent` and submits it as session `on` with
/// no approval text, which commits it as commit `head + 1`, and returns the
/// result.
fn propose(agent: u64, on: u64, n: u64, head: u64) -> Value {
    let body = cited(n, head);
    let answer = send(agent, previewing(body.clone()));
    assert_eq!(answer["kind"], "Preview", "{answer}");
    let answer = send_bytes(agent, &unapproved(body, on));
    committed(&answer, n, head + 1);
    answer
}

/// Checks that `session`'s preview of command `n` at `head`, a proposal for
/// `leg`, gets the refusal that command `n + 1`, a proposal for missing leg
/// 999, gets, apart from the leg it names, and returns that refusal.
fn refused_as_missing(session: u64, n: u64, head: u64, leg: u64) -> Value {
    let hidden = send(session, previewing(proposal(n, head, leg, category(leg))));
    let missing = send(
        session,
        previewing(proposal(n + 1, head, 999, category(999))),
    );
    let named = fixture::id::<currents_types::ids::LegId>(999);
    assert_eq!(missing, error(EngineError::refused("legs").naming(named)));
    let renamed = hidden.to_string().replace(&id(leg), &id(999));
    assert_eq!(serde_json::from_str::<Value>(&renamed).unwrap(), missing);
    missing
}

#[test]
fn cur_040_2() {
    let _serial = serial();
    let home = Home::new();
    let (service, app) = defined(&home);
    let agent = bind(
        service,
        AGENT,
        2,
        agent_scope(json!({"Only": [account_id(A)]})),
    );
    let answer = propose(agent, 2, 50, 7);
    // The commit's one record is the proposal the owner adopts below.
    let records = answer["value"]["effects"]["records"].as_array().unwrap();
    let [recorded] = records.as_slice() else {
        panic!("one record: {answer}")
    };

    // The proposal sets no category on L.
    let listed = legs(app, 8, &[]);
    let leg = listed.iter().find(|item| item["leg"] == id(LEG_A)).unwrap();
    assert_eq!(leg["organization"], json!([]), "{leg}");
    assert_eq!(legs(app, 8, &[CATEGORY]), Vec::<Value>::new());

    // The agent cannot adopt its proposal, and no other client can commit
    // the agent's command.
    unauthorized(send(agent, previewing(adopting(51, 8, recorded))));
    let cli = bind(service, CLI, 3, full());
    unauthorized(send_bytes(cli, &submitting(cited(50, 7), 3, "synthetic")));

    // The owner adopts it only with an approval.
    let adoption = adopting(52, 8, recorded);
    let answer = send(app, previewing(adoption.clone()));
    assert_eq!(answer["kind"], "Preview", "{answer}");
    unauthorized(send_bytes(app, &unapproved(adoption.clone(), 1)));
    committed(
        &send_bytes(app, &submitting(adoption, 1, "synthetic")),
        52,
        9,
    );
    let categorized = legs(app, 9, &[CATEGORY]);
    assert_eq!(categorized.len(), 1, "{categorized:?}");
    assert_eq!(categorized[0]["leg"], id(LEG_A));
    finish(service);
}

#[test]
fn cur_040_proposal_scope() {
    let _serial = serial();
    let home = Home::new();
    let (service, app) = defined(&home);
    let agent = bind(
        service,
        AGENT,
        2,
        agent_scope(json!({"Only": [account_id(A)]})),
    );

    // A leg on hidden account B gets the refusal a leg that does not exist
    // gets, which names the leg for a session that reads every account too.
    let missing = refused_as_missing(agent, 53, 7, LEG_B);
    let every = send(app, previewing(proposal(57, 7, 999, category(999))));
    assert_eq!(every, missing);

    // So does a hidden leg in the rule context, and an input whose
    // observation backs a hidden leg, beside a missing record.
    let citing = |n: u64, field: &str, value: Value| {
        let mut body = proposal(n, 7, LEG_A, category(LEG_A));
        body["operation"]["value"][field] = json!([value]);
        send(agent, previewing(body))
    };
    let hidden = citing(58, "context", json!(id(LEG_B)));
    let missing = citing(59, "context", json!(id(999)));
    let record = fixture::id::<currents_types::ids::RecordId>(999);
    assert_eq!(
        missing,
        error(EngineError::refused("context").naming(record))
    );
    let renamed = hidden.to_string().replace(&id(LEG_B), &id(999));
    assert_eq!(serde_json::from_str::<Value>(&renamed).unwrap(), missing);
    let input = |observation: u64| json!({"leg": id(LEG_A), "observation": id(observation), "name": "memo", "text": "x"});
    let hidden = citing(60, "inputs", input(240));
    let missing = citing(61, "inputs", input(999));
    let observation = fixture::id::<currents_types::ids::ObservationId>(999);
    assert_eq!(
        missing,
        error(EngineError::refused("inputs").naming(observation))
    );
    let renamed = hidden.to_string().replace(&id(240), &id(999));
    assert_eq!(serde_json::from_str::<Value>(&renamed).unwrap(), missing);

    // A producer output that names a grant gets the engine's refusal.
    let grant = json!({"kind": "Grant", "value": id(900)});
    let refused = send(agent, previewing(proposal(55, 7, LEG_A, grant)));
    assert_eq!(refused, error(EngineError::refused("outputs")));

    // The agent's next session reads no account, so it cannot read the
    // committed proposal's result, which the first session still reads.
    let answer = propose(agent, 2, 56, 7);
    let digest = &answer["value"]["digest"];
    committed(&result(agent, 56, digest), 56, 8);
    let blind = bind(service, AGENT, 3, agent_scope(json!({"Only": []})));
    unauthorized(result(blind, 56, digest));

    // A session that does not read has no readable account, even when its
    // accounts are Every.
    let unread = json!({
        "reads": false, "accounts": "Every", "operations": {"Only": ["ProposeOrganization"]},
        "approves": false,
    });
    refused_as_missing(bind(service, AGENT, 4, unread), 68, 8, LEG_A);
    finish(service);
}

/// Command `n` at `head`: the owner's agent grant after version `prior`
/// that reads `reads` and allows proposals when `proposals` is set.
fn access(n: u64, head: u64, prior: Option<u32>, reads: Value, proposals: bool) -> Value {
    json!({
        "command_id": id(n), "dataset_id": DATASET, "expected_head": head.to_string(),
        "protocol_version": 1, "operation": {"kind": "SetAgentAccess", "value": {
            "prior_version": prior, "reads": reads, "proposals": proposals,
        }},
    })
}

/// The grant's read list of `accounts`.
fn reading(accounts: &[u32]) -> Value {
    let accounts: Vec<Value> = accounts.iter().map(|n| account_id(*n)).collect();
    json!({"kind": "Accounts", "value": accounts})
}

/// Commits `body`, command `n` previewed on the app's session 1, as commit
/// `seq`.
fn grant(app: u64, n: u64, body: Value, seq: u64) {
    let answer = send(app, previewing(body.clone()));
    assert_eq!(answer["kind"], "Preview", "{answer}");
    committed(&send_bytes(app, &submitting(body, 1, "synthetic")), n, seq);
}

#[test]
fn cur_040_agent_grant() {
    let _serial = serial();
    let home = Home::new();
    let (service, app) = defined(&home);
    // Without a grant, an agent session reads and proposes nothing.
    let none = bind(service, AGENT, 2, json!("Agent"));
    unauthorized(send(none, query(7, "2026-11-09T12:00:00Z")));
    unauthorized(send(none, previewing(cited(50, 7))));

    // The owner's grant needs an approval like any owner command.
    let body = access(60, 7, None, reading(&[A]), true);
    let answer = send(app, previewing(body.clone()));
    assert_eq!(answer["kind"], "Preview", "{answer}");
    unauthorized(send_bytes(app, &unapproved(body.clone(), 1)));
    committed(&send_bytes(app, &submitting(body, 1, "synthetic")), 60, 8);

    // A new agent session reads A's legs and proposes for one, and it
    // cannot change its own grant.
    let agent = bind(service, AGENT, 3, json!("Agent"));
    assert_eq!(listed(agent, 8), [account_id(A)]);
    propose(agent, 3, 61, 8);
    let regrant = access(62, 9, Some(1), reading(&[A, B]), true);
    unauthorized(send(agent, previewing(regrant)));
    finish(service);
}

#[test]
fn cur_040_grant_change() {
    let _serial = serial();
    let home = Home::new();
    let (service, app) = defined(&home);
    grant(app, 60, access(60, 7, None, reading(&[A, B]), true), 8);
    let agent = bind(service, AGENT, 2, json!("Agent"));
    let body = proposal(63, 8, LEG_B, category(LEG_B));
    assert_eq!(send(agent, previewing(body.clone()))["kind"], "Preview");
    let answer = send_bytes(agent, &unapproved(body, 2));
    committed(&answer, 63, 9);
    let digest = &answer["value"]["digest"];

    // A new grant revokes the agent's session, and the app's stays bound.
    grant(app, 64, access(64, 9, Some(1), reading(&[A]), true), 10);
    unauthorized(send(agent, query(10, "2026-11-09T12:00:00Z")));
    assert_eq!(listed(app, 10), [account_id(A), account_id(B)]);
    let renewed = bind(service, AGENT, 3, json!("Agent"));
    assert_eq!(listed(renewed, 10), [account_id(A)]);
    unauthorized(result(renewed, 63, digest));

    // A grant that reads nothing and allows proposals leaves no readable
    // leg: a leg on A gets the refusal a leg that does not exist gets.
    grant(
        app,
        65,
        access(65, 10, Some(2), json!({"kind": "Off"}), true),
        11,
    );
    let blind = bind(service, AGENT, 4, json!("Agent"));
    unauthorized(send(blind, query(11, "2026-11-09T12:00:00Z")));
    refused_as_missing(blind, 66, 11, LEG_A);
    finish(service);
}
