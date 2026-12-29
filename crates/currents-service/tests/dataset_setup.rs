//! CUR-038: the owner sets up a new dataset with `DefineDataset` and adds a
//! currency later with `DeclareCurrency`, and a client reads the setup back
//! and lists the imported rows that no record cites yet, and withdraws an
//! adoption so its row is unadopted again. Each setup test starts from an empty
//! dataset, which holds only its schema as an owner-created one does, and
//! runs its commands through the service and the domain planner. All data is
//! synthetic.
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_domain::{audit_trail::AuditTrail, paging::PAGE_ITEMS};
use currents_planning::calendar::CalendarEngine;
use currents_protocol::{
    CommandBodyV1, DatasetQueryV1, HistoryQueryV1, OperationV1, PositionQueryV1, PreviewV1,
    QueryOutputV1, QueryV1, UnadoptedQueryV1, canonical_bytes, decode,
};
// The lifecycle support names the service crate this way.
use currents_service::{
    self as service_api, CommandPlanner, DomainPlanner, ImportEvidence, ReadScope,
};
use currents_types::{
    amount::Amount,
    errors::{EngineError, ErrorClass},
    evidence::{
        AddressedParseProductV1, ImportContext, ImportFormat, ImportReceiptV1, ImportRowIds,
        ObservationKind, ObservationVersionV1, ParserProfile, SourceIdentityV1,
    },
    ids::{
        CommandId, CommitSeq, CommitmentId, DatasetPolicyId, DatePolicyId, Fraction, LegId,
        ObservationId, RecognitionId, UnitId,
    },
    ledger::{
        CorrectionChangeV1, CorrectionRequestV1, CorrectionV1, DecisionKind, RecognitionV1,
        UnitDefinition, UnitKind,
    },
    manual::ManualPositionV1,
    planning::{CommitmentV1, ForecastCalendarDataV1},
    policy::{
        DatasetDefinitionV1, DatasetPolicyRevisionV1, DatasetV1, DatePolicyReferenceV1,
        DeclareCurrencyV1, DefineDatasetV1, PolicyChangeV1, PolicyReferenceV1, SetDatasetPolicyV1,
    },
    queries::{
        AccountScope, AggregateV1, DirectoryRequestV1, HistoryFilterV1, HistoryListingV1,
        PositionResponseV1, UnadoptedPageV1, UnadoptedRowV1,
    },
    recognition::{CatalogRequestV1, SourceFacetBindingV1},
    records::RevisionV1,
    results::CommandState,
    time::{DateBasis, DateScope, ReadBasis, SourceValue},
};
use std::collections::BTreeSet;
use std::sync::{Arc, atomic::Ordering::SeqCst};

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use refusal::refuses;
use support_financial::*;

/// The currencies' units, the setup's unit catalog, dataset policy and date
/// conversion policy, which the recognition fixture's requests name, and
/// GBP's own catalog.
const USD: u32 = 1;
const EUR: u32 = 7000;
const GBP: u32 = 7310;
const CATALOG: u32 = 101;
const POLICY: u32 = 104;
const DATE_POLICY: u32 = 103;
const GBP_CATALOG: u32 = 7300;
/// The fixture's USD checking and expense accounts, and an account in EUR
/// and in GBP.
const CHECKING: u32 = 10;
const EXPENSE: u32 = 30;
const EUR_ACCOUNT: u32 = 7010;
const GBP_ACCOUNT: u32 = 7320;
/// The owner's manual observation of checking, and the CSV row the import
/// publishes into checking.
const OBSERVED: u32 = 5200;
const ROW: u32 = 200;
/// A commitment on checking, and its leg.
const BILL: u32 = 7400;

fn currency(n: u32, code: &str) -> UnitDefinition {
    UnitDefinition {
        id: fixture::id::<UnitId>(n),
        exponent: 2,
        native_code: code.into(),
        kind: UnitKind::Currency,
    }
}

/// A dataset in Los Angeles that reports in USD and uses USD and EUR.
fn setup() -> DefineDatasetV1 {
    DefineDatasetV1 {
        household_timezone: "America/Los_Angeles".into(),
        reporting_currency: fixture::id(USD),
        unit_catalog: fixture::id(CATALOG),
        currencies: vec![currency(USD, "USD"), currency(EUR, "EUR")],
        dataset_policy: fixture::id(POLICY),
        date_conversion_policy: fixture::id(DATE_POLICY),
    }
}

