# Pinned SQLx worker lifetime adaptation

CUR-006/C04 requires completion of native SQLCipher shutdown before a rejected,
timed-out or cancelled initialization returns, including replacement acquisitions.
SQLx 0.9.1 discards its native JoinHandle; `close_hard()` only drops the sender,
and pool close cannot recover raw connections rejected before pool registration.
The public callback cannot recover those workers. Only `sqlx-sqlite` is adapted;
SQLx core, pool accounting, native accounting and the client boundary are unchanged.

`vendor/sqlx-sqlite` is the complete official 0.9.1 crate, with immutable source
commit `30f4eae0793ecaafbf6808623c84ff57e8001222` and SHA-256
`88b6b78a34ddcb1db4046d462db8f79cee811019d7297b99fca8fac5de26672e`.
`manifest.json` inventories every upstream and adapted byte. The separate
`worker-lifetime.patch` reverses exactly to that source. Run `python3
patches/sqlx-sqlite/verify.py`. The archive contains the full MIT and Apache-2.0
licenses. Their bytes match the copies here and in the pinned SQLx facade archive.

In production, `currents_cipher::connection_options` enables the default-off
`join_worker_on_drop` option. Standalone doubleentry tests enable it through
`currents-qualification-join`. The driver retains the configured thread builder’s
JoinHandle in its final field, after the command sender and shared native state.
Startup cancellation first drops its publication receiver, then joins. The worker never owns its own
JoinHandle: transfer occurs synchronously in the receiving future. Normal async
close still sends Shutdown and awaits acknowledgement, then joins the thread tail.
Cancelling close or dropping/rejecting a connection synchronously joins instead.
Destructor panic is not propagated; explicit close reports a crashed worker.

This fallback blocks the dropping thread until native work completes. Acquisition
timeout is therefore not a strict wall-clock bound. Currents uses a finite native
busy timeout and no extension, shared-cache or user callback APIs, but arbitrary
external callbacks/extensions or raw-handle ownership can prevent teardown.
This is not a universal bounded-shutdown claim. Callers must release borrowed
connections and explicitly await pool close before runtime teardown.

Standalone qualification uses the checked-in driver lockfile and its explicit
sys path patch plus platform-specific test-only CommonCrypto/vendored OpenSSL
selection. It never uses registry SQLite. Run from the repository root:

```
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}" cargo test --locked --manifest-path vendor/sqlx-sqlite/Cargo.toml --lib --features bundled,unlock-notify,time -- --test-threads=1
```

`cargo xtask qualify cipher`, full core/quality, and MSRV gates execute the driver
suite. It includes unchanged upstream unit tests and cfg(test)-only worker probes
with separate subprocess watchdogs. A native controller, independent of the
current-thread Tokio runtime, releases startup/exit gates and real DELETE-journal
`BEGIN EXCLUSIVE` locks only once joining begins. Tests cover startup cancellation,
a real wrong-key encrypted fixture, initial/replacement acquisition timeout,
caller cancellation, row backpressure and close cancellation. Each asserts every
created worker joined before the return/close boundary, immediate runtime teardown
and keyed reopen. A separate private cipher unit test uses its real two-second
acquisition deadline and three-second exclusive lock; disabling the actual
`connection_options` opt-in makes it fail before lock release. The original four CUR-006 assertions and 1,000-cycle suite remain.
