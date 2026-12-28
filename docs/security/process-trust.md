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

The app bundle holds the owner, its LaunchAgent, the authorization helper,
the `currents` command and the MCP bridge:

- `Contents/MacOS/currentsd`, the owner process.
- `Contents/MacOS/currents-approve`, the authorization helper.
- `Contents/MacOS/currents`, the command-line client (`docs/cli.md`).
- `Contents/MacOS/currents-mcp`, the MCP bridge
  ([agent access](agent-access.md#the-mcp-bridge)).
- `Contents/Library/LaunchAgents/com.currents.owner.plist`, where
  `SMAppService.agent(plistName:)` looks for it. Its `Label` and its one
  `MachServices` name are both `com.currents.owner`, and its `BundleProgram`
  is `Contents/MacOS/currentsd`.

The plist sets neither `RunAtLoad` nor `KeepAlive`, so launchd starts the owner
only when a client looks up `com.currents.owner`.

### Registration

macOS launches the owner only after the LaunchAgent is registered, and the
owner must agree first. `OwnerRegistration`
(`native/CurrentsPlatform/Sources/CurrentsTransport/OwnerRegistration.swift`)
registers and unregisters it through `SystemAgentService`, which calls
`SMAppService.agent(plistName: "com.currents.owner.plist")`.

`register(_:)` and `unregister(_:)` each take the owner's consent. Without it
they throw `RegistrationError.consentRequired` and call nothing. With it they
call macOS once and answer the new state. `state()` reads one of:

- `notRegistered`: the agent is not registered, as on a clean install.
- `enabled`: launchd may start the owner on demand.
- `requiresApproval`: macOS waits for the user to allow the agent in Login
  Items.
- `notFound`: macOS cannot find the plist in the app bundle.
- `failed`: the last register or unregister threw. The state keeps the
  error's domain and code but not the system's message text. It stays until a
  later call succeeds or macOS reports another status, as when the user
  approves the agent in Login Items.

While the state is `requiresApproval` or `failed`, the only action a client
offers is `openApprovalSettings()`, which opens Login Items. Clients never
start `currentsd` another way or open a dataset themselves. Unregistering
touches no file, so the dataset and its records stay where they are.

### Shutdown order

On `SIGTERM`, `currentsd` calls `OwnerHost.shutdown()` and exits 0. Shutdown:

1. refuses new `create` and `unlock` calls with `OwnerError.notRunning` and
   waits until every call it had already accepted returns or throws;
2. locks the dataset with the `explicit` reason and waits until the engine's
   close returns, which also drops the key handle;
3. stops the coordinator's session-lock observers and its schedule timer; and
4. closes `owner.lock`, which releases the owner lock.

The wait comes first because an accepted call could otherwise open the dataset
after the lock. A second `shutdown()` returns at once. Because the owner lock outlives the dataset's close, a new owner cannot start
while the old one still holds the dataset open.

## Clients

`currentsd` answers XPC clients through `OwnerService`
(`native/CurrentsPlatform/Sources/CurrentsOwner/OwnerService.swift`). The
protocol lives in the macOS-only `CurrentsTransport` target, which links no
Rust.

### Bootstrap and peer checks

A client connects to `com.currents.owner` and calls
`hello(version:client:reply:)` with protocol version 1 and its `ClientKind`:
`app`, `cli`, `importer`, `mcp` or `authorizationHelper`. The bootstrap holds
no private payload. The owner's `PeerTrust` checks the peer before the
connection resumes, and the owner drops a peer that fails without a reply.
`hello` replies with a new one-use anonymous endpoint and `ok`; with no
endpoint and `unsupportedVersion` for another version or an unknown kind; and
with no endpoint and `locked` while the dataset is locked.

`CodeSigningPeerTrust` refuses a peer whose effective user ID differs from the
owner's. Otherwise it sets a code-signing requirement on the connection that
names the Currents team and a signing identifier: any Currents identifier at
the bootstrap, and the identifier of the kind named in `hello` at the
endpoint. The OS then drops the connection when a message comes from code that
fails the requirement. `currentsd` reads the team ID from its Info.plist key
`CurrentsTeamID` and the identifiers from `CurrentsClientIdentifiers`, keyed by
kind. A build without a team ID, or without an identifier for every kind,
refuses every peer. The synthetic build sets neither key.

### The client's check on the owner

A Mac client reaches the owner through `XPCClient`
(`native/CurrentsPlatform/Sources/CurrentsTransport/XPCClient.swift`). It asks
its `PeerTrust` about each connection to the owner, first the bootstrap and
then the endpoint, before the connection resumes. `CodeSigningPeerTrust` sets a
requirement that names the Currents team and the owner's signing identifier,
which a client reads from its Info.plist key `CurrentsOwnerIdentifier`. The OS
then drops the connection when the owner's reply comes from code that fails
the requirement, and `connect()` throws `ownerNotTrusted`. A build without a
team ID or an owner identifier refuses every owner. The client sends nothing
but `hello` until the endpoint's `handshake` reply passes the check, so a
service that squats on `com.currents.owner` learns nothing private. The client
does not check the owner's user ID.

### Create and unlock

A client that finds the dataset locked asks the owner to open it on the
bootstrap connection. `create(reply:)` makes the user's one dataset, and
`unlock(reason:reply:)` opens it after the owner's Keychain prompt shows
`reason`. The owner runs both through `OwnerHost.create()` and
`OwnerHost.unlock(reason:)`, so shutdown waits for them. The client then calls
`hello` as usual. `XPCClient.create()` and `unlock(reason:)` make each call on
a new bootstrap connection after the same check on the owner that `connect()`
makes.

`create` admits only the app, and `unlock` admits the app or the CLI, so the
`currents` command can open a locked dataset after the owner's own prompt but
can never make one. The bootstrap's code-signing requirement admits any
Currents identifier, and a connection takes one requirement, so
`PeerTrust.admitsSetup(_:for:)` checks the peer when the call arrives.
`CodeSigningPeerTrust` refuses a peer whose user ID differs from the owner's,
and otherwise checks the code of the peer's process against
`setupRequirement(for:)`: a requirement that names the Currents team and the
app's identifier for `create`, or the app's or the CLI's for `unlock`. A peer
it refuses gets `refused`, and the owner opens nothing. `protection`, which
answers the dataset's backup report, takes the app's requirement too, and a
peer it refuses gets nil.

`create` makes a random dataset ID and key ID, makes the key, creates the
dataset, and then writes `<Application Support>/Currents/owner.json` at 0600.
That file holds only the dataset ID. `create` answers `alreadyOpen` while a
dataset is open or opening, and `refused` when `owner.json` exists, so a user
has one dataset. `unlock` reads the dataset ID from `owner.json` and the key ID
from the dataset's `CURRENT` marker through `currents_active_key_id_v1`, so the
key ID matches the active generation after a key rotation. It answers
`noDataset` when either is missing and `alreadyOpen` while the dataset is open.
Both answer `ok` once the dataset is open, and `refused` for a refused prompt
or any other failure.

### Sessions

Each endpoint accepts one connection that `PeerTrust` admits for the kind
named in `hello`. XPC delivers the connection with the peer's first message,
and the OS checks that message against the signing requirement before the
owner sees it. The endpoint exports `OwnerApproval` on an
`authorizationHelper` connection and `OwnerSession` on every other, so only
the helper can read or approve a pending preview, set up backups or pass a
typed recovery key, and the helper cannot call `send`. The recovery key
therefore passes only between the owner and the helper. The owner binds no session when it accepts the connection. The
first `handshake` binds an engine session with the kind's fixed client ID, a
new session UUID and a new grant UUID, and answers the session UUID once the
bind returns; a later `handshake` answers the same UUID. A peer that fails the
requirement therefore never holds a session. A failed bind, or any other
request before a `handshake`, disconnects the client. `send` restarts the coordinator's idle
time and runs the request on the connection's own session, so a request that
names another client's session is refused `unauthorized`. When a connection is
invalidated or interrupted, the owner revokes its session once if `handshake`
bound one; a client that reconnects says hello again and gets a new session.

### Capabilities

Each bind gives the session a capability, which the engine host keeps and
checks with a fresh trusted clock on every request and again when queued work
runs. The capability names the session's client, dataset, instance, session
and grant, lists what the session may send, and expires one hour after the
bind. The `capability` text in a `Submit`'s authorization grants nothing. A
request on an expired, revoked or mismatched session answers `unauthorized`
with next action `authenticate`, and the client calls `connect()` for a new
session. The coordinator's own session, which runs replay checks and backups,
is replaced by a new bind once it is half an hour old.

Each client kind holds one scope:

- `app` and `cli` read and send every command.
- `importer` reads nothing, stages evidence and sends only `PublishImport`.
- `mcp` holds the scope of the owner's current agent grant
  ([agent access](agent-access.md#the-owners-grant)). Without a grant it
  reads and sends nothing.
- `authorizationHelper` reads and sends nothing, and only it approves
  commands.

A command's result goes only to the client that submitted it.
`GetCommandResult`, `Cancel` and an identical `Submit` answer a committed
command only when one of its decisions names the session's client as actor,
and an admitted command only when its actor is the session's client. A command
the owner holds no record of answers only a session that may send commands.
Each kind has a fixed client ID, so a client that reconnects reads its own
results. Another client that knows a command's ID and digest gets
`unauthorized` and none of the result, though the refusal tells it that the
command exists.

### Approvals

A command commits only after the authorization helper approves the exact
preview. Each preview publishes a challenge to the engine host: a random nonce
bound to the previewing session, the command, the dataset instance and the
preview. A new preview of the same command on the same session replaces the
challenge and drops any approval of it. A challenge lasts 300 seconds from its
issue.

Only a session whose scope sets `approves` may read or approve a challenge,
and only the helper's sessions set it. The helper reads the pending preview
with `currents_pending_approval_v1`, naming the session and command, and
approves it with `currents_approve_v1`, naming the challenge's nonce and the
preview's digest. The engine host records the approval only while the
challenge is current and not yet approved, and only when both values match.
The approval survives the end of the helper's session, and a lock drops every
challenge and approval.

A `Submit` passes approval only when the host recorded an approval of the
challenge published for that session and command. The `approval` text in the
`Submit` grants nothing, so a CLI that an agent launched cannot approve its
own command. Each approval admits one command: once the helper approves a
challenge, neither call answers it again. The synthetic build also accepts the
approval text `synthetic` from the previewing session, and a production build
refuses it.

### The app

`CurrentsApp.app` (`native/App/`) is the Mac app. It reaches the owner only
through an `XPCClient` of the `app` kind, whose `CodeSigningPeerTrust` reads
the app's Info.plist. It links the macOS-only `CurrentsClient` library and
`CurrentsTransport`, and no Rust, Spotlight or QuickLook framework.
`CurrentsClient`'s `OwnerStatusModel`
(`native/CurrentsPlatform/Sources/CurrentsClient/OwnerStatusModel.swift`)
reads `OwnerRegistration.state()` and connects only when the registration is
enabled.

The app's one window shows one status with its one action. Set Up registers
the LaunchAgent once per press, and the press is the owner's consent. Open
Login Items opens Login Items. Unlock and Create each ask the owner once on
the bootstrap, and Retry reads the status again. Only these actions change the
status, and the app never polls. The window restores no content at launch.
The synthetic build sets no team ID, so its app shows "not set up" before
registration and "not trusted" after it.

### The authorization helper

`ApprovalHelper`, in the macOS-only `CurrentsApproval` target
(`native/CurrentsPlatform/Sources/CurrentsApproval/ApprovalHelper.swift`),
approves one pending preview for the owner. It links `CurrentsTransport` and
LocalAuthentication and no Rust, so it runs in its own process. Given the
previewing session and the command, `run` takes these steps in order, and each
refusal ends the run before the next step:

1. It connects as `authorizationHelper` through `XPCClient`, which speaks
   `OwnerApproval`. A failed connection ends the run as `ownerUnavailable`.
2. It reads the pending preview with `pending`. When no challenge awaits
   approval, the run ends as `noPending` before the owner sees anything.
3. It shows the owner an `ApprovalSummary` through its `ApprovalPresenter`:
   the decision kind, each account in the approval scope, each effect amount
   as the engine wrote it, the counts of records and invalidations, each
   warning class, the command ID and the challenge's issue time. A decline
   ends the run as `declined`.
4. It asks the owner to authenticate through its `OwnerAuthenticator`.
   `LocalOwnerAuthenticator` evaluates `deviceOwnerAuthentication` on a new
   `LAContext` for each call, so an earlier authentication never counts. A
   failure ends the run as `notAuthenticated`.
5. It approves with the challenge's nonce and the preview's digest, and
   answers `approved` once the engine records the approval. An approval the
   engine refuses, because the challenge expired or a new preview replaced
   it, answers `noPending`.

`currents-approve` (`native/Approve/currents-approve.swift`) is the helper's
executable. A client launches it as
`currents-approve --session <UUID> --command <UUID>`, naming the session that
previewed the command. Any arguments other than those or one of the two
backup modes below print a usage line to standard error and exit 64
(`EX_USAGE`). The helper reads `CurrentsTeamID` and `CurrentsOwnerIdentifier`
for its `CodeSigningPeerTrust` from its own Info.plist, which the build
embeds in the executable. Its presenter shows the summary's lines in an
`NSAlert` with Approve and Cancel buttons, as an accessory app with no Dock
icon, and AppKit starts only when the presenter runs. Its authenticator is `LocalOwnerAuthenticator`. The helper writes
nothing to standard output, and its exit status names the outcome:

- 0: `approved`
- 1: `declined`
- 2: `notAuthenticated`
- 3: `noPending`
- 69 (`EX_UNAVAILABLE`): `ownerUnavailable`

The synthetic build's Info.plist sets neither key, so the helper refuses every
owner, sends nothing and exits 69. An approval run shows nothing; a backup
run, described below, exits after the owner authenticates and answers the
first panel or field.

`currents-approve --set-up-backups` and `currents-approve --back-up` run
`BackupHelper`, in the same target, which sets backups up or backs up with a
typed recovery key. Each run first asks the owner to authenticate, and sends
the owner process nothing until the owner has, and has answered the first
panel or field. The recovery key therefore passes only between the owner and
the helper, never through the app.

- Set-up asks for the backup folder in an open panel, has the owner process
  set backups up there with `setUpBackups`, and shows the key it answers once,
  in an alert with the warning that losing every copy of it loses the dataset.
  It then asks the owner to type the key into a secure field and passes it to
  `proveRecoveryKey`, and asks whether this Mac keeps a copy in the Keychain
  and passes the answer to `keepDeviceCopy`.
- Back-up asks the owner to type the key into a secure field, and passes it to
  `backUp(typed:)`.

Neither mode writes to standard output or logs the key, and the exit status
names the outcome:

- 0: `done`
- 1: `cancelled`, at any panel or field
- 2: `notAuthenticated`
- 4: `wrongKey`
- 5: `setUpAgain`
- 6: `locked`
- 7: `failed`
- 69 (`EX_UNAVAILABLE`): `ownerUnavailable`

The app makes each durable change through `CommandFlow`
(`native/CurrentsPlatform/Sources/CurrentsClient/CommandFlow.swift`). It
previews the command, and on Approve `BundledHelper` launches the app's own
`Contents/MacOS/currents-approve` with the app's session and the command's ID.
The flow submits the previewed body unchanged only after the helper exits 0,
with the approval text `helper`, which grants nothing; any other status ends
the flow and sends nothing. A second press sends nothing more. After a lost
answer the flow reconnects and asks `GetCommandResult` under the same command
ID, and only `DefinitelyNotCommitted` frees it for a new preview. A
`stale_basis` refusal needs a new preview under a new command ID and a new
approval. The flow stores nothing, so a relaunched app sends nothing. A Debug
build over a fixture file approves without the helper, because the fixture has
no owner for the helper to reach.

The `currents` command's `submit` ([the CLI](../cli.md#submitting-a-command))
takes the same steps on one session. It previews the command, `BundledHelper`
launches the `currents-approve` in its own `Contents/MacOS` directory with the
CLI's session and the command's ID, and the CLI submits the identical body
with the approval text `helper` only after the helper exits 0. The CLI exits
77 when the helper exits 1 or 2, 1 when it exits 3, and 69 when it exits 69.
Exit 69 also covers a helper that did not run: any other status, a signal, or
an executable that could not start. In each of those cases the CLI sends
nothing more.

### Reconnection and retries

`XPCClient.connect()` drops any session it holds, runs a new bootstrap and
handshake, and returns the new session UUID. When it throws
`ownerNotTrusted`, `unsupportedVersion`, `locked` or `unavailable`, the client
holds no connection. `send(_:)` answers the four `EngineAnswer` cases,
`connectionLost` when the request left and no answer came, and `disconnected`
when the client holds no session and sends nothing. An interruption or
invalidation of either connection drops the session for good. The client
invalidates an interrupted connection, so XPC never resumes it, and the client
never looks up `com.currents.owner` again until the caller calls `connect()`.
After the owner restarts or the endpoint changes, private messages go only to
an owner that passed a new check.

A command that answered `connectionLost` may have committed. The caller
connects again, then asks `GetCommandResult` with the original command ID and
digest, or resends the identical command body in a `Submit` whose
authorization names the new session. The engine looks up an earlier result for
the command ID before it checks the expected head or the approval, so both
answer the one commit.

### Lock order

The coordinator awaits its `willLock`, then calls the engine's `beginLock`,
then closes the engine. The one `willLock` that `OwnerService` passes
invalidates every client connection and unused endpoint and returns after
their sessions are revoked. `beginLock` stops the dataset's admission and
cancels a running replay check without waiting for the engine's running call,
so the close does not wait out the check, and the check stays due. While the lock runs and after
it, `hello` answers `locked`.

### Limits

These checks prove the peer's user and signing identity, not the owner's
intent. Malware running as the user, root, and a malicious signed update stay
outside this boundary. The OS checks the requirement on messages the owner
receives, so the owner sends no private payload before a peer passes it.
The check on `create` and `unlock` reads the peer's code by process ID, so it
relies on the bootstrap's requirement to keep code outside Currents off that
connection. A process signed as the CLI can unlock the dataset, but only after
the owner's Keychain prompt, which the user answers.
