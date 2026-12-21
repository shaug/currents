//! Every routed command and position read plans from the service's audit
//! trail, except the cases `FULL_AUDIT` names. The test previews one command
//! of each routed kind and answers each position read under `Traced`, which
//! records each case that runs the full recognition audit instead.
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_domain::{
    audit_trail::AuditTrail, recognition::RecognitionEngine, reconciliation::ReconciliationEngine,
};
use currents_planning::calendar::CalendarEngine;
use currents_protocol::{
    AccountHistoryQueryV1, CatalogQueryV1, CommandBodyV1, DatasetQueryV1, ExplainQueryV1,
    HistoryQueryV1, ImportFormatsQueryV1, LotsQueryV1, OperationV1, PlanningQueryV1,
    PositionHistoryQueryV1, PositionQueryV1, ProposalOutputV1, ProposeOrganizationV1,
    QueryOutputV1, QueryV1, ReportQueryV1, ReviewQueryV1, RulesQueryV1, SuggestionQueryV1,
    UnadoptedQueryV1, UnrealizedQueryV1, ValuationQueryV1, decode,
};
// The lifecycle support names the service crate this way.
use currents_service::{
    self as service_api, CommandPlanner, DomainPlanner, ImportEvidence, ReadScope,
};
use currents_types::{
    accounting::AccountingIndex,
    associations::{
        AssociationRequestV1, AssociationRevisionV1, FacetAllocationModeV1,
        QuantifiedFacetAllocationV1,
    },
    errors::ErrorClass,
    evidence::{
        HoldingsProfile, HoldingsSecurity, ImportContext, ImportFormat, ImportRowIds,
        ObservationKind, ParserProfile, RelationshipKind, SourceIdentityV1,
    },
    ids::{AccountId, CommitSeq, DatasetId, Digest, Fraction, RecordId, Seconds},
    investments::SecuritySourceIdV1,
    ledger::{
        AccountClass, CorrectionChangeV1, CorrectionRequestV1, CorrectionV1, NormalSign,
        UnitDefinition, UnitKind,
    },
    organization::{
        LegValueRequestV1, LegValueV1, OrganizationChangeV1, OrganizationFieldV1,
        OrganizationKindV1, OrganizationRecordV1, OverrideActionV1, ProposedValueV1,
        RuleAdoptionRequestV1, RulesListingV1, ValueChangeV1,
    },
    planning::{
        CivilDateV1, CommitmentVersionV1, ForecastAssumptionV1, ForecastComparisonRequestV1,
        ForecastMonthsV1, ForecastRequestV1, PlanningAmountsV1, PlanningListingV1, ScenarioV1,
        StartingInclusionV1,
    },
    policy::{
        AgentReadsV1, FreshnessSourceV1, FreshnessThresholdV1, OwnershipV1, PolicyChangeV1,
        SetAgentAccessV1, SetDatasetPolicyV1,
    },
    queries::{
        AccountScope, HistoryFilterV1, HistoryListingV1, RefundDatingV1, ReportKindV1,
        ReportRequestV1, ReviewFilterV1,
    },
    recognition::{
        AccountOriginV1, ActivityAdoptionV1, ActivityRequestV1, CatalogRequestV1, ControlRoleV1,
        InternalAccountV1, PendingExpiryV1,
    },
    reconciliation::{
        ClaimQueryV1, ClaimsQueryV1, ConfirmReconciliationV1, DisputeReconciliationV1,
        ReconciliationClaimV1, ReconciliationKindV1, ReconciliationRequestV1,
    },
    records::{ReviewDisposition, RevisionV1},
    requests::ReviewDispositionV1,
    results::NativeHead,
    state::DomainState,
    time::{DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use std::{
    collections::BTreeSet,
    future::Future,
    pin::Pin,
    sync::{Arc, atomic::Ordering::SeqCst},
};

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "../../currents-domain/tests/support/security_transfers.rs"]
mod security_transfers;
#[path = "support/segments.rs"]
#[allow(dead_code)]
mod segments;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
#[path = "support/traced.rs"]
mod traced;
#[path = "../../currents-domain/tests/support/transfers.rs"]
#[allow(dead_code)]
mod transfer_fixtures;
use fixture::TermsMut;
use support_financial::*;
use traced::Traced;

/// The cases that run the full recognition audit, each with the open ticket
/// that removes it.
const FULL_AUDIT: &[(&str, &str)] = &[
    (
        "AssociateLegs@head/duplicate",
        "a duplicate merge audits every adoption; #322 removes it",
    ),
    (
        "ReplaceAccountingSegment@head",
        "a segment replacement audits every adoption to plan its drafts; it belongs with #322",
    ),
];

/// The operation and query kinds the domain planner refuses with
/// `UnsupportedVersion`.
const UNROUTED: &[&str] = &["AdoptInterpretation"];

/// Checking C, the fixture's account, with its expense, unresolved and
/// opening accounts beside it.
const C: u32 = 10;
/// Account B, which only a segment sample's opening posts to.
const B: u32 = 20;
/// The bank row that pays the loan, and the accounts the loan payment and
/// the manual observation name: house H, loan M, interest I, fees F and
/// unresolved payments U, each with its component and catalog revision the
/// next two IDs.
const PAID: u32 = 5000;
const H: u32 = 5100;
const M: u32 = 5110;
const I: u32 = 5120;
const F: u32 = 5130;
const U: u32 = 5140;
/// Unit EUR, and the EUR cash account E and the exchange-control accounts
/// XU and XE of the golden exchange, which pays from C. Its two rows are
/// the receipts `USD_ROW` and `EUR_ROW`.
const EUR: u32 = 7000;
const E: u32 = 7010;
const XU: u32 = 7020;
const XE: u32 = 7030;
const E_COMPONENT: u128 = 700;
const USD_ROW: u32 = 7100;
const EUR_ROW: u32 = 7200;
/// The golden security's unit, and the investment accounts: quantity Q and
/// Q2, carrying K and K2, quantity control QC, disposal clearing DC,
/// realized gain G and transfer clearing T. Positions P and P2 hold the
/// security on Q and Q2.
const SECA_UNIT: u32 = 6001;
const Q: u32 = 6100;
const K: u32 = 6110;
const QC: u32 = 6120;
const DC: u32 = 6130;
const G: u32 = 6160;
const Q2: u32 = 6180;
const K2: u32 = 6190;
const T: u32 = 6280;
const P2: u32 = 6210;
/// Position P, the golden trade's, and income account N, where the golden
/// reinvestment's dividend posts.
const P: u32 = 6200;
const N: u32 = 6170;
/// The receipts of the cash, quantity and transfer rows the golden trade
/// and lot transfer bind, and the base of the transfer family.
const CASH_ROWS: u32 = 8000;
const QUANTITY_ROWS: u32 = 8100;
const TRANSFER_ROWS: u32 = 7700;
const FAMILY: u32 = 7800;
/// The receipts of the golden reinvestment's cash rows and quantity row.
const REINVEST_CASH: u32 = 8300;
const REINVEST_QUANTITY: u32 = 8350;
/// The receipt of the SECA price the investment reads value P with.
const PRICE: u32 = 9300;
/// The CSV rows of -96 USD on C: two posted duplicates, one pending row and
/// one more row a sample adopts.
const ROWS: [(u32, &str); 4] = [
    (200, "2026-11-01"),
    (220, "2026-11-02"),
    (260, "2026-11-01"),
    (280, "2026-11-03"),
];

/// A service that plans under `Traced`, and the case keys of its samples.
struct World {
    _dir: tempfile::TempDir,
    f: support::Fixture,
    traced: Arc<Traced>,
    sampled: BTreeSet<String>,
    next: u128,
}

impl World {
    fn command(&mut self) -> u128 {
        self.next += 1;
        self.next
    }

    /// Commits `operation`, outside any sample.
    async fn commit(&mut self, operation: OperationV1) {
        let n = self.command();
        submit(&mut self.f, n, operation).await;
    }

    /// Publishes `evidence` through `PublishImport`.
    async fn import(&mut self, evidence: ImportEvidence) {
        let n = self.command();
        submit_import(&mut self.f, n, evidence).await;
    }

    /// Checks the plans that follow as the case `key`.
    fn start(&mut self, key: &str) {
        self.traced.sample(Some(key));
        self.sampled.insert(key.into());
    }

    fn stop(&self) {
        self.traced.sample(None);
    }

    /// Previews and commits `operation` as the case `key`.
    async fn sample_commit(&mut self, key: &str, operation: OperationV1) {
        self.start(key);
        self.commit(operation).await;
        self.stop();
    }

    /// Previews `operation` as the case `key` and commits nothing.
    async fn sample(&mut self, key: &str, operation: OperationV1) {
        let n = self.command();
        let mut body = self.f.body(n);
        body.expected_head = self.f.state().through();
        body.operation = operation;
        self.start(key);
        let preview = self.f.service.preview(self.f.ctx(), body).await;
        self.stop();
        preview.unwrap_or_else(|e| panic!("case {key}: {e:?}"));
    }

    /// Plans `operation` through the planner alone as the case `key`.
    fn plan(&mut self, key: &str, operation: OperationV1) {
        let state = self.f.state();
        self.plan_over(key, operation, state);
    }

    /// Plans `operation` over `state` through the planner alone as the case
    /// `key`.
    fn plan_over(&mut self, key: &str, operation: OperationV1, state: DomainState) {
        let n = self.command();
        let mut body = self.f.body(n);
        body.expected_head = state.through();
        body.operation = operation;
        let trail = AuditTrail::verified(&state).unwrap();
        self.start(key);
        let plan = self.traced.prepare(&body, &state, &trail, None, None);
        self.stop();
        plan.unwrap_or_else(|e| panic!("case {key}: {e:?}"));
    }

    /// Answers `query` as the case `key`.
    async fn query(&mut self, key: &str, query: QueryV1) {
        self.start(key);
        let response = self.f.service.query(self.f.ctx(), query).await;
        self.stop();
        response.unwrap_or_else(|e| panic!("case {key}: {e:?}"));
    }
}

/// The operation of the golden command `kind` in the contract fixtures.
fn golden(kind: &str) -> OperationV1 {
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/v1/specified-commands.json"
    ))
    .unwrap();
    let case = cases
        .into_iter()
        .find(|c| c["operation"]["kind"] == kind)
        .unwrap();
    decode::<CommandBodyV1>(&serde_json::to_vec(&case).unwrap())
        .unwrap()
        .operation
}

