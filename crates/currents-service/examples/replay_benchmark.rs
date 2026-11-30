//! Release-mode benchmark of full startup replay at household scale (#263).
//!
//! This is a developer tool, not a test. It builds a synthetic ten-year
//! household history through the storage writer's commit path, then times
//! opening the store and `Service::recover_into`. See `docs/performance.md`
//! for the results and the decision they support.
//!
//! ```text
//! cargo run --release --locked -p currents-service --example replay_benchmark -- \
//!     generate --out DIR --sizes 5000,20000,50000
//! cargo run --release --locked -p currents-service --example replay_benchmark -- \
//!     measure --source DIR/source-5000.db --runs 2 [--modes replay,phases]
//! ```
//!
//! `generate` writes one history and copies the store each time its record
//! count passes a size, so every smaller store is a prefix of the larger
//! ones. `measure` runs `replay` and `phases` in child processes under
//! `/usr/bin/time` to read their peak resident memory and CPU time. `replay`
//! opens the source and runs `Service::recover_into` into a fresh
//! destination. `phases` repeats the same work with a timer around each
//! phase. `open` only opens the store, for sizes too large to replay. `read`
//! opens the store and then reads and verifies the whole history five times,
//! which isolates the cost of one whole-history pass.
//!
//! All data is synthetic and every store uses the public fixture key.
use currents_accounting::AccountingAdapter;
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_domain::{
    ReplayEngine, audit_trail::AuditTrail, catalog::CatalogEngine, evidence::EvidenceEngine,
    evidence::ValidatedEvidenceBatchV1, fx::FxEngine, investments::InvestmentEngine,
    recognition::RecognitionEngine,
};
use currents_protocol::{CommandBodyV1, QueryResponseV1, QueryV1, RequestContext, TrustedClock};
use currents_service::{
    ApprovalChallenge, CommandPlan, CommandPlanner, HostGrants, ImportEvidence, ResultAccess,
    Service, ServiceProfile,
};
use currents_storage::{CommitControl, EncryptedStore, EvidenceHashes, PreparedCommit};
use currents_types::{
    accounting::{AccountingIndexV1, FrozenNativeOperationV1},
    amount::Amount,
    commands::{
        AccountingIntent, CommandResultV1, CommandState, DecisionEnvelopeV1, DecisionPlan,
        EffectsV1, MetadataDeclarationV1, SetAccountCatalogV1,
    },
    errors::{EngineError, Health},
    evidence::{
        EvidenceAllocationV1, EvidenceContentV1, ImportContextV1, ImportFormatV1, ImportRowIdsV1,
        ParserProfileV1, SourceIdentityV1,
    },
    fx::{FxBasisV1, FxQuoteV1, FxRateTermsV1, FxRequestV1},
    ids::{
        AccountId, CommandId, CommitSeq, ConnectionId, DatasetId, Digest, EventId, Id, InstanceId,
        PositionId,
    },
    investments::{
        PositionV1, SecurityDeclarationV1, SecuritySourceIdV1, SecurityV1, TradeRequestV1,
        TradeSideV1,
    },
    ledger::{
        AccountClass, AuthorityKind, DecisionKind, FinancialEventV1, FinancialLegV1,
        InterpretationV1, Lifecycle, NormalSign, PostingV1, UnitCatalogV1, UnitDefinition,
        UnitKind,
    },
    measure::{Money, Rate},
    policy::{DatePolicyReferenceV1, OwnershipV1, PolicyReferenceV1},
    recognition::{
        AccountOriginV1, ActivityKindV1, ActivityRequestV1, ActivityStatusV1, AdoptedLegV1,
        CatalogRequestV1, ControlRoleV1, InternalAccountV1, MovementActivityV1, PostedActivityV1,
        RecognitionTermsV1, SourceFacetBindingV1,
    },
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::{Date, OffsetDateTime, RecordedInstant, SourceValue},
};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(
    dead_code,
    reason = "the benchmark uses a few of the shared fixture helpers"
)]
mod fixture;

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
    T::new(uuid::Uuid::from_u128(n)).unwrap_or_else(|_| unreachable!("a nonzero UUID"))
}

