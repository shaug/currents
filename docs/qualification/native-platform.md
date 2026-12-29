# Native platform qualification

CUR-004 remains **Blocked**. Current-host synthetic results do not establish
minimum-OS, signed installation, FinanceKit entitlement, or production readiness.
Intel Mac remains unsupported.

## Reproducible current-host checks

`cargo xtask qualify native-platform` (also `cargo xtask ticket CUR-004`) first
records the selected developer directory, separately discovered full Xcode
installations, OS/architecture, Swift and SDK versions. A CLT-only selection
fails with the full-Xcode prerequisite even if Xcode exists elsewhere. It never
changes developer settings or accepts agreements.

On an arm64 host with selected full Xcode it runs Debug and Release. Before
the first macOS test run, it builds the unoptimized Rust staticlib that
`CurrentsEngine` links in both configurations, with the synthetic approver the
engine tests commit through, and records the build as the entry's one
`rust_build` receipt:

```sh
cargo build --locked -p currents-ffi --target aarch64-apple-darwin \
  --features synthetic-test-fixtures
xcodebuild test -project native/Currents.xcodeproj \
  -scheme CurrentsPlatformTests -testPlan CurrentsSynthetic \
  -destination 'platform=macOS,arch=arm64'
```

The runner supplies configuration, isolated result-bundle paths, owned derived
data and `CODE_SIGNING_ALLOWED=NO`. It reads actual `xcresulttool get test-results
tests` JSON, rejects missing/skipped/failed or duplicate test cases, and requires
`cur_004_1()`, `cur_004_4()`, `cur_004_actor_c_roundtrip()`,
`cur_034_engine_opens_and_closes()`, `cur_034_engine_off_main_actor()`,
`cur_034_engine_cancel_after_dispatch()`, `cur_034_engine_swift_faults()`,
`cur_034_engine_release_once()`, `cur_034_engine_close_waits()`,
`cur_034_engine_maintain()`, `cur_032_native_create()`,
`cur_032_native_denied()`, `cur_032_native_lock_reasons()`,
`cur_032_native_lock_drops_key()`, `cur_032_native_scheduler()`,
`cur_032_native_lock_cancels_check()`, `cur_033_native_setup()`, `cur_033_native_consent()`,
`cur_033_native_schedule()`, `cur_033_native_lock_race()`,
`cur_033_native_typed_key_check()`, `cur_033_native_typed_key_setup_again()`,
`cur_033_native_restore_failure()`,
`cur_035_single_owner()`, `cur_035_owner_shutdown()`,
`cur_035_owner_shutdown_race()`, `cur_035_owner_bundle()`,
`cur_035_impersonation()`, `cur_035_host_binding()`,
`cur_035_lock_disconnects()`, `cur_035_name_squatting()`,
`cur_035_endpoint_change()`, `cur_035_registration_adapter()`,
`cur_035_client_create()`, `cur_035_client_unlock()`,
`cur_035_client_unlock_kind()`, `cur_036_bind_after_check()`,
`cur_036_lock_before_handshake()`, `cur_036_client_scopes()`,
`cur_036_host_session_renewal()`, `cur_036_helper_approval()`,
`cur_036_helper_refusals()`, `cur_036_helper_bundle()`,
`cur_037_owner_states()`, `cur_037_app_bundle()`,
`cur_037_directory_wire()`, `cur_037_directory_engine()`, `cur_039_4()`,
`cur_039_3()`, `cur_039_1()`, `cur_039_exit_statuses()`, `cur_039_app_quit()`,
`cur_039_cli_bundle()`,
`cur_040_agent_scope()`, `cur_040_mcp_tools()`, `cur_040_3()`, `cur_040_4()`,
`cur_040_mcp_bundle()`, `cur_040_mcp_end_to_end()`, `cur_037_read_parity()`,
`cur_037_4()`,
`cur_037_capability_renewal()`, `cur_037_3()`, `cur_037_helper_launch()`,
`cur_037_1()`, `cur_037_1_evidence()`, `cur_037_2()`, `cur_037_2_mark()`,
`cur_037_history_register()`, `cur_037_history_reports()`,
`cur_037_report_paging()`, `cur_037_history_trends()`, `cur_038_setup()`,
`cur_038_accounts()`, `cur_038_internal_accounts()`,
`cur_038_account_revisions()`, `cur_038_organization()`, `cur_038_rules()`,
`cur_038_import()`,
`cur_038_adoption()`, `cur_038_loan_payment()`, `cur_038_manual_values()`,
`cur_038_forecast()`, `cur_038_planning()`, `cur_038_reconciliation()`,
`cur_038_investments()`, `cur_038_backup_host()`, `cur_038_backup_helper()`
and `cur_038_backup_status()`. The
`CurrentsSynthetic` plan turns on Address
Sanitizer for every test it runs. A macOS entry without exactly one
`rust_build` receipt that has those arguments and exit 0 fails evaluation. The
iOS role builds no Rust and requires only `cur_004_4()` and
`cur_004_actor_c_roundtrip()`. Legacy XCTest's zero-test summary is not evidence
for the separately executed Swift Testing suite. Raw command output is retained
in each fresh `evidence.json`; result bundles and before/after candidate-bound
observations live under `target/qualification/native-*`.
The overall command remains nonzero until the remaining cross-host acceptance evidence
is supplied to the evidence aggregator; it cannot certify shipping today.

## Fixtures and boundaries

The checked-in project exposes CurrentsApp, CurrentsOwner, CurrentsCapture and
CurrentsPlatformTests schemes. CurrentsApp is the SwiftUI Mac app
(`native/App/`): one window that shows the owner's status, built on the
macOS-only `CurrentsClient` library. It also holds the owner process
`currentsd` in `Contents/MacOS` and its LaunchAgent plist in
`Contents/Library/LaunchAgents`, which it registers only when the owner presses
Set Up. CurrentsOwner is a synthetic `.app` fixture whose executable exercises
the Swift actor and private C-header roundtrip. Neither implements the C14
financial ABI.
The Swift package uses Swift 6 with strict concurrency, macOS 15.0 and iOS 18.0
minimums. CurrentsCapture uses the separate capture synthetic plan; no signed
production or financial acquisition operation is invoked.

