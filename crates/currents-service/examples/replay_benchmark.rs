//! Release-mode benchmark of full startup replay at household scale (#263).
//!
//! This is a developer tool, not a test. It builds a synthetic ten-year
//! household history through the storage writer's commit path, then times
//! opening the store and `Service::recover_into`. See `docs/performance.md`
//! for the results.
//!
//! ```text
//! cargo run --release --locked -p currents-service --example replay_benchmark -- \
//!     generate --out DIR --sizes 5000,20000,50000 [--statements KIB]
//! cargo run --release --locked -p currents-service --example replay_benchmark -- \
//!     measure --source DIR/source-5000.db --runs 2 [--modes replay,phases]
//! cargo run --release --locked -p currents-service --example replay_benchmark -- \
//!     commands --source DIR/source-5000.db [--rounds N]
//! cargo run --release --locked -p currents-service --example replay_benchmark -- \
//!     snapshot --store DIR/source-50000.db --from DIR/source-45000.db --out DIR/launch.db
//! cargo run --release --locked -p currents-service --example replay_benchmark -- \
//!     launch --source DIR/launch.db
//! ```
//!
//! `generate` writes one history and copies the store each time its record
//! count passes a size, so every smaller store is a prefix of the larger
//! ones. Each account imports a daily feed by default. With `--statements`,
//! each account instead imports one statement a month: a file of the month's
//! rows and a statement document of `KIB` kibibytes. `measure` runs `replay`
//! and `phases` in child processes under `/usr/bin/time` to read their peak
//! resident memory and CPU time. `replay` opens the source and runs
//! `Service::recover_into` into a fresh destination. `phases` repeats the
//! same work with a timer around each phase and reports the process's user
//! CPU time by tenth of the history. `open` only opens the store, for sizes
//! too large to replay, and prints its audited head's domain digest, so two
//! stores can be compared. `read` opens the store and then reads and verifies
//! the whole history five times, which isolates the cost of one
//! whole-history pass. `commands` replays a copy of the store into a service
//! and then times `Service::preview`, `Service::submit` and position queries
//! as an owner's client calls them.
//!
//! `snapshot` copies `--store` to `--out` and writes into the copy the
//! snapshot that a full-replay launch and clean close of a copy of `--from`
//! store. `--from` must be a prefix of `--store`; with the same store as
//! both, the snapshot sits at the tip. `launch` launches a copy of the
//! source with `Service::launch` and previews one command. It prints
//! `ready_s`, the wall time from the start of `EncryptedStore::open` until
//! that preview succeeds, the `through` the launch used, the launch's time,
//! the time to read, check and decode the snapshot alone, and the rest of
//! the launch: the commits after the snapshot, plus the tip check and record
//! count every launch makes.
//!
//! All data is synthetic and every store uses the public fixture key.
use currents_accounting::AccountingAdapter;
use currents_acquisition::{
    capture::BoundedEvidence, identity::RelationshipSourceParser, parse::FileParser,
};
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_domain::{
    ReplayEngine, audit_trail::AuditTrail, catalog::CatalogEngine, evidence::EvidenceEngine,
    evidence::ValidatedEvidenceBatchV1, expiry::PendingExpiryEngine, fx::FxEngine,
    investments::InvestmentEngine, loans::LoanEngine, manual::ManualEngine, matches::MatchEngine,
    organization::OrganizationEngine, policy::PolicyEngine, recognition::RecognitionEngine,
    rules::RuleEvaluator,
};
use currents_planning::{
    calendar::CalendarEngine,
    commitments::{CommitmentEngine, resolve_occurrence},
};
use currents_protocol::{
    AuthorizationEnvelope, CommandBodyV1, OperationV1, PositionQueryV1, ProtocolVersion,
    QueryOutputV1, QueryV1, RequestContext, TrustedClock,
};
use currents_service::{
    ApprovalChallenge, DomainPlanner, HostGrants, ImportEvidence, ReadScope, ResultAccess, Service,
    ServiceProfile, SnapshotV1,
};
use currents_storage::{
    CommitControl, EncryptedStore, EvidenceHashes, PreparedCommit, UncheckedBasis,
};
use currents_types::{
    accounting::{AccountingIndex, FrozenNativeOperationV1},
    amount::Amount,
    associations::{AssociationRequestV1, RelationshipSourceRowV1},
    errors::{EngineError, Health},
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, CaptureBatch, CoverageStatus, EvidenceAllocationV1,
        EvidenceContent, HoldingsProfile, HoldingsSecurity, ImportContext, ImportFormat,
        ImportReceiptV1, ImportResult, ImportRowIds, ObservationKind, ObservationVersionV1,
        ParserProfile, RatesProfile, ReportedFieldV1, SourceAliasV1, SourceIdentityV1,
        SyntheticHoldingRowV1, SyntheticHoldingsV1, SyntheticPriceRowV1, SyntheticRateRowV1,
    },
    fx::{FxBasisV1, FxFeesV1, FxQuoteV1, FxRateTermsV1, FxRequestV1},
    ids::{
        AccountId, AdoptionId, CaptureId, ClaimId, CommandId, CommitSeq, CommitmentId, ComponentId,
        ConnectionId, DatasetId, Digest, EventId, Fraction, Id, InstanceId, LegId, ObservationId,
        Ordinal, OrganizationId, PlannedLegId, PositionId, RuleGrantId, RuleId, Seconds,
        SecurityId, SegmentId, UnitId,
    },
    investments::{
        CorporateActionRequestTermsV1, CorporateActionRequestV1, DisposalBasisRequestV1,
        LotSelectionV1, LotTransferRequestV1, PositionV1, SecurityDeclarationV1,
        SecuritySourceIdV1, SecurityV1, SplitAdjustmentRequestV1, SplitCorrectionRequestV1,
        SplitRequestV1, SplitV1, TradeRequestV1, TradeSideV1,
    },
    ledger::{
        AccountClass, AuthorityKind, CorrectionChangeV1, CorrectionRequestV1, CorrectionV1,
        DecisionKind, FinancialEventV1, FinancialLegV1, InterpretationV1, Lifecycle, NormalSign,
        PostingV1, RecognitionKind, RecognitionV1, UnitCatalogV1, UnitDefinition, UnitKind,
    },
    loans::{LoanAmountV1, LoanInterestV1, LoanPaymentV1, LoanPortionsV1},
    manual::ManualPositionV1,
    measure::{Money, Rate},
    organization::{
        LegValueRequestV1, LegValueV1, OrganizationChangeV1, OrganizationFieldV1,
        OrganizationKindV1, OrganizationRecordV1, OverrideActionV1, RuleDefinitionV1, RuleGrantV1,
        RuleScopeV1, ValueChangeV1,
    },
    planning::{
        CivilDateV1, CommitmentKindV1, CommitmentV1, CommitmentVersionV1, ForecastAssumptionV1,
        ForecastMonthsV1, ForecastRequestV1, OccurrenceKeyV1, OccurrenceMatchV1, PlannedLegV1,
        PlanningAmountsV1, PlanningEmptyV1, RecurrenceIntervalV1, RecurrenceV1, ScenarioV1,
        SettlementRuleV1, StartingInclusionV1,
    },
    policy::{
        DatasetPolicyRevisionV1, DatePolicyReferenceV1, FreshnessSourceV1, FreshnessThresholdV1,
        OwnershipV1, PolicyChangeV1, PolicyReferenceV1, SetDatasetPolicyV1,
    },
    queries::AccountScope,
    recognition::{
        AccountCatalogRevisionV1, AccountOriginV1, ActivityKindV1, ActivityRequestV1,
        ActivityStatusV1, AdoptedLegV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1,
        MovementActivityV1, OpeningBasisV1, PendingExpiryV1, PostedActivityV1, RecognitionTermsV1,
        SourceFacetBindingV1,
    },
    reconciliation::{
        ClaimQueryV1, ConfirmReconciliationV1, DisputeReconciliationV1, ReconciliationKindV1,
        ReconciliationRequestV1,
    },
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1, ReviewDisposition, RevisionV1},
    requests::{ReviewDispositionV1, SetAccountCatalogV1},
    results::{
        AccountingIntent, CommandResultV1, CommandState, DecisionPlan, EffectsV1,
        MetadataDeclarationV1,
    },
    segments::{SegmentBackfillV1, SegmentReplacementV1},
    state::DomainState,
    time::{
        Date, DateBasis, DateScope, OffsetDateTime, ReadBasis, RecordedInstant, SourceValue,
        TemporalValue,
    },
};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(
    dead_code,
    reason = "the benchmark uses a few of the shared fixture helpers"
)]
mod fixture;
#[path = "../../currents-domain/tests/support/security_transfers.rs"]
mod security_transfers;
#[path = "../../currents-domain/tests/support/transfers.rs"]
#[allow(
    dead_code,
    reason = "the benchmark uses the transfer family the security families build on"
)]
mod transfer_fixtures;

type Fallible<T> = Result<T, String>;

fn fail<E: std::fmt::Debug>(context: &'static str) -> impl FnOnce(E) -> String {
    move |error| format!("{context}: {error:?}")
}

/// The public synthetic fixture key, never a key for private data.
fn source_key() -> DatasetKey {
    DatasetKey::new([0x10; 32])
}

/// The ID `n` names. Every caller passes a nonzero `n`, so it is never nil.
fn fresh<T: Id>(n: u128) -> T {
    T::new(uuid::Uuid::from_u128(n)).unwrap_or_else(|| unreachable!("a nonzero UUID"))
}

fn dataset() -> DatasetId {
    fresh(1000)
}

/// The connection that reports the daily euro rate.
fn rates_feed() -> ConnectionId {
    fresh(1001)
}

/// The household's zone. Genesis retains its bundled TZif bytes, so the
/// commitment's calendar names bytes the history holds.
const ZONE: &str = "America/New_York";

fn calendar() -> Fallible<CalendarEngine> {
    let (zone, tzif) = jiff_tzdb::get(ZONE).ok_or("no zone")?;
    CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif).map_err(fail("calendar"))
}

fn usd() -> UnitDefinition {
    UnitDefinition {
        id: fixture::id(1),
        exponent: 2,
        native_code: "USD".into(),
        kind: UnitKind::Currency,
    }
}

/// `cents` in dollars.
fn dollars(cents: i64) -> Fallible<Amount> {
    Amount::new(cents.into(), 2, usd().id).map_err(fail("amount"))
}

/// The dataset policy every command is governed by.
fn governing() -> PolicyReferenceV1 {
    PolicyReferenceV1 {
        identity: fixture::id(104),
        version: 1,
    }
}

/// Deterministic splitmix64, so every run builds the same history.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A civil day and its position, counted from 2016-01-01.
#[derive(Clone, Copy)]
struct Day {
    date: Date,
    index: u32,
}
impl Day {
    fn first() -> Fallible<Self> {
        Ok(Self {
            date: Date::from_ordinal_date(2016, 1).map_err(fail("first day"))?,
            index: 0,
        })
    }
    fn next(self) -> Fallible<Self> {
        Ok(Self {
            date: self.date.next_day().ok_or("no next day")?,
            index: self.index + 1,
        })
    }
    fn text(self) -> String {
        self.date.to_string()
    }
    fn instant(self, time: &str) -> Fallible<RecordedInstant> {
        serde_json::from_str(&format!("\"{}T{time}Z\"", self.text())).map_err(fail("instant"))
    }
}

/// The owner's policy revision after version `prior`, from `day`: freshness
/// thresholds of `days` for the `estimates` of the house and the car, with
/// its basis at commit `through`.
fn freshness(
    prior: Option<u32>,
    estimates: [ComponentId; 2],
    days: [u64; 2],
    day: Day,
    through: CommitSeq,
) -> Fallible<SetDatasetPolicyV1> {
    let thresholds = estimates
        .into_iter()
        .zip(days)
        .map(|(component, days)| FreshnessThresholdV1 {
            source: FreshnessSourceV1::Component(component),
            seconds: Seconds(days * 86_400),
        })
        .collect();
    Ok(SetDatasetPolicyV1 {
        policy_id: governing().identity,
        prior_version: prior,
        effective_scope: DateScope {
            start: Some(day.date),
            end: None,
            basis: DateBasis::Effective,
        },
        ownership_perimeter: None,
        source_priority: None,
        freshness_thresholds: Some(PolicyChangeV1 {
            value: SourceValue::Known(thresholds),
            basis: ReadBasis {
                dataset_id: dataset(),
                through_commit: through,
                effective_scope: DateScope {
                    start: None,
                    end: Some(day.date),
                    basis: DateBasis::Effective,
                },
                evaluation_instant: day.instant("12:00:00")?.0,
                query_semantics_version: 1,
                selection_policy_version: 1,
                unit_catalog_version: 1,
            },
        }),
        reporting_currency: None,
    })
}

/// How many savings accounts declare an alias and report a daily balance.
const ALIASED: usize = 2;

/// The synthetic source of `connection`'s imports.
fn synthetic_source(connection_id: ConnectionId) -> SourceIdentityV1 {
    SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id,
        device_id: None,
    }
}

/// The original ID of each daily balance row `account`'s feed reports,
/// which its catalog's alias names.
fn balance_id(account: AccountId) -> String {
    format!("balance-{}", account.uuid())
}

fn decimal(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let cents = cents.unsigned_abs();
    format!("{sign}{}.{:02}", cents / 100, cents % 100)
}

/// What one synthetic household activity commits once its rows are imported.
#[derive(Clone, Copy)]
enum Act {
    /// A posted movement against a spending or income category.
    Post(AccountId),
    /// A card purchase that first arrives as pending hold `n`.
    Hold(usize),
    /// The posted purchase that settles hold `n`, against a category.
    Settle(usize, AccountId),
    /// The owner expires hold `n`, which never posted.
    Expire(usize),
    /// A buy of position `n`.
    Trade(usize),
    /// A sale of part of position `n`.
    Sell(usize),
    Exchange,
    /// A payment on loan `n`, with its principal and interest in cents.
    Loan(usize, i64, i64),
    /// The owner renames an account.
    Rename(AccountId),
    /// The owner's dated estimate of an asset's value, in cents.
    Estimate(AccountId, i64),
    /// The owner sets the house's and the car's freshness thresholds, in
    /// days.
    Policy(u64, u64),
    /// An import of the day's euro rate in dollars, in ten-thousandths.
    Rates(i64),
    /// An import of the day's holdings snapshot: each position's quantity
    /// in shares.
    Holdings([i64; 3]),
    /// A daily balance of an aliased account, which the owner never adopts.
    Balance,
    /// The owner opens an account from what its source reports the day
    /// before the history starts: a balance in cents for a cash account, a
    /// holding in shares for a position's quantity account.
    Open(AccountId, i64),
}

impl Act {
    fn kind(self) -> &'static str {
        match self {
            Self::Post(_) => "post",
            Self::Hold(_) => "hold",
            Self::Settle(..) => "settle",
            Self::Expire(_) => "expire",
            Self::Trade(_) => "trade",
            Self::Sell(_) => "sell",
            Self::Exchange => "exchange",
            Self::Loan(..) => "loan",
            Self::Rename(_) => "rename",
            Self::Estimate(..) => "estimate",
            Self::Policy(..) => "policy",
            Self::Rates(_) => "rates",
            Self::Holdings(_) => "holdings",
            Self::Balance => "balance",
            Self::Open(..) => "open",
        }
    }
}

/// An activity's rows as reporting account, unit code and decimal amount.
type Rows = Vec<(AccountId, String, String)>;

/// One synthetic household activity before it is imported: what it
/// commits, the day it happens, and its rows.
struct Activity {
    act: Act,
    day: Day,
    rows: Rows,
}

struct Security {
    id: SecurityId,
    unit: UnitDefinition,
    quantity: AccountId,
    carrying: AccountId,
    control: AccountId,
    position: PositionId,
}

/// A loan the household pays each month from checking, at a fixed payment
/// whose split between principal and interest follows the balance.
struct Loan {
    account: AccountId,
    interest: AccountId,
    payer: AccountId,
    /// The day of the month, the payment and the opening balance in cents,
    /// and the monthly rate in basis points.
    day: u8,
    payment: i64,
    balance: i64,
    rate: i64,
}

struct Household {
    checking: Vec<AccountId>,
    savings: Vec<AccountId>,
    cards: Vec<AccountId>,
    brokerage: AccountId,
    euro_cash: AccountId,
    expenses: Vec<AccountId>,
    euro_expense: AccountId,
    opening: AccountId,
    opening_eur: AccountId,
    disposal: AccountId,
    salary: AccountId,
    interest: AccountId,
    exchange_usd: AccountId,
    exchange_eur: AccountId,
    securities: Vec<Security>,
    house: AccountId,
    car: AccountId,
    loans: Vec<Loan>,
    accounts: usize,
}

struct Generator {
    store: EncryptedStore,
    path: PathBuf,
    state: DomainState,
    /// What the audits established for `state`, as replay keeps it.
    trail: AuditTrail,
    ids: Ids,
    records: usize,
    commits: usize,
    kinds: BTreeMap<&'static str, usize>,
    activities: BTreeMap<&'static str, usize>,
    /// The source connection each account's imports come from.
    connections: BTreeMap<AccountId, ConnectionId>,
    /// The day each command is recorded.
    today: Day,
    /// Each account's latest catalog request.
    catalog: BTreeMap<AccountId, CatalogRequestV1>,
    /// The pending adoption of each hold not yet settled or expired.
    holds: BTreeMap<usize, AdoptionId>,
    /// The latest dataset policy revision.
    policy: Option<u32>,
    /// The spending categories the owner assigns, as first versions.
    categories: Vec<OrganizationId>,
    /// The legs the latest commit wrote.
    legs: Vec<LegId>,
    /// The calendar of the spending commitments.
    calendar: Option<CommitmentEngine>,
    /// Each payer's daily spending commitment and its planned leg.
    budgets: BTreeMap<AccountId, (CommitmentId, PlannedLegId)>,
}

fn eur() -> UnitDefinition {
    UnitDefinition {
        id: fresh(0xbe00 << 64 | 7000),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    }
}

impl Generator {
    fn id<T: Id>(&mut self) -> T {
        self.ids.next()
    }

