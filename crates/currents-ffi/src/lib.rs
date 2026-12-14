//! The C ABI the owner host links. Every exported function stops any panic
//! before it reaches the caller. Each one but [`currents_host_schedule_v1`]
//! returns a [`Status`] and checks its pointers, lengths and handles before
//! it uses them.
mod buffers;
mod grants;
mod handles;
#[cfg(test)]
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;

use buffers::{BUFFERS, Buffer};
use currents_protocol::{
    MAX_MESSAGE_BYTES, MaintenanceRequestV1, TrustedClock, canonical_bytes, decode,
};
use currents_service::{
    ApprovalLookupV1, ApprovalV1, DatasetKey, EngineError, HostAction, HostSchedule, HostSessionV1,
    OwnerDataset, OwnerKeyIdV1, OwnerOpenV1, RecoveryKey, ScheduleInputs,
};
#[cfg(feature = "synthetic-test-fixtures")]
pub use grants::Fault;
use grants::SessionGrants;
use handles::Handles;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
    sync::Arc,
    time::Duration,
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
    /// The handle names no open service, bound session or unreleased buffer
    /// of the session the call names.
    InvalidHandle = 2,
    /// The service refused the request.
    Refused = 3,
    /// The service failed or panicked. A panic also closes the service the
    /// call named.
    ServiceFailed = 4,
    /// The destination is shorter than the buffer. The call wrote the
    /// buffer's length and kept the buffer.
    BufferTooSmall = 5,
    /// The service answered, but the call could not hand the answer over,
    /// and it freed any buffer it held. A command the request submitted may
    /// have committed: a `GetCommandResult` request tells.
    ResultUnknown = 6,
}

/// `HostSchedule::next`'s answer. Later versions append values and never
/// renumber one.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleAction {
    /// Do nothing until the next tick.
    Wait = 0,
    /// Close the service. A lock cancels a running replay check.
    Lock = 1,
    /// Send a `Rebuild` maintenance request.
    StartReplayCheck = 2,
}

/// The dataset key's length in bytes.
const KEY_BYTES: usize = 32;
/// The longest open request or session context, in bytes.
const MAX_REQUEST_BYTES: usize = 65_536;

/// An open dataset, the runtime its service runs on and its sessions'
/// grants.
struct OpenService {
    dataset: OwnerDataset,
    runtime: Runtime,
    grants: Arc<SessionGrants>,
    /// The clock the service and its grants read.
    #[cfg(feature = "synthetic-test-fixtures")]
    clock: Arc<TestClock>,
}

/// The system clock moved forward by the seconds a test adds.
#[cfg(feature = "synthetic-test-fixtures")]
#[derive(Default)]
struct TestClock(std::sync::atomic::AtomicU64);
#[cfg(feature = "synthetic-test-fixtures")]
impl TrustedClock for TestClock {
    fn now(&self) -> currents_service::OffsetDateTime {
        let now = currents_service::OffsetDateTime::now_utc();
        let offset = Duration::from_secs(self.0.load(std::sync::atomic::Ordering::SeqCst));
        (offset.try_into().ok()).map_or(now, |offset| now.saturating_add(offset))
    }
}

/// A bound session: the service it runs on and the identity the host
/// verified.
#[derive(Clone)]
struct Session {
    service: u64,
    host: HostSessionV1,
}

/// The open services, by handle. A call clones its service out of the
/// table, so no call holds the table's lock while the service works.
static SERVICES: Handles<Arc<OpenService>> = Handles::new();
/// The bound sessions, by handle.
static SESSIONS: Handles<Session> = Handles::new();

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

