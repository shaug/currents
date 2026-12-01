//! The owner command routes through the encrypted service, from their golden
//! wire commands: CUR-023 currency exchanges, with the rates and holdings
//! imports beside them, and CUR-024 manual observations and loan payments
//! (ruling G2 on #33).
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_protocol::{
    CommandBodyV1, OperationV1, QueryKindV1, QueryOutputV1, QueryV1, RequestContext,
};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, CommandPlanner, DomainPlanner, ImportEvidence};
use currents_types::{
    accounting::RecognitionEntries,
    amount::Amount,
    commands::{CommandResultV1, CommandState, NativeHead},
    errors::ErrorClass,
    evidence::{
        CaptureBatchV1, HoldingsProfileV1, ImportContextV1, ImportFormatV1, ImportRowIdsV1,
        ObservationKind, ParserProfileV1, RatesProfileV1, SourceIdentityV1,
    },
    fx::FxStatusV1,
    ids::{AccountId, CommitSeq, DatasetId, Digest, RecognitionId, RecordId, UnitId},
    ledger::{AccountClass, DecisionKind, NormalSign, UnitDefinition, UnitKind},
    manual::ManualPositionV1,
    policy::{OwnershipShareV1, OwnershipV1},
    queries::{AggregateObstructionV1, AggregateV1, PositionResponseV1},
    recognition::{AccountOriginV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1},
    records::AuthoritativeRecordV1,
    state::{DomainState, Records},
    time::SourceValue,
};
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering::SeqCst},
};

#[path = "support/counting.rs"]
mod counting;
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/replay.rs"]
mod replay;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use counting::Counting;
use support_financial::*;

/// The bank row that pays the loan: observation `PAID`, its parse product
/// `PAID + 1` and its import receipt `PAID + 2`.
const PAID: u32 = 5000;
const DAY: &str = "2026-11-15";
/// Checking C, house H, loan M, interest I, fees F and unresolved payments U.
/// Each account's component is the next ID and its catalog revision the one
/// after. C is the recognition fixture's checking account.
const C: u32 = 10;
const H: u32 = 5100;
const M: u32 = 5110;
const I: u32 = 5120;
const F: u32 = 5130;
const U: u32 = 5140;
/// The records the golden commands create.
const OBSERVATION: u32 = 5200;
const PAYMENT: u32 = 5300;
const EVENT: u32 = 5301;
const CASH_LEG: u32 = 5302;
const PRINCIPAL_LEG: u32 = 5303;
const RECOGNITION: u32 = 5304;

fn account(n: u32) -> AccountId {
    fixture::id::<AccountId>(n)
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
    currents_protocol::decode::<CommandBodyV1>(&serde_json::to_vec(&case).unwrap())
        .unwrap()
        .operation
}

/// A catalog request for account `n` with `share` owned.
fn declaration(
    n: u32,
    class: AccountClass,
    origin: AccountOriginV1,
    share: u64,
    name: &str,
) -> CatalogRequestV1 {
    let mut request = fixture::catalog();
    request.revision_id = fixture::id(n + 2);
    request.catalog.component_id = fixture::id(n + 1);
    request.catalog.account_id = account(n);
    request.catalog.account_class = class;
    request.catalog.normal_sign = match class {
        AccountClass::Asset | AccountClass::Expense => NormalSign::Debit,
        _ => NormalSign::Credit,
    };
    request.catalog.display_name = name.into();
    request.ownership = OwnershipV1 {
        account_id: account(n),
        numerator: CommitSeq(1),
        denominator: CommitSeq(share),
    };
    request.origin = origin;
    request
}

fn control(role: ControlRoleV1) -> AccountOriginV1 {
    AccountOriginV1::Internal(InternalAccountV1 {
        role,
        created_at: fixture::date("2026-01-01"),
    })
}

