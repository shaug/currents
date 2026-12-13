//! CUR-036: each session the owner host binds holds a capability that lists
//! what it may send and expires an hour after the bind, and a command's
//! result goes only to the client that submitted it. Each test opens one
//! synthetic dataset under a temporary `Library/Application Support`
//! directory and sends its requests through the C ABI.
use currents_ffi::{Status, advance_clock, currents_close_v1 as close};
use currents_protocol::{RequestV1, encode_request};
use currents_types::time::{OffsetDateTime, RecordedInstant};
use serde_json::{Value, json};
use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Scratch directories carry only the process ID, so tests that launch a
/// service take turns.
static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

const DATASET: &str = "00000000-0000-0000-0000-000003600002";
/// A capability's lifetime, in seconds.
const LIFETIME: u64 = 60 * 60;
/// The client IDs of the app, the CLI and the importer.
const APP: u64 = 800;
const CLI: u64 = 801;
const IMPORTER: u64 = 802;

/// The synthetic ID that ends in `n`.
fn id(n: u64) -> String {
    format!("00000000-0000-0000-0000-{n:012}")
}

/// Safe wrappers that call the exported functions with live memory.
#[expect(
    unsafe_code,
    reason = "the test calls the exported C functions with live slices"
)]
mod c {
    use currents_ffi::*;

    pub fn open(request: &[u8]) -> (Status, u64) {
        let key = [0x36; 32];
        let mut service = 0;
        // SAFETY: each pointer points to its length in live memory.
        let status = unsafe {
            currents_owner_open_v1(
                request.as_ptr(),
                request.len(),
                key.as_ptr(),
                key.len(),
                &mut service,
            )
        };
        (status, service)
    }
    pub fn bind(service: u64, context: &[u8]) -> (Status, u64) {
        let mut session = 0;
        // SAFETY: as above.
        let status = unsafe {
            currents_bind_session_v1(service, context.as_ptr(), context.len(), &mut session)
        };
        (status, session)
    }
    /// Sends `request` on `session` and returns the response bytes.
    pub fn send(session: u64, request: &[u8]) -> Vec<u8> {
        let mut buffer = 0;
        // SAFETY: as above.
        let status =
            unsafe { currents_dispatch_v1(session, request.as_ptr(), request.len(), &mut buffer) };
        assert_eq!(status, Status::Ok);
        let mut bytes = vec![0; 1 << 20];
        let mut written = 0;
        // SAFETY: as above.
        let status = unsafe {
            currents_copy_v1(
                session,
                buffer,
                bytes.as_mut_ptr(),
                bytes.len(),
                &mut written,
            )
        };
        assert_eq!(status, Status::Ok);
        assert_eq!(currents_release_v1(session, buffer), Status::Ok);
        bytes.truncate(written);
        bytes
    }
}

/// Opens a new dataset under `home`.
fn open(home: &tempfile::TempDir) -> u64 {
    let support = home.path().join("Library/Application Support");
    std::fs::create_dir_all(&support).unwrap();
    let request = json!({
        "application_support": support.to_str().unwrap(),
        "dataset_id": DATASET, "key_id": "36".repeat(16), "mode": "Create",
    });
    let (status, service) = c::open(&serde_json::to_vec(&request).unwrap());
    assert_eq!(status, Status::Ok);
    service
}

/// The bind context of session `n` for client `client` with `scope`.
fn context(client: u64, n: u64, scope: Value) -> Value {
    json!({
        "authenticated_client": id(client), "session": id(n), "grant_id": id(900), "scope": scope,
    })
}

/// Binds session `n` for `client` with `scope` on `service`.
fn bind(service: u64, client: u64, n: u64, scope: Value) -> u64 {
    let context = serde_json::to_vec(&context(client, n, scope)).unwrap();
    let (status, session) = c::bind(service, &context);
    assert_eq!(status, Status::Ok);
    session
}

/// The scope the app and the CLI hold.
fn full() -> Value {
    json!({"reads": true, "operations": "Every"})
}

/// Sends the `RequestV1` in `request` on `session` and returns the response.
fn send(session: u64, request: Value) -> Value {
    let request: RequestV1 = serde_json::from_value(request).unwrap();
    serde_json::from_slice(&c::send(session, &encode_request(&request).unwrap())).unwrap()
}

/// Checks that `response` is an `unauthorized` refusal that asks the
/// client to authenticate, and returns it.
fn unauthorized(response: Value) -> Value {
    assert_eq!(response["kind"], "Error", "{response}");
    assert_eq!(response["value"]["class"], "unauthorized", "{response}");
    assert_eq!(
        response["value"]["next_action"], "authenticate",
        "{response}"
    );
    response
}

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

/// A command `n` at commit `head` that adds category `n`.
fn body(n: u64, head: u64) -> Value {
    let category = json!({
        "id": id(n), "kind": {"kind": "Category", "value": {"parent": null}},
        "revision": {"identity": id(n), "prior": null, "version": 1},
        "text": "Synthetic category",
    });
    json!({
        "command_id": id(n), "dataset_id": DATASET, "expected_head": head.to_string(),
        "protocol_version": 1,
        "operation": {"kind": "SetOrganization", "value": {"records": [category], "values": []}},
    })
}

