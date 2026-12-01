# Ordered authority (CUR008)

This private synthetic storage boundary extends C04. It does not implement C05
financial freezing, C03 (CUR-010) admission/idempotency/restart resolution, C07 parsing,
semantic replay, archive activation, or a production host. Public clients receive
neither SQL nor native handles.

## Transaction and order

One initialized SQLCipher file is one dataset. `Writer::commit` appends one commit:
canonical typed records, decisions, the expected prior domain head, a committed
result, staged content, and exactly one frozen accounting manifest whose native
closure runs in the same transaction (see [atomic closures](atomic-closures.md)).
The native-owned transaction applies the closure, obtains its checkpoint, then
performs only named Currents writes. Any failed record/reference check rolls back
the native effect too. Commit/rollback I/O uncertainty is not reported as definite
noncommit. Tests that need history `commit` would refuse use raw appends that
compile only with the `synthetic-test-fixtures` feature, which only
dev-dependencies enable.

Positions are all records in vector order, followed by decision envelopes in their
vector order. Explicit decision commit/item/command bindings must agree. Every
record variant is preserved, including OccurrenceMatch values. The complete canonical DomainCommitV1 is stored once, alongside
ordered item digests and a reference index. A commit digest is SHA-256 of
RFC8785 canonical DomainCommitV1 with its own `digest` set to 32 zero bytes. It
includes previous_digest, native mapping and result. Item digests and raw content
digests are independent SHA-256 values. SQL guards enforce contiguous sequence,
previous digest, foreign keys, uniqueness, and immutable committed rows, including
replacement attempts. Read/open verifies canonical bytes, item order/digests,
reference index, content digests, commit chain and checkpoint encoding. It never
skips a malformed record.

Readers pin an existing cutoff and one SQL snapshot. `HistoryStream::next` holds
one bounded commit, rather than a whole archive. Convenience `read_prefix` rejects
materialization beyond 64 MiB. Structured items are limited to 1 MiB, commits to
64 MiB and 20,000 items, and normalized observations to 10,000 per commit. These
are storage bounds, not C05's future native operation/closure qualification.
Content chunk and whole-file hashes are verified once per distinct digest per
commit. The reader retains only digest/verified-byte-count pairs bounded by that
commit's serialized references, then discards them before the next commit. Every
reference still checks its index membership, expected byte count and blob
visibility in the same pinned snapshot. No verification is reused across commits,
readers, content streams or reopen audits; payloads remain chunk-streamed.

## Native checkpoint codec v1

This small C04/C05 prerequisite is established by CUR008 and consumed by CUR009.
It does not freeze future financial commands, dates, precision or Documents.
The source is pinned doubleentry 0.9.0 commit
3c514c97169a98d96f0668e6addfd92e1e8f6f69. Use its unsigned
`Checkpoint::new(KeyName::from(ledger_id), TreeHead).text()` with origin
`currents/dataset-v1`, no extension lines, and exact UTF-8 bytes (including final
newline). This retains native size and root. `NativeHead.semantics_version = 1`;
`NativeHead.checkpoint = SHA256(exact checkpoint text)`. Persist the text with
each domain commit and verify origin, canonical round trip, empty extensions,
version and digest. Unknown versions fail closed. The version identifies this
pinned checkpoint adapter, not a claim that C05 financial semantics are complete.

Golden vectors in fixtures/contracts/v1/native-checkpoint.json cover an empty
domain history (native genesis), a real monetary append, and unchanged no-effect
mapping. Native and domain sequence numbers are never equated. Native roots are
assembled using Session::size, RootPlan and transaction-local stored nodes, never
by a separate reader that cannot see uncommitted writes.

## Source storage and staging

Staging is in encrypted tables in the same keyed file; no plaintext staging path
or key-bearing URI is accepted. Handles are opaque and not serializable. Files
are bounded to 100 MiB with 1 MiB chunks. Each chunk and whole content is checked
before publication. Identical bytes share one digest-addressed content object,
while every retrieval retains its distinct receipt. Changed content creates a
new immutable observation and prior-version edge. Publishing staged bytes,
receipts, observations, decisions and the receipt's cursor is one transaction.
No receipt or cursor is exposed before commit. Previously published incomplete
sub-batches keep their partial or truncated result; a later complete receipt
never rewrites them. Provider completeness claims and sanitization belong to the
acquisition adapter; storage cannot infer them. Unpublished staging is not
history. An append spends the handles it receives, along with the instruction
bytes a closure stages: the writer discards their staging rows when the append
returns, whether it committed or not. Opening a store removes any staging an
earlier session left behind, because every handle dies with the store that made
it.

