//! CUR-034: the owner host binds sessions and sends requests on them through
//! the C ABI, and copies and releases each response buffer once. Each test
//! runs under a temporary `Library/Application Support` directory and ends
//! with no live buffer. All data is synthetic.
#[path = "support/abi.rs"]
#[allow(dead_code)]
mod abi;
use abi::*;
use currents_ffi::{
    Fault, Status, arm_fault, currents_begin_lock_v1 as begin_lock, currents_close_v1 as close,
    currents_release_v1 as release, currents_revoke_session_v1 as revoke, hold_recovery,
    recovery_held,
};
use serde_json::{Value, json};

/// The context of session `n`, whose client, grant and app-kind scope every
/// session shares.
fn context(n: u64) -> Value {
    json!({
        "authenticated_client": id(800), "session": id(n), "grant_id": id(900),
        "scope": {"reads": true, "accounts": "Every", "operations": "Every", "approves": false},
    })
}

/// Binds session `n` on `service`.
fn bind(service: u64, n: u64) -> u64 {
    let (status, session) = c::bind(service, &serde_json::to_vec(&context(n)).unwrap());
    assert_eq!(status, Status::Ok);
    session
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