/// Writes the 16-byte key ID that the `CURRENT` marker of the dataset the
/// JSON `OwnerKeyIdV1` in `request` names records to `out_key_id`. The call
/// reads the marker without the registry's lock and writes no file, so it
/// answers while the dataset is open. A dataset with no registry or no
/// active generation answers `Refused`, and any other error, such as a
/// damaged marker, answers `ServiceFailed`; neither writes `out_key_id`.
///
/// # Safety
///
/// `request` must point to `request_len` readable bytes and `out_key_id`
/// to 16 writable bytes, each for the whole call. The function checks that
/// neither pointer is null and that the length is in range, but it cannot
/// check that the memory is valid.
#[expect(
    unsafe_code,
    reason = "C14: the exported key ID call reads the caller's request and writes the key ID"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_active_key_id_v1(
    request: *const u8,
    request_len: usize,
    out_key_id: *mut u8,
) -> Status {
    guard(None, || {
        if request.is_null()
            || out_key_id.is_null()
            || !(1..=MAX_REQUEST_BYTES).contains(&request_len)
        {
            return Status::InvalidArgument;
        }
        // SAFETY: the pointer is not null, and the caller guarantees it
        // points to `request_len` readable bytes for the call.
        let request = unsafe { slice::from_raw_parts(request, request_len) };
        let Ok(request) = decode::<OwnerKeyIdV1>(request) else {
            return Status::InvalidArgument;
        };
        match OwnerDataset::active_key_id(&request) {
            Ok(key_id) => {
                // SAFETY: the pointer is not null, and the caller guarantees
                // it points to 16 writable bytes for the call.
                unsafe { out_key_id.copy_from_nonoverlapping(key_id.0.as_ptr(), key_id.0.len()) };
                Status::Ok
            }
            Err(error) if error == EngineError::refused("dataset_id") => Status::Refused,
            Err(_) => Status::ServiceFailed,
        }
    })
}

/// Closes the service `service` names: revokes its sessions, frees its
/// buffers, and returns after the dataset's close finishes, every call
/// still running on the service returns, and its runtime stops. Its
/// handle, and every session and buffer handle of it, name nothing after.
#[expect(
    unsafe_code,
    reason = "C14: the exported close is a C symbol; its body is safe Rust"
)]
#[unsafe(no_mangle)]
pub extern "C" fn currents_close_v1(service: u64) -> Status {
    guard(Some(service), || close(service))
}

/// Begins a lock on the service `service` names: stops admission, revokes
/// its sessions, cancels a running replay check and asks each admitted
/// command to cancel, then returns without waiting for any of them. Another
/// thread may call it while a call runs on the service. The handle stays
/// open until `currents_close_v1`.
#[expect(
    unsafe_code,
    reason = "C14: the exported begin-lock is a C symbol; its body is safe Rust"
)]
#[unsafe(no_mangle)]
pub extern "C" fn currents_begin_lock_v1(service: u64) -> Status {
    guard(Some(service), || {
        let Some(open) = SERVICES.with(service, Arc::clone) else {
            return Status::InvalidHandle;
        };
        match open.runtime.block_on(open.dataset.service().begin_lock()) {
            Ok(()) => Status::Ok,
            Err(_) => Status::ServiceFailed,
        }
    })
}

/// Answers what `HostSchedule::next` does for these inputs, with
/// durations in milliseconds on the host's monotonic clock. `replay_checked`
/// says whether a completed replay check is recorded, and
/// `since_replay_check_ms` counts only when it is. A panic answers `Lock`.
#[expect(
    unsafe_code,
    reason = "C14: the exported schedule is a C symbol; its body is safe Rust"
)]
#[unsafe(no_mangle)]
pub extern "C" fn currents_host_schedule_v1(
    unlocked: bool,
    idle_ms: u64,
    replay_checked: bool,
    since_replay_check_ms: u64,
    replay_check_running: bool,
) -> ScheduleAction {
    let inputs = ScheduleInputs {
        unlocked,
        idle: Duration::from_millis(idle_ms),
        since_replay_check: replay_checked.then(|| Duration::from_millis(since_replay_check_ms)),
        replay_check_running,
    };
    match catch_unwind(|| HostSchedule::next(&inputs)) {
        Ok(HostAction::Wait) => ScheduleAction::Wait,
        Ok(HostAction::StartReplayCheck) => ScheduleAction::StartReplayCheck,
        Ok(HostAction::Lock) | Err(_) => ScheduleAction::Lock,
    }
}