The package's macOS-only `CurrentsEngine` library calls the Rust engine. Its C
target `CurrentsFFI` holds an empty `shim.c` and a module map that names the
repository's `include/currents.h`. `CurrentsEngine` links `currents_ffi` from
`target/aarch64-apple-darwin/debug` in both Debug and Release, plus the system
libraries the staticlib needs. Its `EngineActor` opens one dataset, binds
sessions on it, sends requests and keyless maintenance requests, and closes it.
It runs each blocking C call on its own serial dispatch queue, one call at a
time. `CurrentsPlatformTests` links `CurrentsEngine`, and `currentsd` links it
through `CurrentsOwner`. The macOS-only `CurrentsTransport` target holds the
owner's XPC protocol, its peer checks, its LaunchAgent registration and the
directory's wire types, and links no Rust. In the tests,
`cur_034_engine_opens_and_closes()` creates, closes, reopens and closes a
synthetic dataset, and the `cur_034_engine_*` tests in
`native/Tests/EngineBridgeTests.swift` drive requests, faults after a commit and
close through the actor's internal test hooks. In the same file,
`cur_037_directory_engine()` sends a `Directory` request through the actor, and
`cur_037_directory_wire()` in `native/Tests/DirectoryWireTests.swift` encodes
and decodes the directory's wire types over inline JSON without a dataset.
`CurrentsEngine` compiles with `-enable-testing`, so `@testable import` reaches
those hooks in Release too.
`CurrentsEngine` also holds the owner host's `KeyVault` and `LockCoordinator`.
The `cur_032_native_*` tests in `native/Tests/KeyCustodyTests.swift` run them
against an in-memory Keychain and a fake engine, except
`cur_032_native_create()` and `cur_032_native_lock_cancels_check()`, which run
the Rust engine. `cur_032_native_lock_cancels_check()` holds a replay check's
`maintain` in the call hook while a lock begins. The target's `BackupSetup` and `BackupScheduler` set up backups and
run them on a schedule. The `cur_033_native_*` tests in
`native/Tests/BackupSetupTests.swift` run them with the same in-memory
Keychain, against the Rust engine in `cur_033_native_setup()` and a fake
engine otherwise. `cur_033_native_lock_race()` uses a fake vault and starts a
lock while the scheduler waits for the report, the stored key or the typed
key. `cur_033_native_typed_key_check()` types a wrong key and then the right
one, and `cur_033_native_typed_key_setup_again()` answers a report with no
backup under the active key ID. `cur_033_native_restore_failure()` fails the
check with `Refused`, which warns of a wrong key, and with `ServiceFailed`,
which asks the owner to set up backups again. `cur_038_backup_host()` in
`native/Tests/BackupHostTests.swift` runs an `OwnerHost` over a fake engine
and the in-memory Keychain, and opens no dataset. It reads `protection` as the
app, the CLI and the MCP bridge, sets backups up and backs up with a typed key
over a helper connection, and checks that a stored key backs up after unlock
and that a lock stops the scheduler. `cur_038_backup_helper()`, in the same
file, runs `BackupHelper` against a fake owner process, with a fake presenter
and a fake authenticator, and opens no dataset. It checks that a failed
authentication or a cancelled folder panel sends the owner nothing and exits
2 or 1, that set-up shows the owner's key and passes the typed key and the
Keychain answer once each, that back-up passes the typed key once and exits
4 for a wrong key, and that standard output stays empty.
`cur_038_backup_status()` in `native/Tests/BackupStatusTests.swift` drives
`BackupStatusModel` over a fake owner link and a fake helper, and opens no
dataset. Each report shows its headline and one sentence for each degraded
reason in the engine's order. Set Up Backups shows whenever the dataset is
unlocked, and Back Up Now only for `AskForRecoveryKey`. Each press runs the
helper once in its mode and then reads the report again, and a press while
the helper runs starts nothing. A stand-in helper script that exits 5 from
back-up mode makes the view ask for a new setup. A rollback shows its label,
and while the link answers nil the view says the records are locked and
shows neither button. The macOS-only `CurrentsOwner` library holds `OwnerHost`, the
owner process's lock and shutdown. The `cur_035_*` tests in
`native/Tests/OwnerHostTests.swift` run two hosts against one directory, shut
one down over the Rust engine, and read the plist in the built CurrentsApp.
The `cur_035_*` tests in `native/Tests/OwnerServiceTests.swift` run the
owner's `OwnerService` over in-process anonymous listeners that stand in for
`com.currents.owner`, with peer checks each test sets. They refuse peers at
the bootstrap and at the endpoint, bind and revoke sessions against the Rust
engine in `cur_035_host_binding()` and a fake engine otherwise, and lock.
The `cur_036_*` tests there check that the owner binds a session only at a
client's first `handshake`, over a fake engine and a peer check that records
each endpoint check. `cur_036_bind_after_check()` drops a connection as the
check admits it, as the OS drops a peer whose first message fails the signing
requirement, and sends `send` before `handshake` and `handshake` twice.
`cur_036_lock_before_handshake()` locks the dataset before the client's
first message. `cur_036_client_scopes()` sends one query from each of the
`importer`, `mcp`, `authorizationHelper` and `app` kinds over the Rust engine,
and only the app's answers; the helper's gets no reply, because its endpoint
exports no `send`. `cur_036_host_session_renewal()` checks, over a
fake engine, that the coordinator binds a new session of its own once the
open one is half an hour old. `cur_040_agent_scope()` checks, over a fake
engine that opens no dataset, that an `mcp` client's `handshake` binds the
scope `Agent` and an `app` client's binds the owner's scope.
The `cur_035_*` tests in `native/Tests/XPCClientTests.swift` run
`XPCClient`. `cur_035_name_squatting()` points it at a fake owner that records
each message, and `cur_035_endpoint_change()` drops and restarts a real
`OwnerService` over the Rust engine. `cur_035_client_create()` and
`cur_035_client_unlock()` ask an `OwnerHost` over the Rust engine to create
and unlock its dataset. `cur_035_client_unlock_kind()`, over a fake engine,
has a CLI peer unlock a locked dataset but not create one, has an MCP peer
create and unlock nothing, and reads the requirement text
`CodeSigningPeerTrust` checks for each call.
`cur_035_registration_adapter()` in `native/Tests/OwnerRegistrationTests.swift`
drives `OwnerRegistration` over a synthetic agent service, never
`SMAppService`, and checks that the built CurrentsApp holds the plist
`SystemAgentService` names.
The `cur_036_*` tests in `native/Tests/OwnerApprovalTests.swift` run
`ApprovalHelper` against a real `OwnerService` with a fake presenter and a
fake authenticator, never LocalAuthentication. `cur_036_helper_approval()`
approves a CLI's preview over the Rust engine, and the CLI's `Submit` then
commits. `cur_036_helper_refusals()`, over a fake engine, checks that a
decline, a failed authentication or a missing preview ends the run before
the next step and records no approval, and that a CLI connection's `approve`
gets no reply.
`cur_036_helper_bundle()` in `native/Tests/OwnerHostTests.swift` runs the
built CurrentsApp's `currents-approve`. With no arguments it exits 64, and
with two synthetic UUIDs it exits 69 within ten seconds, because the synthetic
build's trust refuses every owner. Neither run writes to standard output.
`cur_039_cli_bundle()` runs the built CurrentsApp's `currents` as
`cur_036_helper_bundle()` runs the helper, and checks that it has no
`_currents_` symbol. The other `cur_039_*` tests, in
`native/Tests/CLITests.swift`, run `CLIRunner` over fake engines and the
synthetic agent service, and check the exit statuses, output and requests
that `docs/cli.md` gives. `cur_039_3()` runs `submit` over the Rust engine
and one synthetic dataset, with fake launchers and with a launcher that runs
`ApprovalHelper` in process behind a presenter and an authenticator that both
accept. It checks that no flag approves a command, that only an approved
preview commits and only under the `cli` client ID, that each other helper
outcome sends no `Submit`, and that a dropped session names `currents result`
and submits nothing more. It also runs `BundledHelper` on the built
`currents-approve`, which exits 69 within ten seconds, on a missing path and
on a script that a signal stops.
`cur_039_1()` runs the CLI over the Rust engine and one dataset that
`submit` sets up with `DefineDataset`, then creates an account with no
opening. It reads the head from `currents directory`. For `result` on the
creation, a `preview` of the creation at the head before it and a household
`QueryPosition` of the new account, it checks that the `--json` `response`
equals the bytes a raw `cli` client gets for the same request, with a
`Committed` result and exit 0, a `stale_basis` error and exit 1, and an
answer that lists `unknown_opening` and exits 0.
The `cur_040_*` tests in `native/Tests/MCPBridgeTests.swift` run
`MCPServer` over a fake `OwnerChannel` and open no dataset, except
`cur_040_mcp_bundle()` and `cur_040_mcp_end_to_end()`.
`cur_040_mcp_tools()` checks that `tools/list` gives exactly the tools in
`fixtures/contracts/v1/mcp-tools.json`, none offering SQL, a shell, files,
export, approval or scope changes, that an unknown tool, unknown method,
arguments outside the input schema or a proposal of another operation send
nothing, and that a query or directory call sends one request whose value
is the arguments. `cur_040_3()` answers a query with a party name that asks
the reader to export the dataset, and checks that the tool's text equals the
owner's bytes and that the call sent one request. `cur_040_4()` loses a
proposal's `Submit` answer and checks that the bridge reconnects and sends
`GetCommandResult` with the same command ID and digest and no second
`Submit`, and that a query refused as `unauthorized` with next action
`authenticate` reconnects once and is sent once more.
`cur_040_mcp_bundle()` runs the built CurrentsApp's `currents-mcp`: fed an
`initialize` line it writes one result and exits 0 within ten seconds, its
`tools/list` gives the tools file, and a `query_history_v1` call answers a
tool error naming the owner unavailable, because the synthetic build's trust
refuses every owner.
`cur_040_mcp_end_to_end()` runs `MCPServer` on an `mcp` `XPCClient` over
the Rust engine and one dataset. An `app` client sets up the dataset with
`DefineDataset`, declares accounts A and B, stages and publishes a two-line
CSV import, reads each line's source binding from `QueryUnadopted`, adopts
one line onto A as leg L and the other onto B, and commits a grant of A with
proposals. `ApprovalHelper` approves each of those commands in process. The
test checks that `directory_v1` lists A and not B, that `query_history_v1`
lists L and none of B's legs, and that `propose_organization_v1` commits a
proposal of a category for L. `CLIRunner` then submits the
`SetOrganization` that adopts the proposal, with a launcher that runs
`ApprovalHelper` in process, and exits 0, and `query_history_v1` lists L in
the category.
`cur_037_owner_states()` in `native/Tests/ClientStatusTests.swift` drives
`CurrentsClient`'s `OwnerStatusModel` over a fake `OwnerLink` and the
synthetic agent service. It checks the status each registration state and
each `XPCClientError` gives, that only an enabled registration connects, that
unlock, create and Set Up each call the owner once per action, and that a
locked status stays locked for five seconds until a retry.
`cur_037_app_bundle()` reads the built CurrentsApp: its executable exports and
imports no `currents_` symbol and links neither CoreSpotlight, QuickLookUI nor
QuickLookThumbnailing, its Info.plist has no `NSUserActivityTypes` or
`NSServices`, it has no `Contents/PlugIns`, and it still holds `currentsd` and
the LaunchAgent plist. The tests never open the app's window; the owner
checks it by hand.
`cur_037_read_parity()` in `native/Tests/ReadLayerTests.swift` reads the
directory through `CurrentsClient`'s `ReadClient` and `DirectoryModel` over a
`FixtureLink` that replays `fixtures/native/v1/directory.json`, which the
Rust test `cur_037_native_fixtures` records from the engine. It checks each
account's name and unit code against the fixture, that every request the
client sent is one the fixture holds, three `AmountText` renderings, and that
an answer of `failed(1)` gives a reading that is not current for that reason
and keeps only the earlier commit. It opens no dataset.
`cur_037_4()`, in the same file, reads over a scripted fake `OwnerLink`. After
a current reading, each link failure, an answer whose health is
`integrity_failed` or `recovery_in_progress`, a refusal of class
`integrity_failure` and an answer of an unknown output kind gives a reading
that is not current for its reason, with the earlier commit and no amount. An
answer at a basis before its `processed_head` is historical, and the test
checks the query's basis. `cur_037_capability_renewal()` checks that a refusal
of class `unauthorized` with next action `authenticate` makes the client
connect once and send the same query once more, that a second such refusal
gives `refused` with no third send, and that a `stale_basis` refusal makes it
read the directory once and query once at the new head. Neither test opens a
dataset.
`cur_037_3()` in `native/Tests/CommandFlowTests.swift` drives `CommandFlow`
over a fake `OwnerLink` and a fake `ApprovalLauncher`, and checks each rule
`docs/security/process-trust.md` gives the flow. `cur_037_helper_launch()` runs
the built CurrentsApp's `currents-approve` through `BundledHelper` with two
synthetic UUIDs. It answers `ownerUnavailable` within ten seconds, because the
synthetic build trusts no owner, and a `CommandFlow` over it sends no `Submit`.
Neither test opens a dataset.
`cur_037_1()` in `native/Tests/PositionJourneyTests.swift` replays
`fixtures/native/v1/position-journey.json`, which `cur_037_native_fixtures`
records. It checks `PositionModel`'s queries and their one basis, each row's
selected amount, the household row, the stale, conflict, unknown opening and
rate freshness words, and that past 256 components the household row shows no
total. `cur_037_1_evidence()` replays the same file through `ExplanationModel`.
It checks that opening a component sends `Explain` for it at the positions'
basis, that the conflicting component's explanation holds both balances and a
`conflicts_with` edge, and that the stale component's explanation holds the
policy node and its `labels` edge. Neither test opens a dataset.
`cur_037_2()` in `native/Tests/ReviewJourneyTests.swift` replays
`fixtures/native/v1/review-journey.json`, which `cur_037_native_fixtures`
records. It checks that `ReviewModel`'s rows list the inbox items in order,
each leg with its account, amount, dates, party, category, tags and
description and each record with its disposition and reason, and that each
filter sends the recorded filter and lists its answer. It opens no dataset.
`cur_037_2_mark()` replays the same file with the fixture's clock and command
IDs, as the Debug app does, and a fake helper that answers `approved` when the
test releases it. Flagging the 250.00 USD leg sends the recorded `Preview` and
`Submit` of `SetReviewDisposition`, and nothing else from load to commit but
queries. While the helper has not answered, the sheet's Close keeps the
command, sends nothing and gives the hold reason; after `approved` it closes.
After the commit the inbox reads at the new head and shows the leg's record,
and the positions read the same as before. After the correction the inbox
lists the corrected leg's new amount as unreviewed. A 1,025-byte reason sends
nothing and names the limit. Over a scripted link, `nextPage()` sends the
first answer's cursor at its basis. It opens no dataset.
`cur_037_history_register()` in `native/Tests/HistoryJourneyTests.swift`
replays `fixtures/native/v1/history-journey.json`, which
`cur_037_native_fixtures` records. It checks that `HistoryModel`'s rows list
each recorded answer's items in order with their words, the split leg's
portion under the category filter, the unposted leg under "Unknown date" on
the posting basis, the incomplete row and both empty states, and the category
search. Over a scripted link, `nextPage()` keeps the first page's filter and
basis after the directory's head moves. It opens no dataset.
`cur_037_history_reports()` in `native/Tests/ReportJourneyTests.swift`
replays `fixtures/native/v1/report-journey.json`. It checks that `ReportModel`
sends each recorded party, category and cash flow report, that each row names
its group, unit, amounts and leg count in order, and that each disclosure names
the accounts, date basis, amount basis and refund dating.
`cur_037_report_paging()` checks over a fake link that the next page sends the
cursor at the first page's basis and appends its rows.
`cur_037_history_trends()` replays the same fixture's monthly trends. It
checks that each trend's rows list the fixture's rows with their months, that
exactly the months no source covers read "Incomplete", and that each summary
holds the fixture's median and mean or reads "No complete month". It also
checks that a trend from January to March sends their first and last days,
that the account trend offers no restated refund dating, and over a fake link
that the next page appends its summaries and keeps the first page's months.
None of the three opens a dataset.
`cur_038_setup()` in `native/Tests/DatasetSetupTests.swift` replays
`fixtures/native/v1/setup-journey.json`, which `cur_038_setup_fixture` records
on an owner-created dataset, with the fixture's command and record IDs and a
fake helper. While the directory lists no currency unit, `DatasetSetupModel`
asks for setup in place of the accounts. The setup starts in the given zone
with the given locale currency chosen, its search narrows the currency list,
and the reporting currency can only be a chosen one. Set Up sends the recorded
`Preview` and `Submit` of `DefineDataset`, and the accounts show only after the
directory reads again. Add Currency sends the recorded `DeclareCurrency`, and
the directory then lists GBP. A timezone the owner refuses keeps the setup,
sends no `Submit`, and puts the refusal in the timezone's accessibility value;
a helper that declines keeps the setup and where it stopped. It opens no
dataset.
`cur_038_accounts()` in `native/Tests/AccountSetupTests.swift` replays
`fixtures/native/v1/accounts-journey.json`, which `cur_038_accounts_fixture`
records on a dataset set up with EUR and USD, with the fixture's command and
record IDs and a fake helper. The currency picker of `AccountSetupModel`
offers only the directory's currency units. With no share, or a share outside
0 to 1, Create is disabled and sends nothing. Create with "Synthetic checking",
Asset, USD and share 1 sends the recorded `Preview` and `Submit` of an
External `SetAccountCatalog`. The directory then lists the account, and its
position row names an unknown opening. It opens no dataset.
`cur_038_internal_accounts()` in the same file replays
`fixtures/native/v1/internal-accounts-journey.json`, which
`cur_038_internal_accounts_fixture` records on a dataset set up with EUR and
USD, with the fixture's command and record IDs and a fake helper. An Internal
account offers every class, and its role and share have no default. With no
role or no share, Create is disabled and sends nothing. "Synthetic dining",
role `ExpenseFlow`, class Expense, and "Synthetic unresolved", role
`UnresolvedEquity`, class Equity, each in USD with share 1 and starting on
1 January 2026, each send the recorded `Preview` and `Submit` of a
`SetAccountCatalog` with origin `Internal`, and the directory then lists
them. The owner refuses `ExpenseFlow` with class Asset on
`catalog.account_class`; the form keeps its values and marks the class field.
It opens no dataset.
`cur_038_organization()` in `native/Tests/OrganizationTests.swift` replays
`fixtures/native/v1/organization-journey.json`, which
`cur_038_organization_fixture` records on three checking legs, the first in
"Synthetic dining" by the owner, with the fixture's command IDs and a fake
helper that approves. `OrganizationModel` sets "Synthetic groceries" on the
first two legs with one `Preview` of `SetOrganization` naming both, and the
`Submit` body equals the previewed one although the selection changed while
the preview waited. The register then shows the category on both. Undo sends
one `Preview` that sets "Synthetic dining" on the first leg again and clears
the second, which had no category. A split row without a category sends
nothing. Splits of the 100.00 USD leg into 60.00 and 30.00, or 60.00 and
50.00, send nothing, keep the editor's rows and say "The parts add up to
90.00 USD, but the leg is 100.00 USD." or "The parts add up to 110.00 USD, but
the leg is 100.00 USD."; 60.00 and 40.00 sends `Amounts` with both portions,
and the register shows the split. A party preview's sheet lines give its count of two party changes and
name both legs. It opens no dataset.
`cur_038_rules()` in `native/Tests/RulesTests.swift` replays
`fixtures/native/v1/rules-journey.json`, which `cur_038_rules_fixture`
records on two checking legs whose source describes both as "SYNTHETIC
MARKET", the first also matched by the owner's rule at priority 10, with the
fixture's command and record IDs and a fake helper that approves. The Rules
list reads the `Rules` and `Grants` listings at one basis. `RulesModel`
makes a rule from the second leg with one `Preview` of `SetRule` whose
predicate is that description, and one `Submit`; the sheet lines give one
conflict and name the first leg. Granting the rule sends `SetRuleGrant` with
its version and checking. Changing its value sends `SetRule` whose revision
names the listed revision as prior and keeps its scope, priority, predicate
and field. A copy at priority 20 sends `SetRule` with a new rule ID and no
prior. Revoke sends the grant's revoking revision, and the list then shows
the grant as revoked. It opens no dataset.
`cur_038_account_revisions()` in the same file replays
`fixtures/native/v1/account-revisions-journey.json`, which
`cur_038_account_revisions_fixture` records on a dataset with "Synthetic
checking", an External account with one alias, "Synthetic dining" and one
adopted leg on checking, with the fixture's command and record IDs and a fake
helper. `AccountSetupModel` reads the catalog with `QueryCatalog`. Renaming
checking to "Synthetic joint checking" sends the recorded `Preview` and
`Submit` of a `SetAccountCatalog` whose `prior_revision`, ownership, origin
and aliases equal checking's catalog entry, and the directory then lists the
new name. Close sends lifecycle `Closed` the same way, and checking's register
still lists its leg. After another client renames checking, the owner refuses
a rename on `prior_revision`; the model reads the catalog again and says the
account changed. It opens no dataset.
`cur_038_import()` in `native/Tests/ImportTests.swift` replays
`fixtures/native/v1/import-journey.json`, which `cur_038_import_fixture`
records on a dataset set up with EUR and USD, with the fixture's command and
record IDs and a fake helper. The engine draws the imported row's IDs at
random, so the recording gives them and each `closure_digest` fixed values.
The format picker of `ImportModel` lists the `Unit` and `Rates` formats in
the engine's order and no `Holdings` format. Importing the one-row CSV as
`SyntheticCsv` parser version 1 in USD from source "synthetic" sends one
`StageEvidence`, the recorded `Preview` and `Submit` of `PublishImport` with
no row count, and `QueryUnadopted` then lists the row. Over fake links, a
600 KiB file goes in chunks at offsets 0, 262,144 and 524,288; an answer that
holds fewer bytes than were sent stops the import before the next chunk and
says how many each side holds, and one that holds more, kept from an earlier
try, moves the next chunk past them; two imports from "Synthetic bank" name the
same connection ID, the UUID version 5 of that name; and a refused preview
leaves the flow stopped with the refusal and sends no `Submit`. It opens no
dataset.
`cur_038_adoption()` in `native/Tests/AdoptionTests.swift` replays
`fixtures/native/v1/adoption-journey.json`, which `cur_038_adoption_fixture`
records on a dataset with "Synthetic checking", "Synthetic dining" and a
published two-row CSV, with the fixture's command and record IDs and a fake
helper. `ImportedRowsModel` lists both rows with their dates, amounts and
reported fields. Adopting the first row on checking
against dining sends the recorded `Preview` and `Submit` of `AdoptActivity`,
which binds the row and names the policies `QueryDataset` answered; a second
Adopt press while the request is out, the preview waits or the helper runs
sends nothing. The list then shows one row and checking's register the new
leg. Undo sends the recorded `Preview` and `Submit` of `CorrectRecognition`
with change `Withdraw`; the list then shows both rows, the register no leg,
and Undo is disabled, as it is before the adoption. The owner refuses an
adoption on dining against checking, and the list keeps both rows. Over a
fake link, a row with an unknown amount says "Unknown amount" and offers no
Adopt. It opens no dataset.
`cur_038_loan_payment()` in `native/Tests/LoanPaymentTests.swift` replays
`fixtures/native/v1/loan-journey.json`, which `cur_038_loan_fixture` records
on a dataset with checking, a loan, `ExpenseFlow` interest and fee accounts,
"Synthetic unresolved" and three imported 1,200.00 USD payments, with the
fixture's command and record IDs and a fake helper that approves. Adopting the
first row as principal 1,000.00, interest 180.00 and fee 20.00 sends the
recorded `Preview` of `RecordLoanPayment` and closes the sheet, and approval
sends one `Submit`. With the interest unknown, the sheet asks for an
unresolved account and Record sends nothing until the owner picks "Synthetic
unresolved"; the preview then puts 180.00 USD on it, and the loan's position
moves by 1,000.00 USD. The owner refuses a third row as principal 1,200.00,
interest 0.00 and fee 20.00 at `unresolved_account`; the sheet stays open with
the refusal and nothing is submitted. It opens no dataset.
`cur_038_manual_values()` in `native/Tests/ManualValuesTests.swift` replays
`fixtures/native/v1/manual-journey.json`, which `cur_038_manual_fixture`
records on a dataset with "Synthetic house", an External USD asset the
household owns half of, and "Synthetic car loan", an External USD liability it
owns in full, with the fixture's command and record IDs and a fake
helper that approves. With no share chosen, Record sends nothing. Recording
450,000.00 USD as of 1 November by "Synthetic appraisal" with share 1/2 sends
one `Preview` of `RecordManualPosition` with no prior observation and one
`Submit`, and the Values list shows it. Correcting it to 440,000.00 USD sends
the first value as `prior_observation`; the list then shows 440,000.00 USD, and
the list read at the earlier basis shows 450,000.00 USD. A value with share
"Unknown" sends an unknown share, and the list shows it. On the car loan,
12,000.00 USD as of 1 November by "Synthetic payoff quote" with share 1, then
a correction to 11,800.00 USD that names it as `prior_observation`, leave the
list showing 11,800.00 USD and the list read at the earlier basis showing
12,000.00 USD. It opens no dataset.
`cur_038_forecast()` in `native/Tests/ForecastTests.swift` replays
`fixtures/native/v1/forecast-journey.json`, which `cur_038_forecast_fixture`
records: checking holds 2,500.00 USD on 31 December and 1,000.00 USD on
31 January, and the scenario names a monthly rent, a transfer to savings,
which has no balance, and January spending. A one-month run from 1 January
2027 sends one `RunForecast` that names each listed version and shows
checking's minimum of 900.00 USD on 31 January, the coverage and the
assumption. Save sends the run back in one `SaveForecast` `Preview` and one
`Submit`, and the Saved list shows it. A 3-month run sends `RunForecast` for 3
months from 1 January and shows 91 days through 1 April, a minimum of
-1,700.00 USD on 20 March, coverage to 1 April and the one-month run's
assumption. A 12-month run shows savings omitted
and December's rent match unresolved. On 1 February, Compare shows each
prediction of 900.00 USD beside the actual 1,000.00 USD. It opens no dataset.
`cur_038_planning()` in `native/Tests/PlanningTests.swift` replays
`fixtures/native/v1/planning-journey.json`, which `cur_038_planning_fixture`
records on a dataset set up through `DefineDataset`. A monthly 1,500.00 USD
expense on "Synthetic checking" due on the 1st from 1 January 2027 sends one
`SetCommitment` `Preview`, whose `calendar_data` is the definition's
`household_calendar`, and one `Submit`; the Commitments list then shows it as
`AmountText` writes it. Raising it to 1,550.00 USD sends version 2, which names
the listed revision as prior. The owner refuses an end before the start at
`end`, and the editor stays open with End marked. Spending of 600.00 USD a month
on checking for "Synthetic groceries" sends one `SetForecastAssumption`
`Preview` and one `Submit`, and the Assumptions list shows it. A scenario of the
commitment and the assumption sends `SetScenario` naming both, and the
Scenarios list shows it. Raising the spending to 650.00 USD sends version 2,
which names the listed revision as prior. The owner refuses an overlapping
groceries assumption at `dates`, and the editor stays open with its dates
marked. It opens no dataset.
`cur_038_reconciliation()` in `native/Tests/ReconciliationTests.swift` replays
`fixtures/native/v1/reconciliation-journey.json`, which
`cur_038_reconciliation_fixture` records on a checking account with posted
statement balances of 1,020.00 USD on 31 October and 1,000.00 USD on 30
November and an older October claim. November's statement sends one `Preview`
of a Balance `EvaluateReconciliation`, then one `Submit`; the claim shows
"Proposed", and Confirm sends its dependency digest. October's claim shows
"Partially supported", a 20.00 USD difference and its reason, with Dispute and
no Confirm, and Dispute sends the owner's reason. The Claims list shows all
three claims as `QueryClaims` gives them. It opens no dataset.
`cur_038_investments()` in `native/Tests/InvestmentTests.swift` replays
`fixtures/native/v1/investments-journey.json`, which
`cur_038_investments_fixture` records: brokerage cash of 3,000.00 USD, 10
SYNA bought for 1,000.00 USD and priced at 111.00, 25 SYNA opened with an
unknown cost, and 6 SYNB split 2-for-1 whose only price is on basis 1. Each
valuation, allocation and unrealized query names the reporting currency
from `QueryDataset`. The cash, SYNA and SYNB rows match the valuation, and
the SYNB row reads "Unknown value: the latest price is for basis 1 and the
holding is on basis 2". The lot of the 25 SYNA reads "Unknown basis"
and its unrealized amount "Unavailable: a lot has an unknown cost". Selecting
another account while the first answer is out shows only the second
account's rows. It opens no dataset.
None of these tests proves a real Keychain, LocalAuthentication, signing
identity, launch by launchd or registration with macOS.
`CurrentsPlatform`, `CurrentsClient`, the CurrentsApp and CurrentsOwner
executables and the iOS targets link no Rust.