/// The six accounts, each declared by an owner command. H is half owned.
fn declarations() -> [CatalogRequestV1; 6] {
    use currents_types::ledger::AccountClass::*;
    let external = AccountOriginV1::External;
    [
        declaration(C, Asset, external.clone(), 1, "Synthetic checking"),
        declaration(H, Asset, external.clone(), 2, "Synthetic house"),
        declaration(M, Liability, external, 1, "Synthetic mortgage"),
        declaration(
            I,
            Expense,
            control(ControlRoleV1::ExpenseFlow),
            1,
            "Synthetic loan interest",
        ),
        declaration(
            F,
            Expense,
            control(ControlRoleV1::ExpenseFlow),
            1,
            "Synthetic loan fees",
        ),
        declaration(
            U,
            Equity,
            control(ControlRoleV1::UnresolvedEquity),
            1,
            "Synthetic unresolved loan payments",
        ),
    ]
}

/// A service that plans with `planner` and starts from the dataset bootstrap
/// and one import of the bank row that pays the loan, then declares the six
/// accounts.
async fn world(
    dir: &tempfile::TempDir,
    planner: Arc<dyn CommandPlanner>,
) -> (support::Fixture, NativeHead) {
    let (mut f, empty) = bootstrap_genesis(
        &dir.path().join("cur024.db"),
        &[RetainedEvidence {
            n: PAID,
            value: -1000,
            day: DAY,
            kind: ObservationKind::Movement,
            text: "synthetic loan payment from checking",
        }],
        |_, _, _| {},
        planner,
        &[],
    )
    .await;
    for (n, request) in (24_000..).zip(declarations()) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    (f, empty)
}

/// Command `n` carrying `operation` at the service's current head.
async fn body(f: &support::Fixture, n: u128, operation: OperationV1) -> CommandBodyV1 {
    let mut body = f.body(n);
    body.expected_head = f.prefix().await.through;
    body.operation = operation;
    body
}

/// The fixture's request context for another client of the same owner.
fn other_client(f: &support::Fixture) -> RequestContext {
    RequestContext {
        authenticated_client: support::id(801),
        ..f.ctx()
    }
}

/// Previews `body` from both clients, checks that the previews agree and name
/// `accounts` for `operation`, then submits it once from the first client
/// and again from the second. Returns the result.
async fn commit_from_two_clients(
    f: &mut support::Fixture,
    body: &CommandBodyV1,
    accounts: &[u32],
    operation: DecisionKind,
    records: &[u32],
) -> CommandResultV1 {
    let prior = f.prefix().await.through;
    let other = other_client(f);
    let first = f.service.preview(f.ctx(), body.clone()).await.unwrap();
    let second = f.service.preview(other, body.clone()).await.unwrap();
    assert_eq!(first, second);
    let mut expected: Vec<AccountId> = accounts.iter().map(|&n| account(n)).collect();
    expected.sort();
    assert_eq!(first.approval_scope.accounts, expected);
    assert_eq!(first.approval_scope.operation, operation);
    assert_eq!(first.effects.accounts, expected);
    let mut listed = first.effects.records.clone();
    listed.sort();
    let mut created: Vec<RecordId> = records.iter().map(|&n| fixture::id(n)).collect();
    created.sort();
    assert_eq!(listed, created);

    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.approve(body).await)
        .await
        .unwrap();
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(result.commit, Some(CommitSeq(prior.0 + 1)));
    assert_eq!(result.effects, first.effects);
    // The other client's identical retry reads the same result and commits
    // nothing more.
    let retry = f
        .service
        .submit(other_client(f), body.clone(), f.auth(None))
        .await
        .unwrap();
    assert_eq!(retry, result);
    assert_eq!(f.prefix().await.through, CommitSeq(prior.0 + 1));
    result
}

/// The head, domain records and frozen native entries of a state.
type Replayed = (CommitSeq, Digest, Records, RecognitionEntries);
fn replayed(state: &DomainState) -> Replayed {
    let index = state.accounting().unwrap();
    (
        state.through(),
        state.domain_digest(),
        state.records().clone(),
        index.recognitions.clone(),
    )
}

