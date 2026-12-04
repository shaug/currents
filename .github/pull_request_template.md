## Scope
Write "Closes #N" when merging completes the ticket. Write "Refs #N" when post-merge checks gate it; once those checks pass on main, edit this line to "Closes #N" so GitHub links the PR, then close the ticket by hand with the evidence. A Refs body never quotes a closing keyword (close, fix, resolve or their forms) followed by `#N`.

## Evidence
- Exact candidate, platform/tool versions, named tests, and counterexamples:
- Local quality/msrv/privacy results and remaining BLOCKED gates:
- Schema, header or migration changes and narrow lint exceptions:
- New or changed docs/slow-tests.json or docs/nested-cargo-tests.json entries, with CI durations and reasons:
- Dependency source, features, license, advisory review (if changed):

Synthetic fixtures only. Never attach raw private diagnostics or financial state.