fn dataset() -> DatasetId {
    fresh(1000)
}

fn usd() -> UnitDefinition {
    UnitDefinition {
        id: fixture::id(1),
        exponent: 2,
        native_code: "USD".into(),
        kind: UnitKind::Currency,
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

fn decimal(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let cents = cents.unsigned_abs();
    format!("{sign}{}.{:02}", cents / 100, cents % 100)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    Spending,
    Income,
    Trade,
    Exchange,
}

/// One synthetic household activity before it is imported.
struct Activity {
    kind: Kind,
    /// The account that reports the movement, and its rows in each unit.
    rows: Vec<(AccountId, String, String)>,
    /// The counter account for spending and income.
    counter: Option<AccountId>,
    /// The position for a trade.
    position: Option<usize>,
}

struct Security {
    unit: UnitDefinition,
    quantity: AccountId,
    carrying: AccountId,
    control: AccountId,
    position: PositionId,
}

struct Household {
    checking: Vec<AccountId>,
    savings: Vec<AccountId>,
    cards: Vec<AccountId>,
    brokerage: AccountId,
    euro_cash: AccountId,
    expenses: Vec<AccountId>,
    euro_expense: AccountId,
    salary: AccountId,
    interest: AccountId,
    exchange_usd: AccountId,
    exchange_eur: AccountId,
    securities: Vec<Security>,
    accounts: usize,
}

struct Generator {
    store: EncryptedStore,
    path: PathBuf,
    state: DomainState,
    next_id: u128,
    records: usize,
    commits: usize,
    kinds: BTreeMap<String, usize>,
    activities: BTreeMap<Kind, usize>,
    /// The source connection each account's imports come from.
    connections: BTreeMap<AccountId, ConnectionId>,
}

fn eur() -> UnitDefinition {
    UnitDefinition {
        id: fresh(0xbe00 << 64 | 7000),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    }
}

fn record_kind(record: &AuthoritativeRecordV1) -> String {
    serde_json::to_value(record)
        .ok()
        .and_then(|v| v["kind"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl Generator {
    fn id<T: Id>(&mut self) -> T {
        self.next_id += 1;
        fresh(0xbe00 << 64 | self.next_id)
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
        let mut generator = Self {
            store,
            path: path.to_path_buf(),
            state: DomainState::new(AccountingIndexV1::empty(empty.clone())),
            next_id: 0,
            records: 0,
            commits: 0,
            kinds: BTreeMap::new(),
            activities: BTreeMap::new(),
            connections: BTreeMap::new(),
        };
        let mut template = fixture::monetary_state();
        let mut records = Vec::new();
        for (_, record) in std::mem::take(template.records_mut()) {
            match record {
                AuthoritativeRecordV1::Dataset(mut d) => {
                    d.id = dataset();
                    d.ownership_perimeter.clear();
                    records.push(AuthoritativeRecordV1::Dataset(d));
                }
                AuthoritativeRecordV1::DatasetPolicy(mut p) => {
                    p.opening_policy = p.id;
                    p.withholding_policy = p.id;
                    records.push(AuthoritativeRecordV1::DatasetPolicy(p));
                }
                AuthoritativeRecordV1::UnitCatalog(_)
                | AuthoritativeRecordV1::DateConversionPolicy(_) => records.push(record),
                _ => {}
            }
        }
        let euro_catalog = generator.id();
        records.push(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: euro_catalog,
            version: 1,
            units: vec![eur()],
        }));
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
                &generator.state,
                PreparedCommit {
                    evidence: vec![],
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

    /// Move the planning state over the commit the writer just made, with
    /// the same domain and accounting-index steps as replay.
    async fn advance(&mut self, command: CommandId, instructions: &[u8]) -> Fallible<()> {
        let commit = self
            .store
            .writer()
            .command_record(command)
            .await
            .map_err(fail("read commit"))?
            .ok_or("missing commit")?;
        let mut native = self.state.clone();
        AccountingAdapter::advance_index(&mut native, &commit, instructions)
            .map_err(fail("advance index"))?;
        ReplayEngine::apply(&mut self.state, &commit).map_err(fail("apply commit"))?;
        self.state
            .set_accounting(native.accounting().cloned().ok_or("missing index")?);
        self.commits += 1;
        self.records += commit.records.len() + commit.decisions.len();
        for record in &commit.records {
            *self.kinds.entry(record_kind(record)).or_default() += 1;
        }
        *self.kinds.entry("Decision".into()).or_default() += commit.decisions.len();
        Ok(())
    }

    /// One owner command through `Writer::commit`, shaped as the service
    /// shapes it: frozen batch, effects and one decision envelope.
    async fn commit(
        &mut self,
        plan: DecisionPlan,
        evidence: Vec<EvidenceContentV1>,
        decision_type: DecisionKind,
        day: Day,
    ) -> Fallible<()> {
        let frozen = AccountingAdapter::freeze(&plan.accounting, &self.state)
            .map_err(fail("freeze plan"))?;
        let instructions =
            AccountingAdapter::instruction_bytes(&frozen).map_err(fail("instruction bytes"))?;
        let mut records = Vec::new();
        for record in &plan.records {
            records.push(record.id().ok_or("record id")?);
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
            recorded_time: day.instant("20:00:00")?,
            adopted_result: result.effects.records.clone(),
            policy: PolicyReferenceV1 {
                id: fixture::id(104),
                version: 1,
            },
            corrections: vec![],
            supersedes: vec![],
        };
        let manifest_id = self.id();
        self.store
            .writer()
            .commit(
                &self.state,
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
        let account: AccountId = self.id();
        let sign = match class {
            AccountClass::Asset | AccountClass::Expense => NormalSign::Debit,
            _ => NormalSign::Credit,
        };
        let request = CatalogRequestV1 {
            schema_version: 1,
            revision_id: self.id(),
            prior_revision: None,
            catalog: SetAccountCatalogV1 {
                account_id: account,
                component_id: self.id(),
                account_class: class,
                unit_id: unit.id,
                normal_sign: sign,
                aliases: vec![],
                lifecycle: Lifecycle::Open,
                display_name: format!("Synthetic {name}"),
            },
            ownership: OwnershipV1 {
                account_id: account,
                numerator: CommitSeq(1),
                denominator: CommitSeq(1),
            },
            origin,
            overlaps: vec![],
        };
        let plan = CatalogEngine::set(&self.state, &request).map_err(fail("catalog"))?;
        self.commit(plan, vec![], DecisionKind::Catalog, Day::first()?)
            .await?;
        Ok(account)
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
    /// a euro account, spending and income categories and their controls.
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
                self.account(
                    &usd,
                    AccountClass::Asset,
                    external.clone(),
                    &format!("savings {n}"),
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
        self.internal(&usd, ControlRoleV1::OpeningEquity, "opening")
            .await?;
        let exchange_usd = self
            .internal(&usd, ControlRoleV1::ExchangeControl, "exchange usd")
            .await?;
        let exchange_eur = self
            .internal(&eur, ControlRoleV1::ExchangeControl, "exchange eur")
            .await?;
        self.internal(&usd, ControlRoleV1::DisposalClearing, "disposal clearing")
            .await?;
        self.internal(&usd, ControlRoleV1::RealizedGain, "realized gain")
            .await?;
        let mut securities = Vec::new();
        for (n, code) in ["SCA", "SCB", "SCC"].into_iter().enumerate() {
            let id = self.id();
            let unit = UnitDefinition {
                id: self.id(),
                exponent: 4,
                native_code: code.into(),
                kind: UnitKind::Security,
            };
            let declaration = SecurityDeclarationV1 {
                security: SecurityV1 {
                    id,
                    schema_version: 1,
                    root: id,
                    prior_revision: None,
                    unit_id: unit.id,
                    source_identifiers: vec![SecuritySourceIdV1 {
                        source: "synthetic-broker".into(),
                        identifier: format!("SYN-000{n}"),
                    }],
                    display_symbol: Some(format!("SYN{n}")),
                    local_mappings: vec![],
                },
                unit: unit.clone(),
                unit_catalog: self.id(),
            };
            let plan = InvestmentEngine::declare_security(&self.state, &declaration)
                .map_err(fail("security"))?;
            self.commit(plan, vec![], DecisionKind::Catalog, Day::first()?)
                .await?;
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
                    schema_version: 1,
                    security: id,
                    quantity_account: quantity,
                    carrying_account: carrying,
                },
            )
            .map_err(fail("position"))?;
            self.commit(plan, vec![], DecisionKind::Catalog, Day::first()?)
                .await?;
            securities.push(Security {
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
            salary,
            interest,
            exchange_usd,
            exchange_eur,
            securities,
            accounts,
        })
    }

    /// One day's imports, one per reporting account and unit, and the
    /// bindings of each row by its original ID.
    async fn import(
        &mut self,
        day: Day,
        rows: Vec<(AccountId, UnitDefinition, String, String)>,
    ) -> Fallible<BTreeMap<String, SourceFacetBindingV1>> {
        let mut by_account: BTreeMap<(AccountId, String), ImportRows> = BTreeMap::new();
        for (account, unit, original, amount) in rows {
            by_account
                .entry((account, unit.native_code.clone()))
                .or_insert_with(|| (unit, Vec::new()))
                .1
                .push((original, amount));
        }
        let mut bindings = BTreeMap::new();
        for ((account, code), (unit, rows)) in by_account {
            let mut csv = String::from("original_id,amount,unit,effective,description\n");
            for (original, amount) in &rows {
                csv.push_str(&format!(
                    "{original},{amount},{code},{},synthetic household row\n",
                    day.text()
                ));
            }
            let connection_id = match self.connections.get(&account) {
                Some(connection) => *connection,
                None => {
                    let connection = self.id();
                    self.connections.insert(account, connection);
                    connection
                }
            };
            let receipt_id = self.id();
            let row_ids = (0..rows.len())
                .map(|_| ImportRowIdsV1 {
                    observation: self.id(),
                    product: self.id(),
                    facet: self.id(),
                })
                .collect();
            let context = ImportContextV1 {
                receipt_id,
                source: SourceIdentityV1 {
                    source: "synthetic".into(),
                    connection_id,
                    device_id: None,
                },
                captured_at: day.instant("22:00:00")?,
                received_at: day.instant("23:00:00")?,
                coverage: vec![],
                row_ids,
            };
            let batch = FileParser::parse(
                BoundedEvidence::new("synthetic.csv", csv.into_bytes(), context)
                    .map_err(fail("bounded evidence"))?,
                ParserProfileV1 {
                    schema_version: 1,
                    format: ImportFormatV1::SyntheticCsv,
                    parser_version: "1".into(),
                    unit,
                },
            )
            .map_err(fail("parse"))?;
            for (observation, product) in batch.observations.iter().zip(&batch.products) {
                let facet = product.product.facets.first().ok_or("no facet")?;
                let SourceValue::Known(amount) = facet.amount else {
                    return Err("unknown amount".into());
                };
                let original = observation.original_ids.last().ok_or("no original id")?;
                bindings.insert(
                    original.clone(),
                    SourceFacetBindingV1 {
                        observation: observation.id,
                        parse_product: product.id,
                        facet: facet.lineage_key,
                        amount,
                    },
                );
            }
            let contents = batch.contents.clone();
            let plan = EvidenceEngine::publish(
                &self.state,
                ValidatedEvidenceBatchV1::new(batch).map_err(fail("validate batch"))?,
            )
            .map_err(fail("publish import"))?;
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
            self.commit(plan, evidence, DecisionKind::Interpretation, day)
                .await?;
        }
        Ok(bindings)
    }

    fn leg(
        &mut self,
        event: EventId,
        account: AccountId,
        binding: &SourceFacetBindingV1,
        day: Day,
        interpretation: &InterpretationV1,
    ) -> AdoptedLegV1 {
        AdoptedLegV1 {
            leg: FinancialLegV1 {
                id: self.id(),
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
                unresolved_residual: SourceValue::Absent,
                interpretation: SourceValue::Known(interpretation.clone()),
            },
            sources: vec![binding.clone()],
        }
    }

    fn posting(&mut self, account: AccountId, amount: Amount, day: Day) -> PostingV1 {
        PostingV1 {
            id: self.id(),
            account_id: account,
            amount,
            effective: fixture::date(&day.text()),
            posting: fixture::date(&day.text()),
        }
    }

    fn terms(&mut self, postings: Vec<PostingV1>, day: Day) -> RecognitionTermsV1 {
        RecognitionTermsV1 {
            recognition_id: self.id(),
            lineage: self.id(),
            postings,
            bookkeeping_date: fixture::date(&day.text()),
            date_policy: DatePolicyReferenceV1 {
                id: fixture::id(103),
                version: 1,
            },
        }
    }

    fn interpretation(bindings: &[&SourceFacetBindingV1]) -> InterpretationV1 {
        let mut adopted = fixture::interpretation();
        adopted.evidence = bindings.iter().map(|b| b.observation.into()).collect();
        adopted
    }

    /// Adopt one imported movement and post it against its category.
    async fn adopt(
        &mut self,
        binding: &SourceFacetBindingV1,
        account: AccountId,
        counter: AccountId,
        day: Day,
    ) -> Fallible<()> {
        let adopted = Self::interpretation(&[binding]);
        let event = self.id();
        let leg = self.leg(event, account, binding, day, &adopted);
        let negated = binding.amount.checked_neg().map_err(fail("negate"))?;
        let postings = vec![
            self.posting(account, binding.amount, day),
            self.posting(counter, negated, day),
        ];
        let terms = self.terms(postings, day);
        let request = ActivityRequestV1 {
            schema_version: 1,
            adoption_id: self.id(),
            event: FinancialEventV1 {
                id: event,
                legs: vec![leg.leg.id],
                interpretation: SourceValue::Known(adopted.clone()),
            },
            legs: vec![leg],
            status: ActivityStatusV1::Posted(PostedActivityV1 {
                terms,
                kind: ActivityKindV1::Movement(MovementActivityV1 {
                    prior_pending: None,
                    unresolved_account: None,
                }),
            }),
            interpretation: adopted,
            governing_policy: PolicyReferenceV1 {
                id: fixture::id(104),
                version: 1,
            },
        };
        let plan = RecognitionEngine::adopt(&self.state, &request).map_err(fail("adopt"))?;
        self.commit(plan, vec![], DecisionKind::Recognition, day)
            .await
    }

    /// A buy of one position: cash leaves brokerage cash for the carrying
    /// account, and quantity arrives against quantity control.
    async fn trade(
        &mut self,
        household: &Household,
        position: usize,
        cash: &SourceFacetBindingV1,
        quantity: &SourceFacetBindingV1,
        day: Day,
    ) -> Fallible<()> {
        let security = household.securities.get(position).ok_or("position")?;
        let (brokerage, carrying, holding, control, id) = (
            household.brokerage,
            security.carrying,
            security.quantity,
            security.control,
            security.position,
        );
        let adopted = Self::interpretation(&[cash, quantity]);
        let event = self.id();
        let cash_leg = self.leg(event, brokerage, cash, day, &adopted);
        let quantity_leg = self.leg(event, holding, quantity, day, &adopted);
        let postings = vec![
            self.posting(brokerage, cash.amount, day),
            self.posting(
                carrying,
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
        let request = TradeRequestV1 {
            schema_version: 1,
            id: self.id(),
            position: id,
            side: TradeSideV1::Buy,
            event: FinancialEventV1 {
                id: event,
                legs: vec![cash_leg.leg.id, quantity_leg.leg.id],
                interpretation: SourceValue::Known(adopted.clone()),
            },
            cash: SourceValue::Known(cash_leg),
            quantity: SourceValue::Known(quantity_leg),
            fee: Money::from(fixture::amount(0)),
            terms,
            interpretation: adopted,
            governing_policy: PolicyReferenceV1 {
                id: fixture::id(104),
                version: 1,
            },
        };
        let plan = InvestmentEngine::recognize(&self.state, &request).map_err(fail("trade"))?;
        self.commit(plan, vec![], DecisionKind::Recognition, day)
            .await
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
        let adopted = Self::interpretation(&[paid, received]);
        let event = self.id();
        let source = self.leg(event, checking, paid, day, &adopted);
        let destination = self.leg(event, household.euro_cash, received, day, &adopted);
        let postings = vec![
            self.posting(checking, paid.amount, day),
            self.posting(
                household.exchange_usd,
                paid.amount.checked_neg().map_err(fail("negate"))?,
                day,
            ),
            self.posting(household.euro_cash, received.amount, day),
            self.posting(
                household.exchange_eur,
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
            schema_version: 1,
            id: self.id(),
            event: FinancialEventV1 {
                id: event,
                legs: vec![source.leg.id, destination.leg.id],
                interpretation: SourceValue::Known(adopted.clone()),
            },
            terms,
            source,
            destination,
            fees: vec![],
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
            source_control: household.exchange_usd,
            destination_control: household.exchange_eur,
            interpretation: adopted,
            governing_policy: PolicyReferenceV1 {
                id: fixture::id(104),
                version: 1,
            },
        };
        let plan = FxEngine::recognize(&self.state, &request).map_err(fail("exchange"))?;
        self.commit(plan, vec![], DecisionKind::Recognition, day)
            .await
    }

    /// Close, copy and reopen the store, so the copy is a complete prefix.
    async fn snapshot(self, target: &Path) -> Fallible<Self> {
        self.store.close().await.map_err(fail("close"))?;
        std::fs::copy(&self.path, target).map_err(fail("copy"))?;
        let store = EncryptedStore::open(&self.path, source_key(), CipherProfileV1)
            .await
            .map_err(fail("reopen"))?;
        Ok(Self { store, ..self })
    }
}

/// One import's unit and its rows as original ID and decimal amount.
type ImportRows = (UnitDefinition, Vec<(String, String)>);

fn remove_store(path: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(name));
    }
}

/// The household's activities on `day`, in a fixed pseudo-random pattern:
/// about four card or checking purchases a day, two paychecks every two
/// weeks, monthly rent, utilities and interest, a monthly buy of each
/// position, two exchanges a month and occasional euro spending.
fn activities(day: Day, household: &Household, rng: &mut Rng) -> Vec<Activity> {
    let usd_row = |account: AccountId, cents: i64| (account, "USD".to_owned(), decimal(cents));
    let mut list = Vec::new();
    let pick = |rng: &mut Rng, items: &[AccountId]| items[rng.below(items.len() as u64) as usize];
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
        list.push(Activity {
            kind: Kind::Spending,
            rows: vec![usd_row(account, -cents)],
            counter: Some(pick(rng, &household.expenses)),
            position: None,
        });
    }
    if day.index % 14 == 4 {
        for account in household.checking.iter().take(2) {
            list.push(Activity {
                kind: Kind::Income,
                rows: vec![usd_row(*account, 250_000 + rng.below(50_000) as i64)],
                counter: Some(household.salary),
                position: None,
            });
        }
    }
    if day.date.day() == 1 {
        list.push(Activity {
            kind: Kind::Spending,
            rows: vec![usd_row(household.checking[0], -210_000)],
            counter: Some(household.expenses[0]),
            position: None,
        });
        for n in 1..4 {
            list.push(Activity {
                kind: Kind::Spending,
                rows: vec![usd_row(
                    household.checking[1],
                    -(5_000 + rng.below(20_000) as i64),
                )],
                counter: Some(household.expenses[n]),
                position: None,
            });
        }
        for account in &household.savings {
            list.push(Activity {
                kind: Kind::Income,
                rows: vec![usd_row(*account, 100 + rng.below(5_000) as i64)],
                counter: Some(household.interest),
                position: None,
            });
        }
    }
    if day.date.day() == 15 {
        for (n, security) in household.securities.iter().enumerate() {
            let shares = 1 + rng.below(5) as i64;
            let price = 10_000 + i64::from(day.index) * 3 + 1_000 * n as i64;
            list.push(Activity {
                kind: Kind::Trade,
                rows: vec![
                    usd_row(household.brokerage, -shares * price),
                    (
                        security.quantity,
                        security.unit.native_code.clone(),
                        shares.to_string(),
                    ),
                ],
                counter: None,
                position: Some(n),
            });
        }
    }
    if day.date.day() == 5 || day.date.day() == 20 {
        let dollars = 100 * (1 + rng.below(5) as i64);
        list.push(Activity {
            kind: Kind::Exchange,
            rows: vec![
                usd_row(household.checking[0], -dollars * 100),
                (household.euro_cash, "EUR".to_owned(), decimal(dollars * 90)),
            ],
            counter: None,
            position: None,
        });
    }
    if rng.below(8) == 0 {
        list.push(Activity {
            kind: Kind::Spending,
            rows: vec![(
                household.euro_cash,
                "EUR".to_owned(),
                decimal(-(500 + rng.below(6_000) as i64)),
            )],
            counter: Some(household.euro_expense),
            position: None,
        });
    }
    list
}

async fn generate(out: &Path, sizes: &[usize]) -> Fallible<()> {
    std::fs::create_dir_all(out).map_err(fail("output directory"))?;
    let working = out.join("working.db");
    remove_store(&working);
    let started = Instant::now();
    let mut generator = Generator::create(&working).await?;
    let household = generator.household().await?;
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
    let mut day = Day::first()?;
    let mut original = 0u64;
    let mut pending: Vec<usize> = sizes.to_vec();
    pending.sort_unstable();
    let mut lap = Instant::now();
    let mut lap_commits = generator.commits;
    while !pending.is_empty() {
        let list = activities(day, &household, &mut rng);
        let mut rows = Vec::new();
        let mut names = Vec::new();
        for activity in &list {
            let mut mine = Vec::new();
            for (account, code, amount) in &activity.rows {
                original += 1;
                let name = format!("syn-{original}");
                rows.push((*account, units[code].clone(), name.clone(), amount.clone()));
                mine.push(name);
            }
            names.push(mine);
        }
        let bindings = generator.import(day, rows).await?;
        for (activity, names) in list.iter().zip(names) {
            let bound: Vec<&SourceFacetBindingV1> = names
                .iter()
                .map(|n| bindings.get(n).ok_or("binding"))
                .collect::<Result<_, _>>()?;
            match (activity.kind, bound.as_slice()) {
                (Kind::Spending | Kind::Income, [binding]) => {
                    let account = activity.rows[0].0;
                    let counter = activity.counter.ok_or("counter")?;
                    generator.adopt(binding, account, counter, day).await?;
                }
                (Kind::Trade, [cash, quantity]) => {
                    let position = activity.position.ok_or("position")?;
                    generator
                        .trade(&household, position, cash, quantity, day)
                        .await?;
                }
                (Kind::Exchange, [paid, received]) => {
                    generator.exchange(&household, paid, received, day).await?;
                }
                _ => return Err("activity shape".into()),
            }
            *generator.activities.entry(activity.kind).or_default() += 1;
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
            let target_path = out.join(format!("source-{size}.db"));
            remove_store(&target_path);
            generator = generator.snapshot(&target_path).await?;
            println!(
                "snapshot size={size} path={} through={} last_day={} commits={} records={} \
                 generate_s={:.1} activities={:?} kinds={:?}",
                target_path.display(),
                generator.state.through().0,
                day.text(),
                generator.commits,
                generator.records,
                started.elapsed().as_secs_f64(),
                generator.activities,
                generator.kinds
            );
            pending.remove(0);
        }
        day = day.next()?;
    }
    generator.store.close().await.map_err(fail("close"))?;
    remove_store(&working);
    Ok(())
}

/// The service never plans, authorizes or reads the clock during replay.
struct Unused;
fn unused() -> EngineError {
    EngineError::invalid()
}
impl CommandPlanner for Unused {
    fn prepare(
        &self,
        _: &CommandBodyV1,
        _: &DomainState,
        _: Option<&ImportEvidence>,
    ) -> Result<CommandPlan, EngineError> {
        Err(unused())
    }
    fn query(&self, _: &QueryV1, _: &DomainState) -> Result<QueryResponseV1, EngineError> {
        Err(unused())
    }
}
impl HostGrants for Unused {
    fn revoke_sessions(&self, _: DatasetId, _: InstanceId) {}
    fn authenticate(
        &self,
        _: &RequestContext,
        _: DatasetId,
        _: Option<&str>,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        Err(unused())
    }
    fn authorize_command(&self, _: &RequestContext, _: &CommandBodyV1) -> Result<(), EngineError> {
        Err(unused())
    }
    fn authorize_effects(
        &self,
        _: &RequestContext,
        _: &currents_protocol::PreviewV1,
    ) -> Result<(), EngineError> {
        Err(unused())
    }
    fn publish_challenge(&self, _: &ApprovalChallenge) -> Result<(), EngineError> {
        Err(unused())
    }
    fn verify_approval(
        &self,
        _: &RequestContext,
        _: &currents_protocol::AuthorizationEnvelope,
        _: &ApprovalChallenge,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        Err(unused())
    }
    fn authorize_result(&self, _: &RequestContext, _: ResultAccess<'_>) -> Result<(), EngineError> {
        Err(unused())
    }
    fn authorize_query(&self, _: &RequestContext, _: &QueryV1) -> Result<(), EngineError> {
        Err(unused())
    }
}
impl TrustedClock for Unused {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH
    }
}

fn destination_path(source: &Path) -> PathBuf {
    source.with_extension(format!("replay-{}.db", std::process::id()))
}

fn seconds(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64())
}

/// Open the source store alone, for sizes whose full replay takes too long.
async fn open(source: &Path) -> Fallible<()> {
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
    store.close().await.map_err(fail("close"))?;
    println!("open commits={} open_s={}", through.0, seconds(open));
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
        Arc::new(Unused),
        Arc::new(Unused),
        Arc::new(Unused),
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

/// Per-commit replay phases, each timed by tenth of the history so the
/// output shows which phase's cost per commit grows with history size.
const LOOP_PHASES: [&str; 4] = ["read", "apply", "rebuild", "audit"];

/// The work of `recover_into`, one phase at a time: per commit the history
/// read, domain replay, the accounting index and native rebuild into the
/// destination, and the recognition and identity audits, then the
/// destination audit and the closing source check. Retained relationship content is not
/// re-verified here; the generated history holds none.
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
    let mut state = DomainState::new(AccountingIndexV1::empty(empty.native_head));
    let total = usize::try_from(through.0).map_err(fail("count"))?;
    let mut hashes = EvidenceHashes::new();
    let mut trail = AuditTrail::verified(&state).map_err(fail("audit"))?;
    let mut spent = [[Duration::ZERO; 10]; LOOP_PHASES.len()];
    let mut stream = history
        .stream_prefix(through)
        .await
        .map_err(fail("stream"))?;
    let mut n = 0usize;
    loop {
        let tenth = (n * 10 / total.max(1)).min(9);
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
    for (name, tenths) in LOOP_PHASES.iter().zip(&spent) {
        line.push_str(&format!(" {name}_s={}", seconds(tenths.iter().sum())));
    }
    line.push_str(&format!(
        " destination_audit_s={} closing_s={}",
        seconds(destination_audit),
        seconds(closing_check)
    ));
    println!("{line}");
    // Mean milliseconds per commit in each tenth of the history.
    for (name, tenths) in LOOP_PHASES.iter().zip(&spent) {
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
            runtime.block_on(generate(&out, &sizes))
        }
        Some("open") => runtime.block_on(open(&source()?)),
        Some("replay") => runtime.block_on(replay(&source()?)),
        Some("phases") => runtime.block_on(phases(&source()?)),
        Some("read") => runtime.block_on(read(&source()?)),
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
            "usage: replay_benchmark generate|open|read|replay|phases|measure (see the file header)"
                .into(),
        ),
    }
}