/// Closes `f`'s service and replays its encrypted history at `path` into a
/// fresh state, which must hold the same records and native postings as the
/// service's last verified state.
async fn replays_identically(f: support::Fixture, path: &Path) {
    let live = f.service.verified_projection().unwrap();
    f.service.close().await.unwrap();
    let store = open(path).await;
    let witness = open(&path.with_extension("witness.db")).await;
    let rebuilt = replay::replay_through(&store.history(), live.through(), &witness).await;
    witness.close().await.unwrap();
    store.close().await.unwrap();
    assert_eq!(replayed(&rebuilt), replayed(&live));
    assert_eq!(
        rebuilt.accounting().unwrap().prefix.native_head,
        live.accounting().unwrap().prefix.native_head
    );
}

#[tokio::test]
async fn cur_024_wire_commands() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, empty) = world(&dir, Arc::new(DomainPlanner)).await;
    // Both clients read every result under the owner's one grant.
    f.host.shared_grant.store(true, SeqCst);

    let manual = body(&f, 24_100, golden("RecordManualPosition")).await;
    commit_from_two_clients(
        &mut f,
        &manual,
        &[H],
        DecisionKind::Interpretation,
        &[OBSERVATION],
    )
    .await;
    let payment = body(&f, 24_101, golden("RecordLoanPayment")).await;
    commit_from_two_clients(
        &mut f,
        &payment,
        &[C, M, F, U],
        DecisionKind::Recognition,
        &[PAYMENT, EVENT, CASH_LEG, PRINCIPAL_LEG, RECOGNITION],
    )
    .await;

    let live = f.state();
    let Some(AuthoritativeRecordV1::ManualObservation(observation)) =
        live.records().get(&fixture::id(OBSERVATION))
    else {
        panic!("the observation")
    };
    assert_eq!(observation.component, fixture::id(H + 1));
    let Some(AuthoritativeRecordV1::LoanPayment(record)) =
        live.records().get(&fixture::id(PAYMENT))
    else {
        panic!("the payment")
    };
    let unresolved = record.unresolved.as_ref().unwrap();
    assert_eq!(unresolved.account, account(U));
    assert_eq!(
        unresolved.amount.normalized().unwrap(),
        fixture::amount(250).normalized().unwrap()
    );
    // The payment's one native entry posts to C, M, F and U and never to I.
    let entries =
        &live.accounting().unwrap().recognitions[&fixture::id::<RecognitionId>(RECOGNITION)];
    let mut posted: Vec<AccountId> = entries
        .iter()
        .flat_map(|e| e.postings.iter().map(|p| p.original.account_id))
        .collect();
    posted.sort();
    let mut expected = vec![account(C), account(M), account(F), account(U)];
    expected.sort();
    assert_eq!(posted, expected);

    // Replaying the encrypted history into a fresh state gives the same
    // records and native postings.
    assert_ne!(live.accounting().unwrap().prefix.native_head, empty);
    replays_identically(f, &dir.path().join("cur024.db")).await;
}