/// The `Preview` of `body`.
fn preview(body: Value) -> Value {
    json!({"kind": "Preview", "value": body})
}

/// The `Submit` of command `n` at `head`, authorized as session `on`.
fn submit(n: u64, head: u64, on: u64) -> Value {
    let authorization = json!({"session": id(on), "capability": "", "approval": "synthetic"});
    json!({"kind": "Submit", "value": {"body": body(n, head), "authorization": authorization}})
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

/// Checks that `response` reports command `n` committed as commit `seq`.
fn committed(response: &Value, n: u64, seq: u64) {
    assert_eq!(response["kind"], "Result", "{response}");
    assert_eq!(response["value"]["command_id"], id(n));
    assert_eq!(response["value"]["state"], "Committed");
    assert_eq!(response["value"]["commit"], seq.to_string());
}

#[test]
fn cur_036_fresh_authorization_time() {
    let _serial = serial();
    let home = tempfile::tempdir().unwrap();
    let service = open(&home);
    let session = bind(service, APP, 1, full());
    // A saved basis may name an instant before the capability expires.
    let before = OffsetDateTime::now_utc() + Duration::from_secs(LIFETIME - 1);
    let before = serde_json::to_value(RecordedInstant(before)).unwrap();
    let saved = query(0, before.as_str().unwrap());
    let same = query(0, "2026-11-09T12:00:00Z");

    assert_eq!(advance_clock(service, LIFETIME - 1), Status::Ok);
    let answer = send(session, same.clone());
    assert_eq!(answer["kind"], "Query", "{answer}");
    let answer = send(session, preview(body(10, 0)));
    assert_eq!(answer["kind"], "Preview", "{answer}");
    let digest = answer["value"]["digest"].clone();

    assert_eq!(advance_clock(service, 1), Status::Ok);
    unauthorized(send(session, same.clone()));
    unauthorized(send(session, saved));
    unauthorized(send(session, submit(10, 0, 1)));
    unauthorized(send(session, lookup("GetCommandResult", 10, &digest)));

    let renewed = bind(service, APP, 2, full());
    let answer = send(renewed, same);
    assert_eq!(answer["kind"], "Query", "{answer}");
    assert_eq!(close(service), Status::Ok);
}

#[test]
fn cur_036_operation_scope() {
    let _serial = serial();
    let home = tempfile::tempdir().unwrap();
    let service = open(&home);
    let policy = json!({
        "command_id": id(20), "dataset_id": DATASET, "expected_head": "0",
        "protocol_version": 1, "operation": {"kind": "SetDatasetPolicy", "value": {
            "effective_scope": {"basis": "Effective", "end": "2026-11-09", "start": "2026-11-09"},
            "freshness_thresholds": null, "ownership_perimeter": null, "policy_id": id(21),
            "prior_version": null, "reporting_currency": null, "source_priority": null,
        }},
    });
    let imports = json!({"reads": false, "operations": {"Only": ["PublishImport"]}});
    let importer = bind(service, IMPORTER, 1, imports);
    unauthorized(send(importer, query(0, "2026-11-09T12:00:00Z")));
    unauthorized(send(importer, preview(policy)));
    let staged = send(importer, chunk());
    assert_eq!(staged["kind"], "Staged", "{staged}");
    assert_eq!(staged["value"]["received"], "1", "{staged}");

    let nothing = json!({"reads": false, "operations": {"Only": []}});
    let helper = bind(service, 803, 2, nothing.clone());
    let digest = json!("36".repeat(32));
    for request in [
        query(0, "2026-11-09T12:00:00Z"),
        preview(body(10, 0)),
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
    assert_eq!(close(service), Status::Ok);
}

#[test]
fn cur_036_4() {
    let _serial = serial();
    let home = tempfile::tempdir().unwrap();
    let service = open(&home);
    let app = bind(service, APP, 1, full());
    let digest = send(app, preview(body(10, 0)))["value"]["digest"].clone();
    committed(&send(app, submit(10, 0, 1)), 10, 1);

    // Another client with full scope learns nothing of the commit, even
    // with the command's ID and digest.
    let cli = bind(service, CLI, 2, full());
    for request in [
        lookup("GetCommandResult", 10, &digest),
        lookup("Cancel", 10, &digest),
        submit(10, 0, 2),
    ] {
        let refused = unauthorized(send(cli, request));
        assert_eq!(refused["value"]["affected_scope"], json!([]), "{refused}");
        assert!(refused["value"]["detail"].is_null(), "{refused}");
    }

    // The app's next session, as after a reconnect, reads its result.
    let reconnected = bind(service, APP, 3, full());
    let result = send(reconnected, lookup("GetCommandResult", 10, &digest));
    committed(&result, 10, 1);
    committed(&send(reconnected, submit(10, 0, 3)), 10, 1);
    assert_eq!(close(service), Status::Ok);
}
