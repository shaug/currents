# Serialized commands

C03's Service operations (`preview`, `preview_import`, `submit`,
`command_result`, `cancel` and `query`) compose the accepted encrypted C04
writer and C05 frozen instructions. This is a synthetic-only private library boundary, not a
signed host, a complete financial domain engine, or production activation.
`Service::new` takes ownership of one EncryptedStore, dataset/instance identity,
HostGrants, CommandPlanner and a fresh TrustedClock. It rejects Production and
awaits the rejected store's close. The trusted owner maps the file to the dataset
and establishes its instance/session identities; caller DTOs cannot do this.

## Trusted seams and dependency direction

Service imports the already-owned C03 DTOs from currents-protocol. Protocol
depends only on types; service has no SQLx, cipher or accounting dependency.
Storage exposes PreparedCommit, CommitControl, CommitReceipt, command_record and
audited_prefix. These are private typed adapters over existing history and native
transactions, not public SQL, native commands or callbacks. The service uses the existing wire types,
schema attestation, source pins and checkpoint codec v1.

CommandPlanner prepares a typed DecisionPlan and C05 AccountingBatchV1 from the
service's verified DomainState at its current prefix, with effects, warnings, approval scope,
manifest/decision identifiers and exact policy reference. It owns domain meaning
and must reject unsupported operations. Service rejects caller-supplied decision
or manifest records, stamps decision actor/grant/time/command metadata itself and
binds the entire plan in closure_digest. Every frozen native account/posting must
be covered by both the effects and approval account scope. Storage freezes the
plan's accounting again at the service's verified projection and refuses any
other batch with `IntegrityFailure` before it stages or writes anything. It then
validates the frozen manifest, its prefix and limits, and publishes effects, result, invalidation declarations,
domain records and native state through the one accepted transaction. Before
COMMIT, and after the last point where a cancel can stop the commit, it runs the
service's check: replay's per-commit checks, which move the verified projection
over the commit. A refusal rolls both sides back with
`IntegrityFailure`. There are
no separate result or invalidation authorities. Future projections must consume
the committed invalidation declarations rather than claim they already ran.

HostGrants is a trusted, non-wire interface. authenticate checks the actual current
session, client, dataset, instance, expiry, capability and revocation. Command,
effect and query checks enforce the current scope. authorize_result requires the
original authorized scope or fresh owner authority using the admitted identity
or durable decision provenance and effects; it must cover accounts, record IDs,
amounts and other fields before revealing a digest conflict. Missing-result
lookups also require authorized scope. The host's approval verifier checks the
helper proof against the complete supplied challenge. These are explicit host
obligations, not properties granted by possession of an arbitrary UUID.
Synthetic HostGrants, clocks and fixture planners live in integration-test
support only.

`DomainPlanner` (`crates/currents-service/src/planner.rs`) is the service's
CommandPlanner. It holds no state. Each preview and query passes it the
service's verified DomainState, so one planner serves every commit. It routes
each supported operation to its domain engine and refuses every other
operation with `UnsupportedVersion`. It answers `QueryPosition`,
`QueryHistory`, `Explain`, `QueryReview`, `QueryClaim`, `QueryReport`, `QuerySuggestions`, `QueryUnadopted`, `QueryDataset`, `QueryPlanning`, `QueryImportFormats`, `QueryCatalog`, `QueryClaims`, `QueryRules` and the six investment reads (C09) from the same state. Holding it grants no host authority: `Service::new`
rejects the Production profile. Before planning a `SetCommitment`,
`Service::preview` restores the commitment's calendar from the bytes the
history retains and passes it to the planner (C12, CUR-025 command route).

## Preview and admission

Preview binds the canonical stable body digest, expected head, exact effects,
warnings, approval scope and complete frozen-plan digest. Its internal challenge
also binds random nonce, client, grant, command UUID, dataset, instance, session
and issue time. It lives only in memory. The host publishes it to its approved
helper out of band; it is not a bearer field added to history or PreviewV1. A
preview the planner refuses returns its error and publishes no challenge. The
error's `detail` states a segment replacement's residual or the closure or
commit size that passes its limit (C02, C08). Verification is read-only so it
can repeat at execution. The service consumes the challenge once at admission.
It expires exactly 300 seconds after issuance and rejects a clock earlier than
issuance. An expired challenge, or none for the session and command, answers
`StaleBasis` with `RefreshBasis`, and the client previews again. A regenerated
challenge invalidates the old one. Only owner-approved commands are supported
here. Standing-rule adoption runs in the service's rule run after an owner
commit that writes legs (C10, CUR-019 rule run), under a `StandingRule` decision
rather than an owner one.