fn gbp() -> DeclareCurrencyV1 {
    DeclareCurrencyV1 {
        unit_catalog: fixture::id(GBP_CATALOG),
        unit: currency(GBP, "GBP"),
    }
}

/// External asset account `n` in `unit`, with component `n + 1` and
/// revision `n + 2`.
fn account(n: u32, unit: u32) -> OperationV1 {
    let mut request: CatalogRequestV1 = fixture::catalog();
    request.revision_id = fixture::id(n + 2);
    request.catalog.component_id = fixture::id(n + 1);
    request.catalog.account_id = fixture::id(n);
    request.catalog.unit_id = fixture::id(unit);
    request.catalog.display_name = format!("Synthetic account {n}");
    request.ownership.account_id = request.catalog.account_id;
    OperationV1::SetAccountCatalog(request)
}

/// A service over an empty dataset whose host grants every query.
async fn empty() -> support::Fixture {
    let f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    f
}

/// Command `n` with `operation` at the service's head.
fn body(f: &support::Fixture, n: u128, operation: OperationV1) -> CommandBodyV1 {
    let mut body = f.body(n);
    body.expected_head = f.state().through();
    body.operation = operation;
    body
}

async fn preview(
    f: &support::Fixture,
    n: u128,
    operation: OperationV1,
) -> Result<PreviewV1, EngineError> {
    f.service.preview(f.ctx(), body(f, n, operation)).await
}

/// The plan of command `n` from the domain planner alone, for a request
/// that cannot be encoded and so never reaches the service.
fn plan(f: &support::Fixture, n: u128, operation: OperationV1) -> Result<(), EngineError> {
    let state = f.state();
    let trail = AuditTrail::verified(&state).unwrap();
    let body = body(f, n, operation);
    DomainPlanner
        .prepare(&body, &state, &trail, None, None)
        .map(|_| ())
}

/// The submit of `operation` as command `n` with no approval.
async fn unapproved(
    f: &support::Fixture,
    n: u128,
    operation: OperationV1,
) -> Result<(), EngineError> {
    let body = body(f, n, operation);
    f.service.preview(f.ctx(), body.clone()).await.unwrap();
    f.service
        .submit(f.ctx(), body, f.auth(None))
        .await
        .map(|_| ())
}

/// The basis at commit `through` that reads through November 15, as a
/// position and a policy change read through a day.
fn dated(f: &support::Fixture, through: CommitSeq) -> ReadBasis {
    let mut basis = serde_json::to_value(f.basis(through)).unwrap();
    basis["effective_scope"]["end"] = "2026-11-15".into();
    serde_json::from_value(basis).unwrap()
}

/// The household position of checking and the EUR account at the head.
async fn household(f: &support::Fixture) -> Vec<u8> {
    let basis = dated(f, f.state().through());
    let query = QueryV1::QueryPosition(PositionQueryV1 {
        basis,
        scope: AccountScope {
            accounts: vec![fixture::id(CHECKING), fixture::id(EUR_ACCOUNT)],
            components: vec![],
        },
    });
    let response = f.service.query(f.ctx(), query).await.unwrap();
    let QueryOutputV1::Position(position) = &response.output else {
        panic!("a position")
    };
    let unit = match &position.aggregate {
        AggregateV1::Exact(total) => total.unit_id(),
        AggregateV1::KnownSubtotal { known, .. } => known.unit_id(),
        AggregateV1::Range { low, .. } => low.unit_id(),
        AggregateV1::Indeterminate { .. } => panic!("{:?}", position.aggregate),
    };
    assert_eq!(unit, fixture::id::<UnitId>(USD));
    canonical_bytes(&response).unwrap()
}

async fn directory(f: &support::Fixture) -> Vec<u8> {
    let request = DirectoryRequestV1 { page_cursor: None };
    let page = f.service.directory(f.ctx(), request).await.unwrap();
    canonical_bytes(&page).unwrap()
}

/// The owner's observation of 1,000 USD in checking on October 31.
fn observed() -> OperationV1 {
    OperationV1::RecordManualPosition(ManualPositionV1 {
        id: fixture::id(OBSERVED),
        prior_observation: None,
        component: fixture::id(CHECKING + 1),
        amount: Amount::new(100_000, 2, fixture::id(USD)).unwrap(),
        as_of: fixture::date("2026-10-31"),
        method: "synthetic statement".into(),
        evidence: vec![],
        ownership_share: SourceValue::Known(Fraction::ONE),
    })
}