    /// The genesis commit: dataset, policies, units and their native
    /// declaration, as the service tests write it before the service opens.
    async fn create(path: &Path) -> Fallible<Self> {
        let store = EncryptedStore::open(path, source_key(), CipherProfileV1)
            .await
            .map_err(fail("create source"))?;
        let empty = store
            .writer()
            .audited_prefix()
            .await
            .map_err(fail("empty prefix"))?
            .native_head;
        let state = DomainState::new(AccountingIndex::empty(empty));
        let trail = AuditTrail::verified(&state).map_err(fail("audit"))?;
        let mut generator = Self {
            store,
            path: path.to_path_buf(),
            state,
            trail,
            ids: Ids(0xbe00 << 64),
            records: 0,
            commits: 0,
            kinds: BTreeMap::new(),
            activities: BTreeMap::new(),
            connections: BTreeMap::new(),
            today: Day::first()?,
            catalog: BTreeMap::new(),
            holds: BTreeMap::new(),
            policy: None,
            categories: Vec::new(),
            legs: Vec::new(),
            calendar: None,
            budgets: BTreeMap::new(),
        };
        let mut template = fixture::monetary_state();
        let mut records = Vec::new();
        for (_, record) in std::mem::take(template.records_mut()) {
            match record {
                AuthoritativeRecordV1::Dataset(mut d) => {
                    d.id = dataset();
                    d.household_timezone = SourceValue::Known(ZONE.into());
                    records.push(AuthoritativeRecordV1::Dataset(d));
                }
                AuthoritativeRecordV1::DatasetPolicy(_)
                | AuthoritativeRecordV1::UnitCatalog(_)
                | AuthoritativeRecordV1::DateConversionPolicy(_) => records.push(record),
                _ => {}
            }
        }
        let euro_catalog = generator.id();
        records.push(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: euro_catalog,
            revision: RevisionV1::first(euro_catalog),
            units: vec![eur()],
        }));
        let (_, tzif) = jiff_tzdb::get(ZONE).ok_or("no zone")?;
        let timezone = calendar()?.calendar_data().timezone_data;
        let connection_id = generator.id();
        records.push(AuthoritativeRecordV1::ImportReceipt(ImportReceiptV1 {
            id: generator.id(),
            source: SourceIdentityV1 {
                source: "synthetic".into(),
                connection_id,
                device_id: None,
            },
            adapter_version: "synthetic-timezone/1".into(),
            parser_version: "1".into(),
            requested_coverage: vec![],
            reported_coverage: vec![],
            received_time: generator.today.instant("12:00:00")?,
            result: ImportResult::Complete,
            cursor: SourceValue::Absent,
            contents: vec![timezone.clone()],
        }));
        let evidence = vec![EvidenceContent {
            digest: timezone.digest,
            bytes: tzif.to_vec(),
        }];
        let units = records
            .iter()
            .filter_map(|r| match r {
                AuthoritativeRecordV1::UnitCatalog(c) => Some(c.units.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        let intent = AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
            accounts: vec![],
            units,
        });
        let batch =
            AccountingAdapter::freeze(&intent, &generator.state).map_err(fail("freeze genesis"))?;
        let instructions =
            AccountingAdapter::instruction_bytes(&batch).map_err(fail("genesis bytes"))?;
        let manifest_id = generator.id();
        let command: CommandId = generator.id();
        generator
            .store
            .writer()
            .commit(
                UncheckedBasis(&generator.state),
                PreparedCommit {
                    evidence,
                    decision_plan: DecisionPlan {
                        records,
                        invalidations: vec![],
                        accounting: intent,
                    },
                    frozen_batch: batch,
                    prior_head: CommitSeq(0),
                    result: CommandResultV1 {
                        command_id: command,
                        digest: Digest([13; 32]),
                        state: CommandState::Committed,
                        commit: None,
                        effects: EffectsV1 {
                            records: vec![],
                            accounts: vec![],
                            amounts: vec![],
                            invalidations: vec![],
                        },
                        health: vec![],
                        rule_runs: vec![],
                    },
                    decisions: vec![],
                    manifest_id,
                    control: Arc::new(CommitControl::default()),
                },
            )
            .await
            .map_err(fail("commit genesis"))?;
        generator.advance(command, &instructions).await?;
        Ok(generator)
    }

    /// Move the planning state and its audit trail over the commit the
    /// writer just made, in place, with the domain, accounting-index and
    /// audit steps of replay, in its order.
    async fn advance(&mut self, command: CommandId, instructions: &[u8]) -> Fallible<()> {
        let commit = self
            .store
            .writer()
            .command_record(command)
            .await
            .map_err(fail("read commit"))?
            .ok_or("missing commit")?;
        let prior = self.state.through();
        ReplayEngine::apply_traced(&mut self.state, &commit, &mut self.trail)
            .map_err(fail("apply commit"))?;
        self.state
            .advance_accounting(|index, records| {
                let index = index.ok_or_else(|| EngineError::refused("accounting"))?;
                AccountingAdapter::advance_in_place(
                    index,
                    prior,
                    &commit,
                    instructions,
                    records,
                    |_| Ok(()),
                )
            })
            .map_err(fail("advance index"))?;
        self.trail
            .audit(&self.state, &commit)
            .map_err(fail("audit"))?;
        self.commits += 1;
        self.records += commit.records.len() + commit.decisions.len();
        for record in &commit.records {
            *self.kinds.entry(record.kind()).or_default() += 1;
        }
        *self.kinds.entry("Decision").or_default() += commit.decisions.len();
        Ok(())
    }

    /// One owner command through `Writer::commit` on the current day, shaped
    /// as the service shapes it: frozen batch, effects and one decision
    /// envelope.
    async fn commit(
        &mut self,
        plan: DecisionPlan,
        evidence: Vec<EvidenceContent>,
        decision_type: DecisionKind,
    ) -> Fallible<()> {
        let frozen = AccountingAdapter::freeze(&plan.accounting, &self.state)
            .map_err(fail("freeze plan"))?;
        let instructions =
            AccountingAdapter::instruction_bytes(&frozen).map_err(fail("instruction bytes"))?;
        let mut records = Vec::new();
        self.legs.clear();
        for record in &plan.records {
            records.push(record.id());
            if let AuthoritativeRecordV1::FinancialLeg(leg) = record {
                self.legs.push(leg.id);
            }
        }
        let mut accounts = Vec::new();
        let mut amounts = Vec::new();
        for op in &frozen.operations {
            match op {
                FrozenNativeOperationV1::Account(a) => accounts.push(a.account_id),
                FrozenNativeOperationV1::Entry(e) => {
                    for p in &e.postings {
                        accounts.push(p.original.account_id);
                        amounts.push(p.original.amount);
                    }
                }
                _ => {}
            }
        }
        accounts.sort();
        accounts.dedup();
        let command: CommandId = self.id();
        let digest = Digest(Sha256::digest(command.uuid().as_bytes()).into());
        let result = CommandResultV1 {
            command_id: command,
            digest,
            state: CommandState::Committed,
            commit: None,
            effects: EffectsV1 {
                records,
                accounts,
                amounts,
                invalidations: plan.invalidations.clone(),
            },
            health: vec![Health::Healthy],
            rule_runs: vec![],
        };
        let decision = DecisionEnvelopeV1 {
            id: self.id(),
            commit: CommitSeq(self.state.through().0 + 1),
            item_position: u32::try_from(plan.records.len() + 1).map_err(fail("position"))?,
            decision_type,
            schema_version: 1,
            actor: fresh(998),
            authority: AuthorityKind::Owner,
            grant_id: Some(fresh(997)),
            command_id: command,
            command_digest: digest,
            references: vec![],
            recorded_time: self.today.instant("20:00:00")?,
            adopted_result: result.effects.records.clone(),
            // The service governs no organization or planning decision by a
            // policy.
            policy: (!matches!(
                decision_type,
                DecisionKind::Organization | DecisionKind::Planning
            ))
            .then(governing),
            corrections: vec![],
            supersedes: vec![],
        };
        let manifest_id = self.id();
        self.store
            .writer()
            .commit(
                UncheckedBasis(&self.state),
                PreparedCommit {
                    evidence,
                    decision_plan: plan,
                    frozen_batch: frozen,
                    prior_head: self.state.through(),
                    result,
                    decisions: vec![decision],
                    manifest_id,
                    control: Arc::new(CommitControl::default()),
                },
            )
            .await
            .map_err(fail("commit"))?;
        self.advance(command, &instructions).await
    }

    async fn account(
        &mut self,
        unit: &UnitDefinition,
        class: AccountClass,
        origin: AccountOriginV1,
        name: &str,
    ) -> Fallible<AccountId> {
        self.declare(unit, class, origin, name, false).await
    }

    /// Declare an account named `name`. An `aliased` account's catalog
    /// binds the daily balance its import connection reports.
    async fn declare(
        &mut self,
        unit: &UnitDefinition,
        class: AccountClass,
        origin: AccountOriginV1,
        name: &str,
        aliased: bool,
    ) -> Fallible<AccountId> {
        let account: AccountId = self.id();
        let mut aliases = vec![];
        if aliased {
            aliases.push(SourceAliasV1 {
                source: synthetic_source(self.connection(account)),
                original_id: balance_id(account),
            });
        }
        let request = self
            .ids
            .catalog(account, (unit.id, class), origin, name, aliases);
        let plan = CatalogEngine::set(&self.state, &request).map_err(fail("catalog"))?;
        self.commit(plan, vec![], DecisionKind::Catalog).await?;
        self.catalog.insert(account, request);
        Ok(account)
    }

    /// The component `account`'s catalog declares.
    fn component(&self, account: AccountId) -> Fallible<ComponentId> {
        let request = self.catalog.get(&account).ok_or("catalog")?;
        Ok(request.catalog.component_id)
    }

    async fn internal(
        &mut self,
        unit: &UnitDefinition,
        role: ControlRoleV1,
        name: &str,
    ) -> Fallible<AccountId> {
        let class = match role {
            ControlRoleV1::IncomeFlow | ControlRoleV1::RealizedGain => AccountClass::Income,
            ControlRoleV1::ExpenseFlow => AccountClass::Expense,
            ControlRoleV1::Clearing
            | ControlRoleV1::TaxPrepayment
            | ControlRoleV1::InvestmentCarrying => AccountClass::Asset,
            _ => AccountClass::Equity,
        };
        let origin = AccountOriginV1::Internal(InternalAccountV1 {
            role,
            created_at: fixture::date("2015-01-01"),
        });
        self.account(unit, class, origin, name).await
    }

    /// About fifty accounts: cash, cards, a brokerage with three positions,
    /// a euro account, a house and a car, a mortgage and a car loan,
    /// spending and income categories and their controls.
    async fn household(&mut self) -> Fallible<Household> {
        let usd = usd();
        let eur = eur();
        let external = AccountOriginV1::External;
        let mut checking = Vec::new();
        for n in 0..3 {
            checking.push(
                self.account(
                    &usd,
                    AccountClass::Asset,
                    external.clone(),
                    &format!("checking {n}"),
                )
                .await?,
            );
        }
        let mut savings = Vec::new();
        for n in 0..4 {
            savings.push(
                self.declare(
                    &usd,
                    AccountClass::Asset,
                    external.clone(),
                    &format!("savings {n}"),
                    n < ALIASED,
                )
                .await?,
            );
        }
        let mut cards = Vec::new();
        for n in 0..4 {
            cards.push(
                self.account(
                    &usd,
                    AccountClass::Asset,
                    external.clone(),
                    &format!("card {n}"),
                )
                .await?,
            );
        }
        let brokerage = self
            .account(
                &usd,
                AccountClass::Asset,
                external.clone(),
                "brokerage cash",
            )
            .await?;
        let euro_cash = self
            .account(&eur, AccountClass::Asset, external.clone(), "euro cash")
            .await?;
        let mut expenses = Vec::new();
        for n in 0..18 {
            expenses.push(
                self.internal(&usd, ControlRoleV1::ExpenseFlow, &format!("spending {n}"))
                    .await?,
            );
        }
        let euro_expense = self
            .internal(&eur, ControlRoleV1::ExpenseFlow, "euro spending")
            .await?;
        let salary = self
            .internal(&usd, ControlRoleV1::IncomeFlow, "salary")
            .await?;
        let interest = self
            .internal(&usd, ControlRoleV1::IncomeFlow, "interest")
            .await?;
        self.internal(&usd, ControlRoleV1::UnresolvedEquity, "unresolved")
            .await?;
        let opening = self
            .internal(&usd, ControlRoleV1::OpeningEquity, "opening")
            .await?;
        let opening_eur = self
            .internal(&eur, ControlRoleV1::OpeningEquity, "opening eur")
            .await?;
        let exchange_usd = self
            .internal(&usd, ControlRoleV1::ExchangeControl, "exchange usd")
            .await?;
        let exchange_eur = self
            .internal(&eur, ControlRoleV1::ExchangeControl, "exchange eur")
            .await?;
        let disposal = self
            .internal(&usd, ControlRoleV1::DisposalClearing, "disposal clearing")
            .await?;
        self.internal(&usd, ControlRoleV1::RealizedGain, "realized gain")
            .await?;
        let house = self
            .account(&usd, AccountClass::Asset, external.clone(), "house")
            .await?;
        let car = self
            .account(&usd, AccountClass::Asset, external.clone(), "car")
            .await?;
        let mut loans = Vec::new();
        // A 6% mortgage paid on the 1st and a 7.2% car loan paid on the
        // 10th, which ends after about five years.
        for (name, payer, day, payment, balance, rate) in [
            ("mortgage", checking[0], 1, 210_000, 35_000_000, 50),
            ("car loan", checking[1], 10, 45_000, 2_200_000, 60),
        ] {
            let account = self
                .account(&usd, AccountClass::Liability, external.clone(), name)
                .await?;
            let interest = self
                .internal(
                    &usd,
                    ControlRoleV1::ExpenseFlow,
                    &format!("{name} interest"),
                )
                .await?;
            loans.push(Loan {
                account,
                interest,
                payer,
                day,
                payment,
                balance,
                rate,
            });
        }
        let mut securities = Vec::new();
        for (n, code) in ["SCA", "SCB", "SCC"].into_iter().enumerate() {
            let id = self.id();
            let unit = UnitDefinition {
                id: self.id(),
                exponent: 4,
                native_code: code.into(),
                kind: UnitKind::Security,
            };
            let declaration = self.ids.security(id, unit.clone(), n);
            let plan = InvestmentEngine::declare_security(&self.state, &declaration)
                .map_err(fail("security"))?;
            self.commit(plan, vec![], DecisionKind::Catalog).await?;
            let quantity = self
                .account(&unit, AccountClass::Asset, external.clone(), code)
                .await?;
            let carrying = self
                .internal(&usd, ControlRoleV1::InvestmentCarrying, "carrying")
                .await?;
            let control = self
                .internal(&unit, ControlRoleV1::QuantityControl, "quantity control")
                .await?;
            let position = self.id();
            let plan = InvestmentEngine::declare_position(
                &self.state,
                &PositionV1 {
                    id: position,
                    security: id,
                    quantity_account: quantity,
                    carrying_account: carrying,
                },
            )
            .map_err(fail("position"))?;
            self.commit(plan, vec![], DecisionKind::Catalog).await?;
            securities.push(Security {
                id,
                unit,
                quantity,
                carrying,
                control,
                position,
            });
        }
        let accounts = self
            .state
            .records()
            .values()
            .filter(|r| matches!(r, AuthoritativeRecordV1::AccountComponent(_)))
            .count();
        Ok(Household {
            checking,
            savings,
            cards,
            brokerage,
            euro_cash,
            expenses,
            euro_expense,
            opening,
            opening_eur,
            disposal,
            salary,
            interest,
            exchange_usd,
            exchange_eur,
            securities,
            house,
            car,
            loans,
            accounts,
        })
    }

    /// One file from `account`'s source connection, parsed by `format`, with
    /// fresh IDs for `rows` rows.
    fn parse(
        &mut self,
        account: AccountId,
        name: &str,
        bytes: Vec<u8>,
        format: ImportFormat,
        unit: UnitDefinition,
        rows: usize,
    ) -> Fallible<CaptureBatch> {
        let connection_id = self.connection(account);
        let context = self.ids.context(connection_id, self.today, rows)?;
        parse(name, bytes, context, format, unit)
    }

    /// The source connection `account`'s imports come from.
    fn connection(&mut self, account: AccountId) -> ConnectionId {
        match self.connections.get(&account) {
            Some(connection) => *connection,
            None => {
                let connection = self.id();
                self.connections.insert(account, connection);
                connection
            }
        }
    }

    /// Each reporting account's imports of `rows`: one file per account and
    /// unit. When `document` is not zero, each file is a whole statement and
    /// a statement document of `document` bytes follows it. Returns the
    /// bindings of each row by its original ID.
    async fn import(
        &mut self,
        rows: Vec<Row>,
        document: usize,
    ) -> Fallible<BTreeMap<String, SourceFacetBindingV1>> {
        let mut by_account: BTreeMap<(AccountId, String), Vec<Row>> = BTreeMap::new();
        for row in rows {
            by_account
                .entry((row.account, row.unit.native_code.clone()))
                .or_default()
                .push(row);
        }
        let mut bindings = BTreeMap::new();
        for ((account, code), rows) in by_account {
            let unit = rows.first().ok_or("no rows")?.unit.clone();
            let mut csv = String::from("original_id,amount,unit,effective,description\n");
            for row in &rows {
                let description = if row.balance {
                    "synthetic balance row"
                } else {
                    "synthetic household row"
                };
                csv.push_str(&format!(
                    "{},{},{code},{},{description}\n",
                    row.original,
                    row.amount,
                    row.day.text()
                ));
            }
            let batch = self.parse(
                account,
                "synthetic.csv",
                csv.into_bytes(),
                ImportFormat::SyntheticCsv,
                unit.clone(),
                rows.len(),
            )?;
            let mut balances = BTreeSet::new();
            for ((original, binding), row) in row_bindings(&batch)?.into_iter().zip(&rows) {
                if row.balance {
                    balances.insert(binding.observation);
                }
                bindings.insert(original.clone(), binding);
            }
            self.publish(batch, &balances).await?;
            if document > 0 {
                let batch = self.parse(
                    account,
                    "statement.txt",
                    statement(&rows, document),
                    ImportFormat::InertText,
                    unit,
                    0,
                )?;
                self.publish(batch, &BTreeSet::new()).await?;
            }
        }
        Ok(bindings)
    }

    /// Publish one parsed file. Each row of `balances` becomes a posted
    /// balance, as the service tests write trusted synthetic balances,
    /// because no parser emits balance kinds yet.
    async fn publish(
        &mut self,
        batch: CaptureBatch,
        balances: &BTreeSet<ObservationId>,
    ) -> Fallible<()> {
        let contents = batch.contents.clone();
        let mut plan = EvidenceEngine::publish(
            &self.state,
            &ValidatedEvidenceBatchV1::new(batch).map_err(fail("validate batch"))?,
        )
        .map_err(fail("publish import"))?;
        for record in &mut plan.records {
            match record {
                AuthoritativeRecordV1::ObservationVersion(o) if balances.contains(&o.id) => {
                    o.semantic_kind = ObservationKind::Balance;
                }
                AuthoritativeRecordV1::AddressedParseProduct(p)
                    if balances.contains(&p.product.source_version_id) =>
                {
                    let facet = p.product.facets.first_mut().ok_or("no facet")?;
                    facet.kind = ObservationKind::Balance;
                    p.balance_kinds = vec![BalanceFacetKindV1 {
                        facet: facet.lineage_key,
                        kind: BalanceKindV1::Posted,
                    }];
                }
                _ => {}
            }
        }
        // Stage only the content this publication references, as the
        // service's import evidence does.
        let required: std::collections::BTreeSet<Digest> = plan
            .records
            .iter()
            .flat_map(|record| match record {
                AuthoritativeRecordV1::ImportReceipt(r) => {
                    r.contents.iter().map(|c| c.digest).collect::<Vec<_>>()
                }
                AuthoritativeRecordV1::ObservationVersion(o) => vec![o.content_digest],
                _ => vec![],
            })
            .collect();
        let evidence = contents
            .into_iter()
            .filter(|c| required.contains(&c.digest))
            .map(|c| (c.digest, c))
            .collect::<BTreeMap<_, _>>()
            .into_values()
            .collect();
        self.commit(plan, evidence, DecisionKind::Interpretation)
            .await
    }

    fn interpretation(bindings: &[&SourceFacetBindingV1]) -> InterpretationV1 {
        let mut adopted = fixture::interpretation();
        adopted.evidence = bindings.iter().map(|b| b.observation.into()).collect();
        adopted
    }

    /// Adopt one imported card purchase as a pending hold, which posts
    /// nothing until a posted adoption settles it.
    async fn hold(
        &mut self,
        binding: &SourceFacetBindingV1,
        account: AccountId,
        day: Day,
    ) -> Fallible<AdoptionId> {
        let request = self.ids.hold(binding, account, day);
        let plan = RecognitionEngine::adopt_traced(&self.state, &request, Some(&self.trail))
            .map_err(fail("hold"))?;
        self.commit(plan, vec![], DecisionKind::Recognition).await?;
        Ok(request.adoption_id)
    }

    /// The owner's expiry of a hold that never posted.
    async fn expire(&mut self, pending: AdoptionId) -> Fallible<()> {
        let expiry = self.ids.expiry(pending);
        let plan = PendingExpiryEngine::expire_traced(&self.state, &expiry, &self.trail)
            .map_err(fail("expire"))?;
        self.commit(plan, vec![], DecisionKind::Interpretation)
            .await
    }

    /// Adopt one imported movement and post it against its category,
    /// settling `prior_pending` when it names a hold.
    async fn adopt(
        &mut self,
        binding: &SourceFacetBindingV1,
        (account, counter): (AccountId, AccountId),
        day: Day,
        prior_pending: Option<AdoptionId>,
    ) -> Fallible<()> {
        let request = self
            .ids
            .purchase(binding, (account, counter), day, prior_pending)?;
        let plan = RecognitionEngine::adopt_traced(&self.state, &request, Some(&self.trail))
            .map_err(fail("adopt"))?;
        self.commit(plan, vec![], DecisionKind::Recognition).await
    }

    /// A trade of one position. A buy's cash leaves brokerage cash for the
    /// carrying account, and its quantity arrives against quantity control.
    /// A sale's proceeds arrive in brokerage cash against disposal clearing,
    /// and its quantity leaves against quantity control.
    async fn trade(
        &mut self,
        household: &Household,
        (position, side): (usize, TradeSideV1),
        cash: &SourceFacetBindingV1,
        quantity: &SourceFacetBindingV1,
        day: Day,
    ) -> Fallible<()> {
        let security = household.securities.get(position).ok_or("position")?;
        let counter = match side {
            TradeSideV1::Buy => security.carrying,
            TradeSideV1::Sell => household.disposal,
        };
        let accounts = [
            household.brokerage,
            counter,
            security.quantity,
            security.control,
        ];
        let request = self
            .ids
            .trade((security.position, side), accounts, [cash, quantity], day)?;
        let plan = InvestmentEngine::recognize(&self.state, &request).map_err(fail("trade"))?;
        self.commit(plan, vec![], DecisionKind::Recognition).await
    }

    /// A validated exchange of dollars from checking for euros at 0.9.
    async fn exchange(
        &mut self,
        household: &Household,
        paid: &SourceFacetBindingV1,
        received: &SourceFacetBindingV1,
        day: Day,
    ) -> Fallible<()> {
        let checking = *household.checking.first().ok_or("checking")?;
        let accounts = [
            checking,
            household.euro_cash,
            household.exchange_usd,
            household.exchange_eur,
        ];
        let request = self.ids.exchange(accounts, [paid, received], day)?;
        let plan = FxEngine::recognize(&self.state, &request).map_err(fail("exchange"))?;
        self.commit(plan, vec![], DecisionKind::Recognition).await
    }

    /// A payment on `loan` from its payer's imported `cash` row: the
    /// principal reduces the loan and the interest goes to expense. The
    /// lender reports no row, so the principal leg binds none.
    async fn pay(
        &mut self,
        loan: &Loan,
        cash: &SourceFacetBindingV1,
        (principal, interest): (i64, i64),
        day: Day,
    ) -> Fallible<()> {
        let loan_accounts = (loan.account, loan.interest, loan.payer);
        let component = self.component(loan.account)?;
        let request =
            self.ids
                .payment((component, loan_accounts), cash, (principal, interest), day)?;
        let plan = LoanEngine::recognize(&self.state, &request).map_err(fail("loan payment"))?;
        self.commit(plan, vec![], DecisionKind::Recognition).await
    }

    /// Import the day's euro rate in dollars, `rate` in ten-thousandths.
    async fn rates(&mut self, rate: i64, day: Day) -> Fallible<()> {
        let rows = vec![SyntheticRateRowV1 {
            base: "EUR".into(),
            quote: "USD".into(),
            rate: format!("{}.{:04}", rate / 10_000, rate % 10_000),
            observed: day.text(),
            venue: "synthetic-bank".into(),
            precision: 4,
        }];
        let bytes = serde_json::to_vec(&rows).map_err(fail("rates file"))?;
        let context = self.ids.context(rates_feed(), self.today, rows.len())?;
        let profile = RatesProfile {
            parser_version: "1".into(),
            currencies: vec![usd(), eur()],
            rates: self.id(),
        };
        let input = BoundedEvidence::new("rates.json", bytes, context).map_err(fail("rates"))?;
        let batch = FileParser::parse_rates(input, profile).map_err(fail("parse rates"))?;
        self.publish(batch, &BTreeSet::new()).await
    }

    /// Import the broker's holdings snapshot of the day: each position's
    /// quantity in `shares` and its price.
    async fn holdings(
        &mut self,
        household: &Household,
        shares: [i64; 3],
        day: Day,
    ) -> Fallible<()> {
        let listed: Vec<(usize, i64)> = shares.into_iter().enumerate().collect();
        let batch = self.snapshot_file(household, &listed, true, day)?;
        self.publish(batch, &BTreeSet::new()).await
    }

    /// The broker's complete holdings snapshot as of `day` of each position
    /// `n` in `listed` with its quantity in shares, and with its price when
    /// `priced`.
    fn snapshot_file(
        &mut self,
        household: &Household,
        listed: &[(usize, i64)],
        priced: bool,
        day: Day,
    ) -> Fallible<CaptureBatch> {
        let source_id = |n: usize| SecuritySourceIdV1 {
            source: "synthetic-broker".into(),
            identifier: format!("SYN-000{n}"),
        };
        let mut file = SyntheticHoldingsV1 {
            as_of: day.text(),
            scope: vec![],
            completeness: CoverageStatus::Complete,
            market_value: None,
            positions: vec![],
            prices: vec![],
        };
        let mut securities = vec![];
        for &(n, quantity) in listed {
            let security = household.securities.get(n).ok_or("position")?;
            file.scope.push(security.quantity);
            let SecuritySourceIdV1 { source, identifier } = source_id(n);
            file.positions.push(SyntheticHoldingRowV1 {
                source: source.clone(),
                identifier: identifier.clone(),
                symbol: Some(format!("SYN{n}")),
                quantity: quantity.to_string(),
                market_value: None,
            });
            if priced {
                file.prices.push(SyntheticPriceRowV1 {
                    source,
                    identifier,
                    venue: "synthetic-exchange".into(),
                    price: decimal(share_price(day, n)),
                    currency: "USD".into(),
                    observed: day.text(),
                    precision: 2,
                    basis: 1,
                });
            }
            securities.push(HoldingsSecurity {
                identifier: source_id(n),
                security: security.id,
                unit: security.unit.clone(),
            });
        }
        let rows = file.positions.len() + file.prices.len();
        let bytes = serde_json::to_vec(&file).map_err(fail("holdings file"))?;
        let connection = self.connection(household.brokerage);
        let context = self.ids.context(connection, self.today, rows)?;
        let profile = HoldingsProfile {
            parser_version: "1".into(),
            currency: usd(),
            securities,
            snapshot: self.id(),
        };
        let input =
            BoundedEvidence::new("holdings.json", bytes, context).map_err(fail("holdings"))?;
        FileParser::parse_holdings(input, profile).map_err(fail("parse holdings"))
    }

    /// The owner opens `account` from what its source reports on the day
    /// before `day`. A cash account opens against the opening control of its
    /// currency from its balance of `amount` cents, which anchors its later
    /// balances (C08). A position's quantity account opens against its
    /// quantity control from the holding of `amount` shares a snapshot lists,
    /// and its holdings read counts the quantity from that opening.
    async fn open(
        &mut self,
        household: &Household,
        (account, amount): (AccountId, i64),
        day: Day,
    ) -> Fallible<()> {
        let cutoff = Day {
            date: day.date.previous_day().ok_or("no previous day")?,
            index: day.index,
        };
        let position = (household.securities.iter()).position(|s| s.quantity == account);
        let (evidence, control) = match position {
            Some(n) => {
                let batch = self.snapshot_file(household, &[(n, amount)], false, cutoff)?;
                let [(_, binding)] =
                    <[_; 1]>::try_from(row_bindings(&batch)?).map_err(fail("holding"))?;
                self.publish(batch, &BTreeSet::new()).await?;
                (binding, household.securities[n].control)
            }
            None => {
                let (unit, control) = if account == household.euro_cash {
                    (eur(), household.opening_eur)
                } else {
                    (usd(), household.opening)
                };
                let row = Row {
                    account,
                    balance: true,
                    unit,
                    original: balance_id(account),
                    amount: decimal(amount),
                    day: cutoff,
                };
                let bindings = self.import(vec![row], 0).await?;
                let binding = bindings.get(&balance_id(account)).cloned();
                (binding.ok_or("opening balance")?, control)
            }
        };
        let accounts = (account, self.component(account)?, control);
        let segment = self.id();
        let request = self.ids.opening(&evidence, accounts, segment, cutoff)?;
        let plan = RecognitionEngine::adopt_traced(&self.state, &request, Some(&self.trail))
            .map_err(fail("opening"))?;
        self.commit(plan, vec![], DecisionKind::Recognition).await
    }

    /// The owner renames `account`, a catalog revision that changes no
    /// accounting.
    async fn rename(&mut self, account: AccountId) -> Fallible<()> {
        let mut request = self.catalog.get(&account).cloned().ok_or("catalog")?;
        request.prior_revision = Some(request.revision_id);
        request.revision_id = self.id();
        request.catalog.display_name = format!("Synthetic account renamed {}", self.today.text());
        let plan = CatalogEngine::set(&self.state, &request).map_err(fail("rename"))?;
        self.commit(plan, vec![], DecisionKind::Catalog).await?;
        self.catalog.insert(account, request);
        Ok(())
    }

    /// The owner's dated estimate of `account`'s value, a manual
    /// observation that posts nothing.
    async fn estimate(&mut self, account: AccountId, cents: i64, day: Day) -> Fallible<()> {
        let component = self.component(account)?;
        let request = self.ids.estimate(component, cents, day)?;
        let plan = ManualEngine::observe(&self.state, &request).map_err(fail("estimate"))?;
        self.commit(plan, vec![], DecisionKind::Interpretation)
            .await
    }

    /// The owner's next policy revision from `day`: freshness thresholds of
    /// `days` for the house's and the car's estimates.
    async fn policy(&mut self, household: &Household, days: [u64; 2], day: Day) -> Fallible<()> {
        let estimates = [
            self.component(household.house)?,
            self.component(household.car)?,
        ];
        let request = freshness(self.policy, estimates, days, day, self.state.through())?;
        let plan = PolicyEngine::set(&self.state, &request).map_err(fail("policy"))?;
        self.commit(plan, vec![], DecisionKind::Policy).await?;
        self.policy = Some(self.policy.map_or(1, |v| v + 1));
        Ok(())
    }

    /// Commit one activity whose rows `bound` binds.
    async fn act(
        &mut self,
        household: &Household,
        activity: &Activity,
        bound: &[&SourceFacetBindingV1],
    ) -> Fallible<()> {
        let day = activity.day;
        let reporter = activity.rows.first().map(|row| row.0);
        match (activity.act, bound, reporter) {
            (Act::Post(counter), [binding], Some(account)) => {
                self.adopt(binding, (account, counter), day, None).await?;
                self.occurrence_match(account, binding.amount, day, false)
                    .await
            }
            (Act::Hold(hold), [binding], Some(account)) => {
                let pending = self.hold(binding, account, day).await?;
                self.holds.insert(hold, pending);
                self.occurrence_match(account, binding.amount, day, true)
                    .await
            }
            (Act::Settle(hold, counter), [binding], Some(account)) => {
                let pending = self.holds.remove(&hold).ok_or("hold")?;
                self.adopt(binding, (account, counter), day, Some(pending))
                    .await
            }
            (Act::Expire(hold), [], None) => {
                let pending = self.holds.remove(&hold).ok_or("hold")?;
                self.expire(pending).await
            }
            (Act::Trade(position), [cash, quantity], _) => {
                let side = (position, TradeSideV1::Buy);
                self.trade(household, side, cash, quantity, day).await
            }
            (Act::Sell(position), [cash, quantity], _) => {
                let side = (position, TradeSideV1::Sell);
                self.trade(household, side, cash, quantity, day).await
            }
            (Act::Exchange, [paid, received], _) => {
                self.exchange(household, paid, received, day).await
            }
            (Act::Loan(n, principal, interest), [cash], _) => {
                let loan = household.loans.get(n).ok_or("loan")?;
                self.pay(loan, cash, (principal, interest), day).await
            }
            (Act::Rename(account), [], None) => self.rename(account).await,
            (Act::Estimate(account, cents), [], None) => self.estimate(account, cents, day).await,
            (Act::Policy(house, car), [], None) => self.policy(household, [house, car], day).await,
            (Act::Rates(rate), [], None) => self.rates(rate, day).await,
            (Act::Holdings(shares), [], None) => self.holdings(household, shares, day).await,
            (Act::Balance, [_], Some(_)) => Ok(()),
            (Act::Open(account, amount), [], None) => {
                self.open(household, (account, amount), day).await
            }
            _ => Err("activity shape".into()),
        }
    }

    /// The owner's daily spending commitment on each card and on checking 0
    /// and 1 from the first day, of 40 USD out.
    async fn commit_to_spending(&mut self, household: &Household) -> Fallible<()> {
        let engine = CommitmentEngine::new(calendar()?);
        let payers = household
            .cards
            .iter()
            .chain(household.checking.iter().take(2));
        for account in payers.copied().collect::<Vec<_>>() {
            let id: CommitmentId = self.id();
            let planned: PlannedLegId = self.id();
            let amounts = PlanningAmountsV1::Nominal(
                Money::of(dollars(-4_000)?, &usd(), "amounts").map_err(fail("amounts"))?,
            );
            let start = CivilDateV1(Day::first()?.date);
            let settlement = SettlementRuleV1::SameDay(PlanningEmptyV1 {});
            let commitment = CommitmentV1 {
                id,
                revision: RevisionV1::first(id),
                series_generation: 1,
                calendar_data: Box::new(calendar()?.calendar_data()),
                supersession: None,
                kind: CommitmentKindV1::Expense,
                payment: None,
                amounts: amounts.clone(),
                legs: vec![PlannedLegV1 {
                    id: planned,
                    account_id: account,
                    amounts,
                    settlement: settlement.clone(),
                }],
                due_date: start,
                settlement,
                recurrence: RecurrenceV1::Daily(RecurrenceIntervalV1 { interval: 1 }),
                start,
                end: None,
                exceptions: vec![],
                provenance: InterpretationV1 {
                    kind: DecisionKind::Planning,
                    authority: AuthorityKind::Owner,
                    evidence: vec![],
                    reason: "Synthetic daily spending budget".into(),
                },
            };
            let plan = engine
                .set(&self.state, &commitment)
                .map_err(fail("commitment"))?;
            self.commit(plan, vec![], DecisionKind::Planning).await?;
            self.budgets.insert(account, (id, planned));
        }
        self.calendar = Some(engine);
        Ok(())
    }

    /// The owner's match of all of the leg the latest commit wrote on
    /// `account`, which moves `amount` and is `pending` or posted, to the
    /// occurrence on `day` of `account`'s spending commitment. Only outgoing
    /// legs on a payer's account match. The match writes no leg, so the
    /// purchase's leg stays for its category.
    async fn occurrence_match(
        &mut self,
        account: AccountId,
        amount: Amount,
        day: Day,
        pending: bool,
    ) -> Fallible<()> {
        let Some(&(commitment, planned)) = self.budgets.get(&account) else {
            return Ok(());
        };
        if amount.coefficient() >= 0 {
            return Ok(());
        }
        let legs = self.legs.clone();
        let leg = *legs.first().ok_or("no leg")?;
        let id = self.id();
        let engine = self.calendar.as_ref().ok_or("calendar")?;
        let m = OccurrenceMatchV1 {
            id,
            occurrence: OccurrenceKeyV1 {
                commitment_id: commitment,
                series_generation: 1,
                ordinal: Ordinal(u64::from(day.index)),
            },
            planned_leg: planned,
            economic_leg: leg,
            allocation_version: 1,
            amount,
            inclusion: StartingInclusionV1::Unknown,
            pending,
        };
        let revisions = || self.state.records().revisions(commitment);
        let occurrence = engine
            .occurrence(revisions(), &m.occurrence)
            .map_err(fail("occurrence"))?
            .ok_or("no occurrence")?;
        let key = |k: &OccurrenceKeyV1| resolve_occurrence(revisions(), k);
        let plan = MatchEngine::set(&self.state, &m, &occurrence, &key).map_err(fail("match"))?;
        self.commit(plan, vec![], DecisionKind::Planning).await?;
        self.legs = legs;
        Ok(())
    }

    /// The owner's categories, then one dataset rule that sets the first
    /// category on every leg a synthetic row reports, and the owner's
    /// standing grant for it on the cards.
    async fn organize(&mut self, household: &Household) -> Fallible<()> {
        let mut records = Vec::new();
        for name in ["groceries", "dining", "household"] {
            let id: OrganizationId = self.id();
            records.push(OrganizationRecordV1 {
                id,
                revision: RevisionV1::first(id),
                kind: OrganizationKindV1::Category { parent: None },
                text: format!("Synthetic {name}"),
            });
            self.categories.push(id);
        }
        let change = OrganizationChangeV1 {
            records,
            values: vec![],
        };
        let preview = OrganizationEngine::set(&self.state, &change, AuthorityKind::Owner, None)
            .map_err(fail("categories"))?;
        self.commit(preview.plan, vec![], DecisionKind::Organization)
            .await?;
        let rule: RuleId = self.id();
        let definition = RuleDefinitionV1 {
            id: rule,
            revision: RevisionV1::first(rule),
            scope: RuleScopeV1::Dataset,
            priority: 1,
            predicate: vec![ReportedFieldV1 {
                name: "description".into(),
                value: SourceValue::Known("synthetic household row".into()),
            }],
            field: OrganizationFieldV1::Category,
            adopted_value: *self.categories.first().ok_or("category")?,
        };
        let preview = RuleEvaluator::propose(&self.state, &definition).map_err(fail("rule"))?;
        self.commit(preview.plan, vec![], DecisionKind::Organization)
            .await?;
        let grant: RuleGrantId = self.id();
        let grant = RuleGrantV1 {
            id: grant,
            revision: RevisionV1::first(grant),
            rule_id: rule,
            rule_version: 1,
            accounts: household.cards.clone(),
            conditions: vec![],
            operation_kinds: vec![OrganizationFieldV1::Category],
        };
        let plan = RuleEvaluator::grant(&self.state, &grant).map_err(fail("grant"))?;
        self.commit(plan, vec![], DecisionKind::Organization).await
    }

    /// The owner's category on each leg the latest commit wrote, chosen in
    /// turn from the categories, which replaces the rule's.
    async fn categorize(&mut self) -> Fallible<()> {
        if self.legs.is_empty() {
            return Ok(());
        }
        let n = self.commits % self.categories.len().max(1);
        let category = *self.categories.get(n).ok_or("category")?;
        let change = category_change(std::mem::take(&mut self.legs), category);
        let preview = OrganizationEngine::set(&self.state, &change, AuthorityKind::Owner, None)
            .map_err(fail("categorize"))?;
        self.commit(preview.plan, vec![], DecisionKind::Organization)
            .await
    }

    /// Close the store and copy it to `target`, so the copy is a complete
    /// prefix, and print the `snapshot` line of `size`, which `day` passed.
    /// Reopen the store unless `size` is the `last` one: after it nothing
    /// writes, and a reopen would only verify the whole history again.
    async fn snapshot(
        self,
        size: usize,
        target: &Path,
        day: Day,
        started: Instant,
        last: bool,
    ) -> Fallible<Option<Self>> {
        self.store.close().await.map_err(fail("close"))?;
        std::fs::copy(&self.path, target).map_err(fail("copy"))?;
        println!(
            "snapshot size={size} path={} through={} last_day={} commits={} records={} \
             generate_s={:.1} activities={:?} kinds={:?}",
            target.display(),
            self.state.through().0,
            day.text(),
            self.commits,
            self.records,
            started.elapsed().as_secs_f64(),
            self.activities,
            self.kinds
        );
        if last {
            return Ok(None);
        }
        let store = EncryptedStore::open(&self.path, source_key(), CipherProfileV1)
            .await
            .map_err(fail("reopen"))?;
        Ok(Some(Self { store, ..self }))
    }
}