fn account(n: u32) -> AccountId {
    fixture::id(n)
}

// The two helpers below build their futures in their own frames and box
// them. Under the MSRV compiler the test's own frame holds a slot for each
// future it awaits, and it is already near the test thread's 2 MiB stack.

/// Previews SECA's golden revision, then imports a dividend on C that buys
/// one more share and previews the golden reinvestment, before the split.
fn security_samples(w: &mut World, seca: UnitDefinition) -> Pin<Box<dyn Future<Output = ()> + '_>> {
    Box::pin(async move {
        w.sample("ReviseSecurity@head", golden("ReviseSecurity"))
            .await;
        let cash = "original_id,amount,unit,effective,description\n\
            dividend,15.00,USD,2026-03-02,synthetic SECA dividend\n\
            reinvest,-15.00,USD,2026-03-02,synthetic reinvested dividend\n";
        w.import(rows(REINVEST_CASH, cash, currency(1, "USD")))
            .await;
        let quantity = "original_id,amount,unit,effective,description\n\
            reinvest,1,SCA,2026-03-02,synthetic reinvested dividend\n";
        w.import(rows(REINVEST_QUANTITY, quantity, seca)).await;
        w.sample("RecordReinvestment@head", golden("RecordReinvestment"))
            .await;
    })
}

/// Plans a dataset's setup over an empty dataset, the only state it plans
/// over, and previews a currency declared after setup.
fn setup_samples(w: &mut World) -> Pin<Box<dyn Future<Output = ()> + '_>> {
    Box::pin(async move {
        let native = NativeHead {
            checkpoint: Digest([0; 32]),
        };
        let empty = DomainState::new(AccountingIndex::empty(native));
        w.plan_over("DefineDataset@empty", golden("DefineDataset"), empty);
        w.sample("DeclareCurrency@head", golden("DeclareCurrency"))
            .await;
    })
}