/// Binds a session on `service` from the JSON `HostSessionV1` in `context`,
/// a client identity the host has verified and the scope it grants, or
/// `Agent` for the scope the owner's current agent grant names at the
/// verified head, and writes the session's handle to `out_session`. A commit
/// that changes the grant revokes every `Agent` session. The session's capability
/// expires an hour after the bind. A context that adds a field, or names a
/// session ID bound before, answers `InvalidArgument`. Every request on the
/// session runs with this identity and scope; no request can choose its
/// own.
///
/// # Safety
///
/// `context` must point to `context_len` readable bytes and `out_session`
/// to a writable `u64`, each for the whole call. The function checks that
/// no pointer is null and that the length is in range, but it cannot check
/// that the memory is valid.
#[expect(
    unsafe_code,
    reason = "C14: the exported bind reads the caller's context and writes the session handle"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_bind_session_v1(
    service: u64,
    context: *const u8,
    context_len: usize,
    out_session: *mut u64,
) -> Status {
    guard(Some(service), || {
        if context.is_null()
            || out_session.is_null()
            || !out_session.is_aligned()
            || !(1..=MAX_REQUEST_BYTES).contains(&context_len)
        {
            return Status::InvalidArgument;
        }
        // SAFETY: the pointer is not null, and the caller guarantees it
        // points to `context_len` readable bytes for the call.
        let context = unsafe { slice::from_raw_parts(context, context_len) };
        let Ok(host) = decode::<HostSessionV1>(context) else {
            return Status::InvalidArgument;
        };
        let Some(open) = SERVICES.with(service, Arc::clone) else {
            return Status::InvalidHandle;
        };
        // The owner's agent grant is read at the verified head.
        let agent = || {
            (open.runtime)
                .block_on(open.dataset.service().agent_scope())
                .ok()
        };
        let instance = open.dataset.marker().instance_id;
        if !open.grants.bind(host.clone(), instance, agent) {
            return Status::InvalidArgument;
        }
        let id = host.session;
        match SESSIONS.insert(Session { service, host }) {
            // Close removes the service before its sessions, so checking the
            // service after the insert leaves no session behind a close.
            Ok(session) if SERVICES.with(service, |_| ()).is_none() => {
                SESSIONS.remove(session);
                Status::InvalidHandle
            }
            Ok(session) => {
                // SAFETY: the pointer is not null and is aligned, and the
                // caller guarantees it is writable for the call.
                unsafe { out_session.write(session) };
                Status::Ok
            }
            Err(_) => {
                open.grants.revoke(id);
                Status::ServiceFailed
            }
        }
    })
}

/// Revokes the session `session` names on `service` and frees its buffers.
#[expect(
    unsafe_code,
    reason = "C14: the exported revoke is a C symbol; its body is safe Rust"
)]
#[unsafe(no_mangle)]
pub extern "C" fn currents_revoke_session_v1(service: u64, session: u64) -> Status {
    guard(Some(service), || {
        let Some(revoked) = SESSIONS.remove_if(session, |bound| bound.service == service) else {
            return Status::InvalidHandle;
        };
        if let Some(open) = SERVICES.with(service, Arc::clone) {
            open.grants.revoke(revoked.host.session);
        }
        buffers::forget_session(session);
        Status::Ok
    })
}

/// Runs the `RequestV1` in `request` to completion on `session` and writes
/// the handle of a new buffer that holds the `ResponseV1` to `out_buffer`.
/// Every refusal the service makes is an `Error` response, so this answers
/// `Ok`. A `GetCommandResult` request looks up a command's status, and a
/// `Cancel` request cancels it.
///
/// # Safety
///
/// `request` must point to `request_len` readable bytes and `out_buffer` to
/// a writable `u64`, each for the whole call. The function checks that no
/// pointer is null and that the length is in range, but it cannot check
/// that the memory is valid.
#[expect(
    unsafe_code,
    reason = "C14: the exported dispatch reads the caller's request and writes the buffer handle"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_dispatch_v1(
    session: u64,
    request: *const u8,
    request_len: usize,
    out_buffer: *mut u64,
) -> Status {
    guard(service_of(session), || {
        if !checked(request, request_len, out_buffer) {
            return Status::InvalidArgument;
        }
        // SAFETY: the pointer is not null, and the caller guarantees it
        // points to `request_len` readable bytes for the call.
        let request = unsafe { slice::from_raw_parts(request, request_len) };
        let Some((bound, open)) = bound(session) else {
            return Status::InvalidHandle;
        };
        let ctx = open.dataset.context(&bound.host);
        let bytes = open
            .runtime
            .block_on(open.dataset.service().dispatch(ctx, request));
        match store(bound.service, session, bytes) {
            Ok(buffer) => {
                // SAFETY: the pointer is not null and is aligned, and the
                // caller guarantees it is writable for the call.
                unsafe { out_buffer.write(buffer) };
                Status::Ok
            }
            Err(status) => status,
        }
    })
}