`CurrentsProductionQualification` is a distinct plan with an explicit failing
prerequisite assertion. It is not an empty successful plan and does not substitute
synthetic applications for signed installed targets. Later production owners
must replace the blocker with actual authorized installed-target evidence.

CaptureAvailability conditionally imports FinanceKit on iOS and is guarded at
iOS 18.0. Automatic acquisition always refuses while entitlement/account
qualification is absent. This proves the disabled policy, not real entitlement
availability or provider access.

## Observed tools and evidence

After separately approved installation/setup, observed Xcode 27.2 (27B52),
macOS/iOS SDK 27.2, host macOS 27.0.1 (26A434) arm64. Observations are recorded
under `native_platform` in `tools/versions.lock.json`; both minimum macOS runner
and qualified iOS destination remain null. No device identifier is invented.

Working-tree current-host tests executed all three Swift assertions successfully:
`cur_004_1()`, `cur_004_4()`, and `cur_004_actor_c_roundtrip()`. The first launches
both bundle executables and checks their actor/C output. Initial absent-project
red and the test-plan variable-expansion failure are preserved alongside green
logs. iOS arm64 Simulator SDK build-for-testing succeeded with deployment 18.0;
no iOS simulator runtime/device was available and no iOS test executed. The
production plan returned its explicit prerequisite failure. Exact candidate
qualification must be repeated after freezing the final reviewed candidate.

