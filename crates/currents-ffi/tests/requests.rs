//! CUR-034: the owner host binds sessions and sends requests on them through
//! the C ABI, and copies and releases each response buffer once. Each test
//! runs under a temporary `Library/Application Support` directory and ends
//! with no live buffer. All data is synthetic.
use currents_ffi::{Fault, Status, arm_fault, hold_recovery, recovery_held};
use currents_protocol::{RequestV1, encode_request};
use serde_json::{Value, json};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Scratch directories carry only the process ID, so tests that launch a
/// service take turns.
static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

const DATASET: &str = "00000000-0000-0000-0000-000003400004";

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
        let key = [0x10; 32];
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
    pub fn dispatch(session: u64, request: &[u8]) -> (Status, u64) {
        let mut buffer = 0;
        // SAFETY: as above.
        let status =
            unsafe { currents_dispatch_v1(session, request.as_ptr(), request.len(), &mut buffer) };
        (status, buffer)
    }
    pub fn maintain(session: u64, request: &[u8]) -> (Status, u64) {
        let mut buffer = 0;
        // SAFETY: as above.
        let status =
            unsafe { currents_maintain_v1(session, request.as_ptr(), request.len(), &mut buffer) };
        (status, buffer)
    }
    pub fn copy(session: u64, buffer: u64, destination: &mut [u8]) -> (Status, usize) {
        let mut written = 0;
        // SAFETY: as above.
        let status = unsafe {
            currents_copy_v1(
                session,
                buffer,
                destination.as_mut_ptr(),
                destination.len(),
                &mut written,
            )
        };
        (status, written)
    }
    pub fn live(service: u64) -> usize {
        let mut count = usize::MAX;
        // SAFETY: as above.
        assert_eq!(
            unsafe { currents_live_buffers_v1(service, &mut count) },
            Status::Ok
        );
        count
    }
}
use currents_ffi::{
    currents_begin_lock_v1 as begin_lock, currents_close_v1 as close,
    currents_release_v1 as release, currents_revoke_session_v1 as revoke,
};

/// A temporary home whose `Library/Application Support` is the private root.
struct Home(tempfile::TempDir);
impl Home {
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir_all(home.support()).unwrap();
        home
    }
    fn support(&self) -> std::path::PathBuf {
        self.0.path().join("Library/Application Support")
    }
    /// Opens this home's dataset in `mode`.
    fn open(&self, mode: &str) -> u64 {
        let request = json!({
            "application_support": self.support().to_str().unwrap(),
            "dataset_id": DATASET,
            "key_id": "10".repeat(16),
            "mode": mode,
        });
        let (status, service) = c::open(&serde_json::to_vec(&request).unwrap());
        assert_eq!(status, Status::Ok);
        service
    }
}

/// The context of session `n`, whose client, grant and app-kind scope every
/// session shares.
fn context(n: u64) -> Value {
    json!({
        "authenticated_client": id(800), "session": id(n), "grant_id": id(900),
        "scope": {"reads": true, "operations": "Every"},
    })
}

/// Binds session `n` on `service`.
fn bind(service: u64, n: u64) -> u64 {
    let (status, session) = c::bind(service, &serde_json::to_vec(&context(n)).unwrap());
    assert_eq!(status, Status::Ok);
    session
}

/// Copies `buffer` whole and releases it.
fn take(session: u64, buffer: u64) -> Value {
    let mut bytes = vec![0; 1 << 20];
    let (status, written) = c::copy(session, buffer, &mut bytes);
    assert_eq!(status, Status::Ok);
    assert_eq!(release(session, buffer), Status::Ok);
    serde_json::from_slice(&bytes[..written]).unwrap()
}

/// Sends the `RequestV1` in `request` on `session` and returns the response.
fn send(session: u64, request: Value) -> Value {
    let request: RequestV1 = serde_json::from_value(request).unwrap();
    send_bytes(session, &encode_request(&request).unwrap())
}
fn send_bytes(session: u64, request: &[u8]) -> Value {
    let (status, buffer) = c::dispatch(session, request);
    assert_eq!(status, Status::Ok);
    take(session, buffer)
}

/// The class of the error `response` holds.
fn refusal(response: &Value) -> &str {
    assert_eq!(response["kind"], "Error", "{response}");
    response["value"]["class"].as_str().unwrap()
}

/// A command `n` at commit `head` that adds category `n`. The domain
/// refuses a dataset policy until a record exists to name.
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

