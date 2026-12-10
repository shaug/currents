//! The C ABI the owner host links. Every exported function returns a
//! [`Status`], checks its pointers, lengths and handles before it uses them,
//! and stops any panic before it reaches the caller.
mod grants;
mod handles;

use currents_protocol::decode;
use currents_service::{DatasetKey, OwnerDataset, OwnerOpenV1};
use grants::SessionGrants;
use handles::Handles;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
    sync::Arc,
};
use tokio::runtime::Runtime;
use zeroize::Zeroize;

/// What an exported function answers. Later versions append values and
/// never renumber one.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The call did what it names.
    Ok = 0,
    /// A pointer was null or misaligned, a length was out of range, or the
    /// request did not decode.
    InvalidArgument = 1,
    /// The handle names no open service.
    InvalidHandle = 2,
    /// The service refused the request.
    Refused = 3,
    /// The service failed or panicked. A panic also closes the service the
    /// call named.
    ServiceFailed = 4,
}

/// The dataset key's length in bytes.
const KEY_BYTES: usize = 32;
/// The longest open request, in bytes.
const MAX_REQUEST_BYTES: usize = 65_536;

/// An open dataset and the runtime its service runs on.
struct OpenService {
    dataset: OwnerDataset,
    runtime: Runtime,
}

/// The open services, by handle.
static SERVICES: Handles<OpenService> = Handles::new();

/// Creates or opens the dataset the JSON `OwnerOpenV1` in `request` names,
/// with the 32-byte dataset key in `key`, and writes the new service's
/// handle to `out_service`. A request the open refuses answers `Refused`
/// and writes nothing. The function copies the key and clears its own copy;
/// the caller still owns and clears `key`.
///
/// # Safety
///
/// `request` must point to `request_len` readable bytes, `key` to `key_len`
/// readable bytes and `out_service` to a writable `u64`, each for the whole
/// call. The function checks that no pointer is null and that the lengths
/// are in range, but it cannot check that the memory is valid.
#[expect(
    unsafe_code,
    reason = "C14: the exported open reads the caller's request and key and writes its handle"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_owner_open_v1(
    request: *const u8,
    request_len: usize,
    key: *const u8,
    key_len: usize,
    out_service: *mut u64,
) -> Status {
    guard(None, || {
        if request.is_null()
            || key.is_null()
            || out_service.is_null()
            || !out_service.is_aligned()
            || key_len != KEY_BYTES
            || !(1..=MAX_REQUEST_BYTES).contains(&request_len)
        {
            return Status::InvalidArgument;
        }
        // SAFETY: neither pointer is null, and the caller guarantees each
        // points to its length in readable bytes for the call.
        let (request, key) = unsafe {
            (
                slice::from_raw_parts(request, request_len),
                slice::from_raw_parts(key, key_len),
            )
        };
        match open(request, key) {
            Ok(service) => {
                // SAFETY: the pointer is not null and is aligned, and the
                // caller guarantees it is writable for the call.
                unsafe { out_service.write(service) };
                Status::Ok
            }
            Err(status) => status,
        }
    })
}

/// Closes the service `service` names, and returns after the dataset's
/// close finishes and its runtime stops. The handle names nothing after.
#[expect(
    unsafe_code,
    reason = "C14: the exported close is a C symbol; its body is safe Rust"
)]
#[unsafe(no_mangle)]
pub extern "C" fn currents_close_v1(service: u64) -> Status {
    guard(Some(service), || match SERVICES.remove(service) {
        Some(open) => shut(open),
        None => Status::InvalidHandle,
    })
}

/// Opens the dataset `request` names with `key` on a new runtime and
/// stores it under a new handle.
fn open(request: &[u8], key: &[u8]) -> Result<u64, Status> {
    let request: OwnerOpenV1 = decode(request).map_err(|_| Status::InvalidArgument)?;
    let mut bytes = <[u8; KEY_BYTES]>::try_from(key).map_err(|_| Status::InvalidArgument)?;
    let key = DatasetKey::new(bytes);
    bytes.zeroize();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|_| Status::ServiceFailed)?;
    let dataset = runtime
        .block_on(OwnerDataset::open(&request, key, Arc::new(SessionGrants)))
        .map_err(|_| Status::Refused)?;
    SERVICES
        .insert(OpenService { dataset, runtime })
        .map_err(|open| {
            shut(open);
            Status::ServiceFailed
        })
}

/// Closes `open`'s dataset on its runtime, then stops the runtime.
fn shut(open: OpenService) -> Status {
    let OpenService { dataset, runtime } = open;
    let closed = runtime.block_on(dataset.close());
    drop(runtime);
    match closed {
        Ok(()) => Status::Ok,
        Err(_) => Status::ServiceFailed,
    }
}

/// Runs an exported function's `body`. A panic answers `ServiceFailed`, and
/// the service `service` names is removed and closed.
fn guard(service: Option<u64>, body: impl FnOnce() -> Status) -> Status {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or_else(|_| {
        if let Some(open) = service.and_then(|service| SERVICES.remove(service)) {
            // A panic while it closes leaves nothing more to close.
            let _ = catch_unwind(AssertUnwindSafe(|| shut(open)));
        }
        Status::ServiceFailed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cur_034_abi_panic_guard() {
        let home = tempfile::tempdir().unwrap();
        let support = home.path().join("Library/Application Support");
        std::fs::create_dir_all(&support).unwrap();
        let request = serde_json::to_vec(&serde_json::json!({
            "application_support": support.to_str().unwrap(),
            "dataset_id": "00000000-0000-0000-0000-000003400003",
            "key_id": "10".repeat(16),
            "mode": "Create",
        }))
        .unwrap();
        let service = open(&request, &[0x10; KEY_BYTES]).unwrap();

        let status = guard(Some(service), || {
            panic!("synthetic panic in a guarded call")
        });
        assert_eq!(status, Status::ServiceFailed);
        assert_eq!(currents_close_v1(service), Status::InvalidHandle);
    }
}
