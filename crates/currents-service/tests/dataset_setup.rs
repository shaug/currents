//! CUR-038: the owner sets up a new dataset with `DefineDataset` and adds a
//! currency later with `DeclareCurrency`. Each test starts from an empty
//! dataset, which holds only its schema as an owner-created one does, and
//! runs its commands through the service and the domain planner. All data is
//! synthetic.
use currents_domain::audit_trail::AuditTrail;
use currents_protocol::{
    CommandBodyV1, OperationV1, PositionQueryV1, PreviewV1, QueryOutputV1, QueryV1, canonical_bytes,
};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, CommandPlanner, DomainPlanner};
use currents_types::{
    amount::Amount,
    errors::{EngineError, ErrorClass},
    ids::{CommandId, CommitSeq, Fraction, UnitId},
    ledger::{DecisionKind, UnitDefinition, UnitKind},
    manual::ManualPositionV1,
    policy::{DeclareCurrencyV1, DefineDatasetV1},
    queries::{AccountScope, AggregateV1, DirectoryRequestV1},
    recognition::CatalogRequestV1,
    time::SourceValue,
};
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

/// The household position of checking and the EUR account at the head.
async fn household(f: &support::Fixture) -> Vec<u8> {
    // A position reads through a day.
    let mut basis = serde_json::to_value(f.basis(f.state().through())).unwrap();
    basis["effective_scope"]["end"] = "2026-11-15".into();
    let basis = serde_json::from_value(basis).unwrap();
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
    let observed = ManualPositionV1 {
        id: fixture::id(OBSERVED),
        prior_observation: None,
        component: fixture::id(CHECKING + 1),
        amount: Amount::new(100_000, 2, fixture::id(USD)).unwrap(),
        as_of: fixture::date("2026-10-31"),
        method: "synthetic statement".into(),
        evidence: vec![],
        ownership_share: SourceValue::Known(Fraction::ONE),
    };
    submit(f, 4, OperationV1::RecordManualPosition(observed)).await;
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