/// Previews command `n` at `head` on `session`, which must answer, and
/// returns the command's digest.
fn preview(session: u64, n: u64, head: u64) -> Value {
    let response = send(session, json!({"kind": "Preview", "value": body(n, head)}));
    assert_eq!(response["kind"], "Preview", "{response}");
    response["value"]["digest"].clone()
}

/// The encoded `Submit` of command `n` at `head`, authorized as session `on`.
fn submit(n: u64, head: u64, on: u64) -> Vec<u8> {
    let authorization = json!({"session": id(on), "capability": "", "approval": "synthetic"});
    let request =
        json!({"kind": "Submit", "value": {"body": body(n, head), "authorization": authorization}});
    encode_request(&serde_json::from_value(request).unwrap()).unwrap()
}

/// Asks `session` for command `n`'s result.
fn result(session: u64, n: u64, digest: &Value) -> Value {
    let lookup = json!({"command_id": id(n), "dataset_id": DATASET, "digest": digest});
    send(
        session,
        json!({"kind": "GetCommandResult", "value": lookup}),
    )
}

/// Checks that `response` reports command `n` committed as commit `seq`.
fn committed(response: &Value, n: u64, seq: u64) {
    assert_eq!(response["kind"], "Result", "{response}");
    let result = &response["value"];
    assert_eq!(result["command_id"], id(n));
    assert_eq!(result["state"], "Committed");
    assert_eq!(result["commit"], seq.to_string());
}

/// Checks that `service` holds no live buffer, then closes it.
fn finish(service: u64) {
    assert_eq!(c::live(service), 0);
    assert_eq!(close(service), Status::Ok);
}

#[test]
fn cur_034_session_binding() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let (session, other) = (bind(service, 1), bind(service, 2));
    preview(session, 10, 0);

    let foreign = send_bytes(session, &submit(10, 0, 2));
    assert_eq!(refusal(&foreign), "unauthorized");
    let request: Value = serde_json::from_slice(&submit(10, 0, 1)).unwrap();
    for field in ["actor", "client", "grant_id"] {
        let mut added = request.clone();
        added["value"][field] = json!(id(800));
        let refused = send_bytes(session, &serde_json::to_vec(&added).unwrap());
        assert_eq!(refusal(&refused), "invalid_reference", "{field}");
    }
    // The head is still 0, so a preview at 0 answers.
    preview(other, 11, 0);

    assert_eq!(revoke(service, session), Status::Ok);
    assert_eq!(
        c::dispatch(session, &submit(10, 0, 1)).0,
        Status::InvalidHandle
    );
    let mut unknown = context(3);
    unknown["actor"] = json!(id(800));
    let (status, _) = c::bind(service, &serde_json::to_vec(&unknown).unwrap());
    assert_eq!(status, Status::InvalidArgument);
    finish(service);
}

#[test]
fn cur_034_buffer_ownership() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let (session, other) = (bind(service, 1), bind(service, 2));
    let (status, buffer) = c::dispatch(session, &submit(10, 0, 1));
    assert_eq!(status, Status::Ok);

    let mut exact = vec![0; 1];
    let (status, needed) = c::copy(session, buffer, &mut exact);
    assert_eq!((status, c::live(service)), (Status::BufferTooSmall, 1));
    exact.resize(needed, 0);
    assert_eq!(c::copy(session, buffer, &mut exact), (Status::Ok, needed));
    let mut wide = vec![0; needed + 8];
    assert_eq!(c::copy(session, buffer, &mut wide), (Status::Ok, needed));
    assert_eq!(wide[..needed], exact[..]);
    assert_eq!(c::copy(other, buffer, &mut wide).0, Status::InvalidHandle);

    assert_eq!(release(other, buffer), Status::InvalidHandle);
    assert_eq!(release(session, buffer), Status::Ok);
    assert_eq!(release(session, buffer), Status::InvalidHandle);
    finish(service);
}

#[test]
fn cur_034_close_revokes_sessions() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let session = bind(service, 1);
    let request = submit(10, 0, 1);
    let (status, buffer) = c::dispatch(session, &request);
    assert_eq!((status, c::live(service)), (Status::Ok, 1));

    assert_eq!(close(service), Status::Ok);
    assert_eq!(c::live(service), 0);
    assert_eq!(c::dispatch(session, &request).0, Status::InvalidHandle);
    assert_eq!(
        c::copy(session, buffer, &mut [0; 64]).0,
        Status::InvalidHandle
    );
    assert_eq!(release(session, buffer), Status::InvalidHandle);
    assert_eq!(revoke(service, session), Status::InvalidHandle);
}