/// Sets up an empty dataset in Los Angeles, declares USD checking with the
/// fixture's control accounts and a EUR account, and adopts one imported
/// checking row as posted. It checks each step on the way.
async fn set_up(f: &mut support::Fixture) {
    refuses(
        preview(f, 1, account(CHECKING, USD)).await,
        ErrorClass::IncompleteBasis,
    );
    let result = submit(f, 2, OperationV1::DefineDataset(setup())).await;
    assert_eq!(result.commit, Some(CommitSeq(1)));
    f.assert_decided(fixture::id::<CommandId>(2), DecisionKind::Policy, None);
    declare_template(f, &fixture::monetary_state()).await;
    submit(f, 3, account(EUR_ACCOUNT, EUR)).await;
    // The owner's observation of checking gives the household a known
    // amount; the EUR account has no opening, so the total leaves it out.
    submit(f, 4, observed()).await;
    household(f).await;
    publish_csv(f, ROW, "1", "2026-11-01").await;
    let adoption = fixture::posted(csv_binding(ROW), ROW + 100, EXPENSE);
    let recognition = adoption.terms().unwrap().recognition_id;
    submit(f, 5, OperationV1::AdoptActivity(adoption)).await;
    let state = f.state();
    assert!(state.records().find(recognition).is_some());
}

#[tokio::test]
async fn cur_038_dataset_setup() {
    let mut f = empty().await;
    set_up(&mut f).await;
}

#[tokio::test]
async fn cur_038_dataset_setup_replay() {
    let mut f = empty().await;
    set_up(&mut f).await;
    let before = (household(&f).await, directory(&f).await);
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    assert_eq!((household(&f).await, directory(&f).await), before);
}

#[tokio::test]
async fn cur_038_dataset_setup_refusals() {
    let mut f = empty().await;
    refuses(
        preview(&f, 1, OperationV1::DeclareCurrency(gbp())).await,
        ErrorClass::IncompleteBasis,
    );
    let define = |change: fn(&mut DefineDatasetV1)| {
        let mut request = setup();
        change(&mut request);
        OperationV1::DefineDataset(request)
    };
    for (change, field) in [
        (
            (|r| r.household_timezone = "Synthetic/Nowhere".into()) as fn(&mut DefineDatasetV1),
            "household_timezone",
        ),
        // Only the IANA spelling names a zone.
        (
            |r| r.household_timezone = "america/los_angeles".into(),
            "household_timezone",
        ),
        (|r| r.currencies.clear(), "currencies"),
        (|r| r.currencies[1].kind = UnitKind::Security, "currencies"),
        (|r| r.currencies[1].id = fixture::id(USD), "currencies"),
        (|r| r.currencies[1].native_code = "USD".into(), "currencies"),
        (
            |r| r.reporting_currency = fixture::id(GBP),
            "reporting_currency",
        ),
        (
            |r| r.dataset_policy = fixture::id(CATALOG),
            "dataset_policy",
        ),
    ] {
        refuses(preview(&f, 2, define(change)).await, field);
    }
    // A unit that fails its own validation cannot be encoded, so only the
    // planner sees it.
    refuses(
        plan(&f, 2, define(|r| r.currencies[1].exponent = 19)),
        "currencies",
    );
    refuses(
        unapproved(&f, 2, OperationV1::DefineDataset(setup())).await,
        ErrorClass::Unauthorized,
    );
    submit(&mut f, 3, OperationV1::DefineDataset(setup())).await;
    // A second setup at the head it names still finds a dataset there.
    refuses(
        preview(&f, 4, OperationV1::DefineDataset(setup())).await,
        "expected_head",
    );

    let declare = |change: fn(&mut DeclareCurrencyV1)| {
        let mut request = gbp();
        change(&mut request);
        OperationV1::DeclareCurrency(request)
    };
    for (change, field) in [
        (
            (|r| r.unit.kind = UnitKind::Security) as fn(&mut DeclareCurrencyV1),
            "unit.kind",
        ),
        (|r| r.unit.id = fixture::id(EUR), "unit"),
        (|r| r.unit.native_code = "EUR".into(), "unit"),
        (|r| r.unit_catalog = fixture::id(CATALOG), "unit_catalog"),
        (|r| r.unit_catalog = fixture::id(POLICY), "unit_catalog"),
    ] {
        refuses(preview(&f, 5, declare(change)).await, field);
    }
    refuses(
        unapproved(&f, 5, OperationV1::DeclareCurrency(gbp())).await,
        ErrorClass::Unauthorized,
    );
}