/// The owner's change that puts `category` on `legs`, replacing any value
/// they hold.
fn category_change(legs: Vec<LegId>, category: OrganizationId) -> OrganizationChangeV1 {
    OrganizationChangeV1 {
        records: vec![],
        values: vec![LegValueRequestV1 {
            field: OrganizationFieldV1::Category,
            legs,
            change: ValueChangeV1::Set {
                value: LegValueV1::Definition(category),
                action: OverrideActionV1::Replace,
            },
            adopts: None,
        }],
    }
}

/// One imported row: its reporting account and unit, original ID, decimal
/// amount and date.
struct Row {
    account: AccountId,
    /// A daily balance rather than a movement.
    balance: bool,
    unit: UnitDefinition,
    original: String,
    amount: String,
    day: Day,
}

/// A statement document that lists `rows`, filled out to `bytes` bytes,
/// standing in for the statement an institution issues. It is plain text
/// that the inert text profile accepts.
fn statement(rows: &[Row], bytes: usize) -> Vec<u8> {
    let mut text = String::from("Synthetic statement\n");
    for row in rows {
        text.push_str(&format!(
            "{} {} {}\n",
            row.day.text(),
            row.original,
            row.amount
        ));
    }
    let listed = text.len();
    while text.len() < bytes {
        text.push_str("Synthetic statement text that fills the document to its size.\n");
    }
    text.truncate(bytes.max(listed));
    text.into_bytes()
}

