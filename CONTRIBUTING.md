# Contributing to Currents

Public development uses synthetic data only. Read docs/constitution.md and
docs/engineering-guide.md. No household or institutional credentials are needed.

Install Rust 1.99.0 with clippy/rustfmt and the separate candidate MSRV 1.94.0.
Run `python3 tools/install-ci-tools.py`, then set CURRENTS_TOOLS_BIN to the printed
absolute bin directory. CLI archives, including cargo-deny 0.20.2's official
release archives, are checked against tools/versions.lock.json.
Set CURRENTS_MSRV_BIN to the 1.94.0 bin directory. Gate commands are:

- `cargo xtask check quality`
- `cargo xtask check msrv`
- `cargo xtask check privacy`
- `cargo xtask ticket CUR-003`

Quality checks formatting, warning-free compilation, Clippy, generated contracts,
workflow safety, doctests/rustdoc and dependency policy, and ends by running the
docs gate, the CUR-001 ticket and the core gate. `cargo xtask check core` and
`cargo xtask check docs` run one of those parts alone. Production library/binary
targets deny unwrap/expect/panic and unchecked arithmetic. Test assertions and
build-only xtask are excluded from those production-only lints, but remain under
all-target warnings-as-errors. The production-only run builds without
dev-dependencies, so test-only APIs behind the `synthetic-test-fixtures` features,
such as `DomainState::records_mut`, do not exist there and a production call to one
fails the gate. Unsafe is forbidden by inherited workspace policy,
including types/domain/planning. `currents-ffi` alone denies it instead, so
that its exported C functions can read caller memory; each function that uses
it has an `#[expect(unsafe_code)]` with a reviewed entry in
docs/lint-allowlist.json. Do not weaken these settings to pass a check.
Build-only xtask uses exact-pinned syn 3.0.10 to parse Rust attributes rather than
splitting source text; conditional/macro-generated exceptions are rejected.
Function-scoped exceptions require an explicit reason and matching reviewed entry
in docs/lint-allowlist.json; `expect` also fails when no longer needed.
Release overflow checks are enabled and panic unwinds.

Schema drift compares the generator output byte-for-byte. Exact opened-schema
attestation verifies the authority migration. `include/currents.h` must match
the header `cargo xtask generate header` writes with cbindgen, byte for byte.
Any other file under `include/` or `migrations/` fails the quality gate with
`BLOCKED` until its ticket registers a drift check.

Name each integration test file after the behavior it covers, such as
`segment_replacement.rs` or `lot_basis.rs`, not after the ticket that added it.
`xtask/src/inventory.rs` lists the tests each ticket gate (`cargo xtask ticket
CUR-0xx`) requires, by package, file and test name. The core gate compares that
list with the tests the workspace binaries list, and fails when a listed test is
missing, or when an exact list lacks a test in its file. Update the list when you
add, move or rename a ticket's test. The same file names the fixtures and sources
that each gate hashes into its report, and a missing file fails the core gate.

Core and MSRV run the same tests as `cargo test --workspace`, except the
vendored doubleentry suite in `crates/currents-storage/tests/doubleentry_suite.rs`. Each
test runs in its own process on a pool sized to the machine's cores. Set
`CURRENTS_TEST_JOBS` to change the pool size; `1` runs one test at a time.
The pool fails a test that does not run exactly once and pass, including a
test marked `#[ignore]`, which `cargo test` reports without running.
Only the MSRV gate runs `cargo test --doc`, because the docs gate already runs
the doctests on the release compiler. It runs them alone before the pool starts,
because cargo holds the target directory's build lock until the last doctest
finishes and every test that starts cargo would wait behind it.
`CURRENTS_TEST_SHARD=K/N` runs part K of N of the schedule; CI splits Linux core
and MSRV into three parts and macOS core into two, each on its own runner, and
the last MSRV part runs the doctests. Nextest is not used.

`docs/slow-tests.json` lists the tests (and `doctests`) that may take longer
than `default_limit_seconds`, each with its own limit and a reason, longest
first. The pool starts listed tests first, in list order, and the shard split
spreads them evenly. In CI the core gate prints each test's start time and
duration and fails when a test runs past its limit. It kills a test, and every
process the test started, when the limit passes, and fails with
`<test>: killed at its <N> s limit` and the output the test printed until then;
the test's timing line ends with `killed`. Every run of the workspace gate,
local or CI, fails when the list names a test that no longer exists. Local runs
do not check limits or kill tests, because local machines vary too much. Each
limit leaves room above the test's slowest time in recent main CI runs, and its
reason records that measurement. AGENTS.md gives the rules for adding an entry.