#[tokio::test]
async fn cur_024_wire_commands_refused() {
    let dir = tempfile::tempdir().unwrap();
    let counting = Arc::new(Counting::default());
    let (f, _) = world(&dir, counting.clone()).await;
    let prepared = counting.prepared.load(SeqCst);
    let head = f.prefix().await.through;
    let manual = body(&f, 24_200, golden("RecordManualPosition")).await;
    let payment = body(&f, 24_201, golden("RecordLoanPayment")).await;

    // A client the host does not grant either command is refused at preview
    // and at submit before any plan is prepared.
    f.host.unrelated.store(true, SeqCst);
    for body in [&manual, &payment] {
        let refused = f.service.preview(f.ctx(), body.clone()).await;
        assert_eq!(refused.unwrap_err().class, ErrorClass::Unauthorized);
        let refused = f.service.submit(f.ctx(), body.clone(), f.auth(None)).await;
        assert_eq!(refused.unwrap_err().class, ErrorClass::Unauthorized);
    }
    f.host.unrelated.store(false, SeqCst);
    assert_eq!(counting.prepared.load(SeqCst), prepared);
    assert_eq!(f.prefix().await.through, head);

    // The payment, sent under the observation's command ID, cannot use the
    // observation's approval.
    let approval = f.approve(&manual).await;
    let mut other_body = payment.clone();
    other_body.command_id = manual.command_id;
    let refused = f.service.submit(f.ctx(), other_body, approval).await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::Unauthorized);
    assert_eq!(f.prefix().await.through, head);

    // H is half owned, so an observation of it at 1/1 has no preview.
    let OperationV1::RecordManualPosition(mut whole) = manual.operation.clone() else {
        panic!("a manual observation")
    };
    whole.ownership_share = SourceValue::Known(OwnershipShareV1 {
        numerator: CommitSeq(1),
        denominator: CommitSeq(1),
    });
    let refused = f
        .service
        .preview(
            f.ctx(),
            body(&f, 24_204, OperationV1::RecordManualPosition(whole)).await,
        )
        .await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::InvalidReference);
    assert_eq!(f.prefix().await.through, head);

    // Once the observation commits, its command ID with a changed body is
    // refused and the head stays where the commit left it.
    let committed = f
        .service
        .submit(f.ctx(), manual.clone(), f.approve(&manual).await)
        .await
        .unwrap();
    assert_eq!(committed.commit, Some(CommitSeq(head.0 + 1)));
    let OperationV1::RecordManualPosition(mut changed) = manual.operation.clone() else {
        panic!("a manual observation")
    };
    changed.method = "synthetic broker opinion".into();
    let mut changed_body = manual;
    changed_body.operation = OperationV1::RecordManualPosition(changed);
    let refused = f.service.submit(f.ctx(), changed_body, f.auth(None)).await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::InvalidReference);
    assert_eq!(f.prefix().await.through, CommitSeq(head.0 + 1));
}

/// Unit EUR, beside the fixture's USD (unit 1); both have exponent 2.
const EUR: u32 = 7000;
/// USD cash account A, EUR cash account E, exchange-control accounts XU in
/// USD and XE in EUR, and USD brokerage account B, the scope of the holdings
/// fixture. A is the recognition fixture's checking account.
const A: u32 = C;
const E: u32 = 7010;
const XU: u32 = 7020;
const XE: u32 = 7030;
const B: u32 = 6100;
/// E's component, the one component the synthetic host lets a query name.
const E_COMPONENT: u128 = 700;
/// The receipts of the two rows the golden exchange binds: 100.00 USD paid
/// from A and 90.00 EUR received on E, each row's observation the next ID.
const USD_ROW: u32 = 7100;
const EUR_ROW: u32 = 7200;
/// The golden exchange's records: the exchange, its event, the source and
/// destination legs and its recognition.
const EXCHANGE: u32 = 7300;
/// The rates and holdings receipts.
const RATES: u32 = 8000;
const HOLDINGS: u32 = 9000;

/// Currency `code` as unit `n`, with exponent 2.
fn unit(n: u32, code: &str) -> UnitDefinition {
    UnitDefinition {
        id: fixture::id(n),
        exponent: 2,
        native_code: code.into(),
        kind: UnitKind::Currency,
    }
}

/// The import context of receipt `n` with `rows` rows, each row's
/// observation, product and facet the next three IDs.
fn context(n: u32, rows: u32) -> ImportContextV1 {
    ImportContextV1 {
        receipt_id: fixture::id(n),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-11T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-12T13:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..rows)
            .map(|i| ImportRowIdsV1 {
                observation: fixture::id(n + 1 + 3 * i),
                product: fixture::id(n + 2 + 3 * i),
                facet: fixture::id(n + 3 + 3 * i),
            })
            .collect(),
    }
}

/// Publishes `capture` through `PublishImport` as command `n`.
async fn import(f: &mut support::Fixture, n: u128, capture: CaptureBatchV1) {
    let result = submit_import(f, n, ImportEvidence::new(capture).unwrap()).await;
    assert_eq!(result.state, CommandState::Committed);
}

