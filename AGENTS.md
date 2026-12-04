# Agent instructions

These rules apply to every change in this repository. CONTRIBUTING.md explains
the gates in detail, and docs/engineering-guide.md explains how work moves from
ticket to merge.

## Data

Use synthetic data only. Never commit, paste or attach household data,
institutional credentials, raw private diagnostics or financial state.

## Checks

Run these gates before you push:

- `cargo xtask check quality`
- `cargo xtask check msrv`
- `cargo xtask check privacy`

`check quality` also runs the core gate, the docs gate and the CUR-001 ticket,
so a separate `check core` or `check docs` repeats work.

A failing check means the change is not ready. Do not weaken lints, compiler
settings, `deny.toml` or CI to make a check pass. A function-scoped lint
exception needs a reason and a matching entry in `docs/lint-allowlist.json`.

Worktrees under `.claude/worktrees` sit inside the main checkout. Tests that
start `cargo` (each one is listed in `docs/nested-cargo-tests.json`) fail there
because cargo finds the parent checkout's `Cargo.toml`. Before you treat those
failures as real, copy the worktree without `target/` and `.git/` to a directory
outside the repository, run `git init` and commit there, and run the gate from
the copy.

## Test cost

CI runs each test in its own process and fails any test that runs past its time
limit. Unlisted tests get 30 seconds. Tests listed in `docs/slow-tests.json` get
their own limit and start first, in list order. CI prints each test's duration
as a `core test start_ms=... duration_ms=...` line in the core and MSRV logs.

- Reopen or restart the service only when reopening is the behavior under test.
  Each reopen replays the whole history, so a test that reopens after every
  commit gets slower with the square of its commit count. The planner plans
  from the service's verified state, so a test keeps one planner for the life
  of its service. A test that needs a fixture planner passes it to
  `Fixture::with_planner` or `Fixture::at_path_with_planner`
  (`crates/currents-service/tests/support/lifecycle.rs`), which open the
  service with it.
- Do not start `cargo` from a test. Each nested build competes for the shared
  target directory and slows every test running beside it. The quality gate
  rejects any function under `crates/` that calls `Command::new("cargo")`,
  directly or through a helper in the same file, without an entry in
  `docs/nested-cargo-tests.json`. Ask the maintainer before you add one.
- When a test runs past its limit, make it faster. Add or raise an entry in
  `docs/slow-tests.json` only when the test needs the time, give a specific
  reason, and say so in the pull request. The maintainer reviews every change
  to that file.
- When you rename or delete a listed test, update its entry. The core gate
  fails when the list names a test that no longer exists.

## Refusal tests

A test that asserts only `result.is_err()` passes when the wrong rule refuses
the input, so a refusal test names what the refusal names.

- Assert a refusal with `refuses(result, "field.path")`, or with the error
  class when the refusal names no field. `refuses` lives in
  `crates/currents-domain/tests/support/refusal.rs`; a test in another crate
  includes that file with `#[path]`.
- `docs/bare-refusals.json` lists the files that still hold bare
  `assert!(… .is_err())` checks, with their counts, and the quality gate fails
  when a file's count differs from its entry. When you change a listed file,
  convert its bare checks and lower its entry, or remove the entry at zero.
  Never raise an entry.

## Pull requests

Fill in every section of `.github/pull_request_template.md`. For a new or
changed slow-test entry, give the durations from the pull request's own CI run.

Write "Closes #N" when merging completes the ticket, and "Refs #N" when
post-merge checks gate it. Once a Refs PR's post-merge checks pass on main, edit
its body to "Closes #N" so GitHub links the PR, and close the ticket by hand
with the evidence. A Refs body never quotes a closing keyword (close, fix,
resolve or their forms) followed by `#N`, because GitHub closes the ticket at
merge when it finds one.