#[test]
fn cur_034_rust_postdispatch_faults() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let faults = [Fault::Allocation, Fault::Copy, Fault::Release];
    for (head, fault) in (0..).zip(faults) {
        let (n, on) = (20 + head, 30 + head);
        let session = bind(service, on);
        let digest = preview(session, n, head);
        assert_eq!(arm_fault(service, fault), Status::Ok);
        let (status, buffer) = c::dispatch(session, &submit(n, head, on));
        let status = match fault {
            Fault::Allocation => status,
            Fault::Copy => c::copy(session, buffer, &mut [0; 1 << 16]).0,
            _ => {
                assert_eq!(c::copy(session, buffer, &mut [0; 1 << 16]).0, Status::Ok);
                release(session, buffer)
            }
        };
        assert_eq!(status, Status::ResultUnknown);
        assert_eq!(c::live(service), 0);

        committed(&result(bind(service, 40 + head), n, &digest), n, head + 1);
        committed(&send_bytes(session, &submit(n, head, on)), n, head + 1);
    }
    finish(service);

    let reopened = home.open("Open");
    preview(bind(reopened, 50), 60, 3);
    finish(reopened);
}

#[test]
fn cur_034_panic_boundary() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let session = bind(service, 1);
    let digest = preview(session, 10, 0);
    committed(&send_bytes(session, &submit(10, 0, 1)), 10, 1);

    assert_eq!(arm_fault(service, Fault::Authenticate), Status::Ok);
    let retry = submit(10, 0, 1);
    assert_eq!(c::dispatch(session, &retry).0, Status::ServiceFailed);
    assert_eq!(c::dispatch(session, &retry).0, Status::InvalidHandle);
    assert_eq!(c::live(service), 0);
    assert_eq!(close(service), Status::InvalidHandle);

    let reopened = home.open("Open");
    committed(&result(bind(reopened, 2), 10, &digest), 10, 1);
    finish(reopened);
}

#[test]
fn cur_034_maintain_rebuild() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let session = bind(service, 1);
    let maintain = |request: Value| {
        let (status, buffer) = c::maintain(session, &serde_json::to_vec(&request).unwrap());
        assert_eq!(status, Status::Ok);
        take(session, buffer)
    };
    let rebuilt = maintain(json!({"kind": "Rebuild", "value": {"dataset_id": DATASET}}));
    assert_eq!(rebuilt["kind"], "Rebuilt", "{rebuilt}");
    let export = maintain(json!({"kind": "Export", "value": {
        "basis": {"dataset_id": DATASET,
            "effective_scope": {"basis": "Effective", "end": null, "start": null},
            "evaluation_instant": "2026-11-09T12:00:00Z", "query_semantics_version": 1,
            "selection_policy_version": 1, "through_commit": "0", "unit_catalog_version": 1},
        "destination": home.0.path().join("archive").to_str().unwrap(),
    }}));
    assert_eq!(refusal(&export), "locked");
    finish(service);
}

#[test]
fn cur_034_begin_lock_cancels_check() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let session = bind(service, 1);
    let rebuild =
        serde_json::to_vec(&json!({"kind": "Rebuild", "value": {"dataset_id": DATASET}})).unwrap();
    assert_eq!(hold_recovery(service, true), Status::Ok);
    let running = std::thread::spawn({
        let rebuild = rebuild.clone();
        move || c::maintain(session, &rebuild)
    });
    let mut tries = 0;
    while recovery_held(service) == 0 {
        assert!(tries < 1000, "the rebuild never reached the hold");
        tries += 1;
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // The held replay holds the writer lock and waits for a cancel, so a
    // begin-lock that needed the lock or waited for the call would hang.
    assert!(!running.is_finished());
    assert_eq!(begin_lock(service), Status::Ok);
    let (status, buffer) = running.join().unwrap();
    assert_eq!(status, Status::Ok);
    assert_eq!(refusal(&take(session, buffer)), "canceled");

    assert_eq!(begin_lock(service), Status::Ok);
    finish(service);
    for closed in [service, 0] {
        assert_eq!(begin_lock(closed), Status::InvalidHandle);
    }

    let reopened = home.open("Open");
    let session = bind(reopened, 2);
    let (status, buffer) = c::maintain(session, &rebuild);
    assert_eq!(status, Status::Ok);
    let rebuilt = take(session, buffer);
    assert_eq!(rebuilt["kind"], "Rebuilt", "{rebuilt}");
    finish(reopened);
}