#[tokio::test]
async fn cur_038_declare_currency() {
    let mut f = empty().await;
    submit(&mut f, 1, OperationV1::DefineDataset(setup())).await;
    submit(&mut f, 2, OperationV1::DeclareCurrency(gbp())).await;
    f.assert_decided(fixture::id::<CommandId>(2), DecisionKind::Catalog, None);
    submit(&mut f, 3, account(GBP_ACCOUNT, GBP)).await;
    let mut again = gbp();
    again.unit_catalog = fixture::id(GBP_CATALOG + 100);
    refuses(
        preview(&f, 4, OperationV1::DeclareCurrency(again)).await,
        "unit",
    );
}

/// The first observation ID of an import's lines, and the import's receipt.
const LINES: u32 = 100_000;
const RECEIPT: u32 = 99_000;
/// The first ID of the adoption a test commits.
const ADOPTED: u32 = 300;

/// The observation, parse product and facet IDs of line `i` of the import
/// `import_lines` publishes.
fn line(i: u32) -> [u32; 3] {
    let n = LINES + 3 * i;
    [n, n + 1, n + 2]
}

/// Publishes one synthetic CSV import of `count` lines as command `serial`.
/// Line `i` has its own observation, parse product and facet IDs (`line`)
/// and an amount of -(i + 1) USD.
async fn import_lines(f: &mut support::Fixture, serial: u128, count: u32) {
    let context = ImportContext {
        receipt_id: fixture::id(RECEIPT),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-02T12:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..count)
            .map(|i| {
                let [observation, product, facet] = line(i);
                ImportRowIds {
                    observation: fixture::id(observation),
                    product: fixture::id(product),
                    facet: fixture::id(facet),
                }
            })
            .collect(),
    };
    let mut text = String::from("original_id,amount,unit,effective,description\n");
    for i in 0..count {
        let amount = i + 1;
        text += &format!("synthetic-{i},-{amount},USD,2026-11-01,synthetic line\n");
    }
    let capture = FileParser::parse(
        BoundedEvidence::new("lines.csv", text.into_bytes(), context).unwrap(),
        ParserProfile {
            format: ImportFormat::SyntheticCsv,
            parser_version: "1".into(),
            unit: currency(USD, "USD"),
        },
    )
    .unwrap();
    submit_import(f, serial, ImportEvidence::new(capture).unwrap()).await;
}

/// The page of unadopted rows at commit `through` after `cursor`.
async fn unadopted(
    f: &support::Fixture,
    through: CommitSeq,
    cursor: Option<String>,
) -> Result<UnadoptedPageV1, EngineError> {
    let query = QueryV1::QueryUnadopted(UnadoptedQueryV1 {
        basis: f.basis(through),
        page_cursor: cursor,
    });
    let QueryOutputV1::Unadopted(page) = f.service.query(f.ctx(), query).await?.output else {
        panic!("an unadopted page")
    };
    Ok(page)
}

fn head(f: &support::Fixture) -> CommitSeq {
    f.state().through()
}

/// The posted adoption into checking of the row `row` lists, with IDs from
/// `ADOPTED`.
fn adopt(row: &UnadoptedRowV1) -> OperationV1 {
    adopt_as(row, ADOPTED)
}

/// `adopt`, with IDs from `n`.
fn adopt_as(row: &UnadoptedRowV1, n: u32) -> OperationV1 {
    let SourceValue::Known(amount) = row.facet.amount else {
        panic!("a known amount")
    };
    let binding = SourceFacetBindingV1 {
        observation: row.observation,
        parse_product: row.parse_product,
        facet: row.facet.lineage_key,
        amount,
    };
    OperationV1::AdoptActivity(fixture::posted(binding, n, EXPENSE))
}