fn remove_store(path: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(name));
    }
}

/// Activities generated for later days, and what they depend on.
struct Schedule {
    /// Each later day's activities by day index, without their day.
    later: BTreeMap<u32, Vec<(Act, Rows)>>,
    /// The number of card holds so far.
    holds: usize,
    /// Each loan's balance in cents.
    balances: Vec<i64>,
    /// Whether accounts import monthly statements, which list no holds.
    statements: bool,
    /// Each position's quantity in shares.
    shares: [i64; 3],
    /// Each aliased savings account's balance in cents.
    savings: [i64; ALIASED],
}

/// Savings 1's opening balance in cents, and savings 0's balance on the
/// same day.
const OPENING_CENTS: i64 = 1_000_000;
const UNANCHORED_CENTS: i64 = 500_000;

/// Euro cash's opening balance in cents, and SCA's opening holding in
/// shares.
const EURO_OPENING_CENTS: i64 = 100_000;
const OPENING_SHARES: i64 = 10;

/// The price in cents of one share of position `n` on `day`.
fn share_price(day: Day, n: usize) -> i64 {
    10_000 + i64::from(day.index) * 3 + 1_000 * n as i64
}

/// The household's activities on `day`, in a fixed pseudo-random pattern:
/// about four card or checking purchases a day, two paychecks every two
/// weeks, monthly mortgage and car loan payments, utilities and interest, a
/// monthly buy of each position and a sale of one share of one of them, two
/// exchanges a month and occasional euro spending. Each day ends with the
/// day's euro rate, the broker's holdings snapshot and the balance of each
/// aliased savings account, and the first day starts with the openings of
/// savings 1, euro cash and SCA. With daily feeds, about half of the card
/// purchases first arrive as a pending hold that posts one to three days
/// later, a quarter of those at a higher amount, as a tip does; about one
/// hold in 25 never posts and the owner expires it a week later. Each month
/// the owner renames a category and estimates the house's value, and each
/// quarter the car's value and the freshness thresholds for both estimates.
fn activities(
    day: Day,
    household: &Household,
    rng: &mut Rng,
    schedule: &mut Schedule,
) -> Vec<Activity> {
    let usd_row = |account: AccountId, cents: i64| (account, "USD".to_owned(), decimal(cents));
    let mut list = Vec::new();
    let mut push = |act, rows| list.push(Activity { act, day, rows });
    let pick = |rng: &mut Rng, items: &[AccountId]| items[rng.below(items.len() as u64) as usize];
    if day.index == 0 {
        push(Act::Open(household.savings[1], OPENING_CENTS), vec![]);
        push(Act::Open(household.euro_cash, EURO_OPENING_CENTS), vec![]);
        let quantity = household.securities[0].quantity;
        push(Act::Open(quantity, OPENING_SHARES), vec![]);
    }
    for (act, rows) in schedule.later.remove(&day.index).unwrap_or_default() {
        push(act, rows);
    }
    for _ in 0..rng.below(9) {
        let payer: Vec<AccountId> = household
            .cards
            .iter()
            .chain(household.checking.iter().take(2))
            .copied()
            .collect();
        let account = pick(rng, &payer);
        let cents =
            300 + rng.below(12_000) as i64 * rng.below(3) as i64 / 2 + rng.below(4_000) as i64;
        let counter = pick(rng, &household.expenses);
        if schedule.statements || !household.cards.contains(&account) || rng.below(2) == 0 {
            push(Act::Post(counter), vec![usd_row(account, -cents)]);
            continue;
        }
        let hold = schedule.holds;
        schedule.holds += 1;
        push(Act::Hold(hold), vec![usd_row(account, -cents)]);
        let (later, act, rows) = if rng.below(25) == 0 {
            (7, Act::Expire(hold), vec![])
        } else {
            let tip = if rng.below(4) == 0 {
                cents * (15 + rng.below(6) as i64) / 100
            } else {
                0
            };
            let posted = usd_row(account, -(cents + tip));
            (
                1 + rng.below(3) as u32,
                Act::Settle(hold, counter),
                vec![posted],
            )
        };
        schedule
            .later
            .entry(day.index + later)
            .or_default()
            .push((act, rows));
    }
    if day.index % 14 == 4 {
        for account in household.checking.iter().take(2) {
            let cents = 250_000 + rng.below(50_000) as i64;
            push(Act::Post(household.salary), vec![usd_row(*account, cents)]);
        }
    }
    for (n, (loan, balance)) in household
        .loans
        .iter()
        .zip(&mut schedule.balances)
        .enumerate()
    {
        if day.date.day() == loan.day && *balance > 0 {
            let interest = *balance * loan.rate / 10_000;
            let principal = (loan.payment - interest).min(*balance);
            *balance -= principal;
            let rows = vec![usd_row(loan.payer, -(principal + interest))];
            push(Act::Loan(n, principal, interest), rows);
        }
    }
    if day.date.day() == 1 {
        for n in 1..4 {
            let cents = 5_000 + rng.below(20_000) as i64;
            let rows = vec![usd_row(household.checking[1], -cents)];
            push(Act::Post(household.expenses[n]), rows);
        }
        for (n, account) in household.savings.iter().enumerate() {
            let cents = 100 + rng.below(5_000) as i64;
            if let Some(balance) = schedule.savings.get_mut(n) {
                *balance += cents;
            }
            push(
                Act::Post(household.interest),
                vec![usd_row(*account, cents)],
            );
        }
        push(Act::Rename(pick(rng, &household.expenses)), vec![]);
        let house = 45_000_000 + i64::from(day.index) * 3_000 + rng.below(500_000) as i64;
        push(Act::Estimate(household.house, house), vec![]);
        if day.date.month() as u8 % 3 == 1 {
            let car = (3_000_000 - i64::from(day.index) * 800).max(200_000);
            push(Act::Estimate(household.car, car), vec![]);
            push(Act::Policy(30 + rng.below(60), 90 + rng.below(90)), vec![]);
        }
    }
    if day.date.day() == 15 {
        for (n, security) in household.securities.iter().enumerate() {
            let shares = 1 + rng.below(5) as i64;
            schedule.shares[n] += shares;
            let rows = vec![
                usd_row(household.brokerage, -shares * share_price(day, n)),
                (
                    security.quantity,
                    security.unit.native_code.clone(),
                    shares.to_string(),
                ),
            ];
            push(Act::Trade(n), rows);
        }
        let n = day.date.month() as usize % household.securities.len();
        let security = &household.securities[n];
        schedule.shares[n] -= 1;
        let rows = vec![
            usd_row(household.brokerage, share_price(day, n)),
            (
                security.quantity,
                security.unit.native_code.clone(),
                "-1".into(),
            ),
        ];
        push(Act::Sell(n), rows);
    }
    if day.date.day() == 5 || day.date.day() == 20 {
        let dollars = 100 * (1 + rng.below(5) as i64);
        let rows = vec![
            usd_row(household.checking[0], -dollars * 100),
            (household.euro_cash, "EUR".to_owned(), decimal(dollars * 90)),
        ];
        push(Act::Exchange, rows);
    }
    if rng.below(8) == 0 {
        let rows = vec![(
            household.euro_cash,
            "EUR".to_owned(),
            decimal(-(500 + rng.below(6_000) as i64)),
        )];
        push(Act::Post(household.euro_expense), rows);
    }
    push(Act::Rates(10_800 + i64::from(day.index % 400)), vec![]);
    push(Act::Holdings(schedule.shares), vec![]);
    for (account, cents) in household.savings.iter().zip(schedule.savings) {
        push(Act::Balance, vec![usd_row(*account, cents)]);
    }
    list
}

/// Generate the history and copy the store as it passes each of `sizes`
/// records. With `statement`, each account imports one statement a month
/// with a statement document of that many bytes, and the month's
/// activities commit on its last day.
async fn generate(out: &Path, sizes: &[usize], statement: Option<usize>) -> Fallible<()> {
    std::fs::create_dir_all(out).map_err(fail("output directory"))?;
    let working = out.join("working.db");
    remove_store(&working);
    let started = Instant::now();
    let mut generator = Generator::create(&working).await?;
    let household = generator.household().await?;
    generator.organize(&household).await?;
    generator.commit_to_spending(&household).await?;
    println!(
        "household accounts={} commits={} records={}",
        household.accounts, generator.commits, generator.records
    );
    let mut units: BTreeMap<String, UnitDefinition> = BTreeMap::new();
    units.insert("USD".into(), usd());
    units.insert("EUR".into(), eur());
    for security in &household.securities {
        units.insert(security.unit.native_code.clone(), security.unit.clone());
    }
    let mut rng = Rng(263);
    let mut schedule = Schedule {
        later: BTreeMap::new(),
        holds: 0,
        balances: household.loans.iter().map(|loan| loan.balance).collect(),
        statements: statement.is_some(),
        shares: [OPENING_SHARES, 0, 0],
        savings: [UNANCHORED_CENTS, OPENING_CENTS],
    };
    let mut day = Day::first()?;
    let mut original = 0u64;
    let mut pending: Vec<usize> = sizes.to_vec();
    pending.sort_unstable();
    let mut lap = Instant::now();
    let mut lap_commits = generator.commits;
    let mut list = Vec::new();
    // `sizes` is never empty, so the last snapshot ends the loop.
    loop {
        list.extend(activities(day, &household, &mut rng, &mut schedule));
        // A feed imports each day's rows, and a statement a month's on the
        // month's last day.
        if statement.is_none() || day.next()?.date.day() == 1 {
            generator.today = day;
            let mut rows = Vec::new();
            let mut names = Vec::new();
            for activity in &list {
                let mut mine = Vec::new();
                let balance = matches!(activity.act, Act::Balance);
                for (account, code, amount) in &activity.rows {
                    let name = if balance {
                        balance_id(*account)
                    } else {
                        original += 1;
                        format!("syn-{original}")
                    };
                    rows.push(Row {
                        account: *account,
                        balance,
                        unit: units[code].clone(),
                        original: name.clone(),
                        amount: amount.clone(),
                        day: activity.day,
                    });
                    mine.push(name);
                }
                names.push(mine);
            }
            let bindings = generator.import(rows, statement.unwrap_or(0)).await?;
            for (activity, names) in std::mem::take(&mut list).iter().zip(names) {
                let bound: Vec<&SourceFacetBindingV1> = names
                    .iter()
                    .map(|n| bindings.get(n).ok_or("binding"))
                    .collect::<Result<_, _>>()?;
                generator.act(&household, activity, &bound).await?;
                generator.categorize().await?;
                *generator.activities.entry(activity.act.kind()).or_default() += 1;
            }
        }
        if day.date.ordinal() == 1 {
            let elapsed = lap.elapsed();
            let commits = generator.commits - lap_commits;
            println!(
                "year={} commits={} records={} per_commit_ms={:.2}",
                day.date.year(),
                generator.commits,
                generator.records,
                elapsed.as_secs_f64() * 1000.0 / commits.max(1) as f64
            );
            lap = Instant::now();
            lap_commits = generator.commits;
        }
        // One day can pass several sizes; name each store after its own size.
        while let Some(&size) = pending.first().filter(|&&size| generator.records >= size) {
            pending.remove(0);
            let target_path = out.join(format!("source-{size}.db"));
            remove_store(&target_path);
            let snapshot = generator.snapshot(size, &target_path, day, started, pending.is_empty());
            let Some(next) = snapshot.await? else {
                remove_store(&working);
                return Ok(());
            };
            generator = next;
        }
        day = day.next()?;
    }
}

/// The owner's host: one session that holds every grant and approves each
/// command it previews. Replay consults no host, planner or clock.
struct Owner;
impl HostGrants for Owner {
    fn revoke_sessions(&self, _: DatasetId, _: InstanceId) {}
    fn revoke_agent_sessions(&self) {}
    fn authenticate(
        &self,
        _: &RequestContext,
        _: DatasetId,
        _: Option<&str>,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        Ok(())
    }
    fn authorize_command(&self, _: &RequestContext, _: &CommandBodyV1) -> Result<(), EngineError> {
        Ok(())
    }
    fn authorize_effects(
        &self,
        _: &RequestContext,
        _: &currents_protocol::PreviewV1,
    ) -> Result<(), EngineError> {
        Ok(())
    }
    fn publish_challenge(&self, _: &ApprovalChallenge) -> Result<(), EngineError> {
        Ok(())
    }
    fn verify_approval(
        &self,
        _: &RequestContext,
        _: &AuthorizationEnvelope,
        _: &ApprovalChallenge,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        Ok(())
    }
    fn authorize_result(&self, _: &RequestContext, _: ResultAccess<'_>) -> Result<(), EngineError> {
        Ok(())
    }
    fn authorize_query(&self, _: &RequestContext, _: &QueryV1) -> Result<(), EngineError> {
        Ok(())
    }
    fn read_scope(&self, _: &RequestContext) -> Result<ReadScope, EngineError> {
        Ok(ReadScope::Every)
    }
    fn authorize_staging(&self, _: &RequestContext) -> Result<(), EngineError> {
        Ok(())
    }
    fn authorize_directory(&self, _: &RequestContext) -> Result<(), EngineError> {
        Ok(())
    }
}

/// A trusted clock that reads one instant.
struct At(OffsetDateTime);
impl TrustedClock for At {
    fn now(&self) -> OffsetDateTime {
        self.0
    }
}

/// The owner's session.
fn owner() -> RequestContext {
    RequestContext {
        authenticated_client: fresh(998),
        session: fresh(996),
        grant_id: fresh(997),
        instance_id: fresh(999),
    }
}

fn destination_path(source: &Path) -> PathBuf {
    source.with_extension(format!("replay-{}.db", std::process::id()))
}

fn seconds(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64())
}

/// Open the source store alone, for sizes whose full replay takes too long,
/// and print its audited head's commit count and domain digest.
async fn open(source: &Path) -> Fallible<()> {
    let started = Instant::now();
    let store = EncryptedStore::open(source, source_key(), CipherProfileV1)
        .await
        .map_err(fail("open source"))?;
    let open = started.elapsed();
    let head = store
        .writer()
        .audited_prefix()
        .await
        .map_err(fail("prefix"))?;
    store.close().await.map_err(fail("close"))?;
    let digest: String = head
        .domain_digest
        .0
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    println!(
        "open commits={} digest={digest} open_s={}",
        head.through.0,
        seconds(open)
    );
    Ok(())
}

/// Whole-history reads in one `read` run, enough to outweigh opening the store
/// in the process's CPU time.
const READ_PASSES: usize = 5;

/// Open the source, then read and verify its whole history `READ_PASSES`
/// times, as each whole-history pass of a recovery does.
async fn read(source: &Path) -> Fallible<()> {
    let store = EncryptedStore::open(source, source_key(), CipherProfileV1)
        .await
        .map_err(fail("open source"))?;
    let through = store
        .writer()
        .audited_prefix()
        .await
        .map_err(fail("prefix"))?
        .through;
    let started = Instant::now();
    for _ in 0..READ_PASSES {
        let mut stream = store
            .history()
            .stream_prefix(through)
            .await
            .map_err(fail("stream"))?;
        while stream.next().await.map_err(fail("read"))?.is_some() {}
    }
    let read = started.elapsed();
    store.close().await.map_err(fail("close"))?;
    println!(
        "read commits={} passes={READ_PASSES} read_s={}",
        through.0,
        seconds(read)
    );
    Ok(())
}