/// Runs the `MaintenanceRequestV1` in `request` on `session` without a
/// recovery key, and writes the handle of a new buffer that holds the
/// `MaintenanceResponseV1` to `out_buffer`. A request that does not decode
/// answers `InvalidArgument`.
///
/// # Safety
///
/// As for [`currents_dispatch_v1`].
#[expect(
    unsafe_code,
    reason = "C14: the exported maintain reads the caller's request and writes the buffer handle"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_maintain_v1(
    session: u64,
    request: *const u8,
    request_len: usize,
    out_buffer: *mut u64,
) -> Status {
    guard(service_of(session), || {
        if !checked(request, request_len, out_buffer) {
            return Status::InvalidArgument;
        }
        // SAFETY: the pointer is not null, and the caller guarantees it
        // points to `request_len` readable bytes for the call.
        let request = unsafe { slice::from_raw_parts(request, request_len) };
        let Ok(request) = decode::<MaintenanceRequestV1>(request) else {
            return Status::InvalidArgument;
        };
        let Some((bound, open)) = bound(session) else {
            return Status::InvalidHandle;
        };
        let ctx = open.dataset.context(&bound.host);
        let response = open
            .runtime
            .block_on(open.dataset.service().maintain(ctx, request, None));
        let Ok(bytes) = canonical_bytes(&response) else {
            return Status::ServiceFailed;
        };
        match store(bound.service, session, bytes) {
            Ok(buffer) => {
                // SAFETY: the pointer is not null and is aligned, and the
                // caller guarantees it is writable for the call.
                unsafe { out_buffer.write(buffer) };
                Status::Ok
            }
            Err(status) => status,
        }
    })
}

/// Stores the JSON `PendingApprovalV1` of the challenge that the JSON
/// `ApprovalLookupV1` in `request` names in a new buffer of `session`, and
/// writes the buffer's handle to `out_buffer`. A session whose scope may not
/// approve, or a lookup that names no current challenge awaiting approval,
/// answers `Refused`.
///
/// # Safety
///
/// As for [`currents_dispatch_v1`].
#[expect(
    unsafe_code,
    reason = "C14: the exported pending call reads the caller's lookup and writes the buffer handle"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_pending_approval_v1(
    session: u64,
    request: *const u8,
    request_len: usize,
    out_buffer: *mut u64,
) -> Status {
    guard(service_of(session), || {
        if !checked(request, request_len, out_buffer) {
            return Status::InvalidArgument;
        }
        // SAFETY: the pointer is not null, and the caller guarantees it
        // points to `request_len` readable bytes for the call.
        let request = unsafe { slice::from_raw_parts(request, request_len) };
        let Ok(lookup) = decode::<ApprovalLookupV1>(request) else {
            return Status::InvalidArgument;
        };
        let Some((bound, open)) = bound(session) else {
            return Status::InvalidHandle;
        };
        let helper = open.dataset.context(&bound.host);
        let Some(pending) = open.grants.pending(&helper, &lookup, open.grants.now()) else {
            return Status::Refused;
        };
        let Ok(bytes) = canonical_bytes(&pending) else {
            return Status::ServiceFailed;
        };
        match store(bound.service, session, bytes) {
            Ok(buffer) => {
                // SAFETY: the pointer is not null and is aligned, and the
                // caller guarantees it is writable for the call.
                unsafe { out_buffer.write(buffer) };
                Status::Ok
            }
            Err(status) => status,
        }
    })
}