/// A dataset set up with `DefineDataset` and the fixture's USD checking
/// account and its control accounts.
async fn defined() -> support::Fixture {
    let mut f = empty().await;
    submit(&mut f, 1, OperationV1::DefineDataset(setup())).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    f
}

#[tokio::test]
async fn cur_038_unadopted_rows() {
    let mut f = defined().await;
    let none = UnadoptedPageV1 {
        rows: vec![],
        next_cursor: None,
    };
    assert_eq!(unadopted(&f, head(&f), None).await.unwrap(), none);
    import_lines(&mut f, 2, 3).await;
    let page = unadopted(&f, head(&f), None).await.unwrap();
    assert_eq!(page.next_cursor, None);
    // Each row holds its line's IDs and the stored observation's source and
    // fields and parse product's facet.
    let state = f.state();
    let records = state.records();
    assert_eq!(page.rows.len(), 3);
    for (i, row) in (0..).zip(&page.rows) {
        let [observation, product, facet] = line(i);
        assert_eq!(row.observation, fixture::id(observation));
        assert_eq!(row.parse_product, fixture::id(product));
        assert_eq!(row.facet.lineage_key, fixture::id(facet));
        let stored = records.find(row.observation).unwrap();
        assert_eq!(row.source, stored.source);
        assert_eq!(row.reported_fields, stored.reported_fields);
        let parsed = records.find(row.parse_product).unwrap();
        assert_eq!(parsed.product.facets, std::slice::from_ref(&row.facet));
    }
    submit(&mut f, 3, adopt(&page.rows[1])).await;
    let after = unadopted(&f, head(&f), None).await.unwrap();
    assert_eq!(after.rows, [page.rows[0].clone(), page.rows[2].clone()]);
    assert_eq!(after.next_cursor, None);
}

