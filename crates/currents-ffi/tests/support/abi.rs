//! The C ABI harness the FFI request tests share: wrappers that call the
//! exported functions with live memory, a temporary home, and synthetic
//! command and request helpers. All data is synthetic.
use currents_ffi::{Status, currents_close_v1 as close, currents_release_v1 as release};
use currents_protocol::{RequestV1, encode_request};
use serde_json::{Value, json};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Scratch directories carry only the process ID, so tests that launch a
/// service take turns.
pub static SERIAL: Mutex<()> = Mutex::new(());
pub fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

pub const DATASET: &str = "00000000-0000-0000-0000-000003400004";

/// The synthetic ID that ends in `n`.
pub fn id(n: u64) -> String {
    format!("00000000-0000-0000-0000-{n:012}")
}

/// Safe wrappers that call the exported functions with live memory.
#[expect(
    unsafe_code,
    reason = "the test calls the exported C functions with live slices"
)]
pub mod c {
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
    pub fn pending(session: u64, request: &[u8]) -> (Status, u64) {
        let mut buffer = 0;
        // SAFETY: as above.
        let status = unsafe {
            currents_pending_approval_v1(session, request.as_ptr(), request.len(), &mut buffer)
        };
        (status, buffer)
    }
    pub fn approve(session: u64, request: &[u8]) -> Status {
        // SAFETY: as above.
        unsafe { currents_approve_v1(session, request.as_ptr(), request.len()) }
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
/// A temporary home whose `Library/Application Support` is the private root.
pub struct Home(pub tempfile::TempDir);
impl Home {
    pub fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir_all(home.support()).unwrap();
        home
    }
    pub fn support(&self) -> std::path::PathBuf {
        self.0.path().join("Library/Application Support")
    }
    /// Opens this home's dataset in `mode`.
    pub fn open(&self, mode: &str) -> u64 {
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

/// The bind context of session `n` for client `client` with `scope`.
pub fn context(client: u64, n: u64, scope: Value) -> Value {
    json!({
        "authenticated_client": id(client), "session": id(n), "grant_id": id(900), "scope": scope,
    })
}

/// Binds session `n` for `client` with `scope` on `service`.
pub fn bind(service: u64, client: u64, n: u64, scope: Value) -> u64 {
    let context = serde_json::to_vec(&context(client, n, scope)).unwrap();
    let (status, session) = c::bind(service, &context);
    assert_eq!(status, Status::Ok);
    session
}

/// The scope the app and the CLI hold.
pub fn full() -> Value {
    json!({"reads": true, "accounts": "Every", "operations": "Every", "approves": false})
}

/// Checks that `response` is an `unauthorized` refusal that asks the
/// client to authenticate, and returns it.
pub fn unauthorized(response: Value) -> Value {
    assert_eq!(response["kind"], "Error", "{response}");
    assert_eq!(response["value"]["class"], "unauthorized", "{response}");
    assert_eq!(
        response["value"]["next_action"], "authenticate",
        "{response}"
    );
    response
}

/// Copies `buffer` whole and releases it.
pub fn take(session: u64, buffer: u64) -> Value {
    let mut bytes = vec![0; 1 << 20];
    let (status, written) = c::copy(session, buffer, &mut bytes);
    assert_eq!(status, Status::Ok);
    assert_eq!(release(session, buffer), Status::Ok);
    serde_json::from_slice(&bytes[..written]).unwrap()
}

/// Sends the `RequestV1` in `request` on `session` and returns the response.
pub fn send(session: u64, request: Value) -> Value {
    let request: RequestV1 = serde_json::from_value(request).unwrap();
    send_bytes(session, &encode_request(&request).unwrap())
}
pub fn send_bytes(session: u64, request: &[u8]) -> Value {
    let (status, buffer) = c::dispatch(session, request);
    assert_eq!(status, Status::Ok);
    take(session, buffer)
}

/// The class of the error `response` holds.
pub fn refusal(response: &Value) -> &str {
    assert_eq!(response["kind"], "Error", "{response}");
    response["value"]["class"].as_str().unwrap()
}

/// A command `n` at commit `head` that adds category `n`. The domain
/// refuses a dataset policy until a record exists to name.
pub fn body(n: u64, head: u64) -> Value {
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
pub fn preview(session: u64, n: u64, head: u64) -> Value {
    let response = send(session, json!({"kind": "Preview", "value": body(n, head)}));
    assert_eq!(response["kind"], "Preview", "{response}");
    response["value"]["digest"].clone()
}

/// The encoded `Submit` of command `n` at `head`, authorized as session `on`
/// with the synthetic approver's approval text.
pub fn submit(n: u64, head: u64, on: u64) -> Vec<u8> {
    submitting(body(n, head), on, "synthetic")
}

/// The encoded `Submit` of `body`, authorized as session `on` with
/// approval text `approval`.
pub fn submitting(body: Value, on: u64, approval: &str) -> Vec<u8> {
    let authorization = json!({"session": id(on), "capability": "", "approval": approval});
    let request =
        json!({"kind": "Submit", "value": {"body": body, "authorization": authorization}});
    encode_request(&serde_json::from_value(request).unwrap()).unwrap()
}

/// Asks `session` for command `n`'s result.
pub fn result(session: u64, n: u64, digest: &Value) -> Value {
    let lookup = json!({"command_id": id(n), "dataset_id": DATASET, "digest": digest});
    send(
        session,
        json!({"kind": "GetCommandResult", "value": lookup}),
    )
}

/// Checks that `response` reports command `n` committed as commit `seq`.
pub fn committed(response: &Value, n: u64, seq: u64) {
    assert_eq!(response["kind"], "Result", "{response}");
    let result = &response["value"];
    assert_eq!(result["command_id"], id(n));
    assert_eq!(result["state"], "Committed");
    assert_eq!(result["commit"], seq.to_string());
}

/// Checks that `service` holds no live buffer, then closes it.
pub fn finish(service: u64) {
    assert_eq!(c::live(service), 0);
    assert_eq!(close(service), Status::Ok);
}