/// Open the source and run the service's full replay into a fresh
/// destination, as a host does at startup.
async fn replay(source: &Path) -> Fallible<()> {
    let started = Instant::now();
    let store = EncryptedStore::open(source, source_key(), CipherProfileV1)
        .await
        .map_err(fail("open source"))?;
    let open = started.elapsed();
    let through = store
        .writer()
        .audited_prefix()
        .await
        .map_err(fail("prefix"))?
        .through;
    let service = Service::new(
        store,
        dataset(),
        fresh(999),
        ServiceProfile::Synthetic,
        Arc::new(Owner),
        Arc::new(DomainPlanner),
        Arc::new(At(OffsetDateTime::UNIX_EPOCH)),
    )
    .await
    .map_err(fail("service"))?;
    let target = destination_path(source);
    remove_store(&target);
    let started = Instant::now();
    let destination = EncryptedStore::open(&target, DatasetKey::new([0x20; 32]), CipherProfileV1)
        .await
        .map_err(fail("open destination"))?;
    let create = started.elapsed();
    let started = Instant::now();
    let report = service.recover_into(destination).await;
    let recover = started.elapsed();
    service.close().await.map_err(fail("close"))?;
    remove_store(&target);
    let report = report.map_err(fail("recover_into"))?;
    if report.through != through {
        return Err("replay stopped short".into());
    }
    println!(
        "replay commits={} open_s={} destination_s={} recover_into_s={}",
        through.0,
        seconds(open),
        seconds(create),
        seconds(recover)
    );
    Ok(())
}

/// Opens the store at `path` as a service and runs `Service::launch` with a
/// fresh encrypted shadow for a full replay. Returns the service, the
/// `through` of the snapshot the launch used, or `None` after full replay,
/// and the time `Service::launch` took.
async fn launch_store(path: &Path) -> Fallible<(Service, Option<CommitSeq>, Duration)> {
    let now = Day {
        date: Date::from_ordinal_date(2060, 15).map_err(fail("day"))?,
        index: 0,
    }
    .instant("23:30:00")?
    .0;
    let store = EncryptedStore::open(path, source_key(), CipherProfileV1)
        .await
        .map_err(fail("open source"))?;
    let service = Service::new(
        store,
        dataset(),
        fresh(999),
        ServiceProfile::Synthetic,
        Arc::new(Owner),
        Arc::new(DomainPlanner),
        Arc::new(At(now)),
    )
    .await
    .map_err(fail("service"))?;
    let target = destination_path(path);
    remove_store(&target);
    let destination = EncryptedStore::open(&target, DatasetKey::new([0x20; 32]), CipherProfileV1)
        .await
        .map_err(fail("open destination"))?;
    let started = Instant::now();
    let launched = service.launch(destination).await;
    let elapsed = started.elapsed();
    remove_store(&target);
    match launched {
        Ok(through) => Ok((service, through, elapsed)),
        Err(error) => {
            let _ = service.close().await;
            Err(fail("launch")(error))
        }
    }
}

/// Copy `store` to `out` and write into the copy the snapshot that a
/// full-replay launch and clean close of a copy of `from` store. `from`
/// must be a prefix of `store`.
async fn snapshot(store: &Path, from: &Path, out: &Path) -> Fallible<()> {
    let working = from.with_extension(format!("snapshot-{}.db", std::process::id()));
    remove_store(&working);
    std::fs::copy(from, &working).map_err(fail("copy --from"))?;
    let made = async {
        let (service, launched, _) = launch_store(&working).await?;
        service.close().await.map_err(fail("close"))?;
        if launched.is_some() {
            return Err("--from already holds a snapshot".to_owned());
        }
        let closed = EncryptedStore::open(&working, source_key(), CipherProfileV1)
            .await
            .map_err(fail("open --from copy"))?;
        let stored = closed.writer().read_snapshot().await;
        closed.close().await.map_err(fail("close"))?;
        stored
            .map_err(fail("read snapshot"))?
            .ok_or_else(|| "the close stored no snapshot".to_owned())
    }
    .await;
    remove_store(&working);
    let (through, bytes) = made?;
    let prefix = SnapshotV1::decode(&bytes)
        .map_err(fail("decode snapshot"))?
        .prefix_digest;
    remove_store(out);
    std::fs::copy(store, out).map_err(fail("copy --store"))?;
    let copy = EncryptedStore::open(out, source_key(), CipherProfileV1)
        .await
        .map_err(fail("open --out"))?;
    let written = async {
        if copy
            .history()
            .digest_at(through)
            .await
            .map_err(fail("digest"))?
            != Some(prefix)
        {
            return Err("--from is not a prefix of --store".to_owned());
        }
        copy.writer()
            .write_snapshot(through, &bytes)
            .await
            .map_err(fail("write snapshot"))?;
        copy.history().head().await.map_err(fail("head"))
    }
    .await;
    copy.close().await.map_err(fail("close"))?;
    let head = written?;
    println!(
        "snapshot through={} commits={} bytes={}",
        through.0,
        head.0,
        bytes.len()
    );
    Ok(())
}

/// Launch a copy of the source as a host does and preview one command. The
/// copy keeps the close's snapshot out of the source. `launch_s` times
/// `Service::launch`. `load_s` times a separate read, hash check, decode and
/// restore of the stored snapshot before the launch. `tail_s` is `launch_s`
/// less `load_s`: the commits after the snapshot, plus the tip check and
/// record count every launch makes. `ready_s` runs from the start of
/// `EncryptedStore::open` until the first `Service::preview` succeeds.
async fn launch(source: &Path) -> Fallible<()> {
    let working = source.with_extension(format!("launch-{}.db", std::process::id()));
    remove_store(&working);
    std::fs::copy(source, &working).map_err(fail("copy"))?;
    let result = launch_copy(&working).await;
    remove_store(&working);
    result
}

async fn launch_copy(working: &Path) -> Fallible<()> {
    let store = EncryptedStore::open(working, source_key(), CipherProfileV1)
        .await
        .map_err(fail("open source"))?;
    let started = Instant::now();
    let loaded = async {
        let (_, bytes) = store
            .writer()
            .read_snapshot()
            .await
            .map_err(fail("read snapshot"))?
            .ok_or("no stored snapshot")?;
        let snapshot = SnapshotV1::decode(&bytes).map_err(fail("decode snapshot"))?;
        if Digest(Sha256::digest(&snapshot.replay_state).into()) != snapshot.state_hash {
            return Err("the snapshot does not match its hash".to_owned());
        }
        snapshot.restore().map_err(fail("restore snapshot"))
    }
    .await;
    let load = started.elapsed();
    let head = store.history().head().await;
    store.close().await.map_err(fail("close"))?;
    loaded?;
    let head = head.map_err(fail("head"))?;
    let started = Instant::now();
    let (service, through, launched) = launch_store(working).await?;
    let category = fresh(0x6c61_756e_6368_0001);
    let body = CommandBodyV1 {
        protocol_version: ProtocolVersion,
        dataset_id: dataset(),
        command_id: fresh(0x6c61_756e_6368_0002),
        expected_head: head,
        operation: OperationV1::SetOrganization(OrganizationChangeV1 {
            records: vec![OrganizationRecordV1 {
                id: category,
                revision: RevisionV1::first(category),
                kind: OrganizationKindV1::Category { parent: None },
                text: "Synthetic launch category".into(),
            }],
            values: vec![],
        }),
    };
    let previewed = service.preview(owner(), body).await;
    let ready = started.elapsed();
    service.close().await.map_err(fail("close"))?;
    previewed.map_err(fail("preview"))?;
    println!(
        "launch commits={} through={} ready_s={} launch_s={} load_s={} tail_s={}",
        head.0,
        through.map_or_else(|| "none".to_owned(), |t| t.0.to_string()),
        seconds(ready),
        seconds(launched),
        seconds(load),
        seconds(launched.saturating_sub(load))
    );
    Ok(())
}

/// The account and component of the account `name` names in its first
/// catalog revision, which a later rename keeps.
fn named(state: &DomainState, name: &str) -> Fallible<(AccountId, ComponentId)> {
    let name = format!("Synthetic {name}");
    state
        .records()
        .of::<AccountCatalogRevisionV1>()
        .find(|r| r.revision.prior.is_none() && r.catalog.display_name == name)
        .map(|r| (r.account_id, r.component_id))
        .ok_or_else(|| format!("no account {name}"))
}

/// A read at commit `through` of everything effective by `day`, at the end
/// of `day`, the clock's instant in `commands`.
fn basis(through: CommitSeq, day: Day) -> Fallible<ReadBasis> {
    Ok(ReadBasis {
        dataset_id: dataset(),
        through_commit: through,
        effective_scope: DateScope {
            start: None,
            end: Some(day.date),
            basis: DateBasis::Effective,
        },
        evaluation_instant: day.instant("23:30:00")?.0,
        query_semantics_version: 1,
        selection_policy_version: 1,
        unit_catalog_version: 1,
    })
}

/// The field `commands` prints an operation's preview and submit medians
/// under, or `None` for an operation it does not time. The match names every
/// operation, so a new one fails to compile here until it gets an arm.
fn field(operation: &OperationV1) -> Option<&'static str> {
    use OperationV1 as O;
    match operation {
        O::PublishImport(_) => Some("publish_import"),
        O::AdoptActivity(_) => Some("adopt_activity"),
        O::SetOccurrenceMatch(_) => Some("set_occurrence_match"),
        O::SetOrganization(_) => Some("set_organization"),
        O::SetDatasetPolicy(_) => Some("set_dataset_policy"),
        O::SetAccountCatalog(_) => Some("set_account_catalog"),
        O::AssociateLegs(_) => Some("associate_legs"),
        O::ExpirePending(_) => Some("expire_pending"),
        O::RecordManualPosition(_) => Some("record_manual_position"),
        O::RecordLoanPayment(_) => Some("record_loan_payment"),
        O::RecordFxExchange(_) => Some("record_fx_exchange"),
        O::DeclareSecurity(_) => Some("declare_security"),
        O::DeclarePosition(_) => Some("declare_position"),
        O::RecordTrade(_) => Some("record_trade"),
        O::AdoptDisposalBasis(_) => Some("adopt_disposal_basis"),
        O::TransferLots(_) => Some("transfer_lots"),
        O::RecordCorporateAction(_) => Some("record_corporate_action"),
        O::CorrectSplit(_) => Some("correct_split"),
        O::RecordReinvestment(_) => Some("record_reinvestment"),
        O::ReviseSecurity(_) => Some("revise_security"),
        O::SetCommitment(_) => Some("set_commitment"),
        O::SetScenario(_) => Some("set_scenario"),
        O::SetForecastAssumption(_) => Some("set_forecast_assumption"),
        O::SaveForecast(_) => Some("save_forecast"),
        O::EvaluateReconciliation(_) => Some("evaluate_reconciliation"),
        O::ConfirmReconciliation(_) => Some("confirm_reconciliation"),
        O::DisputeReconciliation(_) => Some("dispute_reconciliation"),
        O::SetReviewDisposition(_) => Some("set_review_disposition"),
        O::SetRule(_) => Some("set_rule"),
        O::SetRuleGrant(_) => Some("set_rule_grant"),
        O::ProposeOrganization(_) => Some("propose_organization"),
        O::SetAgentAccess(_) => Some("set_agent_access"),
        O::CorrectRecognition(_) => Some("correct_recognition"),
        O::ReplaceAccountingSegment(_) => Some("replace_accounting_segment"),
        // Service-only, not timed. The service refuses it from a client and
        // sends it itself in the rule run after an owner commit that writes
        // legs, so its cost falls inside that commit's submit time.
        O::AdoptRuleValues(_) => None,
        // Unrouted: the planner refuses it.
        O::AdoptInterpretation(_) => None,
        // Setup, not timed: genesis already defines the dataset and its
        // currencies.
        O::DefineDataset(_) | O::DeclareCurrency(_) => None,
    }
}

/// The owner's client in `commands`: the service, the head after its last
/// commit, the IDs it builds requests with, the connection and day of its
/// imports, and the times of each operation it times, by field.
struct Client {
    service: Service,
    head: CommitSeq,
    ids: Ids,
    connection: ConnectionId,
    day: Day,
    times: BTreeMap<&'static str, [Vec<Duration>; 2]>,
}

impl Client {
    /// Preview and submit `operation` as the owner at the head, with
    /// `evidence` for an import, and take the next head from the submit's
    /// result: the owner's commit or the rule commit after it. When `timed`,
    /// record each call's time under the operation's field. Returns the
    /// submit's result.
    async fn send(
        &mut self,
        operation: OperationV1,
        evidence: Option<ImportEvidence>,
        timed: bool,
    ) -> Fallible<CommandResultV1> {
        let field = field(&operation);
        let body = CommandBodyV1 {
            protocol_version: ProtocolVersion,
            dataset_id: dataset(),
            command_id: self.ids.next(),
            expected_head: self.head,
            operation,
        };
        let started = Instant::now();
        match evidence {
            Some(evidence) => {
                self.service
                    .preview_import(owner(), body.clone(), evidence)
                    .await
            }
            None => self.service.preview(owner(), body.clone()).await,
        }
        .map_err(|e| format!("{} preview: {e:?}", field.unwrap_or("operation")))?;
        let previewed = started.elapsed();
        let approval = AuthorizationEnvelope {
            session: owner().session,
            capability: "owner".into(),
            approval: Some("owner".into()),
        };
        let started = Instant::now();
        let result = self
            .service
            .submit(owner(), body, approval)
            .await
            .map_err(|e| format!("{} submit: {e:?}", field.unwrap_or("operation")))?;
        let submitted = started.elapsed();
        if result.state != CommandState::Committed || result.health != vec![Health::Healthy] {
            return Err(format!("not committed: {result:?}"));
        }
        self.head = result
            .rule_runs
            .iter()
            .filter_map(|run| run.commit)
            .chain(result.commit)
            .max()
            .ok_or("no commit")?;
        if timed {
            let field = field.ok_or("an operation `commands` does not time")?;
            let [preview, submit] = self.times.entry(field).or_default();
            preview.push(previewed);
            submit.push(submitted);
        }
        Ok(result)
    }

    /// Commit `operation` and record its times.
    async fn timed(&mut self, operation: OperationV1) -> Fallible<CommandResultV1> {
        self.send(operation, None, true).await
    }

    /// Commit `operation` untimed, as another round's setup.
    async fn setup(&mut self, operation: OperationV1) -> Fallible<CommandResultV1> {
        self.send(operation, None, false).await
    }

    /// Answer `query` as the owner.
    async fn query(&self, query: QueryV1) -> Fallible<QueryOutputV1> {
        let response = self.service.query(owner(), query).await;
        Ok(response.map_err(fail("query"))?.output)
    }

    /// Record the claim `request` evaluates, timed when `timed`, and return
    /// its ID and dependency digest, which a claim query reads back.
    async fn claim(
        &mut self,
        request: ReconciliationRequestV1,
        timed: bool,
    ) -> Fallible<(ClaimId, Digest)> {
        let operation = OperationV1::EvaluateReconciliation(request);
        let result = self.send(operation, None, timed).await?;
        let [record] = result.effects.records.as_slice() else {
            return Err("not one claim".into());
        };
        let claim = ClaimId::new(record.uuid()).ok_or("claim")?;
        let query = QueryV1::QueryClaim(ClaimQueryV1 {
            basis: basis(self.head, self.day)?,
            claim,
        });
        let QueryOutputV1::Claim(read) = self.query(query).await? else {
            return Err("not a claim".into());
        };
        Ok((claim, read.claim.dependency_digest))
    }

    /// Import a complete holdings snapshot of `quantity` as of `day` that
    /// lists `held` shares of `security`, and return the holding's binding.
    async fn holdings(
        &mut self,
        security: &HoldingsSecurity,
        quantity: AccountId,
        held: &str,
        day: Day,
    ) -> Fallible<SourceFacetBindingV1> {
        let SecuritySourceIdV1 { source, identifier } = security.identifier.clone();
        let file = SyntheticHoldingsV1 {
            as_of: day.text(),
            scope: vec![quantity],
            completeness: CoverageStatus::Complete,
            market_value: None,
            positions: vec![SyntheticHoldingRowV1 {
                source,
                identifier,
                symbol: None,
                quantity: held.into(),
                market_value: None,
            }],
            prices: vec![],
        };
        let bytes = serde_json::to_vec(&file).map_err(fail("holdings file"))?;
        let context = self.ids.context(self.connection, self.day, 1)?;
        let profile = HoldingsProfile {
            parser_version: "1".into(),
            currency: usd(),
            securities: vec![security.clone()],
            snapshot: self.ids.next(),
        };
        let input =
            BoundedEvidence::new("holdings.json", bytes, context).map_err(fail("holdings"))?;
        let batch = FileParser::parse_holdings(input, profile).map_err(fail("parse holdings"))?;
        let [(_, binding)] = <[_; 1]>::try_from(row_bindings(&batch)?).map_err(fail("holding"))?;
        let evidence = ImportEvidence::new(batch).map_err(fail("evidence"))?;
        let request = evidence.request();
        self.send(OperationV1::PublishImport(request), Some(evidence), false)
            .await?;
        Ok(binding)
    }

    /// Import one file of `rows` in `unit`, each its original ID, amount
    /// and day, and return each row's binding in order.
    async fn import(
        &mut self,
        unit: &UnitDefinition,
        rows: &[(String, &str, Day)],
        timed: bool,
    ) -> Fallible<Vec<SourceFacetBindingV1>> {
        let mut csv = String::from("original_id,amount,unit,effective,description\n");
        for (original, amount, day) in rows {
            let (code, day) = (&unit.native_code, day.text());
            csv.push_str(&format!(
                "{original},{amount},{code},{day},synthetic benchmark row\n"
            ));
        }
        let context = self.ids.context(self.connection, self.day, rows.len())?;
        let format = ImportFormat::SyntheticCsv;
        let batch = parse("bench.csv", csv.into_bytes(), context, format, unit.clone())?;
        let bindings = row_bindings(&batch)?.into_iter().map(|(_, b)| b).collect();
        let evidence = ImportEvidence::new(batch).map_err(fail("evidence"))?;
        let request = evidence.request();
        self.send(OperationV1::PublishImport(request), Some(evidence), timed)
            .await?;
        Ok(bindings)
    }

    /// Import retained transfer rows `name-out` and `name-in` that move one
    /// share of `code` out of one account and into another on the day, and
    /// return their capture and rows.
    async fn relate(
        &mut self,
        code: &str,
        name: &str,
    ) -> Fallible<(CaptureId, Vec<RelationshipSourceRowV1>)> {
        let (out, into, day) = (format!("{name}-out"), format!("{name}-in"), self.day.text());
        let rows = security_transfers::movement_rows(&[
            (&out, &day, "-1", code),
            (&into, &day, "1", code),
        ]);
        let bytes = serde_json::to_vec(&rows).map_err(fail("transfer rows"))?;
        let context = self.ids.context(self.connection, self.day, 0)?;
        let input =
            BoundedEvidence::new("relationship.json", bytes, context).map_err(fail("transfer"))?;
        let capture = self.ids.next();
        let parsed = RelationshipSourceParser::capture(input, capture).map_err(fail("capture"))?;
        let evidence = ImportEvidence::new_relationship(parsed).map_err(fail("evidence"))?;
        let request = evidence.request();
        self.send(OperationV1::PublishImport(request), Some(evidence), false)
            .await?;
        Ok((capture, rows))
    }
}