#[tokio::test]
async fn cur_038_unadopted_versions() {
    // Line 200 has a later version 220, and line 240 a tombstone 260. Each
    // version's facet ID is its observation's plus 3.
    let texts = [200, 220, 240, 260].map(|n| format!("synthetic {n}"));
    let evidence = [200, 220, 240, 260].map(|n| RetainedEvidence {
        n,
        value: -96,
        day: "2026-11-01",
        kind: ObservationKind::Movement,
        text: &texts[(n as usize - 200) / 20],
    });
    let later = |o: &mut ObservationVersionV1, first: u32| {
        o.revision = RevisionV1 {
            identity: fixture::id(first),
            version: 2,
            prior: Some(fixture::id(first)),
        };
    };
    let shape = |n: u32, o: &mut ObservationVersionV1, p: &mut AddressedParseProductV1| {
        p.product.facets[0].lineage_key = fixture::id(n + 3);
        if n == 220 {
            later(o, 200);
        }
        if n == 260 {
            later(o, 240);
            o.tombstone_of = Some(fixture::id(240));
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("versions.db");
    let (mut f, _) = bootstrap_genesis(&path, &evidence, shape, Arc::new(DomainPlanner), &[]).await;
    // Line 300 is published, then parsed again with parser version 2, which
    // keeps its observation and facet and adds parse product 10300.
    publish_csv(&mut f, 300, "1", "2026-11-01").await;
    publish_csv(&mut f, 300, "2", "2026-11-01").await;
    let page = unadopted(&f, head(&f), None).await.unwrap();
    let listed: Vec<_> = (page.rows.iter())
        .map(|row| (row.observation, row.parse_product, row.facet.lineage_key))
        .collect();
    assert_eq!(
        listed,
        [
            (fixture::id(220), fixture::id(221), fixture::id(223)),
            (fixture::id(300), fixture::id(10300), fixture::id(900)),
        ]
    );
    assert!(
        !listed
            .iter()
            .any(|(o, ..)| *o == fixture::id::<ObservationId>(200))
    );
}

#[tokio::test]
async fn cur_038_unadopted_paging() {
    let mut f = defined().await;
    let count = u32::try_from(PAGE_ITEMS).unwrap() + 1;
    import_lines(&mut f, 2, count).await;
    let basis = head(&f);
    let first = unadopted(&f, basis, None).await.unwrap();
    assert_eq!(first.rows.len(), PAGE_ITEMS);
    let cursor = first.next_cursor.clone().expect("a cursor");
    // The cursor's page lists the one line the first page leaves out.
    let second = unadopted(&f, basis, Some(cursor.clone())).await.unwrap();
    let last = fixture::id::<ObservationId>(line(count - 1)[0]);
    let [row] = second.rows.as_slice() else {
        panic!("one row on the second page")
    };
    assert_eq!(row.observation, last);
    assert_eq!(second.next_cursor, None);
    // A commit adopts that line. The cursor's page answers at the first
    // page's basis, so it still lists the line.
    submit(&mut f, 3, adopt(row)).await;
    assert_ne!(head(&f), basis);
    assert_eq!(unadopted(&f, basis, Some(cursor)).await.unwrap(), second);
    let listed: BTreeSet<_> = (first.rows.iter().chain(&second.rows))
        .map(|row| row.observation)
        .collect();
    assert_eq!(listed.len(), PAGE_ITEMS + 1);
}

#[tokio::test]
async fn cur_038_unadopted_scope() {
    let f = empty().await;
    *f.host.read_scope.lock().unwrap() = ReadScope::Accounts([fixture::id(CHECKING)].into());
    refuses(
        unadopted(&f, head(&f), None).await,
        ErrorClass::Unauthorized,
    );
    // The scope is what refuses it.
    *f.host.read_scope.lock().unwrap() = ReadScope::Every;
    assert!(unadopted(&f, head(&f), None).await.unwrap().rows.is_empty());
}

/// The withdrawal of `recognition`'s adoption as revision `n`, with
/// `replacement`.
fn withdraw(n: u32, recognition: RecognitionId, replacement: Vec<RecognitionV1>) -> OperationV1 {
    OperationV1::CorrectRecognition(CorrectionRequestV1 {
        revision: fixture::id(n),
        correction: CorrectionV1 {
            active_recognition: recognition,
            replacement,
            remapping: vec![],
            reason: "Synthetic: the owner undoes the adoption".into(),
        },
        change: CorrectionChangeV1::Withdraw,
    })
}

/// The legs that the history at commit `through` lists on checking and
/// expense in November.
async fn legs(f: &support::Fixture, through: CommitSeq) -> Vec<LegId> {
    let filter = HistoryFilterV1 {
        listing: HistoryListingV1::Legs,
        accounts: vec![fixture::id(CHECKING), fixture::id(EXPENSE)],
        components: vec![],
        parties: vec![],
        categories: vec![],
        tags: vec![],
        dates: serde_json::from_value(serde_json::json!(
            {"start": "2026-11-01", "end": "2026-11-30", "basis": "Effective"}
        ))
        .unwrap(),
        page_cursor: None,
    };
    let query = QueryV1::QueryHistory(HistoryQueryV1 {
        basis: f.basis(through),
        filter,
    });
    let QueryOutputV1::History(page) = f.service.query(f.ctx(), query).await.unwrap().output else {
        panic!("a history page")
    };
    page.items.iter().map(|item| item.leg).collect()
}

/// The position of checking at the head, read through November 15, with
/// the basis left out.
async fn checking(f: &support::Fixture) -> PositionResponseV1 {
    let query = QueryV1::QueryPosition(PositionQueryV1 {
        basis: dated(f, head(f)),
        scope: AccountScope {
            accounts: vec![fixture::id(CHECKING)],
            components: vec![],
        },
    });
    let QueryOutputV1::Position(mut position) =
        f.service.query(f.ctx(), query).await.unwrap().output
    else {
        panic!("a position")
    };
    position.basis = f.basis(CommitSeq(0));
    position
}

#[tokio::test]
async fn cur_038_withdraw_adoption() {
    let mut f = defined().await;
    submit(&mut f, 2, observed()).await;
    import_lines(&mut f, 3, 2).await;
    let before = checking(&f).await;
    let rows = unadopted(&f, head(&f), None).await.unwrap().rows;
    assert_eq!(rows.len(), 2);
    submit(&mut f, 4, adopt(&rows[0])).await;
    let adopted = head(&f);
    // The adoption moves checking.
    assert_ne!(checking(&f).await, before);
    let recognition = fixture::id::<RecognitionId>(ADOPTED + 3);
    assert_eq!(legs(&f, adopted).await, [fixture::id::<LegId>(ADOPTED + 1)]);

    // A withdrawal replaces nothing.
    let mut replacement = f.state().records().find(recognition).unwrap().clone();
    replacement.id = fixture::id(ADOPTED + 30);
    for (posting, n) in replacement.postings.iter_mut().zip(ADOPTED + 31..) {
        posting.id = fixture::id(n);
    }
    refuses(
        preview(
            &f,
            5,
            withdraw(ADOPTED + 20, recognition, vec![replacement]),
        )
        .await,
        "replacement",
    );

    submit(&mut f, 6, withdraw(ADOPTED + 20, recognition, vec![])).await;
    f.assert_decided(fixture::id::<CommandId>(6), DecisionKind::Correction, None);
    let page = unadopted(&f, head(&f), None).await.unwrap();
    assert_eq!(page.rows, rows);
    // The legs retire; the history at the adoption's basis keeps the leg.
    assert!(legs(&f, head(&f)).await.is_empty());
    assert_eq!(legs(&f, adopted).await, [fixture::id::<LegId>(ADOPTED + 1)]);
    assert_eq!(checking(&f).await, before);

    // The withdrawal reversed the recognition, so it is no longer live.
    refuses(
        preview(&f, 7, withdraw(ADOPTED + 21, recognition, vec![])).await,
        "active_recognition",
    );

    // The row may be adopted again.
    submit(&mut f, 8, adopt_as(&rows[0], ADOPTED + 50)).await;
    let page = unadopted(&f, head(&f), None).await.unwrap();
    assert_eq!(page.rows, rows[1..]);
    assert_eq!(
        legs(&f, head(&f)).await,
        [fixture::id::<LegId>(ADOPTED + 51)]
    );
}

/// The dataset's setup at commit `through`, read through November 15.
async fn dataset(f: &support::Fixture, through: CommitSeq) -> Result<DatasetV1, EngineError> {
    let query = QueryV1::QueryDataset(DatasetQueryV1 {
        basis: dated(f, through),
    });
    let QueryOutputV1::Dataset(dataset) = f.service.query(f.ctx(), query).await?.output else {
        panic!("a dataset")
    };
    Ok(dataset)
}

#[tokio::test]
async fn cur_038_dataset_query() {
    let mut f = empty().await;
    // An owner-created dataset with no commit yet has no setup to read.
    refuses(dataset(&f, head(&f)).await, ErrorClass::IncompleteBasis);
    let mut request = setup();
    request.household_timezone = "America/New_York".into();
    submit(&mut f, 1, OperationV1::DefineDataset(request)).await;
    let defined = head(&f);
    let state = f.state();
    let records = state.records();
    // The versions `DefineDataset` wrote.
    let written = records.current(fixture::id::<DatasetPolicyId>(POLICY));
    let date_written = records.current(fixture::id::<DatePolicyId>(DATE_POLICY));
    let first = DatasetV1 {
        definition: DatasetDefinitionV1 {
            id: f.basis(defined).dataset_id,
            household_timezone: SourceValue::Known("America/New_York".into()),
            household_calendar: calendar("America/New_York").calendar_data(),
            reporting_currency: fixture::id(USD),
            unit_catalog: fixture::id(CATALOG),
        },
        dataset_policy: PolicyReferenceV1 {
            identity: fixture::id(POLICY),
            version: written.unwrap().revision.version,
        },
        date_conversion_policy: DatePolicyReferenceV1 {
            identity: fixture::id(DATE_POLICY),
            version: date_written.unwrap().revision.version,
        },
        reporting_currency: SourceValue::Known(fixture::id(USD)),
    };
    assert_eq!(dataset(&f, defined).await.unwrap(), first);
    // A basis with no effective end day names no day to govern.
    let undated = QueryV1::QueryDataset(DatasetQueryV1 {
        basis: f.basis(defined),
    });
    refuses(
        f.service.query(f.ctx(), undated).await,
        "basis.effective_scope",
    );

    // Two revisions of P that report in EUR: the answer at the new head
    // names EUR and still names version 1 of P, the `DatasetPolicyV1`
    // version `AdoptActivity` accepts, not revision 2. The answer at the
    // earlier basis is unchanged.
    let revision = SetDatasetPolicyV1 {
        policy_id: fixture::id(POLICY),
        prior_version: None,
        effective_scope: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        ownership_perimeter: None,
        source_priority: None,
        freshness_thresholds: None,
        reporting_currency: Some(PolicyChangeV1 {
            value: SourceValue::Known(fixture::id(EUR)),
            basis: dated(&f, defined),
        }),
    };
    submit(&mut f, 2, OperationV1::SetDatasetPolicy(revision.clone())).await;
    let second = SetDatasetPolicyV1 {
        prior_version: Some(1),
        reporting_currency: Some(PolicyChangeV1 {
            value: SourceValue::Known(fixture::id(EUR)),
            basis: dated(&f, head(&f)),
        }),
        ..revision
    };
    submit(&mut f, 3, OperationV1::SetDatasetPolicy(second)).await;
    let state = f.state();
    let versions: BTreeSet<u32> = (state.records().of::<DatasetPolicyRevisionV1>())
        .map(|revised| revised.version)
        .collect();
    assert_eq!(versions, BTreeSet::from([1, 2]));
    let mut after = first.clone();
    after.reporting_currency = SourceValue::Known(fixture::id(EUR));
    let answer = dataset(&f, head(&f)).await.unwrap();
    assert_eq!(answer.dataset_policy.version, 1);
    assert_eq!(answer, after);
    assert_eq!(dataset(&f, defined).await.unwrap(), first);

    // A session that reads one account, as an MCP session under an agent
    // grant of one account does, may not read the setup.
    *f.host.read_scope.lock().unwrap() = ReadScope::Accounts([fixture::id(CHECKING)].into());
    refuses(dataset(&f, head(&f)).await, ErrorClass::Unauthorized);
    *f.host.read_scope.lock().unwrap() = ReadScope::Every;
    assert_eq!(dataset(&f, head(&f)).await.unwrap(), after);
}

/// The calendar of `zone`'s bundled TZif bytes.
fn calendar(zone: &str) -> CalendarEngine {
    let (zone, tzif) = jiff_tzdb::get(zone).unwrap();
    CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif).unwrap()
}

/// The golden commitment as a 100 USD monthly bill on checking, in the
/// calendar `data` describes.
fn bill(data: ForecastCalendarDataV1) -> CommitmentV1 {
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/v1/specified-commands.json"
    ))
    .unwrap();
    let case = (cases.into_iter())
        .find(|c| c["operation"]["kind"] == "SetCommitment")
        .unwrap();
    let body: CommandBodyV1 = decode(&serde_json::to_vec(&case).unwrap()).unwrap();
    let OperationV1::SetCommitment(mut c) = body.operation else {
        panic!("a commitment")
    };
    *c.calendar_data = data;
    c.id = fixture::id(BILL);
    c.revision = RevisionV1::first(c.id);
    c.legs[0].id = fixture::id(BILL + 1);
    c.legs[0].account_id = fixture::id(CHECKING);
    c.provenance.evidence = vec![];
    c
}

