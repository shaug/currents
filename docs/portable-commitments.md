# Portable commitments

C12 owns civil recurrence and durable planning revisions. The planning crate has
no accounting, storage, native, clock or filesystem capability. CommitmentEngine
returns the existing typed DecisionPlan with NoEffect accounting and explicit
commitment invalidation. The service's `DomainPlanner` plans each
`SetCommitment` command with `set` and the calendar that the service restores
from retained bytes (C12, CUR-025 command route); passing time never calls
recognition. Service replay runs `set` again on each stored commitment against
the prior projection, with the calendar bytes the history retains, so replay
fails on any commitment that `set` refuses. Matching allocations and forecasts
remain with their respective owners.

## Explicit calendar evidence

CalendarEngine::new(zone, timezone_data_version, retained_tzif_bytes) checks size
before parsing and fingerprints the supplied bytes. New snapshots must exactly match
the pinned bundled IANA release. from_saved(calendar_data, retained_tzif_bytes)
restores an already accepted snapshot by exact digest/length/name/version even
after the bundled release changes. calendar_data() produces the
existing ForecastCalendarDataV1 snapshot with content digest, byte count and
application/tzif media type. The trusted owner retains these exact bytes through
accepted content history before accepting a commitment that references them.
The planning crate does not retrieve or stage content; the service reads it.
`Service::retained_calendar` restores the calendar a snapshot names from the
bytes the history retains, with from_saved, and refuses a snapshot whose bytes
the history lacks. Replay restores each stored commitment's calendar from the
same bytes. A missing content object fails the storage reference audit. A
caller must supply retained bytes and their recorded name/version, never
substitute whatever tzdb happens to be installed.
Expansion compares the entire snapshot. A changed digest, length, zone or
release label fails visibly. A newer library/database does not rewrite an
existing snapshot or expanded result.
A commitment's revisions may save different snapshots of the household's
zone. `CommitmentEngine::with_calendars` holds several calendars, and each
generation expands only with the calendar its last revision saved, so a
generation's dates never change when the bundled release does.

Civil dates remain dates. Only an explicit local datetime conversion takes a
ConversionPolicy: Reject, Earlier or Later. Both nonexistent and repeated local
times require that explicit choice. No implicit midnight or process timezone is
used.

Recurrences use the proleptic Gregorian calendar, anchored to the supplied due
date. Ordinals are zero-based and independent of the requested forecast window.
Daily and weekly intervals are whole positive integers. Monthly day rules clamp
without drifting the anchor; LastDay stays distinct from Day(30). Annual February
29 clamps in nonleap years. One, three and twelve calendar-month windows include
the clamped ending date. Start/end and explicit per-ordinal exceptions filter the
expansion. Default settlement is the due date, including weekends. Explicit next
or previous weekday rules are supported. Explicit ranges preserve the supplied
relative offset to the anchor. Expansion infers no bank calendar.

## Revision and supersession contract

CommitmentV1 adds series_generation, calendar_data and optional supersession.
The calendar_data field is boxed in Rust to keep the authoritative record enum
bounded; its JSON representation is the existing unwrapped calendar snapshot.
Each revision is a record with its own ID. Its revision field
(RevisionV1, C02) names the commitment's identity, which is the first revision's
ID, the revision's version, and the revision it replaces. A new commitment is its
own identity at version 1 and generation 1. Each edit is a new revision one
version later that names the current revision as its prior, and the command
invalidates that prior revision. Occurrence keys, CommitmentVersionV1 and
ScenarioV1.commitments name the identity. Amount/date edits retain the same
generation and occurrence keys; occurrence.version follows the revision's version.

A changed recurrence pattern must advance generation exactly once and name the
exact prior commitment version and generation in CommitmentSupersessionV1. Its
from_ordinal retires every prior-generation key at or after that ordinal unless
an explicit one-to-one old→new mapping is supplied. An explicit absent target
also records retirement. A mapping cannot name a different commitment, an
incorrect generation, a nonexistent ordinal, an ordinal before the cutoff, or a
duplicate target. Its required not_before civil date records the exact inclusive
predecessor boundary, calculated as the maximum of:

- the previous generation's not_before, when present;
- the nominal previous-series date at from_ordinal;
- one civil day after each still-active previous-series exception before
  from_ordinal, including date-shifted exceptions that survive the transition.

Skipped, out-of-bounds and retired exceptions do not raise the bound.
If a surviving exception is on the maximum CivilDate, no successor date exists
and the transition fails with PrecisionOrOverflow; the bound never wraps or
saturates. A bound at the maximum date itself remains representable. Calendar
expansion still rejects a requested horizon extending beyond the date range.
The caller supplies this exact field; admission verifies it from the previous
revision without looking up storage. It must not be loosened or tightened
arbitrarily. The new series starts at or after not_before. Every later
same-generation revision also enforces that lower start bound while retaining
the entire supersession unchanged. Safe backward start/date edits within the
boundary preserve keys, and earlier anchors can leave out-of-bounds ordinals
inactive. A subsequent transition inherits the bound even in that case.

State keeps every revision: Records::revisions(identity) gives them oldest
first, and Records::current(identity) gives the latest. Storage checks the chain:
each identity defines each version once, and each later revision refers to its
prior at the version before its own. Later same-generation revisions preserve
their generation transition unchanged.

resolve_occurrence takes one commitment's revisions in order, as
Records::revisions gives them, and resolves old keys through every successive
transition. A retired key and its attached matches are inactive. A remapped key identifies the single target expectation;
it never contributes a second expectation. Resolution checks the final target
against its generation's latest revision: a later Skip or date/bounds
edit that removes it makes both direct and remapped keys inactive (None). A key
that never existed in any accepted revision is invalid, not retired.
expand_history uses the latest revision of each series and excludes
retired/remapped source expectations.
These APIs define retirement only, not actual/pending allocation or matching
algorithms. Saved snapshots and results retain their original interpretation.

## Synthetic qualification

cargo test --locked -p currents-planning --test portable_planning covers the four named
portable assertions. cargo test --locked -p currents-service --test durable_planning
covers synthetic C03 persistence through `DomainPlanner`, retained TZif content
and reopen without financial postings; it reads every revision from each
reopened service's state. The occurrence-identity assertion and the existing single
service assertion also cover unsafe backdate rejection, safe backwards edits,
surviving shifted exceptions, inherited boundaries over successive transitions,
immutable saved expansions and upper civil-date bounds. The non-null
fixtures/planning/calendar/supersession.json golden retains the required boundary;
missing boundary fields are rejected rather than inferred from later state. cargo xtask ticket CUR-025 requires both suites and reports
the executed assertions/output digests. Schema fixtures remain structural
synthetic vectors, not usable household commitments or production qualification.