/// One round's security in `commands`: the fixture IDs from `n` of its unit
/// and of the accounts its transfers post, which a transfer family names,
/// the unit's code, its two positions' carrying accounts and the position
/// its transfers arrive in.
struct Shares {
    n: u32,
    code: String,
    carrying: [AccountId; 2],
    destination: PositionId,
}

impl Shares {
    /// A family from fixture ID `base` that moves one share from the first
    /// position's quantity account to the second's, through clearing.
    fn family(
        &self,
        (capture, rows): (CaptureId, Vec<RelationshipSourceRowV1>),
        base: u32,
    ) -> AssociationRequestV1 {
        let n = self.n;
        let legs = [(n + 1, 0, n, n + 3), (n + 2, 1, n, n + 3)];
        security_transfers::security_family(capture, &rows, base, &legs)
    }
}

/// The owner's split of `security` by `ratio` to one on `day`, which adds
/// `ratio - 1` shares to a position that holds one, on `quantity` against
/// `control`.
fn split(
    ids: &mut Ids,
    (security, unit): (SecurityId, UnitId),
    ratio: i64,
    (position, [quantity, control]): (PositionId, [AccountId; 2]),
    day: Day,
) -> Fallible<CorporateActionRequestV1> {
    let added = Amount::new((ratio - 1).into(), 0, unit).map_err(fail("shares"))?;
    let postings = vec![
        ids.posting(quantity, added, day),
        ids.posting(control, added.checked_neg().map_err(fail("negate"))?, day),
    ];
    let mut interpretation = fixture::interpretation();
    interpretation.evidence = vec![];
    interpretation.reason = "Owner confirmed the corporate action terms".into();
    Ok(CorporateActionRequestV1 {
        id: ids.next(),
        security,
        effective: fixture::date(&day.text()),
        terms: CorporateActionRequestTermsV1::Split(SplitRequestV1 {
            split: SplitV1 {
                ratio: Fraction::new(ratio, 1).ok_or("ratio")?,
                prior_basis: 1,
                resulting_basis: 2,
            },
            adjustments: vec![SplitAdjustmentRequestV1 {
                position,
                terms: ids.terms(postings, day),
            }],
            cash_in_lieu: vec![],
        }),
        interpretation,
    })
}

/// IDs counted up from a base, and the synthetic requests built with them.
struct Ids(u128);
impl Ids {
    fn next<T: Id>(&mut self) -> T {
        self.0 += 1;
        fresh(self.0)
    }

    /// The first catalog revision of `account` in `unit` and `class`, named
    /// `name`, wholly owned.
    fn catalog(
        &mut self,
        account: AccountId,
        (unit, class): (UnitId, AccountClass),
        origin: AccountOriginV1,
        name: &str,
        aliases: Vec<SourceAliasV1>,
    ) -> CatalogRequestV1 {
        let sign = match class {
            AccountClass::Asset | AccountClass::Expense => NormalSign::Debit,
            _ => NormalSign::Credit,
        };
        CatalogRequestV1 {
            revision_id: self.next(),
            prior_revision: None,
            catalog: SetAccountCatalogV1 {
                account_id: account,
                component_id: self.next(),
                account_class: class,
                unit_id: unit,
                normal_sign: sign,
                aliases,
                lifecycle: Lifecycle::Open,
                display_name: format!("Synthetic {name}"),
            },
            ownership: OwnershipV1 {
                account_id: account,
                share: Fraction::ONE,
            },
            origin,
            overlaps: vec![],
        }
    }

    /// The declaration of security `id` in `unit`, the broker's `n`th.
    fn security(
        &mut self,
        id: SecurityId,
        unit: UnitDefinition,
        n: usize,
    ) -> SecurityDeclarationV1 {
        SecurityDeclarationV1 {
            security: SecurityV1 {
                id,
                revision: RevisionV1::first(id),
                unit_id: unit.id,
                source_identifiers: vec![SecuritySourceIdV1 {
                    source: "synthetic-broker".into(),
                    identifier: format!("SYN-000{n}"),
                }],
                display_symbol: Some(format!("SYN{n}")),
                local_mappings: vec![],
            },
            unit,
            unit_catalog: self.next(),
        }
    }

    /// A trade of `position` from its imported `cash` and `quantity` rows.
    /// The cash moves between `brokerage` and `counter`, the carrying
    /// account for a buy and disposal clearing for a sale, and the quantity
    /// between `holding` and its `control`.
    fn trade(
        &mut self,
        (position, side): (PositionId, TradeSideV1),
        [brokerage, counter, holding, control]: [AccountId; 4],
        [cash, quantity]: [&SourceFacetBindingV1; 2],
        day: Day,
    ) -> Fallible<TradeRequestV1> {
        let adopted = Generator::interpretation(&[cash, quantity]);
        let event = self.next();
        let cash_leg = self.leg(event, brokerage, cash, day);
        let quantity_leg = self.leg(event, holding, quantity, day);
        let postings = vec![
            self.posting(brokerage, cash.amount, day),
            self.posting(
                counter,
                cash.amount.checked_neg().map_err(fail("negate"))?,
                day,
            ),
            self.posting(holding, quantity.amount, day),
            self.posting(
                control,
                quantity.amount.checked_neg().map_err(fail("negate"))?,
                day,
            ),
        ];
        let terms = self.terms(postings, day);
        Ok(TradeRequestV1 {
            id: self.next(),
            position,
            side,
            event: FinancialEventV1 {
                id: event,
                legs: vec![cash_leg.leg.id, quantity_leg.leg.id],
            },
            cash: Some(cash_leg),
            quantity: Some(quantity_leg),
            fee: Money::zero(fixture::id(1)),
            terms,
            interpretation: adopted,
            governing_policy: governing(),
        })
    }

    /// A validated exchange of dollars from `checking` for euros in
    /// `euro_cash` at 0.9, from the imported `paid` and `received` rows.
    fn exchange(
        &mut self,
        [checking, euro_cash, exchange_usd, exchange_eur]: [AccountId; 4],
        [paid, received]: [&SourceFacetBindingV1; 2],
        day: Day,
    ) -> Fallible<FxRequestV1> {
        let adopted = Generator::interpretation(&[paid, received]);
        let event = self.next();
        let source = self.leg(event, checking, paid, day);
        let destination = self.leg(event, euro_cash, received, day);
        let postings = vec![
            self.posting(checking, paid.amount, day),
            self.posting(
                exchange_usd,
                paid.amount.checked_neg().map_err(fail("negate"))?,
                day,
            ),
            self.posting(euro_cash, received.amount, day),
            self.posting(
                exchange_eur,
                received.amount.checked_neg().map_err(fail("negate"))?,
                day,
            ),
        ];
        let terms = self.terms(postings, day);
        let quoted_at = serde_json::from_value(serde_json::json!({
            "kind": "Instant",
            "utc": format!("{}T14:00:00Z", day.text()),
            "original_offset": null,
            "original_zone": null,
            "precision": "Second",
            "original_text": format!("{}T14:00Z", day.text()),
        }))
        .map_err(fail("quote time"))?;
        let request = FxRequestV1 {
            id: self.next(),
            event: FinancialEventV1 {
                id: event,
                legs: vec![source.leg.id, destination.leg.id],
            },
            terms,
            source,
            destination,
            fees: FxFeesV1 {
                source: None,
                destination: None,
            },
            basis: FxBasisV1::Validated(FxRateTermsV1 {
                quote: FxQuoteV1 {
                    rate: Rate {
                        per: usd().id,
                        price: Money::new(9, 1, eur().id).map_err(fail("quote"))?,
                    },
                    quoted_at,
                    source: "synthetic-bank".into(),
                },
                increment: Money::new(1, 2, eur().id).map_err(fail("increment"))?,
            }),
            source_control: exchange_usd,
            destination_control: exchange_eur,
            interpretation: adopted,
            governing_policy: governing(),
        };
        Ok(request)
    }

    /// A payment on the loan `component` declares from the payer's
    /// imported `cash` row: the principal reduces the loan and the interest
    /// goes to expense. The lender reports no row, so the principal leg
    /// binds none.
    fn payment(
        &mut self,
        (component, (account, interest_account, payer)): (
            ComponentId,
            (AccountId, AccountId, AccountId),
        ),
        cash: &SourceFacetBindingV1,
        (principal, interest): (i64, i64),
        day: Day,
    ) -> Fallible<LoanPaymentV1> {
        let adopted = Generator::interpretation(&[cash]);
        let event = self.next();
        let cash_leg = self.leg(event, payer, cash, day);
        let (principal, interest) = (dollars(principal)?, dollars(interest)?);
        let principal_leg = AdoptedLegV1 {
            leg: FinancialLegV1 {
                id: self.next(),
                event_id: event,
                account_id: account,
                movement: principal,
                allocations: vec![],
                effective: fixture::date(&day.text()),
                posting: fixture::date(&day.text()),
            },
            sources: vec![],
        };
        let postings = vec![
            self.posting(payer, cash.amount, day),
            self.posting(account, principal, day),
            self.posting(interest_account, interest, day),
        ];
        let terms = self.terms(postings, day);
        let portion = |amount| Money::of(amount, &usd(), "portions").map_err(fail("portions"));
        Ok(LoanPaymentV1 {
            id: self.next(),
            loan: component,
            event: FinancialEventV1 {
                id: event,
                legs: vec![cash_leg.leg.id, principal_leg.leg.id],
            },
            cash: cash_leg,
            principal_leg: Some(principal_leg),
            portions: LoanPortionsV1 {
                principal: LoanAmountV1::Known(portion(principal)?),
                interest: LoanInterestV1 {
                    account: interest_account,
                    amount: LoanAmountV1::Known(portion(interest)?),
                },
                fees: vec![],
            },
            unresolved_account: None,
            terms,
            interpretation: adopted,
            governing_policy: governing(),
        })
    }

    /// The owner's expiry of hold `pending`, which never posted.
    fn expiry(&mut self, pending: AdoptionId) -> PendingExpiryV1 {
        let mut interpretation = fixture::interpretation();
        interpretation.evidence = vec![];
        interpretation.reason = "Synthetic hold that never posted".into();
        PendingExpiryV1 {
            id: self.next(),
            pending_adoption: pending,
            interpretation,
            governing_policy: governing(),
        }
    }

    /// The owner's dated estimate of `component`'s value in cents, a manual
    /// observation that posts nothing.
    fn estimate(
        &mut self,
        component: ComponentId,
        cents: i64,
        day: Day,
    ) -> Fallible<ManualPositionV1> {
        Ok(ManualPositionV1 {
            id: self.next(),
            prior_observation: None,
            component,
            amount: dollars(cents)?,
            as_of: fixture::date(&day.text()),
            method: "synthetic estimate".into(),
            evidence: vec![],
            ownership_share: SourceValue::Known(Fraction::ONE),
        })
    }

    /// The capture context of a file of `rows` rows from `connection`,
    /// received on `day`.
    fn context(
        &mut self,
        connection_id: ConnectionId,
        day: Day,
        rows: usize,
    ) -> Fallible<ImportContext> {
        let receipt_id = self.next();
        let row_ids = (0..rows)
            .map(|_| ImportRowIds {
                observation: self.next(),
                product: self.next(),
                facet: self.next(),
            })
            .collect();
        Ok(ImportContext {
            receipt_id,
            source: synthetic_source(connection_id),
            captured_at: day.instant("22:00:00")?,
            received_at: day.instant("23:00:00")?,
            coverage: vec![],
            row_ids,
        })
    }

    fn leg(
        &mut self,
        event: EventId,
        account: AccountId,
        binding: &SourceFacetBindingV1,
        day: Day,
    ) -> AdoptedLegV1 {
        AdoptedLegV1 {
            leg: FinancialLegV1 {
                id: self.next(),
                event_id: event,
                account_id: account,
                movement: binding.amount,
                allocations: vec![EvidenceAllocationV1 {
                    observation: binding.observation,
                    facet: binding.facet,
                    amount: binding.amount,
                }],
                effective: fixture::date(&day.text()),
                posting: fixture::date(&day.text()),
            },
            sources: vec![binding.clone()],
        }
    }

    fn posting(&mut self, account: AccountId, amount: Amount, day: Day) -> PostingV1 {
        PostingV1 {
            id: self.next(),
            account_id: account,
            amount,
            effective: fixture::date(&day.text()),
            posting: fixture::date(&day.text()),
        }
    }

    fn terms(&mut self, postings: Vec<PostingV1>, day: Day) -> RecognitionTermsV1 {
        RecognitionTermsV1 {
            recognition_id: self.next(),
            lineage: self.next(),
            postings,
            bookkeeping_date: fixture::date(&day.text()),
            date_policy: DatePolicyReferenceV1 {
                identity: fixture::id(103),
                version: 1,
            },
        }
    }

    /// The pending hold of one imported card purchase on `account`.
    fn hold(
        &mut self,
        binding: &SourceFacetBindingV1,
        account: AccountId,
        day: Day,
    ) -> ActivityRequestV1 {
        let adopted = Generator::interpretation(&[binding]);
        let event = self.next();
        let leg = self.leg(event, account, binding, day);
        ActivityRequestV1 {
            adoption_id: self.next(),
            event: FinancialEventV1 {
                id: event,
                legs: vec![leg.leg.id],
            },
            legs: vec![leg],
            status: ActivityStatusV1::Pending,
            interpretation: adopted,
            governing_policy: governing(),
        }
    }

    /// The opening of `account`, whose component is `component`, under
    /// segment `segment` at the end of `day`, from the balance or holding
    /// `binding` reports then, against `control`.
    fn opening(
        &mut self,
        binding: &SourceFacetBindingV1,
        (account, component, control): (AccountId, ComponentId, AccountId),
        segment: SegmentId,
        day: Day,
    ) -> Fallible<ActivityRequestV1> {
        let adopted = Generator::interpretation(&[binding]);
        let event = self.next();
        let leg = self.leg(event, account, binding, day);
        let negated = binding.amount.checked_neg().map_err(fail("negate"))?;
        let postings = vec![
            self.posting(account, binding.amount, day),
            self.posting(control, negated, day),
        ];
        let opening = OpeningBasisV1 {
            segment_id: segment,
            component_id: component,
            amount: binding.amount,
            cutoff: fixture::date(&day.text()),
            evidence: binding.clone(),
            included_activity: vec![],
        };
        Ok(ActivityRequestV1 {
            adoption_id: self.next(),
            event: FinancialEventV1 {
                id: event,
                legs: vec![leg.leg.id],
            },
            legs: vec![leg],
            status: ActivityStatusV1::Posted(PostedActivityV1 {
                terms: self.terms(postings, day),
                kind: ActivityKindV1::Opening(Box::new(opening)),
            }),
            interpretation: adopted,
            governing_policy: governing(),
        })
    }

    /// The posted adoption of one imported movement on `account` against
    /// `counter`, settling `prior_pending` when it names a hold.
    fn purchase(
        &mut self,
        binding: &SourceFacetBindingV1,
        (account, counter): (AccountId, AccountId),
        day: Day,
        prior_pending: Option<AdoptionId>,
    ) -> Fallible<ActivityRequestV1> {
        let adopted = Generator::interpretation(&[binding]);
        let event = self.next();
        let leg = self.leg(event, account, binding, day);
        let negated = binding.amount.checked_neg().map_err(fail("negate"))?;
        let postings = vec![
            self.posting(account, binding.amount, day),
            self.posting(counter, negated, day),
        ];
        let terms = self.terms(postings, day);
        Ok(ActivityRequestV1 {
            adoption_id: self.next(),
            event: FinancialEventV1 {
                id: event,
                legs: vec![leg.leg.id],
            },
            legs: vec![leg],
            status: ActivityStatusV1::Posted(PostedActivityV1 {
                terms,
                kind: ActivityKindV1::Movement(MovementActivityV1 {
                    prior_pending,
                    unresolved_account: None,
                }),
            }),
            interpretation: adopted,
            governing_policy: governing(),
        })
    }
}

/// The recognition the recognition engine derives for `request`, a posted
/// movement, which an identity correction of it restates.
fn recognition(request: &ActivityRequestV1) -> Fallible<RecognitionV1> {
    let terms = request.terms().ok_or("not posted")?;
    let dates = terms.postings.iter().filter_map(|p| match p.effective {
        TemporalValue::Date { civil, .. } => Some(civil),
        _ => None,
    });
    Ok(RecognitionV1 {
        id: terms.recognition_id,
        lineage: terms.lineage,
        postings: terms.postings.clone(),
        kind: RecognitionKind::Activity,
        evidence_allocations: (request.legs.iter())
            .flat_map(|l| l.leg.allocations.clone())
            .collect(),
        leg_ids: request.event.legs.clone(),
        scope: DateScope {
            start: dates.clone().min(),
            end: dates.max(),
            basis: DateBasis::Effective,
        },
        bookkeeping_date: terms.bookkeeping_date.clone(),
        date_policy: terms.date_policy.clone(),
    })
}

/// The revision after `prior`, a revision and its record's ID, or else the
/// first revision of `id`.
fn revision<I: Copy>(prior: Option<(RevisionV1<I>, I)>, id: I) -> Fallible<RevisionV1<I>> {
    match prior {
        None => Ok(RevisionV1::first(id)),
        Some((revision, prior)) => revision.after(prior).ok_or_else(|| "version".into()),
    }
}

/// A Balance claim on `account` through the end of `on`, from the balance
/// `evidence` reports then, read at `basis`.
fn balance_claim(
    account: AccountId,
    (on, evidence): (Date, ObservationId),
    basis: ReadBasis,
) -> ReconciliationRequestV1 {
    ReconciliationRequestV1 {
        kind: ReconciliationKindV1::Balance,
        scope: AccountScope {
            accounts: vec![account],
            components: vec![],
        },
        cutoffs: DateScope {
            start: None,
            end: Some(on),
            basis: DateBasis::Effective,
        },
        evidence: vec![evidence.into()],
        exclusions: vec![],
        basis,
    }
}

/// Parse one file of `bytes` with the synthetic profile of `format`.
fn parse(
    name: &str,
    bytes: Vec<u8>,
    context: ImportContext,
    format: ImportFormat,
    unit: UnitDefinition,
) -> Fallible<CaptureBatch> {
    FileParser::parse(
        BoundedEvidence::new(name, bytes, context).map_err(fail("bounded evidence"))?,
        ParserProfile {
            format,
            parser_version: "1".into(),
            unit,
        },
    )
    .map_err(fail("parse"))
}

/// Each row's binding in `batch`, by the row's original ID.
fn row_bindings(batch: &CaptureBatch) -> Fallible<Vec<(&String, SourceFacetBindingV1)>> {
    let mut rows = Vec::new();
    for (observation, product) in batch.observations.iter().zip(&batch.products) {
        let facet = product.product.facets.first().ok_or("no facet")?;
        let SourceValue::Known(amount) = facet.amount else {
            return Err("unknown amount".into());
        };
        let original = observation.original_ids.last().ok_or("no original id")?;
        rows.push((
            original,
            SourceFacetBindingV1 {
                observation: observation.id,
                parse_product: product.id,
                facet: facet.lineage_key,
                amount,
            },
        ));
    }
    Ok(rows)
}

