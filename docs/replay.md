# Complete frozen replay

C06 compares the ordered authoritative commits, ordered recognition and frozen
posting data, command-result/native-head identity mapping, and native canonical
leaves/head. Equal balances do not establish correspondence. Domain replay takes
only typed accepted commits. The storage adapter reads retained instruction bytes
and runs their recorded native semantics; it does not ask a current command
planner, wall clock, network adapter, or UUID generator for new decisions.

## Host lifecycle

A trusted host opens the existing source and a fresh encrypted destination, then
calls `ReplayCoordinator::rebuild(source.history(), destination)`. Destination
ownership is consumed and closure is awaited on both success and failure. Source
ownership remains with the caller, which must also await its close. Opening a
store reads no history, so the rebuild audits the source's native ledger and
every commit, and fails with `IntegrityFailure` when either is damaged. A nonempty
destination is rejected. Failed destinations remain untrusted and are never
activated. Each reconstructed commit must match the complete source commit,
including its intermediate native head, before the next commit proceeds.

`Service::recover_into(destination)` holds the existing serial writer boundary,
withholds the trusted prefix during reconstruction, verifies that the original
source is still valid and unchanged, and publishes the verified prefix only on
success. It refuses a nonempty destination and unfinished admitted work before
it withholds anything, and a busy store returns `StorageFailure` with the prior
prefix and health.
Unknown COMMIT outcomes still require close/reopen before this recovery step;
replay does not reopen a poisoned live writer. Local replay health is distinct
from source staleness, coverage and freshness. A query answers at the commit its
basis names and labels an earlier one historical, so it never returns a stale
result as current.

`Service::maintain` answers `MaintenanceRequestV1::Rebuild` with a check of
the service's projection against full replay. The check holds the writer lock,
so commands and queries wait while it runs, and withholds the prefix as
`recover_into` does. It replays the whole history into a store in a scratch
directory under a random key that nothing keeps, so it needs no recovery key.
It compares the snapshot hash of the projection it replaced with the replayed
projection's, keeps the replayed projection either way, and stores a snapshot
of it when the two differ. Damaged history fails the check as it fails
recovery.

This is not active-generation switching. Rebuilding another file does not make a
damaged original writable. `GenerationCoordinator` owns activation of another
file or key.

[Replay and command cost](performance.md) records how long a full `recover_into`
takes at household scale.

## Damage and evidence inspection

A forensic source uses an existing-file read-only/query-only cipher connection,
never creates missing files or changes journal mode, and never exposes a writer.
A trust failure accompanies evidence inspection. Required authority/schema,
reference, retained-blob or semantic failures remain failures. Native projection
and leaf damage may be reconstructed from intact authoritative frozen instructions;
all recorded intermediate expected heads still have to match the reconstruction.
An unavailable source leaf observation is explicit, not a fabricated equality.
The rebuilt report contains the destination's real fully audited leaf hash and
retains the source damage in `problems`. Only a forensic source rebuilds past
native damage; a store's own source fails with it.

A complete source rewrite together with all checkpoints cannot be detected without
an independent saved checkpoint. These checks are corruption/correspondence
checks, not protection against a privileged attacker rewriting every authority.
A record with an unsupported version fails replay with `UnsupportedVersion`; no
record is skipped to create apparently healthy totals.

## Qualification

Run `cargo test --locked -p currents-storage --test replay` and
`cargo xtask ticket CUR-011`. The four named assertions cover ordered identity,
date/organization changes despite equal balances, ambient-input independence,
distinct damage classes, and reproducible headless replay hashes. Cross-platform
qualification compares the exact `replay-v1` report on macOS arm64 and Linux
x86_64 at the same source candidate and fixture hashes. Current/MSRV and predecessor
regressions remain separate gates. No production or signed-native readiness is
implied by synthetic replay.

## Command-line verifier

`currents-verify ARCHIVE` verifies an owner's full archive offline, on macOS or
Linux, with no network, Mac app or owner process. The owner types the recovery
key's 64 hex digits on standard input. The verifier never reads a key from an
argument, a file or the environment, and it writes no copy of the dataset.

The verifier runs four steps:

1. **read** checks that the one argument, ARCHIVE, is a readable regular file
   and not a symlink. It runs before the verifier reads standard input.
2. **key** reads one line from standard input. On a terminal it prints
   `Recovery key: ` on stderr and turns echo off until the line ends. It
   ignores ASCII spaces and requires 64 hex digits in either case, so the
   digits may be typed in groups of four. The secret stays in a zeroizing
   buffer, and the verifier drops it before it prints a result.
3. **decrypt** reads the key ID from the archive's manifest with
   `ArchiveContainer::key_id` and builds the recovery key from the typed
   secret and that ID. A wrong key fails here.
4. **verify** calls `ArchiveCoordinator::verify_full`, which checks the
   archive's schema, bounds, relations and digests and replays its history
   into a store under a random key in a scratch directory that it removes.

A failed step prints one line on stderr and the verifier exits nonzero:

```text
currents-verify: <step>: <ErrorClass>, next action <SafeNextAction>
```

The class and action are the error's variant names. Every read or key failure
is `InvalidReference, next action CorrectInput`; a wrong key or altered archive
content is `IntegrityFailure, next action Recover`. The verifier never prints
the typed digits, and it never changes ARCHIVE or any file that existed before
it ran.

