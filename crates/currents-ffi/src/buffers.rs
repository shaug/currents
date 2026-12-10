//! Response buffers. Each belongs to the session whose call filled it, and
//! only that session copies or releases it.
use crate::handles::Handles;

/// One response's bytes, and the service and session it belongs to.
pub(crate) struct Buffer {
    pub(crate) service: u64,
    pub(crate) session: u64,
    pub(crate) bytes: Vec<u8>,
}

/// The unreleased buffers, by handle.
pub(crate) static BUFFERS: Handles<Buffer> = Handles::new();

/// Frees every buffer that belongs to `service`.
pub(crate) fn forget_service(service: u64) {
    BUFFERS.forget(|buffer| buffer.service == service);
}

/// Frees every buffer that belongs to `session`.
pub(crate) fn forget_session(session: u64) {
    BUFFERS.forget(|buffer| buffer.session == session);
}