/// The median of `times` in milliseconds.
fn median_ms(times: &mut [Duration]) -> String {
    times.sort_unstable();
    format!("{:.2}", times[times.len() / 2].as_secs_f64() * 1000.0)
}

/// The nearest-rank 95th percentile of `times` in milliseconds: the
/// `ceil(0.95 n)`th smallest, the 38th of 40.
fn p95_ms(times: &mut [Duration]) -> String {
    times.sort_unstable();
    let rank = (times.len() * 95).div_ceil(100).max(1);
    format!("{:.2}", times[rank - 1].as_secs_f64() * 1000.0)
}

/// The components `commands` queries at the head each round, by display
/// name: the account that receives each round's import and adoption, the
/// idle account, the euro account, the first position's quantity account,
/// and the aliased savings accounts without and with an opening anchor.
const QUERIED: [&str; 6] = [
    "checking 0",
    "checking 2",
    "euro cash",
    "SCA",
    "savings 0",
    "savings 1",
];

/// Refuse the position response `output` of the `QUERIED` component `name`
/// when it skips the read the benchmark times it for: euro cash's amount
/// converts to dollars with the latest euro rate, and SCA's shares take
/// their value from the latest snapshot price.
fn valued(name: &str, output: &QueryOutputV1) -> Fallible<()> {
    let QueryOutputV1::Position(response) = output else {
        return Err(format!("{name}'s query answered no position"));
    };
    let reached = match name {
        "euro cash" => (response.conversions.iter()).any(|c| c.converted.is_some()),
        "SCA" => (response.valuations.iter()).any(|v| v.value.is_some()),
        _ => true,
    };
    if reached {
        Ok(())
    } else {
        Err(format!("{name}'s query valued nothing"))
    }
}

/// Replay a copy of the source into a service, then time `rounds` rounds of
/// an owner's client, each operation through `Service::preview` and
/// `Service::submit`. Each round imports one card purchase into checking 0,
/// adopts it, matches it to an occurrence of the spending commitment and puts
/// a category on its leg, then queries the position of each `QUERIED`
/// component at the head and checking 0's position again at the commit before
/// the round's import, then revises the freshness thresholds of the house's
/// and the car's estimates. Even rounds adopt the purchase as a pending hold,
/// and odd rounds post it against a spending category and settle the hold.
/// An odd round's match is the next version of the allocation that the
/// hold's match carries to the posted leg.
///
/// Each round then expires a second hold, estimates the house, pays the
/// mortgage, exchanges dollars for euros and adds a spending commitment. It
/// declares a security of its own, a quantity account and a position for it,
/// buys two shares, adopts the basis of a one-share sale, splits the security
/// two for one and corrects the split to three for one. Rows those commands
/// need are imported untimed. After every round, a second loop revises one
/// scenario and one forecast assumption, saves a forecast, flags the round's
/// purchase, revises a rule of its own and grants its new version, and
/// disputes one claim on savings 1's balance and confirms another. A third
/// loop moves one share of each round's security to a second position under
/// a transfer family, committed untimed, and transfers its lots. A fourth
/// times one more transfer family per round: the first association turns on
/// the identity audit after every commit, so these two run after the others.
/// A last loop replaces the quantity segment of a security of its own with
/// an earlier opening and corrects the identity of one purchase again: a
/// correction revision makes every later commit run every check in full.
/// Each submit's result gives the next head, so no round copies the
/// service's state.
async fn commands(source: &Path, rounds: usize) -> Fallible<()> {
    let working = source.with_extension(format!("commands-{}.db", std::process::id()));
    remove_store(&working);
    std::fs::copy(source, &working).map_err(fail("copy"))?;
    let store = EncryptedStore::open(&working, source_key(), CipherProfileV1)
        .await
        .map_err(fail("open copy"))?;
    // A day after the last day of every history `generate` writes: a
    // 630,000-record history ends in 2030. Each round's trades fall two
    // days before it and its split one day before.
    let day = Day {
        date: Date::from_ordinal_date(2060, 15).map_err(fail("day"))?,
        index: 0,
    };
    let split_day = Day {
        date: day.date.previous_day().ok_or("day")?,
        index: 0,
    };
    let traded = Day {
        date: split_day.date.previous_day().ok_or("day")?,
        index: 0,
    };
    let now = day.instant("23:30:00")?.0;
    let service = Service::new(
        store,
        dataset(),
        fresh(999),
        ServiceProfile::Synthetic,
        Arc::new(Owner),
        Arc::new(DomainPlanner),
        Arc::new(At(now)),
    )
    .await
    .map_err(fail("service"))?;
    let target = destination_path(source);
    remove_store(&target);
    let destination = EncryptedStore::open(&target, DatasetKey::new([0x20; 32]), CipherProfileV1)
        .await
        .map_err(fail("open destination"))?;
    let recovered = service.recover_into(destination).await;
    remove_store(&target);
    recovered.map_err(fail("recover_into"))?;
    let state = service.verified_projection().map_err(fail("state"))?;
    let commits = state.through().0;
    let (checking, component) = named(&state, "checking 0")?;
    let mut components = Vec::new();
    for name in QUERIED {
        components.push(named(&state, name)?.1);
    }
    let (spending, _) = named(&state, "spending 0")?;
    let estimates = [named(&state, "house")?.1, named(&state, "car")?.1];
    let (mortgage, loan) = named(&state, "mortgage")?;
    let loan_accounts = (mortgage, named(&state, "mortgage interest")?.0, checking);
    let exchange = [
        checking,
        named(&state, "euro cash")?.0,
        named(&state, "exchange usd")?.0,
        named(&state, "exchange eur")?.0,
    ];
    let brokerage = named(&state, "brokerage cash")?.0;
    let disposal = named(&state, "disposal clearing")?.0;
    let gain = named(&state, "realized gain")?.0;
    // The household's categories, the first of which each round puts on its
    // purchase.
    let categories: Vec<OrganizationId> = (state.records().of::<OrganizationRecordV1>())
        .filter(|o| {
            o.revision.prior.is_none() && o.kind.field() == Some(OrganizationFieldV1::Category)
        })
        .map(|o| o.id)
        .collect();
    let category = *categories.first().ok_or("no category")?;
    let mut version = state
        .records()
        .of::<DatasetPolicyRevisionV1>()
        .map(|r| r.version)
        .max();
    let budget = state
        .records()
        .of::<CommitmentV1>()
        .find(|c| c.legs.first().is_some_and(|leg| leg.account_id == checking))
        .cloned()
        .ok_or("no commitment on checking 0")?;
    let (commitment, planned) = (budget.id, budget.legs.first().ok_or("no leg")?.id);
    // Savings 1's balances on the history's last two days, which the
    // reconciliation rounds claim against its anchored journal balance.
    let (savings, _) = named(&state, "savings 1")?;
    let reported = balance_id(savings);
    let mut balances: Vec<(Date, ObservationId)> = (state.records().of::<ObservationVersionV1>())
        .filter(|o| {
            o.semantic_kind == ObservationKind::Balance && o.original_ids.last() == Some(&reported)
        })
        .filter_map(|o| match o.temporal {
            TemporalValue::Date { civil, .. } => Some((civil, o.id)),
            _ => None,
        })
        .collect();
    balances.sort_unstable();
    let [.., disputed, confirmed] = balances.as_slice() else {
        return Err("savings 1 has fewer than two balances".into());
    };
    let (disputed, confirmed) = (*disputed, *confirmed);
    // The occurrences after the history's last day, one for each two rounds.
    let first = u64::try_from((day.date - Day::first()?.date).whole_days()).map_err(fail("day"))?;
    let mut client = Client {
        service,
        head: state.through(),
        // IDs no generated history uses.
        ids: Ids(0xc0de << 64),
        connection: fresh(0xc0de << 64),
        day,
        times: BTreeMap::new(),
    };
    drop(state);
    let mut queries = vec![Vec::new(); QUERIED.len()];
    let mut earlier = Vec::new();
    let mut hold = None;
    let mut held = Vec::new();
    let mut adopted = Vec::new();
    for round in 0..rounds {
        let before = client.head;
        let purchase = [(format!("bench-{round}"), "-12.34", day)];
        let [binding] = <[_; 1]>::try_from(client.import(&usd(), &purchase, true).await?)
            .map_err(fail("rows"))?;
        let request = match hold.take() {
            None => {
                let request = client.ids.hold(&binding, checking, day);
                hold = Some(request.adoption_id);
                request
            }
            Some(prior) => {
                let counter = (checking, spending);
                client.ids.purchase(&binding, counter, day, Some(prior))?
            }
        };
        let leg = request.legs.first().ok_or("no leg")?.leg.id;
        adopted.push(leg);
        client.timed(OperationV1::AdoptActivity(request)).await?;
        let pair = u64::try_from(round / 2).map_err(fail("round"))?;
        let m = OccurrenceMatchV1 {
            id: client.ids.next(),
            occurrence: OccurrenceKeyV1 {
                commitment_id: commitment,
                series_generation: 1,
                ordinal: Ordinal(first + pair),
            },
            planned_leg: planned,
            economic_leg: leg,
            allocation_version: if hold.is_some() { 1 } else { 2 },
            amount: binding.amount,
            inclusion: StartingInclusionV1::Unknown,
            pending: hold.is_some(),
        };
        client.timed(OperationV1::SetOccurrenceMatch(m)).await?;
        let change = category_change(vec![leg], category);
        client.timed(OperationV1::SetOrganization(change)).await?;
        let at_head = queries
            .iter_mut()
            .zip(QUERIED)
            .zip(components.iter().map(|c| (*c, client.head)));
        let at_earlier = ((&mut earlier, "checking 0"), (component, before));
        for ((times, name), (queried, at)) in at_head.chain([at_earlier]) {
            let query = QueryV1::QueryPosition(PositionQueryV1 {
                basis: basis(at, day)?,
                scope: AccountScope {
                    accounts: vec![],
                    components: vec![queried],
                },
            });
            let started = Instant::now();
            let output = client
                .service
                .query(owner(), query)
                .await
                .map_err(fail("query"))?;
            times.push(started.elapsed());
            valued(name, &output.output)?;
        }
        let round_days = u64::try_from(round).map_err(fail("round"))?;
        let days = [30 + round_days % 60, 90 + round_days % 90];
        let request = freshness(version, estimates, days, day, client.head)?;
        client.timed(OperationV1::SetDatasetPolicy(request)).await?;
        version = Some(version.map_or(1, |v| v + 1));

        // The round's other operations.
        let rows = [
            (format!("expire-{round}"), "-5.00", day),
            (format!("loan-{round}"), "-2100.00", day),
            (format!("paid-{round}"), "-100.00", day),
            (format!("buy-{round}"), "-120.00", traded),
            (format!("sale-{round}"), "66.00", traded),
        ];
        let [expiring, payment, paid, buy, sale] =
            <[_; 5]>::try_from(client.import(&usd(), &rows, false).await?).map_err(fail("rows"))?;
        let rows = [(format!("received-{round}"), "90.00", day)];
        let [received] =
            <[_; 1]>::try_from(client.import(&eur(), &rows, false).await?).map_err(fail("rows"))?;
        let pending = client.ids.hold(&expiring, checking, day);
        let expiry = client.ids.expiry(pending.adoption_id);
        client.setup(OperationV1::AdoptActivity(pending)).await?;
        client.timed(OperationV1::ExpirePending(expiry)).await?;
        let cents = 30_000_000 + i64::try_from(round).map_err(fail("round"))?;
        let estimate = client.ids.estimate(estimates[0], cents, day)?;
        client
            .timed(OperationV1::RecordManualPosition(estimate))
            .await?;
        let portions = (100_000, 110_000);
        let payment = client
            .ids
            .payment((loan, loan_accounts), &payment, portions, day)?;
        client
            .timed(OperationV1::RecordLoanPayment(payment))
            .await?;
        let fx = client.ids.exchange(exchange, [&paid, &received], day)?;
        client.timed(OperationV1::RecordFxExchange(fx)).await?;
        let mut budget = budget.clone();
        budget.id = client.ids.next();
        budget.revision = RevisionV1::first(budget.id);
        for leg in &mut budget.legs {
            leg.id = client.ids.next();
        }
        budget.start = CivilDateV1(day.date);
        budget.due_date = budget.start;
        client.timed(OperationV1::SetCommitment(budget)).await?;

        // The round's security, whose accounts and unit have fixture IDs
        // from `n` so its transfer families can name them.
        let n = u32::try_from(round)
            .ok()
            .filter(|r| *r < 26 * 26)
            .and_then(|r| r.checked_mul(1000))
            .and_then(|r| r.checked_add(1_000_000_000))
            .ok_or("too many rounds")?;
        // Transfer rows name a unit by three capital letters.
        let letter = |place: usize| char::from(b'A' + (round / place % 26) as u8);
        let code: String = ['Q', letter(26), letter(1)].into_iter().collect();
        let unit = UnitDefinition {
            id: fixture::id(n),
            exponent: 4,
            native_code: code,
            kind: UnitKind::Security,
        };
        let security = client.ids.next();
        let declaration = client.ids.security(security, unit.clone(), 100 + round);
        client
            .timed(OperationV1::DeclareSecurity(declaration))
            .await?;
        let [quantity, second, clearing] = [n + 1, n + 2, n + 3].map(fixture::id::<AccountId>);
        let [carrying, second_carrying, control] = [(); 3].map(|()| client.ids.next());
        let internal = |role| {
            AccountOriginV1::Internal(InternalAccountV1 {
                role,
                created_at: fixture::date("2015-01-01"),
            })
        };
        let external = AccountOriginV1::External;
        let (asset, shares, cash) = (AccountClass::Asset, unit.id, usd().id);
        let catalog = client.ids.catalog(
            quantity,
            (shares, asset),
            external.clone(),
            "bench shares",
            vec![],
        );
        client
            .timed(OperationV1::SetAccountCatalog(catalog))
            .await?;
        let carrying_role = internal(ControlRoleV1::InvestmentCarrying);
        let others = [
            (second, (shares, asset), external),
            (carrying, (cash, asset), carrying_role.clone()),
            (second_carrying, (cash, asset), carrying_role),
            (
                control,
                (shares, AccountClass::Equity),
                internal(ControlRoleV1::QuantityControl),
            ),
            (clearing, (shares, asset), internal(ControlRoleV1::Clearing)),
        ];
        for (account, kind, origin) in others {
            let catalog = client.ids.catalog(account, kind, origin, "bench", vec![]);
            client
                .setup(OperationV1::SetAccountCatalog(catalog))
                .await?;
        }
        let [position, destination] = [(); 2].map(|()| client.ids.next());
        client
            .timed(OperationV1::DeclarePosition(PositionV1 {
                id: position,
                security,
                quantity_account: quantity,
                carrying_account: carrying,
            }))
            .await?;
        client
            .setup(OperationV1::DeclarePosition(PositionV1 {
                id: destination,
                security,
                quantity_account: second,
                carrying_account: second_carrying,
            }))
            .await?;
        let rows = [
            (format!("buy-{round}"), "2", traded),
            (format!("sale-{round}"), "-1", traded),
        ];
        let [bought, sold] =
            <[_; 2]>::try_from(client.import(&unit, &rows, false).await?).map_err(fail("rows"))?;
        let accounts = [brokerage, carrying, quantity, control];
        let side = (position, TradeSideV1::Buy);
        let trade = client.ids.trade(side, accounts, [&buy, &bought], traded)?;
        client.timed(OperationV1::RecordTrade(trade)).await?;
        let accounts = [brokerage, disposal, quantity, control];
        let side = (position, TradeSideV1::Sell);
        let sale = client.ids.trade(side, accounts, [&sale, &sold], traded)?;
        let sold = sale.quantity.as_ref().ok_or("no quantity")?.leg.id;
        client.setup(OperationV1::RecordTrade(sale)).await?;
        // The sale's one share cost half the 120 USD buy: 60 USD against
        // 66 USD of proceeds.
        let postings = vec![
            client.ids.posting(disposal, dollars(6_600)?, traded),
            client.ids.posting(carrying, dollars(-6_000)?, traded),
            client.ids.posting(gain, dollars(-600)?, traded),
        ];
        let basis = DisposalBasisRequestV1 {
            id: client.ids.next(),
            disposal: sold,
            selection: LotSelectionV1::Fifo,
            gain_account: gain,
            terms: client.ids.terms(postings, traded),
        };
        client.timed(OperationV1::AdoptDisposalBasis(basis)).await?;
        let held_by = (position, [quantity, control]);
        let action = split(&mut client.ids, (security, unit.id), 2, held_by, split_day)?;
        let retired = action.id;
        client
            .timed(OperationV1::RecordCorporateAction(action))
            .await?;
        let correction = SplitCorrectionRequestV1 {
            id: client.ids.next(),
            action: retired,
            corrected: split(&mut client.ids, (security, unit.id), 3, held_by, split_day)?,
            reason: "Synthetic owner correction of the split ratio".into(),
        };
        client.timed(OperationV1::CorrectSplit(correction)).await?;
        held.push(Shares {
            n,
            code: unit.native_code,
            carrying: [carrying, second_carrying],
            destination,
        });
    }
    // One scenario, one forecast assumption and one rule of the benchmark's
    // own, each revised once a round, with a saved forecast, a flag on the
    // round's purchase, a grant of the rule's new version and two claims on
    // savings 1's balances, one disputed and one confirmed. The rule's
    // predicate matches no leg, so its revision's answer lists none, and
    // the rule run after each later owner commit adopts nothing.
    let id = client.ids.next();
    let mut rule = RuleDefinitionV1 {
        id,
        revision: RevisionV1::first(id),
        scope: RuleScopeV1::Dataset,
        priority: 2,
        predicate: vec![ReportedFieldV1 {
            name: "description".into(),
            value: SourceValue::Known("synthetic benchmark rule row".into()),
        }],
        field: OrganizationFieldV1::Category,
        adopted_value: category,
    };
    client.setup(OperationV1::SetRule(rule.clone())).await?;
    let mut scenario: Option<ScenarioV1> = None;
    let mut assumption: Option<ForecastAssumptionV1> = None;
    for (round, leg) in adopted.into_iter().enumerate() {
        let id = client.ids.next();
        let next = ScenarioV1 {
            id,
            revision: revision(scenario.as_ref().map(|s| (s.revision, s.id)), id)?,
            basis: basis(client.head, day)?,
            commitments: vec![commitment],
            assumptions: vec![],
        };
        client.timed(OperationV1::SetScenario(next.clone())).await?;
        let identity = next.revision.identity;
        scenario = Some(next);
        let id = client.ids.next();
        let next = ForecastAssumptionV1 {
            id,
            revision: revision(assumption.as_ref().map(|a| (a.revision, a.id)), id)?,
            account: checking,
            category: None,
            dates: DateScope {
                start: Some(day.date),
                end: None,
                basis: DateBasis::Effective,
            },
            exclusions: vec![],
            amounts: budget.amounts.clone(),
            provenance: budget.provenance.clone(),
        };
        client
            .timed(OperationV1::SetForecastAssumption(next.clone()))
            .await?;
        assumption = Some(next);
        let forecast = ForecastRequestV1 {
            basis: basis(client.head, day)?,
            start: CivilDateV1(day.date),
            months: ForecastMonthsV1::One,
            commitment_versions: vec![CommitmentVersionV1 {
                identity: commitment,
                version: budget.revision.version,
            }],
            assumption_versions: vec![],
            scenario: identity,
        };
        let QueryOutputV1::Forecast(run) = client.query(QueryV1::RunForecast(forecast)).await?
        else {
            return Err("not a forecast".into());
        };
        client.timed(OperationV1::SaveForecast(run)).await?;
        let flag = ReviewDispositionV1 {
            targets: vec![leg.into()],
            disposition: ReviewDisposition::Flagged,
            reason: "Synthetic flag on the round's purchase".into(),
        };
        client
            .timed(OperationV1::SetReviewDisposition(flag))
            .await?;
        let category = categories.get(1 + round % 2).ok_or("category")?;
        rule = RuleDefinitionV1 {
            id: client.ids.next(),
            revision: rule.revision.after(rule.id).ok_or("rule version")?,
            adopted_value: *category,
            ..rule
        };
        client.timed(OperationV1::SetRule(rule.clone())).await?;
        let id = client.ids.next();
        let grant = RuleGrantV1 {
            id,
            revision: RevisionV1::first(id),
            rule_id: rule.revision.identity,
            rule_version: rule.revision.version,
            accounts: vec![checking],
            conditions: vec![],
            operation_kinds: vec![OrganizationFieldV1::Category],
        };
        client.timed(OperationV1::SetRuleGrant(grant)).await?;
        let request = balance_claim(savings, disputed, basis(client.head, day)?);
        let (claim, digest) = client.claim(request, false).await?;
        let dispute = DisputeReconciliationV1 {
            claim,
            digest,
            reason: "Synthetic statement the owner disputes".into(),
        };
        client
            .timed(OperationV1::DisputeReconciliation(dispute))
            .await?;
        let request = balance_claim(savings, confirmed, basis(client.head, day)?);
        let (claim, digest) = client.claim(request, true).await?;
        let confirm = ConfirmReconciliationV1 { claim, digest };
        client
            .timed(OperationV1::ConfirmReconciliation(confirm))
            .await?;
    }
    // The lot transfers, each after its family. A third of the 60 USD cost
    // of the three shares the corrected split leaves moves with one share.
    for (round, shares) in held.iter().enumerate() {
        let rows = client
            .relate(&shares.code, &format!("move-{round}"))
            .await?;
        let family = shares.family(rows, shares.n + 100);
        let id = family.revision.id;
        client.setup(OperationV1::AssociateLegs(family)).await?;
        let [departs, arrives] = shares.carrying;
        let postings = vec![
            client.ids.posting(arrives, dollars(2_000)?, day),
            client.ids.posting(departs, dollars(-2_000)?, day),
        ];
        let transfer = LotTransferRequestV1 {
            id: client.ids.next(),
            family: id,
            selection: LotSelectionV1::Fifo,
            destination: shares.destination,
            terms: Some(client.ids.terms(postings, day)),
        };
        client.timed(OperationV1::TransferLots(transfer)).await?;
    }
    for (round, shares) in held.iter().enumerate() {
        let rows = client
            .relate(&shares.code, &format!("again-{round}"))
            .await?;
        let family = shares.family(rows, shares.n + 200);
        client.timed(OperationV1::AssociateLegs(family)).await?;
    }
    // The segment replacements and corrections come last: a correction
    // revision makes the audit trail run every check in full. Each round
    // replaces the quantity segment of a security of the benchmark's own with
    // an opening a day earlier, from a new holdings snapshot that lists the
    // same five shares, and corrects the identity of one purchase again.
    let unit = UnitDefinition {
        id: client.ids.next(),
        exponent: 4,
        native_code: "RPL".into(),
        kind: UnitKind::Security,
    };
    let security = client.ids.next();
    let declaration = client.ids.security(security, unit.clone(), 999);
    let listed = HoldingsSecurity {
        identifier: (declaration.security.source_identifiers.first())
            .cloned()
            .ok_or("no source identifier")?,
        security,
        unit: unit.clone(),
    };
    client
        .setup(OperationV1::DeclareSecurity(declaration))
        .await?;
    let [quantity, control, carrying] = [(); 3].map(|()| client.ids.next());
    let catalog = client.ids.catalog(
        quantity,
        (unit.id, AccountClass::Asset),
        AccountOriginV1::External,
        "replaced shares",
        vec![],
    );
    let accounts = (quantity, catalog.catalog.component_id, control);
    client
        .setup(OperationV1::SetAccountCatalog(catalog))
        .await?;
    let controls = [
        (
            control,
            (unit.id, AccountClass::Equity),
            ControlRoleV1::QuantityControl,
        ),
        (
            carrying,
            (usd().id, AccountClass::Asset),
            ControlRoleV1::InvestmentCarrying,
        ),
    ];
    for (account, kind, role) in controls {
        let origin = AccountOriginV1::Internal(InternalAccountV1 {
            role,
            created_at: fixture::date("2015-01-01"),
        });
        let catalog = client.ids.catalog(account, kind, origin, "bench", vec![]);
        client
            .setup(OperationV1::SetAccountCatalog(catalog))
            .await?;
    }
    let position = PositionV1 {
        id: client.ids.next(),
        security,
        quantity_account: quantity,
        carrying_account: carrying,
    };
    client.setup(OperationV1::DeclarePosition(position)).await?;
    let mut cutoff = Day {
        date: traded.date.previous_day().ok_or("day")?,
        index: 0,
    };
    let binding = client.holdings(&listed, quantity, "5", cutoff).await?;
    let mut segment = client.ids.next();
    let opening = client.ids.opening(&binding, accounts, segment, cutoff)?;
    client.setup(OperationV1::AdoptActivity(opening)).await?;
    let rows = [("corrected".to_owned(), "-7.00", day)];
    let [binding] =
        <[_; 1]>::try_from(client.import(&usd(), &rows, false).await?).map_err(fail("rows"))?;
    let purchase = client
        .ids
        .purchase(&binding, (checking, spending), day, None)?;
    let mut corrected = recognition(&purchase)?;
    client.setup(OperationV1::AdoptActivity(purchase)).await?;
    for _ in 0..rounds {
        cutoff = Day {
            date: cutoff.date.previous_day().ok_or("day")?,
            index: 0,
        };
        let binding = client.holdings(&listed, quantity, "5", cutoff).await?;
        let successor = client.ids.next();
        let replacement = SegmentReplacementV1 {
            prior_segment: segment,
            opening: (client.ids).opening(&binding, accounts, successor, cutoff)?,
            approved_accounts: vec![quantity, control],
            backfill: SegmentBackfillV1::Trades(vec![]),
        };
        client
            .timed(OperationV1::ReplaceAccountingSegment(replacement))
            .await?;
        segment = successor;
        let mut replacement = corrected.clone();
        replacement.id = client.ids.next();
        for posting in &mut replacement.postings {
            posting.id = client.ids.next();
        }
        let correction = CorrectionRequestV1 {
            revision: client.ids.next(),
            correction: CorrectionV1 {
                active_recognition: corrected.id,
                replacement: vec![replacement.clone()],
                remapping: vec![],
                reason: "Synthetic identity correction".into(),
            },
            change: CorrectionChangeV1::Identity,
        };
        client
            .timed(OperationV1::CorrectRecognition(correction))
            .await?;
        corrected = replacement;
    }
    client.service.close().await.map_err(fail("close"))?;
    remove_store(&working);
    let mut fields = String::new();
    for (field, [preview, submit]) in &mut client.times {
        fields.push_str(&format!(
            " {field}_preview_ms={} {field}_submit_ms={}",
            median_ms(preview),
            median_ms(submit)
        ));
    }
    let names = QUERIED.iter().map(|n| n.replace(' ', "_"));
    for (name, times) in names
        .chain(["earlier".to_owned()])
        .zip(queries.iter_mut().chain([&mut earlier]))
    {
        fields.push_str(&format!(
            " {name}_query_ms={} {name}_query_p95_ms={}",
            median_ms(times),
            p95_ms(times)
        ));
    }
    println!("commands commits={commits} rounds={rounds}{fields}");
    Ok(())
}