/// A service whose genesis also declares EUR, with A, E, XU, XE and B
/// declared and the two exchange rows imported.
async fn exchanging(path: &Path) -> support::Fixture {
    let usd = unit(1, "USD");
    let eur = unit(EUR, "EUR");
    let (mut f, _) = bootstrap_genesis(
        path,
        &[],
        |_, _, _| {},
        Arc::new(DomainPlanner),
        std::slice::from_ref(&eur),
    )
    .await;
    let exchange_control = control(ControlRoleV1::ExchangeControl);
    let accounts = [
        (A, &usd, AccountClass::Asset, AccountOriginV1::External),
        (E, &eur, AccountClass::Asset, AccountOriginV1::External),
        (XU, &usd, AccountClass::Equity, exchange_control.clone()),
        (XE, &eur, AccountClass::Equity, exchange_control),
        (B, &usd, AccountClass::Asset, AccountOriginV1::External),
    ];
    for (n, (account, unit, class, origin)) in (23_000..).zip(accounts) {
        let mut request = declaration(account, class, origin, 1, "Synthetic FX account");
        request.catalog.unit_id = unit.id;
        if account == E {
            request.catalog.component_id = support::id(E_COMPONENT);
        }
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    for (n, receipt, row, unit) in [
        (
            23_100,
            USD_ROW,
            "exchange,-100.00,USD,2026-11-10,synthetic USD paid",
            usd,
        ),
        (
            23_101,
            EUR_ROW,
            "exchange,90.00,EUR,2026-11-10,synthetic EUR received",
            eur,
        ),
    ] {
        let csv = format!("original_id,amount,unit,effective,description\n{row}\n");
        let input = BoundedEvidence::new("exchange.csv", csv.into_bytes(), context(receipt, 1));
        let profile = ParserProfileV1 {
            schema_version: 1,
            format: ImportFormatV1::SyntheticCsv,
            parser_version: "1".into(),
            unit,
        };
        import(
            &mut f,
            n,
            FileParser::parse(input.unwrap(), profile).unwrap(),
        )
        .await;
    }
    f
}

#[tokio::test]
async fn cur_023_wire_exchange() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cur023.db");
    let mut f = exchanging(&path).await;
    // Both clients read every result under the owner's one grant.
    f.host.shared_grant.store(true, SeqCst);

    let exchange = body(&f, 23_200, golden("RecordFxExchange")).await;
    commit_from_two_clients(
        &mut f,
        &exchange,
        &[A, E, XU, XE],
        DecisionKind::Recognition,
        &[
            EXCHANGE,
            EXCHANGE + 1,
            EXCHANGE + 2,
            EXCHANGE + 3,
            EXCHANGE + 4,
        ],
    )
    .await;

    let live = f.state();
    let Some(AuthoritativeRecordV1::FxExchange(record)) =
        live.records().get(&fixture::id(EXCHANGE))
    else {
        panic!("the exchange")
    };
    let FxStatusV1::Validated(status) = record.status.as_ref() else {
        panic!("a validated exchange")
    };
    assert_eq!(status.remainder.amount().coefficient, 0);
    // Its one native entry posts each currency against its own control
    // account: A and XU in USD, E and XE in EUR.
    let entries =
        &live.accounting().unwrap().recognitions[&fixture::id::<RecognitionId>(EXCHANGE + 4)];
    let mut posted: Vec<(AccountId, UnitId)> = entries
        .iter()
        .flat_map(|e| e.postings.iter())
        .map(|p| (p.original.account_id, p.original.amount.unit_id))
        .collect();
    posted.sort();
    let mut expected = vec![
        (account(A), fixture::id(1)),
        (account(XU), fixture::id(1)),
        (account(E), fixture::id(EUR)),
        (account(XE), fixture::id(EUR)),
    ];
    expected.sort();
    assert_eq!(posted, expected);
    replays_identically(f, &path).await;
}

/// The position of E's component through the service, on 2026-11-15.
async fn e_position(f: &support::Fixture) -> PositionResponseV1 {
    let query = QueryV1 {
        kind: QueryKindV1::QueryPosition,
        basis: serde_json::from_value(serde_json::json!({
            "dataset_id": support::id::<DatasetId>(1000),
            "through_commit": f.state().through(),
            "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"},
            "evaluation_instant": "2026-11-15T12:00:00Z",
            "query_semantics_version": 1,
            "selection_policy_version": 1,
            "unit_catalog_version": 1
        }))
        .unwrap(),
        accounts: vec![],
        records: vec![support::id(E_COMPONENT)],
    };
    let QueryOutputV1::Position(position) = f.service.query(f.ctx(), query).await.unwrap().output
    else {
        panic!("a position")
    };
    position
}