Submit authenticates and authorizes before any command lookup. An authorized
same-ID/same-digest durable retry returns the original result before a stale-head
check and without a second approval. A changed digest fails. The admission ledger
serializes duplicate detection and queued/running state. Fresh host time, session,
capability, grant, effects and approval checks run after admission waits and again
when work reaches the single writer. Stale queued plans fail without effects.
Queries authorize before planning/output construction, recheck after writer waits,
and require a matching dataset and a basis at or before the processed head. An
earlier basis reads the state at that commit, and the response names the newer
processed head, which labels the answer historical. A basis past the head is
refused.

Admitted work owns its inputs in a retained task. Dropping the submit future or
losing its reply does not cancel the writer. Completed durable entries leave the
in-memory ledger; history owns their retry identity and scope. Finished task
handles are reaped. Uncommitted settled identities remain tombstones so changing
their digest cannot bypass failed admission. There are at most 1,024 previews and
1,024 non-durable admissions/tombstones, with 128 MiB serialized
retained-plan/request budgets for each collection. A full ledger drops its oldest
tombstones to admit new work. It refuses before admission only when unfinished
commands fill it, and it never drops an uncertain command. A closed/reopened
audited owner may resolve absent work without retained tombstones.
Message/depth limits remain C03's 1 MiB/depth64; frozen-plan limits do not enlarge
the transport. Live authorization bytes never enter authoritative data.

## Settlement, close and restart

Admission distinguishes queued, running, commit-submitted and settled; the
commit-submitted phase is derived from the native writer's atomic CommitControl.
Canceling queued work can return DefinitelyNotCommitted. Canceling running work
requests rollback and returns Pending until successful rollback is observed.
COMMIT submission wins atomically against cancellation; a completed commit cannot
be undone. Commit/rollback uncertainty returns ResultUnknown, blocks further
mutation and requires closing/reopening the store. It never becomes a negative
result merely because a result row was not observed. A command task that panics
leaves the same state as an unknown COMMIT outcome: the service withholds its
prefix and projection, and the command reads `ResultUnknown`. Health then reads
`ReopenRequired` until close; a reopened service reads `RecoveryInProgress`
until its recovery completes.

Construction begins unaudited even though encrypted open performs its own
checks. `recover_into` holds the writer lock, runs the full C06 replay of the
source into a fresh destination, then checks that the source still holds exactly
the replayed commits with the same tip and native checkpoint
([complete frozen replay](replay.md)). Only that completion can authorize
absence. Status, cancel and an identical retry read durable history in every
health state, so a committed command returns its digest-checked result before
recovery, after a failed check and after an unknown outcome, while a missing
command stays `ResultUnknown`. Every command answer reports the service's
current health; history stores none. A preview before or during recovery, or after an
unknown commit outcome, returns `IncompleteBasis`; after a failed check it returns
`IntegrityFailure`. close stops admission, revokes host sessions, cancels queued and
rollback-capable work, drains submitted COMMIT and awaits all encrypted connection
shutdown before returning. Subsequent client calls are locked; a new owner needs
fresh host authentication. Failure to drain does not claim a fully closed owner.

The service tests cover dropped replies/new capabilities, changed digests,
unauthorized result probes, blocked writer status, pre-audit absence, stale plans,
queued revocation/expiry, mismatched approvals, scope canaries, actual precommit
rollback, close races, lost COMMIT acknowledgment and subprocess death before
COMMIT settles. Reopen checks native/domain prefixes and durable results. Fixed
fault controls are absent from default production features. Process kill is not
physical power-loss qualification. Synthetic passes enable no production gates.

## Bounded evidence intake

The trusted host passes an opaque `ImportEvidence` to `Service::preview_import`,
which gives it to the planner with the verified state; `Service::preview` gives
none. The evidence validates its capture once, when the host builds it, and its
clones share that one copy. The service keeps the evidence with the previewed
plan, where it supplies validated C07 capture content without placing bytes in a
command or preview. Its canonical descriptor binds full batch identity, receipt
and all retained content hashes/lengths. PublishImport must match the
descriptor, and the planner plans it once, with the capture's evidence engine at
the verified prefix. Unrelated commands cannot carry content. Raw content and
retained metadata count against existing admission bounds.
PreparedCommit carries the validated bytes only through private storage; the writer
stages and atomically promotes exact referenced content with the result/records,
then discards only that operation's staging tokens. Cleanup failure never changes
the reported outcome: a committed import still returns its receipt, and the next
open removes the leftover rows. A command without an import descriptor has no
import field in its canonical plan.

## Owner record commands

The seven investment tags, such as `RecordTrade`, and `RecordFxExchange`,
`RecordManualPosition` and `RecordLoanPayment` send an owner's records through
the same preview, approval, admission and retry path as every other command
(C11: CUR-021 and CUR-022 command routes, CUR-023 command route and CUR-024
command routes). The preview
digest depends only on the canonical body, so two clients that send the same
bytes get the same preview, and an approved submit commits once. Whether a
second client may read a committed result is a HostGrants decision. The
synthetic host lets every client that holds the owner's grant read it, so that
client's identical retry returns the original result.