/// Records `session`'s approval of the challenge that the JSON `ApprovalV1`
/// in `request` names. A session whose scope may not approve, or an
/// approval whose challenge is not current, awaits no approval, or has
/// another nonce or preview digest, answers `Refused` and records nothing.
///
/// # Safety
///
/// `request` must point to `request_len` readable bytes for the whole call.
#[expect(
    unsafe_code,
    reason = "C14: the exported approve call reads the caller's approval"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_approve_v1(
    session: u64,
    request: *const u8,
    request_len: usize,
) -> Status {
    guard(service_of(session), || {
        if request.is_null() || !(1..=MAX_MESSAGE_BYTES).contains(&request_len) {
            return Status::InvalidArgument;
        }
        // SAFETY: the pointer is not null, and the caller guarantees it
        // points to `request_len` readable bytes for the call.
        let request = unsafe { slice::from_raw_parts(request, request_len) };
        let Ok(approval) = decode::<ApprovalV1>(request) else {
            return Status::InvalidArgument;
        };
        let Some((bound, open)) = bound(session) else {
            return Status::InvalidHandle;
        };
        let helper = open.dataset.context(&bound.host);
        if open.grants.approve(&helper, &approval, open.grants.now()) {
            Status::Ok
        } else {
            Status::Refused
        }
    })
}

/// Records the absolute folder path in `path`, as UTF-8, as the backup
/// destination of the dataset `session` runs on. A path that is not UTF-8
/// answers `InvalidArgument`, and a path the registry refuses `Refused`.
///
/// # Safety
///
/// `path` must point to `path_len` readable bytes for the whole call.
#[expect(
    unsafe_code,
    reason = "C13: the exported destination call reads the caller's path"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_set_backup_destination_v1(
    session: u64,
    path: *const u8,
    path_len: usize,
) -> Status {
    guard(service_of(session), || {
        if path.is_null() || !(1..=MAX_REQUEST_BYTES).contains(&path_len) {
            return Status::InvalidArgument;
        }
        // SAFETY: the pointer is not null, and the caller guarantees it
        // points to `path_len` readable bytes for the call.
        let path = unsafe { slice::from_raw_parts(path, path_len) };
        let Ok(path) = std::str::from_utf8(path) else {
            return Status::InvalidArgument;
        };
        let Some((_, open)) = bound(session) else {
            return Status::InvalidHandle;
        };
        let set = (open.runtime).block_on(open.dataset.set_backup_destination(path.as_ref()));
        if set.is_ok() {
            Status::Ok
        } else {
            Status::Refused
        }
    })
}

/// Writes the handle of a new buffer of `session` that holds the JSON
/// `ProtectionReport` of the dataset `session` runs on to `out_buffer`.
/// `recovery_key_stored` says whether the host stores the recovery key. A
/// report the registry cannot make answers `Refused`.
///
/// # Safety
///
/// `out_buffer` must point to a writable `u64` for the whole call.
#[expect(
    unsafe_code,
    reason = "C13: the exported report writes the buffer handle"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_protection_report_v1(
    session: u64,
    recovery_key_stored: bool,
    out_buffer: *mut u64,
) -> Status {
    guard(service_of(session), || {
        if out_buffer.is_null() || !out_buffer.is_aligned() {
            return Status::InvalidArgument;
        }
        let Some((bound, open)) = bound(session) else {
            return Status::InvalidHandle;
        };
        let report = open
            .runtime
            .block_on(open.dataset.protection_report(recovery_key_stored));
        let Ok(report) = report else {
            return Status::Refused;
        };
        let Ok(bytes) = canonical_bytes(&report) else {
            return Status::ServiceFailed;
        };
        match store(bound.service, session, bytes) {
            Ok(buffer) => {
                // SAFETY: the pointer is not null and is aligned, and the
                // caller guarantees it is writable for the call.
                unsafe { out_buffer.write(buffer) };
                Status::Ok
            }
            Err(status) => status,
        }
    })
}

