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
    let imports =
        json!({"reads": false, "operations": {"Only": ["PublishImport"]}, "approves": false});
    let importer = bind(service, IMPORTER, 1, imports);
    unauthorized(send(importer, query(0, "2026-11-09T12:00:00Z")));
    unauthorized(send(importer, previewing(policy)));
    let staged = send(importer, chunk());
    assert_eq!(staged["kind"], "Staged", "{staged}");
    assert_eq!(staged["value"]["received"], "1", "{staged}");

    let nothing = json!({"reads": false, "operations": {"Only": []}, "approves": false});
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
    added["scope"]["accounts"] = json!([]);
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

    let imports =
        json!({"reads": false, "operations": {"Only": ["PublishImport"]}, "approves": false});
    let nothing = json!({"reads": false, "operations": {"Only": []}, "approves": false});
    unauthorized(send(bind(service, IMPORTER, 2, imports), directory(None)));
    unauthorized(send(bind(service, 803, 3, nothing), directory(None)));

    assert_eq!(advance_clock(service, LIFETIME), Status::Ok);
    unauthorized(send(app, directory(None)));
    let renewed = bind(service, APP, 4, full());
    let answer = send(renewed, directory(None));
    assert_eq!(answer["kind"], "Directory", "{answer}");
    finish(service);
}