The quality gate also rejects a function under `crates/` that calls
`Command::new("cargo")` or `Command::new(env!("CARGO"))`, directly or through
other functions or methods in the same file, unless
`docs/nested-cargo-tests.json` lists that file and function with a reason, and
it rejects entries whose function no longer starts cargo. Each CI job's timeout
leaves room above that job's slowest recent run, so a job that slows down
sharply fails instead of running for an hour.

A change that routes a command or a query adds a sample of it to
`crates/currents-service/tests/audit_fallbacks.rs`. That test fails when a
routed command or a position read runs the full recognition audit, unless its
`FULL_AUDIT` table names the case with a reason, and the reason names the open
ticket that removes the fallback.

The quality gate's bare-refusal check (`cargo xtask qualify bare-refusals`)
parses every `.rs` file under `crates/` and counts the `assert!` calls whose
first argument ends in `.is_err()`. Such a check passes on a refusal from the
wrong rule. `docs/bare-refusals.json` maps each file that still holds them to
its count, and a file it omits counts as zero. The check fails when a file's
count differs from its entry, and when an entry lists zero or a missing file.
New refusal tests use `refuses` instead, as AGENTS.md describes.

The quality gate's dependency check (`cargo xtask qualify dependencies`) runs
cargo-deny and rejects a dependency with no use. A normal or build dependency
needs a use in its crate's `src/` or `build.rs`, a dev-dependency needs a use
anywhere in its crate, and a `[workspace.dependencies]` entry needs a crate that
declares it. A dependency that stays only for its effect on the build, such as
one that turns on SQLCipher, needs an entry with its reason in `SOURCELESS` in
`xtask/src/quality.rs`. The check rejects an entry whose crate uses the
dependency or no longer declares it.

The CI `doubleentry` job's cache key covers `vendor/`, `patches/`,
`rust-toolchain.toml`, `.cargo/` and the suite's test file. The job hashes those
files with git, adds the OS and compiler, and looks for a recorded pass under
that key in the GitHub Actions cache. Only when it finds none does it run
`cargo xtask ticket CUR-005` and record a pass. It covers Linux and macOS with
1.99.0 and Linux with 1.94.0. The key leaves out xtask, so after a change to
xtask's test runner, change `doubleentry-v1` in the key to force a rerun;
deleting the cache entry also forces one. Run the command locally before
changing those files.
In CI only the quality-policy job installs cargo-deny; other jobs install the
tools with `--without-cargo-deny`. That job leaves out the docs gate and the
CUR-001 ticket (`check quality-ci`), because the docs and core jobs run them on
every push; `check quality` still runs both.

## Required checks and repository settings

The main branch ruleset should require these status names: `quality`,
`core (ubuntu-24.04, 1/3)`, `core (ubuntu-24.04, 2/3)`, `core (ubuntu-24.04, 3/3)`,
`core (macos-15, 1/2)`, `core (macos-15, 2/2)`, `msrv (1/3)`, `msrv (2/3)`,
`msrv (3/3)`, `docs`, `privacy`, `doubleentry (ubuntu-24.04, 1.99.0)`,
`doubleentry (macos-15, 1.99.0)`, `doubleentry (ubuntu-24.04, 1.94.0)`.
It should also require pull requests, up-to-date passing checks and maintainer
review for CODEOWNERS paths. Only a separately authorized administrator applies
the ruleset, after verifying the names on a real PR. Hosted checks must execute;
zero checks is not green.

The quality gate applies actionlint and the rules that follow to every file in
`.github/workflows`, and every file name there must end in `.yml`. Each workflow
is read-only, uses no secrets, triggers only on pull_request, push and
workflow_dispatch, checks out without persisted credentials, and uses only
actions at a commit that `tools/versions.lock.json` lists. The `ci.yml` workflow
uses checkout and cache actions. The cache holds only the `doubleentry` job's
pass markers. Only the non-required `native-supplemental.yml` uploads artifacts,
with `actions/upload-artifact`; it runs only on pull requests that change native
paths and on manual dispatch. Workflow JSON is the YAML subset accepted by
GitHub/actionlint and parsed without YAML ambiguities by the local policy gate.
Do not add a privileged trigger or secret-bearing job here.

## Dependency and policy updates

Review weekly Dependabot PRs; do not auto-merge. Verify official source/release,
checksum, minimal features, license and advisories; update exact inventory and
Cargo.lock together. Review native transitive sources, not just Rust licenses.
Run cargo-deny and both Rust/platform lanes plus affected golden/compatibility
suites. Urgent advisories get a separate reviewed fix. No blanket ignore or
unowned/indefinite exception is allowed. License policy is dependency compatibility
review, not selection of the application's final license. No release is authorized.