/// Backs the dataset `session` runs on up at its head under the 32-byte
/// recovery key in `key`, whose ID is the active generation's key ID. A
/// refused backup answers `Refused`. The function copies the key and clears
/// its own copy; the caller still owns and clears `key`.
///
/// # Safety
///
/// `key` must point to `key_len` readable bytes for the whole call.
#[expect(
    unsafe_code,
    reason = "C13: the exported backup reads the caller's recovery key"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_back_up_v1(
    session: u64,
    key: *const u8,
    key_len: usize,
) -> Status {
    guard(service_of(session), || {
        if key.is_null() || key_len != KEY_BYTES {
            return Status::InvalidArgument;
        }
        // SAFETY: the pointer is not null, and the caller guarantees it
        // points to `key_len` readable bytes for the call.
        backup(
            session,
            unsafe { slice::from_raw_parts(key, key_len) },
            false,
        )
    })
}

/// Checks that the latest backup of the dataset `session` runs on restores
/// under the 32-byte recovery key in `key`. A key the backup's archive does
/// not open under answers `Refused`. Any other failure, such as no backup or
/// a missing, unreadable or damaged archive, answers `ServiceFailed`. The key
/// is handled as in [`currents_back_up_v1`].
///
/// # Safety
///
/// As for [`currents_back_up_v1`].
#[expect(
    unsafe_code,
    reason = "C13: the exported restore check reads the caller's recovery key"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_check_restore_v1(
    session: u64,
    key: *const u8,
    key_len: usize,
) -> Status {
    guard(service_of(session), || {
        if key.is_null() || key_len != KEY_BYTES {
            return Status::InvalidArgument;
        }
        // SAFETY: the pointer is not null, and the caller guarantees it
        // points to `key_len` readable bytes for the call.
        backup(
            session,
            unsafe { slice::from_raw_parts(key, key_len) },
            true,
        )
    })
}

/// Copies the whole buffer `buffer` of `session` to `destination` and
/// writes its length to `out_written`. A `capacity` shorter than the buffer
/// answers `BufferTooSmall`, writes the length the copy needs and keeps the
/// buffer. `destination` may be null only when `capacity` is 0.
///
/// # Safety
///
/// `destination` must point to `capacity` writable bytes and `out_written`
/// to a writable `usize`, each for the whole call. The function checks that
/// no pointer is null, but it cannot check that the memory is valid.
#[expect(
    unsafe_code,
    reason = "C14: the exported copy writes the buffer and its length to the caller's memory"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_copy_v1(
    session: u64,
    buffer: u64,
    destination: *mut u8,
    capacity: usize,
    out_written: *mut usize,
) -> Status {
    guard(service_of(session), || {
        if (destination.is_null() && capacity != 0)
            || out_written.is_null()
            || !out_written.is_aligned()
        {
            return Status::InvalidArgument;
        }
        let answer = BUFFERS.with(buffer, |held| {
            let len = held.bytes.len();
            if held.session != session {
                return Status::InvalidHandle;
            }
            #[cfg(feature = "synthetic-test-fixtures")]
            if tripped(held.service, Fault::Copy) {
                return Status::ResultUnknown;
            }
            let status = if len > capacity {
                Status::BufferTooSmall
            } else {
                if len > 0 {
                    // SAFETY: the destination is not null, and the caller
                    // guarantees `capacity` writable bytes, at least `len`.
                    unsafe {
                        std::ptr::copy_nonoverlapping(held.bytes.as_ptr(), destination, len);
                    }
                }
                Status::Ok
            };
            // SAFETY: the pointer is not null and is aligned, and the caller
            // guarantees it is writable for the call.
            unsafe { out_written.write(len) };
            status
        });
        let answer = answer.unwrap_or(Status::InvalidHandle);
        #[cfg(feature = "synthetic-test-fixtures")]
        if answer == Status::ResultUnknown {
            BUFFERS.remove(buffer);
        }
        answer
    })
}

/// Frees the buffer `buffer` of `session`. A second release, or a release
/// through another session, answers `InvalidHandle`.
#[expect(
    unsafe_code,
    reason = "C14: the exported release is a C symbol; its body is safe Rust"
)]
#[unsafe(no_mangle)]
pub extern "C" fn currents_release_v1(session: u64, buffer: u64) -> Status {
    guard(service_of(session), || {
        match BUFFERS.remove_if(buffer, |held| held.session == session) {
            #[cfg(feature = "synthetic-test-fixtures")]
            Some(released) if tripped(released.service, Fault::Release) => Status::ResultUnknown,
            Some(_) => Status::Ok,
            None => Status::InvalidHandle,
        }
    })
}

