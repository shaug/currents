# Shared implementation contracts

Code must follow these shared names and boundaries. Read [the technical design](../technical-design.md) first. Each owning ticket publishes its exact versioned schema and golden examples before consumers merge. A referenced contract is part of each issue's scope; consumers may not invent an alternative signature or change semantics. Private storage types are never wire types. Rust functions below return `Result<T, EngineError>` unless the signature explicitly says otherwise. Collections are bounded by the design, not implicitly unlimited. Async functions own their inputs across await points.

<a id="c01"></a>

## C01: Workspace and verification, owner CUR-001

Files: `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/config.toml`, `xtask/src/main.rs`, `xtask/src/checks.rs`, `tools/versions.lock.json`.

Workspace members: `currents-types`, `currents-protocol`, `currents-cipher`, `currents-transfer`, `currents-domain`, `currents-accounting`, `currents-storage`, `currents-service`, `currents-planning`, `currents-acquisition`, `currents-ffi`, `currents-verify`, and `xtask`. All are `publish=false`. Types has no storage/platform/runtime dependencies; domain and planning depend on types; accounting depends on types, cipher and the patched kernel; storage depends on types/accounting; service composes domain, planning and storage; acquisition yields typed evidence to service, never writes storage; protocol converts types; FFI calls service. The verifier composes storage and replay without Apple APIs/network. Only accounting calls native accounting APIs. Private currents-cipher owns the reviewed SQLCipher connection profile/key initialization shared by storage and transfer, and the driver-error sorting that storage and accounting share; it depends only on SQLx/sys and secret wrappers, not service/domain/accounting. currents-transfer is an iOS transfer-only staticlib depending on types/protocol/cipher and serialization, never owner/service/domain/accounting. Platform glue may call system crypto, never implement accounting.

`cargo xtask check <lane>` executes explicit checked-in commands for `quality`, `quality-ci`, `core`, `msrv`, `docs`, `privacy`, `native`, `security`, `deep`, `release` and `all`. `cargo xtask ticket CUR-NNN` runs the tests that `xtask/src/inventory.rs` lists for the ticket, by package, target and test name, and fails when a listed test is missing, ignored or failing, when an exact list lacks a test in its target, when the ticket has no registered suite, or when a prerequisite is unavailable. `cargo xtask qualify <gate>` produces a versioned pass/fail report plus inputs and evidence, never a fabricated green result. `cargo xtask gates --profile private-activation --prerequisites-for CUR-048` checks only signed-host/key/restore/inventory prerequisites. `cargo xtask gates --profile production --prerequisites-for CUR-054` checks every final-release prerequisite but excludes CUR-054 itself. The CUR-054 suite runs next and persists its own QualificationReportV1; only then does `cargo xtask gates --profile production` audit all results. Profile checks never invoke themselves or count absent reports as passed. Each command's owning ticket registers it in `xtask/src/checks.rs`; an unregistered command or lane fails with `BLOCKED` rather than passing.

<a id="c02"></a>

## C02: Foundational values and record schema, owner CUR-002

Files: `crates/currents-types/src/{ids,amount,time,records,errors}.rs`, `crates/currents-protocol/src/{v1,canonical}.rs`, `schemas/v1/*.json`, `fixtures/contracts/v1/*.json`.

ID newtypes over UUID: `DatasetId`, `InstanceId`, `CommandId`, `RecordId`, `AccountId`, `UnitId`, `LegId`, `RecognitionId`, `CommitmentId`, `GrantId`, `SessionId`, `PairingId`, and one type for each other record kind, such as `TradeId` and `ComponentId`. `RecordId` names a record of any kind; each record kind's ID converts into it, and `crates/currents-types/src/ids.rs` holds every conversion between kinds. `FacetId`, `PostingId`, `LineageId`, `PlannedLegId`, `AssumptionId`, `ConnectionId`, `DeviceId` and `ClientId` name parts of records or things outside the dataset, so they do not convert into `RecordId`. No ID is nil: construction gives none for the nil UUID, and deserialization refuses it. Each serializes as its UUID string. `CommitSeq(u64)` names a commit's place in history; `Count(u64)` counts bytes, operations or entries; `Seconds(u64)` is a length of time in whole seconds; and `Ordinal(u64)` is an occurrence's place in its commitment's recurrence. Each serializes as a decimal string. `Fraction` is an exact `numerator / denominator` with an `i64` numerator and a positive `i64` denominator, serialized as `{numerator, denominator}` decimal strings. `Fraction::new`, deserialization and every operation reduce it to lowest terms, so two fractions are equal exactly when their values match, and `Fraction` orders by value. Ownership shares, split ratios, basis remainders, allocation shares and category ratio shares use it. `Digest([u8;32])` serializes as lowercase hex. `Amount { coefficient:i128, scale:u8, unit_id:UnitId }` holds no trailing fractional zeros: `Amount::new`, deserialization and every operation strip them, so two amounts are equal exactly when their values and units are. `UnitDefinition { id, exponent:u8, native_code:String, kind:Currency|Security|Analytical }`. `Money` and `Quantity` each wrap an `Amount` and serialize as one: money in a currency, and a quantity of a security in its unit. `Money::of` and `Quantity::of(amount,&UnitDefinition,field:&'static str)->Result<Self,EngineError>` take the catalog's definition of the amount's unit and refuse another unit or a unit of another kind; `new`, `zero` and deserialization take a bare `UnitId` and check no kind, since they have no catalog. `Price` is the price of one unit of a security as money: `Price::of(Money,&UnitDefinition,field)` refuses a unit that is not a security, and `per()` names the security unit. `Rate { per:UnitId, price:Money }` is the price of one unit of currency `per` in another currency. `Quantity::times(&Price,field:&'static str)->Result<Money,EngineError>` and `Money::convert(&Rate,field:&'static str)->Result<Money,EngineError>` are exact and build a new value; `times` refuses a price for another unit, and `convert` refuses money in any currency but `per`, each naming the caller's `field`. `Amount` stays the unit-generic ledger amount, since an account can hold a currency or a security. `currents_types::rounding` holds the only rounding rules: `half_even`, `largest_remainder`, which gives ties to the earlier weight, and `truncate`, which cuts an amount toward zero to a number of decimal places. `Amount::coefficient_at(scale:u8)->Result<i128,EngineError>`, `Amount::check_scale(scale:u8)->Result<(),EngineError>` and `canonical_bytes<T:Serialize>(&T)->Result<Vec<u8>,EngineError>` enforce design sections 5/11/16. Arithmetic multiplies/divides through bounded `BigInt` intermediates, then checked i128 conversion; do not deserialize arbitrary huge integers before size limits.

`TemporalValue = Date { civil, original_text } | Instant { utc, original_offset, original_zone, precision, original_text } | Unknown { original_text }`; `DateScope { start:Option<Date>, end:Option<Date>, basis:Effective|Posting }`; `ReadBasis { dataset_id, through_commit, effective_scope, evaluation_instant, query_semantics_version, selection_policy_version, unit_catalog_version }`. Dates use `time::Date`; instants use `time::OffsetDateTime`; source unknown/null/absent values are distinct enums. IANA timezone data and calendar definitions are explicit versioned input, not an ambient conversion.

`AuthoritativeRecordV1` is a tagged enum for dataset/policy/catalog definitions, account components/aliases, import receipts, observation versions, parse products, economic events/legs, associations/allocations, decisions/recognitions/segments, reconciliation claims, organization records and assignments/rules/review, commitments/matches/scenarios/forecast runs. Every kind has its own ID type, and `AuthoritativeRecordV1::id()` returns any record's ID as a `RecordId`. C10 gives the exact `OrganizationAssignmentV1` schema. `DatasetDefinitionV1 { id, household_timezone, household_calendar:ForecastCalendarDataV1, reporting_currency, unit_catalog }` names the household zone's TZif bytes from the engine's bundled timezone database in `household_calendar`, so its commit must hold those bytes and the history retains them. CUR-002 creates schemas for every required field in design section 3 and the owning subsystem extends its variant before use. A semantic version change never silently ignores unknown variants. `DomainCommitV1 { seq, previous_digest, records:Vec<AuthoritativeRecordV1>, decisions:Vec<DecisionEnvelopeV1>, native_head_after, command_result, digest }`; decision envelopes hold actor/grant identity, recorded time, the governing policy when the request names one, command/digest and supersession, never bearer authorization. `DomainState` is the replayed typed state indexed by stable IDs; it is not authoritative by itself. Its fields are private. Each record is stored under its own `id()`, so `Records::insert(record)` takes no separate key. `records().of::<K>()` reads every record of one kind through a per-kind index, `records().of_kinds(&[Kind::of::<K>(), …])` reads several kinds in ID order, and `records().find(id)` reads one record by its kind's own ID type. It keeps the commit that first wrote each record (`first_commit(id)`), the commit of each invalidation, and its accounting index's step for each commit: the keys that commit added and the prefix before it. `at(commit)` uses them to give the state as it was at an earlier commit of its prefix. A kind that keeps every revision of a record gives each revision its own ID and a `revision:RevisionV1<Id> { identity, version:u32, prior:Option<Id> }`: the identity is the first revision's ID, the first revision has version 1 and no prior, and each later revision names the revision one version before it. `records().revisions(identity)` reads every revision of one record, oldest first, and `records().current(identity)` reads the latest. Commitments, date conversion policies, dataset policies, unit catalogs, scenarios, forecast assumptions, organization records and assignments, rule definitions, rule grants, securities, association revisions, observation versions, manual observations and account catalog revisions use this shape. Storage checks each chain once: it defines each identity's versions once, so a chain never forks or skips a version, and each later revision refers to its prior among the identity's revisions at the version before its own. `DecisionPlan { records, invalidations:Vec<RecordId>, accounting:AccountingIntent }` is a proposed effect, never writes by itself. `AccountingIntent` is a typed enum of metadata declaration, recognition, correction and no-effect; the frozen native form is C05.

`EngineError` has the stable classes listed in design section 10, affected scope, field, safe next action and detail. A refusal names the field it rejected, as struct field names joined by dots such as `basis.quote`; an enum adds no segment, so a tagged enum's `kind` and `value` keys never appear. Its affected scope names the record when the refusal concerns one; `EngineError::refused(field)` and `.naming(record)` build it. Arithmetic that can refuse its input takes the caller's path and names it on each error it returns. A message refused as a whole, for its size, depth, a repeated key or its shape, names no field; `EngineError::malformed()` builds that refusal. `detail: Option<ErrorDetailV1>` states what a refusal found beyond its scope: `ErrorDetailV1 = Residual(Amount) | TooLarge(ClosureSizeV1 { operations:Count, limit:Count }) | TooManyRecords(CommitSizeV1 { records:Count, limit:Count })` (C08, CUR-016 command routes). Every other refusal has no detail; `.with_detail(detail)` adds one. External errors never contain raw SQL, secrets, paths or private excluded fields. `Health = Healthy | SourcePartial | SourceStale | Locked | ProjectionLagging | IntegrityFailed | MigrationRequired | RecoveryInProgress | ReopenRequired`; independent source conditions may coexist. `ReopenRequired` marks a service whose commit outcome is unknown, which only a close, reopen and recovery clear.

`AgentAccessV1 { id, version, prior_version, reads:AgentReadsV1, proposals:bool }` is the owner's grant to the MCP bridge, which `SetAgentAccess(SetAgentAccessV1 { prior_version, reads, proposals })` records; `AgentReadsV1` is `Off` or `Accounts(Vec<AccountId>)`. `AgentAccessEngine::set` refuses a `prior_version` other than the latest grant's with `refused("prior_version")` and an account the catalog does not declare, or one named twice, with `refused("reads")`; the ID derives from the version, and replay derives the grant again from the prior prefix ([agent access](../security/agent-access.md#the-owners-grant)).

`DecisionEnvelopeV1.policy` names one exact DatasetPolicy version, `PolicyReferenceV1 { identity, version }`, when the request names one, and is null otherwise. C05 adds an exact versioned DateConversionPolicy role for Recognition date-policy references. Forecast assumption versions resolve only inside that saved run's expanded assumption snapshots. No date/calendar/adoption semantics are implied. See [ordered history](../ordered-history.md).

<a id="c03"></a>

## C03: Protocol, preview and service, owners CUR-002, CUR-010

The C03 lifecycle and the private trusted-host and planning interfaces are
specified in [serialized commands](../serialized-commands.md). Service
consumes the existing protocol DTOs through service→protocol→types; it has no
direct accounting, SQLx or native dependency. The service's `DomainPlanner`
(`crates/currents-service/src/planner.rs`) routes each supported operation to
its domain engine, whose owner defines its financial meaning.

Each route names its decision's kind, which the preview's
`approval_scope.operation` and the committed decision's `decision_type` both
state:

| Kind | Operations |
|---|---|
| `Catalog` | `SetAccountCatalog`, `DeclareSecurity`, `DeclarePosition`, `DeclareCurrency` |
| `Recognition` | `AdoptActivity`, `RecordLoanPayment`, `RecordFxExchange`, `RecordTrade`, `AdoptDisposalBasis`, `TransferLots`, `RecordCorporateAction` |
| `Correction` | `CorrectSplit`, `CorrectRecognition`, `ReplaceAccountingSegment` |
| `Policy` | `DefineDataset`, `SetDatasetPolicy`, `SetAgentAccess` |
| `Planning` | `SetCommitment`, `SetScenario`, `SetForecastAssumption` |
| `Interpretation` | `PublishImport`, `AssociateLegs`, `ExpirePending`, `RecordManualPosition` |
| `Organization` | `SetOrganization`, `SetRule`, `SetRuleGrant`, `AdoptRuleValues` |
| `Reconciliation` | `EvaluateReconciliation`, `ConfirmReconciliation`, `DisputeReconciliation` |
| `Review` | `SetReviewDisposition` |

A dataset's first commit sets it up. `DefineDataset(DefineDatasetV1 {
household_timezone, reporting_currency, unit_catalog, currencies,
dataset_policy, date_conversion_policy })` writes the `DatasetDefinitionV1`
under the command's `dataset_id`, with the timezone `Known` and
`household_calendar` the value `CalendarEngine::new(zone, jiff_tzdb::VERSION,
bytes).calendar_data()` gives for the zone's bundled bytes; a unit catalog of
the currencies; the `DatasetPolicyV1`; and a date conversion policy with
`CivilOnly` conversion and the `RequirePosting` fallback. Its metadata
declaration declares the currencies. `DatasetEngine::define` refuses a head
above 0 with `refused("expected_head")`, a timezone that is not an IANA name
with `refused("household_timezone")`, and an empty currency list, a unit of
another kind, a repeated unit ID or code or a unit that fails its own
validation with `refused("currencies")`. It refuses a reporting currency
outside the list with `refused("reporting_currency")`, and an ID that two of
the records would share with the later field. `DeclareCurrency(DeclareCurrencyV1
{ unit_catalog, unit })` adds one currency in a new catalog of its own.
`DatasetEngine::declare_currency` answers `IncompleteBasis` before setup,
`refused("unit.kind")` for a unit of another kind, `refused("unit")` for a unit
ID or code a catalog holds, and `refused("unit_catalog")` for an ID a record
holds. Replay derives both plans again from the prior prefix for a commit that
holds a decision. Replay keeps the definition's stored `household_calendar`,
which must name the request's zone and `application/tzif`, so a later bundled
timezone database does not change it. A test seed that writes these records
without a command replays unchecked. A result's `effects.records` never names the dataset.

A decision's `policy` is its request's governing policy when the request names
one: `governing_policy` on `AdoptActivity`, `ExpirePending`, `RecordTrade`,
`RecordFxExchange` and `RecordLoanPayment`, `revision.governing_policy` on
`AssociateLegs`, and the new interpretation's or new adoption's
`governing_policy` on a `CorrectRecognition` that changes either. It is null for every other operation.

`CommandPlanner::prepare(body:&CommandBodyV1,state:&DomainState,trail:&AuditTrail,import:Option<&ImportEvidence>,calendar:Option<CalendarEngine>)->Result<CommandPlan,EngineError>`
and `CommandPlanner::query(query:&QueryV1,scope:&ReadScope,state:&DomainState,trail:&AuditTrail)->Result<QueryResponseV1,EngineError>`
receive the service's verified projection and its audit trail (C06), so one
planner serves every commit. `DomainPlanner` sends each `OperationV1` and
`QueryV1` tag that a contract below routes to that contract's engine, passes
the audit trail to the engines that read it, and refuses any other tag with
`UnsupportedVersion`.
`Service::query` asks `HostGrants::read_scope(ctx)->Result<ReadScope,EngineError>`
after `authorize_query` admits the query. `ReadScope` is `Every` or
`Accounts(BTreeSet<AccountId>)`. Under `Accounts`, the service answers
`Unauthorized` for every query kind except `QueryPosition`, `QueryHistory`,
`QueryReview` and `QueryReport` before it plans anything, and the planner's
position, history, review and report engines read the household as if it
held only those accounts
([agent access](../security/agent-access.md#read-scopes)).
`Service::preview_import` passes the trusted host's import evidence to the
planner; `Service::preview` passes none, and the service refuses evidence
offered with any command other than the import it describes. Two commands'
commits hold content: an import's commit holds the evidence its records
name, and a `DefineDataset` commit holds the bundled TZif bytes its
definition's `household_calendar` names. For a
`SetCommitment`, the service restores the calendar named by the commitment's
`calendar_data` with its retained-calendar source and passes it to the planner
(C12, CUR-025 command route). Every other command gets no calendar.

`CommandBodyV1 { protocol_version, dataset_id, command_id, expected_head, operation:OperationV1 }`; `AuthorizationEnvelope { session, capability, approval }` is nonserializable into history. Its `approval` text grants nothing by itself: the host admits a command only with an approval its authorization helper recorded (C14). A `ProposeOrganization` needs no approval (C10, CUR-040 organization proposals). Operation variants are the command families in design section 10, except the maintenance operations C13 defines as host requests, plus the setup and intake variants `SetDatasetPolicy(SetDatasetPolicyV1)`, `SetAccountCatalog(CatalogRequestV1)` and `ExpirePending(PendingExpiryV1)`; their payloads use the typed contract below. CUR-017 adds `DisputeReconciliation(DisputeReconciliationV1)` (C09, CUR-017 command routes). CUR-021 and CUR-022 add `DeclareSecurity(SecurityDeclarationV1)`, `DeclarePosition(PositionV1)`, `RecordTrade(TradeRequestV1)`, `AdoptDisposalBasis(DisposalBasisRequestV1)`, `TransferLots(LotTransferRequestV1)`, `RecordCorporateAction(CorporateActionRequestV1)`, `CorrectSplit(SplitCorrectionRequestV1)`, `RecordReinvestment(ReinvestmentRequestV1)` and `ReviseSecurity(SecurityV1)` (C11, CUR-021 and CUR-022 command routes), CUR-023 adds `RecordFxExchange(FxRequestV1)` (C11, CUR-023 command route), CUR-024 adds `RecordManualPosition(ManualPositionV1)` and `RecordLoanPayment(LoanPaymentV1)` (C11, CUR-024 command routes), CUR-019 adds `SetOrganization(OrganizationChangeV1)`, `SetRule(RuleDefinitionV1)` and `SetRuleGrant(RuleGrantV1)` (C10, CUR-019 command routes), CUR-016 adds `CorrectRecognition(CorrectionRequestV1)` and `ReplaceAccountingSegment(SegmentReplacementV1)` (C08, CUR-016 command routes), CUR-040 adds `ProposeOrganization(ProposeOrganizationV1)` (C10, CUR-040 organization proposals), and the service sends `AdoptRuleValues(RuleAdoptionRequestV1)` for its own rule commits (C10, CUR-019 rule run). Clients cannot send `AdoptRuleValues`: preview and submit refuse it with `Unauthorized`. `RequestV1 = Preview(CommandBodyV1) | Submit { body, authorization } | Query(QueryV1) | GetCommandResult { dataset_id, command_id, digest } | Cancel { dataset_id, command_id, digest } | StageEvidence(EvidenceChunkV1) | Directory(DirectoryRequestV1)`. `QueryV1` is a tagged union with one payload per kind, and each payload holds the query's `ReadBasis`: `QueryPosition(PositionQueryV1 { basis, scope:AccountScope })`, `QueryHistory(HistoryQueryV1 { basis, filter:HistoryFilterV1 })`, `Explain(ExplainQueryV1 { basis, component:ComponentId })`, `QueryReview(ReviewQueryV1 { basis, filter:ReviewFilterV1 })`, `QueryClaim(ClaimQueryV1 { basis, claim:ClaimId })`, `QueryReport(ReportQueryV1 { basis, request:ReportRequestV1 })`, `QuerySuggestions(SuggestionQueryV1 { basis, account })`, `RunForecast(ForecastRequestV1)`, `CompareForecast(ForecastComparisonRequestV1 { basis, run:ForecastRunId })` (C09, C12), and the investment reads `QueryValuation(ValuationQueryV1 { basis, accounts:Vec<AccountId>, currency:UnitId, on:CivilDateV1 })`, `QueryAllocation(ValuationQueryV1)`, `QueryAccountHistory(AccountHistoryQueryV1 { basis, accounts:Vec<AccountId> })`, `QueryPositionHistory(PositionHistoryQueryV1 { basis, position:PositionId })`, `QueryLots(LotsQueryV1 { basis, position:PositionId, on:CivilDateV1 })` and `QueryUnrealized(UnrealizedQueryV1 { basis, position:PositionId, currency:UnitId, on:CivilDateV1 })` (C09, C11), `QueryUnadopted(UnadoptedQueryV1 { basis, page_cursor:Option<String> })`, which lists the imported rows that no record cites yet, `QueryDataset(DatasetQueryV1 { basis })`, which reads the dataset's setup, `QueryPlanning(PlanningQueryV1 { basis, listing:PlanningListingV1, page_cursor:Option<String> })`, which lists the forecast inputs and saved runs, `QueryImportFormats(ImportFormatsQueryV1 { basis })`, which lists the staged import formats a client can name, `QueryCatalog(CatalogQueryV1 { basis, page_cursor:Option<String> })`, which lists each account component's current catalog entry (C08, C09), and `QueryClaims(ClaimsQueryV1 { basis, accounts:Vec<AccountId>, page_cursor:Option<String> })`, which lists the reconciliation claims on chosen accounts (C09), and `QueryRules(RulesQueryV1 { basis, listing:RulesListingV1, page_cursor:Option<String> })`, which lists the organization rules and rule grants (C09, C10). `ReviewFilterV1 { targets, dispositions, new_counterparty, min_amount, suspected_duplicate, page_cursor }` selects the review inbox items, governing records and unreviewed legs, that govern one of `targets` with one of `dispositions`; an empty list does not narrow its field, the three leg tests narrow it further when set, and `page_cursor` asks for a later page (C09). `ResponseV1 = Preview(PreviewV1) | Result(CommandResultV1) | Query(QueryResponseV1) | Staged(StagedEvidenceV1) | Error(EngineError) | Directory(DirectoryV1)` answers every request: `Result` answers a submit, result lookup or cancel, `Staged` an evidence chunk, `Directory` a directory request, and `Error` any request the owner refuses. `CommandResultV1 { command_id, digest, state:Committed|Pending|ResultUnknown|DefinitelyNotCommitted, commit:Option<CommitSeq>, effects, health, rule_runs:Vec<RuleRunV1> }`. `rule_runs` lists the rule commits that follow an owner commit (C10, CUR-019 rule run). History stores it empty, as it stores `health`, and only the submit answer fills it. `PreviewV1 { digest, expected_head, effects, warnings, approval_scope, skipped:Vec<LegId>, skipped_count:Count, party_changes:Vec<LegId>, party_changes_count:Count, conflicts:Vec<LegId>, conflicts_count:Count, closure_digest }`. `skipped` lists the legs a `Preserve` set or a rule version leaves alone, `party_changes` the legs whose resolved party an organization change alters, and `conflicts` the legs where a rule version meets another value of equal priority (C10, CUR-019 command routes). Each list shows the first 1,000 of its legs (`PREVIEW_SAMPLE_LEGS`) in leg ID order, and the count beside it gives the total, so a rule that leaves alone more legs than one list of an answer may hold still previews. Each list is empty and each count zero for every other command. `CommandPlan` holds the three full lists, so the closure digest covers every leg; the history stores none of them. `RequestContext { authenticated_client, session, grant_id, instance_id }` is supplied by the trusted host, not caller DTOs. `TrustedClock::now()->OffsetDateTime` is a host adapter sampled freshly for authorization at admission and queued execution. Bind-time timestamps and saved ReadBasis evaluation_instant cannot establish current capability/preview expiry. Test clock injection is private synthetic-only.

`async Service::preview(ctx:RequestContext,body:CommandBodyV1)->Result<PreviewV1,EngineError>`; `async Service::preview_import(ctx,body,evidence:ImportEvidence)->Result<PreviewV1,EngineError>`; `async Service::submit(ctx,body,authorization)->Result<CommandResultV1,EngineError>`; `async Service::command_result(ctx,id:CommandId,digest:Digest)->Result<CommandResultV1,EngineError>`; `async Service::cancel(ctx,id:CommandId,digest:Digest)->Result<CommandResultV1,EngineError>`; `async Service::query(ctx,query:QueryV1)->Result<QueryResponseV1,EngineError>`. `QueryResponseV1` is a tagged union of the typed outputs below with processed head, basis and health. A response whose basis names a commit before its processed head is historical. Admission records distinguish queued/running/commit-submitted/settled. Missing result is not definite noncommit until admitted work settles and restart audit completes. Identical-ID retry precedes stale-head check after authorization; changed digest errors. All DTOs have canonical golden vectors, depth/size limits and no lossy JSON numeric sequences.

`async Service::dispatch(ctx:RequestContext,request:&[u8])->Vec<u8>` answers
the `RequestV1` in `request` with the canonical bytes of a `ResponseV1`:

- `Preview` calls `preview` and answers `Preview`.
- `Submit` calls `submit` and answers `Result`.
- `Query` calls `query` and answers `Query`.
- `GetCommandResult` and `Cancel` call `command_result` and `cancel` and
  answer `Result`. A `dataset_id` other than the service's dataset answers
  `Unauthorized`.
- `StageEvidence` calls `stage_evidence` and answers `Staged`. A
  `dataset_id` other than the service's dataset answers `Unauthorized`.
- `Directory` calls `directory` and answers `Directory`.

`async Service::directory(ctx, request:DirectoryRequestV1)->Result<DirectoryV1,EngineError>`
tells a client what the owner holds before its first query, and needs no
read basis. `DirectoryRequestV1 { page_cursor }` asks for the first page or
a later one. `DirectoryV1 { dataset_id, processed_head, through_commit,
query_semantics_version, selection_policy_version, unit_catalog_version,
health, entries, next_cursor }` names the service's dataset, its head, the
commit the page read, the query and selection versions
(`QUERY_SEMANTICS_VERSION` and `SELECTION_POLICY_VERSION`, both 1), the
current version of the unit catalog the dataset names (1 before the dataset
is defined) and the service's health. A client builds each `ReadBasis` from
them. `DirectoryEngine::page(state, cursor, visible)` lists the entries:
`DirectoryEntryV1 = Unit(DirectoryUnitV1 { unit_id, native_code, exponent,
kind }) | Component(DirectoryComponentV1 { component_id, account_id,
display_name, account_class, unit_id, lifecycle }) |
Organization(DirectoryOrganizationV1 { id, field, text, parent })`. It lists
each unit any unit catalog defines once, each account component at its
current catalog revision, and each party, category and tag at its current
revision, with `id` and `parent` naming first versions; it lists no alias
and no note. Units come first, then components, then organization
definitions, each in ID order. The service authenticates the session and
calls `HostGrants::authorize_directory` (C14). When `HostGrants::read_scope`
names accounts, `visible` holds them: the page lists only the components on
those accounts, and its cursors cover them only. Units and organization
definitions stay listed for every session. Without a cursor it reads the
state at the head; with one it reads the state at the commit the cursor
records. A closing service answers `Locked`, and a service without a
verified prefix answers `IncompleteBasis`.

Every refusal answers `Error` with the service's `EngineError`, and an answer
that would pass the message limits answers `Error` with `ResponseTooLarge`.
Dispatch reads `protocol_version` from a `Preview` or `Submit` body before it
decodes the request, because a later version's body need not decode as
version 1. An integer other than 1 answers `UnsupportedVersion` with next
action `Upgrade`. Every other request that does not decode, including one
whose version is missing, null or not an integer, answers `InvalidReference`
with no field. A cancel of a command the service never saw answers the
digest the request named. Clients write a request with
`currents_protocol::encode_request(&RequestV1)->Result<Vec<u8>,EngineError>`.

`Service::query` and `Service::preview` refuse an answer that would pass its
limits with `ResponseTooLarge` and `CorrectInput`: the request is valid, and a
narrower one can be answered. A query response and a `PreviewV1` keep the
message limits, 1 MiB or 16,384 items in one array or object. The plan closure
that a preview's `closure_digest` binds keeps 65 MiB or 65,536 items.

A client stages an import file's bytes in chunks before it previews the import.
`EvidenceChunkV1 { dataset_id, file:Digest, length:Count, offset:Count, bytes:EvidenceBytesV1 }`
holds the bytes at `offset` of a file of `length` bytes whose SHA-256 digest
is `file`. `EvidenceBytesV1` holds 1 to 262,144 bytes as lowercase hexadecimal,
which doubles their size, so one chunk fits a 1 MiB message. The owner stages a
file's chunks in order: each chunk starts where the staged bytes end, and the
owner acknowledges a repeated chunk again. It refuses a file over 100 MiB, a
chunk that passes `length`, and a complete file whose digest is not `file`.
`StagedEvidenceV1 { file, received }` states how many bytes of the file the
owner holds, counted from its start; the file is complete when `received`
equals `length`.

`async Service::stage_evidence(ctx,chunk:EvidenceChunkV1)->Result<StagedEvidenceV1,EngineError>`
stages one chunk. It authenticates the context as `preview` does, then asks
`HostGrants::authorize_staging(ctx)`, and every other refusal is
`InvalidReference` naming one field:

- The owner holds at most one partly received file, in memory. A chunk at
  offset 0 of another file drops the partial file and starts the new one.
- A chunk must start where the received bytes end; otherwise the owner refuses
  it naming `offset`. A chunk that ends at or before the received bytes is a
  repeat, and the owner answers the current `received` and ignores its bytes.
- The owner refuses a `length` over 104,857,600 bytes or one that differs from
  the partial file's naming `length`, and a chunk that passes `length` naming
  `offset`.
- When the last chunk takes `received` to `length`, the owner compares the
  SHA-256 of the bytes with `file`. A mismatch drops the bytes and refuses the
  chunk naming `file`. A match stages the whole file with
  `EncryptedStore::stage` and frees the buffer.
- The owner keeps one completed file. Once a new file is staged, the owner
  discards the earlier one. A chunk of the completed file answers `received`
  equal to `length`.
- Closing the service drops a partial file, and the next open's staging sweep
  removes the completed one.

`PublishImportV1 { staged_batch_digest, receipt, checkpoint, staged:Option<StagedImportV1> }`
publishes one capture. `staged` is required and nullable. When the trusted
host supplies the capture to `preview_import`, `staged` is null. Otherwise
`staged_batch_digest` is the `file` digest of a completed staged file and
`staged` names how the owner parses it (C07). `Service::preview` of such an
import finds the completed file or refuses naming `staged_batch_digest`,
parses it, and previews the capture as `preview_import` does. The capture's
identity is the file digest. A preview keeps the parsed capture, so its submit
commits after its staged file is discarded. A `PublishImport` with `staged`
null and no host capture is refused naming `staged_batch_digest`.

<a id="c04"></a>

## C04: Private transactional storage, owners CUR-005–008

Files: `crates/currents-cipher/src/lib.rs`, `crates/currents-storage/src/{cipher,writer,schema,history,staging}.rs`, `crates/currents-storage/migrations/*.sql`, `vendor/doubleentry/`, `patches/doubleentry/{manifest.json,*.patch}`.

`DatasetKey` is a non-Debug, zeroizing secret newtype acquired by the host. `CipherProfileV1` fixes SQLCipher 4/page4096/HMAC-SHA512/encrypted-header/raw256 and crypto-provider identity. `async EncryptedStore::open(path:&Path,key:DatasetKey,profile:CipherProfileV1)->Result<EncryptedStore,EngineError>` is private host/storage API; before all pool schema access it sets profile/key and proves cipher identity. `async EncryptedStore::close(self)->Result<(),EngineError>` awaits every connection. `EncryptedStore::history()->HistoryReader` reads the store's history and `EncryptedStore::writer()->&Writer` is its one writer. `async EncryptedStore::stage(bytes:&[u8])->Result<StagedBatchHandle,EngineError>` stores up to 100 MiB of content in the same encrypted database; `StagedBatchHandle` is an opaque private token whose only accessor is `digest()`. `async EncryptedStore::read_staged(staged:&StagedBatchHandle)->Result<Vec<u8>,EngineError>` checks the staged chunks as a commit does and returns the bytes, and `async EncryptedStore::discard_staged(staged:StagedBatchHandle)->Result<(),EngineError>` deletes them. `Writer::commit` stages a commit's content itself from `PreparedCommit.evidence`, so its callers pass content bytes, never handles; C07 defines the validated evidence batch that supplies those bytes. `async HistoryReader::stream_prefix(through:CommitSeq)->Result<HistoryStream,EngineError>` and `async HistoryReader::stream_after(after:CommitSeq,previous:Digest,through:CommitSeq)->Result<HistoryStream,EngineError>` read history from one fixed database snapshot, and `async HistoryStream::next()->Result<Option<DomainCommitV1>,EngineError>` verifies each commit's chain link and holds one bounded commit at a time.

CUR-006 implementation details and qualification limits are in [encrypted storage](../encrypted-storage.md). `DatasetKey` and the immutable `CipherProfileV1` live in private currents-cipher; its `CipherPool` is trusted adapter plumbing with consuming awaited close. Storage owns `EncryptedStore` and schema attestation; accounting alone constructs the native store from the initialized pool. These private adapters may import the workspace's exact SQLx dependency for C04, but only cipher imports sys or initializes keys/profiles. No raw native handle, SQL or callback is exported to clients.

`async Writer::commit(basis:impl CommitBasis,prepared:PreparedCommit)->Result<CommitReceipt,CommitFailure>` privately composes named Currents-table writes and frozen native ops on one SQLx transaction. `CommitBasis` gives `prior()->&DomainState`, the verified state at `prior_head`, and `check(&mut self,commit:&DomainCommitV1,frozen:&FrozenCommit)->Result<(),EngineError>`, which has no default, so every basis states its check. Behind `synthetic-test-fixtures`, `UncheckedBasis(&DomainState)` accepts every commit, so replay checks such a commit only at the next recovery. The writer first freezes `decision_plan.accounting` at `prior` and refuses any other `frozen_batch` with `IntegrityFailure` before writing anything. Once the native closure and references are written, it calls `check` with the new commit and its frozen instructions, before COMMIT; an error rolls both sides back. `PreparedCommit { evidence:Vec<EvidenceContent>, decision_plan, frozen_batch, prior_head, result, decisions:Vec<DecisionEnvelopeV1>, manifest_id:ManifestId, control:Arc<CommitControl> }`. `evidence` holds either nothing or the bytes of every content reference in the plan's records, each once, with matching digest and size. `decisions` are the commit's decision envelopes. The plan holds no `FrozenAccountingManifest`; the writer appends the frozen batch's manifest under `manifest_id`. `control` is accounting's `ClosureControl`: a cancel request stops the commit only until `check` starts, because the writer submits COMMIT just before it calls `check`, and only the writer's result proves a rollback. `CommitReceipt { commit, native_head, domain_digest, result, records }`, where `domain_digest` is the new commit's digest and `records` is the number of records and decisions it holds. `CommitFailure = DefinitelyRolledBack(EngineError) | OutcomeUnknown(CommandId)`. No external callback or SQL. Each next op must see prior uncommitted state and refreshed native metadata; the writer does not modify the native validator or its persistence. Imports with no native ops map unchanged native head. `NativeHead` checkpoint codec v1 is the narrow C04/C05 prerequisite established by CUR-008 in [ordered history](../ordered-history.md): pinned unsigned canonical native checkpoint text and its SHA-256 digest; CUR-009 consumes it. Canonical leaves and frozen operation semantics remain selected by C05; outer domain sequencing never assumes one-to-one native commits.

<a id="c05"></a>

## C05: Accounting adapter, owner CUR-009

Versioned C05 wire instructions, bounded content manifests, exact date-role definitions and source-prefix-bound nonauthoritative indexes are specified in [accounting freeze](../accounting-freeze.md). C04 executes only validated opaque operations. Large instructions are encrypted content references, never oversized inline records.

Files: `crates/currents-accounting/src/{batch,numbers,catalog,dates,templates}.rs`.

`AccountingBatchV1 { operations:Vec<FrozenNativeOperationV1>, preconditions, decision_digest, result_expectations }` freezes the tagged native command payloads, IDs, accounts, unit mappings, dates and Documents at the pinned native semantics; no native memo salt. `AccountingAdapter::freeze(intent:&AccountingIntent,state:&DomainState)->Result<AccountingBatchV1,EngineError>` and `AccountingAdapter::validate_limits(batch:&AccountingBatchV1)->Result<(),EngineError>`. Prebinding hash excludes itself, generated Document hash and outer/native result fields; native document is added afterward. Exact one `SqlStore<Sqlite,18>`; native metadata/policy date floor 0001, end 9999, no seals/drift maximum, immutable paths/unit exponents. USD exponent 2. Bookkeeping date mapping and reversal dates follow design section 16. Metadata declarations commit before financial preview. Enforce batch 1,000/postings 1,024/documents 16/leaf 65,535 bytes; atomic closure 20,000 operations/64 MiB; large closure uses encrypted staged digest. No raw native public escape hatch.

<a id="c06"></a>

## C06: Replay, owner CUR-011; snapshots CUR-030 and #324

Files: `crates/currents-domain/src/{replay,recognition_replay,audit_trail}.rs`, `crates/currents-service/src/{replay,verified_prefix,snapshot}.rs`, `crates/currents-storage/src/{audit,rebuild}.rs`.

`ReplayEngine::apply(state:&mut DomainState,commit:&DomainCommitV1)->Result<(),EngineError>` uses frozen decisions only; `async ReplayCoordinator::rebuild(source:HistoryReader,destination:EncryptedStore)->Result<ReplayReport,EngineError>` lives in currents-service; verifier composes it headlessly. Domain ReplayEngine only applies typed records with no storage dependency; `ReplayReport { through, domain_hash, posting_hash, native_head, native_leaf_hash, identity_map_hash, problems }`. Storage supplies the frozen side of each commit: `async HistoryReader::frozen(prior:&DomainState,commit:&DomainCommitV1)->Result<FrozenCommit,EngineError>` reads its retained instructions against the prior prefix, and `FrozenCommit::advance(state:&mut DomainState,commit:&DomainCommitV1)->Result<(),EngineError>` moves the accounting index over the commit and checks the batch's correspondence with it. `async HistoryReader::audit_report()->Result<ReplayReport,EngineError>` audits a whole history.

`ReplayEngine::apply_traced(state:&mut DomainState,commit:&DomainCommitV1,trail:&mut AuditTrail)->Result<(),EngineError>` is `apply` with an `AuditTrail`, which records what the last recognition and identity audits established for `state`; an adoption's plan then checks its legs, recognition and facts against the trail instead of auditing every earlier adoption. `AuditTrail::verified(state:&DomainState)->Result<AuditTrail,EngineError>` runs `RecognitionEngine::audit` and `IdentityEngine::audit` in full and records the result. After `apply_traced` and `FrozenCommit::advance`, `AuditTrail::audit(state:&DomainState,commit:&DomainCommitV1)->Result<(),EngineError>` runs the trail's private `extend` step, which checks the commit's new records against the trail; when `extend` cannot clear them, `audit` rebuilds the trail with `AuditTrail::verified`. Every audit and traced plan therefore gives the result of the full audits, error included. `ReplayCoordinator::rebuild` and the service's incremental replay both take these steps for each commit.

The traced plans and reads take `trail:Option<&AuditTrail>` (`&AuditTrail` for an expiry) and give the untraced result. `RecognitionEngine::adopt_traced(state,request,trail)` checks the draft against the trail. `PendingExpiryEngine::expire_traced(state,expiry,trail)`, `RecognitionEngine::pending_traced(state,trail)->Result<Vec<ActivityAdoptionV1>,EngineError>`, `PositionEngine::query_traced(state,basis,scope,trail)` and `PositionEngine::explain_traced(state,basis,component,trail)` read the trail's unconsumed pending adoptions instead of auditing every adoption. Each runs the full audit when the trail does not describe `state`, and an adoption also when the prefix holds a correction revision.

Incremental replay keeps the service's verified projection and its audit trail current without a full replay or a full audit. Recovery installs the trail its replay built. The service's `CommitBasis` check moves the projection and trail in place over each of its own commits before COMMIT, with the same per-commit checks as `ReplayCoordinator::rebuild`: retained relationship and commitment content, `apply_traced`, `FrozenCommit::advance` and `AuditTrail::audit`. The service reads the content those checks need before the writer starts, from the commit's evidence or the history through the prior prefix. This step writes no destination and rebuilds no second native ledger. When a check fails, the commit rolls back with `IntegrityFailure`, replay health stays `Healthy`, and the service drops the projection; the next preview, command or query rebuilds it with `HistoryReader::stream_after` from the history's start. [Complete frozen replay](../replay.md) describes the trail and the service's step in full.

`SnapshotV1 { dataset_id, through, prefix_digest, schema_version, projector_version, replay_state, state_hash, basis }` lives in currents-service. `prefix_digest` is the domain digest at `through`; `replay_state` holds the snapshot-only encodings of the `DomainState` and its `AuditTrail`, which appear in no wire schema or history record; `state_hash` is the SHA-256 of `replay_state`; `schema_version` is the snapshot encoding's version; and `basis` names the read basis of each source-dependent view a snapshot holds, of which it holds none. A fixture test fails when the derived state of a fixed history changes and `PROJECTOR_VERSION` does not. The dataset's encrypted database holds at most one snapshot as opaque bytes beside its `through`, in one table that storage never decodes: `Writer::write_snapshot` replaces the row, `Writer::read_snapshot` returns it and `Writer::snapshot_through` returns its `through` alone. `Writer::records_after(seq)` counts the records and decisions in the commits after `seq`. `SnapshotManager::select(writer:&Writer,dataset:DatasetId,tip:CommitSeq)->Result<Option<Verified>,EngineError>` returns the stored snapshot's `DomainState` and its `AuditTrail`. It discards the snapshot, returning none, when it names another dataset, schema version or projector version, when its `prefix_digest` differs from the digest of the stored commit at its `through`, or when its replay state does not match `state_hash` or does not decode. A snapshot past `tip` fails with `IntegrityFailure`, so a cache never masks missing authority. `Service::launch(destination:EncryptedStore)->Result<Option<CommitSeq>,EngineError>` launches a dataset: it compares the stored tip with the native head without a pass over the history, seeds the service's projection from the selected snapshot, and moves it over each commit after `through` with incremental replay's chain and replay checks. It then returns `Some(through)` and closes `destination` unused. A commit after `through` that fails a check fails the launch with `IntegrityFailure`. Without a usable snapshot, the launch runs `recover_into(destination)` and returns `None`. The doubleentry ledger loads from its saved tables without replay. A missing, mismatched or corrupt snapshot falls back to full replay; missing or corrupt history still fails. The service writes a snapshot of its verified projection after each commit that takes the committed record count (records plus decisions) to or past a multiple of 10,000, and on a clean close when at least 1,000 records follow the stored snapshot; a failed write changes no commit. `EncryptedStore::open` attests the schema and sweeps staging but reads no history, so a normal launch skips the two whole-history audits: the native ledger audit and the verified pass over every commit. Full replay keeps both. `Service::recover_into` and `ReplayCoordinator::rebuild` audit the source's native ledger and every commit before they report success. A store's own reader fails with `IntegrityFailure` on native ledger damage, and a forensic reader reports that damage in `problems`. Full replay through `ReplayCoordinator::rebuild` runs for restore, key rotation, generation switch and migration, recovery after an integrity failure, an unknown commit outcome or a diverged projection, upgrades that change derivation, export verification, the headless verifier, and the monthly comparison with snapshot-plus-tail state, which the host asks for with `MaintenanceRequestV1::Rebuild` (C13).

A commit that records a reconciliation claim, confirmation or dispute holds
exactly that one record and its frozen manifest, one `Reconciliation`
decision and no invalidations. Replay derives the claim again with
`ReconciliationEngine::record` from a request rebuilt from the claim, or the
confirmation or dispute again with `confirm` or `dispute`, at the prior
history, and rejects the commit when the derived record differs. Replay
rejects a confirmation whose claim no longer applies at the prior history.

<a id="c07"></a>

## C07: Acquisition and source identity, owners CUR-012, CUR-015, CUR-041

Files: `crates/currents-acquisition/src/{adapter,capture,parse,identity,refresh}.rs`, `crates/currents-domain/src/{evidence,relationship_evidence,relationship_parse,associations,association_admission,association_duplicates,expiry}.rs`.

`AdapterCapabilitiesV1` defines endpoint allowlist, credential scopes, IDs/revision order, deletion/lifecycle, history, units/components/balance semantics, paging and freshness; unknown is explicit. `CaptureBatch { format:CaptureFormat, unit, connection_id, source_identity, parser_version, coverage, cursor, observations, sanitized_contract, original_capture_time, receipt, products, contents }` is one parsed batch: `format` is `SyntheticCsv`, `SyntheticManual`, `InertText`, `SyntheticHoldings(Box<HoldingsSnapshotV1>)` or `SyntheticRates(Box<FxRatesV1>)`, `receipt` is its `ImportReceiptV1`, `products` holds one `AddressedParseProductV1` for each observation, and `contents` holds the retained bytes in order: the source file, its capture metadata, then each observation's sanitized representation. `ValidatedEvidenceBatchV1` in currents-domain wraps one `CaptureBatch`. `ValidatedEvidenceBatchV1::new(batch:CaptureBatch)->Result<ValidatedEvidenceBatchV1,EngineError>` checks the batch against its receipt, products and contents, and `ValidatedEvidenceBatchV1::contents()->&[EvidenceContent]` returns the batch's retained bytes. The service passes C04 the retained bytes named by the plan's records, as `PreparedCommit.evidence`. `ParseProductV1 { source_version_id, parser_id, parser_version, facets:Vec<MovementFacetV1> }`; `MovementFacetV1 { lineage_key, kind, amount, temporal }`. Facet lineage survives parse/provider revisions; payroll has separate net/gross/withholding/contribution facets.

A client names a staged file's parser profile and import context on the wire
with `StagedImportV1 { profile:ImportProfileV1, context:ImportContextV1 }`
(C03). `ImportProfileV1` is `SyntheticCsv`, `SyntheticManual` or `InertText`
holding `RowProfileV1 { parser_version, unit:UnitId }`,
`SyntheticHoldings(HoldingsProfileV1 { currency:UnitId, securities:Vec<HoldingsSecurityV1> })`
with `HoldingsSecurityV1 { identifier:SecuritySourceIdV1, security:SecurityId }`,
or `SyntheticRates(RatesProfileV1 { currencies:Vec<UnitId> })`. Holdings and
rates use parser version 1. `QueryImportFormats` lists each format, its
parser versions and the kind of values its profile holds (C09). `ImportContextV1 { source:SourceIdentityV1, captured_at:RecordedInstant, coverage:Vec<CoverageV1> }`
gives the source, the capture instant and the coverage. The owner resolves
each unit in the dataset's unit catalog and each security to its declared
unit, or refuses naming `profile`. It sets the receipt ID from the request's
`receipt` and the receipt time from the trusted clock. It counts the file's
rows with `FileParser::count` under the profile's format, and allocates each
row's observation, product and facet IDs and the snapshot or rates ID. It parses the file with
`FileParser::parse`, `parse_holdings` or `parse_rates` under the file digest's
lowercase hexadecimal name, and a parser refusal answers as the parser gives it.

CUR012 adds the authoritative `AddressedParseProductV1 { id:ParseProductId, product:ParseProductV1, balance_kinds:Vec<BalanceFacetKindV1> }` under the `AddressedParseProduct` record kind. IDs are frozen trusted acceptance input and distinct from source/facet IDs. This is a new explicit decision/evidence reference role with same/prior-prefix closure. The bounded in-process profile/context/batch types and rejection policy are documented in [synthetic import profiles](../formats/import-profiles.md). No provider precedence policy is introduced.

### CUR-017 balance kind

`BalanceFacetKindV1 { facet:FacetId, kind:BalanceKindV1 }` names one balance facet's kind, where `BalanceKindV1` is `Posted`, `Available`, `Statement`, `Payoff`, `AccruedInterest` or `Unknown`. `Payoff` is a lender's payoff quote and `AccruedInterest` is a lender's accrued-interest figure (CUR-024); neither is a posted balance. A product names exactly one kind for each `Balance` facet, in ascending facet ID order, and none for any other facet. Domain replay and storage check products through `AddressedParseProductV1::validate`. The synthetic import profiles emit movement, holding and valuation products, which name no kinds. Every addressed product of one observation must report the same kind for a facet. Reconciliation refuses an observation whose products disagree.

CUR-021 adds the `SyntheticHoldings` profile,
`FileParser::parse_holdings(input:BoundedEvidence,profile:HoldingsProfile)->Result<CaptureBatch,EngineError>`,
and the `SyntheticHoldings` batch format, which holds the snapshot draft.
Evidence batch admission accepts `Holding` observations, then `Valuation`
observations for its prices, from that profile only. `EvidenceEngine::publish` publishes a holdings
batch with its snapshot, so the service's `PublishImport` route publishes it
like any other import (C11, CUR-023 command route); see
[CUR-021 holdings snapshots](#cur-021-holdings-snapshots) and
[CUR-021 prices and valuation](#cur-021-prices-and-valuation).

CUR-023 adds the `SyntheticRates` profile,
`FileParser::parse_rates(input:BoundedEvidence,profile:RatesProfile)->Result<CaptureBatch,EngineError>`,
and the `SyntheticRates` batch format, which holds the rates draft. Evidence
batch admission accepts `Valuation` observations from that profile, one per
rate.
`EvidenceEngine::publish` publishes a rates batch with its rates record, so the
service's `PublishImport` route publishes it too; see
[CUR-023 FX rates](#cur-023-fx-rates).

`BoundedEvidence::new(name:&str,bytes:Vec<u8>,context:ImportContext)->Result<BoundedEvidence,EngineError>` bounds the input; `FileParser::parse(input:BoundedEvidence,profile:ParserProfile)->Result<CaptureBatch,EngineError>`; `FileParser::count(bytes:&[u8],format:ImportFormat)->Result<usize,EngineError>` gives the number of rows that format's parser reads from `bytes`, or its refusal; `EvidenceEngine::publish(state:&DomainState,batch:&ValidatedEvidenceBatchV1)->Result<DecisionPlan,EngineError>`; `EvidenceEngine::similarity_candidates(state:&DomainState,batch:&ValidatedEvidenceBatchV1)->Vec<ImportSimilarityCandidateV1>` lists review-only matches with no merge authority; `IdentityEngine::associate(state:&DomainState,request:&AssociationRequestV1)->Result<DecisionPlan,EngineError>` and `IdentityEngine::audit(state:&DomainState)->Result<(),EngineError>`; the CUR015 relationship route below defines the request. `ReadOnlyAdapter` methods `describe_capabilities()->AdapterCapabilitiesV1`, `async fetch_changes(cursor:Option<String>)->Result<CaptureBatch,EngineError>`, `async fetch_snapshot(scope:SourceScopeV1)->Result<CaptureBatch,EngineError>`, `async resume_import(receipt:ReceiptId)->Result<CaptureBatch,EngineError>`; source scope is explicit accounts/time/type. No write institution methods. `RefreshCoordinator::next_attempt(state:&ConnectionState,now:OffsetDateTime)->RefreshDecision` is deterministic; 24 hours schedule opt-in,1/5/30 minutes retry then next scheduled, Retry-After, lock/auth failures suppress attempts.

### CUR015 relationship route

Financial `IdentityEngine::associate(state, &AssociationRequestV1)` lives
in **currents-domain**, not acquisition. Acquisition owns only the explicit
bounded `RelationshipSourceParser` profile and immutable descriptive capture.
`RelationshipCaptureV1 { id, receipt_id, source, original_capture_time, raw, rows }`
binds source/receipt identity, exact retained raw content, original capture
time, and rows that hold typed facets and explicit revision/predecessor links.
`RelationshipSourceParser::capture(input:BoundedEvidence,id:CaptureId)->Result<RelationshipCaptureBatch,EngineError>`
returns it with its receipt and raw content.
C03's opaque `ImportEvidence::new_relationship(capture:RelationshipCaptureBatch)`
uses the same encrypted staged content closure as ordinary imports; no wire
bytes or provider authority leak through this trusted in-process path.
`RelationshipEvidenceEngine::publish(state:&DomainState,batch:&ValidatedRelationshipCaptureV1)->Result<DecisionPlan,EngineError>`
publishes the capture. C06 checks original bytes before projection activation.

`RelationshipParseRevisionV1 { id, receipt_id, capture, prior_parse, profile, correction, row }`
retains an exact original capture, explicit optional prior parse,
content-addressed correction profile and derived row.
`RelationshipSourceParser::correct(original:&RelationshipCaptureV1,prior:Option<&RelationshipParseRevisionV1>,profile_bytes:Vec<u8>,context:ImportContext,id:RelationshipParseId)->Result<RelationshipParseBatch,EngineError>`
supports only the bounded synthetic `amount-correction/1` profile: exact
facet, expected prior amount and explicit new amount. It never invents
provider revisions or alters source identity, units, roles or dates.
`ImportEvidence::new_relationship_parse(batch:RelationshipParseBatch)` binds
this separate input, and
`RelationshipParseEngine::publish(state:&DomainState,batch:&ValidatedRelationshipParseV1)->Result<DecisionPlan,EngineError>`
publishes it; domain and authenticated replay verify its deterministic derivation.
Publication has no financial effect. `CapturedFacetBindingV1.parse_revision` is
null for a binding to the original interpretation.
Provider and parser precedence remain separate explicit chains. New financial
bindings require a unique current parse head across equivalent recaptures;
historical bindings retain their exact interpretation. See the
[qualification contract](../qualification/associations.md#explicit-synthetic-parser-corrections).

`AssociationRevisionV1 { id, revision:RevisionV1<AssociationId>, kind, legs, allocations, captured_allocations, recognitions, residuals, superseded_adoptions, survivor, retired_recognitions, interpretation, governing_policy }`
records an immutable revision of a family on the shared revision shape (C02),
whose identity names the family: kind, leg IDs, bank
movement `allocations`, exact `captured_allocations`, recognition IDs,
residuals, the adoptions a duplicate merge supersedes, an explicit survivor
where applicable, retired originals, owner interpretation and governing policy.
`AssociationRequestV1 { revision, events, legs, recognitions, remapping }`
supplies the revision and the explicit new events, legs and recognitions.
`IdentityEngine::check_revision(revision,current)` checks a revision's bounds
and that it follows `current`, its family's current revision
(`records().current(identity)`), with the family's kind; with no current
revision it is the family's first. Readers find each family's current revision
the same way. Transfer/payroll admission checks one prior prefix, source
capacity, role, dated postings, declared account/unit ownership and current
allocation exclusivity.
A transfer revision's `allocations` may name the bank movement lines the owner
matched to its legs. Each is `Corroborating`, names a movement facet whose
amount equals its leg's movement, appears once in the revision and is not
allocated by another family's current revision. A payroll revision's
`allocations` stay empty. A transfer family may move a security (see CUR-021
security transfers in C11) when every leg, and so its clearing account, is in
that one security's unit, each leg moves the quantity account of a position in
that security, and the family delivers every share it sends. Admission refuses
a family that mixes two security units or a security unit with a currency, and
a payroll family in a security unit.
Fresh finite `Recognitions` and `Corrections` batches retain original per-entry
dates in one bounded C05 manifest/C04 closure; declared retired originals equal
the native reversal set. No within-batch reversal chains, recursive scripts or
arbitrary segment replacement are introduced. Duplicate admission selects one
existing C08 posted single-leg survivor and reverses all other approved originals.
It refuses while the current version of an organization record, or a current
owner assignment that holds a value, targets a redundant leg; the error's
`affected_scope` names each such record and then its leg. The owner moves or
releases that organization with an ordinary C10 change first. Same-family
transfer/payroll remaps replace the entire current revision with fresh
identities; historical legs and evidence are never overwritten. A remap
retires every leg of the prior revision, so it asks the C08 leg correction's
organization question about them. `AssociationRequestV1.remapping`
holds the owner's answers, as `Vec<OrganizationRemapV1>` with C08's rules,
and only the remap's new legs may receive them. While a question has no
answer the remap refuses with no plan, and the error's `affected_scope`
names each record and then its leg, in record order. The plan holds the
answers' records after the revision, and replay derives them again from the
commit's own records. An initial revision and a duplicate merge take no
answers.

A `Refund` family records the owner's link from refund legs to the purchase
leg they refund. Its `legs` hold the purchase leg first, then one or more
refund legs, with no leg twice. A live Activity recognition lists every leg.
The purchase leg's movement is negative and each refund leg's is positive,
all in the purchase's unit, which is a currency. The refund legs may sit on
any account, the purchase's own included, and their movements total at most
the purchase's absolute amount. The revision's `allocations`,
`captured_allocations`, `recognitions`, `residuals`, `superseded_adoptions`
and `retired_recognitions` are empty and `survivor` is absent; the request's
`events`, `legs`, `recognitions` and `remapping` are empty. A leg sits in at
most one current `Refund` family whose legs are all live, as its purchase or as
a refund. A later revision keeps the purchase leg and may change the refund
legs under the same rules. A refusal names `revision.legs` for a leg rule,
`revision.kind` for a kind change and the field itself for a nonempty field.
The plan holds the revision alone, invalidates nothing and has no accounting
effect: each refund stays new activity at its own date. Replay plans the
revision again from the prior state, and `IdentityEngine::audit` accepts the
family, which owns no facts.
`refunds::linked(state:&DomainState)->BTreeMap<LegId,LegId>` maps each refund
leg of a current `Refund` family whose legs are all live to its purchase leg,
and readers learn links only through it. A leg correction, segment replacement
or duplicate merge that retires a leg of a `Refund` family does not refuse
because of the family, which then links nothing until the owner revises it onto
live legs. Such a family also stops holding its legs, so the owner can link its
live refund legs in a new family.

Explicit Clearing and TaxPrepayment internal roles are declared Asset accounts
with known creation boundaries, not inferred external openings. Payroll withholding
requires the owner to choose expense versus prepayment.
`PendingExpiryV1 { id, pending_adoption, interpretation, governing_policy }`
names an existing pending adoption and explicit owner interpretation, and
`PendingExpiryEngine::expire(state:&DomainState,expiry:&PendingExpiryV1)->Result<DecisionPlan,EngineError>`
plans it; absence, time and tombstones cannot invoke it implicitly or reverse
money. Reconnect reuses explicit catalog aliases. See
[qualification and limits](../qualification/associations.md).

<a id="c08"></a>

## C08: Catalog, recognition and segments, owners CUR-013, CUR-016

Files: `crates/currents-domain/src/{recognition,segments,correction}.rs`. The requests are `currents-types` DTOs with schema entries: `CatalogRequestV1` and `ActivityRequestV1` in `recognition.rs`, `CorrectionV1` in `ledger.rs`, and `SegmentReplacementV1` with its backfill, transfer join and re-emission types in `segments.rs`. `SegmentPreviewV1` stays in the domain.

`SetAccountCatalogV1 { account_id, component_id:ComponentId, account_class, unit_id, normal_sign, aliases, lifecycle, display_name }` is the catalog payload that `CatalogRequestV1` carries; immutable native paths/unit codes/classes cannot be silently changed. `CatalogEngine::set(state:&DomainState,request:&CatalogRequestV1)->Result<DecisionPlan,EngineError>` produces a metadata-only native declaration plan when needed; separate financial preview follows committed declaration head. `CorrectionV1 { active_recognition, replacement, remapping, reason }`; `RecognitionEngine::adopt(state:&DomainState,request:&ActivityRequestV1)->Result<DecisionPlan,EngineError>`; `CorrectionEngine::correct(state,&CorrectionV1)->Result<DecisionPlan,EngineError>`; `SegmentEngine::replace(state:&DomainState,request:&SegmentReplacementV1)->Result<SegmentPreviewV1,EngineError>`. Each enforces facet and leg ownership, whole-entry closure, explicit dates, supported anchors, no overlapping segments, no silent residual plug; atomically invalidates dependent claims and guards organization mapping. It invalidates each occurrence match on a leg it retires, and it refuses a change that basis results depend on, until CUR-022 defines their correction rule. It leaves review records unchanged.


### CUR013 command route

Catalog and activity commands use `SetAccountCatalog(CatalogRequestV1)` and `AdoptActivity(ActivityRequestV1)`. Both require caller-supplied stable identities bound into preview/submit; neither samples identities or a clock.

`CatalogRequestV1` combines the existing catalog payload with a fresh revision ID, exact prior revision, explicit ownership and `AccountOriginV1`. A complete owner-approved creation request explicitly asserts new-account ownership and retains an unknown opening. The request's ownership is the account's catalog share, and a perimeter revision overrides it for the revision's dates. No dangling predeclared Account reference, default share or perimeter rewrite is introduced. Internal control accounts require an explicit role (unresolved equity, opening equity, income flow or expense flow) and creation boundary. An immutable `AccountCatalogRevisionV1 { id, revision:RevisionV1<CatalogRevisionId>, component_id, account_id, catalog, origin }` binds metadata to the original component/account. Each component has one revision chain (C02), and `CatalogEngine::current` reads its latest revision. Revision chains cannot fork, drop aliases or change native class/unit/sign/account identity. Creation freezes metadata declarations only; later metadata changes have no financial effect. Declaration must commit before financial preview at the new head.

`ActivityRequestV1` supplies an adoption ID, explicit event and legs, exact source observation/addressed parse product/facet/amount bindings, owner interpretation and an exact governing DatasetPolicy reference. `Pending` is an explicit adopted assertion, not inferred from source age, absence or arbitrary text. Pending activity has no native entry or hold. A posted adoption may name one exact prior pending adoption; consuming that exposure does not recognize its earlier amount. Immutable `ActivityAdoptionV1` records the approved sources and pending relationship, so reparsing or enrichment cannot silently replace the adopted meaning. A request's `status` is `Pending` or `Posted(PostedActivityV1 { terms:RecognitionTermsV1, kind })`, and `kind` is `Movement(MovementActivityV1 { prior_pending, unresolved_account })` or `Opening(OpeningBasisV1)`. An adoption's `status` has the same form, with `PostedAdoptionV1 { recognition, kind }` in place of the terms. A pending activity therefore has no terms or recognition, and an opening names no pending adoption or unresolved account. This initial route retains C07's one-facet-per-observation boundary: retained parser products and explicit source-revision ancestors must preserve that facet lineage. Multi-facet decomposition is unsupported rather than guessed.

Financial terms separately identify recognition and lineage, postings, bookkeeping date and exact DateConversionPolicy. Governing DatasetPolicy and date conversion policy are distinct typed roles, never a latest-policy default. Each DatasetPolicy version is its own record, which a reference reads by identity and version. Each date conversion policy revision is a record, and a recognition's `DatePolicyReferenceV1 { identity, version }` names one revision. Later policy records do not reinterpret earlier adopted meaning. Unexplained movement requires an explicitly named unresolved-equity control account; it does not imply income or an absolute opening balance. Supported initial opening terms contain exact component, amount, evidence, cutoff and inclusion map. The opening amount equals its balance evidence in the source's convention, where a liability's balance is the positive amount owed. The opening leg posts that amount converted by the account's normal sign: a debit-normal account posts it unchanged, and a credit-normal account, such as a liability, posts its negation, a credit. This initial-anchor path supports civil-date boundaries: every opening posting effective date must equal the cutoff, and subsequent postings to the anchored account must be strictly after it independently of leg dates. Instant-valued posting dates needing conversion are rejected for these boundary checks rather than guessed; unrelated unanchored C05 date-policy conversion is unchanged. Replacement/correction and general association inference remain later owners' contracts. All new records require typed persisted reference closure and exact-prefix replay validation; a merely deserializable or unsupported version is not healthy history.

### CUR-016 bounded correction checkpoint

`CorrectionEngine::correct` previews an identity-only, one-for-one replacement against a validated prefix and writes nothing. `CorrectionEngine::correct_durable` additionally emits a `RecognitionCorrectionRevisionV1` naming a previously adopted standalone recognition and its fresh replacement in the same commit. It declares `UnchangedStableLegs`; the old adoption, recognition, historical dates, amounts, postings and ownership stay unchanged. Replay re-admits exactly one revision and one replacement against the prior prefix, and C05 binds the whole reversal and replacement to the frozen native closure.

The feature-gated synthetic host path rehydrates the exact prior from the same
Writer's audited retained history, then re-admits and re-freezes the proposed
correction; caller projections are not inputs to that write helper. Encrypted
tests exercise cancellation between reversal and replacement, exact retry, and
fresh rebuild. The `CorrectRecognition` route (CUR-016 command routes) plans
the same revision through the service. Another
identity-only correction may replace the authenticated live tip of a
standalone chain. Replayed activity retains one adoption root and
one native live tip. Reversing archived entries, revision forks, reused
posting identities, ownership changes and dependency remapping are
unsupported. A real refund is new economic activity at its own date, not
compensation of an archived posting. General corrections and segment
replacement remain outside this checkpoint.

### CUR-016 reinterpretation checkpoint

`CorrectionEngine::reinterpret(state, revision_id, request, governing_policy,
unresolved_account)` corrects how a live standalone activity recognition is
interpreted while its legs stay. The replacement's external postings must be
the legs exactly: one posting per leg with its account, amount, effective date
and posting date. Its other postings may use income, expense or named
unresolved-equity control accounts. Adoption's recognition rules for those
legs, under the exact retained `governing_policy` version and the named
`unresolved_account`, must derive the replacement with the original lineage,
bookkeeping date and date policy. The planner refuses anything else, including
opening equity, clearing, an unbalanced entry and a missing or unretained
policy version.

The plan holds a `RecognitionCorrectionRevisionV1` whose
`ReinterpretedStableLegs` disposition records the governing policy, the
unresolved account and `changed_accounts`: every account whose net change is
nonzero on some date, in ID order. Its accounting intent is `Corrections` with
one correction, so C05 reverses the original once at its own dates and adds the
replacement. The old adoption, legs and recognition stay byte-identical. Replay
derives the plan again from the revision, and the chain audit checks each
reinterpreted link with the rules for retained history. A later identity
correction or reinterpretation starts from the live tip. Claims and organization
follow the dependent invalidation checkpoint. Corrections that change amounts,
dates or leg splits follow the leg correction checkpoint. Transfer, payroll and
duplicate families stay with CUR-015 association remaps, and openings with
segment replacement.

### CUR-016 leg correction checkpoint

`CorrectionEngine::replace_legs(state, revision_id, request, adoption)`
corrects a live standalone activity recognition whose legs change: a
provider-revised amount, a changed effective date or one leg split into
several. `adoption` is a fresh posted `ActivityRequestV1` with new event,
legs, recognition, lineage and postings, adopted by the rules of a new
adoption, and the recognition it derives is the request's one replacement.
It binds the same source facts as the retired adoption and no others. For
each fact the bound total stays the same, unless the new adoption binds a
later source revision of that facet, which it binds for that version's whole
amount. Only this adoption may bind one facet version to several legs, and
those portions must total its amount. The old facet version stays as
evidence.

`CorrectionPreviewV1` is `Ready(Box<DecisionPlan>)` or
`NeedsOrganizationDecision`, which lists, with no plan, each question on a
retired leg in record order: the current version of each organization record
that targets the leg, and each current owner assignment (C10) that holds a
value on it. A revision that a later one follows, and one that clears its
value, ask nothing. The owner answers through
`CorrectionV1.remapping`:

```text
OrganizationRemapV1 = Record(OrganizationRecordV1) | Assignment(AssignmentRemapV1)
AssignmentRemapV1 { supersedes:AssignmentId, values:Vec<LegAssignedValueV1> }
LegAssignedValueV1 { leg:LegId, value:AssignedValueV1 }
CorrectionV1 { active_recognition, replacement, remapping:Vec<OrganizationRemapV1>, reason }
```

Each question's record needs exactly one answer. A record's answer is its
next revision: the same kind, the asked record as its `revision.prior`, and
only replacement legs as targets. An
assignment's answer names the asked version and gives the value each listed
replacement leg takes, at least one leg, in ascending leg order. The plan
releases the asked assignment with its next version, which clears the value
on its own legs, and writes a first version of the field on each listed leg,
with the ID `set` would derive. Each value follows C10's rules for the leg
it is on, so a split's portions sum exactly to that leg's amount. A remap that
drops, duplicates or adds an answer, answers an older version, or targets a
retired leg is refused. The old records stay byte-identical.

A ready plan holds a `RecognitionCorrectionRevisionV1` whose
`ReplacedLegs(Adoption(ReplacedAdoptionV1 { retired, replacement }))`
disposition names both adoptions, then the new event, legs, adoption and
recognition, then the
organization records of each answer in request order. The planner and replay
check those records with C10's rules. Its accounting intent is `Corrections`
with one correction, so C05 reverses the original once at its own dates and adds
the replacement at its dates. The plan invalidates the original recognition, its
legs and the claims the change reaches; the old adoption, event and legs also
retire for the dependent check. The old adoption, event, legs and recognition
stay byte-identical, so replay through an earlier commit still shows them
active.

Replay derives the whole commit again from the prior prefix and the commit's
own records. An adoption is retired once a `ReplacedLegs` revision names it
and the native index shows its recognition reversed; it then owns no facts,
and its replacement owns them. The chain audit follows each revision as one
edge: a leg correction checks the two adoptions and their facts, and the
replacement starts a chain that its adoption owns, so a later identity
correction, reinterpretation or leg correction starts from that live tip. The
planner refuses a facet another adoption owns, a correction of a retired
original and a second reversal. Merges of separate adoptions use the CUR-015
duplicate route, and associated families use CUR-015 remaps. A `Refund`
family (C07) does not refuse a correction that retires one of its legs; the
family then links nothing. Allocation remaps
stay unsupported. Every path above refuses a recognition with a security-unit
posting; a trade's cost, quantity or date changes only through
`replace_trade` (see the CUR-022 trade correction checkpoint in C11). A loan
payment's recognition changes only through the C11 resolution of its
unresolved portion, whose revision names the two payment records in a
`ReplacedLegs(LoanPayment(ReplacedLoanPaymentV1 { retired, replacement }))`
disposition.

A purchase that consumed a pending adoption keeps it consumed exactly once.
The new adoption names the same pending adoption, and the same commit
releases the retired adoption's consumption. The planner and the chain
audit refuse a new adoption whose pending adoption differs from the retired
one's. Storage defines each pending consumption once: in the commit of
the `ReplacedLegs` revision, the new adoption refers to the existing
consumption instead of defining it again. Replay through an earlier commit
still shows the retired adoption consuming it.

### CUR-016 segment replacement checkpoint

`SegmentEngine::replace` previews the replacement of one account component's
active segment. `SegmentReplacementV1 { prior_segment, opening,
approved_accounts, backfill }` names the active segment, a posted opening draft
(`ActivityRequestV1` with balance evidence, whose `segment_id` names the
successor), the approved accounts and the backfill. A cash account's backfill
is `Movements(MovementBackfillV1 { movements, transfers, reemissions })`, whose
`movements` are ordered posted drafts. The new cutoff may equal the old one (an
anchor correction) or come before it.
Each backfill posts to the anchored account, after the new cutoff and through
the old one, with retained movement evidence in the account's unit. The
approved accounts must equal the accounts the plan touches.

`SegmentPreviewV1` is `Ready(Box<DecisionPlan>)`, `UnresolvedResidual(Amount)`,
`NeedsOrganizationDecision` (see the dependent invalidation checkpoint),
`TooLarge { operations, limit }` or `TooManyRecords { records, limit }` (see the
large closure checkpoint). The residual is the new opening plus backfill on the
account, minus the old opening; the preview reports it and returns no plan. A
ready plan holds each draft's event, legs, adoption and recognition, then a
successor `AccountingSegmentV1` naming the prior segment, the new opening, the
backfill in order and the retired opening as its only closure. Its accounting
intent is `Corrections` with one correction that reverses the old opening once
with its original dates, then adds the new opening and each backfill with their
own dates.

Replay re-admits a successor segment only by deriving the same plan again from
the prior prefix; the commit holds exactly that plan, then its frozen
manifest. C05 correspondence requires the old opening's reversal first, then
the new opening, then the backfills in order. Preview and replay refuse a
second replacement of a replaced segment, a successor that names itself and
any history with two active segments for one component. Ordinary adoption
still refuses activity at or before every opening cutoff.

The preview refuses a backfill leg on another external account unless it joins
a transfer family (see the cross-account closure checkpoint). A quantity
account's backfill is `Trades` instead, and its replacement reverses the
allocations that read its lots (see the CUR-021 quantity openings checkpoint in
C11). The preview refuses a cash account's `Trades` backfill and a quantity
account's `Movements` backfill. Dependent records follow the CUR-016 dependent
invalidation checkpoint. Segment replacement has no owner residual decision.

### CUR-016 cross-account closure checkpoint

The engine derives a replacement's closure; the request cannot choose it. The
closure is the old opening and the current recognitions of each CUR-015
transfer family that a backfilled leg joins. Recognitions dated after the old
cutoff keep their IDs. Ordinary adoption refuses activity at or before every
opening cutoff, so no other recognition on the account can sit at or before
it. Ordinary adoption also keeps refusing activity at or before a replaced
opening's cutoff.

A movement backfill also names `transfers` and `reemissions`. A
`TransferJoinV1 { revision, prior_revision, leg, source }` names a family's
current revision, the fresh ID of its next revision, the backfilled leg that
joins it and that leg's captured relationship fact. The fact decides the
family: it must be a current, posted movement with the leg's date and amount,
from the same capture source and group as every fact the family holds, and no
current family revision may already allocate it. That leg's draft posts the
anchored account against the clearing account the family already uses; only
a joined draft may post to clearing. A
`ReemissionV1 { id, original, replacement }` issues one recognition in the
closure again with fresh recognition and posting IDs and unchanged economics.
The preview refuses a request whose re-emissions name a recognition twice,
leave one out, name one outside the closure or change a posting, and a
re-emission of a recognition that posts to the anchored account. The approved
accounts must equal every account the plan touches, counterparts included.

A ready plan holds the drafts' records, each re-emitted `Recognition`, one new
`AssociationRevisionV1` per joined family, the successor segment and one
`SegmentReemissionV1 { id, segment, original, replacement }`
per re-emission. The new revision follows the family's current revision. It
keeps every leg, allocation, amount and date, adds the joined leg and its
captured allocation last, names the re-emissions and the joined leg's
recognition, retires the current recognitions and records the new residual. This is C07's whole-revision remap
with fresh identities. The successor's `replacement_closure` lists the old
opening, then each original in request order. Its accounting intent is one
`Corrections` list: the old opening's correction, then one correction per
re-emission. C05 requires the old opening's reversal, the new opening and the
backfills, then each original's reversal followed by its re-emission. Any
closure entries after the re-emitted originals are reversed only, in closure
order, with no replacement; only a quantity account's replacement lists them.

The old opening's inclusion map may hold activity. Each fact in it must
appear exactly once in the new history: in a backfill's sources or in the new
opening's inclusion map. A replaced opening no longer owns its inclusion map.
Replay derives the whole plan again from the commit, including the joins and
re-emissions. The association audit accepts each re-emission only when one
family revision retires the original and names the re-emission, the original
is reversed, and the two recognitions differ only in their IDs. CUR-015
association records are never rewritten. Payroll and duplicate families,
changed transfer economics and other association revisions remain refused.

### CUR-016 dependent invalidation checkpoint

A segment replacement and a durable correction each assess the
records that depend on them. The change is the plan's corrections: each
reverses its active recognition and adds its replacements. Its net posting
change is kept by account, unit, effective date and posting date. A
replacement retires the prior segment, the old opening's adoption, event and
legs, each joined family's prior revision, and every reversed recognition
with its postings. A correction retires only the corrected recognition and
its postings; its legs stay. A leg correction also retires the old adoption,
its event and its legs.

A reconciliation claim is invalidated when the net change on one of its scope
accounts is nonzero on a date inside its cutoffs, by the claim's own date
basis, or when its evidence, decision, accounting, exclusion or
matched-allocation identities name a retired identity. A posting date that is
not a civil date counts as inside every range. A claim that is already
invalidated is skipped. The plan lists each invalidated claim in record order
after its other invalidations, so the command result's effects list it too.
The claim record is never rewritten. `DomainState::claim_invalidated` reports
true from the commit whose result invalidated the claim, and
`DomainState::claim_status` keeps reporting the record's own lifecycle status.
Replay derives the plan again and rejects a segment or correction commit whose
recorded invalidations differ. Replay rejects any other commit whose result
lists a reconciliation claim in its invalidations. Adoption, association and
import commits invalidate no claim when they commit; a reader sees their
changes in the claim's dependency digest (C09).

Organization records on legs that stay keep their targets. A replacement that
retires a leg that the current version of an organization record targets, or
that a current owner assignment holds a value on, returns
`SegmentPreviewV1::NeedsOrganizationDecision`, which lists each record and
leg, and no plan. Segments have no remap: the owner releases the value or
record with an ordinary C10 change and adds it again on the new opening leg
afterwards. A leg correction returns
`CorrectionPreviewV1::NeedsOrganizationDecision` the same way until the
request answers each question.

`dependents::assess` checks every segment replacement, correction and split
correction. It refuses the change while one of these records depends on it,
and the refusal names that record:

- an organization record that names a retired identity other than a leg;
- a disposal basis whose recognition is not reversed, or a lot transfer that no
  committed result invalidated, that names a retired identity, unless the
  change retires it.

A review record never refuses the change, and the change leaves every review
record unchanged. A saved forecast run never refuses it either, and keeps the
inputs and outputs it was saved with. A record that names a retired leg still governs it, and the
replacement leg is unreviewed activity until the owner reviews it (C09).

A change that retires a leg invalidates each occurrence match of that leg, or
moved to it from a pending leg, in the same commit, which reopens the match's
expectation; a correction that keeps the legs keeps their matches.

A correction is also refused while one of these records names a recognition of the
corrected recognition's correction chain, its owner (the adoption, trade or
loan payment that posts it) or one of its legs:

- an association revision other than a `Refund` family that lists a
  recognition of the chain as current or retired, supersedes the owner, or
  holds one of the legs;
- an accounting segment whose opening, included activity or replacement
  closure holds a recognition of the chain;
- a segment re-emission whose original or replacement is in the chain.

### CUR-016 segment commit checkpoint

`verify_segment_preflight(prior, trusted_tip, request, plan, frozen)` accepts
a segment replacement only when the prior state is exactly the trusted tip,
the frozen batch names that tip, `SegmentEngine::replace` derives the same
ready plan again from `request`, and `Writer::verify_segment_freeze` passes.
That writer check requires one successor segment whose only closure is the
retired opening and whose opening and backfill are the replacement entries in
order, then compares the batch with a fresh C05 freeze of the plan's intent.
It is read-only; C04 still checks the exact tip inside the write transaction.

The feature-gated `synthetic_commit_verified_segment` rebuilds the prior from
the same Writer's audited history, as the correction host path does, and
commits only after that check. Both helpers commit through replay's
before-COMMIT check, as `Service::execute` does, and read the content that
check needs from the history through the prior. An exact retry uses the prior of the earlier
commit, so it resolves to that commit; a reused command ID with other content
is refused. Encrypted tests cover stale and altered plans, cancellation before
COMMIT submission, retry, reopen, a fresh rebuild and a 2024 backfill on an
account declared in 2026. History replayed through the commit before the
replacement keeps the old records.

`cargo xtask ticket CUR-016` lists every CUR-016 test by package and target,
runs each target and fails when a listed test is missing, renamed, ignored or
failing, or when a target has a test the list does not name.

### CUR-016 large closure checkpoint

The preview counts the native operations a replacement needs before it checks
the drafts. C05 reverses each native entry of the old opening and of each
re-emitted original, then adds one entry for the new opening, each backfill
and each re-emission. A count above `MAX_CLOSURE_OPERATIONS` (20,000) returns
`SegmentPreviewV1::TooLarge { operations, limit }` and no plan. The backfill
has no length limit of its own.

A plan also has to fit one C04 commit: its records plus the frozen manifest
may number at most `MAX_COMMIT_ITEMS` (20,000). Each single-leg backfill adds
four records (event, leg, adoption and recognition), so a backfill-only
replacement holds at most 4,998 backfills, far below the operation limit. A larger plan returns `SegmentPreviewV1::TooManyRecords { records,
limit }` and no plan. Both constants live in `currents-types`;
`currents-accounting` re-exports the first and the C04 writer checks the
second.

A plan within both limits freezes and commits through the segment commit path
unchanged. C04 applies its native batches of at most 600 entries on one
transaction, so a reader sees the prior domain and native heads until COMMIT,
and a failure or cancellation in any batch rolls back the whole closure. The
C05 limit of 64 MiB of canonical instructions still applies when the plan is
frozen.

### CUR-016 command routes

`CorrectRecognition(CorrectionRequestV1)` corrects one live recognition and
`ReplaceAccountingSegment(SegmentReplacementV1)` replaces one active segment.
Both are `Correction` decisions (C03).

```text
CorrectionRequestV1 { revision:CorrectionRevisionId, correction:CorrectionV1, change:CorrectionChangeV1 }
CorrectionChangeV1 = Identity | Reinterpretation(ReinterpretationV1) | Legs(ActivityRequestV1) | Withdraw
ReinterpretationV1 { governing_policy:PolicyReferenceV1, unresolved_account:Option<AccountId> }
RecognitionCorrectionRevisionV1 { id, prior_recognition, replacement_recognition:Option<RecognitionId>, reason, remap_disposition }
RecognitionCorrectionRemapV1 += Withdrawn { adoption:AdoptionId }
```

`DomainPlanner` plans `Identity` with `CorrectionEngine::correct_durable`,
`Reinterpretation` with `reinterpret`, `Legs` with `replace_legs` and
`Withdraw` with `withdraw`, each under the request's `revision`. It plans a
segment replacement with `SegmentEngine::replace`. The service commits each
plan through `Service::execute`: the writer freezes the plan again and runs
replay's derive-again check before COMMIT, so neither route needs the
preflight helpers above. Trade corrections and loan payment resolutions have
no route.

`Withdraw` undoes an adoption. Its correction names a live standalone
recognition, no replacement and no remapping; a replacement is refused on
`replacement`. It refuses what a `Legs` change refuses: a recognition no
longer live (`active_recognition`), any recognition another kind owns
(`UnsupportedVersion`), a dependent association or segment, and an
organization record or owner value on a retired leg (`remapping`). It also
refuses, with `UnsupportedVersion`, an adoption that consumed a pending
adoption. The plan holds one revision with no `replacement_recognition` and a
`Withdrawn` disposition that names the adoption, and its accounting intent
reverses the recognition at its own dates. The plan invalidates the
recognition, its legs and the claims the change reaches. The adoption is then
retired as a leg correction's is: it owns no facts, so `QueryUnadopted` lists
its rows again and a new adoption, loan payment, exchange or trade may bind
them. The chain audit ends a chain
at a withdrawal, whose tip stays reversed. History keeps the adoption and the
revision, so a read at an earlier basis still shows the legs.

A preview that has no plan returns an error and publishes no challenge, so
nothing can be approved. A residual returns `Unbalanced` on field `opening`
with `Residual(amount)` detail. An organization question returns
`InvalidReference` on field `remapping` for a correction or `prior_segment`
for a segment, naming each record and then its leg in `affected_scope`. A
closure over `MAX_CLOSURE_OPERATIONS` returns `InvalidReference` on field
`backfill` with `TooLarge` detail, and a plan over `MAX_COMMIT_ITEMS` returns
the same with `TooManyRecords` detail (C02). A request large enough to pass
the closure limit also passes C03's 1 MiB message limit, so the service
refuses it before planning; `DomainPlanner::prepare` states the count.

### CUR-021 investment control roles

`ControlRoleV1` adds three internal roles. Quantity control (`QuantityControl`,
equity class) balances quantity movements and takes a security unit.
Investment carrying amount (`InvestmentCarrying`, asset class) and disposal
clearing (`DisposalClearing`, equity class) take a currency unit.
`CatalogEngine::set` refuses each in any other unit kind, and refuses
every earlier role except clearing (unresolved equity, opening equity, income
flow, expense flow and tax prepayment) in a security unit. A clearing account
takes any unit, so shares in transit clear in their own unit. An external
account may be in a security unit.

Activity adoption refuses a leg or posting in a security unit, and a posting to
any of the three new roles. The one exception is a quantity opening (see the
CUR-021 quantity openings checkpoint in C11), which posts a quantity account
against `QuantityControl` in the security's unit. Association admission refuses
a leg or posting in a security unit, except in a transfer family that moves one
security (C07). Apart from that opening and those transfers, only the C11
investment engine moves quantities, through the `RecordTrade`,
`RecordCorporateAction` and `CorrectSplit` routes (C11, CUR-021 and CUR-022
command routes).

### CUR-023 currency exchange

`ControlRoleV1` adds `ExchangeControl`, an internal equity-class role that
takes a currency unit only. `CatalogEngine::set` refuses it in a security or
analytical unit. Activity adoption refuses a posting to an exchange-control
account. Association admission refuses one too, since it accepts only the roles
named for each relationship kind. Only the C11 FX engine posts to an
exchange-control account (see the CUR-023 currency exchange checkpoint in C11).
The CUR-018 aggregate omits an exchange-control account as `unsupported_class`,
like every equity-class account.

### CUR-022 realized gain role

`ControlRoleV1` adds `RealizedGain`, an internal income-class role that takes a
currency unit only (ruling G2 on #31). `CatalogEngine::set` refuses it in a
security or analytical unit. Activity adoption refuses a posting to a
realized-gain account. Association admission refuses one too, since it accepts
only the roles named for each relationship kind, and a trade refuses one
because it posts only to its position's slots. Only an adopted disposal basis
posts to a realized-gain account (see the CUR-022 disposal basis checkpoint in
C11), and the `AdoptDisposalBasis` route sends one (C11, CUR-021 and CUR-022
command routes). The CUR-018 aggregate omits it as `unsupported_class`, like every
income-class account.

For basis results, every correction path and segment replacement refuses a
recognition that a `DisposalBasisV1` or `LotTransferV1` names, and the
dependent check refuses a change that retires an identity a live
`DisposalBasisV1` or `LotTransferV1` names. A basis whose recognition is
reversed, a lot transfer that a committed result invalidated, or either one
that the change reverses, no longer counts. Only a trade or split correction
or a quantity account's segment replacement reverses them (see the CUR-022
trade correction, split correction and lot transfer checkpoints and the
CUR-021 quantity openings checkpoint in C11).

### CUR-018 overlap declarations

`CatalogRequestV1.overlaps:Vec<ComponentId>` lists the components that a new
total component contains, such as a brokerage total's cash and holdings (ruling
G6 on #27).

`CatalogEngine::set` stores the list, sorted, in the new component's
`overlapping_components`. It refuses a list that:

- comes with a revision of an existing component, since overlaps are
  declared only at creation and never change;
- repeats a part, or has more than 256;
- names a part that is not a component with a current catalog revision, such
  as the new component itself;
- names a part whose current revision is `Closed`;
- names a part that another total already lists, or a total;
- names a part whose catalog ownership share differs from the new total's,
  so the part is in a different household perimeter.

Replay derives the request again from the catalog revision and the component it
creates, and refuses a commit where two totals list one part.

<a id="c09"></a>

## C09: Queries/reconciliation, owners CUR-017, CUR-018, CUR-020

Files: `crates/currents-domain/src/{reconciliation,position,aggregation,history,review,reports,unadopted,planning,import_formats,paging}.rs`.

`ReconciliationRequestV1 { kind:Balance|Activity|Relationship|Holdings, scope, cutoffs:DateScope, evidence, exclusions, basis }`; `ClaimV1` is the `ReconciliationClaimV1` record; `ReconciliationEngine::evaluate(state,&request)->Result<ReconciliationClaimV1,EngineError>`; `ReconciliationEngine::confirm(state,claim:ClaimId,digest:Digest)->Result<DecisionPlan,EngineError>`; `record`, `dispute` and `lifecycle` follow the CUR-017 claim lifecycle checkpoint. `SetDatasetPolicyV1 { policy_id:DatasetPolicyId, prior_version, effective_scope, ownership_perimeter, source_priority, freshness_thresholds, reporting_currency }` contains typed optional changes with explicit unknowns and adopted basis; `PolicyEngine::set(state:&DomainState,request:&SetDatasetPolicyV1)->Result<DecisionPlan,EngineError>` previews material meaning changes and required invalidation without altering prior policy versions. `PositionEngine::query(state:&DomainState,basis:&ReadBasis,scope:&AccountScope)->Result<PositionResponseV1,EngineError>` and `PositionEngine::explain(state,basis,component:ComponentId)->Result<ExplanationV1,EngineError>` (see the CUR-018 position explanation checkpoint); response contains assertions, counts of unlisted evidence, movement summaries, anchored balances, selected basis, pending, freshness/coverage, discrepancies, missing inputs, the aggregate's rate conversions and holding valuations, and `AggregateV1 = Exact(Money)|KnownSubtotal{known,omitted,obstructions}|Range{low,high}|Indeterminate{components,obstructions}` (see the CUR-018 household aggregate checkpoint). Ownership shares exact rational; range only when alternatives evidenced. `HistoryEngine::query(state,basis,filter:HistoryFilterV1)->Result<HistoryResponseV1,EngineError>`; `ReviewEngine::set(state,id:ReviewId,request:&ReviewDispositionV1)->Result<DecisionPlan,EngineError>`; `ReviewEngine::query(state,basis,filter:&ReviewFilterV1)->Result<ReviewResponseV1,EngineError>`; `ReportEngine::query(state,basis,request:&ReportRequestV1)->Result<ReportResponseV1,EngineError>` (see the CUR-020 reports section). Filter names account/party/category/tag/date basis/page cursor; response includes unknown/incomplete buckets. Every page of a paged result answers at one basis, and a later commit does not move it: the service answers each page from the state at that basis (see the paging rules below). `ExplanationV1` is a scoped graph of evidence/decisions/selected policies, not unrestricted raw records.

`ReviewDispositionV1 { targets, disposition, reason }` sets the review state
that `ReviewRecordV1 { id, targets, disposition, reason }` records. A
`ReviewDisposition` is `Unreviewed`, `Reviewed`, `Flagged` or `Resolved`.
`ReviewEngine::set` plans one review record with ID `id` and the request's
targets, disposition and reason, no invalidations and
`AccountingIntent::NoEffect`. The command route derives `id` from the
command ID at offset 400,000 and records a `Review` decision. `set` refuses
with `InvalidReference` naming `targets` when the request names no target,
more than 1,000 targets, one target twice, a target that names no record or
the dataset's own ID; the last three also name that target. It refuses a reason longer than 1,024
bytes naming `reason`. A review record changes no recognition, posting,
claim status or position: `Reviewed` neither recognizes nor reconciles, and
`Flagged` reverses nothing.

The latest commit's review record that names a target governs that target,
whatever its disposition, so a later `Unreviewed` record governs like any
other. `ReviewRecordV1` has no revision fields, so commit order is the only
order. One commit holds at most one review record per target: the planner
refuses a plan that holds two review records naming one target, with
`InvalidReference` naming `targets`, and domain replay refuses such a
commit.

A `SetReviewDisposition` preview's approval scope names the accounts its
target records name, by the account rule other commands use: a leg names
its account, and a target that names no account adds none.

`QueryReview` answers `ReviewResponseV1 { items:Vec<ReviewItemV1>,
next_cursor:Option<String> }` in `QueryOutputV1::Review`. The review inbox
lists two kinds of item, `ReviewItemV1 = Recorded(ReviewRecordV1) |
Unreviewed(UnreviewedActivityV1)`.

- A `Recorded` item is a review record that governs at least one target that
  passes the filter: `targets` names the target (or is empty),
  `dispositions` names the record's disposition (or is empty), and the
  target is a live leg that passes the leg tests below (or none is set). Items list
  each such record once and whole, with its full `targets` list, even when it
  governs only some of them. A record that governs no target, because later
  records name all its targets, is never an item. A record whose targets are
  retired stays listed.
- An `Unreviewed` item is unreviewed activity: a live leg, one that an
  Activity recognition the accounting index has not reversed lists, whose ID
  no review record names. A record that names the leg's event or recognition
  does not cover the leg, and a pending leg with no recognition is not
  listed. `UnreviewedActivityV1 { leg:LegId, account:AccountId,
  amount:Amount, effective:TemporalValue, posting:TemporalValue,
  values:LegValuesV1 }` copies the leg's fields and holds the leg's values,
  equal to a register item's `values`. The item's one target is its leg and
  its disposition is `Unreviewed`, and it passes the filter by the same rule
  as a record. The query resolves values only for the unreviewed items on
  its page and for the one item after them, whose size decides where the
  page ends.

Three leg tests narrow the inbox. Each one that is set keeps only live legs
that pass it, and a leg passes the filter when it passes every test that is
set. With none set, the filter selects by `targets` and `dispositions`
alone. The tests write no record.

- `new_counterparty: bool` keeps a leg whose party resolves
  (`OrganizationEngine::resolve`) to a `Known` reference to a party when no
  other live leg with that party, on any account and in any unit, has an
  earlier civil effective date, or the same date and a smaller leg ID. A leg
  whose party is unknown, in conflict or provider text, or whose effective
  date is not a civil date, never passes and never counts as earlier.
- `min_amount: Option<Amount>` keeps a leg in the threshold's unit whose
  `movement` has an absolute value of at least the threshold. A leg in
  another unit does not pass. A zero or negative threshold fails the query
  with `InvalidReference` naming `min_amount`. The client stores the owner's
  threshold and sends it with each query; the dataset stores none.
- `suspected_duplicate: bool` keeps a leg when another live leg with a
  different `event_id` is on the same account, has exactly the same
  `movement`, and has a civil effective date at most 3 days from the leg's.
  A leg whose effective date is not a civil date never passes. A `Duplicate`
  family the owner admits reverses the redundant legs, so they are no longer
  live.

New imports and the legs a correction adopts are unreviewed activity with
no extra records. Items sort by target ID: a `Recorded` item by the smallest
target its record governs, whether or not that target passes the filter, and
an `Unreviewed` item by its leg. On a tie, `Recorded` items come first, in
review ID order. IDs compare as UUIDs. The outer `QueryResponseV1.basis` is
the only basis.

`QueryHistory` answers `HistoryResponseV1 { basis, items, unknown_date_bucket,
incomplete_buckets, balances, manual_observations, ownership_effects,
next_cursor }` in `QueryOutputV1::History`, which `HistoryEngine::query`
gives. `HistoryFilterV1 { listing, accounts, components, parties, categories,
tags, dates, page_cursor }` names one listing, `HistoryListingV1 = Legs |
Balances | ManualObservations | OwnershipEffects`. A page fills only the
lists its listing names, `items`, `unknown_date_bucket` and
`incomplete_buckets` for `Legs` and the list of the same name for each other
listing, and leaves every other list empty. `accounts`, `parties`,
`categories` and `tags` filter `Legs`, and `components` filters the other
listings. A query that names an ID in a field its listing does not read fails
with `InvalidReference` naming that field.

The `Legs` listing reads the legs of every live Activity recognition, and a
leg is listed when every field of the filter passes. Within one field any
named ID passes, and an empty list passes every leg. `accounts` passes a leg on a named account. `parties` passes a leg whose
party resolves to a `Known` reference to a named party. `categories` passes a
leg whose category resolves to a named category, to a category whose parent
chain reaches one, or to a split with at least one portion under one, as
`select` reads it (C10). `tags` passes a leg with a named tag or a tag whose
parent chain reaches one, and such a leg is listed once. `dates` passes a leg
whose civil date on `dates.basis` falls inside `start` and `end`, both
inclusive; an absent bound is open. A leg that passes every other field but
has no civil date on `dates.basis` goes to `unknown_date_bucket`. A filter ID
that names no account, or no first version of a party, category or tag, fails
with `InvalidReference` naming the field and the ID.

Each `HistoryItemV1 { leg, account, amount, effective, posting, organization,
evidence, values }` holds a `Known` amount: the leg's movement, or under a
`categories` filter, for a split, the exact signed sum of its portions under
the named categories. Tags never split an amount. `organization` lists the
records behind the leg's resolved party, category and tags, sorted and
without repeats. `evidence` lists the observation versions the leg's
allocations name, as recorded, in allocation order. `values` is
`LegValuesV1 { party:ResolvedValueV1, category:ResolvedValueV1,
tags:ResolvedValueV1, description:SourceValue<String> }`: the leg's party,
category and tags as C10's `OrganizationEngine::resolve` resolves them, and
the `description` reported field of the latest version of the leg's first
allocation's observation. The description is `Missing` when the leg has no
allocation or that version reports no description, `Deleted` when that
version is a tombstone, and otherwise the field's own value. Under a
`categories` filter, a split's `values.category` still lists every portion.
Dated legs sort by civil date, then leg ID, and unknown-date legs follow in
leg ID order. The two groups form one listing that the paging rules below
page, so one page holds at most 500 legs across `items` and
`unknown_date_bucket`.

The first page lists one `IncompleteBucketV1 { accounts:[account],
scope:dates, missing_inputs:[IncompleteCoverage] }` for each filtered
account, or for every account when `accounts` is empty, in account order,
whose range the sources do not cover. A range is covered when both bounds are
present and a receipt from a source in the account's current catalog aliases
reports `Complete` coverage of the whole range on `dates.basis`, and no later
receipt contradicts it. This is the Activity claim's `IncompleteInterval`
rule: the receipt committed last counts, and a contradicting receipt comes
from the same source, was committed after it, and reports coverage on
`dates.basis` that overlaps the range and is not `Complete`. Later pages list
no buckets. A page with no items and no incomplete bucket shows that the
range holds no matching leg; one with no items and a bucket shows that the
range is unavailable. The query reads no clock.

The other listings list the evidence that `PositionResponseV1` only counts
in `unlisted`, for the components `components` names, or every component
when it is empty. A component ID that names no component fails with
`InvalidReference` naming `components` and the ID.

- `Balances` lists `PositionAssertionV1` entries: every current balance facet
  with a known amount that an alias binds to a named component, as the
  position query reads them, whose as-of is a civil date inside `dates` or is
  not a civil date. Entries sort by component, then by as-of date with the
  ones that are not civil dates last, then by observation ID, then by the
  facet's order in its version. The listing holds both the balances
  `assertions` lists and the ones `unlisted` counts.
- `ManualObservations` lists `ManualAssertionV1` entries: every current
  manual observation of a named component whose as-of date is inside
  `dates`, by component, then date, then ID.
- `OwnershipEffects` lists `OwnershipEffectV1` entries: the pairs the
  position query forms on the last day of `dates`, by the household aggregate
  checkpoint's pairing rule, when it reads every component at the query's
  commit and evaluation instant. It lists every pair whose legs are not both
  excluded, both the pairs `ownership_effects` lists and the ones `unlisted`
  counts, when its sending or receiving component is named. Pairs sort by
  sending component, then association ID, then sending leg ID, then
  receiving leg ID. A filter whose `dates` has no end fails with
  `InvalidReference` naming `dates`. Because the listing reads every
  component in the household, it is the reference list of ownership
  effects. A position query that names parts of a counting total, without
  the total, counts each part on its own. It can then form a pair between
  two parts at different governing shares, which the listing omits because
  the total holds both parts.

`QueryUnadopted` answers `UnadoptedPageV1 { rows:Vec<UnadoptedRowV1>,
next_cursor:Option<String> }` in `QueryOutputV1::Unadopted`, which
`UnadoptedEngine::query` gives. It lists the imported rows that no record
cites yet, with the IDs a client puts in an `AdoptActivity`'s
`SourceFacetBindingV1`. A row is one facet of one observation,
`UnadoptedRowV1 { observation:ObservationId, parse_product:ParseProductId,
source:SourceIdentityV1, reported_fields:Vec<ReportedFieldV1>,
facet:MovementFacetV1 }`. The query lists a row when its observation is the
current version of its row (`dependencies::current_version`) and not a
tombstone, and `Records::binding` finds no record that still binds its
facet. An adoption that a `ReplacedLegs` or `Withdrawn` revision retired
binds nothing, and neither does a recognition whose legs are all a retired
adoption's (C08, CUR-016 command routes). A reparse
adds a parse product with the same facets, so a row names the facet's parse
product with the greatest ID and holds that product's facet as stored: its
`lineage_key` is the facet ID, and its amount may be unknown. `source` and
`reported_fields` are the observation's. Rows sort by observation ID, then
facet ID. The query has no filter. It is not account-scoped, so a session that reads only some
accounts gets `Unauthorized` (C03).

`QueryDataset` answers `DatasetV1 { definition:DatasetDefinitionV1,
dataset_policy:PolicyReferenceV1, date_conversion_policy:DatePolicyReferenceV1,
reporting_currency:SourceValue<UnitId> }`
in `QueryOutputV1::Dataset`, which `DatasetEngine::query` gives. It reads the
dataset's household timezone, household calendar, reporting currency and
unit catalog from its definition, and names the identity and latest version at the basis of the
`DatasetPolicyV1` and of the date conversion policy. These are the versions an
`AdoptActivity`'s `governing_policy` and `date_policy` name. A
`SetDatasetPolicy` revision is a `DatasetPolicyRevisionV1` record and writes no
`DatasetPolicyV1` version. `reporting_currency` is the currency that governs
on the basis's effective end day, as a valuation in the reporting currency
reads it: the highest-version revision in effect that day that sets one, or
else the definition's. The query answers `IncompleteBasis` before
`DefineDataset` commits, `StaleBasis` for a basis other than the state's
commit, and refuses a basis with no effective end day on
`basis.effective_scope`. A second identity of either policy is refused on `dataset_policy` or
`date_conversion_policy`. The query is not account-scoped, so a session that
reads only some accounts gets `Unauthorized` (C03).

`QueryPlanning` answers `PlanningPageV1 { commitments:Vec<CommitmentV1>,
assumptions:Vec<ForecastAssumptionV1>, scenarios:Vec<ScenarioV1>,
runs:Vec<SavedRunV1>, next_cursor:Option<String> }` in
`QueryOutputV1::Planning`, which `PlanningEngine::query` gives. The query's
`listing` is `Commitments`, `Assumptions`, `Scenarios` or `Runs` (C12), and
only that listing's vector holds items. The first three list the latest
revision at the basis of each commitment, forecast assumption and scenario,
sorted by identity. A `RunForecast` names its inputs by these identities and
versions. `Runs` lists each saved forecast run as `SavedRunV1 {
id:ForecastRunId, request:ForecastRequestV1 }`, sorted by ID, without its
outputs; a client passes the ID to `CompareForecast`. The query answers
`StaleBasis` for a basis other than the state's commit. It is not
account-scoped, so a session that reads only some accounts gets
`Unauthorized` (C03).

`QueryImportFormats` answers `ImportFormatsV1 { formats:Vec<ImportFormatV1> }`
in `QueryOutputV1::ImportFormats`, which `ImportFormatsEngine::query` gives.
It lists every format a staged `PublishImport` can name, in
`ImportProfileV1`'s order, as `ImportFormatV1 { kind:String,
parser_versions:Vec<String>, parameters:ImportParametersV1 }`. `kind` is the
`ImportProfileV1` tag a client sends, and `parser_versions` are the versions
the format's parser reads, which `ImportFormat::parser_versions` gives to
both the answer and the parser. `ImportParametersV1` is `Unit`, `Holdings` or
`Rates`, and it serializes as its name alone. It names the shape of the
profile's value, and the client supplies every value: `Unit` is a
`RowProfileV1`, a parser version and one unit; `Holdings` a
`HoldingsProfileV1`, a currency and the securities; and `Rates` a
`RatesProfileV1`, the currencies. The answer reads no record, and the query
answers `StaleBasis` for a basis other than the state's commit. The query is
not account-scoped, so a session that reads only some accounts gets
`Unauthorized` (C03).

`QueryCatalog` answers `CatalogPageV1 { entries:Vec<CatalogEntryV1>,
next_cursor:Option<String> }` in `QueryOutputV1::Catalog`, which
`CatalogEngine::query` gives. It lists one `CatalogEntryV1 {
component:ComponentId, revision:Option<CatalogRevisionId>,
catalog:SetAccountCatalogV1, ownership:OwnershipV1,
origin:Option<AccountOriginV1> }` for each account component at the basis,
closed ones included, sorted by component ID. A client builds a rename or
close from an entry: the revision names `revision` as its prior revision and
keeps `ownership`, `origin` and every alias (C08). The create command records
a catalog revision, so for an account an owner command created, `revision`
names the latest revision and `catalog` and `origin` are that revision's.
Only a genesis record declares a component with no revision. Its entry has
`revision` and `origin` both `None`, because the component keeps no control
role to rebuild an origin from, and `catalog` holds the component's own
fields. The query answers `StaleBasis` for a basis other than the state's
commit. It is not account-scoped, so a session that reads only some accounts
gets `Unauthorized` (C03).

`QueryClaims` answers `ClaimsPageV1 { claims:Vec<ClaimReadV1>,
next_cursor:Option<String> }` in `QueryOutputV1::Claims`, which
`ReconciliationEngine::list` gives. It lists each claim at the basis whose
accounts include one of the query's `accounts`, once, in claim ID order, as
`QueryClaim` reads it, so superseded and invalidated claims are listed too. A
claim's accounts are those its approval scope names: its `scope`, or for a
Relationship claim the account of each leg of the association revision it
compared (CUR-017 command routes). An empty `accounts`, or an account the
catalog does not name, is refused on `accounts`, as the history query
refuses an unknown account. The query answers `StaleBasis` for a basis other
than the state's commit. It is not account-scoped, so a session that reads
only some accounts gets `Unauthorized` (C03).

`QueryRules` answers `RulesPageV1 { rules:Vec<RuleDefinitionV1>,
grants:Vec<RuleGrantV1>, next_cursor:Option<String> }` in
`QueryOutputV1::Rules`, which `RuleEvaluator::list` gives. The query's
`listing` is `Rules` or `Grants`, and only that listing's vector holds
items. Each lists the latest revision at the basis of each rule or grant,
sorted by identity, so a revoked grant appears as its revoking revision. A
client builds a rule revision or a grant's revoking revision from the
listed one, naming it as the prior revision (C10). The query answers
`StaleBasis` for a basis other than the state's commit. It is not
account-scoped, so a session that reads only some accounts gets
`Unauthorized` (C03).

Every paged query follows these paging rules, which
`crates/currents-domain/src/paging.rs` implements:

- A page holds at most 500 items, and it ends before its items pass
  768 KiB as JSON. A review page also ends before its items' targets pass
  1,000 in total, counting a record's full `targets` list and one target for
  an `Unreviewed` item. A page always holds at
  least one item. At these caps a full page stays under the 1 MiB message
  limit, whatever text its items hold.
- `next_cursor` is absent on the last page. A cursor is opaque to clients.
  It records the basis commit, the listing (`Review` for the review query,
  the filter's `listing` for the history query, `Report` for the report
  query, `Unadopted` for the unadopted-rows query, the query's `listing`
  for the planning and rules queries, `Catalog` for the catalog query,
  `Claims` for the claims query and `Directory` for the directory),
  a digest of the filter without its cursor, and the last item's sort key.
  The next page starts strictly after that key.
- A query that passes a cursor fails with `InvalidReference` naming
  `page_cursor` when the cursor does not decode, or names another basis
  commit, another listing or another filter.
- A directory has no basis, so its cursor records the commit its first page
  read, and each later page reads the state at that commit. A directory
  cursor that does not decode, that another listing issued, or whose commit
  is past the head fails with `InvalidReference` naming `page_cursor`.
- Each page answers at the query's basis. The service reads an earlier
  basis from the state at that commit, so a later commit moves no page.

`ReconciliationClaimV1 { id, kind:ReconciliationKindV1, basis:ReadBasis, scope, unit, cutoffs, evidence_dependencies, decision_dependencies, accounting_dependencies, dependency_digest, matched_allocations, differences, exclusions, status, reasons:Vec<ClaimReasonV1>, reason }`.
`status` is `Proposed`, `PartiallySupported`, `ConfirmedForScope`, `Disputed`
or `Superseded`. `reasons` lists why a claim is partial: `UnknownOpening`,
`IncompleteInterval`, `IncompatibleBalanceKinds`, `MissingDateMapping`,
`UnexplainedResidual`, or another reason a checkpoint below defines. Storage checks references by role:
`evidence_dependencies` name evidence records, `decision_dependencies` name
decisions, and `accounting_dependencies` name recognitions, legs,
association revisions and accounting segments. `unit` names a declared unit,
and `basis` names the dataset, its unit catalog version and a commit at or
before the claim's own.

The bounded in-process Activity comparison compares caller-selected source
and allocation lines by exact observation/facet identity, scope, selected
civil date, unit and normalized signed amount. Offsetting omissions cannot
net out; same-amount rows with distinct identities cannot substitute.
Split/repeated identities touching scope are unsupported (callers
must supply all sibling rows, including those outside scope). An empty
difference list proves neither account-period completeness nor retained
allocation eligibility; this is not claim confirmation or service dispatch.

### CUR-017 activity coverage checkpoint

`ReconciliationEngine::evaluate(state,&request)->Result<ReconciliationClaimV1,EngineError>`
evaluates `Activity` requests, and `Balance`, `Holdings` and `Relationship`
requests as the checkpoints below describe. It refuses a request whose
`basis.through_commit` is not the state's commit, or an Activity or Balance
request whose accounting index lags the state, with `StaleBasis`. An Activity request names exactly one account and a
`cutoffs` interval with both a start and an end. Each `evidence` ID names an
import receipt or an observation version. Evaluation refuses a named
observation version that has a later explicit revision with `StaleBasis`.
Each exclusion names a named observation or a live recognized leg.

The source lines are the movement facets of the named observations. A line's
one reported date is its facet's temporal value, and the comparison uses it
under either date basis. The recognized legs are the legs of every Activity
recognition that the accounting index has not reversed. Exclusions remove the
named lines, their allocations and the named legs from the comparison. The
engine reads the live legs on the account and those that allocate a named
observation, never the whole ledger. It compares the lines with the
allocations of those legs and of every live leg that allocates the same
observation as one of them, through `compare_activity_allocations`. A line
allocated twice, on any account, reports `RepeatedIdentity`, and offsetting
omissions never net out.

The claim is `Proposed` only when it has no reasons. Otherwise it is
`PartiallySupported`. `ClaimReasonV1` reasons are:

- `IncompleteInterval`: no named receipt reports `Complete` coverage of the
  whole interval by the request's date basis, or a later receipt contradicts
  the one the claim uses. When several named receipts report it, the claim
  uses the one committed last. A receipt contradicts it when it comes from the
  same source (an equal `SourceIdentityV1`), was committed after it, and
  reports coverage by the request's date basis that overlaps the interval and
  is not `Complete`. Commit order decides, not a receipt's received time.
- `UnknownOpening` or `UnknownClosing`: the statement reports no single
  balance at the end of the day before the interval, or at the end of its last
  day. The opening is also unknown when the interval starts on or before the
  cutoff of the account's active opening anchor (C08): that history is
  missing from the journal, and the anchor's own evidence cannot corroborate
  it. Such a claim names the anchor's segment in `accounting_dependencies`.
  An interval that starts after the cutoff keeps its earlier result, even
  when its opening is the anchor's evidence.
- `UnexplainedResidual`: the opening plus the source lines in the interval,
  excluded lines included, is not the closing. The balances are in the
  source's convention and the lines in journal sign, so the comparison
  converts the balances to journal sign by the account's normal sign.
  `differences` holds the closing minus that sum, converted back to the
  source's convention.
- `MissingDateMapping`: a named line or balance, or a live leg on the account,
  has no civil date by the request's basis. It leaves the comparison.
- `MissingAllocation`, `UnexpectedAllocation`, `RepeatedIdentity` and
  `DifferentTerms` each name one `EvidenceLineV1 { observation, facet }`.
  They serialize as `{"MissingAllocation":{...}}`.
- `UnsupportedLeg` names a live leg on the account, with a civil date inside
  the interval, that allocates no source line, such as a leg an association
  admitted. Excluding the leg removes the reason. It serializes as
  `{"UnsupportedLeg":"<leg id>"}`; the reasons without a payload stay plain
  strings.

The claim records the request's basis, account, `cutoffs`, sorted
evidence and exclusions, and the account's unit.
`matched_allocations` lists every compared line in the interval that matched,
with its source amount. `accounting_dependencies` names each live leg the
claim compared: a leg on the account inside the interval or without a civil
date, or one that allocates a named observation. It names no recognition, so
an identity-only correction, which replaces a recognition and keeps its legs,
does not invalidate the claim under the CUR-016 rules.
`decision_dependencies` is empty. The claim ID is a version 8 UUID derived
from the request's kind, accounts, `cutoffs`, sorted evidence and exclusions,
and basis, so the same request at the same basis gives the same claim and
replay can derive the ID again from the claim.

`dependency_digest` is a SHA-256 over the account and interval, each named observation with its latest explicit revision, each
compared leg by its stable leg ID with its account, unit, effective date,
posting date, normalized amount and evidence allocations, the account's
current catalog terms except its display name, and the receipt coverage the
claim used. When a later receipt contradicts that coverage, the digest also
covers each contradicting receipt's ID and its overlapping coverage entries;
a later receipt that reports the interval complete changes no input.
Recognition and posting IDs are not inputs, so an identity-only correction
keeps the digest. Neither organization records nor the display name enter
the digest. When an anchor makes the opening unknown, the digest also covers
the anchor's segment and opening terms.

### CUR-017 balance agreement checkpoint

A `Balance` request names exactly one account and a `cutoffs` scope with no
start and an end, the boundary. Its `evidence` names import receipts and
observation versions that report exactly one balance facet and no movement
facet, and it has no exclusions. The journal balance is the opening amount of
the account's active anchor, converted to journal sign by the account's normal
sign, plus every live recognized leg on the account whose effective date is
after the anchor's cutoff and whose date by the request's basis is on or
before the boundary. It counts as `Posted`. By the `Effective` basis it adds
the legs the position query's anchored balance adds (C09). The claim is
`Proposed` only when the source balance equals the journal balance exactly;
there is no quantization. Its reasons are:

- `UnknownOpening`: the account has no active anchor, or the boundary is
  before the anchor's cutoff.
- `CircularAnchor`: the source balance is the balance evidence the anchor's
  opening adopted, or a later revision of that facet. It cannot corroborate
  the anchor, even at the anchor's boundary.
- `IncompatibleBoundary`: the source balance's as-of date is not the
  boundary. `MissingDateMapping`: the balance or a live leg on the account has
  no civil date.
- `IncompatibleBalanceKinds`: the source balance is `Available`,
  `Statement`, `Payoff` or `AccruedInterest`. `UnknownBalanceKind`: it is
  `Unknown`.
- `IncompatibleUnits`: the source balance is not in the account's unit.
- `UnexplainedResidual`: the balances compare and differ. `differences` holds
  the source balance minus the journal balance, in the source's convention:
  the source balance converted to journal sign by the account's normal sign,
  minus the journal balance, converted back. For a liability, a positive
  difference means the source reports more owed than the journal.

Only a balance with no reason, or with `CircularAnchor` alone, is compared.
A balance that compares equal is listed in `matched_allocations`. A
difference stays visible; no entry or adjustment is proposed, and `record`
returns `AccountingIntent::NoEffect`. The claim records the account's unit,
no exclusions, and in `accounting_dependencies`:

- the segment of the account's active anchor;
- each live leg on the account whose effective date is after the anchor's
  cutoff and whose date by the request's basis is on or before the boundary,
  the legs the journal balance adds;
- each live leg on the account with no civil date by the request's basis;
  and
- each live leg that allocates the named observation.

When the account has no active anchor, or its cutoff is after the boundary,
it records only the last two groups. Its digest covers the same inputs as an
Activity digest, with that anchor and no coverage, under its own domain tag.
`applicability` reads the same legs and rechecks it the same way.

Applicability adds `InvalidationReasonV1::Anchor`: the anchor that decides the
claim changed, such as an opening adopted after an Activity claim whose
interval now starts before it.

### CUR-017 holdings agreement checkpoint

```text
compare_holdings(source:&[HoldingPositionV1],journal:&[HoldingPositionV1])->Result<Vec<HoldingDifferenceV1>,EngineError>
HoldingPositionV1 { quantity:Quantity, basis:u32, boundary:Date }
HoldingDifferenceV1 = Quantity(QuantityMismatchV1) | IncompatibleBasis(UnitId) | IncompatibleBoundary(UnitId)
QuantityMismatchV1 { source:Quantity, journal:Quantity }
```

`currents_domain::holdings::compare_holdings` is a pure comparison. A
position states a quantity in its security's unit, under the security's
quantity basis (CUR-021) on one day, at the end of that day; it has no price,
so equal market value never makes positions agree. Each side names a security
at most once, or the comparison refuses with `InvalidReference`. Per
security, in unit order, it reports `IncompatibleBasis` and
`IncompatibleBoundary` when the sides differ in basis or boundary, and then
compares no quantity. Otherwise it reports `Quantity` with both quantities,
normalized, when they differ. A security on one side only compares with a
zero quantity. An empty list is agreement.

A `Holdings` request names the quantity account of one position (CUR-021) and
a `cutoffs` scope by `Effective` date with no start and an end, the boundary.
Another account or date basis is refused with `InvalidReference`. Its
`evidence` names import receipts and current observation versions whose
facets are all `Holding` facets with a known quantity and a civil date, at
least one in all, and it has no exclusions. A facet of unknown quantity is
refused as incomplete.

Each holding facet dated at the boundary is a source position: its quantity,
in a security's unit, under that security's basis there. The journal position
is what `InvestmentEngine::holdings` reads for the position through the
boundary: its quantity there, under the basis there. The claim compares them
with `compare_holdings`. A security the source lists and the position does not
hold compares with zero. The position's security is compared only when a
holding lists it, because an omission asserts nothing. The claim compares
nothing when no holding is dated at the boundary. It is `Proposed` only when
it has no reasons. Otherwise it is `PartiallySupported`:

- `QuantityMismatch` names one security's source and journal quantities,
  both in its unit. `differences` lists the source minus the journal for
  each, in unit order. It serializes as
  `{"QuantityMismatch":{"source":...,"journal":...}}`.
- `IncompatibleBoundary`: a named holding's date is not the boundary, so it is
  not compared.
- `UnknownOpening`: the quantity account has no live opening with its cutoff
  by the boundary, so the journal quantity is unknown, as in the household
  aggregate (C09). The claim compares nothing.
- `JournalQuantityUnavailable`: a trade of the position by the boundary has
  no known quantity, or an unsupported corporate action on its security is in
  effect by then. The journal quantity is unknown, as in the household
  aggregate, and the claim compares nothing.

`matched_allocations` lists each compared holding whose security agreed, with
its source quantity. `accounting_dependencies` names each live recognition
that posts the quantity account by the boundary, the recognition of each trade
by then whose quantity is missing, and each unsupported corporate action on
the security in effect by then. The claim records the account's unit. Its digest covers the named observations with their latest
revisions, the account and boundary, the account's catalog terms and those
records, under its own domain tag; no anchor enters it. `applicability`
rechecks it the same way.

### CUR-017 relationship settlement checkpoint

A `Relationship` request names no account, a `cutoffs` scope with neither a
start nor an end, and no exclusions. Its one `evidence` ID names a revision
of a `Transfer` or `Payroll` association; another kind is refused with
`InvalidReference`. The claim evaluates the association family's current
revision and says nothing about the rest of any account. It is `Proposed`
only when it has no reasons. Otherwise it is `PartiallySupported`:

- `UnexplainedResidual`: the revision records a nonzero residual.
  `differences` lists each nonzero residual.
- `UnsupportedLeg`: the revision's evidenced allocations do not support one
  of its legs in full, in the leg's unit. Additive allocations must sum to
  the leg's amount; a corroborating allocation supports the leg when it
  equals that amount. `differences` lists the leg's amount minus its
  support, after the residuals.

The claim names the current revision as its only `accounting_dependencies`
entry and names no evidence, accounts or matched allocations. Its unit is
the unit of the revision's first leg.
Replay evaluates the request that names the revision the claim compared.
Its dependency digest covers the association's identity and the revision, under its own domain tag. A later revision of the
association makes `applicability` report `Relationship`. `lifecycle`
supersedes a Relationship claim only with a newer claim on the same
association.

### CUR-017 claim lifecycle checkpoint

```text
ReconciliationEngine::record(state,&request)->Result<DecisionPlan,EngineError>
ReconciliationEngine::confirm(state,claim:ClaimId,digest:Digest)->Result<DecisionPlan,EngineError>
ReconciliationEngine::dispute(state,claim:ClaimId,digest:Digest,reason:&str)->Result<DecisionPlan,EngineError>
ReconciliationEngine::lifecycle(state,claim:ClaimId)->Result<ReconciliationStatus,EngineError>
```

`record` evaluates the request and returns a plan with the one claim, no
invalidations and `AccountingIntent::NoEffect`. Its commit holds one
`Reconciliation` decision.

An owner confirms or disputes a claim with a
`ReconciliationDispositionV1 { id, claim, dependency_digest, disposition, reason }`
record, where `disposition` is `ConfirmedForScope` or `Disputed`. The plan
holds only that record, with no invalidations and no accounting effect. Its
ID derives from the claim and the disposition, so a claim takes at most one.
Storage checks that `claim` names a `ReconciliationClaim`. The claim record
itself is never rewritten.

- `confirm` refuses with `InvalidReference` unless the claim's lifecycle
  status is `Proposed`. It refuses with `StaleBasis` unless `digest` equals
  the claim's recorded digest and the claim's applicability at `state` is
  `Current`.
- `dispute` accepts a `Proposed` or `PartiallySupported` claim with a
  nonblank reason, and refuses with `StaleBasis` unless `digest` equals the
  claim's recorded digest. It does not recompute the digest.
- `lifecycle` reports `Superseded` once the state holds a newer claim with the
  same kind, accounts, unit and `cutoffs`. A claim's commit follows its basis
  commit, so the newer claim has the later `basis.through_commit`. Otherwise it
  reports `ConfirmedForScope` or `Disputed` once the state holds the claim's
  disposition, and the claim's own recorded status before either. Each status
  holds from the commit that records the deciding record, so replay through an
  earlier commit reports the earlier status.

`DomainState::claim_status` reports the record's own status, and
`DomainState::claim_invalidated` keeps its CUR-016 meaning.

### CUR-017 claim applicability checkpoint

```text
ReconciliationEngine::applicability(state,claim:ClaimId)->Result<ClaimApplicabilityV1,EngineError>
ClaimApplicabilityV1 = Current | Invalidated(Vec<InvalidationReasonV1>)
InvalidationReasonV1 = ScopeActivity | EvidenceRevision | AccountMapping | Coverage | Anchor | Relationship | RetiredDependency
```

A claim stops applying from the first commit that changes an input in its
scope. `applicability` reports `Invalidated` when the dependency digest
computed at `state` differs from the claim's recorded digest, or when
`DomainState::claim_invalidated` reports true. Each reason names an input:

- `ScopeActivity`: the live legs in the claim's scope differ from the legs it
  names, such as a newly recognized backdated line on the account inside the
  interval. For a Holdings claim, the recognitions and corporate actions its
  journal quantity reads differ from the ones it names, such as a later buy
  by the boundary.
- `EvidenceRevision`: a named observation has a later explicit revision.
  Evaluation refuses a revised observation, so the revision came after the
  claim.
- `Coverage`: whether the interval is complete differs from the claim's own
  `IncompleteInterval` reason, or a receipt that contradicts the coverage the
  claim used was committed after the claim's basis commit. A later import from
  the same source that reports part of the interval `Partial` is one. A
  receipt from another connection, by the other date basis, or outside the
  interval leaves the claim `Current`. Balance claims use no coverage.
- `Anchor`: the active anchor that decides the claim differs from the segment
  the claim names (balance agreement checkpoint).
- `AccountMapping`: the account's catalog terms, other than its display name,
  changed. A named receipt never changes, so when the interval's completeness
  and its contradicting receipts are unchanged, a digest difference left after comparing the legs, anchor and
  named versions is in the catalog.
- `Relationship`: the association a Relationship claim compared has a later
  revision. Activity, Balance and Holdings claims compare no relationship.
- `RetiredDependency`: a segment replacement or correction listed the claim
  in its invalidations under the CUR-016 rules.

Activity outside the claim's accounts or dates, an organization record and a
display name change leave the claim `Current`. Neither the claim record nor
its disposition changes, and the history through an earlier commit reports
the claim's applicability at that commit. `applicability` refuses an Activity
or Balance claim whose accounting index lags the state with `StaleBasis`.

### CUR-017 claim read

```text
ClaimQueryV1 { basis:ReadBasis, claim:ClaimId }
ClaimReadV1 { claim:ReconciliationClaimV1, status:ReconciliationStatus, applicability:ClaimApplicabilityV1, disposition:Option<ReconciliationDispositionV1> }
ReconciliationEngine::read(state,basis:&ReadBasis,claim:ClaimId)->Result<ClaimReadV1,EngineError>
QueryV1::QueryClaim(ClaimQueryV1) -> QueryOutputV1::Claim(ClaimReadV1)
```

`read` answers the claim record, its `lifecycle` status, its `applicability`
and the claim's disposition at `state`, if the state holds one.
`claim.dependency_digest` is the digest that `ConfirmReconciliation` and
`DisputeReconciliation` name. `read` refuses a basis that does not name the
state's commit with `StaleBasis`, and an ID that names no claim with
`InvalidReference` on `claim`.

The service's `DomainPlanner` answers `QueryClaim` with `read`. `Service::query`
answers an earlier basis from the state at that commit, so an old claim reads
with the status, applicability and disposition it had there. A client finds
claim IDs in a command's effects, in a position's discrepancies and in the
claims query's pages (C09).

### CUR-017 command routes

```text
OperationV1::EvaluateReconciliation(ReconciliationRequestV1)
OperationV1::ConfirmReconciliation(ConfirmReconciliationV1 { claim:ClaimId, digest:Digest })
OperationV1::DisputeReconciliation(DisputeReconciliationV1 { claim:ClaimId, digest:Digest, reason:String })
```

An owner records, confirms and disputes a reconciliation claim through the C03
service with these three tags. Each tag keeps the service's authorization,
preview, approval, retry and stale-head rules. The service's `DomainPlanner`
plans at the verified prefix:

- `EvaluateReconciliation(request)` with `ReconciliationEngine::record(state,request)`;
- `ConfirmReconciliation(c)` with `ReconciliationEngine::confirm(state,c.claim,c.digest)`;
- `DisputeReconciliation(d)` with `ReconciliationEngine::dispute(state,d.claim,d.digest,&d.reason)`.

Each commits one `Reconciliation` decision with a null policy, under the C06
rule for claim commits. An engine refusal returns no preview.

A claim, confirmation or dispute posts nothing, so its approval scope names
accounts instead of postings. A claim names each account in its `scope`. A
Relationship claim's scope is empty, so it names the account of each leg of
the association revision its `accounting_dependencies` list. A confirmation
or dispute names the accounts of the claim it decides.

Golden vectors for the three tags are in
`fixtures/contracts/v1/specified-commands.json` and `operations.json`, with
their command digests recorded in the CUR-017 contract test. The native and
CLI clients (#47, #48) send these bytes; this route adds no transport.

### CUR-018 dataset policy revisions

```text
DatasetPolicyRevisionV1 { id, policy_id, version, prior_version:Option<u32>, effective_scope:DateScope, ownership_perimeter, source_priority, freshness_thresholds, reporting_currency }
PolicyEngine::set(state:&DomainState,request:&SetDatasetPolicyV1)->Result<DecisionPlan,EngineError>
PolicyEngine::governing(state:&DomainState,day:Date)->Result<GoverningPolicyV1,EngineError>
PolicyEngine::affected(state:&DomainState,trail:&AuditTrail,revision:&DatasetPolicyRevisionV1,basis:&ReadBasis)->Result<Vec<ComponentId>,EngineError>
GoverningPolicyV1 { ownership_perimeter, source_priority, freshness_thresholds, reporting_currency }
PolicySettingV1<T> = NotSet | Set { version, value:SourceValue<T> }
```

An owner's `SetDatasetPolicyV1` becomes a new immutable
`DatasetPolicyRevisionV1`. Each revision field is the request's
`Option<PolicyChangeV1<T>>` unchanged: null when the revision does not set
the field, and otherwise the value exactly as stated, `Unknown` included.
`version` is the family's latest revision version plus one, starting at 1,
and `prior_version` is that latest version. The ID is a version 8 UUID
derived from `policy_id` and `version`, so one family version names one
record. The plan holds the one revision, no invalidations and
`AccountingIntent::NoEffect`. Its commit holds one `Policy` decision.

`set` refuses, with no plan:

- a `policy_id` that is not a `DatasetPolicy` identity, or a second family
  when another family already has revisions; a dataset has one revision
  family;
- a `prior_version` other than the family's latest revision version (`None`
  for the first revision);
- an effective scope whose basis is not `Effective`, or whose start is after
  its end;
- a request that changes no field;
- a change whose `basis` names another dataset or a commit after the state's;
- a known ownership perimeter that names an account no component declares,
  names one account twice, or holds a share below zero or above one;
- a known source priority that names a connection no import receipt or
  account alias uses, or names one connection twice;
- a known freshness threshold list that names one source twice, holds a
  threshold of zero seconds, or names a `Connection` that is not such a
  connection or a `Component` that is not a declared external asset or
  liability component (ruling G3 on #33); and
- a known reporting currency that is not a declared `Currency` unit.

`governing` gives, for each field, the value of the highest-version revision
whose effective scope contains `day` (both ends inclusive, an open end
unbounded) and which sets that field, with that revision's version. When no
such revision exists the field is `NotSet`. It never falls back to the
latest revision outside its dates. Replay through an earlier commit reads only the
revisions committed by then.

Replay re-admits a revision only when `PolicyEngine::set` at the prior state
yields the same record, so a stale prior version, a second revision on the
same prior version and a share above one are refused. Storage checks that
`policy_id` names a `DatasetPolicy` record.

`affected` takes a revision `set` planned and lists, in ID order, each
component whose position response at `basis` changes once that revision
applies (ruling G8 on #27). It first compares the policy that governs the
basis's requested date with and without the revision. When the two are
equal, no component changes and it runs no query; a revision whose
effective dates exclude the requested date is one such case. Otherwise it
answers each component's position alone, as `PositionEngine::query` does,
once under each policy, and reads pending adoptions from `trail` instead of
auditing every adoption. It refuses what the query refuses, such as a basis
that names another commit.

The service's `DomainPlanner` dispatches `SetDatasetPolicy` to
`PolicyEngine::set` once, then calls `affected` with the planned revision
and the service's trail. Its preview's effects list the
revision ID and the accounts of the components `affected` gives at each
distinct basis the request's changes adopt. The approval scope covers those
accounts as a `Policy` decision. The plan lists no invalidations: positions
are computed, never stored, and reconciliation claims read no policy field
(the CUR-017 claim applicability checkpoint). The command keeps the
service's authorization, approval, retry and stale-head rules.

### CUR-018 position selection checkpoint

```text
PositionEngine::query(state:&DomainState,basis:&ReadBasis,scope:&AccountScope)->Result<PositionResponseV1,EngineError>
PositionAssertionV1 { id, component, amount, kind:BalanceKindV1, as_of, source }
ManualAssertionV1 { id, component, amount:Amount, as_of:TemporalValue, method, ownership_share:SourceValue<Fraction> }
UnlistedEvidenceV1 { component, assertions:u32, manual_assertions:u32, ownership_effects:u32 }
MovementSummaryV1 { account, component, count:u32, net_movement:SourceValue<Amount> }
MissingInputV1 = ambiguous_alias | incompatible_balance_kind | unknown_balance_kind | incompatible_unit | unknown_as_of | unknown_amount | conflict | manual_conflict | unknown_opening | missing_date_mapping | unresolved_loan_payment | incomplete_coverage
```

Each value of a code enum such as `MissingInputV1` serializes as its
snake-case code, and a sorted list orders the codes alphabetically.

The query reports, for each component in scope, the balance it selects and
the evidence that decides or blocks that selection, the count and net
movement of the journal's known movements, and the anchored balance of an
account with an anchor. Its size does not grow with a component's history of
balances and manual observations. It reads the state and writes nothing.

It refuses with `StaleBasis` a basis whose `through_commit` is not the
state's commit, and a state whose accounting index lags it. It refuses with
`InvalidReference` a basis whose effective scope has no end or another date
basis, a scope that names no component or account or more than 256 entries,
and an unknown component or account. A named account stands for its
component, and each component appears once. The requested date is
`basis.effective_scope.end`.

A balance facet of an observation version asserts a component's position
when the version is current (no later explicit revision, and not a
tombstone), its source identity equals the source of one of the component's
aliases, and its original IDs contain that alias's original ID. A component's
aliases are those its root and catalog revisions declare. The query reads
each such balance whose boundary does not start after the requested date
ends; a version with several balance facets has one balance for each. Only a
`Posted` balance in the component's unit with a known as-of time, bound to
that component alone, is a candidate. Every other balance it reads stays
evidence and adds its code to `missing_inputs`, whether `assertions` lists
it or not.

`assertions` lists, for each component, the candidates that selection
(below) selects or finds in conflict. It also lists, for each balance kind
other than `Posted`, the component's balances of that kind with a known
as-of that no other balance of that kind with a known as-of is later than;
balances that tie are all listed. So a loan's latest payoff quote, statement
balance and accrued-interest figure stay beside its posted balance. It lists
no other balance: not an older candidate, a candidate that source priority
removes, an older balance of another kind, a `Posted` balance that is not a
candidate, or a balance with an unknown as-of. Each entry holds the
observation version's ID and the balance's kind. A balance appears once,
and entries are in component order, then observation version ID order, then
facet order.

A date-only as-of is an interval and an instant is a point. All date-only
values, the requested date included, read in one unknown timezone between
UTC−12 and UTC+14, so two dates compare as civil dates. Against an instant, a
date spans from its start at UTC+14 to its end at UTC−12. One boundary is
later than another only when it starts after the other ends.

Selection keeps the candidates no other candidate is later than. When they
share one identical boundary, the governing `source_priority` for the
requested date (`PolicyEngine::governing`) keeps only the candidates from the
highest-ranked connection among them. A priority that is `NotSet`, `Unknown`
or names none of them decides nothing. Overlapping boundaries that are not
identical ignore priority. The remaining candidates are all selected when
their amounts are equal; otherwise they are a conflict and none is
selected. Receipt and commit order never decide.

An owner's manual observation (C11) is the next tier (technical design
section 6). An observation is current when no later observation names it as
its prior. A component with at least one source candidate keeps its source
selection or conflict, and its observations decide nothing. For a component
with none, the current observations with the latest as-of date on or before
the requested date are all selected when their amounts are equal. When they
differ, none is selected and `missing_inputs` lists `manual_conflict`.
`manual_assertions` lists those observations, selected or in conflict, and
no observation of a component with a source candidate. Each entry holds the
observation's ID, component, amount, as-of date, method and stated share, in
component order and then ID order. The anchored balance decides only a
component with no candidate and no current observation on or before the
requested date. A manual observation is never rolled forward and never
refreshes itself.

`unlisted` holds one entry for each component in scope, in component order,
zeros included. Its `assertions` counts each balance the component's aliases
bind that has a known amount, whose as-of is unknown or does not start after
the requested date ends, and that `assertions` does not list; a version with
several balance facets counts each. Its `manual_assertions` counts each
current observation of the component dated on or before the requested date
that `manual_assertions` does not list. Its `ownership_effects` counts each
pair the component sends that the query forms and `ownership_effects` does
not list, other than a pair whose legs are both excluded. A count past
`u32::MAX`
refuses with `PrecisionOrOverflow`. The history query lists what these
entries count a page at a time.

`selected_basis` lists the selected observation version IDs and manual
observation IDs in ID order.

`movements` holds one entry for each component in scope, in component order.
Its `count` is the number of live Activity legs on the component's account
dated on or before the requested date by their effective date and, when the
account has an active anchor (C08) whose cutoff is on or before the requested
date, after that cutoff. `net_movement` is their sum in journal sign. A net
movement is a change, never a balance: it starts from the anchor's opening
or, without one, from an unknown opening, never from zero. It is `Unknown`
when a live leg on the account has no civil effective date. The history query lists
the legs a page at a time; `movements` never lists them.

With such an anchor, `anchored_balance` reports, in journal sign, the
anchor's opening converted by the account's normal sign plus the net
movement. It names the opening recognition, the requested date as `through`,
and the segment as its one dependency. Its amount is `Unknown` when the net
movement is. A source balance is never rolled forward by later movements.

`missing_inputs:Vec<MissingInputV1>` lists each code that applies once,
sorted:

- `ambiguous_alias`: a balance's aliases bind two or more components.
- `incompatible_balance_kind`: a balance is `Available`, `Statement`,
  `Payoff` or `AccruedInterest`.
- `unknown_balance_kind`: a balance is `Unknown`.
- `incompatible_unit`: a balance is not in the component's unit.
- `unknown_as_of`: a balance's as-of time is unknown.
- `unknown_amount`: a balance's amount is not known. It is neither listed in
  `assertions` nor counted in `unlisted`.
- `conflict`: the remaining candidates' amounts differ.
- `manual_conflict`: a component has no candidate, and the amounts of its
  latest current manual observations on or before the requested date
  differ.
- `unknown_opening`: the component has no anchor at or before the requested
  date.
- `missing_date_mapping`: a live leg on the component's account has no civil
  effective date. It is not counted, and the net movement and the anchored
  amount are `Unknown`.
- `unresolved_loan_payment`: the component's known anchored balance decides
  its amount, and a loan payment on it whose cash is dated after the anchor's
  cutoff and on or before the requested date, or has no civil date, has an
  unresolved portion that the owner has not resolved (C11).

The incomplete buckets of a history response use the same codes. A
position query never lists `incomplete_coverage`; a history bucket lists it
for an account whose range the sources do not cover.

`aggregate` and `conversions` follow the household aggregate checkpoint
below. `freshness`,
`pending`, `coverage` and `discrepancies` follow the position labels
checkpoint below.

### CUR-018 position labels checkpoint

```text
FreshnessStatus = Fresh | Stale | Unknown | NotAssessed
FreshnessV1 { source:RecordId, status, as_of:TemporalValue, threshold_seconds }
BalanceCoverageV1 { observation:ObservationId, receipt:ReceiptId, entries:Vec<CoverageV1> }
PositionDiscrepancyV1 { component, observation:ObservationId, claim:ClaimId, differences:Vec<Amount>, reasons:Vec<ClaimReasonV1> }
```

The labels describe each component's selection and leave `selected_basis`,
`anchored_balance` and `aggregate` unchanged. A stale assertion stays
selected, and the anchored balance never replaces it.

`freshness` has one entry for each selected balance, in component order.
`source` is the selected observation version's ID and `as_of` is the
balance's as-of value. The governing `freshness_thresholds` for the
requested date (`PolicyEngine::governing`) decide the status:

- `NotAssessed`, with a threshold of 0: the setting is `NotSet`, or its
  known list names no threshold for the balance's connection.
- `Unknown`, with a threshold of 0: the setting is not a known list.
- With a known threshold for the connection, the age is measured from the
  as-of value to `basis.evaluation_instant`. The status is `Fresh` when even
  the oldest instant the as-of can mean is within the threshold, and `Stale`
  when even the newest is beyond it. Otherwise the timezone decides, and the
  status is `Unknown`. An instant as-of has one meaning; a date-only as-of
  spans from its start at UTC+14 to its end at UTC−12 (ruling G3 on #27).

A selected manual observation has one entry too, after its component's
place in component order. `source` is the observation's ID and `as_of` is
its as-of date. Its threshold is the governing entry whose `source` is the
component (ruling G3 on #33), and the rules above decide its status.
The status depends only on the as-of date and `basis.evaluation_instant`,
so reading the position again never refreshes it. A manual observation adds
no `coverage` entry and no discrepancy.

`pending` lists each leg on a component's account of every `Pending`
activity adoption that no expiry and no posted adoption has consumed
(`RecognitionEngine::pending`), when the leg's civil effective date is on or
before the requested date. Each entry names the leg ID and its allocated
observations as evidence. A pending leg is never counted in `movements`, the
anchored balance or a selected amount.

`coverage` holds at most one entry for each selected balance, in component
order and then observation version ID order. The query reads the receipts
from the balance's source committed through the basis's `through_commit`,
and never a receipt committed after it. Of those that report a coverage
entry containing the balance's as-of, the entry names the one committed
last, and among receipts of one commit the one with the higher ID. It names
the balance's observation version, that receipt, and that receipt's
reported entries that contain the as-of, in the receipt's order. An entry
contains the as-of when its start, if any, is on or before the as-of and its
end, if any, is on or after it, whatever the timezone, by the boundary
comparison of the position selection checkpoint. Any date basis counts. A
selected balance with no such receipt has no entry.

`discrepancies` holds an entry for each selected balance whose as-of is a
civil date when the Balance claim `ReconciliationEngine::evaluate` gives for
it reports a difference, in component order and then observation version ID
order. The request names the component's account, that date as the
`cutoffs` end, the selected observation version as its only evidence and the
query's basis. The entry names the component, the observation version, the
claim's ID, and the claim's `differences` and `reasons`. Evaluating that
request gives the whole claim, with its dependencies. A balance whose
observation version has another facet is not evaluated. Without an anchor at
or before the date the claim compares nothing, so it has no entry. The claim
is not recorded, and a discrepancy adjusts neither balance.

### CUR-018 household aggregate checkpoint

```text
AggregateV1 = Exact(Money)
  | KnownSubtotal { known:Money, omitted:Vec<AggregateOmissionV1>, obstructions:Vec<AggregateObstructionV1> }
  | Range { low:Money, high:Money }
  | Indeterminate { components:Vec<AggregateComponentV1>, obstructions:Vec<AggregateObstructionV1> }
AggregateComponentV1 { component, amount:SourceValue<Amount>, evidence:Vec<RecordId> }
AggregateOmissionV1 { component, amount:SourceValue<Amount>, evidence:Vec<RecordId>, reason:OmissionReasonV1 }
OmissionReasonV1 = unknown_ownership | unknown_reporting_currency | unsupported_class | conflict | manual_conflict | unknown_opening | missing_date_mapping | unresolved_loan_payment | unknown_quantity | missing_value | price_basis_mismatch | missing_rate | stale_rate | inexact_conversion | inexact_share | overlap_unresolved
AggregateObstructionV1 = each OmissionReasonV1 code | transfer_membership
ConversionV1 { component, amount:Money, observation:ObservationId, rate:Rate, observed:TemporalValue, status:FreshnessStatus, threshold_seconds, converted:Option<Money> }
HoldingQuantitySourceV1 = Selected | Recognized
HoldingValuationV1 { component, position, quantity:Quantity, source:HoldingQuantitySourceV1, price:Option<ObservationId>, value:Option<Money>, remainder:Option<Money>, reported:Option<Money> }
```

The aggregate counts each in-perimeter component in scope once, at its exact
governing ownership share, in the reporting currency. A missing opening,
quantity, price, rate, ownership or value never counts as zero.

A component's amount is its selected assertion's amount, with the selected
observation version IDs as evidence. Without a source selection it is its
selected manual observation's amount, with the selected observation IDs as
evidence. Without either it is the anchored balance, with the segment as
evidence. Without any of them it is `Unknown`. Every amount is in the source's convention, so a liability's
amount is the positive amount owed (ruling G5 on #27). A selected source
balance and a manual observation already report it that way. The anchored balance is in journal sign
and is converted by the account's normal sign, the same conversion C08
openings and CUR-017 balance agreement use, so a credit-normal liability's
anchored balance is negated.

A component whose account is a position's quantity account is a holding
(ruling G4 on #32). Its amount is a quantity in the security's unit: its
selected balance, as above. Without a selection it is the quantity
`InvestmentEngine::holdings` reports when the account has a live opening
with its cutoff on or before the requested date, with the opening's
recognition as evidence. The quantity account has no anchor (the CUR-021
quantity openings checkpoint in C11), so without that opening the component
keeps `unknown_opening`. That recognized quantity is not known when a trade
by the requested date has a missing quantity side, or when an unsupported
corporate action on the security is in effect by then.

The governing ownership perimeter for the requested date
(`PolicyEngine::governing`) decides each share. When it is `NotSet`, each
component's catalog ownership applies. When it is `Unknown`, every component
is omitted with `unknown_ownership`. When it is known, a component whose
account it does not list is outside the household: it is not listed anywhere
in the aggregate and contributes nothing.

The reporting currency is the governing `reporting_currency`, or the dataset
definition's when that is `NotSet`. An `Unknown` value omits every component
with `unknown_reporting_currency`.

Each in-perimeter component is omitted with the first reason that applies:

- `unknown_ownership`: the governing perimeter is `Unknown`, or the
  component's amount is its selected manual observations' and one of them
  states a share that is not `Known` (ruling G4 on #33). The owner's unknown
  share wins over a known perimeter entry or catalog share.
- `unknown_reporting_currency`: the governing reporting currency is
  `Unknown`.
- `unsupported_class`: the component is not an asset or a liability.
- `conflict`: its candidates conflict, even when it has an anchored balance.
- `manual_conflict`: it has no candidate and its latest manual observations
  conflict, even when it has an anchored balance.
- `unknown_opening`: it has no selection and no anchor at or before the
  requested date.
- `missing_date_mapping`: it has no selection, and its anchored amount is
  `Unknown`.
- `unresolved_loan_payment`: it has no selection, and an unresolved loan
  payment affects its known anchored balance, as `missing_inputs` describes.
- `unknown_quantity`: it is a holding with no selection, and its recognized
  quantity is not known.
- `missing_value`: it is a holding with no price of its security on or
  before the requested date, or its amount is in a security or analytical
  unit and it is no holding. There is no valuation.
- `price_basis_mismatch`: it is a holding, and every price of its security
  on or before the requested date is on another quantity basis.
- `missing_rate`: its amount is in a currency other than the reporting
  currency, and no rate converts that currency to the reporting currency on
  the requested date.
- `stale_rate`: its amount is in another currency, and the rate's freshness
  is `Stale` or `Unknown`.
- `inexact_conversion`: its amount times a fresh or unassessed rate has no
  exact decimal at a scale of 18 or less.
- `inexact_share`: its amount times its share has no exact decimal at a scale
  of 18 or less.

Every other component adds its amount times its share, and a liability
subtracts it. The total is normalized and in the reporting currency.

A holding counts at its value. The aggregate takes the price choice of
`ValuationEngine::value` (the CUR-021 prices and valuation checkpoint in
C11): the latest price of the security on or before the requested date, in
any currency, on the security's quantity basis that day. On one day a price
in the reporting currency wins. The value is the quantity times that price,
rounded half to even to the price currency's exponent. A value in another
currency converts like any other amount, so the rate reasons above apply to
it. An omitted holding keeps its quantity as its amount. A snapshot's
reported market value never counts.

`valuations` lists, in component order, each in-perimeter holding whose
quantity is known, as the reasons above reach it: the component, the
position, the quantity and whether it is the selected balance (`Selected`)
or the recognized quantity (`Recognized`), and `price`, the price
observation that values it, or with no compatible price the latest price on
another basis. `value` is the rounded value in the price's currency and
`remainder` the exact product less that value; both are absent without a
compatible price. `reported` is the market value of the latest snapshot on
or before the requested date that lists the position, in that snapshot's
currency, shown beside the value.

A component whose amount is in another currency is converted with a dated
rate (ruling G3 on #32). The aggregate takes
`FxEngine::rate(state, amount's currency, reporting currency, requested date)`
from the CUR-023 FX rates checkpoint, so a rate observed after the requested
date, a rate for the reverse pair and an exchange's quote never convert. The
rate's freshness follows the position labels checkpoint: its as-of is its
observed day, and its threshold is the governing entry for the connection of
the rate's observation version, measured to `basis.evaluation_instant`. A
`Fresh` or `NotAssessed` rate converts: the amount times the rate is exact,
at the smallest scale no less than the amount's, and that product then takes
the component's share. A `Stale` or `Unknown` rate converts nothing. An
omitted component keeps its amount in its own unit. Overlap rules apply to a
converted amount as to any amount, so a converted part counts and a total
over it can be represented.

`conversions` lists, in component order, each in-perimeter component whose
amount in another currency has a rate, as the reasons above reach it:
the component, its amount in its own unit, the rate's observation version
and rate, the day observed, the rate's freshness status and threshold in
seconds, and `converted`, the product before the share. `converted` is
absent when the rate is stale or unknown or the product is inexact. A
component with no rate is not listed.

A total component that lists overlapping parts (the CUR-018 overlap
declarations checkpoint in C08), such as a brokerage total over its cash and
holdings, counts once with its parts, never twice:

- A total that counts represents its parts in scope. They add nothing and
  are not omitted, even when their amounts disagree with the total.
- A total that does not count is represented by its parts when every part is
  in scope, in the household and counts. The total adds nothing and is not
  omitted.
- Otherwise each part that counts still adds, and the total and every other
  part in scope and in the household are omitted with `overlap_unresolved`
  in place of their own reasons.

A holdings part that is a holding counts at its value, so a total that does
not count is represented by its parts when every part counts. A holdings
part that is no holding counts only through an amount it reports in a
currency. When the governing
perimeter or the reporting currency is `Unknown`, nothing counts, so each
component keeps its own reason. A part whose total is out of scope or outside
the household counts on its own.

Funds that a transfer moves between two counting components count once
(ruling G7 on #27). The aggregate reads the current revision of each
`Transfer` association family and each of its legs on the account of a
component that counts or that its total or parts represent. A leg
with a negative movement sends and one with a positive movement receives.
A leg with a captured `Fee` allocation moves no funds between accounts, so
it neither sends nor receives. The aggregate never adjusts by a receipt on
an omitted component or outside the household, and it never changes the
association or its claims.

A leg's membership in a counted amount is included, excluded or unknown:

- A selected source balance includes the leg when a source line allocated to
  the leg comes from the balance's source and is dated on or before the
  balance's as-of. A line is a movement facet that the leg's own
  `allocations` or the revision's `allocations` name, dated by the facet's
  one reported date, or a captured relationship row that the revision's
  `captured_allocations` name, from the capture's source and dated by the
  row. Admission allocates captured rows to transfer legs, and the bank
  movement lines the owner matched to them (#190).
- It excludes the leg when every such line is dated after the as-of and a
  receipt from that source reports `Complete` coverage by posting date from
  the leg's posting date through the as-of. That coverage counts only when
  the leg has no line or has a line from that source. A line from another
  source, such as a relationship row, never stands for the balance's own
  line, so it cannot show that the balance omits the leg.
- Several selected balances must agree; otherwise the leg is unknown.
- The leg's own dates are journal dates, not the balance source's, so they
  never decide a reported balance's membership.
- The anchored balance includes the legs it adds, which `movements` counts.
  It adds none after the requested date, so it excludes a leg whose
  effective date is after that date.
- A leg whose effective date is at or before the anchor's cutoff is inside
  the opening when the opening's `included_activity` names one of the
  leg's movement-facet lines, compared by fact. It is outside when the
  opening's inclusion set is complete and omits it: a receipt from the
  source of the opening's balance evidence reports `Complete` coverage by
  posting date from the leg's posting date through the cutoff, and that
  coverage counts for the leg by the rule above. Otherwise it is unknown.
- A selected manual observation includes a leg whose effective date is on
  or before the observation's as-of date, and excludes a leg whose
  effective date is after that date. A leg whose effective date does not
  compare with the as-of date is unknown.
- A holding's recognized quantity sums every live posting on its quantity
  account dated on or before the requested date. It excludes a leg whose
  effective date is after that date. It includes a leg effective by that
  date when a live recognition of the leg's transfer family posts the leg.
  Otherwise it is unknown.
- A leg on a component that its total or parts represent is unknown,
  because no counted balance of that component decides it.
- Everything else is unknown. An as-of time alone never proves inclusion,
  and dates compare as in the position selection checkpoint, so an answer
  that depends on the timezone is unknown.

The sending side of a transfer is included when every sending leg is, and
excluded when every one is; otherwise it is unknown. For each receiving
leg, the aggregate adjusts once by the leg's movement:

- The sending side is included and the receiving leg is excluded: the funds
  are in flight to the receiver, so the aggregate adds the amount at the
  receiving component's share.
- The sending side is excluded and the receiving leg is included: both
  balances count the funds, so the aggregate removes the sender's copy at
  the sending components' share. Sending components at different shares
  leave that amount unknown.
- The two agree: no adjustment.

When a sending leg is on a component that does not count, such as one out
of scope, the counted part of each receipt is not known, so any adjustment
the transfer needs is unknown.

A receiving leg whose funds one counted amount holds on both sides, such as
a move from a brokerage's cash part to its holdings part while the total
counts, adjusts nothing. Each receiving leg adjusts only its own amount, so
partial receipts each count once. Neither assertion nor any anchored
balance is rewritten. When either side is unknown, the aggregate takes the
least and the most total over the memberships the known sides allow. An
amount that matters is not known when the receiving leg or a sending leg is in
a unit other than the reporting currency, even when that component's balance
converts (ruling G8 on #32), or when its movement times the share has no exact
decimal.

- `Exact(total)`: no in-perimeter component is omitted, and every transfer
  adjustment is known. A scope the known perimeter leaves wholly outside the
  household gives `Exact` zero.
- `KnownSubtotal`: some components are omitted, at least one counts, and
  every transfer adjustment is known. `known` is the total of those that
  count with the adjustments, and `omitted` lists each omitted component in
  component order with its amount in its own unit, its evidence and its
  reason. A known subtotal is not complete net worth.
- `Range { low, high }`: no component is omitted, and the transfer
  memberships allow totals from `low` to `high`, both normalized.
- `Indeterminate`: every in-perimeter component is omitted, the reporting
  currency is `Unknown`, a transfer amount that matters is not known, or the
  transfer memberships allow several totals while a component is omitted.
  `components` lists each in-perimeter component in component order with its
  amount in its own unit and its evidence.

`obstructions` lists each omission reason once, sorted, with
`transfer_membership` when a transfer leaves the total without one amount
or range.

```text
OwnershipEffectV1 { association, sending, receiving, amount:Amount, sending_share:Fraction, receiving_share:Fraction, household_change:SourceValue<Amount> }
```

`PositionResponseV1` ends with `ownership_effects:Vec<OwnershipEffectV1>`
and then `valuations:Vec<HoldingValuationV1>`. The first names each transfer
that moves funds across the household boundary
(ruling G5 on #33). The entries describe the total and never change it, and
association records stay unchanged.

The query reads the current revision of each `Transfer` association family,
in revision ID order. It pairs each sending leg with each receiving leg, as
the transfer rules above define them, when both legs are on components that
count or that their total represents, those components hold the funds in
different counted amounts, and their governing shares differ. A pair adds
one entry only when one leg is included and the other excluded, because then
the funds are in flight near the requested date. A pair with an unknown leg,
or with both legs included, adds no entry, and the sending component's
`unlisted` entry counts it. A pair whose legs are both excluded adds
neither, because no counted amount holds the transfer yet. An entry holds:

- `association`: the current revision's ID;
- `sending` and `receiving`: the two legs' components;
- `amount`: the receiving leg's movement when the transfer has one sending
  leg, otherwise the sending leg's outflow when it has one receiving leg,
  normalized. Fee legs never count. A transfer with several sending and
  several receiving legs lists no entry, because pairing its legs would
  need owned-share allocations;
- `sending_share` and `receiving_share`: the governing shares; and
- `household_change`: the receiving share times the amount less the sending
  share times the amount, normalized. It is `Unknown` when the amount or
  either leg is not in the reporting currency, even when a converted
  component holds the leg (ruling G8 on #32), or either product has no exact
  decimal at a scale of 18 or less.

A transfer between components at equal shares adds no entry and no count,
and without a reporting currency or a known perimeter nothing counts, so the
list is empty and every count is zero.

### CUR-018 position explanation checkpoint

```text
PositionEngine::explain(state:&DomainState,basis:&ReadBasis,component:ComponentId)->Result<ExplanationV1,EngineError>
ExplanationEdgeV1 { from:RecordId, to:RecordId, relationship:ExplanationRelationshipV1 }
ExplanationRelationshipV1 = selected | conflicts_with | anchors | governs | labels | converts
```

An explanation names the inputs behind one component's position at one
basis. It reads the state with the position query's rules and refuses what
the query refuses: `StaleBasis` for a basis whose `through_commit` is not the
state's commit or a state whose accounting index lags it, and
`InvalidReference` for an unknown component or an effective scope with no
end or another date basis. It never answers from another commit.

A position page is one scoped query of at most 256 components, and every
page names the caller's basis (ruling G10 on #27). Each component's
assertions, unlisted assertion and manual observation counts, selection,
labels, coverage, discrepancies, anchored balance, movements and pending
legs are the same whether it is queried alone or with others at the same
basis, and its explanation names the same selection and labels. Its
unlisted ownership effects count only pairs whose other component the query
also names. There is no position cursor. A commit between two pages leaves
the later page at their basis.

`basis` is the caller's basis and `roots` is the component. `nodes` lists,
in ID order:

- `Evidence`: each observation version with a selected or conflicting
  candidate balance for the component (the position selection checkpoint),
  and each selected manual observation.
- `Decision`: the anchor's segment and opening recognition, when the
  component's account has an active anchor whose cutoff is on or before the
  requested date.
- `Evidence`: the observation version of each rate the position query's
  `conversions` lists for the component.
- `Policy`: the governing dataset policy revision that sets the source
  priority, ownership perimeter or reporting currency for the requested
  date, and the one that sets the freshness thresholds when a balance or a
  manual observation is selected.

`edges` lists, in (from, to, relationship code) order:

- `selected`: the component to each selected observation version or manual
  observation.
- `conflicts_with`: between two candidates that conflict with different
  amounts, from the lower observation version ID to the higher.
- `anchors`: the segment to the component, and the opening recognition to
  the segment.
- `governs`: a source priority, ownership perimeter or reporting currency
  revision to the component.
- `labels`: the freshness thresholds revision to each selected observation
  version or manual observation.
- `converts`: a rate's observation version to the component, when the rate
  converts its amount.

A node summary names the node's role and a date: a balance's as-of date (an
instant's UTC date), the anchor's cutoff, a rate's observed day, or a
revision's first effective date. A manual observation's summary names its as-of date. It never repeats
an observation's sanitized representation, a source's original text or a
manual observation's method.

The service's `DomainPlanner` answers `QueryPosition` and `Explain` through
`PositionEngine`. `QueryPosition`
reads the accounts and components the query names; `Explain` reads the one
component it names. `Service::query` answers a basis at or before its head
and refuses a later one with `StaleBasis`. For an earlier basis it gives the
planner `DomainState::at` that commit, so the engines read the state as it
was there, and the trail `AuditTrail::at` gives for that commit, so they read
its pending adoptions without the full audit. After a correction revision
`AuditTrail::at` gives no trail, and the planner gets the head's trail, which
does not describe that state, so the engines run their full audits. The response's `processed_head` is the service's head, so an
earlier basis marks the answer as historical.

The planner answers the six investment reads (C03) the same way, each from
its C11 engine at the basis's commit:

```text
QueryV1::QueryValuation(ValuationQueryV1) -> QueryOutputV1::Valuation(AccountValuationV1)
QueryV1::QueryAllocation(ValuationQueryV1) -> QueryOutputV1::Allocation(AllocationV1)
QueryV1::QueryAccountHistory(AccountHistoryQueryV1) -> QueryOutputV1::ReportedValues(Vec<ReportedValueV1>)
QueryV1::QueryPositionHistory(PositionHistoryQueryV1) -> QueryOutputV1::ReportedValues(Vec<ReportedValueV1>)
QueryV1::QueryLots(LotsQueryV1) -> QueryOutputV1::Lots(Vec<LotV1>)
QueryV1::QueryUnrealized(UnrealizedQueryV1) -> QueryOutputV1::Unrealized(UnrealizedV1)
```

`QueryValuation` answers `ValuationEngine::value` and `QueryAllocation`
answers `ValuationEngine::allocation` of that valuation.
`QueryAccountHistory` and `QueryPositionHistory` answer
`ValuationEngine::account_history` and `position_history`, `QueryLots`
answers `BasisEngine::lots`, and `QueryUnrealized` answers
`BasisEngine::unrealized`. Each payload holds the engine's arguments under
the engine's names. An engine refusal returns the engine's error. Golden
vectors for the six reads are in `fixtures/contracts/v1/queries.json`, and
one output of each in `query-outputs.json`.

### CUR-020 reports

`QueryReport` answers `ReportResponseV1` in `QueryOutputV1::Report`, which
`ReportEngine::query` gives. It sums spending and income by party or by
category, or cash flow by account, for a date range, in one total or month
by month. A report writes no record.

`ReportRequestV1 { kind:ReportKindV1, accounts:Vec<AccountId>, dates:DateScope,
refunds:RefundDatingV1, page_cursor:Option<String> }` names the report.
`ReportKindV1` is `SpendingByParty`, `SpendingByCategory`,
`CashFlowByAccount` or `MonthlyTrend(ReportGroupingV1)`, where
`ReportGroupingV1` is `Party`, `Category` or `Account`. An empty `accounts`
names every account in the catalog. The query fails with `InvalidReference`
naming `dates` when `dates` lacks either bound, and naming `accounts` and the
account's UUID when an account is not in the catalog. The query's `basis` is
the `ReadBasis` it reads at; `dates.basis` says whether the range reads
effective or posting dates.

A report reads the live legs on its accounts, as the history register selects
them. Party and category reports, including party and category trends, leave
out every moving leg of a current `Transfer` family, the legs `moving_legs`
gives; a transfer's fee leg stays in. Cash flow and account trends read every
live leg on their accounts, transfers included. A leg counts when its civil
date on `dates.basis` falls between `dates.start` and `dates.end`, both
inclusive. A leg with no civil date on that basis counts in `unknown_date`,
grouped the same way, whatever its date.

`RefundDatingV1` is `ActualDate` or `Restated`. With `ActualDate`, a refund
leg counts at its own date in its own group. With `Restated`, each refund leg
that `refunds::linked` maps to its purchase leg counts at the purchase's date
and in the purchase's group instead, and adds to `legs` only in the row it
moves to. A purchase in the `Unknown` or `Unresolved` group takes its refund
there, and a purchase with no civil date takes it to `unknown_date`. When the
purchase's category is a split, the refund divides among the split's
categories in proportion to their portions by C10's `LargestRemainder` rule
at the unit's scale. So a restated refund whose purchase falls outside
`dates` drops out, and one whose purchase falls inside comes in. A refund
with no link counts at its own date in its own group. The refund leg keeps
its own dates and postings. `Restated` with `CashFlowByAccount` or an
`Account` trend fails with `InvalidReference` naming `refunds`.

`ReportRowV1 { group:ReportGroupV1, month:Option<CivilDateV1>,
outflow:Amount, inflow:Amount, net:Amount, legs:u32 }` sums one group's legs
in one unit. `ReportGroupV1` is
`Party(OrganizationId)`, `Category(OrganizationId)`, `Account(AccountId)`,
`Unresolved` or `Unknown`.

- `SpendingByParty` groups a leg by its resolved party (C10): `Party` for a
  `Known` reference, `Unknown` when no tier holds a value, and `Unresolved`
  for any other value, such as a conflict or provider text that names no
  party. A party value is never split, so a leg sits in one party row with
  its whole amount.
- `SpendingByCategory` groups a leg by its resolved category the same way,
  except that a split puts each portion in its category's row. The report
  does not roll child categories into their parents.
- `CashFlowByAccount` groups a leg by its account.

Each row holds one unit, so a group with legs in two currencies has two rows,
and the report converts no currency. `outflow` sums the negative amounts,
`inflow` the positive ones and `net` both. `legs` counts the legs that add to
the row, so a split leg counts once in each row it reaches. Rows sort by
group, with `Party`, `Category` and `Account` rows by ID, then `Unresolved`,
then `Unknown`, and then by unit ID. A trend's rows sort by month first.
`month:Option<CivilDateV1>` names a trend row's month by its first day; it
is absent in every other report and in `unknown_date`.

A trend's `dates` must start on the first day of a month and end on the
last day of one; otherwise the query fails with `InvalidReference` naming
`dates`. A trend row holds one group, unit and month, and is listed only
when some leg adds to it. `ReportMonthV1 { month:CivilDateV1, complete:bool }`
names each month of `dates` by its first day, in order. A month is complete
when the history register's coverage rule covers the whole month for every
account in `disclosure.accounts`, and the trend lists one `IncompleteBucketV1`
with `IncompleteCoverage` for each month and read account it does not cover,
by month and then account ID, with that month as its scope. The rule reads no
clock, so a month still in progress is incomplete.

`TrendSummaryV1 { group:ReportGroupV1, unit:UnitId, complete_months:u32,
median_net:Option<Amount>, mean_net:Option<Amount> }` summarizes one group
and unit that has a row in `rows` or `unknown_date`. Its values are the
group's `net` in each complete month, and a complete month with no row
counts as zero; an incomplete month never enters them. With an even count,
the median is the mean of the two middle values. The median and mean round
half to even at the unit's scale, and both are absent when no month is
complete. Summaries sort by group and then unit. Other report kinds leave
`months` and `summaries` empty.

`ReportResponseV1 { basis, disclosure:ReportDisclosureV1, months, rows,
unknown_date, summaries, incomplete_buckets, next_cursor }` pages `rows`,
then `unknown_date`, then `summaries` as one listing by the paging rules
above, so one page holds at most 500 entries across the three lists and may
end inside any of them. Every page repeats
`ReportDisclosureV1 { accounts:Vec<AccountId>, date_basis:DateBasis,
amounts:ReportAmountBasisV1, refunds:RefundDatingV1 }`: the accounts the
report read in ID order, the range's date basis, `WholeLegPerUnit`, which
sums whole leg amounts in each leg's own unit, with no currency conversion
and no ownership share, and the request's refund dating. Only the first page
lists `months` and `incomplete_buckets`. Outside a trend, it lists one
`IncompleteBucketV1` with `IncompleteCoverage` for each read account, in ID
order, whose range its sources do not cover, by the history register's
coverage rule. A source
reports a month still in progress as partial, so a range that includes one is
listed. The query reads no clock.

<a id="c10"></a>

## C10: Organization and deterministic rules, owner CUR-019

Files: `crates/currents-domain/src/{organization,proposals,rules}.rs`. `OrganizationChangeV1`, `LegValueRequestV1` and `LegValueV1` are `currents-types` DTOs with schema entries in `crates/currents-types/src/organization.rs`. `OrganizationPreviewV1` stays in the domain.

`RuleDefinitionV1 { id,revision,scope,priority,predicate,field,adopted_value }`; `RuleGrantV1 { id,revision,rule_id,rule_version,accounts,conditions,operation_kinds }`. `OrganizationEngine::set(state,&OrganizationChangeV1,authority:AuthorityKind,grant:Option<RuleGrantId>)->Result<OrganizationPreviewV1,EngineError>`; `RuleEvaluator::propose(state,&RuleDefinitionV1)->Result<RulePreviewV1,EngineError>`; `RuleEvaluator::adopt(state,rule,legs)->Result<RuleAdoptionV1,EngineError>`. Only service-internal authorized evaluator can adopt with an active exact grant. AI proposals contain input field/model/version provenance and never a grant; no remote AI adapter in v1. Categories partition signed amounts; tags nonadditive; hierarchy deduplicates stable leg IDs; conflicting equal-priority rules remain conflicts.

### CUR-019 owner organization records

```text
OrganizationRecordV1 { id, revision:RevisionV1<OrganizationId>, kind:OrganizationKindV1, text }
OrganizationKindV1 = Party | Alias { party:OrganizationId } | Category { parent:Option<OrganizationId> } | Tag { parent:Option<OrganizationId> } | Note { targets:Vec<LegId> }
OrganizationFieldV1 = Party | Category | Tag
OrganizationSourceV1 = Owner | Rule(RuleSourceV1 { rule, version, grant:Option<RuleGrantId> }) | Proposal(ProposalId)
ValueChangeV1<T> = Set { value:T, action:OverrideActionV1 } | Clear
OverrideActionV1 = Preserve | Replace
OrganizationAssignmentV1 { id, revision:RevisionV1<AssignmentId>, field:OrganizationFieldV1, legs:Vec<LegId>, change:ValueChangeV1<AssignedValueV1>, source:OrganizationSourceV1 }
AssignedValueV1 = Definition(OrganizationId) | Tags(Vec<OrganizationId>) | Split(CategorySplitV1)
CategorySplitV1 { portions:Vec<CategoryPortionV1>, ratios:Vec<CategoryRatioV1>, remainder:Amount, rule:SplitRuleV1 }
CategoryPortionV1 { category:OrganizationId, amount:Amount }
CategoryRatioV1 { category:OrganizationId, share:Fraction }
SplitRuleV1 = ExactAmounts | LargestRemainder
OrganizationChangeV1 { records:Vec<OrganizationRecordV1>, values:Vec<LegValueRequestV1> }
LegValueRequestV1 { field, legs:Vec<LegId>, change:ValueChangeV1<LegValueV1>, adopts:Option<ProposalId> }
LegValueV1 = Definition(OrganizationId) | Tags(Vec<OrganizationId>) | Amounts(Vec<CategoryPortionV1>) | Ratios(Vec<CategoryRatioV1>)
OrganizationPreviewV1 { plan:DecisionPlan, skipped:Vec<LegId>, party_changes:Vec<LegId> }
OrganizationEngine::resolver(state)->Resolver
OrganizationEngine::owner_assignment(&Resolver,leg,field)->Option<&OrganizationAssignmentV1>
OrganizationEngine::owner_value(&Resolver,leg,field)->Option<OwnerValue { record, version, value:AssignedValueV1 }>
OrganizationTierV1 = Owner | AccountRule | DatasetRule | Provider
ResolvedFieldV1 = Known { tier, value:OrganizationValueV1, sources:Vec<RecordId> } | Conflict { tier, sources:Vec<RecordId> } | Tags { tier, tags:Vec<OrganizationId>, sources } | Split { tier, portions:Vec<CategoryPortionV1>, sources } | Unknown
ResolvedValueV1 = Known { tier, value:OrganizationValueV1 } | Conflict { tier } | Tags { tier, tags:Vec<OrganizationId> } | Split { tier, portions:Vec<CategoryPortionV1> } | Unknown
LegValuesV1 { party:ResolvedValueV1, category:ResolvedValueV1, tags:ResolvedValueV1, description:SourceValue<String> }
OrganizationEngine::resolve(&Resolver,leg,field)->Result<ResolvedFieldV1,EngineError>
OrganizationEngine::values(&Resolver,leg)->Result<LegValuesV1,EngineError>
OrganizationEngine::provider(&Resolver,leg,field)->Result<ResolvedFieldV1,EngineError>
SelectionV1 { legs:Vec<LegId>, totals:Vec<Amount> }
OrganizationEngine::select(state,definition)->Result<SelectionV1,EngineError>
RuleScopeV1 = Account(AccountId) | Dataset
RuleDefinitionV1 { id, revision:RevisionV1<RuleId>, scope:RuleScopeV1, priority:u32, predicate:Vec<ReportedFieldV1>, field:OrganizationFieldV1, adopted_value:OrganizationId }
RulePreviewV1 { plan:DecisionPlan, changed:Vec<LegId>, skipped:Vec<HeldLegV1>, conflicts:Vec<HeldLegV1> }
HeldLegV1 { leg:LegId, held:ResolvedFieldV1 }
RuleEvaluator::propose(state,&RuleDefinitionV1)->Result<RulePreviewV1,EngineError>
RuleGrantV1 { id, revision:RevisionV1<RuleGrantId>, rule_id:RuleId, rule_version:u32, accounts:Vec<AccountId>, conditions:Vec<ReportedFieldV1>, operation_kinds:Vec<OrganizationFieldV1> }
RuleEvaluator::grant(state,&RuleGrantV1)->Result<DecisionPlan,EngineError>
RuleAdoptionV1 { plan:DecisionPlan, adopted:Vec<LegId>, skipped:Vec<HeldLegV1>, proposals:Vec<HeldLegV1> }
RuleEvaluator::adopt(state,rule:RuleId,legs:&[LegId])->Result<RuleAdoptionV1,EngineError>
```

Parties, aliases, categories, tags and notes are `OrganizationRecordV1`
revisions. Each `kind` holds the fields of that kind: an alias's party, a
category's or tag's parent and a note's target legs. A party, category or
tag value on legs is an
`OrganizationAssignmentV1` revision. `AuthoritativeRecordV1`
adds `OrganizationAssignment(OrganizationAssignmentV1)`. Both kinds, rule
definitions and rule grants are on the shared revision shape (C02): a
definition's, assignment's, rule's or grant's identity is its first
revision's ID, and values, parents and rule sources name that identity. An
edit appends the next revision and never changes an earlier one.

`OrganizationEngine::set` previews one owner change: the change's records
first, then one assignment per changed leg. Its plan has no invalidations and
`AccountingIntent::NoEffect`. A leg's assignment for a field is the next
revision of its latest one, including one that cleared the value, or a first
revision; its ID derives from the field, the leg and its prior revision.
`Preserve` sets a value only on legs without one and lists the others in
`skipped`: a leg holds a value when the owner set one, or when a rule tier
resolves to one, adopted or matched. `Replace` follows the current value
with the next revision. `Clear` releases it with a `Clear` revision; a leg
with no value has nothing to clear and is refused.

`set` refuses, with no plan, an empty change and a value request with no
legs or a leg twice. The change names no authority or grant. The command
route passes `authority`, the authority of its authenticated session (C03),
and `grant`, the standing-rule grant the change acts under: a `RuleGrantId`,
never the session's `RequestContext.grant_id`, and `None` for the owner's own
change. `set` refuses any authority but `Owner`, and any grant,
as `Unauthorized`. Only the internal rule evaluator exercises standing-rule
authority.
It and replay both refuse:

- a record whose ID is already recorded or used twice in the commit;
- a record off the revision shape: a first revision that is not its own
  identity at version 1, or a later one whose prior is missing, is under
  another identity or is not one version before it; a revision that changes
  its prior's kind, or an assignment revision that changes its prior's field
  or legs or follows a rule's value; and a second revision that names one
  prior;
- a category or tag whose parent is not the first version of another of its
  kind; an alias whose party is not a party's first version; and a parent
  chain, read through each definition's latest version, that returns to where
  it started;
- a note with no targets or a target twice, or with a target that is not a
  `FinancialLeg` record, such as a recognition or posting ID;
- an assignment on no legs, a leg twice or a missing leg; a `Clear` that
  follows a revision without a value; a `Set` whose value does not fit its
  field, as the next paragraph says; a `Preserve` set that follows a value,
  or an owner `Preserve` on a leg where a rule tier held a value at the
  prior commit; and an assignment, set directly or by adopting a proposal,
  on a leg that
  a reversed recognition names and no unreversed recognition holds;
- two latest owner assignments for one leg and field.

A party holds one `Definition`. A category holds one `Definition` or, on an
assignment with one leg, a `Split`. A tag holds `Tags`, a nonempty set: one
assignment holds every tag on the leg. Every definition a value names is the
first version of a definition of the field's kind, and tags and split
categories are strictly ascending by ID. A split has at least two portions,
each in the leg's unit, representable at the unit's scale, and zero or of the
leg's sign; they sum exactly to the leg's signed `movement`. An
`ExactAmounts` split has no ratios and a zero remainder. A `LargestRemainder`
split has one positive share per portion's category, its shares sum to
exactly one, and it is exactly what the rule gives: each share of the leg's
amount rounds toward zero at the unit's scale, and the `remainder` goes one
smallest unit at a time to the largest fractional remainders, ties to the
lower category ID. The remainder has the leg's sign. `set` builds the stored
value from the request: it sorts tags, portions and ratios, and finds a
ratio split's portions and remainder from each leg's own amount, so every
request order gives the same record.

Storage checks that an assignment's legs are `FinancialLeg` records,
every definition its value names an `Organization` record, its proposal
source an `OrganizationProposal` and its rule source a `RuleDefinition` and
any grant it names a `RuleGrant`. It checks each organization record's,
assignment's, rule's and grant's revision chain as C02 says.

`resolver` indexes a state's organization records, rules, owner assignments
by leg and field, and observation revisions once. `owner_assignment`,
`owner_value`, `resolve` and `provider` read one leg through it, so a caller
that reads many legs builds one. `set` reads each leg's current assignment
from its own resolver.

`owner_assignment` gives the latest owner assignment that holds the leg for
the field, including one that adopts a proposal or clears the value; the
engine plans from it. `owner_value` gives that assignment's ID, version and
the value it holds, or `None` when there is none or it clears the value.
Replay through
an earlier commit reports that commit's value.

`resolve` gives a leg's value for one field from the first tier that has
one, in the order owner value, account rule, dataset rule, provider proposal.
With no answer the field is `Unknown`. An owner value has that assignment as
the source. A `Definition` resolves to `Known` with a `Reference` to it, a
tag set to `Tags`, and a split to `Split` with its portions. A cleared value
leaves the field to the next tier. It refuses an ID that is not a
`FinancialLeg`.

`ResolvedValueV1` is the wire form of `ResolvedFieldV1`: the same value
without its `sources`, which a register item's `organization` lists. `values`
gives a leg's `LegValuesV1` for C09's register and review items: its party,
category and tags as `resolve` gives them, and its description.

`provider` gives the provider tier alone, which an owner value hides but
never changes. Each observation a leg's allocations bind is read at its latest
explicit revision; a tombstone proposes nothing. Its `description` gives a
party through each alias, read at its latest version, whose text equals the
description byte for byte, so letter case matters; the value is a `Reference`
to the alias's party and the sources are the observation version and the alias
version. Its `category` gives
`Text` with the observation version as the source. Only `Known` source values
count, and no source proposes a tag. One distinct value is `Known`; several,
such as two aliases with the same text that name different parties, are a
`Conflict` whose sources name every record behind them. Sources are sorted
record IDs. A new source revision changes only this tier.

`party_changes` lists, in leg ID order, the legs whose resolved party differs
after the change. A change that adds or revises an alias compares every leg;
any other change compares the legs it sets a party on.

`select` takes a category's or tag's first version and refuses any other
ID. It reads every `FinancialLeg` through `resolve` for that field and keeps
the legs whose value falls under the definition or any definition whose
parent chain, read through latest versions, reaches it. A `Known` reference
or a tag set with any such tag counts the leg's whole `movement`; a split
counts the sum of its portions under the definition. Each leg counts once,
so a leg tagged with both a tag and its child, or split between two
categories under one parent, appears once. `legs` is in leg ID order and
`totals` holds one exact total per unit, in unit ID order.

A rule version is a `RuleDefinitionV1` revision, and
`AuthoritativeRecordV1` adds `RuleDefinition(RuleDefinitionV1)`. A rule's ID
is its identity. A version has a fresh ID and is on the revision shape; a
later revision follows its rule's current revision and changes only
`adopted_value`: it keeps the scope, priority, predicate and field. A rule with another predicate
or priority is a new rule, so a revision changes only legs its preview
visits. Its `adopted_value` is the first version of a definition of the
field's kind, and its predicate names each reported field once with a `Known`
value. A leg
matches a version when the leg is on the scope's account, for an account
rule, and one observation the leg binds, read at its latest revision, reports
every predicate field exactly. An empty predicate matches every leg in scope.

A rule tier holds, for each rule whose latest version is in the tier and sets
the field, the value the rule adopted on the leg, or else, when that version
matches the leg, its value. The highest priority wins. One distinct value
among the winners is the answer: `Known` for a party or category, and `Tags`
holding that one tag for a tag. Several are a `Conflict`. The sources are
each winner's assignment and the version that adopted it, or its matching
version.

`RuleEvaluator::propose` previews one rule version as the owner's bulk
change. It visits each leg the version matches and each leg the rule adopted
a value on, even one a source revision no longer matches, but never a leg a
correction retired. Each such leg, in
leg ID order, is `skipped` when the owner, the
account tier over a dataset rule, a higher-priority rule or the rule's own
equal adopted value holds the field; it is a conflict when a rule of equal
priority sets another value or the value an earlier version adopted differs;
otherwise it is `changed`. Each held or conflicting leg lists the field's
resolved value with the version in place. The plan holds the version, then one
assignment per changed leg: version 1, a `Preserve` set of the version's
value as a `Definition`, or as `Tags` for a tag, and source `Rule { rule, version, grant: null }`. Its ID derives from the field,
the leg and that source. The plan has no invalidations and
`AccountingIntent::NoEffect`, so a rule never changes openings,
recognitions, review state or owner values. A later version never changes a
value an earlier one adopted; only an owner `Replace` changes it. Replay
recomputes the plan for a commit's rule version against the commit's other
records. It refuses a commit whose rule version and rule assignments differ
from that plan, more than one rule version, a rule assignment without its
version, and a rule record whose ID an earlier commit recorded.

A standing grant is a `RuleGrantV1` record, and `AuthoritativeRecordV1` adds
`RuleGrant(RuleGrantV1)`. It names one exact rule version by the rule's
identity and `rule_version`, the accounts and fields (`operation_kinds`) it
covers, and conditions: reported fields that one observation the leg binds
must report exactly. A rule source names a grant by its identity. A first
revision names a recorded version, at least one account and field, each
once, and each condition field once with a `Known` value. The second
revision revokes the grant: it follows the first, which no other revision
follows, and changes nothing else, so a revoked grant stays revoked and a
rule change needs a new grant.
`RuleEvaluator::grant` plans one version with `AccountingIntent::NoEffect`,
and replay applies the same rules. A grant is active until a revision
revokes it.

`RuleEvaluator::adopt` is the internal evaluator's path. It takes a rule's
ID and the legs to visit, which the evaluator takes from the commit that
wrote them, and evaluates the rule's latest version. It visits each of those
legs, in leg ID order, that the version matches where the rule has adopted
no value, never a leg a correction retired. A leg is `skipped` when the
owner, the account tier over a dataset rule or a higher-priority rule holds
the field. It is adopted when the
version would set the field and an active grant for that exact version covers
it: the leg is on one of the grant's accounts, the field is one of its
`operation_kinds` and one observation the leg binds reports every condition.
Every other visited leg, uncovered or in an equal-priority conflict, is a
proposal for the owner. Each list is in leg ID order, and held legs and
proposals list the field's resolved value. The plan holds one assignment per
adopted leg, shaped like a bulk application's but with source
`Rule { rule, version, grant }` naming the covering grant with the lowest
record ID, which marks standing-rule authority. It holds no records when
nothing is adopted, has no invalidations and is `AccountingIntent::NoEffect`.
A grant never replaces an owner value or a value the rule adopted earlier.
Replay treats rule assignments without a rule version as an adoption: the
commit must be exactly the plan `adopt` gives for their rule and their legs
against the prior commit. So it refuses an assignment that names no grant, a
revoked grant, a grant for another version, a grant recorded in the same
commit, or a grant that does not cover the leg's account, field or
conditions.

A leg correction asks about each current owner assignment that holds a value
on a leg it retires, and the owner moves the value to the replacement legs
through `CorrectionV1.remapping` (C08). A transfer or payroll family
remap asks the same question, and the owner answers through
`AssociationRequestV1.remapping` (C07). A segment replacement asks the
same question and has no remap. A duplicate merge refuses while such a value
or a current note targets a redundant leg (C07). Only current versions ask:
an edited note asks once, about its latest version. A rule assignment on a
retired leg asks nothing and stays on that leg. C10 defines no rule predicate
beyond account and exact reported values and no split by rule. C03 owns the
grant check and capability scopes, and C09 owns history reports.

### CUR-019 organization proposals

```text
ProposalInputFieldV1 { leg, observation:ObservationId, name, text }
ProposedValueV1 { leg, field:OrganizationFieldV1, value:OrganizationId }
OrganizationProposalV1 { id, legs:Vec<LegId>, inputs:Vec<ProposalInputFieldV1>, model, model_version, context:Vec<RecordId>, outputs:Vec<ProposedValueV1>, confidence:u32, note }
ProposalInputV1 { legs, fields:Vec<ProposalInputFieldV1>, context }
ProducerResultV1 { model, model_version, outputs:Vec<ProducerOutputV1>, confidence, note }
ProducerOutputV1 = Value(ProposedValueV1) | Grant(GrantId)
trait ProposalProducer { fn propose(&self, &ProposalInputV1) -> ProducerResultV1 }
OrganizationEngine::propose(state,&ProposalInputV1,&dyn ProposalProducer)->Result<DecisionPlan,EngineError>
```

A local `ProposalProducer` suggests party, category or tag values for legs.
It is synchronous and has no network, file or engine access. The service's
planner defines one that returns the result a `ProposeOrganization` states,
and no remote AI adapter exists. `AuthoritativeRecordV1`
adds `OrganizationProposal(OrganizationProposalV1)`. It
keeps the exact input the producer read (legs, source fields and the rule
context of definitions and rule versions it could choose from), the model ID
and version, the outputs, the confidence in basis points and the producer's
note. Source text and the note are data; nothing in a proposal is an
instruction to the engine.

`propose` gives the input to the producer once and plans its result as one
proposal record, with no invalidations and `AccountingIntent::NoEffect`. Its
ID derives from the prefix and the record. A proposal holds no grant and sets
no value, whatever its confidence. `propose` refuses a result that names a
grant. It and replay both refuse a proposal whose ID is recorded or
repeated; whose legs are empty, repeated or not `FinancialLeg` records; whose
input field is not on its legs or is not reported with that exact text by the
named observation version; whose context entry is missing or repeated; whose
output is not on its legs, repeats a field on a leg or does not name the
first version of a definition of the field's kind; or whose confidence
exceeds 10,000.
Storage checks that its legs are `FinancialLeg` records, its observations
`ObservationVersion` records, its context entries records and its output
values `Organization` records.

The owner adopts a proposal through `OrganizationEngine::set` with `adopts`
naming it; each assignment's source is then `Proposal(id)`. An adopted value
is an owner value: `owner_assignment` and `owner_value` report it, `resolve`
gives it at the owner tier, and owner revisions with either source follow
each other. A stored proposal is not the provider tier and changes no
resolved value. The engine and replay
refuse an assignment whose source names a record that an earlier commit did
not record as a proposal, so a proposal never adopts itself in its own
commit, or whose value the proposal did not suggest for its field on every
one of the assignment's legs.
A proposal suggests one definition per leg and field. An assignment adopts a
suggested party or category as that `Definition`, and a suggested tag as a
`Tags` set holding only that tag.

### CUR-019 command routes

```text
OperationV1::SetOrganization(OrganizationChangeV1)
OperationV1::SetRule(RuleDefinitionV1)
OperationV1::SetRuleGrant(RuleGrantV1)
```

An owner sets organization values, defines rule versions and grants or revokes
standing rule authority through the C03 service with these tags. Each tag
holds the domain request unchanged, so the caller supplies every identity, and
the command keeps the service's authorization, preview, approval, retry and
stale-head rules. The service's `DomainPlanner` prepares each one at the
verified prefix:

- `SetOrganization` with `OrganizationEngine::set(state, change,
  AuthorityKind::Owner, None)`. The service commits each of these commands
  under owner authority, and the owner's own change names no grant.
- `SetRule` with `RuleEvaluator::propose`, whose plan holds the version and
  one rule-sourced assignment, with a null grant, per changed leg.
- `SetRuleGrant` with `RuleEvaluator::grant`. A grant's second revision
  revokes it through the same tag.

Each is an `Organization` decision with a null policy, and an engine refusal
returns no preview. None of these commands posts, so the approval scope names
accounts instead: the account of each leg an assignment lists or a note
targets, a rule's account when its scope is `Account`, and each account a
grant lists. A `SetOrganization` preview also names the account of each leg in
`party_changes`.

The preview's `skipped` lists the legs of `OrganizationPreviewV1.skipped` or
of `RulePreviewV1.skipped`, `party_changes` the legs of
`OrganizationPreviewV1.party_changes`, and `conflicts` the legs of
`RulePreviewV1.conflicts`. Each list shows the first 1,000 of those legs in
leg ID order, and `skipped_count`, `party_changes_count` and
`conflicts_count` give the totals (C03). They name legs only, not the values
those legs hold. The owner answers an organization remap through
`AssociationRequestV1.remapping` or `CorrectionV1.remapping`, which need no
tag of their own. `OrganizationEngine::propose` has its own tag, below.

Golden vectors for the three tags are in
`fixtures/contracts/v1/specified-commands.json` and `operations.json`, with
their command digests recorded in the route contract test.

### CUR-040 organization proposals

```text
OperationV1::ProposeOrganization(ProposeOrganizationV1 { legs:Vec<LegId>, inputs:Vec<ProposalInputFieldV1>, context:Vec<RecordId>, model, model_version, outputs:Vec<ProposalOutputV1>, confidence:u32, note })
ProposalOutputV1 = Value(ProposedValueV1) | Grant(GrantId)
```

A session whose scope lists `ProposeOrganization` records a proposal for legs
on accounts it reads. The `DomainPlanner` plans it with
`OrganizationEngine::propose`, whose input holds the command's `legs`,
`inputs` and `context` and whose producer returns the command's `model`,
`model_version`, `outputs`, `confidence` and `note`. It is an `Organization`
decision with a null policy, and its approval scope names the account of each
of its legs.

The proposal sets no value, so `submit` admits it without an approval and
never calls `verify_approval` for it. Preview, digest, expected head, retry
and `GetCommandResult` follow C03 as for any command. Preview reads the
session's `ReadScope` and refuses what it cannot read with the refusal a
missing entry gets, naming the ID sent: a leg that the state lacks or that
sits on an account outside the scope (`legs`). Under `Accounts` it also
refuses an input whose leg is outside the scope or does not allocate the
input's observation (`inputs`), and a context entry other than an
organization record whose note targets only legs in the scope or a rule
version whose scope is the dataset or an account in the scope (`context`). Submit
and the queued work refuse with `Unauthorized` a proposal whose preview names
an account outside the session's scope. A result lookup, cancel or identical
retry of a committed proposal answers `Unauthorized` unless the asking
session reads every account in the result's effects. The owner adopts a
proposal with `SetOrganization`, which still needs the helper's approval.

### CUR-019 rule run

```text
OperationV1::AdoptRuleValues(RuleAdoptionRequestV1 { rule:RuleId, legs:Vec<LegId> })
RuleRunV1 { rule:RuleId, command_id:Option<CommandId>, commit:Option<CommitSeq>,
            adopted:Vec<LegId>, proposals:Vec<LegId>, error:Option<ErrorClass> }
```

The service runs every organization rule on the new legs of each owner
commit. The run starts after an owner commit whose records include a
`FinancialLeg`: `AdoptActivity`, `RecordLoanPayment`, `RecordFxExchange`,
`RecordTrade`, `AssociateLegs` and any other route whose plan writes legs. A
rule commit writes no `FinancialLeg`, so it starts no run, and neither do
`SetOrganization`, `SetRule` and `SetRuleGrant`.

The run happens in the owner command's writer job, after its commit and
before the submit answers. `RuleEvaluator::rules(state)` lists each rule with
a current version in rule ID order. The service visits them one at a time,
each against the state after the previous rule's commit, and calls
`RuleEvaluator::adopt(state, rule, legs)` with the IDs of the owner commit's
new legs in ID order.

When `adopt` plans at least one assignment, the service commits the plan as
its own commit; a plan with no records commits nothing. The rule commit's
command body holds `AdoptRuleValues { rule, legs }`. Its `command_id` is a
version 8 UUID from the SHA-256 of the tag `currents/rule-command/v1\0`, the
owner's command ID and the rule ID. Its `expected_head` is the head before the
rule commit, and its digest is `command_digest` of that body. The
`DomainPlanner` routes the tag to `RuleEvaluator::adopt` as an
`Organization` decision with a null policy, and the approval scope names the
account of each adopted leg. The service writes the decision itself: its
`authority` is `StandingRule`, its `actor` is the client that submitted the
owner's command, and its `grant_id` is null. Each assignment's
`RuleSourceV1.grant` names the `RuleGrantId` that covers it. Replay accepts
the commit only as the plan `adopt` gives against the prior commit.

The submit answer's `rule_runs` holds one entry per visited rule, in visit
order. An entry names the rule commit's command ID and commit when one
committed, the legs it adopted, and the legs `adopt` returned as proposals.
The service stores no proposal; the owner reviews them from the answer.

A rule commit that fails leaves the owner's commit and every earlier rule
commit in place. The run stops there, and that rule's entry holds the error
class and no commit. An unknown outcome poisons the service, as any unknown
commit outcome does, and the entry holds `ResultUnknown`. The service does not
rerun the evaluator after recovery: the new legs of an owner commit whose
rule commits never happened keep no rule values.

<a id="c11"></a>

## C11: Investments/FX/manual, owners CUR-021–024

Files: `crates/currents-domain/src/investments/{quantity,holdings,basis,valuation}.rs`, `crates/currents-domain/src/{fx,loans,manual}.rs`.

`TradeRequestV1` specifies adopted security identity, cash/quantity legs, fees, dates and source references. `LotSelectionV1 = Fifo | Explicit { acquisitions, attributed_choice }`; `BasisResultV1 = Known { carrying_cost,gross_gain,fees,net_result,remainder } | Partial { known,unknown_quantity } | Unknown { reason }`. `InvestmentEngine::recognize(state,&TradeRequestV1)->Result<DecisionPlan,EngineError>`; `BasisEngine::allocate(state,disposal:LegId,selection:LotSelectionV1)->Result<BasisResultV1,EngineError>`; `ValuationEngine::value(state,accounts:&[AccountId],currency:UnitId,on:Date)->Result<AccountValuationV1,EngineError>` (see CUR-021 prices and valuation; CUR-018 and CUR-023 later fold it into `PositionResponseV1`). Supported corporate-action payloads specify split numerator/denominator, effective date and resulting basis; cash-in-lieu distinct. Unknown cohorts participate in FIFO eligibility; transfers preserve lineage.

### CUR-021 securities and positions

```text
SecuritySourceIdV1 { source, identifier }
SecurityMappingV1 { identifier:SecuritySourceIdV1, reason }
SecurityV1 { id, revision:RevisionV1<SecurityId>, unit_id, source_identifiers, display_symbol, local_mappings }
SecurityDeclarationV1 { security:SecurityV1, unit:UnitDefinition, unit_catalog:UnitCatalogId }
PositionV1 { id, security, quantity_account, carrying_account }
```

A security is identified by its source identifiers and the owner's local
mappings, never by its display symbol. `AuthoritativeRecordV1` adds
`Security(SecurityV1)` and `Position(PositionV1)`.

`InvestmentEngine::declare_security(state,&SecurityDeclarationV1)` declares a
new security as the first revision of its identity (C02). The security gets
its own unit: `UnitKind::Security`, exponent 0 to 18, and an ID and native code
unused by any declared unit. The plan holds a new `UnitCatalogV1` (version 1, that one
unit) and the security record, and its intent is a metadata declaration of the
unit, so it commits before any financial preview. The planner refuses a
security with no source identifier, and any identifier, source or mapped,
already held by another security.

`InvestmentEngine::revise_security(state,&SecurityV1)` follows the security's
current revision with the next one on the shape. A revision keeps the unit and
every identifier and mapping, may add identifiers and mappings, and has no
accounting effect. A mapping joins another source's identifier to this
security; one that would join two securities is refused, since each has its
own unit. `current` returns a security's current revision with
`records().current(identity)`. `resolve` returns the security an identifier
names, or none.

`InvestmentEngine::declare_position(state,&PositionV1)` links a security to an
external quantity account in its unit and an `InvestmentCarrying` account in a
currency. Each account belongs to at most one position. The plan holds the
record and has no accounting effect.

Replay derives each security and position commit again from the prior prefix.
A new security's unit must be declared by a unit catalog in the same commit,
and a unit catalog that declares a security unit needs that security record.
The CUR-021 and CUR-022 command routes
checkpoint below sends both declarations through the service.

### CUR-021 trades

```text
TradeSideV1 = Buy | Sell
TradeRequestV1 { id, position, side, event:FinancialEventV1, cash:Option<AdoptedLegV1>, quantity:Option<AdoptedLegV1>, fee:Money, terms:RecognitionTermsV1, interpretation, governing_policy }
TradeV1 { id, position, side, event_id, cash:Option<AdoptedFacetV1>, quantity:Option<AdoptedFacetV1>, fee, recognition, interpretation, governing_policy }
```

`InvestmentEngine::recognize(state,&TradeRequestV1)` plans one buy or sale of
a position's security. Each side is one leg bound to one movement fact, or
`null` when missing. The cash leg moves an open external account in the
carrying account's currency; the quantity leg moves the position's quantity
account in the security's unit. Each observation keeps C07's one facet, so the
two sides bind separate rows. `terms` holds the recognition's identities,
postings and dates, with no unresolved account or opening. The planner refuses
a request with neither side known, a fact another adoption or recognition
already binds or the current revision of an association family allocates, and
a movement at or before a supported opening's cutoff.

The known sides post in one recognition, so they freeze as one C05 entry and
commit together. Each unit balances on its own. A known buy posts the cash
paid to the carrying account, so its fee is capitalized. A known sale posts
the cash received, its fee once to an `ExpenseFlow` account, and its gross
proceeds to a `DisposalClearing` account; it records no gain and leaves the
carrying amount alone. A known quantity posts the quantity account against a
`QuantityControl` account. A missing side posts nothing, and a fee needs a
known cash side. The planner refuses a posting in another unit than its
account's, any other account, and an amount beyond its unit's exponent; it
never rounds. The plan holds the event, the known legs, a
`TradeV1` record and the recognition. `AuthoritativeRecordV1` adds
`Trade(TradeV1)`.

`InvestmentEngine::holdings(state,position,through)` reads one position
through a date: the quantity and carrying amount that live recognitions post
on or before it, and the trades by then whose quantity or cash side is
missing. Replay restores each trade's request from its records and derives
the plan again from the prior prefix; C05 then checks the frozen entry against
the recognition, so a batch that holds only one side's postings is refused.
Segment replacement and every correction path except `replace_trade` refuse a
recognition that holds a security-unit posting, or a closure that re-emits
one; a quantity account's segment replacement retires only its opening and
backfills trades (see the CUR-021 quantity openings checkpoint). A trade
correction replaces the whole trade (see the CUR-022 trade
correction checkpoint).

### CUR-021 holdings snapshots

```text
SnapshotHoldingV1 { observation, security:Option<SecurityId>, quantity:Option<Quantity>, market_value:Option<Money> }
HoldingAbsenceV1 { position, security, version, prior:Option<SnapshotId> }
HoldingsSnapshotV1 { id, receipt, as_of:TemporalValue, scope:Vec<AccountId>, completeness:CoverageStatus, currency:UnitId, holdings, market_value:Option<Money>, absences, prices }
```

A holdings snapshot is evidence of what a source reports an account scope
held on one day. It never changes a recognized quantity. The C07
`SyntheticHoldings` profile parses one snapshot into a receipt, one `Holding`
observation and product per position, and a snapshot draft.
`EvidenceEngine::publish(state,&ValidatedEvidenceBatchV1)` publishes them with a
`HoldingsSnapshotV1` and `NoEffect` accounting, through the service's
`PublishImport` route.
`AuthoritativeRecordV1` adds `HoldingsSnapshot(HoldingsSnapshotV1)`.

Each holding names its observation and the security its source identifier
names when the snapshot is published, with the quantity in that security's
unit. A position whose identifier names no security keeps its observation,
with an `Unknown` facet amount and no security; the snapshot lists it as
unmapped. A display symbol never names a security. The planner refuses a
snapshot that names one security twice, a quantity or market value beyond its
unit's exponent, a scope account that is not declared, and a scope whose
positions hold one security twice.

`scope` names the local accounts the snapshot covers. Only a `Complete`
snapshot records absences. For each position whose quantity account is in its
scope and whose security it omits, it records a `HoldingAbsenceV1`. A
`Partial` or `Unknown` snapshot records no absence. A complete snapshot that
lists an unmapped position records no absence either, because that position
could be any security in scope. It still records its mapped holdings and keeps
the unmapped observations. A later complete snapshot of the scope with no
unmapped position records absences as usual.

The first absence for a position is version 1; each later one is the next
version and names, as `prior`, the snapshot that holds the version before. A
version counts publications: a complete 2026-11-30 snapshot published after a
2026-12-31 one records version 2 and names the 2026-12-31 snapshot as its
prior. The engine accepts an older statement imported late and never refuses
one for its as-of date.

`InvestmentEngine::holdings` adds `snapshot`, the latest snapshot whose scope
covers the position's quantity account and lists its security, with that
quantity and market value; `absence`, the latest absence for the position
when no snapshot at least as late lists the security; and `unmapped`, the
unmapped positions of the latest snapshot whose scope covers the position's
quantity account. Snapshots order by as-of date, then by the commit of their
receipt, so the current absence is the one with the latest as-of date, not the
highest version. In the example above, a read through 2026-12-31 reports the
2026-12-31 absence, version 1, as current. Replay derives the snapshot
record again from the prior prefix and the commit's own observations, so a
forged holding or absence is refused. History returns every amount
normalized, so the planner compares each quantity, market value and price
with its row's in normalized form. Holdings claims stay with CUR-017.

### CUR-021 reinvested dividends and corporate actions

```text
ReinvestmentRequestV1 { id, dividend:ActivityRequestV1, purchase:TradeRequestV1 }
ReinvestmentV1 { id, adoption, trade }
SplitV1 { ratio:Fraction, prior_basis:u32, resulting_basis:u32 }
SplitAdjustmentV1 { position, recognition }
CashInLieuV1 { position, event_id, cash:AdoptedFacetV1, fraction:Quantity, recognition }
SplitActionV1 { split:SplitV1, adjustments:Vec<SplitAdjustmentV1>, cash_in_lieu:Vec<CashInLieuV1> }
CorporateActionTermsV1 = Split(SplitActionV1) | Unsupported(String)
CorporateActionV1 { id, security, effective:TemporalValue, terms:CorporateActionTermsV1, interpretation }
SplitAdjustmentRequestV1 { position, terms:RecognitionTermsV1 }
CashInLieuRequestV1 { position, event:FinancialEventV1, cash:AdoptedLegV1, fraction:Quantity, terms:RecognitionTermsV1 }
SplitRequestV1 { split:SplitV1, adjustments:Vec<SplitAdjustmentRequestV1>, cash_in_lieu:Vec<CashInLieuRequestV1> }
CorporateActionRequestTermsV1 = Split(SplitRequestV1) | Unsupported(String)
CorporateActionRequestV1 { id, security, effective, terms:CorporateActionRequestTermsV1, interpretation }
```

`AuthoritativeRecordV1` adds `Reinvestment(ReinvestmentV1)` and
`CorporateAction(CorporateActionV1)`.

`InvestmentEngine::reinvest(state,&ReinvestmentRequestV1)` plans a reinvested
dividend as one plan with two recognitions. The dividend is an ordinary C08
posted adoption of one positive cash row against an `IncomeFlow` account. The
purchase is a trade buy whose cash leg pays exactly that amount out of the same
account on the same day, and whose quantity leg is known. The three rows are
distinct facts that nothing else binds. The plan holds both plans' records, the
`ReinvestmentV1` that links the adoption and the trade, and
`Recognitions([dividend, buy])`, so the cash account's balance does not change
and the dividend's cash is never an extra deposit. The pair owns the dividend
row, so a later adoption of it is refused. Replay derives the link again from
the restored adoption and trade, which must be new in the same commit; each of
them readmits its own records. `correct`, `correct_durable`, `reinterpret` and
`replace_legs` refuse a recognition of either half as an unsupported version,
with no plan, and so do a segment replacement whose closure re-emits one and a
duplicate merge (C07) that retires one as a redundant leg's recognition. A
merge that keeps the dividend's leg as its survivor still plans, as do merges
of ordinary dividends. The link therefore always names the dividend that
matches its buy. Correcting the dividend and the buy together is left to a
follow-up.

`InvestmentEngine::act(state,&CorporateActionRequestV1)` records one corporate
action on a security, effective on one civil day. A security's first quantity
basis is 1, and each split starts the next one. A split needs a ratio whose
numerator is positive and differs from its denominator, `prior_basis` equal to
the security's current basis and `resulting_basis` one more, and an effective
day after the security's latest split and after every quantity posted to its
positions. For each position of the security, the quantity live recognitions
post before that day times the ratio, truncated to the security's exponent, is the new quantity. A
position whose quantity changes needs one adjustment whose recognition posts
the change to its quantity account against a `QuantityControl` account on that
day and nothing else: no currency, carrying amount or income. A position left
with a fraction needs one cash in lieu of exactly that fraction: its own event
and one known cash leg, bound to a movement row, whose recognition posts the
positive cash received against a `DisposalClearing` account. The planner
refuses a split that is missing either, names one for a position that needs
none, holds the cash in the split entry, or whose exact quantity has no
decimal form within 18 places; it never rounds. A split commits the
adjustments' and cash in lieu's recognitions as `Recognitions`, or `NoEffect`
when no position holds the security. After a split, a trade whose quantity is
dated before it is refused.

Any other action, such as a merger or spin-off, is `Unsupported` with a short
kind. It names its retained evidence in its interpretation and has no
adjustment or cash in lieu. It commits with `NoEffect` and changes no
quantity.

`InvestmentEngine::holdings` adds `basis`, the security's quantity basis on the
read's day, and `unresolved`, each unsupported action on the security effective
by then. Replay restores each action's request from its records and derives
the plan again from the prior prefix, and C05 checks each frozen entry against
its recognition. A recognition that posts a security quantity needs an owner
even when it binds no evidence. A split multiplies each lot's remaining
quantity by its ratio and keeps the lot's cost and acquisition date, and a
cash in lieu is a disposal of its fraction whose basis the owner adopts like a
sale's (see the CUR-022 lots and FIFO basis checkpoint below).

### CUR-021 prices and valuation

```text
SnapshotPriceV1 { observation, security:Option<SecurityId>, venue, price:Money, observed:TemporalValue, precision:u8, basis:u32 }
ReportedValueV1 { snapshot, as_of:CivilDateV1, value }
ConvertedValueV1 { value, remainder, rate:ObservationId, observed:CivilDateV1 }
ComputedValueV1 { value, remainder, price, observed:CivilDateV1, converted:Option<ConvertedValueV1> }
UnknownValueV1 = NoPrice | BasisMismatch { price, price_basis, position_basis } | MissingRate { price }
HoldingValueV1 = Computed(Box<ComputedValueV1>) | Unknown(UnknownValueV1)
PositionValueV1 { position, security, quantity_account:AccountId, quantity, basis, value:HoldingValueV1, reported:Option<ReportedValueV1> }
CashValueV1 { account, balance, converted:Option<ConvertedValueV1> }
AccountValuationV1 { on:CivilDateV1, currency, cash, positions, known, unknown:Vec<PositionId>, unconverted:Vec<AccountId>, source_total:Option<ReportedValueV1> }
ShareV1 { security, value, share:Fraction }
AllocationV1 { shares, unknown:Vec<SecurityId> }
```

These read results and the CUR-022 basis results below live in
`currents-types/src/investments.rs`. `schemas/v1/contracts.json` lists each
read's result: `AccountValuationV1`, `AllocationV1`, `ReportedValueV1`,
`LotV1`, `BasisResultV1` and `UnrealizedV1`. Each enum encodes as
`{"kind":...,"value":...}`, and a variant with no value as its `kind` alone.
`fixtures/contracts/v1/investment-results.json` holds one value of each
result and each variant. A day encodes as a `YYYY-MM-DD` string.

A holdings file may list prices after its positions. Each price becomes one
`Valuation` observation and one `SnapshotPriceV1` in the snapshot record: the
security its identifier names, or none; the venue; the price of one unit of
quantity in the snapshot's currency, as `Money`; the day observed; the decimal
places the source quotes; and the quantity basis the price applies to.
Valuation builds a `Price` for the named security's unit once the security
resolves. Replay derives each price again from its observation, so a forged
price is refused. A price records no quantity change and no recognition.

`ValuationEngine::value(state,accounts,currency,on)` reads an account scope on
one day and writes nothing. Each account is an external cash account in a
currency or a position's quantity account; any other account, such as an
internal one, is refused. A cash account shows the balance live recognitions
post through `on`, in its own currency. A position takes the latest price on
or before `on`, in any currency, whose basis equals the security's quantity
basis on `on`; on one day a price in `currency` wins (ruling G4 on #32). Its
value is quantity times price, rounded half to even to the price currency's
exponent, with the exact product minus that value as the remainder. A price on
another basis gives no computed value: the position is
`Unknown(BasisMismatch)`, naming the latest such price. With no price it is
`Unknown(NoPrice)`. Either way, `reported` shows the market value of the
latest snapshot that lists the position as an assertion. `known` is the cash
plus the computed values in `currency`, and `unknown` lists the positions with
none. `source_total` is the latest snapshot total on or before `on` whose
scope is exactly `accounts`. It is never added to `known`.

The CUR-018 household aggregate (the household aggregate checkpoint in C09)
values a position's quantity account with the same price choice and
rounding, and converts the value with its own freshness rules.

CUR-023 converts cash and computed values in another currency with
`FxEngine::rate(state,from,currency,on)`. The converted value is the amount
times the rate, rounded half to even to `currency`'s exponent, with the exact
product minus that value as the remainder. A computed value converts after its
own rounding, so the price currency's value is what converts. `converted`
names the rate's observation and its observed day. Without a rate, cash keeps
no converted value and `unconverted` lists its account apart from `unknown`,
and a position is `Unknown(MissingRate)`, naming the price. Neither counts in
`known`. The valuation has no evaluation instant, so it labels no rate's age.
Source totals and reported market values never convert.

`ValuationEngine::allocation(&AccountValuationV1)` gives each security's
computed value in `currency` and its share of `known` as a `Fraction`: the
fraction equal to N/10,000 in lowest terms, where N counts hundredths of a
percent rounded half to even. It lists
apart each security with a position of unknown value.
A known subtotal that is not positive is refused.
`ValuationEngine::account_history(state,accounts)` lists the totals of the
snapshots whose scope is exactly `accounts`, and
`ValuationEngine::position_history(state,position)` the market values of the
snapshots that list the position. Both order by as-of day, then by receipt
commit, and hold only source assertions.

### CUR-021 quantity openings

```text
OpeningCohortV1 { recognition, cutoff:Date, quantity:Quantity, cost:SourceValue<Money>, acquired:SourceValue<Date> }
```

A quantity account opens through the C08 opening route,
`RecognitionEngine::adopt` with `OpeningBasisV1`, as a cash account does. Its
evidence is one snapshot holding instead of a balance row. A snapshot as of the
cutoff lists the holding for the security of the position whose quantity
account opens, and its scope covers that account. The opening amount equals the
holding's quantity. The opening posts the quantity account against a
`QuantityControl` account in the security's unit on the cutoff. It posts
nothing in a currency, so it records no opening equity, carrying amount,
purchase or cash. The planner refuses an amount that differs from the holding,
evidence that is not a holding, a holding of another security or outside the
snapshot's scope, an opening dated before the security's latest split, and a
second opening of the account. A split after a committed opening adjusts its
quantity as usual. After the opening, a trade on the account dated at or before
the cutoff is refused, as cash activity is.

A quantity account's backfill is `Trades(Vec<TradeRequestV1>)`. Its segment
replacement swaps its holdings-based opening for an earlier or same-date one
and backfills the buys and sells between the two cutoffs as trades, in plan
order. Each trade is a buy or sale of the account's position with a known
quantity side whose leg and source fall after the new cutoff and on or before
the old one; its cash side may be known or missing. The planner plans each
trade as
`InvestmentEngine::recognize` does against the prior prefix, except that the
old opening's cutoff no longer refuses it and its inclusion map no longer owns
a fact. Every other opening boundary, the cash account's included, still
applies. Each fact the old opening included moves exactly once, to a trade's
sources or to the new opening's inclusion map, and no fact moves twice. The
residual is the new opening plus the backfilled quantity on the account,
minus the old opening, in the security's unit; a nonzero residual returns
`UnresolvedResidual` and no plan. The planner refuses a new cutoff before the
security's latest live split, a trade of another position, a trade whose
quantity side is missing or falls outside the window, reinvested dividends,
security transfers and corporate actions as backfill.

A ready plan holds the new opening's records, each trade's event, legs,
`TradeV1` and recognition, then the successor segment, whose `included_activity`
lists the trades' recognitions. In the same commit it reverses, at their own
dates, every live allocation that read the position's lots on or after the new
cutoff (ruling G4 on #31): each `DisposalBasisV1` in disposal order, then each
`LotTransferV1` out of the position by departure, with the receiving position's
own allocations from the arrival. The successor's `replacement_closure` lists
the old opening, then the reversed basis recognitions, then the reversed lot
transfer recognitions. The accounting intent is `Corrections`: the old opening's
reversal with the new opening and each trade as its replacements, then one
reversal with no replacement per allocation, if any. The approved accounts must
equal every account those entries touch. The plan invalidates the prior segment,
the old opening and its legs, each reversed allocation recognition, each
reversed lot transfer and the claims the change reaches. Each reversed record
stays byte-identical; the owner adopts fresh previews, and the engine never
adopts on the owner's behalf. The operation limit counts the old opening's
entries, the new opening, each trade and each reversed allocation's entries; the
record limit counts every record. Replay restores each trade's request with its
records and derives the whole commit again. The new opening cohort keeps an
`Unknown` cost and acquisition date, and the backfilled buys become known-cost
lots in FIFO order. A new cutoff before a live split stays refused; a follow-up
handles it if a journey needs it.

The opening's segment anchors no CUR-018 position balance or balance claim for
the quantity account. Those reads add live legs to the opening, and a split
adjustment changes the quantity with no leg. `PositionEngine::query` therefore
still reports `unknown_opening` for the account, and `InvestmentEngine::holdings`
reports its quantity. The household aggregate values that quantity (the
CUR-018 household aggregate checkpoint in C09).

`InvestmentEngine::holdings` adds `opening`, the live opening of the position's
quantity account when its cutoff is on or before the read's day. It reports the
opening's recognition, cutoff and quantity, with an `Unknown` cost and
acquisition date; CUR-022 reads it as an unknown-basis cohort. Replay derives
the opening again from the prior prefix as it does any adoption, and C05 checks
the frozen entry against the recognition.

### CUR-021 security transfers

```text
PositionTransferV1 { family:AssociationId, recognition, effective:Date, quantity:Quantity, cost:SourceValue<Money> }
```

Shares that move between two of the household's accounts keep their security
identity. The owner records the move as a C07 transfer family, through
`IdentityEngine::associate`, whose every leg is in one security's unit. Each
leg posts the quantity account of a position in that security against a
`Clearing` account in that unit on the leg's own date, so the clearing account
holds the shares in transit and holds the remainder between partial arrivals.
The family must deliver every share it sends: its legs sum to zero. The last
arrival therefore posts a position's quantity account, and a split dated
inside the transit window has no plan, because a quantity posting falls on or
after its date. The family posts no cash, no purchase and no sale, records no
trade and leaves quantity control alone. Admission refuses a family that mixes
two security units or a security unit with a currency, a leg on an account
that is no such position's quantity account, a family whose legs do not sum to
zero, and a leg dated before the security's latest split, as it refuses a
trade's quantity. A row that the family's current revision allocates
to a leg (C07 bank movement lines) is the family's; a trade that binds it is
refused. Admission likewise refuses a row that a trade, adoption or opening
already binds, so the same shares never post twice.

The carrying amount stays at the source position until the owner adopts a
lot transfer (see the CUR-022 lot transfer checkpoint below), which moves
the lots' known cost with their lineage. `InvestmentEngine::holdings` adds
`transfers`, in date order: each recognition of a current transfer family that
posts the position's quantity account on or before the read's day, with the
family's identity, the leg's date, the signed quantity (positive in, negative out)
and an `Unknown` cost. Transfers across the household perimeter, changes in
beneficial ownership and a command route are out of scope. Corrections and
segment replacements keep refusing a closure that re-emits a recognition that
posts a security quantity, and admission refuses a revision of a family whose retired
recognitions post one: a later split may already have restated it.

### CUR-022 lots and FIFO basis

```text
SelectedLotV1 { lot:RecognitionId, quantity:Quantity }
LotSelectionV1 = Fifo | Explicit { acquisitions:Vec<SelectedLotV1>, attributed_choice:InterpretationV1 }
LotV1 { recognition:RecognitionId, acquired:SourceValue<CivilDateV1>, quantity:Quantity, remaining:Quantity, cost:SourceValue<Money>, remaining_cost:SourceValue<Money> }
KnownPartV1 { quantity:Quantity, carrying_cost:Money, remainder:Fraction }
UnknownBasisV1 = UnknownCost | NoLot | MissingCash | MissingQuantity | Split | UnresolvedAction(CorporateActionId) | Transfer
BasisResultV1 = Known { carrying_cost, gross_gain, fees, net_result, remainder:Fraction } | Partial { known:KnownPartV1, unknown_quantity:Quantity } | Unknown { reason:UnknownBasisV1 }
UnrealizedGapV1 = NoValue(UnknownValueV1) | UntracedQuantity | UnknownCost
UnrealizedV1 = Known { value, remaining_cost, difference } | Unavailable { reason:UnrealizedGapV1 }
```

`BasisEngine::lots`, `allocate` and `unrealized` in `investments/basis.rs`
read; they write no record, recognition or posting. The disposal basis
record holds `LotSelectionV1` and `SelectedLotV1`. The other types are read
results, and the contract schema lists them beside the CUR-021 valuation
results.
`LotSelectionV1` encodes as `{"kind":"Fifo"}` or
`{"kind":"Explicit","value":{...}}`.

`BasisEngine::lots(state,position,on)->Result<Vec<LotV1>,EngineError>` lists
the lots a position holds on `on`. A live buy whose quantity side is known and
dated by then gives a lot named by the buy's recognition, with a `Known`
acquisition date. Its cost is the cash it paid, fee included, or `Unknown` when
its cash side is missing. The opening cohort of `InvestmentEngine::holdings`
gives a lot with an `Unknown` date and cost. A buy whose quantity side is
missing gives no lot. `quantity` and `cost` stay what the lot acquired. Each
live disposal dated by `on` then consumes lots FIFO, in disposal order, taking
only lots available by its own date. A disposal is a sale, ordered by its
quantity leg's day, a split's cash in lieu, a disposal of its `fraction` on
the split's day before that day's sales, or a live lot transfer's departure,
after that day's sales; ties go by trade, event or lot transfer ID. FIFO
takes the opening cohort first, since it precedes every trade, and then buys
by date and then recognition ID. A disposal with a live adopted basis takes
exactly the lot shares its `DisposalBasisV1` records, FIFO or explicit, before
any other sale consumes lots, so a lot's remaining cost is what the carrying
amount still holds for it and later FIFO sales take what remains. In `lots`,
a cash in lieu takes its fraction only once its basis is adopted, so until
then the lots and the carrying amount both still hold that fraction's cost,
while a later disposal's preview, FIFO or explicit, already treats it as
consumed. A lot a disposal empties stays listed with nothing remaining.

Each split of the security effective by `on` multiplies the remaining quantity
of each lot acquired before its day by the split's ratio, after the disposals
before that day and in split order, and keeps the lot's remaining cost, so the
aggregate cost does not change. A lot's remaining quantity is analytical and
may hold more places than the security's exponent. When a split leaves a
remaining quantity with no decimal form within 18 places, `lots` and
`unrealized` refuse with a precision error and every later disposal previews
`Unknown` (`Split`); the read never rounds.

`BasisEngine::allocate(state,disposal:LegId,selection:LotSelectionV1)->Result<BasisResultV1,EngineError>`
previews the live disposal whose leg is `disposal`: a sale's quantity leg, or
a cash in lieu's cash leg, whose cash is the gross proceeds with no fee. Any
other leg is refused. Earlier disposals consume their lots first, whether or
not their basis is adopted (ruling G8 on #31), a cash in lieu included. Under
`Fifo` the disposal then takes lots FIFO. Under `Explicit` a sale takes each
`SelectedLotV1` quantity from the lot it names, in the order named (technical
design section 16): the choice is analytical cost attribution, not a tax-lot
election. A cash in lieu is always FIFO, and an explicit selection for one is
refused. `attributed_choice` is an owner `Interpretation` with a non-empty
reason, whose evidence is retained source evidence. The engine refuses an
explicit selection that names a lot other than a lot of the sale's position
available by the sale's date, a lot of unknown acquisition date such as the
opening cohort, a lot twice, a quantity that is not positive or exceeds what
the lot has left after earlier disposals, or quantities that do not sum to the
sale's. An explicit selection may name unknown-cost lots, and the result is
then `Partial` or `Unknown` as under FIFO. A sale with a missing cash side, an
unresolved corporate action, a missing quantity side or a transfer by its
date previews `Unknown` under any attributed selection, and the engine does
not check that selection's lots. Cost is in the carrying currency's minor
unit. A lot the disposal empties gives its exact remaining cost. A lot it
partly consumes gives remaining cost × sold ÷ remaining quantity, rounded half
to even to the currency exponent, and `remainder` holds the exact difference
as a fraction of the minor unit, so a lot's costs always sum to its original
cost; a disposal that partly consumes several lots sums their remainders. The
result is `Known` when every lot taken has a known cost: `gross_gain` is gross
proceeds (cash received plus fee) minus cost, `fees` is
the trade's fee and `net_result` is gross gain minus fees. It is `Partial`, with
no gain, when the disposal takes lots of both kinds, and `Unknown` when it
takes only unknown-cost lots (`UnknownCost`), the lots by its date do not
cover it or an earlier disposal (`NoLot`), its cash side is missing
(`MissingCash`), a trade of the position by its date has a missing quantity
side (`MissingQuantity`), a split by its date leaves a remaining lot quantity
with no decimal form within 18 places (`Split`), an unsupported corporate
action on the security is effective on or before it (`UnresolvedAction`,
naming the first such action by record ID), or a recognition other than the
position's trades, opening, split adjustments and live lot transfers' legs
posts to the quantity account by its date (`Transfer`), as a security
transfer does until its lot transfer is adopted. A disposal with a live
adopted basis previews the result its record holds.

`BasisEngine::unrealized(state,position,currency:UnitId,on)->Result<UnrealizedV1,EngineError>`
subtracts the remaining known cost of the lots on `on` from the position's
computed value, from `ValuationEngine::value` over its quantity account.
`currency` must be the carrying account's. The result is `Unavailable` when the
value is unknown (`NoValue`), when the lots' remaining quantity differs from
the quantity held, as it does while a cash in lieu has no adopted basis, or a
trade has a missing quantity side (`UntracedQuantity`),
or when a remaining lot has an unknown cost (`UnknownCost`). The difference is
analytical; it is not a realized gain, tax figure or investment return.

### CUR-022 disposal basis

```text
LotShareV1 { lot:RecognitionId, quantity:Quantity, cost:SourceValue<Money>, remainder:Fraction }
KnownDisposalV1 { carrying_cost:Money, gross_gain:Money, fees:Money, net_result:Money }
PartialDisposalV1 { quantity:Quantity, carrying_cost:Money, unknown_quantity:Quantity }
DisposalResultV1 = Known(KnownDisposalV1) | Partial(PartialDisposalV1)
DisposalBasisRequestV1 { id, disposal:LegId, selection:LotSelectionV1, gain_account:AccountId, terms:RecognitionTermsV1 }
DisposalV1 = Sale(TradeId) | CashInLieu(EventId)
DisposalBasisV1 { id, disposal:DisposalV1, selection:LotSelectionV1, result:DisposalResultV1, shares:Vec<LotShareV1>, gain_account:AccountId, recognition:RecognitionId }
```

Basis is a separate decision after the sale (ruling G1 on #31).
`BasisEngine::adopt(state,&DisposalBasisRequestV1)->Result<DecisionPlan,EngineError>`
adopts the `allocate` preview of the live disposal whose leg is `disposal`: a
sale's quantity leg or a cash in lieu's cash leg. `gain_account` is a C08
`RealizedGain` account in the carrying currency. `terms` holds the
recognition's identities, postings and dates, with no unresolved account or
opening. Every posting is on the disposal's cash leg dates. A cash in lieu's
recognition credited disposal clearing with the cash it received, so its
adoption clears that account like a sale's:

- A `Known` result debits the disposal-clearing account the sale credited with
  its gross proceeds, credits the carrying account with the cost, and credits
  the gain account with the gross gain, or debits it with a loss. A zero gain
  or cost posts nothing to its account.
- A `Partial` result debits disposal clearing and credits the carrying account
  with the known cost only, and posts no gain (ruling G3 on #31).

The sale's own postings stay as they are, so its fee stays the one expense the
trade posted. The planner refuses an `Unknown` result, a disposal with a live
adopted basis, a disposal while a later disposal of the same position (in
disposal order) has a live adopted basis (ruling G8 on #31), a gain account
with another role or currency, and a posting to any other account. A sale
whose cash side is missing previews `Unknown`, so it is refused too. A cash in
lieu that takes only unknown-cost lots previews `Unknown` and is never
adopted; later disposals still count its FIFO consumption. The plan holds a
`DisposalBasisV1` and the recognition. The record's `disposal` is
`Sale` with the sale's trade or `CashInLieu` with the cash in lieu's event. It also keeps the selection (an
explicit one with its attributed choice), the result, each lot share in the
order the disposal takes them (the lot's recognition, the quantity taken, the
cost taken or `Unknown`, and the rounding remainder of a partly consumed lot)
and the recognition. A lot's shares and its remaining cost always sum to its
original cost. `AuthoritativeRecordV1` adds `DisposalBasis(DisposalBasisV1)`,
and C04 checks its trade or event, recognition, gain account and lot
references, and an explicit selection's lot and evidence
references.

Replay restores each disposal basis's request from its records and derives the
plan again from the prior prefix; C05 then checks the frozen entry against the
recognition. A recognition that posts to a carrying, disposal-clearing or
realized-gain account needs a plan that emits it. Every correction path and
segment replacement refuses a recognition a `DisposalBasisV1` names (see the
CUR-022 realized gain role checkpoint in C08). C11 defines no change to an
adopted selection, no automatic allocation at sale time, no gains in a
reporting currency and no tax-lot elections. The CUR-021 and
CUR-022 command routes checkpoint below sends an adoption through the service.
Security transfers follow in the CUR-022 lot transfer checkpoint.

### CUR-022 trade correction

```text
RecognitionCorrectionRemapV1 += ReplacedTrade { retired_trade:TradeId, replacement_trade:TradeId, retired_disposal_bases:Vec<DisposalBasisId>, retired_lot_transfers:Vec<LotTransferId> }
```

`CorrectionEngine::replace_trade(state,revision_id,&CorrectionV1,&TradeRequestV1)->Result<DecisionPlan,EngineError>`
corrects a live trade's cost, quantity or date (ruling G1 on #25). The trade
request is a fresh trade of the same position and side. It binds the facts the
retired trade bound, each at its bound amount or as a later source revision of
its facet, and the recognition it derives is the request's one replacement.
The request has no organization remap. The planner refuses a recognition that
no trade owns, such as a split adjustment or cash in lieu, either half of a
reinvested dividend (ruling G7 on #31), a retired trade, a trade whose
quantity is dated before the security's latest split (see the CUR-022 split
correction checkpoint),
and organization records or owner values on a retired leg. The other
correction paths and segment replacement keep refusing trades. A quantity
account's segment replacement backfills new trades and reverses the same
dependent allocations (see the CUR-021 quantity openings checkpoint).

The plan holds a `RecognitionCorrectionRevisionV1` whose
`ReplacedTrade` disposition names both trades, then the new trade's event, legs,
`TradeV1` and recognition. In the same commit it reverses, at its own dates, the
recognition of every live `DisposalBasisV1` of the position whose sale or cash
in lieu is dated on or after the earlier of the two trades' first posting dates
(ruling G4 on #31), and lists each in `retired_disposal_bases` in disposal order:
by day, cash in lieu before that day's sales, then record ID. The accounting
intent is `Corrections`: the trade's reversal and replacement, then one reversal
with no replacement per listed basis, if any. C05 finds each listed basis's
recognition and checks those entries in that order. A reversed basis is no
longer current: its disposal previews FIFO again and may be adopted again; the
engine never adopts it on its own. The plan
invalidates the old recognition, its legs, each reversed basis recognition and
the claims the net posting change reaches, which includes the reversed
allocations. The old trade, its event and legs, and each reversed basis stay
byte-identical, so replay through an earlier commit still shows the adopted
result.

Replay derives the whole commit again from the prior prefix and the commit's
own records. The chain audit follows each trade correction as one edge from
the retired trade to its replacement, which starts the next edge, so a later
trade correction starts from the live tip.

### CUR-022 lot transfers

```text
LotTransferRequestV1 { id, family:AssociationId, selection:LotSelectionV1, destination:PositionId, terms:Option<RecognitionTermsV1> }
LotTransferV1 { id, family:AssociationId, source:PositionId, destination:PositionId, departure:RecognitionId, arrival:RecognitionId, selection:LotSelectionV1, shares:Vec<LotShareV1>, recognition:Option<RecognitionId> }
```

When shares move between two household positions in one security (the
CUR-021 security transfers checkpoint above), the owner adopts which lots
moved. `BasisEngine::transfer(state,&LotTransferRequestV1)->Result<DecisionPlan,EngineError>`
plans it for the current revision of the transfer family `family` names. The family
must have exactly one departure leg, out of the source position's quantity
account, and one arrival leg, into the quantity account of `destination`;
a family with partial arrivals has no plan. The two carrying accounts are in
one currency. The departure takes lots of the source that are available by
its day, after every earlier disposal of the source, adopted or not, FIFO or
as an explicit selection names them, with the same checks and rounding as a
sale (CUR-022 lots and FIFO basis). The planner refuses the departure when
those lots do not cover it, when an unresolved corporate action, a missing
quantity side or another untraced quantity posting precedes it, or when a
split leaves a quantity with no decimal form.

When a moved lot has a known cost, `terms` holds one recognition on the
departure leg's dates that debits the destination's carrying account and
credits the source's with the moved known cost. When none does, `terms` is
absent and the plan has `NoEffect` accounting. The plan records no trade and
posts nothing to a gain, disposal-clearing or clearing account, so the
carrying amount never passes through a clearing account between the two
dates. The plan holds a
`LotTransferV1` that names the family, both positions, the departure and
arrival recognitions, the selection, each lot share in the order the
departure takes them, and the recognition when there is one.
`AuthoritativeRecordV1` adds `LotTransfer(LotTransferV1)`, and C04 checks its
family, position, recognition and lot references, and an explicit selection's
lot and evidence references.

The planner also refuses a family that a live lot transfer already moves, a
lot the destination already holds, and a transfer while a disposal of the
source on or after the departure, or a disposal of the destination on or
after the arrival, has a live adopted basis or lot transfer. A disposal basis
of the source is likewise refused while a lot transfer departs the source on
or after its disposal.

`BasisEngine::lots` lists the moved lots at the destination from the arrival
day, with each lot's recognition, acquisition date and the quantity and cost
that moved; a lot of unknown cost stays unknown, and the opening cohort's lot
keeps its unknown date. A disposal of the destination dated before the
arrival cannot take them. At the source, the departure takes the recorded
shares like an adopted disposal. A live lot transfer's legs count as traced,
so previews at either position no longer report `Transfer` for them.

A lot transfer is live until a committed result invalidates it. A trade
correction (CUR-022 trade correction) also reverses every live lot transfer
out of the position that departs on or after the earlier trade date, and
then, at each destination it reaches, every live disposal basis and lot
transfer from the arrival on, in the same commit. `retired_disposal_bases`
lists the reversed bases in disposal order, and `retired_lot_transfers` lists
every reversed lot transfer by departure, including one that posted nothing.
The accounting intent reverses each basis's recognition and then each lot
transfer's recognition, when it has one, in that order.
The plan invalidates each reversed lot transfer, including one that posted
nothing. Association admission refuses a revision of a family that a live lot
transfer names (ruling G5 on #31). Replay restores each lot transfer's
request from its records and derives the plan again from the prior prefix.
Transfers across the household perimeter, between carrying accounts in
different currencies and corrections of a security transfer family are out of
scope. The CUR-021 and CUR-022 command routes checkpoint below sends a lot
transfer through the service.

### CUR-022 split correction

```text
SplitCorrectionRequestV1 { id, action:CorporateActionId, corrected:CorporateActionRequestV1, reason }
SplitCorrectionV1 { id, retired_action:CorporateActionId, replacement_action:CorporateActionId, retired_recognitions:Vec<RecognitionId>, retired_disposal_bases:Vec<DisposalBasisId>, retired_lot_transfers:Vec<LotTransferId>, reason }
```

`InvestmentEngine::correct_split(state,&SplitCorrectionRequestV1)->Result<DecisionPlan,EngineError>`
corrects the ratio or day of a security's latest live split (ruling G5 on #31).
`corrected` is a fresh split request for the same security, with the same
`prior_basis` and `resulting_basis`. The planner derives it as `act` would if
the retired split had never been recorded: its adjustments and cash in lieu
are reversed, its cash rows are released, and each position's quantity is what
live recognitions post before the corrected day. A quantity posted on or after
the retired split's day stays on the later basis: the planner refuses a
corrected day on or after such a posting, and a quantity posted on or after the
corrected day but before the retired split's day. It also refuses a split that
a later live split follows, an `Unsupported` action, a retired action, a
non-split correction, a reason that is blank, and organization records or owner
values on a retired cash in lieu leg. Correcting an earlier split, or replacing
an `Unsupported` action with split terms, is out of scope.

The plan holds a `SplitCorrectionV1` that names both actions, then
the corrected action's records as `act` gives them. `retired_recognitions`
lists the retired action's adjustments and then its cash in lieu, in record
order. In the same commit the plan reverses, at their own dates, those
recognitions and every live allocation that the trade correction rule
(CUR-022 lot transfers) reaches from each of the security's positions from the
earlier of the two split days (ruling G4 on #31): each `DisposalBasisV1` and
each `LotTransferV1`, once. `retired_disposal_bases` lists the bases, by
position and then in disposal order, and `retired_lot_transfers` lists the lot
transfers, by departure, including one that posted nothing. The accounting
intent is `Corrections`: one reversal per retired recognition, the first of
which lists every new recognition as its replacement, then one reversal per
listed basis and per listed lot transfer that moved a known cost. It is
`NoEffect` when no position held the security before either day and no
allocation depends on the split. C05 checks that the commit's reversals are
exactly the retired recognitions and then the recognitions of the listed
allocations, in that order. The plan
invalidates each retired recognition and its legs, each reversed allocation
recognition, each reversed lot transfer and the claims the net posting change
reaches, which include holdings claims over the quantity accounts.

A retired action no longer counts: lots, previews, holdings, the quantity
basis and later splits read the replacement instead, so the security keeps its
quantity basis number and prices on that basis still apply. A reversed basis
previews FIFO again and may be adopted again; the engine never adopts it on its
own. The retired action and every reversed record stay byte-identical, so
replay through an earlier commit still shows the retired split's quantities.
Replay derives the whole commit again from the prior prefix and the commit's
own records. `AuthoritativeRecordV1` adds `SplitCorrection(SplitCorrectionV1)`,
and C04 checks its action, recognition, disposal basis and lot transfer
references and allows one correction per retired action.

Manual observations and loan payments follow below. These create no institution operations.

### CUR-021 and CUR-022 command routes

```text
OperationV1::DeclareSecurity(SecurityDeclarationV1)
OperationV1::DeclarePosition(PositionV1)
OperationV1::RecordTrade(TradeRequestV1)
OperationV1::AdoptDisposalBasis(DisposalBasisRequestV1)
OperationV1::TransferLots(LotTransferRequestV1)
OperationV1::RecordCorporateAction(CorporateActionRequestV1)
OperationV1::CorrectSplit(SplitCorrectionRequestV1)
OperationV1::RecordReinvestment(ReinvestmentRequestV1)
OperationV1::ReviseSecurity(SecurityV1)
```

An owner declares and revises securities, declares positions, records
trades, reinvested dividends, corporate actions and split corrections, and
adopts disposal bases and lot transfers through the C03 service with these
tags. Each tag holds the domain request unchanged, so
the caller supplies every identity, and the command keeps the service's
authorization, preview, approval, retry and stale-head rules. The service's
`DomainPlanner` prepares each one at the verified prefix with its engine from
the checkpoints above: `InvestmentEngine::declare_security`,
`declare_position`, `recognize`, `act`, `correct_split` or
`revise_security`, `InvestmentEngine::reinvest_traced` with the audit trail,
or `BasisEngine::adopt` or `transfer`. An engine refusal returns no preview.

A security declaration or revision or a position declaration is a `Catalog`
decision, a split correction is a `Correction` decision, and every other tag
is a `Recognition` decision. A reinvestment's decision names the dividend
adoption's governing policy. The approval scope names every account the plan
posts to. A position also names its quantity and carrying accounts, and a lot
transfer names the carrying accounts of both positions, even when it moves no
known cost. Trade corrections have no tag.

Golden vectors for the nine tags are in
`fixtures/contracts/v1/specified-commands.json` and `operations.json`, with
their command digests recorded in the route contract test.

### CUR-023 currency exchange

```text
FxQuoteV1 { rate:Rate, quoted_at:TemporalValue, source }
FxFeeV1 { amount:Money, account:AccountId }
FxFeesV1 { source:Option<FxFeeV1>, destination:Option<FxFeeV1> }
FxBasisV1 = Validated(FxRateTermsV1 { quote:FxQuoteV1, increment:Money }) | Unresolved(FxUnresolvedTermsV1 { quote:Option<FxQuoteV1>, explanation })
FxRequestV1 { id, event:FinancialEventV1, source:AdoptedLegV1, destination:AdoptedLegV1, fees:FxFeesV1, basis:FxBasisV1, source_control:AccountId, destination_control:AccountId, terms:RecognitionTermsV1, interpretation, governing_policy }
FxExchangeV1 { id, event_id, source:AdoptedFacetV1, destination:AdoptedFacetV1, fees:FxFeesV1, posted, status:FxStatusV1, recognition, interpretation, governing_policy }
FxStatusV1 = Validated(FxValidatedV1 { quote, increment, exact, remainder }) | Unresolved(FxUnresolvedV1 { stated:Option<FxStatedQuoteV1 { quote, implied, difference }>, explanation })
```

`FxEngine::recognize(state,&FxRequestV1)->Result<DecisionPlan,EngineError>`
plans one currency exchange. The quote's rate is the price of one unit of
the source currency (`per`) as money in the destination currency, so its
direction is destination per source. It also holds the quote time and the quoting
source. Each leg is bound to one movement fact that no other adoption or
recognition binds. The source leg is a negative movement of an open external
account in the source currency, and the destination leg is a positive
movement of an open external account in a different currency. Each
exchange-control account (C08) is in its side's currency. `increment` is the
destination's declared cash increment: a positive multiple of the
destination unit's smallest step (ruling G6 on #32).

`fees` holds an optional fee for each side. Each fee is a
positive amount in its side's currency, smaller than its leg's movement, and
names an open `ExpenseFlow` account in that currency. A source fee is part of
the source movement, so the converted source amount is the movement less the
fee. A destination fee is withheld from the destination movement, so the
converted destination amount is the movement plus the fee. A fee in a third
currency or bound to its own movement fact is out of scope.

`basis` states how the owner asks for the exchange. For a `Validated` basis
the planner computes `exact`, the converted source amount times the quote,
and accepts the request only when the converted destination amount equals
`exact` rounded half to even to a multiple of `increment`. It never adds a
rounding posting. An `Unresolved` basis (ruling G7 on #32) is the owner's
explicit choice for amounts that do not match a quote; the planner never
picks it on its own. Its explanation is not blank and at most 256 bytes. Its
quote, when stated, passes the same quote checks and is kept as a source
assertion: the record keeps the destination amount it implies (the converted
source amount times the quote) and the difference (the converted destination
amount minus the implied amount). Without a quote the difference is unknown.
An unresolved exchange states no validated or implied rate.

A ready plan posts one recognition: the source account credited against the
source exchange-control account, the destination account debited against the
destination exchange-control account, and each fee once to its expense
account. Each control posting takes its side's converted amount. Each unit
sums to zero, so C05 freezes one entry, and the two amounts never offset each
other. The planner refuses a posting to any other account or in another unit
than its account's, and a leg at or before a supported opening's cutoff. The
plan holds the event, both legs, an `FxExchangeV1` and the recognition. The
record keeps its fees, `posted` (the converted destination amount) and its
status; a validated status keeps `exact` and `remainder` (`exact` minus
`posted`). `AuthoritativeRecordV1` adds
`FxExchange(FxExchangeV1)`, and C04 checks its event, legs, sources,
recognition, quote units, fee accounts and policy references.

Replay restores each exchange's request, fees and basis from its records and
derives the plan again from the prior prefix, so it refuses a record whose
version, fees, status or derived amounts differ; C05 then checks the frozen
entry against the recognition. Every correction path and segment replacement refuses an
exchange recognition, or a closure that includes one. An exchange's quote
never converts a balance; reporting conversion reads only dated rates (the
CUR-018 household aggregate checkpoint in C09), and FX gain or loss belongs
to no leaf. The CUR-023 command route checkpoint below sends an exchange
through the service.

### CUR-023 FX rates

```text
FxRateV1 { observation, rate:Rate, observed:TemporalValue, venue, precision:u8 }
FxRatesV1 { id, receipt, rates:Vec<FxRateV1> }
```

A dated FX rate is evidence, apart from any exchange (ruling G2 on #32). The
C07 `SyntheticRates` profile parses one rates file into a receipt and one
`Valuation` observation and product per row.
`EvidenceEngine::publish(state,&ValidatedEvidenceBatchV1)` publishes them with
an `FxRatesV1` and `NoEffect` accounting, through the service's
`PublishImport` route.
`AuthoritativeRecordV1` adds `FxRates(FxRatesV1)`, and C04 checks its
receipt, observation and unit references.

Each rate prices one unit of the base currency, its `per`, as money in the
quote currency, and keeps the day observed, the venue and the decimal places
the venue quotes. The planner refuses a base equal to its quote, a unit
that is not a declared currency with the row's code, a rate that is not
positive, a rate with more places than its precision, a precision beyond 18,
and one pair observed twice on one day in one file. Replay derives the record
again from the prior prefix and the commit's own observations, so a forged
rate, day or venue is refused. Rates compare with their rows in normalized
form, as history returns them.

`FxEngine::rate(state,base,quote,on:Date)->Result<Option<FxRateV1>,EngineError>`
returns the latest rate for exactly that pair observed on or before `on`,
ordered by observed day, then by the commit of its receipt. It never inverts a
rate for the reverse pair and never reads an exchange's quote. The household
aggregate converts another currency's amount with it (the CUR-018 household
aggregate checkpoint in C09), and account valuations convert cash and prices
with it (see CUR-021 prices and valuation).

### CUR-023 command route

```text
OperationV1::RecordFxExchange(FxRequestV1)
```

An owner records a currency exchange through the C03 service with this tag.
The tag holds the domain request unchanged, so the caller supplies every
identity, and the command keeps the service's authorization, preview,
approval, retry and stale-head rules. The service's `DomainPlanner` prepares it
with `FxEngine::recognize` at the verified prefix. Its approval scope names
every account its recognition posts to as a `Recognition` decision. An engine
refusal returns no preview.

Rates and holdings snapshots have no tag of their own. The trusted host
publishes a `SyntheticRates` or `SyntheticHoldings` batch through
`PublishImport` (C03 bounded evidence intake), and `EvidenceEngine::publish`
plans it like a movement batch. Once a rates import commits, the household
aggregate converts another currency's amount with its rates.

Golden vectors for the tag are in
`fixtures/contracts/v1/specified-commands.json` and `operations.json`, with
their command digests recorded in the route contract test.

### CUR-024 manual observations

```text
ManualPositionV1 { id, prior_observation:Option<ManualObservationId>, component, amount:Amount, as_of:TemporalValue, method, evidence:Vec<RecordId>, ownership_share:SourceValue<Fraction> }
ManualObservationV1 { id, revision:RevisionV1<ManualObservationId>, component, amount, as_of, method, evidence, ownership_share }
```

`ManualEngine::observe(state,&ManualPositionV1)->Result<DecisionPlan,EngineError>`
records an owner's dated observation of one asset or liability. The plan holds
one `ManualObservationV1` with the request's values, no
invalidations and `NoEffect`. Its revision (C02) follows the request's prior
observation, or starts a new chain when the request names none. An observation
never posts or anchors an opening. `AuthoritativeRecordV1` adds
`ManualObservation(ManualObservationV1)`.

The amount is in the source's convention, so a liability's amount is the
positive amount owed. Any sign, including zero, is accepted. The planner
refuses:

- a component that is not declared, not external, `Closed`, or in a security
  unit;
- an amount in another unit than the component's, or beyond its exponent;
- an as-of value that is not a civil date, and a blank method;
- an evidence ID that names neither an import receipt nor an observation
  version, or that repeats;
- a known share below zero or above one;
- a known share whose value differs from the share that governs the component
  on the as-of date. The governing perimeter's entry for its account decides,
  or the catalog share when the perimeter is `NotSet`. A known perimeter that
  leaves the account out refuses every known share. An unknown perimeter
  accepts any known share, and a share that is not `Known` is always
  accepted;
- a prior observation that is not a current observation of the same
  component, that is, one that another observation already replaces; and
- an ID that another record already uses.

Replay admits an observation only when `observe` at the prior prefix derives
the same record. Storage references the component and the evidence, and checks
the revision chain once (C02).

The position query (C09, the CUR-018 position selection, labels and
aggregate checkpoints) reads each current observation on or before the
requested date. A component with no source candidate selects its latest
observations when their amounts agree, before the anchored balance, and
labels them with the governing freshness threshold that names the
component. `manual_assertions` names those latest observations, selected or
in conflict, and `unlisted` counts the rest. A liability's observation
subtracts from the aggregate as an amount owed and moves no income or expense
account. The
aggregate counts a selected observation with a known share at the share that
governs the requested date; admission checked that share only against the
as-of date. A selected observation whose share is not `Known`
leaves its component out of the aggregate with `unknown_ownership`, even
under a known perimeter entry or catalog share (ruling G4 on #33). The
CUR-024 command routes checkpoint below sends an observation through the
service.

### CUR-024 known loan payments

```text
LoanAmountV1 = Known(Money) | Unknown
LoanInterestV1 { account:AccountId, amount:LoanAmountV1 }
LoanFeeV1 { account:AccountId, amount:Money }
LoanPortionsV1 { principal:LoanAmountV1, interest:LoanInterestV1, fees:Vec<LoanFeeV1> }
LoanPaymentV1 { id, loan, event:FinancialEventV1, cash:AdoptedLegV1, principal_leg:Option<AdoptedLegV1>, portions:LoanPortionsV1, unresolved_account:Option<AccountId>, terms:RecognitionTermsV1, interpretation, governing_policy }
LoanPrincipalLegV1 { leg_id:LegId, source:Option<SourceFacetBindingV1> }
LoanUnresolvedPortionV1 { account:AccountId, amount:Money }
LoanPaymentRecordV1 { id, loan, event_id, cash:AdoptedFacetV1, principal_leg:Option<LoanPrincipalLegV1>, portions, unresolved:Option<LoanUnresolvedPortionV1>, recognition:RecognitionId, interpretation, governing_policy }
```

`LoanEngine::recognize(state,&LoanPaymentV1)->Result<DecisionPlan,EngineError>`
plans a loan payment whose principal, interest and fees are known. `loan`
names the loan's component. `portions` holds the principal, which posts to
the loan's account, and the interest and each fee, which post to an
`ExpenseFlow` account. `LoanAmountV1` serializes as `SourceValue`'s `Known`
and `Unknown` states. The plan holds the event, the cash leg, the principal
leg when the principal is not zero, one `LoanPaymentRecordV1` and
one `Activity` recognition, with no invalidations. `AuthoritativeRecordV1` adds `LoanPayment(LoanPaymentRecordV1)`.
The CUR-024 command routes checkpoint below sends a payment through the
service.

The recognition credits the cash account by the payment, debits the loan by
the principal and debits each interest or fee account by its amount. Two
portions on one expense account post once, as their sum, on the cash leg's
dates. The loan's posting takes the principal leg's dates. Each unit sums to
zero. The cash leg binds exactly one movement row. The principal leg binds the
lender's movement row when the request names one; otherwise it binds none, and
the owner's adoption is its authority (ruling G6). The record keeps the
portions, so principal never reads as spending and interest never reads as
debt reduction. Interest that the lender charges to the loan balance stays
ordinary activity adoption against an expense account.

The planner refuses:

- a loan that is not an open external liability in a currency unit;
- a cash leg on the loan, on an internal account, in another unit than the
  loan's, or with a movement that is not negative;
- a cash or lender row that an adoption, an opening's inclusion map or a
  recognition already binds;
- known portions that do not sum to the payment, or a negative portion;
- a principal leg that is missing for a principal that is not zero, present for
  a zero principal, or whose movement differs from the principal;
- an interest or fee account that is not `ExpenseFlow`, and a posting to an
  account the portions do not name;
- a posting or leg on an account dated at or before the cutoff of that
  account's opening (C08);
- an amount beyond its unit's exponent.

Replay admits a payment only as the plan `recognize` derives again from the
prior prefix, from the request its record, event, legs and recognition
restore. C05 checks the frozen entry against the recognition. Storage
references the loan's component, the event, both legs, their rows, the
interest and fee accounts and the recognition, and lets each leg be adopted
once.
Every correction route refuses a payment's recognition, as it refuses a
trade's quantity, except the owner's resolution of an unresolved portion
below (ruling G8). A segment replacement issues each closure recognition again
through that same correction check, so it refuses one that includes a
payment.

### CUR-024 unknown loan payment portions

A payment's principal, its interest or both may be `Unknown` (technical design
section 8). The loan then moves only by a principal the owner states, never by
a guess. The unknown portion is the payment minus the known portions. It posts
to the account `unresolved_account` names, which must be an open
`UnresolvedEquity` account (ruling G7 on #33), on the cash leg's dates. The
record's `unresolved` names that account and the amount, and each unknown
portion stays `Unknown`. An unknown principal posts nothing to the loan and
has no principal leg. A payment whose portions are all known has no
`unresolved` entry. Replay restores `unresolved_account`
from `unresolved`.

The planner also refuses:

- an `Unknown` portion when the known portions already equal or exceed the
  payment, such as a known principal of the whole payment with unknown
  interest;
- an `Unknown` portion with no unresolved account, or with an unresolved
  account that is not `UnresolvedEquity`; and
- an unresolved account named when every portion is known.

The position query (C09) lists `unresolved_loan_payment` in `missing_inputs`
for a component whose amount is its anchored balance when a payment on it has
an `unresolved` entry and its cash leg's effective date is after the anchor's
cutoff and on or before the requested date, or is not a civil date. The
aggregate omits that component with the same reason. A selected source balance
or manual observation is unaffected: it reports what its source asserted. A
payment whose recognition is reversed no longer counts.

### CUR-024 resolving an unresolved loan payment portion

`CorrectionEngine::resolve_loan_payment(state,revision_id,&CorrectionV1,&LoanPaymentV1)->Result<DecisionPlan,EngineError>`
plans the owner's later decision about a payment's unresolved portion
(ruling G8 on #33). It is the CUR-016 leg correction with a loan payment in
place of the adoption. The correction names the live payment recognition and
one replacement. The request is a fresh payment with a new event, new legs and
new IDs, and the replacement is the recognition `recognize` derives from it
once the retired recognition no longer binds its facts. The new payment:

- pays the same loan, with a cash leg on the same account, of the same
  movement and on the same dates, that binds the same cash row;
- binds the lender's row the retired principal leg bound, if any;
- keeps the retired interest account and each retired fee in order, keeps
  each known amount, gives each `Unknown` portion a known amount, and may add
  fees after the retired ones.

`recognize`'s own rules then require the portions to sum exactly to the
payment, so the new amounts sum exactly to the unresolved portion, and the
new record has no `unresolved` entry.

A ready plan holds a `RecognitionCorrectionRevisionV1` whose
`ReplacedLegs(LoanPayment(ReplacedLoanPaymentV1 { retired, replacement }))`
disposition names the retired and the new payment record, then the new
payment's records. Its
accounting intent is `Corrections` with one correction, so C05 reverses the
original once at its own dates and adds the replacement at its dates: the
unresolved amount leaves the `UnresolvedEquity` account, the principal reduces
the loan, and interest and fees reach their expense accounts. The plan
invalidates the original recognition, its legs and the claims the change
reaches. The old payment, event, legs and recognition stay byte-identical.

The planner refuses a payment with no `unresolved` entry, a resolved payment, a
reversed recognition, any `remapping`, organization records or owner values on a
retired leg, and every dependent family the leg correction refuses. Replay
derives the whole commit again from the prior prefix, so it refuses a commit
whose amounts do not sum exactly or whose revision names another record. The
chain audit follows each resolution as one edge from the retired payment to the
new one.

### CUR-024 command routes

```text
OperationV1::RecordManualPosition(ManualPositionV1)
OperationV1::RecordLoanPayment(LoanPaymentV1)
```

An owner records a manual observation or a loan payment through the C03 service
with one of these two tags (ruling G1 on #33). Each tag holds the domain request
unchanged, so the caller supplies every identity, and the command keeps the
service's authorization, preview, approval, retry and stale-head rules. The
service's `DomainPlanner` prepares an observation with `ManualEngine::observe`
and a payment with `LoanEngine::recognize` at the verified prefix. An
observation posts nothing, so its approval scope names its component's account
as an `Interpretation` decision. A payment's approval scope names every account
its recognition posts to as a `Recognition` decision. An engine refusal returns
no preview.

Golden vectors for both tags are in
`fixtures/contracts/v1/specified-commands.json` and `operations.json`, with
their command digests recorded in the CUR-024 contract test. Two clients that
send the same bytes get the same preview and the same result. The native and CLI
clients (#47, #48) send these bytes; this route adds no transport (ruling G2).

<a id="c12"></a>

## C12: Portable planning, owners CUR-025–028

CUR025 implements the commitment/calendar subset in [portable commitments](../portable-commitments.md). `CommitmentV1` additionally retains `series_generation:u32`, `calendar_data:Box<ForecastCalendarDataV1>`, and `supersession:Option<CommitmentSupersessionV1 { prior_version:u32,prior_generation:u32,from_ordinal:Ordinal,not_before:CivilDateV1,remaps:Vec<OccurrenceRemapV1 { old:OccurrenceKeyV1,new:Option<OccurrenceKeyV1> }> }>`. `not_before` is the immutable exact inclusive predecessor boundary: the maximum of the inherited boundary, the nominal prior cutoff date, and one civil day after each still-active pre-cutoff exception. An unrepresentable successor fails visibly. Every revision must start at or after this bound; later transitions inherit it. `CalendarEngine::new(zone:&str,version:&str,retained_tzif:&[u8])` validates the bounded retained bytes; its `expand(&self,commitment,start,months)` uses only that exact evidence. `CommitmentEngine::new(calendar)` holds one calendar and `CommitmentEngine::with_calendars(calendars:Vec<CalendarEngine>)` holds several; either supplies the pure `set(&self,state,commitment)`, `expand_history` and `occurrence`, which expand each revision only with the calendar whose `calendar_data()` equals the revision's `calendar_data`, and refuse with `UnsupportedVersion` when the engine holds none; `resolve_occurrence` resolves explicit retirement/remapping across immutable accepted revisions. `set` refuses an ID that names a record, reads the revision it replaces with `records().current(identity)`, and invalidates that revision. In the same commit it invalidates each match of the commitment, read with `records().matches_of(identity)`, whose planned leg the revision removes or moves to another account or sign. It resolves each match's stored key under the history that ends with the new revision. The occurrence's planned legs are a `Replace` exception's legs for its ordinal when it has some, and otherwise the legs of the latest revision of its active key's generation. The revision invalidates a match when none of those legs has its `planned_leg` ID, when that leg's account differs from the account of the economic leg the match stores, or when the sign of that leg's base amount differs from the sign of the stored leg's movement; a zero base amount counts as a changed sign. A skip or retirement makes a match inactive without invalidating it. `expand_history` and `resolve_occurrence` take one commitment's revisions, oldest first, as `records().revisions(identity)` gives them. This adds no matching allocations, forecasts or accounting authority.

Files: `crates/currents-planning/src/{commitments,calendar,scenarios,forecast,compare,recurrence,variable}.rs`, `crates/currents-domain/src/{matches,suggestion_inputs}.rs`, and the routes, replay and forecast inputs in `crates/currents-service/src/{planner,replay,forecast_inputs}.rs`.

`CommitmentV1` records all design section 9 fields: its own ID and its `revision:RevisionV1<CommitmentId>` (C02), amounts, typed account legs, due/settlement rules, recurrence, calendar data, start/end/exceptions/provenance. `PlanningAmountsV1 = Nominal(Money) | Range(PlanningRangeV1 { low:Money,base:Money,high:Money })`; a commitment, each planned leg and each forecast assumption holds one. `CommitmentV1.payment:Option<CardPaymentRuleV1>` says how a card payment's amount is set: `Fixed` uses its legs' amounts, and `StatementBalance(StatementDayV1 { statement_day:u8 })` uses the card's purchases in each statement period. Calendar validation, and so `CommitmentEngine::set`, refuses with `InvalidReference` naming `payment` a `CardPayment` with no rule, a rule on any other kind and a `statement_day` outside 1 to 31. A statement day past a month's end is that month's last day. `RecurrenceV1` is tagged by cadence, and each cadence holds only the fields it uses: `Once`, `Daily { interval }`, `Weekly { interval }`, `Monthly { interval,day }` and `Annual { interval,month,day }`. A monthly or annual occurrence without a `day`, or an annual one without a `month`, keeps the anchor's. `PlanningExceptionV1 { ordinal,action,reason }` changes one occurrence, and its `action` is tagged: `Skip` removes the occurrence, and `Replace(PlanningReplacementV1 { due_date:Option<CivilDateV1>,legs:Vec<PlannedLegV1> })` moves it to `due_date` when one is given and swaps in `legs` when they are not empty. Calendar validation refuses a `Replace` with neither, naming `exceptions.action`, and a refusal in its legs names `exceptions.action.legs`. `OccurrenceKeyV1 { commitment_id,series_generation,ordinal }`, whose `commitment_id` is the commitment's identity; `OccurrenceV1 { key,version,legs,due_date,settlement_range }`; `OccurrenceMatchV1 { id:OccurrenceMatchId,occurrence,planned_leg,economic_leg,allocation_version,amount,inclusion,pending }`. `CommitmentEngine::set(state,&CommitmentV1)->Result<DecisionPlan,EngineError>`; `CalendarEngine::expand(commitment:&CommitmentV1,start:Date,months:u8)->Result<Vec<OccurrenceV1>,EngineError>`; months only1/3/12 for product forecasts. `MatchEngine` lives in `currents-domain`, because conserving allocations needs the live-leg and correction rules the domain keeps to itself. `MatchEngine::set(state,&OccurrenceMatchV1,occurrence:&OccurrenceV1,key:ActiveKey)->Result<DecisionPlan,EngineError>` conserves per-leg actual and expectation allocations. The match names the occurrence's active key. The economic leg must be posted and live, or pending with no expiry or posted adoption consuming it, and `pending` must say which. A pending leg whose adoption holds more than one leg on its account is refused on `economic_leg`; the owner matches that payment once it posts. It must sit on the planned leg's account, so a transfer's sending leg never satisfies its receiving expectation, and the allocation shares the leg's unit and direction. All active matches on one leg together allocate no more than the leg moves. A match with the same occurrence, planned leg and economic leg must give the next `allocation_version` and invalidates the one before it. A next version with amount zero releases the match: the zero amount must be in the leg's unit, has no direction to check, and allocates nothing. A zero version is not active, but when no active match holds its occurrence, planned leg and economic leg, the zero version with the highest `allocation_version` that is not invalidated, names that planned leg and has a stored key `key` maps to the match's key is the prior, so the next match of that charge gives the next version and invalidates it. A zero amount with no active prior is refused on `amount`. A stored match decides no starting inclusion, so its `inclusion` is `Unknown`. When a posted adoption replaces a pending one and has exactly one live leg on the hold's account and in its direction, a match on the hold moves to that leg, with the posted amount when it allocated the whole hold. The moved matches, in ID order, allocate no more than the posted leg leaves after its own matches, and a match on that leg is the moved allocation's next version. When the posting has several such legs, the match stays on the hold, unresolved, with `Unknown` inclusion, and counts against each of those legs, until a match on one of them versions it; when it has none, the match is released. A match is active until it is invalidated or its leg is reversed or expires; an expiry releases the match and leaves the commitment. No leg's active matches ever allocate more than it moves, whatever revisions, postings and corrections came before: each match takes at most what its leg has left, matches on their own legs first and then moved ones, each in ID order, and the unresolved matches of one hold together take at most what its posted legs have left. A match with nothing left is not active. `set` and `inclusion_map` also take `key:ActiveKey`, which maps a stored key to its active key and which the service builds from the commitment's revisions with `resolve_occurrence`. A match whose occurrence a later revision remaps counts against the active key, and its next version names that key. A match whose occurrence a revision skips or retires is not active, so its leg is free for another match. `MatchEngine::inclusion_map(state,&StartingBoundary { kind:BalanceKindV1,as_of,basis },key)` gives each active match with `pending` and `inclusion` decided at the boundary: a posted or statement balance holds the posted legs dated by its day and no pending leg, an available balance leaves a pending leg dated by then `Unknown`, and so is a match on a posted leg whose hold is dated by then and whose posting is not, however the match came to name that leg, and other kinds leave every leg `Unknown`. `MatchEngine::consume(occurrence,planned_leg,map,as_of)` splits one planned leg's matched amount into the part the starting amount holds, the posted part applied once after the boundary, the pending exposure and the unknown alternative, and gives the residual, never past zero, the variance beyond the expectation, and whether the occurrence is overdue. A partial payment leaves a fixed or variable leg open, and an overdue occurrence stays one open expectation rather than a charge on each later day. The service builds `occurrence` from the commitment's revisions, `records().revisions(identity)`, with `CommitmentEngine::occurrence`, which resolves the match's key to the active key and expands that one occurrence with the calendar from `Service::retained_calendar`. It does this when it plans the command and again when it replays the record, as it does for a commitment. The same domain module decides each match's `inclusion` against the starting boundary, which the service uses when it gathers a run's `matches` and `inclusion_map`. Planning keeps occurrence expansion and resolution, and the domain never expands a calendar.

`ForecastRequestV1 { basis,start,months,commitment_versions,assumption_versions,scenario }`, where each `CommitmentVersionV1 { identity,version }` names one commitment revision, each `AssumptionVersionV1 { identity,version }` names one forecast assumption revision, `scenario` names a scenario's identity (`ScenarioV1` keeps each revision on the C02 shape), `ScenarioV1.commitments` names commitment identities and `ScenarioV1.assumptions` names assumption identities; `ForecastAssumptionV1 { id,revision:RevisionV1<AssumptionId>,account,category,dates,exclusions,amounts,provenance }` keeps each revision on the C02 shape; `ForecastRunV1 { id,request,expanded_inputs,algorithm_version,outputs }`; `ForecastEngine::run(request:&ForecastRequestV1,inputs:&ExpandedForecastInputsV1)->Result<ForecastRunV1,EngineError>`; `ForecastEngine::save(state,&ForecastRunV1)->Result<DecisionPlan,EngineError>`; `ForecastEngine::compare(saved:&ForecastRunV1,current:&ForecastRunV1)->Result<ForecastComparisonV1,EngineError>` (CUR-027 comparison route). Outputs include daily per-account amounts/min/date, unknowns/omissions, inclusion maps, assumptions, variants and matching conflicts. Planning has no AccountingAdapter/native-storage dependency. `RecurrenceEngine::suggest(inputs:&RecurrenceInputsV1)->Result<Vec<RecurrenceProposalV1>,EngineError>`; `VariableRateEngine::suggest(inputs:&VariableRateInputsV1)->Result<VariableAssumptionV1,EngineError>` follow exact deterministic design section 9 thresholds. Proposals cannot mutate commitments.

The service gathers a run's `ExpandedForecastInputsV1` from its verified state, and `run` takes no `DomainState`. `commitments` and `assumptions` hold the requested versions. `occurrences` holds their `CommitmentEngine::expand_history` over the request's horizon, with each generation's calendar from the service's retained-calendar source. `starting_positions` comes from `PositionEngine` (design section 6). The service's domain engines also decide which actual and pending legs each starting amount includes and which occurrences those legs match, for `inclusion_map` and `matches`, and `MatchEngine::consume` gives each planned leg's `consumptions`. Planning therefore computes no position, pending exposure, inclusion or match allocation itself, and depends only on `currents-types`.

`ExpandedForecastInputsV1 { scenario,commitments,occurrences,assumptions,starting_positions,matches,consumptions,assumption_actuals,unclassified_legs,units,calendar_data }` holds the scenario revision the request reads in `scenario`, and `units` holds the catalog definition of each unit in an assumption's amounts. `calendar_data` lists the calendar of the last revision of each series generation in each named commitment's history up to its named version, sorted by time zone, then time-zone data version, then digest, once each. It lists a generation's calendar even when that generation has no occurrence in the horizon. `ForecastStartingPositionV1 { account,as_of,amount:SourceValue<Money>,selected_basis,inclusion_map,uncertainty }` labels its position with `StartingUncertaintyKindV1` values: `UnknownAmount`, `UnknownOwnership`, `UnknownInclusion`, `UnitMismatch` and `BoundaryBeforeStart`. `PlannedLegConsumptionV1 { occurrence,planned_leg,expected,included,applied,pending,unknown,residual,variance,overdue }` holds one planned leg's `MatchEngine::consume` result at its account's boundary.

The service gathers each day's actual variable spending with the suggestions' variable-spending leg filter (`suggestion_inputs::variable_legs`), which drops transfer legs, linked refund legs and legs a commitment matches. For each input assumption whose account has a starting position, each of the account's filtered legs in the assumption's category and outside the starting amount, dated on or before the horizon's last day and inside the assumption's `dates`, and not in its `exclusions`, becomes one `AssumptionActualV1 { assumption,leg,date,amount }`, where `assumption` is the assumption's identity. As for a match at a posted or statement boundary, the starting amount holds no pending leg and no leg dated after `as_of` on the boundary's basis. An assumption with no category reads the legs with no known category instead. The filtered legs with no known category in those dates become `UnclassifiedLegV1 { account,leg,date,amount }`, once per leg. `assumption_actuals` is in assumption, date and leg order, and `unclassified_legs` is in leg order.

`ForecastEngine::run` gives a `Base`, a `Downside` and an `Upside` output, in that order. Its days run from `request.start` to the date `months` calendar months later, clamped to the end of a shorter month, both inclusive, with the month arithmetic of `CalendarEngine::expand`. It covers every account on a planned leg of an input commitment, exception legs included, and every account with a starting position. An account with no starting position is in `omitted_accounts`. An account whose starting amount is not `Known`, or whose labels hold `UnknownAmount`, is in `unknown_accounts`. Neither kind gets daily balances or a minimum.

An account's labels are its starting position's, plus `UnknownInclusion` when one of its consumptions has a nonzero `unknown` amount and `UnitMismatch` when one is in another unit than its starting amount. `starting_position_uncertainty` lists them as `StartingUncertaintyV1 { account,kind }`. An account labeled `UnknownOwnership`, `UnknownInclusion` or `UnitMismatch` has an `Unknown` balance on every day and an `Unknown` minimum. `BoundaryBeforeStart` changes no balance.

Every other account has an `Unknown` balance on each day before its `as_of`. From `as_of` on, a day's balance is the starting amount plus every move dated after `as_of` and on or before that day. A consumption's `applied` and `pending` amounts move on the day after `as_of`, and its `included` amount is already in the starting amount. A residual whose planned leg's base date is on or before `as_of` is overdue: it moves no balance, and `overdue` lists its occurrence once. Any other residual moves on its planned leg's date in the variant, or on the day after `as_of` when that is later.

A planned leg's settlement range is the range expansion resolves into its `settlement`, unless that range is just the occurrence's `due_date`, in which case the leg settles in the occurrence's `settlement_range`. A leg that repeats its commitment's rule therefore settles in the commitment's range, and a receiving leg two days after the due date settles two days after it. A leg's base date is the occurrence's `due_date` clamped into the leg's range. `Expense`, `Income` and `CardPurchase` legs are external. `Base` gives every leg its base amount and base date. `Downside` gives an external leg its range's `low`, the larger outflow or the smaller inflow, dates an external outflow on its range's earliest day and an external inflow on its latest; `Upside` gives the `high` and the opposite dates. An external leg whose base date is before the start keeps it, and any other external leg settles no earlier than the start. Every other leg keeps its base amount and date in all three, so each transfer leg keeps its own base amount and date in every variant. A leg's base amount is its `Nominal` amount or its range's `base`, and it is in the leg's account's unit. A sending leg's base amount is negative and a receiving leg's is positive. A transfer within one unit moves one amount out of one account and into another. A transfer between two units states each leg's amount in its own unit and uses no exchange rate. A residual in a variant is the leg's amount there less its `included`, `applied`, `pending` and `unknown` amounts, never past zero; a leg whose amount equals its `expected` keeps its input `residual`. The variants are coherent household assumption sets, not bounds for each account, so one account can end better off in the downside. `opposite_accounts` names each account whose balance on the horizon's last day is higher in `Downside`, or lower in `Upside`, than in `Base`, and is empty in `Base`.

In each variant, a `StatementBalance` payment's receiving leg, on the card, moves the variant's sum of `CardPurchase` amounts on the card dated in its statement period, negated, and its sending leg moves that sum. The period runs from the day after the previous statement day through the last statement day on or before the payment's `due_date`, limited to the horizon, because purchases before the start are in the starting amount. A payment whose period ends before the start has an empty period, starting after it ends, and an amount of zero. `derived_payments` gives `DerivedPaymentV1 { occurrence,amount,period:DateScope }` for each such payment, with the receiving leg's amount and the limited period.

`spending` gives `ForecastSpendingV1 { account,amount:SourceValue<Money> }` for each account with an external outflow leg or a `DebtPayment`'s paying leg: the external outflows in the variant dated in the horizon, as a positive amount. A card purchase counts on the card, and a card payment or a transfer never counts. A `DebtPayment`'s paying leg is its first outflow leg, and each other leg is on the loan account and is principal. Its legs keep their base amounts and dates in every variant. The interest is the rest of the payment after its principal, and it counts on the paying account. `unknown_principal` lists each `DebtPayment` occurrence with no leg besides the paying one, and one dated in the horizon leaves its account's spending `Unknown`. Market values and exchange rates stay at the saved basis, and each balance stays in its account's unit.

`minimum_balances` gives each account's lowest balance and the first day it occurs, or `Unknown` when any day's balance is unknown. `coverage` holds one `CoverageV1` over the horizon on the `Effective` basis: `Complete` when every covered account has a known balance on every day, `Unknown` when no account has one on any day, and `Partial` otherwise. `inclusion_maps` joins the starting positions' inclusion maps, and `matching_conflicts` names each input match whose `inclusion` is `Unknown`. `assumptions` gives a `ForecastAssumptionStatusV1 { assumption,status }` for each assumption identity the scenario names: `Listed` when an input revision has that identity and `Missing` otherwise.

Each assumption spends its monthly amount as a daily rate. Its amount in a variant follows the external-outflow rule: `low` in `Downside`, `high` in `Upside` and `base` in `Base`, as a negative journal-sign outflow. Each month the horizon touches splits that amount over all of the month's days by `rounding::largest_remainder` with equal weights, at its unit's exponent or the amount's own scale when that is larger, so a tie goes to the earlier day. A day gets its share when it is after its account's `as_of`, on or before the horizon's last day and inside the assumption's `dates`; the first such day gets a full share, and days on or before `as_of` get none because the starting amount holds them. A day's actual is the sum of the assumption's `assumption_actuals` dated that day. Its residual is the share less the actual, never past zero, and moves the balance that day; the actual beyond the share is the day's variance and never reduces another day. An actual in the other direction from the share, such as a refund, consumes none of it and is all variance. Each actual moves the balance on its own date, or on the day after `as_of` when its date is not after it, such as a pending leg's; such an actual consumes no share, because its day has none. `spending` counts each residual and actual dated in the horizon on the assumption's account. An assumption's account is covered, so one with no starting position is in `omitted_accounts` and spreads nothing. An assumption whose amount is in another unit than its account's starting amount or one of its actuals labels the account `UnitMismatch` and spreads nothing. `variable_days` gives `VariableDayV1 { assumption,account,category,date,share,actual,residual,variance }` for each assumption and each day that gets a share, in assumption and date order. `variable_warnings` lists each `unclassified_legs` leg once, in ID order. `ForecastVariantV1` is `Base`, `Downside` or `Upside`.

A run records `algorithm_version` 1 and keeps its calendars in `expanded_inputs.calendar_data`. Its commitments share one time zone and may differ in time-zone data. Its `id` is a version 8 UUID from the SHA-256 of the request and inputs, so equal inputs give an equal run. `run` refuses these inputs with `InvalidReference`:

- no commitment, naming `commitment_versions`;
- commitments in different time zones, or one whose identity the scenario does not name, naming `commitments`;
- a calendar list that is unsorted, repeats an entry, lacks an input commitment's calendar data or holds another time zone, naming `calendar_data`;
- an assumption whose identity the scenario does not name, naming `assumptions`;
- an actual whose assumption is not an input, naming `assumption_actuals`;
- an assumption whose unit has no definition in `units`, naming `units`;
- an occurrence whose commitment is not an input, naming `occurrences`;
- a consumption whose commitment is not an input, or that names no planned leg of an input occurrence, naming `consumptions`;
- a scenario revision of another identity than `request.scenario`, naming `scenario`;
- two starting positions for one account, naming `starting_positions`; and
- a `Transfer` or `CardPayment` whose legs' base amounts are in one unit and do not sum to zero, a `Transfer` whose legs' base amounts span units without exactly one sending and one receiving leg, a `CardPayment` whose legs' base amounts span units, a `StatementBalance` payment without exactly one receiving leg among two, or an occurrence of either kind whose receiving leg's settlement range starts before its sending leg's ends, naming `commitments` and the commitment.

The service also gathers both suggestion inputs at the read basis, and the domain decides which legs qualify. `RecurrenceInputsV1 { basis, legs, units }` holds the qualifying legs that design section 9 groups, as the suggestion query below defines them,, and the catalog's `UnitDefinition` of each leg's unit. `VariableRateInputsV1 { basis, account, category, as_of, legs, complete_months }` holds the account's legs in that category after the domain removes transfers, linked refunds and activity already assigned to commitments. Each `VariableLegV1 { leg, amount:Amount, date:CivilDateV1, pending:bool }` is one such leg, and `complete_months` lists the first day of each month the domain marks complete. Planning groups the legs, measures cadence and takes medians. Neither engine takes `DomainState`.

Each `RecurrenceLegV1 { leg, account, party:Option<OrganizationId>, kind:LegKindV1, amount:Amount, date:CivilDateV1, date_basis:DateBasis, pending:bool, commitments:Vec<CommitmentId> }` is one leg. `party` is the leg's resolved party, or none when the party is not known. `kind` is `Transfer` for a leg in a live `Transfer` association and `Activity` for every other leg. `commitments` names each commitment with an active match on the leg. `RecurrenceEngine::suggest` returns `RecurrenceProposalV1 { account, party, kind, unit, date_basis, cadence:CadenceV1, conflict:bool, support:Vec<LegId>, first:CivilDateV1, last:CivilDateV1, missing:Vec<CivilDateV1>, date_error:u32, median:Amount, minimum:Amount, maximum:Amount, pending:Vec<LegId>, matched:Vec<LegId>, commitments:Vec<CommitmentId> }` values, where `CadenceV1` is `Weekly`, `Fortnightly`, `Monthly`, `Quarterly` or `Annual`, by these rules:

- A leg with no party gives no proposal. The other legs group by account, party, direction (the amount's sign), unit, kind and date basis.
- A group examines its latest six legs by date, then leg ID, and needs at least three.
- A cadence fits when each adjacent pair of legs is a whole number k ≥ 1 of periods apart, within 2 days for `Weekly` and `Fortnightly` and 3 days for `Monthly`, `Quarterly` and `Annual`. A month-based step counts calendar months from the earlier leg and clamps to the month's last day, and a leg on its month's last day steps to the target month's last day. A pair with k > 1 leaves k − 1 periods without a leg, and `missing` lists the expected date of each.
- `date_error` sums each pair's distance in days from its expected date, and the fitting cadences with the least total win. When one winner's period is a whole multiple of another's (`Fortnightly` of `Weekly`, `Quarterly` and `Annual` of `Monthly`, and `Annual` of `Quarterly`), the longer one stays. When more than one winner stays, each gives a proposal marked `conflict`.
- `median` is the median of the examined amounts. For an even count it is the mean of the two middle amounts, rounded half to even at the unit's exponent. `minimum` and `maximum` are the smallest and largest signed amounts, and `support` lists the examined legs in date order.
- `pending` lists the supporting legs that are pending, `matched` lists those that a commitment matches, and `commitments` lists those legs' commitments in ID order.
- Proposals come in account, party, kind, unit and cadence order, with outflows before inflows and `Effective` before `Posting` among the rest. Equal inputs give equal proposals.

`RecurrenceEngine::suggest` refuses a leg whose unit `units` does not define, naming `units`, and two legs with one ID, naming `legs`. A proposal changes nothing; an owner adopts one with `SetCommitment`.

`VariableRateEngine::suggest` returns `VariableAssumptionV1 { account, category, months:Vec<CivilDateV1>, totals:Vec<Amount>, estimate:SourceValue<Money>, support:Vec<LegId>, pending:Vec<LegId> }` by these rules:

- `months` names the first days of the three latest calendar months that end on or before `as_of`, oldest first.
- A month's total is the sum of its legs' signed amounts, so an outflow total is negative. A complete month with no legs totals zero.
- `estimate` is the median of the three totals. `totals` lists them in month order, `support` lists the legs in those months, and `pending` lists the supporting legs that are pending.
- When one of the three months is not in `complete_months`, or no leg gives the estimate a unit, `estimate` is `Missing` rather than zero, and `totals`, `support` and `pending` are empty.
- Legs in more than one unit are refused with `InvalidReference` naming `legs`.

The retained-calendar source is `async Service::retained_calendar(data:&ForecastCalendarDataV1)->Result<CalendarEngine,EngineError>`. It reads the TZif bytes that `data.timezone_data` names from the history through the service's current prefix, and restores them with `CalendarEngine::from_saved`. Without a verified prefix, `retained_calendar` fails with `IncompleteBasis`. A snapshot whose bytes the history does not retain fails with `InvalidReference` on `timezone_data`. The history retains the household zone's bytes from the dataset's setup (C03), so a commitment whose `calendar_data` equals the definition's `household_calendar` needs no import. Replay restores each stored commitment's calendar from the same retained bytes.

### CUR-025 command route

```text
OperationV1::SetCommitment(CommitmentV1)
```

An owner creates or revises a commitment through the C03 service with this
tag. The tag holds the commitment unchanged, so the caller supplies the
revision's own ID, its identity, version and prior, and its calendar snapshot,
and the command keeps the service's authorization, preview, approval, retry and
stale-head rules. At preview the
service restores the calendar named by the commitment's `calendar_data` from
the bytes its history retains. `DomainPlanner` then plans the command with
`CommitmentEngine::set` at the verified prefix. A commitment posts nothing, so
its approval scope names every account in its legs and exception legs, and in
those of the revision it replaces, as a `Planning` decision. A snapshot whose bytes the history lacks fails with
`InvalidReference` on `timezone_data`. An engine refusal also returns no
preview.

### Scenario and assumption routes

```text
OperationV1::SetScenario(ScenarioV1)
OperationV1::SetForecastAssumption(ForecastAssumptionV1)
```

An owner creates or revises a scenario or a forecast assumption through the
C03 service with these tags. Each tag holds the record unchanged and keeps the
service's authorization, preview, approval, retry and stale-head rules.
At the verified prefix, `DomainPlanner` sends a scenario to
`ScenarioEngine::set(state,&ScenarioV1)` and an assumption to
`AssumptionEngine::set(state,&ForecastAssumptionV1)` in `currents-planning`,
and records each as a `Planning` decision. Each engine returns a
`DecisionPlan` that saves the revision, invalidates the revision it replaces
and posts nothing.

Both engines refuse an `id` that names a record and a revision that breaks
the C02 chain, naming `revision.identity`, `revision.prior` or
`revision.version`. `ScenarioEngine::set` refuses a commitment or assumption
identity with no current revision, as `records().current(identity)` reads it,
naming `commitments` or `assumptions`. `AssumptionEngine::set` refuses an
`account` with no account component, a `category` with no current
organization revision and an excluded leg missing from the history, naming
`account`, `category` or `exclusions`. It also refuses, naming `dates`, an
assumption whose dates share a day with the current revision of another
assumption identity with the same account and category. Both ends of a
`DateScope` are inclusive, and a missing start or end is open. An assumption
with no category matches only other assumptions with no category, and a new
revision of the same identity replaces its prior rather than overlapping it.

A `SetForecastAssumption` approval names the assumption's account. A
`SetScenario` approval names every account in the current revisions of the
commitments and assumptions the scenario names: each commitment's legs and
exception legs, and each assumption's account.

### Planning routes and replay

CUR-026 routes `OperationV1::SetOccurrenceMatch` through `DomainPlanner` with
`MatchEngine::set`, as a `Planning` decision whose scope names the economic
leg's account, which is the planned leg's. The service restores the calendar of
the revision that expands the match's active key, the latest revision of that
key's generation, and builds the occurrence with
`CommitmentEngine::occurrence`, which resolves the match's key and expands that
one occurrence; a key that is no longer active, or that differs from the active key, is refused on `occurrence`.
Service replay checks each stored match again with the same resolved
occurrence, and domain replay leaves `OccurrenceMatch` to service replay as it
does `Commitment`.

Service replay checks each stored `Scenario` and `ForecastAssumption` again
with `ScenarioEngine::set` and `AssumptionEngine::set` against the prior
projection, and domain replay leaves both kinds to service replay as it does
`Commitment`. Neither kind changes recognition, so the audit trail (C06)
extends over them without a full audit.

`DomainPlanner` routes `OperationV1::SaveForecast` to `ForecastEngine::save`
as a `Planning` decision. `save` plans one `ForecastRun` record with no
invalidations and `AccountingIntent::NoEffect`, and refuses with
`InvalidReference` an `id` that names a record, a `request.basis` past the
state's commit, and a `request.scenario`, `request.commitment_versions` or
`request.assumption_versions` entry the state does not hold, naming that
field. The approval scope names each account the run covers: its starting
positions' accounts and its commitments' leg and exception-leg accounts.

Before the preview, the service restores the calendar of each generation
the request's commitment histories expand. After planning, it answers the run's request as
it answers `RunForecast`, at `request.basis`, and refuses with
`InvalidReference` a run whose `expanded_inputs` differ from the gathered
inputs, naming `expanded_inputs`, or whose `id`, `algorithm_version` or
`outputs` differ from that answer, naming the first
field that differs. Only the preview runs this check.

Service replay checks each stored `ForecastRun` again with
`ForecastEngine::save` against the prior projection. It neither gathers the
inputs again nor runs the forecast again, so a later algorithm, rule or
timezone change leaves every saved run valid and byte-identical. Domain
replay leaves `ForecastRun` to service replay as it does `Commitment`, and
the audit trail (C06) extends over it without a full audit.

### Forecast inputs and route

The service answers `QueryV1::RunForecast` with `QueryOutputV1::Forecast`.
At the state for `request.basis`, it refuses with `InvalidReference`:

- a `scenario` with no current revision, naming `scenario`;
- an empty `commitment_versions`, naming `commitment_versions`, because the
  run's calendar is its first named commitment revision's;
- a commitment or assumption version whose identity the scenario's
  `commitments` or `assumptions` list does not name, whose identity has no
  revision with that version, or whose identity an earlier entry of the same
  list names, naming `commitment_versions` or `assumption_versions` and the
  identity; and
- a `start` after the requested date, `basis.effective_scope.end`, naming
  `start`, because no position exists yet for a later day.

Before planning, the service restores with `retained_calendar` the calendar
of the last revision of each series generation in each named commitment's
history up to its named version, as it does for `SetCommitment`, so without
a verified prefix the query fails with `IncompleteBasis`. The planner's
`CommandPlanner::forecast` then gathers the inputs and computes the run with
`ForecastEngine::run`; a planner without forecasts refuses with
`UnsupportedVersion`. `crates/currents-service/src/forecast_inputs.rs`
gathers `ExpandedForecastInputsV1` from the state at the basis:

- `scenario` is the scenario's current revision, and `commitments` and
  `assumptions` are the named revisions, in request order.
- `occurrences` is `CommitmentEngine::expand_history` over each commitment's
  revisions up to and including the named version, from `request.start` for
  `request.months`. Each generation expands with the calendar its last
  revision saved, and `calendar_data` lists every such calendar.
- Each account on a commitment's legs or exception legs, and each
  assumption's account, gets its starting position from its own
  `PositionEngine::query` at the basis, so the query's missing inputs and
  aggregate describe that account alone. Each selected `Posted` or
  `Statement` balance has a date: its civil as-of date, or the local date of
  its as-of instant in the time zone of the run's calendar, the calendar of
  the first named commitment revision. A converted balance stands for its
  whole local day, as a civil-dated one does. A balance whose date is after
  the requested date is skipped; the query can select such an instant,
  because an instant counts as after a date only in every time zone. The
  balance with the latest date, the later one in the query's order on a tie,
  gives the amount, and its date gives `as_of`, with the selected observation
  versions as `selected_basis` and a boundary on the posting-date basis.
  Without one, including when every selected balance has an unknown as-of,
  its anchored balance gives them, with the requested date as `as_of`, the
  balance's dependencies as `selected_basis` and a `Posted` boundary on the
  effective-date basis. An account with
  neither gets no starting position, so the run lists it in
  `omitted_accounts`. Every starting amount is in journal sign, as planned
  legs are, so a credit-normal account's source balance is negated.
- A starting position's `uncertainty` holds `UnknownAmount` when no source
  balance is selected and the query's missing inputs hold `conflict`,
  `manual_conflict` or `unresolved_loan_payment`; `UnknownOwnership` when the
  query's aggregate lists the `unknown_ownership` obstruction, because the
  account's share is unknown; and `BoundaryBeforeStart` when `as_of` is
  before the requested date.
- Each starting position's `inclusion_map` is `MatchEngine::inclusion_map` at
  its boundary, with `resolve_occurrence` over each commitment's revisions at
  the basis as the active key, limited to matches whose economic leg is on
  the account. `matches` holds every entry of those maps, in ID order.
- `consumptions` holds `MatchEngine::consume` for each occurrence's planned
  leg on an account with a starting position, with that account's inclusion
  map and `as_of`. A planned leg on an account without one gets none. Each
  planned leg consumes the matches that name the occurrence's active key,
  which `resolve_occurrence` gives over the commitment's revisions at the
  basis, so a forecast that names an older version counts a match that a
  later remap moved. Each consumption keeps the occurrence's own key. The
  run's base-date rule decides which residuals are overdue: each consumption
  keeps the `overdue` flag `consume` gives, and forecasts do not read it.

### CUR-027 comparison route

```text
QueryV1::CompareForecast(ForecastComparisonRequestV1) -> QueryOutputV1::ForecastComparison(ForecastComparisonV1)
```

Through this query, an owner compares a saved forecast with the balances
and payments that followed it. `ForecastComparisonRequestV1 { basis, run:ForecastRunId }`
names the saved run and the basis of the comparison. The service reads the
saved run at `basis` and refuses, with `InvalidReference` naming `run` and
the run, an ID that names no saved run there. It builds the current request
from the saved request with the query's `basis`, restores that request's
calendars and answers it as it answers `RunForecast`, so without a verified
prefix the query fails with `IncompleteBasis`. The answer is
`ForecastEngine::compare(saved, current)`, with one change: an occurrence
that `resolve_occurrence` over its commitment's revisions at `basis`
resolves to no active key is `NotActive`. The request names the saved
revisions, so a later revision that skips or retires an occurrence leaves
its consumption in the current run. A remapped occurrence takes its status
from its consumption, which follows the remap. A comparison writes nothing,
invokes no recognition and reads no clock.

`ForecastComparisonV1 { run, balances:Vec<BalanceComparisonV1>, occurrences:Vec<OccurrenceComparisonV1> }`
reads its predictions from the saved run's outputs and its actuals from the
current run's inputs, so a later correction gives a new comparison and never
changes a prediction. `compare` refuses, with `InvalidReference` naming
`current.request`, a current run whose request differs from the saved one in
anything but `basis`.

- `balances` holds one `BalanceComparisonV1 { variant:ForecastVariantV1, account, date:CivilDateV1, predicted:SourceValue<Money>, actual:SourceValue<Money> }`
  for each saved output and each current starting position, in output order
  and then position order. `date` is the position's `as_of`, `actual` is its
  amount, and `predicted` is the saved output's daily balance for the account
  on that date, or `Absent` when the output has none, as for a date outside
  the saved horizon. The comparison holds no daily series of actual balances.
- `occurrences` holds one `OccurrenceComparisonV1 { occurrence, planned_leg, expected:Amount, status:OccurrenceStatusV1 }`
  for each saved consumption, in saved order, with the saved `expected`
  amount. The current run's consumption of the same occurrence and planned
  leg gives `status`: `Exceeded` when its variance is not zero, `Met` when
  its residual is zero, `Overdue` when it is overdue, `PartlyMet` when its
  residual differs from its expected amount, and `Open` otherwise. With no
  current consumption, because a revision skipped or retired the occurrence,
  the status is `NotActive`.

### Suggestion query

```text
QueryV1::QuerySuggestions(SuggestionQueryV1 { basis, account })
QueryOutputV1::Suggestions(SuggestionsV1 { recurrence:Vec<RecurrenceProposalV1>, variable_rates:Vec<VariableAssumptionV1> })
```

An owner asks for one account's suggestions at a read basis. `DomainPlanner`
gathers both engines' inputs with `suggestion_inputs::gather` in
`currents-domain`, passing the service's active keys from
`replay::active_keys`, and answers `RecurrenceEngine::suggest` over the
recurrence inputs and `VariableRateEngine::suggest` over each variable-rate
input. The query refuses a basis other than the state's commit with
`StaleBasis`, and refuses with `InvalidReference` an account with no account
component, naming `account`, and a basis with no effective end, naming
`basis`. It writes nothing, reads no clock and invokes no recognition, so one
basis always gives one answer. An owner adopts a proposal with
`SetCommitment` and an estimate with `SetForecastAssumption`.

The domain picks the legs:

- A leg qualifies when it is on the account and is live, or is pending with
  a pending adoption that no expiry or posting has consumed. A merged
  duplicate leaves only its survivor live. A leg uses its civil effective
  date, or its posting date when it has no civil effective date, with that
  `DateBasis`. A leg with neither date is left out.
- `RecurrenceInputsV1` holds every qualifying leg. Its party is
  `OrganizationEngine::resolve` on `Party` when that gives a `Known`
  reference, and none otherwise. Its kind is `Transfer` when the current
  revision of a `Transfer` association family holds it, and `Activity`
  otherwise. `commitments` names the commitment of each active match that
  allocates the leg, by the active-match rule above, in ID order.
- `suggestion_inputs::variable_legs` gives the account's variable-spending
  legs. It drops each leg that a current `Transfer` revision holds, each
  refund leg in `refunds::linked` and each leg that an active match
  allocates. A leg counts in a category with the amount `organization::matched`
  gives for that category alone: its whole amount, or the sum of its split's
  portions there. It lists the remaining legs whose category is not known
  apart, and the forecast reads the same filter.
- `variable_rates` holds one `VariableRateInputsV1` for each category that a
  qualifying leg's `Known` reference or split names, in category ID order,
  with `as_of` equal to the basis's effective end. A category whose legs the
  filter all drops gets an input with no legs, so its estimate is `Missing`.
- `complete_months` lists each of the three months the estimate examines
  that `history::source_covered` reports covered for the account over its
  whole range, on every date basis that dates a qualifying leg (C09). Each of
  those months ends on or before `as_of`, so a month in progress is never
  complete.

<a id="c13"></a>

## C13: Archive and lifecycle, owners CUR-029, CUR-031–033

Files: `crates/currents-cipher/src/lib.rs`, `crates/currents-storage/src/{archive,generations,retention,backup}.rs`, `crates/currents-service/src/{archive,lifecycle,lock}.rs`, `crates/currents-verify/src/main.rs`, `native/CurrentsPlatform/Sources/CurrentsEngine/{KeyVault,LockCoordinator}.swift`.

`RecoveryKey`, defined in `currents-cipher` beside `DatasetKey`, is a zeroizing 256-bit secret with no Debug, Clone or serialization, plus the nonsecret 16-byte key ID the host supplies with it (`RecoveryKey::new(id,bytes)`, `RecoveryKey::id()`). Only `open_archive_pool` and `open_archive_pool_read_only` take one, and the dataset opens take only a `DatasetKey`. Both archive opens borrow the key and keep their own zeroizing copy of the secret until the pool closes, so one key can write and then verify an archive. Archive files use a rollback journal, `trusted_schema=OFF` and `cell_size_check=ON`; readers add `query_only=ON`, and extension loading stays off. `ArchiveManifestV1` includes kind Full|Ingress|Acknowledgment, cipher/profile/version, dataset/cutoff, semantic definitions, reference closure, counts/digests, journal/domain hashes, coverage and key ID; no secret key. `ArchiveLimits { encrypted_bytes:64 GiB,records:10000000,chunk_bytes:1 MiB }`. `ArchiveContainer::write_full(source:&HistoryReader,destination:&Path,key:&RecoveryKey,limits:ArchiveLimits)->Result<ContainerReport,EngineError>`, `ArchiveContainer::publish(destination:&Path)->Result<(),EngineError>` and `ArchiveContainer::open_full(path:&Path,key:&RecoveryKey)->Result<ValidatedArchiveSource,EngineError>` live in currents-storage and perform bounded cipher/schema/digest/reference-stream validation only, with no domain/service dependency. `write_full` leaves its archive unpublished as `<destination>.partial`; `publish` renames it to `destination` without replacing an existing file and flushes the directory. `ArchiveContainer::check_key(path:&Path,key:&RecoveryKey)->Result<(),EngineError>` opens the archive read-only and closes it. A file it cannot open answers `StorageFailure`, and a key SQLCipher rejects answers `InvalidReference` naming `key`. The open reads only the first page, so a damaged first page answers like a wrong key. `ArchiveContainer::key_id(path:&Path,key:&RecoveryKey)->Result<[u8;16],EngineError>` opens the archive read-only with the key's secret, returns the manifest's key ID without comparing it with `key.id()`, and closes the archive; a key SQLCipher rejects answers `IntegrityFailure`, as in `open_full`. `ContainerReport` records the encrypted byte count, the record count, the manifest and the SHA-256 of the finished file; `ValidatedArchiveSource` owns the read-only verified file identity and its record stream, whose `next_record` yields each commit in sequence order after checking it against its stored digest. [Archive v1](../formats/archive-v1.md) defines the file. `ArchiveCoordinator::export_full(source:&HistoryReader,destination:&Path,key:&RecoveryKey,limits:ArchiveLimits)->Result<ArchiveReport,EngineError>` and `ArchiveCoordinator::verify_full(path:&Path,key:&RecoveryKey)->Result<VerifiedFullArchive,EngineError>` live in currents-service, invoke container operations plus ReplayCoordinator, and certify full semantic/native replay before completed publication. `ArchiveCoordinator::verify_into(path:&Path,key:&RecoveryKey,destination:EncryptedStore)->Result<VerifiedFullArchive,EngineError>` loads the archive's history into a store in a new owner-only scratch directory, replays it from there into `destination` with `rebuild`'s per-commit checks, and requires the replay's domain, posting, identity-map and native hashes and its cutoff to equal the manifest's. `destination` must be empty; `verify_into` closes it on success and failure, and a failure leaves it untrusted. `verify_full` calls `verify_into` with a scratch store under a fresh random key. Both remove their scratch directories before they return. `export_full` publishes only an archive whose `verify_full` succeeds and whose manifest is the one `write_full` wrote from the source's `audit_report`. A failed check of an archive's content is an `IntegrityFailure` with next action `Recover`. currents-verify invokes these shared coordinators headlessly. It reads the recovery key's 64 hex digits only from standard input, takes the key ID from `key_id`, and runs `verify_full`. `TransferArchiveWriter::write(payload:TransferPayloadV1,destination:&Path,key:IngressKey)->Result<ArchiveReport,EngineError>` and `TransferArchiveReader::read(path:&Path,key:IngressKey)->Result<TransferPayloadV1,EngineError>` use distinct compile-time key wrappers and variant tags; they cannot call full restore. Here `|` denotes the named enum `TransferPayloadV1 = Bundle(IngressBundleV1) | Ack(IngressAckV1)`, not an untyped union. Paths accepted only by authorized host maintenance, never arbitrary MCP queries. Full archive success requires isolated single-file fresh-process reopen and full dataset replay. Ingress/ack success instead verifies authentication, kind/schema, bounded reference/digest closure and isolated single-file reopen; these evidence-only payloads have no dataset journal to replay. Reader rejects executable schema objects, extensions and unknown tables, and is defensive/query-only.

`VerifiedFullArchive { report:ArchiveReport, source:ValidatedArchiveSource }` is the output of verify_full with checked full kind/closure; ValidatedArchiveHandle is an opaque read-only retained source handle that preserves the verified file identity and cannot be constructed by a caller. No ingress archive can satisfy a full restore. `GenerationId`, `KeyId([u8;16])`, `GenerationMarkerV1 { format,dataset_id,generation,key_id,instance_id }` as canonical JSON with `format` 1. Storage's `GenerationRegistry::create(dir,dataset)` and `::open(dir,dataset)` hold an exclusive `flock` on the registry's `lock` file; `active()`, `open_active(key)->Result<EncryptedStore,EngineError>`, `prepare(key,key_id,instance)->Result<(StagedGeneration,EncryptedStore),EngineError>`, `activate(staged)->Result<GenerationMarkerV1,EngineError>` and `retained()->Result<Vec<RetainedGeneration>,EngineError>` read and switch the `CURRENT` marker. `open` refuses a marker of another format with `UnsupportedVersion` and of another dataset with `Unauthorized`. `create` and `open` refuse a registry directory that is a symlink, another user's or open to group or other, and a `lock`, `CURRENT`, `generations` or `PROTECTION` that is a symlink; `open_active` refuses a generation directory or `dataset.db` that is a symlink or open to group or other; `prepare` creates `dataset.db` at 0600 before it opens the store. `PrivateRoot::new(application_support:&Path)->Result<PrivateRoot,EngineError>` accepts only a resolved directory whose last two components are `Library` and `Application Support`, and `PrivateRoot::registry(dataset)->Result<PathBuf,EngineError>` returns `ROOT/Currents/DATASET_ID`, creating `Currents` at 0700 and refusing a `Currents` or dataset directory that is a symlink or open to group or other. Each of these refusals is `InvalidReference` naming `dir`. `PrivateRoot::active_key_id(dataset)->Result<KeyId,EngineError>` reads the key ID that `dataset`'s `CURRENT` marker names without the registry's lock and writes nothing; it refuses a dataset with no registry or no `CURRENT` as `InvalidReference` naming `dataset_id`, and a registry `open` would refuse. `HostSchedule::next(&ScheduleInputs { unlocked, idle, since_replay_check, replay_check_running })->HostAction` answers `Wait`, `Lock` or `StartReplayCheck` from durations the host measures on a monotonic clock: a locked dataset waits, `INACTIVITY_LOCK` (15 minutes) of client inactivity locks even while a check runs, and `REPLAY_CHECK_IDLE` (1 minute) starts a check when none runs and none completed within `REPLAY_CHECK_INTERVAL` (30 days). The host locks with `Service::begin_lock`, which cancels a running check without waiting for it, and then `Service::close`. `GenerationCoordinator::rotate_data_key(registry:&mut GenerationRegistry,running:&Service,current_key:DatasetKey,new_key:DatasetKey,new_key_id:KeyId)->Result<StagedGeneration,EngineError>` closes `running`, opens the active generation with `current_key`, and runs `ReplayCoordinator::rebuild` from it into a generation prepared under `new_key` with the active instance ID. `GenerationCoordinator::restore(registry:&mut GenerationRegistry,running:Option<&Service>,archive:&Path,recovery_key:&RecoveryKey,new_key:DatasetKey,new_key_id:KeyId)->Result<StagedGeneration,EngineError>` refuses an archive of another dataset with `Unauthorized`; otherwise it closes `running` when given and runs `ArchiveCoordinator::verify_into` into a generation prepared under `new_key` with a new random `InstanceId`. The service's `StagedGeneration` holds storage's and the head its replay reached. The host stores the new key between staging and `GenerationCoordinator::activate(registry:&mut GenerationRegistry,staged:StagedGeneration)->Result<ActivationReport,EngineError>`, which switches the marker with the registry's `activate`. `ActivationReport { generation:GenerationId, key_id:KeyId, instance_id:InstanceId, prior:Option<GenerationId>, through:CommitSeq }` names the selected generation, the one it replaced and the head it holds. A staging failure leaves the marker and the active generation unchanged, and the failed generation's directory on disk. Rotation and restore need a closed service, so they are host calls and not maintenance requests. `Migrate` answers `UnsupportedVersion` until an incompatible format ships. GenerationCoordinator and VerifiedFullArchive live in currents-service, not storage. Storage generation I/O only creates/closes files, flushes and publishes the marker; it never imports service or calls domain replay. The coordinator supplies verified staged data, orchestrates full replay/backup checks and owns the high-level activation result. Hold exclusive lock; await close; persist key first; verify and flush DB/sidecars/generation; write/flush/rename CURRENT; flush registry directory; reopen/full replay; retain old keys/generation through verified backup.  The host's key custody lives in the macOS-only `CurrentsEngine` target. `protocol KeyVault: Sendable` has `createDatasetKey(keyID: UUID) async throws -> DatasetKeyHandle`, `loadDatasetKey(keyID: UUID, reason: String) async throws -> DatasetKeyHandle`, `storeRecoveryKeyWithConsent(keyID: UUID, key: borrowing DatasetKeyHandle) async throws`, which stores a recovery key setup made as its device copy, `loadRecoveryKey(keyID: UUID, reason: String) async throws -> DatasetKeyHandle`, `storesRecoveryKey(keyID: UUID) async -> Bool`, which says whether the device copy is stored without asking the owner to authenticate, and `retireKey(keyID: UUID) async throws`, which deletes both items under the key ID; ingress-key rotation adds `rotateIngressKey`. `KeychainKeyVault(keychain: any KeychainAdapter = SystemKeychain())` is an actor on its own serial queue. It makes each key from 32 `SecRandomCopyBytes` bytes and fails with `KeyVaultError.random` rather than use another source, and it stores the key as a data-protection Keychain generic password, service `org.currents.dataset-key` or `org.currents.recovery-key` and account the key ID's 16 bytes in hex, with `KeyProtection.ownerOnly`: `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` and `.userPresence`. A read passes `reason` to LocalAuthentication, and a Keychain refusal throws `KeyVaultError.keychain(status)`. `KeychainAdapter.contains(service:account:)` reads an item's attributes with a context that may not prompt, so a protected item counts as present when the Keychain answers `errSecInteractionNotAllowed`. `DatasetKeyHandle` is a noncopyable value that holds the 32 bytes and zeroes them with `memset_s` when it ends. It lends them, without a copy, only to the Keychain add, to `DatasetEngine.open(request:key:)` and to `BackupEngine.backUp(key:on:)` and `checkRestore(key:on:)`, none of which may keep them past the call. Nothing reads a key from a file, an argument or the environment, and a typed recovery key goes from its 64 hex digits straight into a handle. `actor LockCoordinator(vault:engine:schedule:now:willLock:)` opens one dataset: `create(_: DatasetLocation)` makes its key and creates it, and `unlock(_: DatasetLocation, reason:)` loads its key and opens it; each binds the host's own session with `SessionScope.owner` and keeps the key handle until a lock. A `tick` whose schedule answers `wait` or `startReplayCheck` first binds a new host session once the open one is `sessionRenewal`, 30 minutes, old, and leaves the old one bound until its capability expires. `lock(reason: LockReason) async -> LockState`, with `LockReason` `sessionLocked`, `explicit` or `inactivity`, starts no new replay check, awaits `willLock` (empty by default) once, calls `DatasetEngine.beginLock()`, which stops the engine's admission and cancels a running replay check without waiting for the running call, awaits `DatasetEngine.close()`, drops the key handle and returns `fullyLocked`. A check the lock cancels answers `Error`, so it stays due. A lock during another returns when that one does without a second close, and a lock during an open closes the dataset once it opens. `start(observing:)` locks on `com.apple.screenIsLocked` from the distributed notification center and on `NSWorkspace.sessionDidResignActiveNotification`, and asks the schedule every 15 seconds with the time since the last `clientRequested()`, the time since the last recorded replay check, and whether one runs. The schedule is `HostSchedule.next`, the Rust rule through `currents_host_schedule_v1` (C14). A `lock` answer locks with `inactivity`; a `startReplayCheck` answer, only while the dataset is open, sends `Rebuild` through `maintain` without a key and records the check's time only when the answer is `Rebuilt`. A locked coordinator loads no key and sends nothing on a tick. Its `openDataset` names the host's session and the open location, or nil while locked or locking. In `BackupSetup.swift`, `actor BackupSetup(coordinator:engine:vault:owner:)` sets up backups for the open dataset: `start(destination:)` records the destination, makes a recovery key from 32 `SecRandomCopyBytes` bytes, shows it to the `BackupOwner` once as 64 hex digits in groups of four, states that losing every copy of the key loses the dataset, and backs up with it; `prove()` asks the owner to type the key back and sets `complete` only when the restore check passes under the typed key; and `saveDeviceCopy(consent:)` stores the proved key through `storeRecoveryKeyWithConsent` only with consent, and drops it either way. `actor BackupScheduler(coordinator:engine:vault:owner:)` asks for the protection report, telling the engine whether `storesRecoveryKey` finds the device copy, in `report()` and in `tick()`, which the host calls after each unlock and `start()` calls every 15 minutes, and shows it. `backUp` loads the recovery key and backs up once; `askForRecoveryKey` reads the report's `current` backup: when there is none or its `recovery_key_id` is not the open location's key ID, it calls the owner's `askToSetUpAgain()` and asks for no key; otherwise it asks the owner for the key, runs `checkRestore` with it, backs up with it only when the check passes, calls `warnOfWrongKey()` when the check fails, and drops the key either way, storing nothing; `wait` does nothing. A locked dataset asks nothing and loads no key. `backUp(typed:)` runs that typed-key path once outside the timer, whatever the report's action, with the given key in place of the owner's answer, and throws `BackupSetupError.locked`, `setUpAgain` where `tick` asks the owner to set up again, `backUpFailed` when the backup fails, or the key's or check's error where `tick` warns of a wrong key. `report()` answers nil while locked.

In `crates/currents-protocol/src/v1.rs`, `MaintenanceRequestV1 = Export(ArchiveRequestV1) | Verify(VerifyRequestV1) | Rebuild(RebuildRequestV1) | Migrate(MigrateRequestV1)` holds design section 10's maintenance operations. Only authorized host maintenance accepts one. None is a command body, so none commits to history. `ArchiveRequestV1 { basis, destination:ArchivePathV1 }` names the basis an export archives and the file it writes; `VerifyRequestV1 { archive:ArchivePathV1 }` names the archive to verify; `RebuildRequestV1 { dataset_id }` names the dataset whose projection to rebuild; `MigrateRequestV1 { dataset_id, target_version }` names the dataset and its target schema version. `ArchivePathV1` is an absolute path on the owner's machine, at most 4,096 bytes, with no NUL byte. The host supplies keys, and no request includes one.

`ArchiveReport { kind:ArchiveKindV1, dataset_id:Option<DatasetId>, cutoff:CommitSeq, records:u64, encrypted_bytes:u64, archive_digest:Digest, journal_hash:Digest, domain_hash:Digest }` reports what an export wrote or a verification proved. `encrypted_bytes` is the archive file's size, `archive_digest` the SHA-256 of its bytes, and `journal_hash` and `domain_hash` the replay's posting and domain hashes. `ArchiveKindV1` lives in currents-types, and currents-storage and currents-protocol re-export it. `ArchiveReportV1` in `v1.rs` is the report's wire form, with the same fields and with `records` and `encrypted_bytes` as `Count`. `MaintenanceResponseV1 = Archive(ArchiveReportV1) | Rebuilt(RebuildReportV1) | Error(EngineError)` answers a maintenance request; it is a type apart from `ResponseV1`, so only the host sees archive and rebuild reports. Only the host calls `Service::maintain(ctx:RequestContext,request:MaintenanceRequestV1,key:Option<&RecoveryKey>)->MaintenanceResponseV1`; `RequestV1` has no maintenance variant. `maintain` checks `ctx` with the same authentication step that `query` runs. `Export` refuses a basis for another dataset with `Unauthorized` and a basis whose `through_commit` is not the head with `StaleBasis`; otherwise it holds the writer lock, so the head stays put, and runs `export_full` to the request's destination with `ArchiveLimits::default()`. `Verify` runs `verify_full` on the request's archive. Both answer `Archive` with the report, and both answer `Locked` without a key. `Rebuild` never reads the key, so a scheduler can ask for one without loading it. It refuses another dataset with `Unauthorized`. Otherwise it holds the writer lock, so commands and queries wait while it runs, withholds the prefix and projection as `recover_into` does, and runs full replay into a store in a new scratch directory under a random key. It compares the `SnapshotV1::of` `state_hash` of the projection it replaced with the replayed projection's, installs the replayed projection with `Healthy` health whether or not they match, and on a mismatch stores a snapshot of the replayed projection in place of the stored one. Damaged history answers `IntegrityFailure` and leaves `IntegrityFailed` health with no projection, as recovery does. `RebuildReportV1 { dataset_id, through, journal_hash, domain_hash, state_hash, prior_state_hash:Option<Digest> }` is its answer: `journal_hash` and `domain_hash` are the replay's posting and domain hashes, as in `ArchiveReportV1`, `state_hash` is the replayed projection's snapshot hash, and `prior_state_hash` is the hash of the projection it replaced, or none when the service held no projection at the head. `Migrate` answers `Error` with `UnsupportedVersion` and next action `Upgrade`. Any refusal answers `Error`.

The only export is the encrypted full archive. No maintenance request, command or query writes a plaintext copy of the dataset, in JSONL, CSV or any other format.

The registry's `PROTECTION` file holds `ProtectionRecordV1 { format, dataset_id, destination:Option<PathBuf>, backups:Vec<BackupRecordV1>, last_failure:Option<BackupFailureV1>, last_restore_check:Option<RestoreCheckV1>, rollback:Option<RollbackV1>, removed:Vec<RemovedGenerationV1> }` as canonical JSON with `format` 1, with `BackupRecordV1 { generation, instance_id, cutoff, completed_at, archive:PathBuf, archive_digest, journal_hash, recovery_key_id:KeyId }`, `BackupFailureV1 { at, class:ErrorClass }`, `RestoreCheckV1 { at, archive_digest }` and `RollbackV1 { instance_id, through, newer:BackupRecordV1 }`. It holds no key bytes and no financial fields. `GenerationRegistry::protection()->Result<ProtectionRecordV1,EngineError>` reads it, or an empty record when it is missing, and refuses another dataset's record with `Unauthorized`, another format with `UnsupportedVersion` and undecodable bytes with `IntegrityFailure`. `update_protection(change:impl FnOnce(&mut ProtectionRecordV1))->Result<ProtectionRecordV1,EngineError>` writes the changed record to `PROTECTION.next` at 0600, flushes it, renames it over `PROTECTION` and flushes the registry directory. `set_backup_destination(dir:&Path)->Result<(),EngineError>` refuses a relative path, one ending in `..`, a missing, non-directory or symlinked path however it is spelled, and one inside the registry directory with `InvalidReference` naming `destination`, and records the path without a trailing `/` or `/.`. `protection_state(head:CommitSeq,recovery_key_stored:bool)->Result<ProtectionState,EngineError>` returns `ProtectionState { head, active:GenerationMarkerV1, record, destination:DestinationState, recovery_key_stored }` with `DestinationState = Unset | Unavailable | SameDevice | OtherDevice`, and refuses a registry with no active generation with `InvalidReference` naming `registry`. `BackupPolicy::evaluate(state:&ProtectionState,now:OffsetDateTime)->ProtectionReport` is a pure function of the state and the host's `TrustedClock` time. `ProtectionReport { action:BackupAction, degraded:Vec<Degraded>, current:Option<BackupRecordV1>, last_failure, last_restore_check, rollback }` holds `BackupAction = Wait | BackUp | AskForRecoveryKey` and `Degraded = NoDestination | DestinationUnavailable | SameDevice | Overdue | RecoveryKeyNeeded | BackupFailed` in that order. `current` is the active instance's backup with the latest `completed_at`; a backup is due when there is none, or when its cutoff differs from the head and `BACKUP_INTERVAL` (24 hours) or more has passed since it completed or it completed after `now`. A due backup with a reachable destination answers `BackUp`, or `AskForRecoveryKey` without a stored key; everything else answers `Wait`. `rollback` appears only for the active instance. The policy never prunes a backup. `BackupCoordinator::back_up(registry:&mut GenerationRegistry,running:&Service,ctx:RequestContext,basis:ReadBasis,key:&RecoveryKey,now:OffsetDateTime)->Result<BackupRecordV1,EngineError>` answers `InvalidReference` naming `destination` when no destination is recorded or it is not a directory. Otherwise it sends `maintain(Export)` for `basis` to a new file in the destination named `currents-`, the dataset ID, `-`, the basis's commit, `-`, 16 random hex digits and `.cur`. On `Archive` it records and returns a backup of the active generation and instance with the report's cutoff, archive digest and journal hash, the key's ID and `now`. Any refusal records `BackupFailureV1 { at:now, class }` and adds no backup. `BackupCoordinator::check_restore(registry:&mut GenerationRegistry,backup:&BackupRecordV1,key:&RecoveryKey,now:OffsetDateTime)->Result<ArchiveReport,EngineError>` refuses a backup the record does not hold with `InvalidReference` naming `archive`, then a key the backup's archive does not open under with `InvalidReference` naming `key`, and runs `verify_full` on the archive with `key`. A missing or unreadable archive answers `StorageFailure`, and an archive that opens but fails replay `IntegrityFailure`. When the report's `archive_digest` equals the record's, it records `RestoreCheckV1 { at:now, archive_digest }` and returns the report; another digest answers `IntegrityFailure`, and a failure records nothing. Before `GenerationCoordinator::activate` switches the marker to a generation `restore` staged, it sets `rollback` to `RollbackV1 { instance_id, through, newer }` when a recorded backup's cutoff exceeds the staged `through`, with `newer` the backup with the highest cutoff and the latest `completed_at` among equals, and clears `rollback` otherwise. Activating a rotation leaves `rollback` alone. `retained()` skips a generation directory whose `GENERATION` file is missing or empty, and `GenerationRegistry::orphans()->Result<Vec<GenerationId>,EngineError>` lists those directories by ID. `remove_orphan(orphan:GenerationId)->Result<(),EngineError>` removes one and flushes `generations`, and refuses a directory that is missing, holds a non-empty `GENERATION` or is the one `CURRENT` names with `InvalidReference` naming `generation`. `remove(generation:GenerationId,now:OffsetDateTime)->Result<Removal,EngineError>` with `Removal { key_id:KeyId, retire_key:bool }` refuses, in this order, a generation `retained()` does not list, the active generation and one whose instance ID is not the active one's, each with `InvalidReference` naming `generation`, then, when `PROTECTION` holds no backup whose `generation` is the active generation, `IncompleteBasis` naming `backup`. Otherwise it appends `RemovedGenerationV1 { generation, key_id, removed_at, key_retired_at:Option<OffsetDateTime> }` to `removed`, deletes the generation's `GENERATION` file and flushes its directory, then removes the directory and flushes `generations`; `retire_key` is false when another retained generation uses the same key ID. `record_key_retired(key_id:KeyId,now:OffsetDateTime)->Result<(),EngineError>` sets `key_retired_at` on every removal with that key ID and refuses a key ID no removal holds with `InvalidReference` naming `key_id`. `deletion_plan()->Result<DeletionPlan,EngineError>` returns `DeletionPlan { generations:Vec<RetainedGeneration>, orphans:Vec<GenerationId>, dataset_keys:Vec<KeyId>, recovery_keys:Vec<KeyId>, archives:Vec<PlannedArchive>, confirmation:Digest }` with `PlannedArchive { path:PathBuf, reachable:bool }`: `dataset_keys` holds each retained generation's key ID and each removed generation's key ID not yet retired, `recovery_keys` the recorded backups' recovery key IDs, each once, `archives` every recorded backup's path with whether the file exists, and `confirmation` the SHA-256 of the plan's canonical JSON without `confirmation`. `GenerationCoordinator::delete_dataset(registry:GenerationRegistry,running:Option<&Service>,confirmation:Digest)->Result<DeletionReport,EngineError>` makes the plan again and answers `StaleBasis` with `RefreshBasis`, changing nothing, when its confirmation differs. Otherwise it closes `running` when given, deletes each reachable archive the plan lists and removes the registry directory, and returns `DeletionReport { deleted:Vec<PathBuf>, not_deleted:Vec<PathBuf>, dataset_keys:Vec<KeyId>, recovery_keys:Vec<KeyId> }`. It writes no archive and never selectively erases committed history.

<a id="c14"></a>

## C14: FFI and Mac transport, owners CUR-034–036

Files: `crates/currents-ffi/src/{lib,handles,grants,buffers}.rs`, `native/CurrentsPlatform/Sources/CurrentsEngine/EngineActor.swift`, `native/CurrentsPlatform/Sources/CurrentsOwner/{OwnerHost,OwnerService}.swift`, `native/CurrentsPlatform/Sources/CurrentsTransport/{OwnerProtocol,OwnerRegistration,PeerTrust,XPCClient}.swift`, `native/CurrentsPlatform/Sources/CurrentsApproval/ApprovalHelper.swift`, `native/CurrentsPlatform/Sources/CurrentsClient/{OwnerLink,OwnerStatusModel,Wire,AmountText,Reading,ReadClient,Directory,FixtureLink,ApprovalLauncher,CommandFlow}.swift`, `native/CurrentsPlatform/Sources/CurrentsCLI/CLIRunner.swift`, `native/CLI/currents.swift`, `native/App/{CurrentsApp,OwnerStatusView,ReadingStateView,ApprovalSheet}.swift`, `native/Approve/currents-approve.swift`, `native/Owner/currentsd.swift`, `native/LaunchAgents/com.currents.owner.plist`, `include/currents.h`.

C ABI v1 uses uint64 generation-tagged handles and lengths, never raw Rust object pointers. `currents_owner_open_v1(request_bytes,len,key_bytes,key_len,out_service)->Status` (private trusted host entry point) decodes `request_bytes` as `OwnerOpenV1 { application_support, dataset_id, key_id, mode }`, with `mode` `Create` or `Open`, and calls `OwnerDataset::open(request, key, host, clock)`, where `clock` is the `TrustedClock` the service and `SessionGrants` share, which holds the dataset's registry lock until `OwnerDataset::close` returns; `currents_bind_session_v1(service,context,context_len,out_session)->Status`; `currents_revoke_session_v1(service,session)->Status`; `currents_dispatch_v1(session,request,request_len,out_buffer)->Status`; `currents_maintain_v1(session,request,request_len,out_buffer)->Status`; `currents_copy_v1(session,buffer,destination,capacity,out_written)->Status`; `currents_release_v1(session,buffer)->Status`; `currents_live_buffers_v1(service,out_count)->Status`; `currents_begin_lock_v1(service)->Status`; `currents_close_v1(service)->Status`; and the C13 backup calls `currents_set_backup_destination_v1(session,path,path_len)->Status`, `currents_protection_report_v1(session,recovery_key_stored,out_buffer)->Status`, `currents_back_up_v1(session,key,key_len)->Status` and `currents_check_restore_v1(session,key,key_len)->Status`. A status lookup is a `GetCommandResult` request and a domain cancel is a `Cancel` request, each sent through `currents_dispatch_v1`; a host that cancels before dispatch makes no call. C callers must provide valid writable output pointers/buffers with required capacity and lifetime; arbitrary pointer validity cannot be established by Rust. The ABI checks nulls, lengths, capacities and generation tokens before use; lengths bounded before allocation; buffers have explicit one-owner lifetime. `Status` is fixed integer discriminant with golden layout. The private owner_open receives raw key bytes in separately sized memory, copies them into DatasetKey, and clears owned copies at close; host retains responsibility for its input memory lifetime/clearing. Keys are forbidden in `OwnerOpenV1`, which refuses unknown fields, and in all generic JSON. The host-private `currents_bind_session_v1` decodes `HostSessionV1 { authenticated_client, session, grant_id, scope:HostScopeV1 }`, an identity and scope the host verified, and returns a session handle. `HostScopeV1` is a `SessionScopeV1 { reads:bool, accounts:AccountsV1, operations:OperationScopeV1, approves:bool }` or the string `"Agent"`, which gives the session the scope `Service::agent_scope` reads from the owner's current `AgentAccess` grant at the verified head: `reads` true with `Only` the grant's accounts, or `reads` false with `Only([])` for `Off` or no grant; `Only(["ProposeOrganization"])` when the grant allows proposals and `Only([])` otherwise; and `approves` false. A bind that refuses to read the grant answers `InvalidArgument`; `AccountsV1` is `Every` or `Only(Vec<AccountId>)`, the accounts the session's queries read, which the capability keeps and `SessionGrants::read_scope` answers, or no accounts when `reads` is false; a read scope names accounts only, and a session scoped to accounts gets a `Directory` answer that lists only their components (C03); `OperationScopeV1` is `Every` or `Only(Vec<String>)`, a list of `OperationV1` kinds as their JSON `kind` names them, and a context or scope that adds a field fails to decode; it is never exported to XPC clients. `currents_revoke_session_v1` invalidates it. Every request on a session runs with the context `OwnerDataset::context(&HostSessionV1)` builds, never with caller DTO/actor/grant fields. Lock/revoke/owner close/reconnection invalidates all affected sessions; only a new authenticated bootstrap can rebind. Possession of the private ABI is inside the trusted owner process, not an external authorization mechanism. Release/copy buffer APIs enforce owning session association through the generation-tagged buffer table; untrusted client never receives ABI handles.

The owner host opens and closes a dataset with `currents_owner_open_v1(request: *const u8, request_len: usize, key: *const u8, key_len: usize, out_service: *mut u64) -> Status` and `currents_close_v1(service: u64) -> Status`. `Status` is `#[repr(i32)]` with `Ok = 0`, `InvalidArgument = 1`, `InvalidHandle = 2`, `Refused = 3`, `ServiceFailed = 4`, `BufferTooSmall = 5` and `ResultUnknown = 6`; later values are appended and none is renumbered. Open answers `InvalidArgument` for a null or misaligned pointer, a key length other than 32, a request length outside 1 to 65,536 bytes, or a request that does not decode, and `Refused` for any error `OwnerDataset::open` returns. Neither answer writes `out_service`. Each service runs on its own Tokio runtime. Close revokes every session of the service, frees their buffers, and returns after `Service::close` finishes, every call still running on the service returns, the registry's lock is released and the runtime stops. Handles come from one process-wide counter that starts at 1 and never issues a value twice, and close of 0, an unknown handle or a closed handle answers `InvalidHandle`. `currents_begin_lock_v1(service: u64) -> Status` runs `Service::begin_lock`, the first half of `Service::close`, on the service's runtime: it marks the service closing, revokes its sessions, cancels a running replay and asks each admitted command to cancel, and answers `Ok` without waiting for any of them. A replay that starts after it answers `Locked`. Another thread may call it while a call runs on the service, and the handle stays open until close. It answers `InvalidHandle` for 0, an unknown handle or a closed handle. Every exported body runs inside `catch_unwind`: a panic answers `ServiceFailed`, and the service the call named is removed and closed. Bind answers `InvalidArgument` for a context that adds a field or names a session ID bound before. Dispatch refuses a request longer than `MAX_MESSAGE_BYTES`, runs `Service::dispatch` to completion on the service's runtime, and stores the `ResponseV1` in a new buffer that only its session copies or releases. Maintain runs a `MaintenanceRequestV1` with `Service::maintain` and no recovery key, so an export answers `Locked`, and stores the `MaintenanceResponseV1` the same way. Copy writes the buffer's length, and answers `BufferTooSmall` and keeps the buffer when the destination is shorter. A dispatch that cannot store the service's answer answers `ResultUnknown`; a `GetCommandResult` request then tells whether the command committed. Revoke frees the session's buffers. The FFI's `HostGrants`, `SessionGrants`, holds the service's clock and, for each bound session, a capability `{ client, dataset, instance, session, grant, scope, agent, expiry }`, where `agent` marks a session bound with `Agent` and `expiry` is the clock's time at bind plus `CAPABILITY_LIFETIME`, one hour. `authenticate` refuses with `Unauthorized` and `Authenticate` a session that is unbound or revoked, whose client, grant, dataset or instance differs, or whose `expiry` is at or before the `now` the service passes. A command whose plan holds an `AgentAccess` record calls `HostGrants::revoke_agent_sessions` whatever its outcome, which revokes every capability with `agent` set and no other; a bind that read the grant while a revocation ran reads it again. `authorize_command` refuses an operation the scope does not list, `authorize_query` refuses every query and `authorize_directory` refuses a `Directory` when `reads` is false, and `authorize_staging` refuses unless the scope lists `PublishImport`. `authorize_result` admits a committed result only when one of its decisions names the session's client as `actor`, an admitted one only when its `actor` is the session's client, and a missing one only when the scope lists an operation. The `AuthorizationEnvelope.capability` text grants nothing, and every approval is refused. A build with `synthetic-test-fixtures` reads a clock that adds a test offset to the system time, and its Rust-only `advance_clock(service, seconds) -> Status` moves that offset forward. It also accepts an approval of a challenge the service published to the same session, and lets a test fail the next buffer allocation, copy or release, or panic in the next `authenticate`; each failing call answers `ResultUnknown` and frees the buffer it held. Its Rust-only `hold_recovery(service, hold)` and `recovery_held(service)` reach the service's replay hold. `cargo xtask generate header` writes `include/currents.h` with cbindgen, and `generated-drift` fails when the committed header differs from that output by one byte.


The authorization helper reads and approves the challenge each preview publishes through two host-private calls. `currents_pending_approval_v1(session: u64, request: *const u8, request_len: usize, out_buffer: *mut u64) -> Status` decodes `ApprovalLookupV1 { session, command_id }` and stores `PendingApprovalV1 { dataset_id, instance_id, session, command_id, nonce, issued_at, preview:PreviewV1 }` as JSON in a new buffer of `session`. `currents_approve_v1(session: u64, request: *const u8, request_len: usize) -> Status` decodes `ApprovalV1 { session, command_id, nonce, digest }` and answers `Ok` once it records the approval. Each DTO refuses an added field. Both calls check pointers, lengths and handles as `currents_dispatch_v1` does and answer `InvalidArgument` for a request that does not decode. `SessionGrants` keeps the last challenge the service published for each session and command, and a new challenge drops every challenge 300 seconds old or older. Only a calling session whose scope sets `approves` reads or approves a challenge, and only while the challenge is under 300 seconds old and not yet approved; an approval must also name the challenge's nonce and preview digest. Otherwise either call answers `Refused`, and approve records nothing. Only the `authorizationHelper` kind's scope sets `approves`. An approval outlives the helper's session, and `revoke_sessions` drops every challenge and approval. `verify_approval` admits only a challenge with a recorded approval whose nonce, session and instance equal the challenge's and the context's. In a `synthetic-test-fixtures` build the synthetic approver also admits the approval text `synthetic` for the previewing session's challenge; any other text needs the helper's approval.

`currents_active_key_id_v1(request: *const u8, request_len: usize, out_key_id: *mut u8) -> Status` decodes `request` as `OwnerKeyIdV1 { application_support, dataset_id }`, which refuses unknown fields, and writes the 16-byte key ID of the dataset's `CURRENT` marker through `OwnerDataset::active_key_id`; it takes no lock, so it answers while the dataset is open. It answers `InvalidArgument` for a null pointer, a request length outside 1 to 65,536 bytes or a request that does not decode, `Refused` for the refusal naming `dataset_id`, a dataset with no registry or no `CURRENT`, and `ServiceFailed` for any other error, such as a damaged marker; none of these writes `out_key_id`. `currents_host_schedule_v1(unlocked: bool, idle_ms: u64, replay_checked: bool, since_replay_check_ms: u64, replay_check_running: bool) -> ScheduleAction` answers what `HostSchedule::next` does for those inputs; `since_replay_check_ms` counts only when `replay_checked` is true. `ScheduleAction` is `#[repr(i32)]` with `Wait = 0`, `Lock = 1` and `StartReplayCheck = 2`, and a panic answers `Lock`. It is the one exported function that returns no `Status`.

The backup calls run on the dataset a session runs on, through `OwnerDataset`, whose registry they share one at a time. The destination call takes an absolute folder path as UTF-8 and answers `Refused` for one `set_backup_destination` refuses. The report call stores the JSON `ProtectionReport` from `BackupPolicy::evaluate` at the verified head and the system clock's time in a new buffer of the session. The backup and restore-check calls take a 32-byte recovery key in separate memory, as open takes the dataset key, with the active generation's key ID, copy it and clear their copy. Backup runs `BackupCoordinator::back_up` at the verified head; the check runs `check_restore` on the active instance's latest backup. Both run on a runtime worker, not the caller's thread. A failed backup answers `Refused`. The check answers `Refused` only when `check_restore` refuses the key, because the latest backup's archive does not open under it, and `ServiceFailed` for any other failure, such as no backup or a missing, unreadable or damaged archive.

`EngineActor` (`native/CurrentsPlatform/Sources/CurrentsEngine/EngineActor.swift`) owns one open dataset and runs every C call on its own serial `DispatchSerialQueue` executor, never on the main thread or the cooperative pool. `open(request:key:) async throws` opens the dataset; `bind(_: HostSession) async throws -> EngineSession` binds a session from the client, session and grant IDs the host verified and the `SessionScope` it grants, either `stated(reads:accounts:operations:approves:)`, where nil `accounts` means every account, nil `operations` means every operation and `SessionScope.owner` reads and sends everything, or `agent`, which writes `"Agent"` into the bind context for the scope of the owner's current agent grant; `revoke(_: EngineSession) async` revokes one. `send(_: Data, on: EngineSession) async -> EngineAnswer` runs `currents_dispatch_v1` and `maintain(_: Data, on: EngineSession) async -> EngineAnswer` runs `currents_maintain_v1` without a recovery key; each then copies its buffer with `currents_copy_v1` and releases it once with `currents_release_v1`. `EngineAnswer` is `response(Data) | resultUnknown | locked | failed(Int32)`. A response passes the bytes on unchanged when they are at most `MAX_MESSAGE_BYTES`, parse as a JSON object and hold a `value` and a `kind` of `Preview`, `Result`, `Query`, `Staged`, `Directory` or `Error` (for maintenance, `Archive`, `Rebuilt` or `Error`). A `ResultUnknown` dispatch, a failed copy or release, or bytes that fail that check answer `resultUnknown`, and a `GetCommandResult` request then tells whether the command committed; another non-`Ok` dispatch status answers `failed` with that status. Cancelling the calling task does not stop a call that reached the engine. `close() async` makes later calls answer `locked` without calling Rust, waits for the running call, calls `currents_close_v1` and returns; a second `close()` returns at once, and neither throws. `nonisolated beginLock()` calls `currents_begin_lock_v1` on the open dataset from the calling thread, without waiting for the running call or the queue, and does nothing when none is open; the actor keeps the service handle in a `Mutex` so it can read it there. `setBackupDestination(_:on:)`, `protectionReport(recoveryKeyStored:on:)`, `backUp(key:on:)` and `checkRestore(key:on:)` make the backup calls and throw `status` with any status other than `Ok`. `EngineActor` conforms to `DatasetEngine`, the engine calls `LockCoordinator` makes, to `SessionEngine`, the `bind`, `revoke`, `send`, `pendingApproval` and `approve` calls `OwnerService` makes, and to `BackupEngine`, the calls `BackupSetup` and `BackupScheduler` make (C13). The macOS-only `CurrentsOwner` target's `actor OwnerHost(vault:engine:trust:)` owns one `OwnerService` and the `LockCoordinator` it makes over one `OwnerEngine` (`BackupEngine & DatasetEngine & SessionEngine`); its default `trust` refuses every peer. It also builds one `BackupScheduler` and one `BackupSetup` over that coordinator, engine and vault. After each `create()` and `unlock(reason:)` it starts the scheduler's timer and runs one `tick()` without holding up the call, and the coordinator's `willLock` stops the timer. Neither one's `BackupOwner` shows or asks the owner anything: the scheduler's types no key, so a tick that needs one backs up nothing, and the setup's keeps the key `start` shows and answers the key `proveRecoveryKey` passes. `protection()` answers the scheduler's fresh `report()` as JSON, or nil while locked. `start(applicationSupport:) async throws` creates `<applicationSupport>/Currents` at 0700 when it is missing, opens `Currents/owner.lock` at 0600 and takes a non-blocking exclusive `flock` on it, and throws `OwnerError.alreadyRunning` while another owner holds it. `create()` makes a random dataset ID and key ID, creates the dataset through the coordinator, and then writes `<applicationSupport>/Currents/owner.json` at 0600, holding only `{"dataset_id"}`; it throws `EngineError.alreadyOpen` while a dataset is open or opening and `OwnerError.datasetExists` when `owner.json` exists, and it locks the new dataset when the write fails. `unlock(reason:)` reads the dataset ID from `owner.json` and the key ID from `activeKeyID(applicationSupport:datasetID:)`, the `CurrentsEngine` wrapper of `currents_active_key_id_v1`, and unlocks the coordinator with that `DatasetLocation`; it throws `OwnerError.noDataset` when either is missing. Both throw `OwnerError.notRunning` before `start` or once shutdown begins. `listen(on:)` makes the host the one whose `create` and `unlock` its `OwnerService` runs, which the service holds weakly, and listens. `shutdown() async` waits until every `create` and `unlock` it had already accepted returns or throws, then locks the coordinator with `explicit`, waits for `fullyLocked`, stops the coordinator's observers and timer, and then releases the owner lock; a second call returns at once. `currentsd` (`native/Owner/currentsd.swift`) starts an `OwnerHost` on the user's Application Support directory with a `CodeSigningPeerTrust` read from its Info.plist, starts its coordinator, and listens on `ownerServiceName` with `OwnerHost.listen(on:)`; it exits with status 75 (`EX_TEMPFAIL`) and no output when another owner runs, and on `SIGTERM` it shuts the host down and exits 0. The Mac app bundles `currentsd` in `Contents/MacOS` and `native/LaunchAgents/com.currents.owner.plist` in `Contents/Library/LaunchAgents`; the plist's `Label` and one `MachServices` name are `com.currents.owner`, its `BundleProgram` is `Contents/MacOS/currentsd`, and it sets neither `RunAtLoad` nor `KeepAlive`. The installation also bundles a signed authorization helper. `SMAppService.agent(plistName:)` registers an on-demand per-user LaunchAgent only after explicit install/setup consent. The actor `OwnerRegistration(service:)` in the `CurrentsTransport` target registers the owner's LaunchAgent through an `AgentService`: `status: SMAppService.Status`, `register() throws`, `unregister() async throws` and `openApprovalSettings()`. `SystemAgentService` makes those calls on `SMAppService.agent(plistName: "com.currents.owner.plist")` and `SMAppService.openSystemSettingsLoginItems()`. `state()` answers `RegistrationState` `notRegistered | enabled | requiresApproval | notFound | failed(domain:code:)`: the last register or unregister failure until a call succeeds or the service's status changes, and otherwise the service's status. `failed` keeps the error's domain and code but no system message text. `register(_:)` and `unregister(_:)` take `OwnerConsent` `granted | declined`; `declined` throws `RegistrationError.consentRequired` and calls nothing, and `granted` calls the service once and answers the new state. Denial or disabled background permission stays visible as `requiresApproval` or `failed`, and `openApprovalSettings()`, which opens Login Items, is the one action clients offer for it; clients never start `currentsd` another way or open a dataset themselves. The installed app need not run for CLI/stdio clients to launch the single owner through launchd. Uninstall unregisters with approval and handles record retention separately; it never deletes a dataset as an installation side effect. The macOS-only `CurrentsTransport` target, which links no Rust, holds the XPC protocol and the directory's wire types: `DirectoryRequest.encoded(pageCursor:) -> Data` writes a `Directory` request, and the `Decodable` `DirectoryPage` reads its answer's value, whose `DirectoryEntry` decoding throws on a `kind` it does not know. `ownerServiceName` is `com.currents.owner` and `ownerProtocolVersion` is 1. `ClientKind` is `app | cli | importer | mcp | authorizationHelper`, each with a fixed `clientID`. The `@objc` bootstrap protocol `OwnerBootstrap` has `hello(version: Int, client: String, reply: (NSXPCListenerEndpoint?, Int))`, whose reply is an endpoint and `HelloCode.ok`, or no endpoint and `unsupportedVersion` (another version or an unknown kind) or `locked`. It also has `protection(reply: (Data?))`, which answers the open dataset's JSON `ProtectionReport` only when `admitsSetup` passes for `protection`, and nil otherwise or while locked, and `create(reply: (Int))` and `unlock(reason: String, reply: (Int))`, whose reply is a `SetupCode`: `ok`, `refused`, `noDataset` (unlock only) or `alreadyOpen`. The `@objc` session protocol `OwnerSession` has `handshake(reply: (UUID))`, which answers the session UUID, and `send(_: Data, reply: (Int, Data))`, whose `SendCode` is `response | resultUnknown | locked | failed`, one for each `EngineAnswer` case; the bytes hold the response, the `failed` status as a little-endian `Int32`, or nothing. The `@objc` protocol `OwnerApproval` has the same `handshake`, `pending(session: UUID, command: UUID, reply: (Data?))`, which answers the JSON `PendingApprovalV1` or nil, and `approve(session: UUID, command: UUID, nonce: UUID, digest: String, reply: (Bool))`, which answers whether the engine recorded the approval. Its backup calls run on the host once the helper's session is bound: `setUpBackups(destination: String, reply: (String?, Int))` runs `BackupSetup.start` on a folder at an absolute path and answers the recovery key in groups of four, or nil, and a `BackupCode`; `proveRecoveryKey(_: String, reply: (Int))` runs `prove()` with the typed key; `keepDeviceCopy(_: Bool, reply: (Int))` runs `saveDeviceCopy(consent:)`; and `backUp(typed: String, reply: (Int))` runs `BackupScheduler.backUp(typed:)`. `BackupCode` is `ok | locked | wrongKey | setUpAgain | failed`: a malformed key or a refused restore check is `wrongKey`, and a missing setup key or backup under the active key ID is `setUpAgain`. `protocol PeerTrust: Sendable` has `admitsBootstrap(_: NSXPCConnection) -> Bool`, `admits(_: NSXPCConnection, as: ClientKind) -> Bool` and `admitsOwner(_: NSXPCConnection) -> Bool` and `admitsSetup(_: NSXPCConnection, for: SetupCall) -> Bool`, with `SetupCall` `create`, `unlock` or `protection`, which runs on a bootstrap connection when that call arrives. `CodeSigningPeerTrust(teamID: String?, identifiers: [ClientKind: String], owner: String? = nil)`, also built from the Info.plist keys `CurrentsTeamID`, `CurrentsClientIdentifiers` and `CurrentsOwnerIdentifier` by `init(info:)`, refuses a peer whose `effectiveUserIdentifier` differs from the owner's, refuses every peer when `teamID` is nil or a kind has no identifier, and otherwise sets a code-signing requirement naming the team and the kind's identifier (any Currents identifier for the bootstrap) before the connection resumes; `admitsOwner` refuses every owner when `teamID` or `owner` is nil, and otherwise sets a requirement naming the team and `owner`, without a user check. `OwnerService(engine:trust:coordinator:)` makes its `LockCoordinator` with a `willLock` hook. `listen(on:)` accepts a bootstrap connection only when `admitsBootstrap` passes and exports only `OwnerBootstrap`. `CodeSigningPeerTrust.admitsSetup` admits only the app for `create` and `protection` and the app or the CLI for `unlock`: it checks the peer's process against `setupRequirement(for:)`, which names the team and those identifiers and is nil without a team ID or one of them. `create` and `unlock` answer `refused` unless `admitsSetup` passes for the calling connection and call and a host is set, and otherwise run `OwnerHost.create()` or `unlock(reason:)`, answering `alreadyOpen` for `EngineError.alreadyOpen`, `noDataset` for `OwnerError.noDataset`, `refused` for any other error and `ok` otherwise. `hello` makes a new anonymous listener for the client's kind. Each endpoint accepts one connection, only when `admits(_:as:)` passes for that kind, and exports `OwnerApproval` for the `authorizationHelper` kind and `OwnerSession` for every other kind; accepting binds no session. The connection's first `handshake` binds a session with the kind's client ID, a new session UUID, a new grant UUID and the kind's scope: `app` and `cli` hold `SessionScope.owner`, `importer` reads nothing and sends only `PublishImport`, `mcp` holds `SessionScope.agent`, and `authorizationHelper` reads and sends nothing, and answers the UUID once the bind returns; a later `handshake` answers the same UUID, and a failed bind disconnects the client. A `send`, `pending` or `approve` before any `handshake` disconnects the client. `pending` and `approve` call `clientRequested()` and run `SessionEngine.pendingApproval(_: Data, on: EngineSession) async -> Data?` and `SessionEngine.approve(_: Data, on: EngineSession) async -> Bool` on the connection's own session with the JSON `ApprovalLookupV1` or `ApprovalV1` they build; `EngineActor` runs `currents_pending_approval_v1` and `currents_approve_v1`, copies and releases the pending buffer once, and answers nil or false for any status but `Ok` and for a failed copy or release. `send` calls `clientRequested()` and runs `SessionEngine.send` on the connection's own session. A connection's invalidation or interruption revokes its session once if `handshake` bound one, and the `willLock` hook invalidates every client connection and endpoint and returns after their sessions are revoked. Reconnection requires a new bootstrap. `actor XPCClient(client: ClientKind, trust: any PeerTrust, bootstrap:)`, where `bootstrap` opens the bootstrap connection and defaults to `NSXPCConnection(machServiceName: ownerServiceName)`, is the Mac client. `connect() async throws -> UUID` drops any session, checks the bootstrap connection with `admitsOwner`, sends `hello`, checks the endpoint connection with `admitsOwner` again, runs `handshake` and returns the session UUID; it throws `XPCClientError.ownerNotTrusted` (the check refused, or the OS reported a code-signing requirement failure), `.unsupportedVersion`, `.locked` or `.unavailable` and then holds no connection. `session: UUID?` is the current session, nil once its connection drops. `create() async throws -> SetupCode` and `unlock(reason: String) async throws -> SetupCode` check a new bootstrap connection with `admitsOwner`, make the one call and close the connection; they throw `ownerNotTrusted` or `unavailable` as `connect()` does. `send(_: Data) async -> OwnerAnswer` sends a JSON `RequestV1`; `OwnerAnswer` is `response(Data) | resultUnknown | locked | failed(Int32)`, one for each `EngineAnswer` case, plus `connectionLost` (the request left and no answer came, so a command may have committed, and the session is gone) and `disconnected` (no session, so nothing was sent). For the `authorizationHelper` kind, `connect()` uses `OwnerApproval` as the remote interface, `send` answers `disconnected` and sends nothing, and `pending(session:command:) async -> Data?` and `approve(session:command:nonce:digest:) async -> Bool` make the two approval calls, and `setUpBackups(destination:)`, `proveRecoveryKey(_:)`, `keepDeviceCopy(_:)` and `backUp(typed:)` make the backup calls and answer nil when the connection fails; for every other kind these answer nil or false and send nothing. A connection that fails before an approval call's reply drops the session. The macOS-only `CurrentsClient` target links `CurrentsTransport` and no Rust. Its `protocol OwnerLink: Sendable` has `connect() async throws -> UUID`, `send(_: Data) async -> OwnerAnswer`, `create() async throws -> SetupCode`, `unlock(reason: String) async throws -> SetupCode` and `protection() async -> Data?`, which answers the owner's JSON protection report or nil while locked, and `XPCClient` conforms. The `@MainActor @Observable` class `OwnerStatusModel(registration: OwnerRegistration, link: any OwnerLink)` holds `status: OwnerStatus`, one of `checking | notSetUp | needsApproval | setupFailed(domain:code:) | ownerMissing | locked | noDataset | unlockRefused | ownerNotTrusted | unsupportedVersion | unavailable | connected(session:)`, and only its actions change it; it runs no timer. `refresh()` reads `state()`: `notRegistered`, `requiresApproval`, `notFound` and `failed` give `notSetUp`, `needsApproval`, `ownerMissing` and `setupFailed`, and only `enabled` calls `connect()`, whose session gives `connected` and whose `XPCClientError` gives the status of the same name. `setUp()` calls `register(.granted)` once, only from the owner's press, and then `refresh()`; `openLoginItems()` calls `openApprovalSettings()`; `unlock()` calls `unlock(reason:)` once, then `refresh()` for `ok` and `alreadyOpen`, `noDataset` for `noDataset` and `unlockRefused` for `refused`; `create()` calls `create()` once and then `refresh()`; `retry()` calls `refresh()`. `OwnerStatus.action` names the one `OwnerAction` (`setUp | openLoginItems | unlock | create | retry`) each status offers. The actor `ReadClient(link: any OwnerLink, clock: @Sendable () -> Date)` is the client's one path to answers. `directory() async -> Reading<Directory>` reads every directory page, following `next_cursor`, and `query(_: ReadQuery<Output>, effectiveEnd: CivilDate) async -> Reading<Output>` sends one `Query` at a `ReadBasis` built from the last directory page's dataset, commit and versions, an effective scope that ends on `effectiveEnd` and the clock's instant. `Reading` is `loading | current(Value, basis:, health:) | historical(Value, basis:, processedHead:) | notCurrent(NotCurrent, lastCommit:)`: an answer whose health holds only `healthy`, `source_partial` or `source_stale` is `current`, or `historical` when its basis commit is before its `processed_head`, and any other answer, or none, is `notCurrent` with its reason, the commit of the last current or historical reading and none of its values. `NotCurrent` is `locked` (the link answers `locked`, the health holds `locked`, or the owner refuses with `Locked`), `offline(connectionLost | disconnected)`, `resultUnknown`, `failed(Int32)`, `integrityFailed` (health `integrity_failed` or a refusal of class `integrity_failure`), `recovering` (health `recovery_in_progress`, `projection_lagging`, `reopen_required` or `migration_required`), `refused(EngineError)` for any other refusal, or `unreadable` for an answer that does not decode as the one the client asked for. A refusal of class `unauthorized` with next action `authenticate` makes the client call `connect()` once and send the same request once more. A `stale_basis` refusal of a query makes it read the directory again and send the query once more at the new head. `Reading.action` names the one `ReadingAction` (`unlock | retry | refresh`) a reading offers: `unlock` for `locked`, `refresh` for a historical reading and for `refused`, and `retry` for every other reason. Its `Decodable` wire types throw on a `kind`, health code, error class or next action they do not know. `AmountText.render(_: Amount, unit: DirectoryUnit)` writes an amount's decimal text with string operations only. The `@MainActor @Observable` `DirectoryModel(read:)` holds the directory's accounts, each named by its components' names joined with " / ", its units and its party, category and tag names as a `Reading`. `FixtureLink(contentsOf:)` answers each request with the answer a fixture file pairs with an equal request, compared as parsed JSON, records each request and answers `failed(1)` to any other; the Rust test `cur_037_native_fixtures` records `fixtures/native/v1/` from the engine. The Mac app `CurrentsApp.app` (`native/App/`) is the `app` client. It builds `XPCClient(client: .app, trust: CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:]))` and `OwnerRegistration(service: SystemAgentService())`, shows one SwiftUI window whose restoration is disabled, with the status's heading, sentence and action button and an Owner menu that enables only that action. The window's sidebar lists the directory's accounts by display name under "Accounts", and `ReadingStateView` shows the directory reading's basis line ("Through commit N", with ", effective to D" when its scope ends) or its not-current reason with the reading's action. The View menu's Refresh (Command-R) reads the directory again. A Debug build launched with `-CurrentsFixture <path>` reads through a `FixtureLink` over that file in place of `XPCClient`. The app links `CurrentsClient` and `CurrentsTransport` but no Rust and no Spotlight or QuickLook framework. The macOS-only `CurrentsApproval` target links `CurrentsTransport` and LocalAuthentication and no Rust. `ApprovalSummary(pending:)` parses a `PendingApprovalV1` into the decision kind, the approval scope's accounts, the effects' amounts as the engine wrote them (`ApprovalAmount { coefficient, scale, unit }`), the counts of records and invalidations, the warning classes, the command ID and the issue time, and `lines` lists them for display. `protocol ApprovalPresenter: Sendable` has `confirm(_: ApprovalSummary) async -> Bool` and `protocol OwnerAuthenticator: Sendable` has `authenticate(reason: String) async -> Bool`; `LocalOwnerAuthenticator` evaluates `deviceOwnerAuthentication` on a new `LAContext` for each call. `ApprovalHelper(client: XPCClient, presenter:, authenticator:)` has `run(session: UUID, command: UUID) async -> ApprovalOutcome`, with `ApprovalOutcome` `approved | declined | notAuthenticated | noPending | ownerUnavailable`: it connects, reads the pending preview, asks the presenter and then the authenticator, and approves only after both say yes, and each refusal ends the run before the next step. `BackupHelper(client: XPCClient, presenter: any BackupPresenter, authenticator:)` sets backups up and backs up with a typed recovery key: `protocol BackupPresenter: Sendable` has `chooseFolder() async -> URL?`, `show(recoveryKey: String) async`, `typeRecoveryKey() async -> String?` and `keepsDeviceCopy() async -> Bool`, where nil means the owner cancelled. `setUp() async -> BackupOutcome` authenticates, asks for the folder, connects, calls `setUpBackups(destination:)` with the folder's path, shows the key it answers, passes the typed key to `proveRecoveryKey` and the Keychain answer to `keepDeviceCopy`; `backUp() async -> BackupOutcome` authenticates, asks for the typed key, connects and calls `backUp(typed:)`. Each sends the owner process nothing before the owner authenticates and answers the first panel or field, and each failed step ends the run. `BackupOutcome` is `done | cancelled | notAuthenticated | wrongKey | setUpAgain | locked | failed | ownerUnavailable`, with `BackupCode`'s cases mapped by name, a connection the owner refuses as locked mapped to `locked`, and any other failed connection or a missing reply mapped to `ownerUnavailable`. The app bundle holds the helper's executable at `Contents/MacOS/currents-approve` (`native/Approve/currents-approve.swift`). It takes exactly `--session <UUID> --command <UUID>`, `--set-up-backups` or `--back-up` and exits 64 (`EX_USAGE`) for any other arguments. It runs `ApprovalHelper` with an `authorizationHelper` client whose `CodeSigningPeerTrust` reads its own embedded Info.plist, an `NSAlert` presenter and `LocalOwnerAuthenticator`, writes nothing to standard output, and exits 0 for `approved`, 1 for `declined`, 2 for `notAuthenticated`, 3 for `noPending` and 69 (`EX_UNAVAILABLE`) for `ownerUnavailable`. The two backup modes run `BackupHelper` with an open panel, alerts and a secure field, write nothing to standard output, log no key, and exit 0 for `done`, 1 for `cancelled`, 2 for `notAuthenticated`, 4 for `wrongKey`, 5 for `setUpAgain`, 6 for `locked`, 7 for `failed` and 69 for `ownerUnavailable`. The synthetic build's Info.plist sets neither `CurrentsTeamID` nor `CurrentsOwnerIdentifier`, so the helper refuses every owner and exits 69 without sending anything: an approval run exits before it shows a window, and a backup run exits after the owner authenticates and answers the first panel or field. The app bundle also holds the `currents` command at `Contents/MacOS/currents` (`native/CLI/currents.swift`), a `cli` client whose `CodeSigningPeerTrust` reads its own embedded Info.plist. `CLIRunner(client:registration:input:launcher:)` sends one request per run and answers a `CLIOutcome` with the exit status and the stdout and stderr bytes; `docs/cli.md` gives its commands, envelope and exit statuses. Its `submit` sends a `Preview`, runs `launcher`, an `ApprovalLauncher`, with the session and the command ID, and sends the identical body in a `Submit` on the same session, with the approval text `helper`, only when the launcher answers `approved`. The command's launcher is a `BundledHelper` for the `currents-approve` in its own `Contents/MacOS` directory. `HelperOutcome` maps the helper's exit status, and any other status, a signal or a helper that could not start is `failed`. It may ask the owner to `unlock`, never to `create`, and opens no dataset itself. The app bundle also holds the MCP bridge at `Contents/MacOS/currents-mcp` (`native/MCP/currents-mcp.swift`), an `mcp` client whose `CodeSigningPeerTrust` reads its own embedded Info.plist. It runs the macOS-only `CurrentsMCP` target, which links `CurrentsTransport` and no Rust. `protocol OwnerChannel: Sendable` has `connect() async throws -> UUID` and `send(_: Data) async -> OwnerAnswer`, and `XPCClient` conforms. The actor `MCPServer(channel:tools:)` answers one JSON-RPC 2.0 message per `handle(_:)` call: `initialize`, `tools/list`, `tools/call`, and -32601 for any other method. It lists exactly the tools in `fixtures/contracts/v1/mcp-tools.json`, which the executable embeds in its `__TEXT,__mcp_tools` section; `docs/security/agent-access.md` gives each tool's request and the retry rules. An interruption or invalidation of either connection drops the session for good; the client invalidates an interrupted connection and reconnects only when the caller calls `connect()`. After `connectionLost`, `GetCommandResult` with the original command ID, or the identical command body in a `Submit` whose envelope names the new session, answers the one commit. `OwnerService` has an internal test hook, `dropsNextReply`, that disconnects the next `send`'s client after the engine answers and before the reply goes out. A session's capability is ephemeral: it lives only in `SessionGrants` and never enters history. Trusted approval helper binds challenge/digest/session/instance, five-minute one-use token and fresh LocalAuthentication. Scope filtering applies before rows/aggregate/errors/counts/explanation construction, not just response redaction.

<a id="c15"></a>

## C15: Mobile ingress, owners CUR-044–046

Files: `native/CurrentsCapture/Sources/{CaptureQueue,FinanceKitAdapter,Pairing,BundleTransfer}.swift`, `crates/currents-acquisition/src/mobile.rs`.

`PairingV1 { pairing_id,device_id,epoch,source_scope,revoked }`; `IngressBundleV1 { pairing_id,epoch,batch_number,previous_digest,capture_metadata,evidence }`; `IngressAckV1 { pairing_id,epoch,batch_number,bundle_digest,commit }`. All in C13 SQLCipher transfer envelopes under unique ingress key, not data/recovery keys. `MobileIngress::accept(state,&IngressBundleV1)->Result<DecisionPlan,EngineError>` deduplicates batch/digest and preserves gaps; acknowledgment emitted after durable receipt. `CaptureQueue` retains until authenticated matching ack, encrypted/device-protected; one-time owner-verified QR pairing, system file handoff; no automatic cloud target. Rotation waits for ack or immediate revocation invalidates old epoch, then repackages retained evidence with original capture metadata.

<a id="c16"></a>

## C16: Production gates, owners CUR-004, CUR-042, CUR-044, CUR-047, CUR-048, CUR-053, CUR-054, CUR-056, CUR-057, CUR-058

`QualificationReportV1 { gate,inputs,platform,versions,tests,evidence,status,limitations }` is a non-financial build artifact. `ProductionReadinessV1` is a local checklist with account inventory/ownership/timezone/reporting currency; adopted source precedence/freshness/openings/withholding; provider scope/coverage/cost/consent; Apple route and explicit owner-accepted limitations; independent backup/offline recovery proof; signed-client and optional agent scope proof. Gate statuses are `Unassessed|Blocked|Passed|OwnerAcceptedLimitation`; limitations cannot waive constitutional invariants. No due dates, owners' identities or private financial details appear in public reports. Every ticket has one accountable role; the role is assigned to a person at implementation kickoff, not an invented external assignee.

<a id="c17"></a>

## C17: Transfer-only iOS library, owner CUR-058

Files: `crates/currents-transfer/src/{lib,archive,ffi}.rs`, `include/currents_transfer.h`, `native/CurrentsCapture/Sources/TransferActor.swift`. Build staticlib/XCFramework for aarch64-apple-ios and aarch64-apple-ios-sim. The locked libsqlite3-sys 0.37.0 source selects Apple crypto when host and target contain apple; qualify that exact provider and prevent OpenSSL override leakage. Source support is not device qualification.

`TransferArchive::encode(payload:TransferPayloadV1,key:IngressKey,destination:&Path)->Result<ContainerReport,EngineError>` and `TransferArchive::decode(path:&Path,key:IngressKey)->Result<TransferPayloadV1,EngineError>` share the documented bounded ingress/ack schema and canonical bytes with the Mac adapter. Container verification includes profile/key, kind/schema, references/digests, gap metadata and self-contained finalization, never full domain replay. The crate cannot reference domain/accounting/service or accept DatasetKey/RecoveryKey. It uses private currents-cipher connection initialization and explicit awaited shutdown, not the production owner-service ABI.

Private bounded C functions are `currents_transfer_encode_v1(payload,len,key,key_len,destination,destination_len,out_operation)->Status`, `currents_transfer_decode_v1(archive_bytes,len,key,key_len,out_operation)->Status`, `currents_transfer_poll_v1(operation,out_buffer,out_len)->Status`, `currents_transfer_copy_v1(buffer,destination,capacity,out_written)->Status`, `currents_transfer_release_v1(buffer)->Status` and `currents_transfer_close_v1(operation)->Status`. Paths are supplied only by the trusted capture app's protected staging directory, never by source contents. Opaque operation/buffer handles are generation-tagged; explicit input/key lifetime and valid C memory obligations, limits, panic containment and actor cleanup match C14 without its owner/session authority. Copy/release handles belong to their operation. No financial command,full restore or owner-key/session API is linked/exported.

`TransferActor` keeps work off the main actor and controls device-protected temporary files and key memory. Wrong key/profile/kind fails closed; all final files/acks reopen without sidecars. Actual device and simulator tests include canaries, interrupted closure, duplicate/late buffers, debug/release memory harness and Mac↔iOS cross-process canonical interoperability. Desktop crypto proof is not substituted.

### CUR-011 implementation clarification

The headless verifier may build a `RecoveryKey` from the owner's typed secret
through an explicit dependency on `currents-cipher`; it still cannot use
SQLx/sys, native accounting, network or Apple APIs. C06 integration tests may
use dev-only storage→service/domain edges; production storage remains service-free.

C06 `DomainState.domain_digest` records exact accepted prefix continuity beside
its nonauthoritative latest-ID index. Full comparison hashes ordered authority,
not that lossy index. `Service::recover_into(destination)` requires a fresh
host-supplied encrypted shadow, holds serial exclusion, verifies complete
correspondence and unchanged source, and only then publishes the verified prefix.
It runs in a task the service owns, so a dropped caller leaves no recovery
behind. Before it clears the prefix it refuses a destination that is not empty
and any admitted command that has not finished; a refused recovery leaves the
prefix and health unchanged. A busy store stops it with `StorageFailure` and
restores the prior prefix and health. It holds admission exclusion only while
it checks admitted work and clears the prefix. Command status and command
cancel answer during replay: history returns a committed command, the admission
ledger returns a finished one, and any other command reads `ResultUnknown`. Each
answer carries health `RecoveryInProgress`. A preview during replay returns
`IncompleteBasis`. `Service::cancel_recovery()`
stops a running recovery at its next checkpoint, at most one replayed commit or
one full-history check away. A recovery it reaches returns `Canceled` even if
replay had finished, publishes no prefix, leaves health `RecoveryInProgress`
and leaves the source unchanged. `close` cancels a running
recovery the same way instead of waiting for it.
A separately rebuilt destination does not repair or grant write authority to a
damaged source. Active file/key generation switching remains C13/CUR-032.

New catalog/adoption records are checked against the exact prior
command-admission prefix and their complete emitted record set; a future policy
cannot repair an earlier reference.
C06 then performs frozen native correspondence and the C08 semantic audit before
activating the projection. Replay re-admits a replacement segment only when the
plan derived again from the prior prefix matches it exactly. Unsupported
association, general allocation and occurrence semantics remain fail-closed. S1 fixtures are explicitly
synthetic typed-history evidence, not provider export grammars.
