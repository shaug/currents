//! CUR-036: the engine host admits a command's approval only when a session
//! that may approve, which only the authorization helper's sessions can,
//! approved the challenge the service published for that command. Each test
//! opens one synthetic dataset under a temporary `Library/Application
//! Support` directory and sends its requests through the C ABI.
#[path = "support/abi.rs"]
#[allow(dead_code)]
mod abi;
use abi::*;
use currents_ffi::{Status, advance_clock, currents_revoke_session_v1 as revoke};
use serde_json::{Value, json};

/// The client IDs of the app, the CLI and the authorization helper.
const APP: u64 = 800;
const CLI: u64 = 801;
const HELPER: u64 = 803;

/// The authorization helper's scope.
fn approver() -> Value {
    json!({"reads": false, "accounts": "Every", "operations": {"Only": []}, "approves": true})
}

/// The lookup of session `on`'s command `n`.
fn lookup(on: u64, n: u64) -> Vec<u8> {
    serde_json::to_vec(&json!({"session": id(on), "command_id": id(n)})).unwrap()
}

/// The challenge awaiting approval for session `on`'s command `n`, which
/// `helper`'s pending call must answer.
fn pending(helper: u64, on: u64, n: u64) -> Value {
    let (status, buffer) = c::pending(helper, &lookup(on, n));
    assert_eq!(status, Status::Ok);
    take(helper, buffer)
}

/// The approval of `pending`'s challenge and preview.
fn approval(pending: &Value) -> Value {
    json!({
        "session": pending["session"], "command_id": pending["command_id"],
        "nonce": pending["nonce"], "digest": pending["preview"]["digest"],
    })
}

/// Sends `approval` on `session`.
fn approve(session: u64, approval: &Value) -> Status {
    c::approve(session, &serde_json::to_vec(approval).unwrap())
}

/// Has `helper` approve session `on`'s command `n`.
fn approved(helper: u64, on: u64, n: u64) {
    assert_eq!(
        approve(helper, &approval(&pending(helper, on, n))),
        Status::Ok
    );
}

/// Checks that `response` is a `stale_basis` refusal.
fn stale(response: &Value) {
    assert_eq!(refusal(response), "stale_basis", "{response}");
}

#[test]
fn cur_036_2() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let cli = bind(service, CLI, 1, full());
    let helper = bind(service, HELPER, 2, approver());

    let digest = preview(cli, 10, 0);
    let shown = pending(helper, 1, 10);
    assert_eq!(shown["preview"]["digest"], digest);
    assert_eq!(shown["session"], id(1));
    assert_eq!(shown["command_id"], id(10));
    let mut forged = approval(&shown);
    forged["digest"] = json!("36".repeat(32));
    assert_eq!(approve(helper, &forged), Status::Refused);
    assert_eq!(approve(helper, &approval(&shown)), Status::Ok);
    assert_eq!(revoke(service, helper), Status::Ok);
    let by_helper = submitting(body(10, 0), 1, "helper");
    committed(&send_bytes(cli, &by_helper), 10, 1);

    // The approval was one use: the command answers its commit only.
    let helper = bind(service, HELPER, 3, approver());
    assert_eq!(c::pending(helper, &lookup(1, 10)).0, Status::Refused);
    assert_eq!(approve(helper, &approval(&shown)), Status::Refused);
    committed(&send_bytes(cli, &by_helper), 10, 1);

    // A new preview publishes a new challenge, which nobody approved.
    preview(cli, 11, 1);
    approved(helper, 1, 11);
    preview(cli, 11, 1);
    unauthorized(send_bytes(cli, &submitting(body(11, 1), 1, "helper")));

    // The approval binds the previewed body and the previewing session.
    preview(cli, 12, 1);
    approved(helper, 1, 12);
    let mut other = body(12, 1);
    other["operation"]["value"]["records"][0]["text"] = json!("Other synthetic category");
    unauthorized(send_bytes(cli, &submitting(other, 1, "helper")));
    let app = bind(service, APP, 4, full());
    stale(&send_bytes(app, &submitting(body(12, 1), 4, "helper")));

    // An approved challenge still expires 300 seconds after its issue.
    preview(cli, 13, 1);
    approved(helper, 1, 13);
    assert_eq!(advance_clock(service, 300), Status::Ok);
    stale(&send_bytes(cli, &submitting(body(13, 1), 1, "helper")));
    finish(service);
}

#[test]
fn cur_036_3() {
    let _serial = serial();
    let home = Home::new();
    let service = home.open("Create");
    let cli = bind(service, CLI, 1, full());
    let app = bind(service, APP, 2, full());
    let helper = bind(service, HELPER, 3, approver());

    preview(cli, 10, 0);
    let shown = pending(helper, 1, 10);
    for session in [cli, app] {
        assert_eq!(approve(session, &approval(&shown)), Status::Refused);
    }
    unauthorized(send_bytes(cli, &submitting(body(10, 0), 1, "approved")));
    assert_eq!(c::pending(cli, &lookup(1, 10)).0, Status::Refused);
    unauthorized(send(
        helper,
        json!({"kind": "Preview", "value": body(11, 0)}),
    ));

    let mut added = approval(&shown);
    added["actor"] = json!(id(HELPER));
    assert_eq!(approve(helper, &added), Status::InvalidArgument);
    let mut added: Value = serde_json::from_slice(&lookup(1, 10)).unwrap();
    added["actor"] = json!(id(HELPER));
    let added = serde_json::to_vec(&added).unwrap();
    assert_eq!(c::pending(helper, &added).0, Status::InvalidArgument);
    finish(service);
}