## Acceptance ledger

- `cur_004_1`: current-host portion measured; actual locked-baseline macOS arm64 build/launch
  remains missing. Setting deployment target 15.0 is not an actual OS run.
- `cur_004_2`: preserved candidate b712be2 passed a real Linux core build with
  native unavailable; it is stale for the resumed candidate and must be rerun.
- `cur_004_3`: public CLT-only counterexample and ticket-dispatch test pass;
  both require a nonzero blocked result, not an app-pass claim.
- `cur_004_4`: disabled-acquisition test passes on current macOS and iOS SDK
  compilation succeeds; actual qualified iOS 18 destination remains unavailable.

No final acceptance, issue closure, production qualification or native shipping
claim follows from this partial matrix. Preserve raw outputs, fixture hashes,
exact candidate identity and independent review before any readiness decision.

## Candidate-bound evidence aggregation

The local evidence format is versioned and contains command receipts, not manually
selected pass flags. Every receipt retains the exact program, argument vector,
exit status, stdout/stderr and SHA-256 of both raw outputs. Each matrix entry
captures HEAD, the committed tree identity and worktree status before and after
execution. The aggregate evaluator must reject stale candidates, dirty trees,
changed trees, missing or duplicate roles, failed commands, mismatched commands,
missing assertions, zero tests, skipped tests and wrong runtime environments.
The five roles are `macos-minimum`, `macos-current`, `ios`, `linux` and `clt`.
Debug and Release are required for each Apple runtime role.