/// Writes the number of `service`'s unreleased buffers to `out_count`. A
/// closed or unknown service holds none.
///
/// # Safety
///
/// `out_count` must point to a writable `usize` for the whole call.
#[expect(
    unsafe_code,
    reason = "C14: the exported count writes the caller's count"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn currents_live_buffers_v1(service: u64, out_count: *mut usize) -> Status {
    guard(None, || {
        if out_count.is_null() || !out_count.is_aligned() {
            return Status::InvalidArgument;
        }
        let count = BUFFERS.count(|held| held.service == service);
        // SAFETY: the pointer is not null and is aligned, and the caller
        // guarantees it is writable for the call.
        unsafe { out_count.write(count) };
        Status::Ok
    })
}

/// Arms `fault` for `service`'s next matching call. Answers
/// `InvalidHandle` when `service` names no open service.
#[cfg(feature = "synthetic-test-fixtures")]
pub fn arm_fault(service: u64, fault: Fault) -> Status {
    match SERVICES.with(service, Arc::clone) {
        Some(open) if open.grants.arm(fault) => Status::Ok,
        _ => Status::InvalidHandle,
    }
}

/// Moves the clock of `service` and its grants `seconds` forward. Answers
/// `InvalidHandle` when `service` names no open service.
#[cfg(feature = "synthetic-test-fixtures")]
pub fn advance_clock(service: u64, seconds: u64) -> Status {
    SERVICES
        .with(service, |open| {
            (open.clock.0).fetch_add(seconds, std::sync::atomic::Ordering::SeqCst);
        })
        .map_or(Status::InvalidHandle, |()| Status::Ok)
}

/// Holds or releases a running replay of `service` at each checkpoint, as
/// `Service::hold_recovery` does. Answers `InvalidHandle` when `service`
/// names no open service.
#[cfg(feature = "synthetic-test-fixtures")]
pub fn hold_recovery(service: u64, hold: bool) -> Status {
    SERVICES
        .with(service, |open| open.dataset.service().hold_recovery(hold))
        .map_or(Status::InvalidHandle, |()| Status::Ok)
}

/// The checkpoints `service`'s held replay has waited at since the hold
/// began, or 0 when `service` names no open service.
#[cfg(feature = "synthetic-test-fixtures")]
pub fn recovery_held(service: u64) -> usize {
    SERVICES
        .with(service, |open| open.dataset.service().recovery_held())
        .unwrap_or(0)
}

/// Whether `fault` was armed for `service`, which disarms it.
#[cfg(feature = "synthetic-test-fixtures")]
fn tripped(service: u64, fault: Fault) -> bool {
    SERVICES
        .with(service, |open| open.grants.tripped(fault))
        .unwrap_or(false)
}

/// Whether the request pointer and the output pointer are not null, the
/// output is aligned, and the length is 1 to `MAX_MESSAGE_BYTES`.
fn checked(request: *const u8, request_len: usize, out: *mut u64) -> bool {
    !request.is_null()
        && !out.is_null()
        && out.is_aligned()
        && (1..=MAX_MESSAGE_BYTES).contains(&request_len)
}

/// Stores `bytes` in a new buffer of `session` on `service` and returns its
/// handle. A failed store, and a session revoked while the service worked,
/// answer `ResultUnknown`. Revoke and close remove a session before they
/// free its buffers, so checking the session after the insert leaves no
/// buffer behind either of them.
fn store(service: u64, session: u64, bytes: Vec<u8>) -> Result<u64, Status> {
    #[cfg(feature = "synthetic-test-fixtures")]
    if tripped(service, Fault::Allocation) {
        return Err(Status::ResultUnknown);
    }
    let buffer = BUFFERS
        .insert(Buffer {
            service,
            session,
            bytes,
        })
        .map_err(|_| Status::ResultUnknown)?;
    if service_of(session).is_none() {
        BUFFERS.remove(buffer);
        return Err(Status::ResultUnknown);
    }
    Ok(buffer)
}