/// A dataset set up in New York holds that zone's bundled TZif bytes, so a
/// commitment in its calendar commits with no import, and the same preview
/// passes after replay. A commitment in London's calendar is refused.
#[tokio::test]
async fn cur_038_dataset_calendar() {
    let mut f = empty().await;
    let mut request = setup();
    request.household_timezone = "America/New_York".into();
    submit(&mut f, 1, OperationV1::DefineDataset(request)).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    let household = OperationV1::SetCommitment(bill(calendar("America/New_York").calendar_data()));
    let previewed = preview(&f, 2, household.clone()).await.unwrap();

    // The history holds no London bytes, so the service refuses those
    // first. Given London's calendar, the planner refuses its zone.
    let london = OperationV1::SetCommitment(bill(calendar("Europe/London").calendar_data()));
    refuses(preview(&f, 3, london.clone()).await, "timezone_data");
    let state = f.state();
    let trail = AuditTrail::verified(&state).unwrap();
    let planned = DomainPlanner.prepare(
        &body(&f, 3, london),
        &state,
        &trail,
        None,
        Some(calendar("Europe/London")),
    );
    refuses(planned.map(|_| ()), "calendar_data.timezone");

    // Opening the dataset again replays its history.
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    assert_eq!(preview(&f, 2, household.clone()).await.unwrap(), previewed);
    let result = submit(&mut f, 2, household).await;
    assert_eq!(result.state, CommandState::Committed);
    let state = f.state();
    assert!(
        state
            .records()
            .find(fixture::id::<CommitmentId>(BILL))
            .is_some()
    );
    assert_eq!(state.records().of::<ImportReceiptV1>().count(), 0);
}