The minimum macOS role must execute on the exact
`native_platform.requested_macos_runtime_baseline` version (initially 15.8.2)
on arm64. The field is a requested qualification input, not observed proof.
The macOS 15.0 compilation/API floor remains unchanged and does not imply
runtime support for 15.0. Missing or malformed baseline values fail closed. The current role
uses the current macOS version recorded in the inventory. Different host roles
may use different full Xcode/SDK versions; each records its own exact versions
and requires Swift 6 or newer. In particular, an Xcode release requiring a newer
host cannot be imposed on the locked minimum-runtime runner. iOS 18.0 is the deployment/API
availability floor. Qualification accepts actual iOS 18.x minor and patch runtime
results, including 18.5 and 18.6. Fixed-destination mode uses the exact destination
from the checked-in inventory. Runtime-pinned simulator mode instead locks
`native_platform.requested_ios_simulator_runtime` (initially 18.6), captures
actual simulator inventories and deterministically selects an available UUID
from that exact runtime. These modes are mutually exclusive. A null fixed
destination is allowed only with a valid requested simulator runtime. Each result
records its actual runtime; no result claims execution on untested iOS 18.0. Linux evidence requires the
native directory to be absent before and after the build, with only unstaged
native-file deletions allowed. It records `uname -m` and `rustc -vV`, requires a
Linux compiler host triple matching that architecture, and passes that triple
explicitly as `cargo build --target`. Ambient `CARGO_BUILD_TARGET` or Cargo
configuration therefore cannot substitute a cross-target build. The collector
does not remove that directory.

