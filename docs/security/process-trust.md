# Process trust on the Mac

One owner process per user holds the dataset. Clients never open a dataset
themselves; they ask the owner. Contract C14 in
[the planning contracts](../planning/contracts.md#c14) states the interfaces.

## The owner process

`currentsd` is the owner process. Its `main` starts an `OwnerHost`
(`native/CurrentsPlatform/Sources/CurrentsOwner/OwnerHost.swift`) on the
user's Application Support directory, starts the host's `LockCoordinator`, and
runs until `SIGTERM`.

### One owner per user

`OwnerHost.start(applicationSupport:)` creates `<Application Support>/Currents`
at 0700 when it is missing, opens `Currents/owner.lock` at 0600, and takes an
exclusive `flock` on it without waiting. A second owner on the same directory,
in this process or another, gets `OwnerError.alreadyRunning`, and `currentsd`
then exits with status 75 (`EX_TEMPFAIL`) and prints nothing. The kernel
drops the `flock` when the owner's process ends, so a crashed owner never
leaves a stale lock.

The dataset has its own lock as well. While the owner holds a dataset open,
the Rust registry's `flock` refuses any other engine's open with `Refused`.

### Bundle layout

The app bundle holds the owner and its LaunchAgent:

- `Contents/MacOS/currentsd`, the owner process.
- `Contents/Library/LaunchAgents/com.currents.owner.plist`, where
  `SMAppService.agent(plistName:)` looks for it. Its `Label` and its one
  `MachServices` name are both `com.currents.owner`, and its `BundleProgram`
  is `Contents/MacOS/currentsd`.

The plist sets neither `RunAtLoad` nor `KeepAlive`, so launchd starts the owner
only when a client looks up `com.currents.owner`.

### Shutdown order

On `SIGTERM`, `currentsd` calls `OwnerHost.shutdown()` and exits 0. Shutdown:

1. locks the dataset with the `explicit` reason and waits until the engine's
   close returns, which also drops the key handle;
2. stops the coordinator's session-lock observers and its schedule timer; and
3. closes `owner.lock`, which releases the owner lock.

Once shutdown begins, the host refuses `create` and `unlock` with
`OwnerError.notRunning`. A second `shutdown()` returns at once. Because the
owner lock outlives the dataset's close, a new owner cannot start while the old
one still holds the dataset open.
