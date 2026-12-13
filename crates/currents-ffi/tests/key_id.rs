//! CUR-035: the owner host reads a dataset's active key ID from its
//! `CURRENT` marker through the C ABI. The test runs under a temporary
//! `Library/Application Support` directory. All data is synthetic.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;

use currents_ffi::{Status, currents_active_key_id_v1, currents_close_v1, currents_owner_open_v1};
use currents_service::{OwnerDataset, OwnerKeyIdV1};
use refusal::refuses;
use std::path::Path;

const DATASET: &str = "00000000-0000-0000-0000-000003500001";
/// The key ID the dataset is created under.
const KEY_ID: [u8; 16] = [0x35; 16];
/// A value no call writes, to show that a refused call wrote nothing.
const UNWRITTEN: [u8; 16] = [0xEE; 16];

fn request(support: &Path) -> serde_json::Value {
    serde_json::json!({"application_support": support.to_str().unwrap(), "dataset_id": DATASET})
}

/// Calls `currents_active_key_id_v1` with `request`, and returns the status
/// and the key ID it wrote.
#[expect(
    unsafe_code,
    reason = "the test calls the exported C function with a live request and output"
)]
fn key_id(request: &serde_json::Value) -> (Status, [u8; 16]) {
    let request = serde_json::to_vec(request).unwrap();
    let mut out = UNWRITTEN;
    // SAFETY: the request is live for its length and the output holds 16
    // writable bytes.
    let status =
        unsafe { currents_active_key_id_v1(request.as_ptr(), request.len(), out.as_mut_ptr()) };
    (status, out)
}

/// Creates the dataset under `support` with `KEY_ID`, and returns its
/// service handle.
#[expect(
    unsafe_code,
    reason = "the test calls the exported C function with a live request, key and output"
)]
fn create(support: &Path) -> u64 {
    let mut open = request(support);
    open["key_id"] = serde_json::json!("35".repeat(16));
    open["mode"] = serde_json::json!("Create");
    let open = serde_json::to_vec(&open).unwrap();
    let key = [0x10; 32];
    let mut service = 0;
    // SAFETY: the request and key are live for their lengths and the output
    // is a live `u64`.
    let status = unsafe {
        currents_owner_open_v1(
            open.as_ptr(),
            open.len(),
            key.as_ptr(),
            key.len(),
            &raw mut service,
        )
    };
    assert_eq!(status, Status::Ok);
    service
}

#[test]
fn cur_035_active_key_id() {
    let home = tempfile::tempdir().unwrap();
    let support = home.path().join("Library/Application Support");
    std::fs::create_dir_all(&support).unwrap();
    let request = request(&support);

    // No dataset: the call refuses and writes nothing, and the refusal
    // names the dataset.
    assert_eq!(key_id(&request), (Status::Refused, UNWRITTEN));
    let decoded: OwnerKeyIdV1 = serde_json::from_value(request.clone()).unwrap();
    refuses(OwnerDataset::active_key_id(&decoded), "dataset_id");

    // The key ID the marker names, while the dataset is open and after.
    let service = create(&support);
    assert_eq!(key_id(&request), (Status::Ok, KEY_ID));
    assert_eq!(currents_close_v1(service), Status::Ok);
    assert_eq!(key_id(&request), (Status::Ok, KEY_ID));

    // A damaged marker is a failure, not a missing dataset.
    let current = support.join("Currents").join(DATASET).join("CURRENT");
    std::fs::write(&current, b"{}").unwrap();
    assert_eq!(key_id(&request), (Status::ServiceFailed, UNWRITTEN));

    // A request with a field it does not name does not decode.
    let mut extra = request.clone();
    extra["key_id"] = serde_json::json!("35".repeat(16));
    assert_eq!(key_id(&extra), (Status::InvalidArgument, UNWRITTEN));
}