/// Previews the owner's agent grant.
fn grant_sample(w: &mut World) -> Pin<Box<dyn Future<Output = ()> + '_>> {
    Box::pin(async move {
        let grant = SetAgentAccessV1 {
            prior_version: None,
            reads: AgentReadsV1::Off,
            proposals: true,
        };
        w.sample("SetAgentAccess@head", OperationV1::SetAgentAccess(grant))
            .await;
    })
}

/// Lists the unadopted rows, reads the dataset's setup and lists the saved
/// forecast runs, the staged import formats, the catalog entries, the
/// claims on C and the rule grants at the head.
fn setup_reads(w: &mut World) -> Pin<Box<dyn Future<Output = ()> + '_>> {
    Box::pin(async move {
        let unadopted = UnadoptedQueryV1 {
            basis: read_basis(w.f.state().through()),
            page_cursor: None,
        };
        w.query("QueryUnadopted@head", QueryV1::QueryUnadopted(unadopted))
            .await;
        let dataset = DatasetQueryV1 {
            basis: read_basis(w.f.state().through()),
        };
        w.query("QueryDataset@head", QueryV1::QueryDataset(dataset))
            .await;
        let planning = PlanningQueryV1 {
            basis: read_basis(w.f.state().through()),
            listing: PlanningListingV1::Runs,
            page_cursor: None,
        };
        w.query("QueryPlanning@head", QueryV1::QueryPlanning(planning))
            .await;
        let formats = ImportFormatsQueryV1 {
            basis: read_basis(w.f.state().through()),
        };
        w.query(
            "QueryImportFormats@head",
            QueryV1::QueryImportFormats(formats),
        )
        .await;
        let catalog = CatalogQueryV1 {
            basis: read_basis(w.f.state().through()),
            page_cursor: None,
        };
        w.query("QueryCatalog@head", QueryV1::QueryCatalog(catalog))
            .await;
        let claims = ClaimsQueryV1 {
            basis: read_basis(w.f.state().through()),
            accounts: vec![account(C)],
            page_cursor: None,
        };
        w.query("QueryClaims@head", QueryV1::QueryClaims(claims))
            .await;
        let rules = RulesQueryV1 {
            basis: read_basis(w.f.state().through()),
            listing: RulesListingV1::Grants,
            page_cursor: None,
        };
        w.query("QueryRules@head", QueryV1::QueryRules(rules)).await;
    })
}

/// Answers each investment read of Q and of P, once a SECA price values P.
fn investment_reads(w: &mut World) -> Pin<Box<dyn Future<Output = ()> + '_>> {
    Box::pin(async move {
        let OperationV1::DeclareSecurity(security) = golden("DeclareSecurity") else {
            panic!("a security")
        };
        w.import(price(PRICE, security.unit)).await;
        let priced = w.f.state().through();
        let on: CivilDateV1 = serde_json::from_value(serde_json::json!("2026-11-30")).unwrap();
        let valuation = ValuationQueryV1 {
            basis: read_basis(priced),
            accounts: vec![account(Q)],
            currency: fixture::id(1),
            on,
        };
        let position = fixture::id(P);
        for (key, query) in [
            ("QueryValuation", QueryV1::QueryValuation(valuation.clone())),
            ("QueryAllocation", QueryV1::QueryAllocation(valuation)),
            (
                "QueryAccountHistory",
                QueryV1::QueryAccountHistory(AccountHistoryQueryV1 {
                    basis: read_basis(priced),
                    accounts: vec![account(Q)],
                }),
            ),
            (
                "QueryPositionHistory",
                QueryV1::QueryPositionHistory(PositionHistoryQueryV1 {
                    basis: read_basis(priced),
                    position,
                }),
            ),
            (
                "QueryLots",
                QueryV1::QueryLots(LotsQueryV1 {
                    basis: read_basis(priced),
                    position,
                    on,
                }),
            ),
            (
                "QueryUnrealized",
                QueryV1::QueryUnrealized(UnrealizedQueryV1 {
                    basis: read_basis(priced),
                    position,
                    currency: fixture::id(1),
                    on,
                }),
            ),
        ] {
            w.query(&format!("{key}@head"), query).await;
        }
    })
}

/// The accounts the samples post to besides the fixture's: each account,
/// its unit, class and control role (`None` for an external account), and
/// the denominator of its owned share. The loan and exchange accounts come
/// first, then the investment accounts.
const ACCOUNTS: [(u32, u32, AccountClass, Option<ControlRoleV1>, i64); 17] = {
    use AccountClass::*;
    use ControlRoleV1::*;
    [
        (H, 1, Asset, None, 2),
        (M, 1, Liability, None, 1),
        (I, 1, Expense, Some(ExpenseFlow), 1),
        (F, 1, Expense, Some(ExpenseFlow), 1),
        (U, 1, Equity, Some(UnresolvedEquity), 1),
        (E, EUR, Asset, None, 1),
        (XU, 1, Equity, Some(ExchangeControl), 1),
        (XE, EUR, Equity, Some(ExchangeControl), 1),
        (Q, SECA_UNIT, Asset, None, 1),
        (Q2, SECA_UNIT, Asset, None, 1),
        (K, 1, Asset, Some(InvestmentCarrying), 1),
        (K2, 1, Asset, Some(InvestmentCarrying), 1),
        (QC, SECA_UNIT, Equity, Some(QuantityControl), 1),
        (DC, 1, Equity, Some(DisposalClearing), 1),
        (G, 1, Income, Some(RealizedGain), 1),
        (T, SECA_UNIT, Asset, Some(Clearing), 1),
        (N, 1, Income, Some(IncomeFlow), 1),
    ]
};