These artifacts are local qualification records from trusted operator-controlled
runners, not signed remote attestations. Hashes detect corruption, not malicious
rewriting by someone who controls the artifact. Aggregation treats supplied
artifacts as read-only data and never executes their commands or paths. Synthetic
positive evaluator fixtures exist only inside unit tests and are not operational
qualification evidence. Production installed-target qualification remains
separate and blocked by its own test plan.

Collect each role on its actual runner, at the same clean committed candidate:

```sh
cargo xtask qualify native-platform --emit macos-minimum
cargo xtask qualify native-platform --emit macos-current
cargo xtask qualify native-platform --emit ios
cargo xtask qualify native-platform --emit linux
cargo xtask qualify native-platform --emit clt
```

Each invocation writes a fresh `target/qualification/native-*/evidence.json`.
Successful collection still exits nonzero with **Blocked**, because one role is
not the complete gate. Failed or incomplete runs retain their receipts and cannot
qualify. The Linux collector requires the operator's isolated checkout to have
`native/` already unavailable; it does not rename or delete files. Other roles
require a fully clean checkout. Native input bytes are checked against committed
sources before and after each non-Linux run, in addition to the tree/status checks.

Transfer the five complete artifacts to a clean checkout of that candidate and
run the read-only evaluator (paths can be in any order):