## Reference inventory and limits

Definitions are indexed by kind, ID and explicit version (zero for unversioned
identities). Distinct definition versions coexist. Anonymous values get no
fabricated IDs. Account, unit, facet, planned-leg and nested posting identities
are indexed from their defining typed records. Stable family references check
existence/kind, not a hidden latest-version selection. Explicit PolicyReference
and forecast commitment versions require that exact version. References resolve
only within this file and at or before the referring commit, including same-
commit forward references. Decision actor/grant and source connection/device IDs
are provenance identities, not nonexistent authoritative actor/device tables.

Storage reads references from the typed record, never from its JSON. A typed
walk refers to every record, unit and account ID, amount and read basis a
record holds: to the record, as the ID's own kind or, for a bare record ID, as
any addressable kind; to the unit or account; to the amount's unit; and to the
basis's dataset and catalog version. A record's own ID defines it instead. The
exhaustive AuthoritativeRecordV1 match in storage/references.rs adds what the
walk cannot know: exact policy, date-policy and commitment versions, the
narrower kinds that evidence and claim dependencies may name, and storage's own
families, such as facets, planned legs, pending adoptions and successors. Every
record kind that states a schema version must state the one storage accepts. A missing ID or wrong kind
fails the transaction. Storage does not claim that
absent provenance contract or semantic allocation conservation is implemented.

Committed CommandResultV1 effects receive the same structural checks on append,
prefix reads and reopen. `records` and `invalidations` resolve to the existing
addressable authoritative record-family set used by generic record references;
anonymous values, cache identities, Account and Unit identities are not members
of that set. `accounts` resolves to Account families defined by
AccountComponent.account_id, and each `amounts[].unit_id` to Unit families defined
by catalog units. Exactly one permitted kind must exist in this dataset at the
same or an earlier commit; multiple versions of that kind are not ambiguous and
no latest-version meaning is introduced. Each `records` and `invalidations` ID
is one search of the definitions' ID-led primary key, which counts the permitted
kinds that define it. These result references remain in the canonical commit
rather than synthetic item/index rows. Validation runs after
same-commit definitions are available and before publication, so a bad result
rolls back any native operation. Amounts are validated by the existing amount rules. This does
not validate accounting meaning, require referenced records to have changed,
execute invalidations, authorize commands, or implement C03 command lifecycle.

## Integrity and compatibility

Hash chains detect corruption and disagreement with independently retained
checkpoints. An attacker rewriting every local record and digest consistently
cannot be detected without an independent checkpoint. Tests demonstrate both
sides; no stronger claim is made. SQL triggers protect the supported engine, not
a privileged attacker. Process exit tests do not prove physical power-loss safety.
Schema attestation includes the exact authority migration. Pre-CUR008 files fail
closed rather than receiving an in-place authoritative migration; the later
migration owner must supply backup/staging/activation qualification.

Context-specific policies are not interchangeable. Decision governance pins an
exact DatasetPolicy bundle; that is structural provenance, not an executable
policy-definition claim. HolidayCalendar references are rejected until C02/C12
provide a versioned calendar definition. Forecast assumption references resolve
only to the exact embedded assumption in that saved run, never another run with
the same UUID. Facet references are scoped to their observation, and planned-leg
identities to their commitment family; a matching UUID in another context is not
sufficient. These structural checks do not supply the missing exact parser or
occurrence-generation semantics.

The following is a new coordinator-approved C02 structural clarification, not an
inference from repeated IDs in old shape fixtures: DatasetPolicy opening_policy
and withholding_policy are DatasetPolicy family links. A self-link permits
structural bootstrap only; it does not prove usable adopted rules. Recognition
`date_policy` now resolves only an exact C05 DateConversionPolicy ID/version.
A governance DatasetPolicy is the wrong role and fails the reference check;
HolidayCalendar remains UnsupportedVersion. Structural storage resolution does
not execute conversion, adoption or calendar semantics. C05 frozen manifests
reference bounded encrypted instruction content and preserve the structured
record1MiB limit. See [accounting freeze](accounting-freeze.md).