/// The catalog requests for `accounts`, each account's component and
/// catalog revision the next two IDs, except E's component `E_COMPONENT`.
fn declarations(
    accounts: &[(u32, u32, AccountClass, Option<ControlRoleV1>, i64)],
) -> Vec<OperationV1> {
    let declare = |&(n, unit, class, role, share): &(u32, u32, AccountClass, _, i64)| {
        let mut request: CatalogRequestV1 = fixture::catalog();
        request.revision_id = fixture::id(n + 2);
        request.catalog.component_id = match n {
            E => support::id(E_COMPONENT),
            _ => fixture::id(n + 1),
        };
        request.catalog.account_id = account(n);
        request.catalog.unit_id = fixture::id(unit);
        request.catalog.account_class = class;
        request.catalog.normal_sign = match class {
            AccountClass::Asset | AccountClass::Expense => NormalSign::Debit,
            _ => NormalSign::Credit,
        };
        request.catalog.display_name = format!("Synthetic account {n}");
        request.ownership = OwnershipV1 {
            account_id: account(n),
            share: Fraction::new(1, share).unwrap(),
        };
        request.origin = match role {
            None => AccountOriginV1::External,
            Some(role) => AccountOriginV1::Internal(InternalAccountV1 {
                role,
                created_at: fixture::date("2026-01-01"),
            }),
        };
        OperationV1::SetAccountCatalog(request)
    };
    accounts.iter().map(declare).collect()
}

/// Currency `code` as unit `n`, with exponent 2.
fn currency(n: u32, code: &str) -> UnitDefinition {
    UnitDefinition {
        id: fixture::id(n),
        exponent: 2,
        native_code: code.into(),
        kind: UnitKind::Currency,
    }
}

/// `csv` in `unit` as the import of receipt `receipt`, each row's
/// observation, product and facet the next three IDs.
fn rows(receipt: u32, csv: &str, unit: UnitDefinition) -> ImportEvidence {
    let rows = u32::try_from(csv.lines().count() - 1).unwrap();
    let input = BoundedEvidence::new(
        "synthetic.csv",
        csv.as_bytes().to_vec(),
        context(receipt, rows),
    );
    let profile = ParserProfile {
        format: ImportFormat::SyntheticCsv,
        parser_version: "1".into(),
        unit,
    };
    ImportEvidence::new(FileParser::parse(input.unwrap(), profile).unwrap()).unwrap()
}

/// The SECA price of 55.50 on basis 2 on 2026-11-21, as the import of
/// receipt `receipt`, whose snapshot record is the receipt plus 90.
fn price(receipt: u32, unit: UnitDefinition) -> ImportEvidence {
    let file = include_bytes!("../../../fixtures/investments/quantity/prices-2026-11-21.json");
    let profile = HoldingsProfile {
        parser_version: "1".into(),
        currency: currency(1, "USD"),
        securities: vec![HoldingsSecurity {
            identifier: SecuritySourceIdV1 {
                source: "synthetic-broker".into(),
                identifier: "SYN-0001".into(),
            },
            security: fixture::id(6000),
            unit,
        }],
        snapshot: fixture::id(receipt + 90),
    };
    let input = BoundedEvidence::new("prices.json", file.to_vec(), context(receipt, 1)).unwrap();
    ImportEvidence::new(FileParser::parse_holdings(input, profile).unwrap()).unwrap()
}

/// The import context of receipt `receipt` with `rows` rows, each row's
/// observation, product and facet the next three IDs.
fn context(receipt: u32, rows: u32) -> ImportContext {
    ImportContext {
        receipt_id: fixture::id(receipt),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-11T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-12T13:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..rows)
            .map(|i| ImportRowIds {
                observation: fixture::id(receipt + 1 + 3 * i),
                product: fixture::id(receipt + 2 + 3 * i),
                facet: fixture::id(receipt + 3 + 3 * i),
            })
            .collect(),
    }
}

/// The posted adoption of CSV row `n` on `day`, against the expense account.
fn posted(n: u32, day: &str) -> ActivityRequestV1 {
    let mut request = fixture::posted(csv_binding(n), n + 100, 30);
    request.legs[0].leg.effective = fixture::date(day);
    request.legs[0].leg.posting = fixture::date(day);
    let terms = request.terms_mut();
    terms.bookkeeping_date = fixture::date(day);
    for p in &mut terms.postings {
        p.effective = fixture::date(day);
        p.posting = fixture::date(day);
    }
    request
}

/// A duplicate association of the two posted rows that keeps the second.
fn duplicate(first: &ActivityRequestV1, second: &ActivityRequestV1) -> OperationV1 {
    let survivor = second.event.legs[0];
    let recognition = |r: &ActivityRequestV1| r.terms().unwrap().recognition_id;
    OperationV1::AssociateLegs(AssociationRequestV1 {
        revision: AssociationRevisionV1 {
            id: fixture::id(9500),
            revision: RevisionV1::first(fixture::id(9500)),
            kind: RelationshipKind::Duplicate,
            legs: vec![first.event.legs[0], survivor],
            allocations: [ROWS[0].0, ROWS[1].0]
                .into_iter()
                .map(|n| QuantifiedFacetAllocationV1 {
                    source: csv_binding(n),
                    leg: survivor,
                    allocated: fixture::amount(-96),
                    mode: FacetAllocationModeV1::Corroborating,
                })
                .collect(),
            captured_allocations: vec![],
            recognitions: vec![recognition(second)],
            residuals: vec![],
            superseded_adoptions: vec![first.adoption_id],
            survivor: Some(survivor),
            retired_recognitions: vec![recognition(first)],
            interpretation: fixture::interpretation(),
            governing_policy: first.governing_policy.clone(),
        },
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    })
}

/// The category the organization samples define.
const CATEGORY: u32 = 9800;

/// An owner change that defines `CATEGORY` and sets it on `posted`'s leg.
fn categorized(posted: &ActivityRequestV1) -> OperationV1 {
    let category = fixture::id(CATEGORY);
    OperationV1::SetOrganization(OrganizationChangeV1 {
        records: vec![OrganizationRecordV1 {
            id: category,
            revision: RevisionV1::first(category),
            kind: OrganizationKindV1::Category { parent: None },
            text: "Synthetic dining".into(),
        }],
        values: vec![LegValueRequestV1 {
            field: OrganizationFieldV1::Category,
            legs: vec![posted.event.legs[0]],
            change: ValueChangeV1::Set {
                value: LegValueV1::Definition(category),
                action: OverrideActionV1::Replace,
            },
            adopts: None,
        }],
    })
}