Success prints one line on stdout and the verifier exits 0:

```text
verified archive kind=<kind> records=<records> cutoff=<cutoff> journal=<journal_hash> domain=<domain_hash>
```

The kind is its variant name, such as `Full`. The counts are decimal and the
hashes are lowercase hex. The output holds no record content.

`fixtures/archive/v1/synthetic-full.cur` is one such archive, exported on macOS
arm64 from a synthetic history under a public fixture key: 32 bytes of `0x61`,
with a key ID of 16 bytes of `0x61`. Its test types that key and requires the
success line macOS printed for the file, so each platform's CI run compares the
verifier's output for the same file.

Replay moves one projection over each commit in place. It writes the commit's
records into the projection and keeps the values they replace, so a check turns
the projection back to the prior prefix, or forward again, without copying it.
A check that reads both prefixes at once reads the prior records through the
values replay kept. Some of the plans that replay derives again copy the state
or its records for their own checks.
The recognition and identity audits after each commit give the same result as
full audits of the whole projection, but they keep a trail of what the last
audit established, including each pending adoption that nothing consumed, with
its facts and accounts. When a commit writes only new IDs, the audits check its
new records against that trail as long as each one is of a kind that cannot
change an earlier adoption's audit: evidence, adoptions, pending expiries,
recognitions, new openings' first segments, catalog and policy revisions,
commitments, new accounts, relationship evidence before any association
revision or segment re-emission, manual observations, loan payments, unit
catalogs, securities, positions, holdings snapshots, trades, reinvestments,
corporate actions, disposal bases, lot transfers, exchanges and their rates,
and the organization, rule, reconciliation and review kinds. `AuditTrail::extend`
gives each kind's reason. The plan of an adoption, an expiry or a
reinvestment checks its legs, recognition, facts and any pending adoption it
consumes against the trail instead of auditing every earlier adoption. Any
other commit, such as a correction, an association revision, a segment
replacement or a second component on an account, and any new record the
trail cannot clear, gets the full audit. Once the projection holds a correction
revision, every later commit gets the full recognition audit, and once it holds
an association revision or a segment re-emission, every later commit gets the
full identity audit; those histories still replay in time that grows faster
than the history. The domain equivalence tests replay every admitted commit
both ways and require the same state, the same error and the same trail. They
also replay each commit the trail clears over a copy of the prior state whose
adoptions all fail their audits, which shows that the trail audited no earlier
adoption again.

Recovery retains the verified latest-record domain projection with its exact
prefix and the audit trail its replay built. Each of the service's own commits
moves that projection and its trail forward in place before COMMIT.
`Writer::commit` calls the service's check once the commit's native closure and
references are written, inside the writer transaction. It passes its last
cancel point and submits COMMIT before the check, so a cancel stops the commit
before the check moves the projection, and a cancel that arrives after the
check starts does not stop the commit. The check runs replay's
per-commit checks: retained content, domain records, the accounting index,
which must match the frozen batch, and the trail's audits. When a check
refuses the plan, the commit fails with `IntegrityFailure`: neither history
nor the native ledger moves, and replay health stays `Healthy`. The check may
have moved the projection part of the way, so the service drops it, and the
next preview, command or query rebuilds it from the history's start. Only a
refused plan or a failed COMMIT after the check drops the projection; a
cancelled commit leaves it at the prior head. After
COMMIT the service only takes the new prefix. It does not rebuild a second
native ledger for the commit, and it copies neither the projection nor the
trail. The planner reads both, so an adoption or an expiry plans against the
trail, and a position query and a dataset policy preview take their pending
adoptions from it, without auditing every earlier adoption. A query at an
earlier commit reads its pending adoptions from the trail too: the trail
records the commit that consumed each pending adoption, so `AuditTrail::at`
gives the ones nothing had consumed by that commit. After a correction
revision it gives none, and such a query runs the full audit. A preview that
arrives during a commit waits
for it and then sees the new head. A busy store, such as a full connection
pool or a held lock, fails no check: a rebuild it interrupts leaves replay
health as it was, and the next preview, command or query repeats it, or
returns the retryable `StorageFailure` while the store stays busy. Until then,
`verified_projection` returns `IncompleteBasis`. A newly opened service gets
its verified projection from `Service::launch`, which loads the stored
snapshot and checks the commits after it, or runs full replay, by the launch
rule in the [technical design](technical-design.md), section 11. The trusted planner
cannot bypass that check by returning only a matching head label. No new
query/economic policy is introduced here.

Replay derives each commitment again before the domain checks its commit. It
restores the commitment's calendar from the TZif bytes the history retains and
runs `CommitmentEngine::set` against the prior projection. The commit must hold
only that plan's records and its manifest, and must record the plan's
invalidations. Occurrence-match, scenario and forecast-run records return
`UnsupportedVersion`, because no engine checks them. `ReadOnlyStore::into_forensic` preserves a failed full-replay result on the same
read-only source; structural audit success alone does not certify these semantics.

Addressed parse products retain their immutable product IDs in the latest-record
projection. Reparse products coexist with prior
products. Receipt capture-metadata blobs are copied byte-for-byte
with all retained content, preserving capture time independently of receipt time.