/// The service a session runs on, if `session` names one.
fn service_of(session: u64) -> Option<u64> {
    SESSIONS.with(session, |bound| bound.service)
}

/// The session `session` names and its open service.
fn bound(session: u64) -> Option<(Session, Arc<OpenService>)> {
    let bound = SESSIONS.with(session, Session::clone)?;
    let open = SERVICES.with(bound.service, Arc::clone)?;
    Some((bound, open))
}

/// Backs up, or with `check` checks the latest backup's restore, under the
/// recovery key `key` on the dataset `session` runs on. A failed backup
/// answers `Refused`; a failed check answers `Refused` only for the key.
fn backup(session: u64, key: &[u8], check: bool) -> Status {
    let Some((bound, open)) = bound(session) else {
        return Status::InvalidHandle;
    };
    let Ok(mut bytes) = <[u8; KEY_BYTES]>::try_from(key) else {
        return Status::InvalidArgument;
    };
    let key = RecoveryKey::new(open.dataset.marker().key_id.0, bytes);
    bytes.zeroize();
    // An export and a full replay nest deeply, so they run on a runtime
    // worker rather than on the caller's thread, whose stack may be small.
    let task = open.runtime.spawn({
        let open = Arc::clone(&open);
        async move {
            let dataset = &open.dataset;
            if check {
                dataset.check_restore(&key).await
            } else {
                dataset.back_up(dataset.context(&bound.host), &key).await
            }
        }
    });
    match open.runtime.block_on(task) {
        Ok(Ok(())) => Status::Ok,
        Ok(Err(error)) if !check || error == EngineError::refused("key") => Status::Refused,
        Ok(Err(_)) => Status::ServiceFailed,
        Err(failed) => std::panic::resume_unwind(failed.into_panic()),
    }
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
    #[cfg(feature = "synthetic-test-fixtures")]
    let (clock, grants) = {
        let clock = Arc::new(TestClock::default());
        let grants = SessionGrants::with_synthetic_approver(request.dataset_id, clock.clone());
        (clock, Arc::new(grants))
    };
    #[cfg(not(feature = "synthetic-test-fixtures"))]
    let (clock, grants) = {
        let clock: Arc<dyn TrustedClock + Send + Sync> = Arc::new(currents_service::SystemClock);
        (
            clock.clone(),
            Arc::new(SessionGrants::new(request.dataset_id, clock)),
        )
    };
    let dataset = runtime
        .block_on(OwnerDataset::open(
            &request,
            key,
            grants.clone(),
            clock.clone(),
        ))
        .map_err(|_| Status::Refused)?;
    SERVICES
        .insert(Arc::new(OpenService {
            dataset,
            runtime,
            grants,
            #[cfg(feature = "synthetic-test-fixtures")]
            clock,
        }))
        .map_err(|open| {
            shut(open);
            Status::ServiceFailed
        })
}

/// Removes the service `service` names with its sessions and buffers, then
/// closes it.
fn close(service: u64) -> Status {
    let Some(open) = SERVICES.remove(service) else {
        return Status::InvalidHandle;
    };
    SESSIONS.forget(|bound| bound.service == service);
    buffers::forget_service(service);
    shut(open)
}

/// Closes `open`'s service, which revokes its sessions, waits until no call
/// on another thread still holds the service, then drops the dataset, which
/// releases the registry's lock, and stops the runtime.
fn shut(mut open: Arc<OpenService>) -> Status {
    let closed = open.runtime.block_on(open.dataset.service().close());
    // A call that cloned the service before close removed it finishes
    // against the closed service and drops its clone.
    let only = loop {
        match Arc::try_unwrap(open) {
            Ok(only) => break only,
            Err(shared) => open = shared,
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    };
    drop(only);
    match closed {
        Ok(()) => Status::Ok,
        Err(_) => Status::ServiceFailed,
    }
}

/// Runs an exported function's `body`. A panic answers `ServiceFailed`, and
/// the service `service` names is removed and closed.
fn guard(service: Option<u64>, body: impl FnOnce() -> Status) -> Status {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or_else(|_| {
        if let Some(service) = service {
            // A panic while it closes leaves nothing more to close.
            let _ = catch_unwind(AssertUnwindSafe(|| close(service)));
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