/// Per-commit replay phases, each timed by tenth of the history so the
/// output shows which phase's cost per commit grows with history size.
const LOOP_PHASES: [&str; 4] = ["read", "apply", "rebuild", "audit"];

/// This process's user CPU time so far, from `ps` on macOS and
/// `/proc/self/stat` on Linux, because the workspace forbids the unsafe call
/// `getrusage` needs.
fn user_cpu() -> Fallible<Duration> {
    if cfg!(target_os = "linux") {
        let stat = std::fs::read_to_string("/proc/self/stat").map_err(fail("stat"))?;
        // Field 14 counts ticks of 1/100 s; the 12th after the command name.
        let ticks: u64 = stat
            .rsplit_once(')')
            .and_then(|(_, fields)| fields.split_whitespace().nth(11))
            .and_then(|ticks| ticks.parse().ok())
            .ok_or("no user time in /proc/self/stat")?;
        return Ok(Duration::from_millis(ticks * 10));
    }
    let output = std::process::Command::new("ps")
        .args(["-o", "utime=", "-p", &std::process::id().to_string()])
        .output()
        .map_err(fail("ps"))?;
    // `[[hours:]minutes:]seconds.hundredths`
    let mut seconds = 0.0;
    for part in String::from_utf8_lossy(&output.stdout).trim().split(':') {
        seconds = seconds * 60.0 + part.parse::<f64>().map_err(fail("ps output"))?;
    }
    Ok(Duration::from_secs_f64(seconds))
}

/// The work of `recover_into`, one phase at a time: per commit the history
/// read, domain replay, the accounting index and native rebuild into the
/// destination, and the recognition and identity audits, then the
/// destination audit and the closing source check. The process's user CPU
/// time is measured by tenth of the per-commit loop. Retained relationship
/// content is not re-verified here; the generated history holds none.
async fn phases(source: &Path) -> Fallible<()> {
    let started = Instant::now();
    let store = EncryptedStore::open(source, source_key(), CipherProfileV1)
        .await
        .map_err(fail("open source"))?;
    let open = started.elapsed();
    let target = destination_path(source);
    remove_store(&target);
    let destination = EncryptedStore::open(&target, DatasetKey::new([0x20; 32]), CipherProfileV1)
        .await
        .map_err(fail("open destination"))?;
    let all = Instant::now();
    let history = store.history();
    let through = history.head().await.map_err(fail("head"))?;
    let empty = destination
        .writer()
        .audited_prefix()
        .await
        .map_err(fail("empty"))?;
    let mut state = DomainState::new(AccountingIndex::empty(empty.native_head));
    let total = usize::try_from(through.0).map_err(fail("count"))?;
    let mut hashes = EvidenceHashes::new();
    let mut trail = AuditTrail::verified(&state).map_err(fail("audit"))?;
    let mut spent = [[Duration::ZERO; 10]; LOOP_PHASES.len()];
    // User CPU by tenth, and the tenth under way with its starting CPU.
    let mut user = [Duration::ZERO; 10];
    let mut current = (0, user_cpu()?);
    let mut stream = history
        .stream_prefix(through)
        .await
        .map_err(fail("stream"))?;
    let mut n = 0usize;
    loop {
        let tenth = (n * 10 / total.max(1)).min(9);
        if tenth != current.0 {
            let now = user_cpu()?;
            user[current.0] += now.saturating_sub(current.1);
            current = (tenth, now);
        }
        let mut lap = Instant::now();
        let mut mark = |phase: usize| {
            spent[phase][tenth] += lap.elapsed();
            lap = Instant::now();
        };
        let Some(commit) = stream.next().await.map_err(fail("next"))? else {
            break;
        };
        mark(0);
        // The same steps as recovery's replay step, in its order.
        let frozen = history.frozen(&state, &commit).await;
        mark(2);
        ReplayEngine::apply_traced(&mut state, &commit, &mut trail).map_err(fail("apply"))?;
        mark(1);
        let frozen = frozen.map_err(fail("frozen"))?;
        frozen
            .advance(&mut state, &commit)
            .map_err(fail("advance"))?;
        mark(2);
        trail.audit(&state, &commit).map_err(fail("audit"))?;
        mark(3);
        history
            .write_frozen(&destination, &frozen, &commit, &mut hashes)
            .await
            .map_err(fail("rebuild"))?;
        mark(2);
        n += 1;
    }
    user[current.0] += user_cpu()?.saturating_sub(current.1);
    drop(stream);
    let started = Instant::now();
    let after = destination
        .history()
        .audit_report()
        .await
        .map_err(fail("destination audit"))?;
    let destination_audit = started.elapsed();
    let started = Instant::now();
    let (prefix, closing) = store
        .writer()
        .audited_evidence()
        .await
        .map_err(fail("closing"))?;
    let closing_check = started.elapsed();
    let elapsed = all.elapsed();
    if closing.through != through
        || prefix.through != through
        || [
            closing.domain_hash,
            closing.posting_hash,
            closing.identity_map_hash,
        ] != hashes.digests()
        || !closing.matches(&after)
    {
        return Err("phase replay diverged".into());
    }
    destination.close().await.map_err(fail("close"))?;
    store.close().await.map_err(fail("close"))?;
    remove_store(&target);
    let mut line = format!(
        "phases commits={n} open_s={} total_s={}",
        seconds(open),
        seconds(elapsed)
    );
    let rows: Vec<(&str, [Duration; 10])> = LOOP_PHASES
        .into_iter()
        .zip(spent)
        .chain([("user_cpu", user)])
        .collect();
    for (name, tenths) in &rows {
        line.push_str(&format!(" {name}_s={}", seconds(tenths.iter().sum())));
    }
    line.push_str(&format!(
        " destination_audit_s={} closing_s={}",
        seconds(destination_audit),
        seconds(closing_check)
    ));
    println!("{line}");
    // Mean milliseconds per commit in each tenth of the history.
    for (name, tenths) in &rows {
        let per_commit: Vec<String> = tenths
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let count = (total * (i + 1) / 10) - (total * i / 10);
                format!("{:.3}", d.as_secs_f64() * 1000.0 / count.max(1) as f64)
            })
            .collect();
        println!(
            "phases {name}_ms_per_commit_by_tenth={}",
            per_commit.join(",")
        );
    }
    Ok(())
}

/// Peak resident memory in bytes and user and system CPU seconds of a child
/// process, from `/usr/bin/time` on macOS (`-l`) or GNU time (`-v`).
fn child_usage(stderr: &str) -> Option<(u64, f64, f64)> {
    let (mut rss, mut user, mut sys) = (None, None, None);
    for line in stderr.lines() {
        let line = line.trim();
        // macOS: "<real> real <user> user <sys> sys", then
        // "<bytes> maximum resident set size".
        let words: Vec<&str> = line.split_whitespace().collect();
        if let [_, "real", u, "user", s, "sys"] = words.as_slice() {
            user = u.parse().ok();
            sys = s.parse().ok();
        }
        if let Some(bytes) = line.strip_suffix("maximum resident set size") {
            rss = bytes.trim().parse().ok();
        }
        // GNU time.
        if let Some(kib) = line.strip_prefix("Maximum resident set size (kbytes):") {
            rss = kib.trim().parse::<u64>().ok().map(|k| k * 1024);
        }
        if let Some(s) = line.strip_prefix("User time (seconds):") {
            user = s.trim().parse().ok();
        }
        if let Some(s) = line.strip_prefix("System time (seconds):") {
            sys = s.trim().parse().ok();
        }
    }
    Some((rss?, user?, sys?))
}

fn measure(source: &Path, runs: usize, modes: &[String]) -> Fallible<()> {
    let exe = std::env::current_exe().map_err(fail("current exe"))?;
    let flag = if cfg!(target_os = "macos") {
        "-l"
    } else {
        "-v"
    };
    for run in 1..=runs {
        for mode in modes {
            let output = std::process::Command::new("/usr/bin/time")
                .arg(flag)
                .arg(&exe)
                .arg(mode)
                .arg("--source")
                .arg(source)
                .output()
                .map_err(fail("spawn"))?;
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !output.status.success() {
                return Err(format!("{mode} failed: {stderr}"));
            }
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                println!("run={run} {line}");
            }
            let (rss, user, sys) =
                child_usage(&stderr).ok_or("no usage in /usr/bin/time output")?;
            println!(
                "run={run} {mode} peak_rss_mib={:.1} user_s={user:.1} sys_s={sys:.1}",
                rss as f64 / 1_048_576.0
            );
        }
    }
    Ok(())
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() -> Fallible<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(fail("runtime"))?;
    let source = || flag(&args, "--source").map(PathBuf::from).ok_or("--source");
    match args.first().map(String::as_str) {
        Some("generate") => {
            let out = flag(&args, "--out").map(PathBuf::from).ok_or("--out")?;
            let sizes = flag(&args, "--sizes")
                .unwrap_or_else(|| "5000,20000,50000".into())
                .split(',')
                .map(|s| s.parse::<usize>().map_err(fail("size")))
                .collect::<Fallible<Vec<_>>>()?;
            let statement = flag(&args, "--statements")
                .map(|kib| kib.parse::<usize>().map(|kib| kib * 1024))
                .transpose()
                .map_err(fail("statements"))?;
            runtime.block_on(generate(&out, &sizes, statement))
        }
        Some("open") => runtime.block_on(open(&source()?)),
        Some("replay") => runtime.block_on(replay(&source()?)),
        Some("phases") => runtime.block_on(phases(&source()?)),
        Some("read") => runtime.block_on(read(&source()?)),
        Some("snapshot") => {
            let store = flag(&args, "--store").map(PathBuf::from).ok_or("--store")?;
            let from = flag(&args, "--from").map(PathBuf::from).ok_or("--from")?;
            let out = flag(&args, "--out").map(PathBuf::from).ok_or("--out")?;
            runtime.block_on(snapshot(&store, &from, &out))
        }
        Some("launch") => runtime.block_on(launch(&source()?)),
        Some("commands") => {
            let rounds: usize = flag(&args, "--rounds")
                .unwrap_or_else(|| "40".into())
                .parse()
                .map_err(fail("rounds"))?;
            if rounds == 0 {
                return Err("--rounds must be at least 1".into());
            }
            runtime.block_on(commands(&source()?, rounds))
        }
        Some("measure") => {
            let runs = flag(&args, "--runs")
                .unwrap_or_else(|| "2".into())
                .parse()
                .map_err(fail("runs"))?;
            let modes: Vec<String> = flag(&args, "--modes")
                .unwrap_or_else(|| "replay,phases".into())
                .split(',')
                .map(str::to_owned)
                .collect();
            measure(&source()?, runs, &modes)
        }
        _ => Err(
            "usage: replay_benchmark generate|open|read|replay|phases|snapshot|launch|commands|measure (see the file header)"
                .into(),
        ),
    }
}