/// A first commitment of the golden kind on C, in the dataset's zone, that
/// expects 100 USD out each month.
fn commitment() -> OperationV1 {
    let OperationV1::SetCommitment(mut c) = golden("SetCommitment") else {
        panic!("a commitment")
    };
    let (zone, tzif) = jiff_tzdb::get("America/New_York").unwrap();
    let calendar = CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif).unwrap();
    *c.calendar_data = calendar.calendar_data();
    c.id = fixture::id(9700);
    c.revision = RevisionV1::first(c.id);
    c.legs[0].id = fixture::id(9701);
    c.legs[0].account_id = account(C);
    c.amounts = PlanningAmountsV1::Nominal(fixture::dollars(-100));
    c.legs[0].amounts = c.amounts.clone();
    c.provenance.evidence = vec![];
    OperationV1::SetCommitment(c)
}

/// The golden match of the pending -96 USD to the commitment's first
/// planned leg.
fn occurrence_match(pending: &ActivityRequestV1) -> OperationV1 {
    let OperationV1::SetOccurrenceMatch(mut m) = golden("SetOccurrenceMatch") else {
        panic!("a match")
    };
    m.id = fixture::id(9730);
    m.occurrence.commitment_id = fixture::id(9700);
    m.planned_leg = fixture::id(9701);
    m.economic_leg = pending.legs[0].leg.id;
    m.amount = fixture::amount(-96);
    m.inclusion = StartingInclusionV1::Unknown;
    OperationV1::SetOccurrenceMatch(m)
}

/// A first forecast assumption on C, with the golden commitment's amounts
/// and provenance.
fn assumption() -> OperationV1 {
    let OperationV1::SetCommitment(c) = commitment() else {
        panic!("a commitment")
    };
    let id = fixture::id(9710);
    OperationV1::SetForecastAssumption(ForecastAssumptionV1 {
        id,
        revision: RevisionV1::first(id),
        account: account(C),
        category: None,
        dates: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        exclusions: vec![],
        amounts: c.amounts,
        provenance: c.provenance,
    })
}

/// A first scenario at `through` that names no commitment or assumption.
fn scenario(through: CommitSeq) -> OperationV1 {
    let id = fixture::id(9720);
    OperationV1::SetScenario(ScenarioV1 {
        id,
        revision: RevisionV1::first(id),
        basis: read_basis(through),
        commitments: vec![],
        assumptions: vec![],
    })
}