```sh
cargo xtask qualify native-platform --aggregate \
  /evidence/minimum/evidence.json /evidence/current/evidence.json \
  /evidence/ios/evidence.json /evidence/linux/evidence.json \
  /evidence/clt/evidence.json
```

The report hashes each imported artifact and labels inherited assertion results
`native-evidence-receipt`. Imported commands are never reported as executed by
the aggregate invocation. A complete valid matrix can pass the CUR-004 synthetic
platform gate; its result still explicitly records production as **Blocked**.
There is no command-line production override. Existing older `current-host.json`
observations lack this protocol and must not be converted by filling in claims.
Rerun collection after freezing the candidate instead.

In fixed-destination mode, the inventory value is a
string with the exact form `platform=iOS Simulator,id=<qualified identifier>` or
`platform=iOS,id=<qualified identifier>`. The evaluator checks both that ID and
platform against xcresult's executed device and requires a numeric iOS 18.x
runtime version with two or three components. It rejects versions below the
18.0 floor, malformed versions and other major versions. SDK or deployment
target values do not replace actual runtime evidence. Debug and Release must
still pass every required assertion on arm64 at the locked destination.

In runtime-pinned simulator mode, the canonical emitter captures raw command
receipts for `xcrun simctl list runtimes -j` and `xcrun simctl list devices -j`.
The evaluator independently selects the lexically first available UUID from the
exact pinned iOS runtime identifier/version and checks it against each build
destination and both actual xcresult UUID/runtime/platform observations. Missing,
malformed, duplicate or unavailable inventory, conflicting modes, and identity
mismatches fail closed. No device/runtime creation or installation is attempted.