#[tokio::test]
async fn cur_023_rates_and_holdings_import() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cur023-rates.db");
    let mut f = exchanging(&path).await;
    let euros = Amount::new(10_000, 2, fixture::id(EUR)).unwrap();
    let observed = OperationV1::RecordManualPosition(ManualPositionV1 {
        schema_version: 1,
        id: fixture::id(7400),
        prior_observation: None,
        component: support::id(E_COMPONENT),
        amount: euros,
        as_of: fixture::date("2026-11-10"),
        method: "synthetic statement".into(),
        evidence: vec![],
        ownership_share: SourceValue::Known(OwnershipShareV1 {
            numerator: CommitSeq(1),
            denominator: CommitSeq(1),
        }),
    });
    submit(&mut f, 23_300, observed).await;
    // Without a rate, the aggregate omits E's 100.00 EUR.
    let before = e_position(&f).await;
    let AggregateV1::Indeterminate { obstructions, .. } = &before.aggregate else {
        panic!("no total without a rate: {:?}", before.aggregate)
    };
    assert_eq!(obstructions, &vec![AggregateObstructionV1::MissingRate]);

    // EUR to USD at 1.08, 1.10 and 1.12, and USD to EUR at 0.9.
    let rates = include_bytes!("../../../fixtures/fx/rates-2026-11.json").to_vec();
    let profile = RatesProfileV1 {
        schema_version: 1,
        parser_version: "1".into(),
        currencies: vec![unit(1, "USD"), unit(EUR, "EUR")],
        rates: fixture::id(RATES + 90),
    };
    let input = BoundedEvidence::new("rates.json", rates, context(RATES, 4)).unwrap();
    import(
        &mut f,
        23_301,
        FileParser::parse_rates(input, profile).unwrap(),
    )
    .await;
    let Some(AuthoritativeRecordV1::FxRates(published)) =
        f.state().records().get(&fixture::id(RATES + 90)).cloned()
    else {
        panic!("the rates record")
    };
    assert_eq!(published.rates.len(), 4);
    // The 2026-11-10 rate of 1.10, the latest by the 15th, converts E.
    let after = e_position(&f).await;
    let dollars = Amount::new(11_000, 2, fixture::id(1)).unwrap();
    assert_eq!(
        after.aggregate,
        AggregateV1::Exact(dollars.normalized().unwrap())
    );
    let [conversion] = after.conversions.as_slice() else {
        panic!("one conversion: {:?}", after.conversions)
    };
    assert_eq!(conversion.observation, published.rates[1].observation);
    assert_eq!(
        conversion
            .converted
            .map(|m| m.amount().normalized().unwrap()),
        Some(dollars.normalized().unwrap())
    );

    // A snapshot of B whose one position names no declared security.
    let holdings = include_bytes!("../../../fixtures/fx/holdings-q-2026-11-29.json").to_vec();
    let profile = HoldingsProfileV1 {
        schema_version: 1,
        parser_version: "1".into(),
        currency: unit(1, "USD"),
        securities: vec![],
        snapshot: fixture::id(HOLDINGS + 90),
    };
    let input = BoundedEvidence::new("holdings.json", holdings, context(HOLDINGS, 2)).unwrap();
    import(
        &mut f,
        23_302,
        FileParser::parse_holdings(input, profile).unwrap(),
    )
    .await;
    let Some(AuthoritativeRecordV1::HoldingsSnapshot(snapshot)) = f
        .state()
        .records()
        .get(&fixture::id(HOLDINGS + 90))
        .cloned()
    else {
        panic!("the snapshot")
    };
    assert_eq!(snapshot.scope, vec![account(B)]);
    let [holding] = snapshot.holdings.as_slice() else {
        panic!("one holding")
    };
    assert_eq!(holding.security, None);
    replays_identically(f, &path).await;
}