/// The basis through `through`, on 15 November 2026.
fn read_basis(through: CommitSeq) -> ReadBasis {
    serde_json::from_value(serde_json::json!({
        "dataset_id": support::id::<DatasetId>(1000),
        "through_commit": through,
        "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"},
        "evaluation_instant": "2026-11-15T12:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

/// A `kind` claim request at `w`'s head naming `evidence`: on C over
/// November by effective date for an Activity claim, and over no accounts or
/// interval for a Relationship claim.
fn claim(
    w: &World,
    kind: ReconciliationKindV1,
    evidence: Vec<RecordId>,
) -> ReconciliationRequestV1 {
    let activity = kind == ReconciliationKindV1::Activity;
    let day = |day: &str| match fixture::date(day) {
        TemporalValue::Date { civil, .. } if activity => Some(civil),
        _ => None,
    };
    ReconciliationRequestV1 {
        kind,
        scope: AccountScope {
            accounts: if activity { vec![account(C)] } else { vec![] },
            components: vec![],
        },
        cutoffs: DateScope {
            start: day("2026-11-01"),
            end: day("2026-11-30"),
            basis: DateBasis::Effective,
        },
        evidence,
        exclusions: vec![],
        basis: read_basis(w.f.state().through()),
    }
}

/// Previews and commits the claim `request` evaluates as the case `key`,
/// and returns it.
async fn record(
    w: &mut World,
    key: &str,
    request: ReconciliationRequestV1,
) -> ReconciliationClaimV1 {
    let claim = ReconciliationEngine::evaluate(&w.f.state(), &request).unwrap();
    w.sample_commit(key, OperationV1::EvaluateReconciliation(request))
        .await;
    claim
}

/// A first revision of the bootstrap policy that sets a freshness threshold
/// for the CSV connection at `head`.
fn freshness(head: CommitSeq) -> OperationV1 {
    OperationV1::SetDatasetPolicy(SetDatasetPolicyV1 {
        policy_id: fixture::id(104),
        prior_version: None,
        effective_scope: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        ownership_perimeter: None,
        source_priority: None,
        freshness_thresholds: Some(PolicyChangeV1 {
            value: SourceValue::Known(vec![FreshnessThresholdV1 {
                source: FreshnessSourceV1::Connection(fixture::id(102)),
                seconds: Seconds(604_800),
            }]),
            basis: read_basis(head),
        }),
        reporting_currency: None,
    })
}

/// Checks that `state` holds a posted adoption and a pending adoption
/// nothing consumed, so a full audit has adoptions to fail on.
fn holds_adoptions(state: &DomainState) {
    let posted = state
        .records()
        .of::<ActivityAdoptionV1>()
        .any(|a| a.recognition().is_some());
    assert!(posted, "a posted adoption at {:?}", state.through());
    let pending = RecognitionEngine::pending(state).unwrap();
    assert!(
        !pending.is_empty(),
        "a pending adoption at {:?}",
        state.through()
    );
}

/// The service, from a genesis that retains the loan's bank row, declares
/// EUR and the New York calendar, with the fixture's accounts declared, the
/// CSV rows but the last imported, the first two adopted as posted and the
/// third as pending.
async fn world() -> (World, Vec<ActivityRequestV1>, ActivityRequestV1) {
    let dir = tempfile::tempdir().unwrap();
    let traced = Arc::new(Traced::default());
    let (mut f, _) = bootstrap_genesis_in(
        &dir.path().join("fallbacks.db"),
        &[
            RetainedEvidence {
                n: PAID,
                value: -1000,
                day: "2026-11-15",
                kind: ObservationKind::Movement,
                text: "synthetic loan payment from checking",
            },
            // B's opening and the evidence that replaces it.
            RetainedEvidence {
                n: 2900,
                value: 3300,
                day: "2026-10-15",
                kind: ObservationKind::Balance,
                text: "synthetic balance of savings",
            },
            RetainedEvidence {
                n: 3000,
                value: 3400,
                day: "2026-10-10",
                kind: ObservationKind::Balance,
                text: "synthetic earlier balance of savings",
            },
            RetainedEvidence {
                n: 3100,
                value: -100,
                day: "2026-10-12",
                kind: ObservationKind::Movement,
                text: "synthetic earlier movement on savings",
            },
        ],
        |_, _, _| {},
        traced.clone(),
        &[currency(EUR, "EUR")],
        Some("America/New_York"),
    )
    .await;
    // Queries may name any component.
    f.host.every_record.store(true, SeqCst);
    declare_template(&mut f, &fixture::monetary_state()).await;
    for (n, day) in &ROWS[..3] {
        publish_csv(&mut f, *n, "1", day).await;
    }
    let mut w = World {
        _dir: dir,
        f,
        traced,
        sampled: BTreeSet::new(),
        next: 60_000,
    };
    let duplicates = vec![posted(ROWS[0].0, ROWS[0].1), posted(ROWS[1].0, ROWS[1].1)];
    for request in &duplicates {
        w.commit(OperationV1::AdoptActivity(request.clone())).await;
    }
    let pending = fixture::pending(csv_binding(ROWS[2].0), ROWS[2].0 + 100);
    w.commit(OperationV1::AdoptActivity(pending.clone())).await;
    (w, duplicates, pending)
}

#[tokio::test]
async fn only_named_cases_run_the_full_audit() {
    let (mut w, duplicates, pending) = world().await;
    holds_adoptions(&w.f.state());

    // Imports, catalogs and the commands that read the pending adoption.
    w.start("PublishImport@head");
    publish_csv(&mut w.f, ROWS[3].0, "1", ROWS[3].1).await;
    w.stop();
    let mut catalogs = declarations(&ACCOUNTS[..8]).into_iter();
    let first = catalogs.next().unwrap();
    w.sample_commit("SetAccountCatalog@head", first).await;
    for declaration in catalogs {
        w.commit(declaration).await;
    }
    let adopt = fixture::pending(csv_binding(ROWS[3].0), ROWS[3].0 + 100);
    w.sample("AdoptActivity@head", OperationV1::AdoptActivity(adopt))
        .await;
    let expiry = PendingExpiryV1 {
        id: fixture::id(9600),
        pending_adoption: pending.adoption_id,
        interpretation: fixture::interpretation(),
        governing_policy: pending.governing_policy.clone(),
    };
    w.sample("ExpirePending@head", OperationV1::ExpirePending(expiry))
        .await;

    // The loan payment, the manual observation and the exchange.
    w.sample("RecordManualPosition@head", golden("RecordManualPosition"))
        .await;
    w.sample("RecordLoanPayment@head", golden("RecordLoanPayment"))
        .await;
    for (receipt, row, unit) in [
        (
            USD_ROW,
            "exchange,-100.00,USD,2026-11-10,synthetic USD paid",
            1,
        ),
        (
            EUR_ROW,
            "exchange,90.00,EUR,2026-11-10,synthetic EUR received",
            EUR,
        ),
    ] {
        let csv = format!("original_id,amount,unit,effective,description\n{row}\n");
        let code = if unit == 1 { "USD" } else { "EUR" };
        w.import(rows(receipt, &csv, currency(unit, code))).await;
    }
    w.sample("RecordFxExchange@head", golden("RecordFxExchange"))
        .await;

    // The investment commands, each committed so the next has what it reads:
    // a security and two positions, a buy, one share's transfer to P2, a
    // split with cash in lieu and that cash's basis. The split's correction
    // is only previewed, so no correction revision ever reaches the history.
    let OperationV1::DeclareSecurity(security) = golden("DeclareSecurity") else {
        panic!("a security")
    };
    w.sample_commit(
        "DeclareSecurity@head",
        OperationV1::DeclareSecurity(security.clone()),
    )
    .await;
    for declaration in declarations(&ACCOUNTS[8..]) {
        w.commit(declaration).await;
    }
    let OperationV1::DeclarePosition(mut position) = golden("DeclarePosition") else {
        panic!("a position")
    };
    w.sample_commit(
        "DeclarePosition@head",
        OperationV1::DeclarePosition(position.clone()),
    )
    .await;
    position.id = fixture::id(P2);
    position.quantity_account = account(Q2);
    position.carrying_account = account(K2);
    w.commit(OperationV1::DeclarePosition(position)).await;
    let cash = "original_id,amount,unit,effective,description\n\
        buy,-45.00,USD,2026-02-02,synthetic buy of 3 SECA\n\
        cash-in-lieu,6.00,USD,2026-04-01,synthetic cash in lieu of 0.5 SECA\n";
    w.import(rows(CASH_ROWS, cash, currency(1, "USD"))).await;
    let quantity = "original_id,amount,unit,effective,description\n\
        buy,3,SCA,2026-02-02,synthetic buy of 3 SECA\n";
    w.import(rows(QUANTITY_ROWS, quantity, security.unit.clone()))
        .await;
    w.sample_commit("RecordTrade@head", golden("RecordTrade"))
        .await;
    security_samples(&mut w, security.unit).await;
    let transfer = security_transfers::movement_rows(&[
        ("send-x", "2026-03-02", "-1", "SCA"),
        ("receipt-y", "2026-03-03", "1", "SCA"),
    ]);
    publish_relationship_rows(&mut w.f, TRANSFER_ROWS, transfer.clone()).await;
    let family = security_transfers::security_family(
        fixture::id(TRANSFER_ROWS + 1),
        &transfer,
        FAMILY,
        &[(Q, 0, SECA_UNIT, T), (Q2, 1, SECA_UNIT, T)],
    );
    let transfer_revision = family.revision.id;
    w.sample_commit(
        "AssociateLegs@head/transfer",
        OperationV1::AssociateLegs(family),
    )
    .await;
    for kind in [
        "TransferLots",
        "RecordCorporateAction",
        "AdoptDisposalBasis",
    ] {
        w.sample_commit(&format!("{kind}@head"), golden(kind)).await;
    }
    w.sample("CorrectSplit@head", golden("CorrectSplit")).await;

    // A partial Activity claim on C, which the owner disputes, and the
    // settled transfer's Relationship claim, which the owner confirms.
    let activity = claim(&w, ReconciliationKindV1::Activity, vec![]);
    let partial = record(&mut w, "EvaluateReconciliation@head", activity).await;
    let dispute = DisputeReconciliationV1 {
        claim: partial.id,
        digest: partial.dependency_digest,
        reason: "synthetic statement omits a refund".into(),
    };
    w.sample(
        "DisputeReconciliation@head",
        OperationV1::DisputeReconciliation(dispute),
    )
    .await;
    let relationship = claim(
        &w,
        ReconciliationKindV1::Relationship,
        vec![transfer_revision.into()],
    );
    let settled = record(
        &mut w,
        "EvaluateReconciliation@head/relationship",
        relationship,
    )
    .await;
    let confirm = ConfirmReconciliationV1 {
        claim: settled.id,
        digest: settled.dependency_digest,
    };
    w.sample(
        "ConfirmReconciliation@head",
        OperationV1::ConfirmReconciliation(confirm),
    )
    .await;

    // The duplicate merge, a commitment, a match, a policy revision, a
    // forecast assumption and a scenario.
    let [first, second] = duplicates.as_slice() else {
        panic!("two duplicates")
    };
    w.sample("AssociateLegs@head/duplicate", duplicate(first, second))
        .await;
    w.sample_commit("SetCommitment@head", commitment()).await;
    w.sample("SetOccurrenceMatch@head", occurrence_match(&pending))
        .await;

    // A category the owner sets on the first posted leg, the golden rule on
    // C, which sets it too, and the rule's grant.
    w.sample_commit("SetOrganization@head", categorized(&duplicates[0]))
        .await;
    let OperationV1::SetRule(mut rule) = golden("SetRule") else {
        panic!("a rule")
    };
    rule.adopted_value = fixture::id(CATEGORY);
    let rule_id = rule.id;
    w.sample_commit("SetRule@head", OperationV1::SetRule(rule))
        .await;
    w.sample("SetRuleGrant@head", golden("SetRuleGrant")).await;
    // An agent's proposal of the category for the second posted leg.
    let leg = duplicates[1].event.legs[0];
    let value = ProposedValueV1 {
        leg,
        field: OrganizationFieldV1::Category,
        value: fixture::id(CATEGORY),
    };
    let proposal = ProposeOrganizationV1 {
        legs: vec![leg],
        inputs: vec![],
        context: vec![],
        model: "synthetic-classifier".into(),
        model_version: "1".into(),
        outputs: vec![ProposalOutputV1::Value(value)],
        confidence: 9_000,
        note: "synthetic dining".into(),
    };
    w.sample(
        "ProposeOrganization@head",
        OperationV1::ProposeOrganization(proposal),
    )
    .await;
    // Only the service sends a rule adoption, so the sample plans the rule
    // on the second posted leg through the planner.
    let adoption = OperationV1::AdoptRuleValues(RuleAdoptionRequestV1 {
        rule: rule_id,
        legs: vec![duplicates[1].event.legs[0]],
    });
    w.plan("AdoptRuleValues@head", adoption);
    setup_samples(&mut w).await;

    // An identity correction of the second duplicate's recognition, and an
    // opening of savings account B with a replacement that backfills one
    // movement.
    let state = w.f.state();
    let original = duplicates[1].terms().unwrap().recognition_id;
    let mut replacement = state.records().find(original).unwrap().clone();
    replacement.id = fixture::id(9900);
    for (posting, n) in replacement.postings.iter_mut().zip(9901..) {
        posting.id = fixture::id(n);
    }
    let correction = CorrectionRequestV1 {
        revision: fixture::id(9910),
        correction: CorrectionV1 {
            active_recognition: original,
            replacement: vec![replacement],
            remapping: vec![],
            reason: "synthetic identity correction".into(),
        },
        change: CorrectionChangeV1::Identity,
    };
    w.sample(
        "CorrectRecognition@head",
        OperationV1::CorrectRecognition(correction),
    )
    .await;
    let opening =
        segments::opening_draft(segments::retained(2900, 3300), 2950, B, 707, "2026-10-15");
    let [savings] = declarations(&[(B, 1, AccountClass::Asset, None, 1)])
        .try_into()
        .unwrap();
    w.commit(savings).await;
    w.commit(OperationV1::AdoptActivity(opening)).await;
    let replacement = segments::replacement_request(
        B,
        3000,
        (3400, "2026-10-10"),
        (-100, "2026-10-12", "2026-10-12"),
    );
    w.sample(
        "ReplaceAccountingSegment@head",
        OperationV1::ReplaceAccountingSegment(replacement),
    )
    .await;
    // A flag on the first posted leg.
    let flag = ReviewDispositionV1 {
        targets: vec![duplicates[0].legs[0].leg.id.into()],
        disposition: ReviewDisposition::Flagged,
        reason: "synthetic flag".into(),
    };
    w.sample_commit(
        "SetReviewDisposition@head",
        OperationV1::SetReviewDisposition(flag),
    )
    .await;
    let head = w.f.state().through();
    w.sample("SetDatasetPolicy@head", freshness(head)).await;
    grant_sample(&mut w).await;
    w.sample("SetForecastAssumption@head", assumption()).await;
    w.sample("SetScenario@head", scenario(head)).await;

    // Position and claim reads at the head and one commit before it. No correction
    // revision lies between them, so the earlier read has a trail too.
    let state = w.f.state();
    let earlier = CommitSeq(head.0 - 1);
    holds_adoptions(&state);
    holds_adoptions(&state.at(earlier).unwrap());
    let component = fixture::id(C + 1);
    for (basis, through) in [("head", head), ("earlier", earlier)] {
        let position = QueryV1::QueryPosition(PositionQueryV1 {
            basis: read_basis(through),
            scope: AccountScope {
                accounts: vec![],
                components: vec![component],
            },
        });
        w.query(&format!("QueryPosition@{basis}"), position).await;
        let explain = QueryV1::Explain(ExplainQueryV1 {
            basis: read_basis(through),
            component,
        });
        w.query(&format!("Explain@{basis}"), explain).await;
        let claim = QueryV1::QueryClaim(ClaimQueryV1 {
            basis: read_basis(through),
            claim: partial.id,
        });
        w.query(&format!("QueryClaim@{basis}"), claim).await;
    }
    let review = QueryV1::QueryReview(ReviewQueryV1 {
        basis: read_basis(head),
        filter: ReviewFilterV1 {
            targets: vec![],
            dispositions: vec![],
            new_counterparty: false,
            min_amount: None,
            suspected_duplicate: false,
            page_cursor: None,
        },
    });
    w.query("QueryReview@head", review).await;
    let legs = HistoryFilterV1 {
        listing: HistoryListingV1::Legs,
        accounts: vec![],
        components: vec![],
        parties: vec![],
        categories: vec![],
        tags: vec![],
        dates: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        page_cursor: None,
    };
    // The ownership effects listing reads the position of every component.
    let effects = HistoryFilterV1 {
        listing: HistoryListingV1::OwnershipEffects,
        dates: read_basis(head).effective_scope,
        ..legs.clone()
    };
    for (key, filter) in [("head", legs), ("effects", effects)] {
        let history = QueryV1::QueryHistory(HistoryQueryV1 {
            basis: read_basis(head),
            filter,
        });
        w.query(&format!("QueryHistory@{key}"), history).await;
    }
    let report = QueryV1::QueryReport(ReportQueryV1 {
        basis: read_basis(head),
        request: ReportRequestV1 {
            kind: ReportKindV1::CashFlowByAccount,
            accounts: vec![],
            dates: serde_json::from_value(serde_json::json!(
                {"start": "2026-11-01", "end": "2026-11-30", "basis": "Effective"}
            ))
            .unwrap(),
            refunds: RefundDatingV1::ActualDate,
            page_cursor: None,
        },
    });
    w.query("QueryReport@head", report).await;
    // A suggestion query names its account.
    w.f.host.every_account.store(true, SeqCst);
    let suggestions = QueryV1::QuerySuggestions(SuggestionQueryV1 {
        basis: read_basis(head),
        account: account(C),
    });
    w.query("QuerySuggestions@head", suggestions).await;
    investment_reads(&mut w).await;

    // A forecast of the commitment, through a scenario that names it.
    let OperationV1::SetScenario(mut named) = scenario(head) else {
        panic!("a scenario")
    };
    named.commitments = vec![fixture::id(9700)];
    w.commit(OperationV1::SetScenario(named.clone())).await;
    let forecast = ForecastRequestV1 {
        basis: read_basis(w.f.state().through()),
        start: serde_json::from_value(serde_json::json!("2026-11-15")).unwrap(),
        months: ForecastMonthsV1::One,
        commitment_versions: vec![CommitmentVersionV1 {
            identity: fixture::id(9700),
            version: 1,
        }],
        assumption_versions: vec![],
        scenario: named.id,
    };
    let query = QueryV1::RunForecast(forecast);
    w.query("RunForecast@head", query.clone()).await;
    // Saving the run it answers checks the run at its basis.
    let response = w.f.service.query(w.f.ctx(), query).await.unwrap();
    let QueryOutputV1::Forecast(run) = response.output else {
        panic!("a forecast")
    };
    w.sample("SaveForecast@head", OperationV1::SaveForecast(run.clone()))
        .await;
    // Comparing the saved run runs its request again.
    w.commit(OperationV1::SaveForecast(run.clone())).await;
    let compare = ForecastComparisonRequestV1 {
        basis: read_basis(w.f.state().through()),
        run: run.id,
    };
    w.query("CompareForecast@head", QueryV1::CompareForecast(compare))
        .await;
    setup_reads(&mut w).await;

    // Every fixture kind has a sample or is refused as unrouted.
    let trail = AuditTrail::verified(&state).unwrap();
    let sampled: BTreeSet<&str> = w
        .sampled
        .iter()
        .filter_map(|key| key.split('@').next())
        .collect();
    let fixtures = |text: &str| serde_json::from_str::<Vec<serde_json::Value>>(text).unwrap();
    let commands = fixtures(include_str!(
        "../../../fixtures/contracts/v1/operations.json"
    ));
    let queries = fixtures(include_str!("../../../fixtures/contracts/v1/queries.json"));
    let fixture_kinds = commands
        .iter()
        .map(|c| (&c["operation"]["kind"], c))
        .chain(queries.iter().map(|q| (&q["kind"], q)));
    for (kind, value) in fixture_kinds {
        let kind = kind.as_str().unwrap();
        let unrouted = UNROUTED.contains(&kind);
        assert!(
            sampled.contains(kind) != unrouted,
            "{kind} needs exactly one of a sample or an UNROUTED entry"
        );
        if unrouted {
            let bytes = serde_json::to_vec(value).unwrap();
            let refused = match decode::<CommandBodyV1>(&bytes) {
                Ok(body) => DomainPlanner
                    .prepare(&body, &state, &trail, None, None)
                    .err(),
                Err(_) => {
                    let query = decode::<QueryV1>(&bytes).unwrap();
                    DomainPlanner
                        .query(&query, &ReadScope::Every, &state, &trail)
                        .err()
                }
            };
            let class = refused.map(|e| e.class);
            assert_eq!(class, Some(ErrorClass::UnsupportedVersion), "{kind}");
        }
    }

    // The cases that ran the full audit are exactly the named ones.
    let named: BTreeSet<String> = FULL_AUDIT.iter().map(|(key, _)| key.to_string()).collect();
    let recorded = w.traced.recorded();
    let unnamed: Vec<_> = recorded.difference(&named).collect();
    let cleared: Vec<_> = named.difference(&recorded).collect();
    assert!(
        unnamed.is_empty() && cleared.is_empty(),
        "cases that run the full audit with no FULL_AUDIT entry: {unnamed:?}; \
         FULL_AUDIT entries whose case no longer does: {cleared:?}"
    );
    for (key, reason) in FULL_AUDIT {
        assert!(reason.contains('#'), "{key} names no ticket");
    }
}