The macOS minimum criterion is the explicit locked patched-runtime baseline,
not an arbitrary 15.x runtime and not the 15.0 compilation target. No untested
OS is claimed. The positive 18.5/18.6 evaluator fixtures are synthetic
unit tests only; they do not qualify a runtime or populate the null destination.

## Hosted patched-OS observations (supplemental only)

The `native-supplemental.yml` workflow supports manual dispatch and PRs
that change native inputs or its collector. It does not replace the existing CI
or the exact-minimum platform gate. Its `macos-15` hosted runner is required to
actually report arm64 and macOS 15.x; an Intel or different-major runner fails.
The job selects the preinstalled Xcode 16.4 through job-local `DEVELOPER_DIR`,
records the actual Xcode/Swift/SDK/OS build versions, and never changes the
machine's selected developer directory. Availability is checked during the run,
not inferred from a runner label or an older inventory.

`tools/native-supplemental.py` reads the existing simulator runtime and device
inventories. It selects the latest available numeric iOS 18.x version, breaking
ties by simulator identifier. It records that exact identifier and actual runtime
as a **supplemental destination**, never as a `tools/versions.lock.json` pin.
Missing Xcode or a preinstalled usable runtime/device blocks collection with no
installation, runtime download, device creation or settings-change fallback.
The retained script is restricted to a GitHub Actions environment to avoid accidentally
starting native builds on a local machine.

Both macOS and iOS execute the existing synthetic plans in Debug and Release,
with signing and parallel testing disabled. The collector requires the exact
nonzero assertion sets, all Passed, matching summary counts, no failed/skipped
or expected-failure tests, actual arm64, actual macOS version/build matching the
host, and actual iOS version/identifier matching the selected simulator.
It records the exact workflow/checkout candidate SHA, committed tree and clean
worktree before and after execution. A successful observation is not accepted
if the candidate or worktree changes.

The failure-safe artifact upload preserves raw command stdout/stderr, their
SHA-256 digests, parsed tests/summaries and xcresult bundles under
`target/native-supplemental/`. The report uses the distinct
`SupplementalNativeObservationV1` schema. A successful workflow means only that
four supplemental runs were observed. Its native and production qualification
statuses remain **Blocked**, with minimum-runtime qualification **Pending**.
This report cannot be supplied to the five-role native evidence aggregator.
A macOS 15.8.x or iOS 18.5/18.6 observation must retain its actual version.
A supplemental report never counts as full qualification.

The workflow has a read-only contents token, no supplied secrets, no persisted
checkout credentials, immutable action references and a 30-minute job limit.
The collector has a shorter 25-minute budget and per-command timeouts. Offline
counterexamples can be run without Apple tools or network access:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tools -p test_native_supplemental.py
```

## Runtime support scope correction

The original exact 15.0 runtime promise was an implementation-plan choice, not
an owner compatibility requirement. The locked patched baseline avoids a separate
unpatched-OS VM while making the intended support boundary explicit. Compile/API
floor, requested runtime baseline, observed runtime and full qualification are
separate claims. The baseline remains **unqualified** for this changed candidate;
`minimum_macos_runner` and the qualified iOS destination remain null. Complete
same-candidate evidence and independent review are still required. Production,
signing, FinanceKit, financial and dependency-security gates are unchanged.

## Hosted canonical partial collection

The updated workflow avoids rerunning the same native configurations through
both collectors. It retains the supplemental implementation, tests and historical
reports, but installs the pinned
Rust toolchain and runs only `tools/native-canonical.py` for new observations. It calls the existing
canonical emitter for `macos-minimum` and `ios`, preserving fresh raw artifacts
and logs. PR collection checks out the immutable PR head SHA, not the synthetic
merge ref, and verifies it against the workflow-provided expected candidate.
Each role has a ten-minute process timeout within the thirty-minute job budget.
On timeout the helper terminates its owned process group, force-kills remaining
members even if the leader exited, reaps its direct child and checks group
disappearance. Partial stdout/stderr and an explicit timeout receipt with actual
return code/signal are retained; timeout never counts as collected evidence.
A successful individual emit intentionally exits nonzero with the
exact collected-but-incomplete report; the helper accepts only that outcome,
a clean matching candidate/tree, successful captured commands, and a fresh
artifact in the owned qualification directory. Generic Blocked/error output,
missing/stale artifacts or path escapes fail the workflow. No blanket
continue-on-error or production override is used.

These two collected roles do not qualify the full matrix. The current-Mac,
Linux-with-native-absent and CLT evidence must still be collected at the exact
same clean candidate and all five artifacts must pass canonical aggregation.
Historical supplemental artifacts remain supplemental; neither this code nor
its synthetic tests establish any new native execution result.
