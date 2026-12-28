//! The owner command routes through the encrypted service, from their golden
//! wire commands: CUR-021 and CUR-022 security, position, trade, basis, lot
//! transfer, split, split correction, reinvestment and security revision
//! commands, CUR-023 currency
//! exchanges, with the rates and holdings imports beside them, and CUR-024
//! manual observations and loan payments (ruling G2 on #33), CUR-019
//! organization changes, rules and rule grants, and CUR-038's refusal to
//! withdraw a loan payment.
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_domain::associations::IdentityEngine;
use currents_domain::audit_trail::AuditTrail;
use currents_domain::investments::InvestmentEngine;
use currents_domain::organization::{OrganizationEngine, ResolvedFieldV1};
use currents_protocol::{
    CommandBodyV1, MAX_COLLECTION_ITEMS, OperationV1, PREVIEW_SAMPLE_LEGS, PositionQueryV1,
    PreviewV1, ProtocolVersion, QueryOutputV1, QueryV1, RequestContext, ResponseV1, RulesQueryV1,
    command_digest, encode_answer,
};
use currents_types::organization::OrganizationTierV1;
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, CommandPlanner, DomainPlanner, ImportEvidence};
use currents_types::{
    accounting::RecognitionEntries,
    amount::Amount,
    associations::AssociationRequestV1,
    errors::{EngineError, ErrorClass, SafeNextAction},
    evidence::{
        CaptureBatch, HoldingsProfile, ImportContext, ImportFormat, ImportRowIds, ObservationKind,
        ParserProfile, RatesProfile, ReportedFieldV1, SourceIdentityV1,
    },
    fx::FxStatusV1,
    ids::{
        AccountId, CommandId, CommitSeq, Count, DatasetId, Digest, Fraction, LegId, RecognitionId,
        RecordId, RuleGrantId, RuleId, UnitId,
    },
    ledger::{
        AccountClass, AuthorityKind, CorrectionChangeV1, CorrectionRequestV1, CorrectionV1,
        DecisionKind, NormalSign, UnitDefinition, UnitKind,
    },
    manual::ManualPositionV1,
    measure::Money,
    organization::{
        AssignedValueV1, AssignmentRemapV1, LegAssignedValueV1, LegValueRequestV1, LegValueV1,
        OrganizationAssignmentV1, OrganizationChangeV1, OrganizationFieldV1, OrganizationKindV1,
        OrganizationRecordV1, OrganizationRemapV1, OrganizationSourceV1, OrganizationValueV1,
        OverrideActionV1, RuleAdoptionRequestV1, RuleDefinitionV1, RuleGrantV1, RuleSourceV1,
        RulesListingV1, RulesPageV1, ValueChangeV1,
    },
    policy::{AgentReadsV1, OwnershipV1, PolicyReferenceV1, SetAgentAccessV1},
    queries::{AccountScope, AggregateObstructionV1, AggregateV1, PositionResponseV1},
    recognition::{
        AccountOriginV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1, SourceFacetBindingV1,
    },
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1, RevisionV1},
    results::{CommandResultV1, CommandState, NativeHead, RuleRunV1},
    state::{DomainState, Records},
    time::{SourceValue, TemporalValue},
};
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering::SeqCst},
};

#[path = "../../currents-domain/tests/support/admission.rs"]
#[allow(dead_code)]
mod admission;
#[path = "../../currents-domain/tests/support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
#[path = "support/counting.rs"]
mod counting;
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/replay.rs"]
#[allow(dead_code)]
mod replay;
#[path = "../../currents-domain/tests/support/security_transfers.rs"]
mod security_transfers;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
#[path = "../../currents-domain/tests/support/transfers.rs"]
#[allow(dead_code)]
mod transfer_fixtures;
use admission::refusal::refuses;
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
    share: i64,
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
        share: Fraction::new(1, share).unwrap(),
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
/// and again from the second. Checks that the decision states `operation`
/// and names `policy`, and returns the result.
async fn commit_from_two_clients(
    f: &mut support::Fixture,
    body: &CommandBodyV1,
    accounts: &[u32],
    (operation, policy): (DecisionKind, Option<PolicyReferenceV1>),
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
    f.assert_decided(body.command_id, operation, policy);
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
        (DecisionKind::Interpretation, None),
        &[OBSERVATION],
    )
    .await;
    let payment = body(&f, 24_101, golden("RecordLoanPayment")).await;
    let OperationV1::RecordLoanPayment(request) = &payment.operation else {
        panic!("a loan payment")
    };
    let policy = Some(request.governing_policy.clone());
    commit_from_two_clients(
        &mut f,
        &payment,
        &[C, M, F, U],
        (DecisionKind::Recognition, policy),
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
    assert_eq!(unresolved.amount, fixture::dollars(250));
    // The payment's one native entry posts to C, M, F and U and never to I.
    let entry =
        &live.accounting().unwrap().recognitions[&fixture::id::<RecognitionId>(RECOGNITION)];
    let mut posted: Vec<AccountId> = entry
        .postings
        .iter()
        .map(|p| p.original.account_id)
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

/// The withdrawal of `recognition`'s adoption as revision `n`.
fn withdraw(n: u32, recognition: u32) -> OperationV1 {
    OperationV1::CorrectRecognition(CorrectionRequestV1 {
        revision: fixture::id(n),
        correction: CorrectionV1 {
            active_recognition: fixture::id(recognition),
            replacement: vec![],
            remapping: vec![],
            reason: "Synthetic: the owner undoes the adoption".into(),
        },
        change: CorrectionChangeV1::Withdraw,
    })
}

/// The owner adopts the bank row that pays the loan as interest, withdraws
/// the adoption, and records the row as the golden loan payment instead. A
/// withdrawal of the payment's recognition answers `UnsupportedVersion`, as
/// every other correction route does: a payment changes only by the owner's
/// resolution of its unresolved portion.
#[tokio::test]
async fn cur_038_withdraw_loan_payment() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = world(&dir, Arc::new(DomainPlanner)).await;
    let paid = SourceFacetBindingV1 {
        observation: fixture::id(PAID),
        parse_product: fixture::id(PAID + 1),
        facet: fixture::id(900),
        amount: fixture::amount(-1000),
    };
    let mut adoption = fixture::posted(paid, 38_200, I);
    let day = fixture::date(DAY);
    for item in &mut adoption.legs {
        (item.leg.effective, item.leg.posting) = (day.clone(), day.clone());
    }
    let terms = fixture::TermsMut::terms_mut(&mut adoption);
    for posting in &mut terms.postings {
        (posting.effective, posting.posting) = (day.clone(), day.clone());
    }
    terms.bookkeeping_date = day;
    submit(&mut f, 38_100, OperationV1::AdoptActivity(adoption)).await;
    submit(&mut f, 38_101, withdraw(38_210, 38_203)).await;
    submit(&mut f, 38_102, golden("RecordLoanPayment")).await;
    let body = body(&f, 38_103, withdraw(38_211, RECOGNITION)).await;
    refuses(
        f.service.preview(f.ctx(), body).await,
        ErrorClass::UnsupportedVersion,
    );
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
    whole.ownership_share = SourceValue::Known(Fraction::ONE);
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
    assert_eq!(refused.unwrap_err(), EngineError::refused("command_id"));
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
fn context(n: u32, rows: u32) -> ImportContext {
    ImportContext {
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
            .map(|i| ImportRowIds {
                observation: fixture::id(n + 1 + 3 * i),
                product: fixture::id(n + 2 + 3 * i),
                facet: fixture::id(n + 3 + 3 * i),
            })
            .collect(),
    }
}

/// Publishes `capture` through `PublishImport` as command `n`.
async fn import(f: &mut support::Fixture, n: u128, capture: CaptureBatch) {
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
        let profile = ParserProfile {
            format: ImportFormat::SyntheticCsv,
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
    let OperationV1::RecordFxExchange(request) = &exchange.operation else {
        panic!("an exchange")
    };
    let policy = Some(request.governing_policy.clone());
    commit_from_two_clients(
        &mut f,
        &exchange,
        &[A, E, XU, XE],
        (DecisionKind::Recognition, policy),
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
    assert_eq!(status.remainder.amount().coefficient(), 0);
    // Its one native entry posts each currency against its own control
    // account: A and XU in USD, E and XE in EUR.
    let entry =
        &live.accounting().unwrap().recognitions[&fixture::id::<RecognitionId>(EXCHANGE + 4)];
    let mut posted: Vec<(AccountId, UnitId)> = entry
        .postings
        .iter()
        .map(|p| (p.original.account_id, p.original.amount.unit_id()))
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
    let query = QueryV1::QueryPosition(PositionQueryV1 {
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
        scope: AccountScope {
            accounts: vec![],
            components: vec![support::id(E_COMPONENT)],
        },
    });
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
        id: fixture::id(7400),
        prior_observation: None,
        component: support::id(E_COMPONENT),
        amount: euros,
        as_of: fixture::date("2026-11-10"),
        method: "synthetic statement".into(),
        evidence: vec![],
        ownership_share: SourceValue::Known(Fraction::ONE),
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
    let profile = RatesProfile {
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
    let dollars = Money::new(11_000, 2, fixture::id(1)).unwrap();
    assert_eq!(after.aggregate, AggregateV1::Exact(dollars));
    let [conversion] = after.conversions.as_slice() else {
        panic!("one conversion: {:?}", after.conversions)
    };
    assert_eq!(conversion.observation, published.rates[1].observation);
    assert_eq!(conversion.converted, Some(dollars));

    // A snapshot of B whose one position names no declared security.
    let holdings = include_bytes!("../../../fixtures/fx/holdings-q-2026-11-29.json").to_vec();
    let profile = HoldingsProfile {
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

/// Whole-share security SECA, its unit and its unit catalog, as the golden
/// `DeclareSecurity` declares them.
const SECA: u32 = 6000;
const SECA_UNIT: u32 = 6001;
/// Position P holds SECA on quantity account Q with carrying account K, and
/// position P2 on Q2 with K2. QC is quantity control, DC disposal clearing,
/// G realized gain and T the clearing account a transfer of SECA passes
/// through. Cash moves on the checking account C.
const Q: u32 = 6100;
const K: u32 = 6110;
const QC: u32 = 6120;
const DC: u32 = 6130;
const G: u32 = 6160;
const Q2: u32 = 6180;
const K2: u32 = 6190;
const T: u32 = 6280;
const P: u32 = 6200;
const P2: u32 = 6210;
/// The receipts of the cash rows on C and the quantity row on Q.
const CASH_ROWS: u32 = 8000;
const QUANTITY_ROWS: u32 = 8100;
/// The receipt of the transfer rows, and the base of its family.
const TRANSFER_ROWS: u32 = 7700;
const FAMILY: u32 = 7800;
/// The records each golden command creates. The buy: trade, event, cash
/// and quantity legs, and recognition.
const TRADE: [u32; 5] = [8200, 8201, 8202, 8203, 8204];
/// The lot transfer and its recognition.
const LOT_TRANSFER: [u32; 2] = [9100, 9101];
/// The split, P's adjustment, and P2's cash in lieu event, leg and
/// recognition.
const SPLIT: [u32; 5] = [8500, 8501, 8510, 8511, 8512];
/// The cash in lieu's basis and its recognition.
const BASIS: [u32; 2] = [9000, 9001];
/// The correction, the 2-for-1 split, and P's and P2's adjustments.
const CORRECTION: [u32; 4] = [8600, 8700, 8701, 8711];

/// Account `n` in `unit`, declared with `class` and `origin`.
fn investment_account(
    n: u32,
    unit: u32,
    class: AccountClass,
    origin: AccountOriginV1,
) -> CatalogRequestV1 {
    let mut request = declaration(n, class, origin, 1, "Synthetic investment account");
    request.catalog.unit_id = fixture::id(unit);
    request
}

/// The accounts the investment commands post to, besides C.
fn investment_accounts() -> [CatalogRequestV1; 8] {
    use AccountClass::*;
    let external = AccountOriginV1::External;
    [
        investment_account(Q, SECA_UNIT, Asset, external.clone()),
        investment_account(Q2, SECA_UNIT, Asset, external),
        investment_account(K, 1, Asset, control(ControlRoleV1::InvestmentCarrying)),
        investment_account(K2, 1, Asset, control(ControlRoleV1::InvestmentCarrying)),
        investment_account(
            QC,
            SECA_UNIT,
            Equity,
            control(ControlRoleV1::QuantityControl),
        ),
        investment_account(DC, 1, Equity, control(ControlRoleV1::DisposalClearing)),
        investment_account(G, 1, Income, control(ControlRoleV1::RealizedGain)),
        investment_account(T, SECA_UNIT, Asset, control(ControlRoleV1::Clearing)),
    ]
}

/// Publishes `csv` in `unit` as command `n`, receipt `receipt`.
async fn import_rows(
    f: &mut support::Fixture,
    n: u128,
    receipt: u32,
    csv: &str,
    unit: UnitDefinition,
) {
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
    import(f, n, FileParser::parse(input.unwrap(), profile).unwrap()).await;
}

/// Previews golden command `kind` as command `n` from two clients and
/// commits it once, checking that the preview names `accounts` for
/// `decision`'s kind and creates `records`, and that the decision names
/// `decision`'s policy.
async fn golden_step(
    f: &mut support::Fixture,
    n: u128,
    kind: &str,
    accounts: &[u32],
    decision: (DecisionKind, Option<PolicyReferenceV1>),
    records: &[u32],
) -> OperationV1 {
    let body = body(f, n, golden(kind)).await;
    commit_from_two_clients(f, &body, accounts, decision, records).await;
    body.operation
}

/// The CUR-021 and CUR-022 routes, from the golden commands: a security and
/// a position are declared, P buys 3 shares for 45.00, one share's lot moves
/// to P2, a 3-for-2 split pays cash in lieu of P2's half share, the cash in
/// lieu's basis is adopted, and the split is corrected to 2-for-1. Each
/// command's preview names the accounts it changes, and the encrypted
/// history replays to the same records and postings.
#[tokio::test]
async fn cur_022_wire_investment_commands() {
    use DecisionKind::{Catalog, Correction, Recognition};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cur022.db");
    let (mut f, _) =
        bootstrap_genesis(&path, &[], |_, _, _| {}, Arc::new(DomainPlanner), &[]).await;
    // Both clients read every result under the owner's one grant.
    f.host.shared_grant.store(true, SeqCst);
    let checking = declaration(
        C,
        AccountClass::Asset,
        AccountOriginV1::External,
        1,
        "Synthetic checking",
    );
    submit(&mut f, 22_000, OperationV1::SetAccountCatalog(checking)).await;

    let OperationV1::DeclareSecurity(security) = golden_step(
        &mut f,
        22_001,
        "DeclareSecurity",
        &[],
        (Catalog, None),
        &[SECA + 2, SECA],
    )
    .await
    else {
        panic!("a security declaration")
    };
    for (n, request) in (22_010..).zip(investment_accounts()) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    let OperationV1::DeclarePosition(mut position) = golden_step(
        &mut f,
        22_020,
        "DeclarePosition",
        &[Q, K],
        (Catalog, None),
        &[P],
    )
    .await
    else {
        panic!("a position declaration")
    };
    position.id = fixture::id(P2);
    position.quantity_account = account(Q2);
    position.carrying_account = account(K2);
    submit(&mut f, 22_021, OperationV1::DeclarePosition(position)).await;

    // The rows quote 45.00 and 6.00, which amounts hold without trailing
    // zeros. The service's replay after each commit and the replay at the
    // end show that each route derives its records again from them.
    let cash = "original_id,amount,unit,effective,description\n\
        buy,-45.00,USD,2026-02-02,synthetic buy of 3 SECA\n\
        cash-in-lieu,6.00,USD,2026-04-01,synthetic cash in lieu of 0.5 SECA\n";
    import_rows(&mut f, 22_030, CASH_ROWS, cash, unit(1, "USD")).await;
    let quantity = "original_id,amount,unit,effective,description\n\
        buy,3,SCA,2026-02-02,synthetic buy of 3 SECA\n";
    import_rows(&mut f, 22_031, QUANTITY_ROWS, quantity, security.unit).await;
    let OperationV1::RecordTrade(trade) = golden("RecordTrade") else {
        panic!("a trade")
    };
    golden_step(
        &mut f,
        22_040,
        "RecordTrade",
        &[C, K, Q, QC],
        (Recognition, Some(trade.governing_policy)),
        &TRADE,
    )
    .await;

    // One share leaves Q on 2026-03-02 and reaches Q2 on 2026-03-03.
    let rows = security_transfers::movement_rows(&[
        ("send-x", "2026-03-02", "-1", "SCA"),
        ("receipt-y", "2026-03-03", "1", "SCA"),
    ]);
    publish_relationship_rows(&mut f, TRANSFER_ROWS, rows.clone()).await;
    let family = security_transfers::security_family(
        fixture::id(TRANSFER_ROWS + 1),
        &rows,
        FAMILY,
        &[(Q, 0, SECA_UNIT, T), (Q2, 1, SECA_UNIT, T)],
    );
    submit(&mut f, 22_050, OperationV1::AssociateLegs(family)).await;
    golden_step(
        &mut f,
        22_051,
        "TransferLots",
        &[K, K2],
        (Recognition, None),
        &LOT_TRANSFER,
    )
    .await;

    golden_step(
        &mut f,
        22_060,
        "RecordCorporateAction",
        &[C, Q, QC, DC],
        (Recognition, None),
        &SPLIT,
    )
    .await;
    golden_step(
        &mut f,
        22_061,
        "AdoptDisposalBasis",
        &[DC, K2, G],
        (Recognition, None),
        &BASIS,
    )
    .await;
    golden_step(
        &mut f,
        22_062,
        "CorrectSplit",
        &[C, Q, Q2, QC, DC, K2, G],
        (Correction, None),
        &CORRECTION,
    )
    .await;

    // The correction reverses the cash in lieu and its basis, so P holds 4
    // shares carried at 45.00 less the 15.00 that moved, and P2 holds 2.
    let live = f.state();
    let TemporalValue::Date { civil: through, .. } = fixture::date("2026-04-30") else {
        panic!("a civil date")
    };
    for (position, shares, cost) in [(P, 4, 30), (P2, 2, 15)] {
        let held = InvestmentEngine::holdings(&live, fixture::id(position), through).unwrap();
        let expected = Amount::new(shares, 0, fixture::id(SECA_UNIT)).unwrap();
        assert_eq!(held.quantity.amount(), expected);
        let expected = Amount::new(cost, 0, fixture::id(1)).unwrap();
        assert_eq!(held.carrying.amount(), expected);
    }
    replays_identically(f, &path).await;
}

/// Income account N, where SECA's dividends post, and the receipts of the
/// reinvestment's cash rows on C and its quantity row on Q.
const N: u32 = 6170;
const REINVEST_CASH: u32 = 8300;
const REINVEST_QUANTITY: u32 = 8350;
/// SECA's second revision.
const SECA_REVISION: u32 = 6003;

/// The world for the CUR-021 reinvestment: C, SECA, position P on Q and K,
/// quantity control QC and income account N, with a 15.00 dividend on C on
/// 2026-03-02 and the buy of one share it pays for.
async fn reinvesting(path: &Path) -> support::Fixture {
    use AccountClass::*;
    let (mut f, _) = bootstrap_genesis(path, &[], |_, _, _| {}, Arc::new(DomainPlanner), &[]).await;
    let external = AccountOriginV1::External;
    let checking = declaration(C, Asset, external.clone(), 1, "Synthetic checking");
    submit(&mut f, 21_000, OperationV1::SetAccountCatalog(checking)).await;
    let security = golden("DeclareSecurity");
    let OperationV1::DeclareSecurity(declared) = &security else {
        panic!("a security declaration")
    };
    let seca = declared.unit.clone();
    submit(&mut f, 21_001, security).await;
    let accounts = [
        investment_account(Q, SECA_UNIT, Asset, external),
        investment_account(K, 1, Asset, control(ControlRoleV1::InvestmentCarrying)),
        investment_account(
            QC,
            SECA_UNIT,
            Equity,
            control(ControlRoleV1::QuantityControl),
        ),
        investment_account(N, 1, Income, control(ControlRoleV1::IncomeFlow)),
    ];
    for (n, request) in (21_010..).zip(accounts) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
    }
    submit(&mut f, 21_020, golden("DeclarePosition")).await;
    let cash = "original_id,amount,unit,effective,description\n\
        dividend,15.00,USD,2026-03-02,synthetic SECA dividend\n\
        reinvest,-15.00,USD,2026-03-02,synthetic reinvested dividend\n";
    import_rows(&mut f, 21_030, REINVEST_CASH, cash, unit(1, "USD")).await;
    let quantity = "original_id,amount,unit,effective,description\n\
        reinvest,1,SCA,2026-03-02,synthetic reinvested dividend\n";
    import_rows(&mut f, 21_031, REINVEST_QUANTITY, quantity, seca).await;
    f
}

/// The reinvestment's link, the dividend's adoption, leg, event and
/// recognition, and the buy's trade, event, legs and recognition.
const REINVESTMENT: [u32; 10] = [8400, 8410, 8411, 8412, 8413, 8420, 8421, 8422, 8423, 8424];

/// The sum of the native postings to account `n`.
fn posted_to(state: &DomainState, n: u32) -> Amount {
    let entries = state.accounting().unwrap().recognitions.values();
    let postings = entries.flat_map(|entry| &entry.postings);
    let on = postings.filter(|p| p.original.account_id == account(n));
    on.fold(Amount::new(0, 0, fixture::id(1)).unwrap(), |sum, p| {
        sum.checked_add(&p.original.amount, "amount").unwrap()
    })
}

/// C's position through the service at the head, on 2026-03-31.
async fn c_position(f: &support::Fixture) -> QueryOutputV1 {
    let mut basis = f.basis(f.prefix().await.through);
    let TemporalValue::Date { civil, .. } = fixture::date("2026-03-31") else {
        panic!("a civil date")
    };
    basis.effective_scope.end = Some(civil);
    let query = QueryV1::QueryPosition(PositionQueryV1 {
        basis,
        scope: AccountScope {
            accounts: vec![account(C)],
            components: vec![],
        },
    });
    f.service.query(f.ctx(), query).await.unwrap().output
}

/// CUR-021, from the golden commands: the 15.00 dividend on C buys one SECA
/// share for P in one reinvestment, and SECA's second revision adds a source
/// identifier. A revision that changes SECA's unit has no preview. After a
/// reopen, the service replays both commits and answers C's position as
/// before.
#[tokio::test]
async fn cur_021_wire_reinvest_and_revise_security() {
    use DecisionKind::{Catalog, Recognition};
    let dir = tempfile::tempdir().unwrap();
    let mut f = reinvesting(&dir.path().join("cur021.db")).await;
    // Both clients read every result under the owner's one grant, and the
    // position query names C.
    f.host.shared_grant.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);

    let cash = posted_to(&f.state(), C);
    let OperationV1::RecordReinvestment(request) = golden("RecordReinvestment") else {
        panic!("a reinvestment")
    };
    let policy = Some(request.dividend.governing_policy);
    let accounts = [C, Q, K, QC, N];
    golden_step(
        &mut f,
        21_040,
        "RecordReinvestment",
        &accounts,
        (Recognition, policy),
        &REINVESTMENT,
    )
    .await;
    // The dividend pays for the share, so C's balance does not change.
    assert_eq!(posted_to(&f.state(), C), cash);
    assert_eq!(
        posted_to(&f.state(), N),
        Amount::new(-15, 0, fixture::id(1)).unwrap()
    );

    let OperationV1::ReviseSecurity(revised) = golden_step(
        &mut f,
        21_050,
        "ReviseSecurity",
        &[],
        (Catalog, None),
        &[SECA_REVISION],
    )
    .await
    else {
        panic!("a security revision")
    };
    let OperationV1::DeclareSecurity(declared) = golden("DeclareSecurity") else {
        panic!("a security declaration")
    };
    let state = f.state();
    let revisions: Vec<_> = state.records().revisions(declared.security.id).collect();
    assert_eq!(revisions, [&declared.security, &revised]);

    // The third revision changes the unit, which `revise_security` refuses.
    let mut changed = revised.clone();
    changed.id = fixture::id(SECA_REVISION + 1);
    changed.revision = revised.revision.after(revised.id).unwrap();
    changed.unit_id = fixture::id(1);
    let changed = body(&f, 21_051, OperationV1::ReviseSecurity(changed)).await;
    refuses(f.service.preview(f.ctx(), changed).await, "unit_id");

    let position = c_position(&f).await;
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    assert_eq!(c_position(&f).await, position);
}

/// CUR-019: checking account C holds purchases L1 and L2, adopted from
/// observations O1 and O2 against the fixture's expense account E1, with no
/// organization values. O2 reports the description "Corner Cafe". Each leg
/// is its purchase's ID plus one. Purchase L3, from observation O3, is not
/// adopted yet.
const O1: u32 = 8000;
const O2: u32 = 8010;
const O3: u32 = 8020;
const L1: u32 = 8050;
const L2: u32 = 8100;
const L3: u32 = 8150;
const E1: u32 = 30;
/// Party P and category K, which the golden organization change records,
/// category K2, party P2 and its alias A2. The golden rule R1 sets K on C
/// under golden grant G, and R2 sets K2 on C. `REVOKED` revokes G.
const PARTY: u32 = 600;
const DINING: u32 = 610;
const GROCERIES: u32 = 611;
const CAFE: u32 = 620;
const CAFE_ALIAS: u32 = 621;
const R1: u32 = 660;
const R2: u32 = 661;
const GRANT: u32 = 670;
const REVOKED: u32 = 671;

fn leg(purchase: u32) -> LegId {
    fixture::id(purchase + 1)
}

/// The service, from a genesis that retains O1, O2 and O3, with the
/// fixture's accounts declared and L1 and L2 adopted.
async fn purchases(dir: &tempfile::TempDir) -> support::Fixture {
    purchases_with(dir, Arc::new(DomainPlanner)).await
}

/// `purchases`, with a service that plans with `planner`.
async fn purchases_with(
    dir: &tempfile::TempDir,
    planner: Arc<dyn CommandPlanner>,
) -> support::Fixture {
    let evidence = [
        (O1, "synthetic purchase one"),
        (O2, "synthetic purchase two"),
        (O3, "synthetic purchase three"),
    ];
    let (mut f, _) = bootstrap_genesis(
        &dir.path().join("cur019.db"),
        &evidence.map(|(n, text)| RetainedEvidence {
            n,
            value: -96,
            day: "2026-11-01",
            kind: ObservationKind::Movement,
            text,
        }),
        |n, observation, _| {
            if n == O2 {
                observation.reported_fields.push(ReportedFieldV1 {
                    name: "description".into(),
                    value: SourceValue::Known("Corner Cafe".into()),
                });
            }
        },
        planner,
        &[],
    )
    .await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    for (n, purchase) in (19_000..).zip([L1, L2]) {
        submit(&mut f, n, adopt(purchase)).await;
    }
    f
}

/// The adoption of purchase `purchase` on C, from its observation.
fn adopt(purchase: u32) -> OperationV1 {
    let observation = [(L1, O1), (L2, O2), (L3, O3)]
        .into_iter()
        .find_map(|(p, o)| (p == purchase).then_some(o))
        .unwrap();
    let binding = SourceFacetBindingV1 {
        observation: fixture::id(observation),
        parse_product: fixture::id(observation + 1),
        facet: fixture::id(900),
        amount: fixture::amount(-96),
    };
    OperationV1::AdoptActivity(fixture::posted(binding, purchase, E1))
}

/// The first version of definition `n` of `kind`, named `text`.
fn definition(n: u32, kind: OrganizationKindV1, text: &str) -> OrganizationRecordV1 {
    OrganizationRecordV1 {
        id: fixture::id(n),
        revision: RevisionV1::first(fixture::id(n)),
        kind,
        text: text.into(),
    }
}

fn category(n: u32, text: &str) -> OrganizationRecordV1 {
    definition(n, OrganizationKindV1::Category { parent: None }, text)
}

/// An owner change that records `records` and sets nothing.
fn records(records: Vec<OrganizationRecordV1>) -> OperationV1 {
    OperationV1::SetOrganization(OrganizationChangeV1 {
        records,
        values: vec![],
    })
}

/// An owner change that sets category `to` on `purchases`' legs.
fn categorize(purchases: &[u32], to: u32, action: OverrideActionV1) -> LegValueRequestV1 {
    LegValueRequestV1 {
        field: OrganizationFieldV1::Category,
        legs: purchases.iter().map(|&p| leg(p)).collect(),
        change: ValueChangeV1::Set {
            value: LegValueV1::Definition(fixture::id(to)),
            action,
        },
        adopts: None,
    }
}

/// The skipped, party-change and conflicting purchases a preview lists.
type Lists<'a> = [&'a [u32]; 3];
const NONE: Lists = [&[], &[], &[]];

/// Previews `operation` as command `n`, checks that the preview names
/// `accounts` for an `Organization` decision and lists `lists`, then commits
/// it under an `Organization` decision with a null policy. Returns the
/// preview.
async fn organize(
    f: &mut support::Fixture,
    n: u128,
    operation: OperationV1,
    accounts: &[u32],
    lists: Lists<'_>,
) -> PreviewV1 {
    let body = body(f, n, operation).await;
    let preview = f.service.preview(f.ctx(), body.clone()).await.unwrap();
    let accounts: Vec<AccountId> = accounts.iter().map(|&n| account(n)).collect();
    assert_eq!(preview.approval_scope.accounts, accounts);
    assert_eq!(preview.effects.accounts, accounts);
    assert_eq!(preview.approval_scope.operation, DecisionKind::Organization);
    let legs = |purchases: &[u32]| purchases.iter().map(|&p| leg(p)).collect::<Vec<_>>();
    assert_eq!(
        [&preview.skipped, &preview.party_changes, &preview.conflicts].map(Vec::clone),
        lists.map(legs)
    );
    assert_eq!(
        [
            preview.skipped_count,
            preview.party_changes_count,
            preview.conflicts_count
        ],
        lists.map(|purchases| Count(purchases.len() as u64))
    );
    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.approval(&body))
        .await
        .unwrap();
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(result.effects, preview.effects);
    f.assert_decided(body.command_id, DecisionKind::Organization, None);
    preview
}

/// The category assignments on `purchase`'s leg.
fn assignments(state: &DomainState, purchase: u32) -> Vec<OrganizationAssignmentV1> {
    let on_leg = |a: &&OrganizationAssignmentV1| {
        a.field == OrganizationFieldV1::Category && a.legs == [leg(purchase)]
    };
    let records = state.records();
    records
        .of::<OrganizationAssignmentV1>()
        .filter(on_leg)
        .cloned()
        .collect()
}

/// The rule-sourced category assignments on `purchase`'s leg.
fn ruled(state: &DomainState, purchase: u32) -> Vec<(RuleSourceV1, AssignedValueV1)> {
    assignments(state, purchase)
        .into_iter()
        .filter_map(|a| match (a.source, a.change) {
            (OrganizationSourceV1::Rule(source), ValueChangeV1::Set { value, .. }) => {
                Some((source, value))
            }
            _ => None,
        })
        .collect()
}

/// The category `purchase`'s leg resolves to, and its tier.
fn resolved(state: &DomainState, purchase: u32) -> ResolvedFieldV1 {
    let resolver = OrganizationEngine::resolver(state);
    OrganizationEngine::resolve(&resolver, leg(purchase), OrganizationFieldV1::Category).unwrap()
}

fn known(tier: OrganizationTierV1, category: u32, state: &DomainState, purchase: u32) -> bool {
    matches!(resolved(state, purchase), ResolvedFieldV1::Known { tier: t, value: OrganizationValueV1::Reference(v), .. }
        if t == tier && v == fixture::id(category))
}

#[tokio::test]
async fn cur_019_route_sets_organization() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = purchases(&dir).await;
    let preview = organize(&mut f, 19_100, golden("SetOrganization"), &[C], NONE).await;

    let state = f.state();
    let [assignment] = assignments(&state, L1).try_into().unwrap();
    assert_eq!(assignment.source, OrganizationSourceV1::Owner);
    let mut expected = vec![
        fixture::id::<RecordId>(PARTY),
        fixture::id(DINING),
        assignment.id.into(),
    ];
    expected.sort();
    let mut listed = preview.effects.records.clone();
    listed.sort();
    assert_eq!(listed, expected);
    assert!(known(OrganizationTierV1::Owner, DINING, &state, L1));
    replays_identically(f, &dir.path().join("cur019.db")).await;
}

#[tokio::test]
async fn cur_019_route_preserve_skips_held_legs() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = purchases(&dir).await;
    organize(&mut f, 19_100, golden("SetOrganization"), &[C], NONE).await;

    let preserve = OperationV1::SetOrganization(OrganizationChangeV1 {
        records: vec![category(GROCERIES, "Synthetic groceries")],
        values: vec![categorize(&[L1, L2], GROCERIES, OverrideActionV1::Preserve)],
    });
    let preview = organize(&mut f, 19_101, preserve, &[C], [&[L1], &[], &[]]).await;
    // The preview lists K2 and one assignment, on L2.
    assert_eq!(preview.effects.records.len(), 2);
    let state = f.state();
    assert!(known(OrganizationTierV1::Owner, DINING, &state, L1));
    assert!(known(OrganizationTierV1::Owner, GROCERIES, &state, L2));
}

#[tokio::test]
async fn cur_019_route_lists_party_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = purchases(&dir).await;
    let alias = OrganizationKindV1::Alias {
        party: fixture::id(CAFE),
    };
    let aliased = records(vec![
        definition(CAFE, OrganizationKindV1::Party, "Synthetic corner cafe"),
        definition(CAFE_ALIAS, alias, "Corner Cafe"),
    ]);
    organize(&mut f, 19_100, aliased, &[C], [&[], &[L2], &[]]).await;
}

#[tokio::test]
async fn cur_019_route_sets_rule_and_grant() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = purchases(&dir).await;
    let dining = records(vec![category(DINING, "Synthetic dining")]);
    organize(&mut f, 19_100, dining, &[], NONE).await;

    organize(&mut f, 19_101, golden("SetRule"), &[C], NONE).await;
    let state = f.state();
    for purchase in [L1, L2] {
        let source = RuleSourceV1 {
            rule: fixture::id(R1),
            version: 1,
            grant: None,
        };
        let value = AssignedValueV1::Definition(fixture::id(DINING));
        assert_eq!(ruled(&state, purchase), [(source, value)]);
        assert!(known(
            OrganizationTierV1::AccountRule,
            DINING,
            &state,
            purchase
        ));
    }

    let OperationV1::SetRuleGrant(grant) = golden("SetRuleGrant") else {
        panic!("a rule grant")
    };
    organize(
        &mut f,
        19_102,
        OperationV1::SetRuleGrant(grant.clone()),
        &[C],
        NONE,
    )
    .await;
    let revoked = RuleGrantV1 {
        id: fixture::id(REVOKED),
        revision: grant.revision.after(grant.id).unwrap(),
        ..grant
    };
    organize(
        &mut f,
        19_103,
        OperationV1::SetRuleGrant(revoked),
        &[C],
        NONE,
    )
    .await;
    let state = f.state();
    let grants = state.records().of::<RuleGrantV1>().count();
    assert_eq!(grants, 2);
    assert!(
        state
            .records()
            .find(fixture::id::<RuleGrantId>(GRANT))
            .is_some()
    );
    replays_identically(f, &dir.path().join("cur019.db")).await;
}

#[tokio::test]
async fn cur_019_route_rule_skips_owner_values() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = purchases(&dir).await;
    let owned = OperationV1::SetOrganization(OrganizationChangeV1 {
        records: vec![
            category(DINING, "Synthetic dining"),
            category(GROCERIES, "Synthetic groceries"),
        ],
        values: vec![categorize(&[L1], GROCERIES, OverrideActionV1::Replace)],
    });
    organize(&mut f, 19_100, owned, &[C], NONE).await;

    organize(&mut f, 19_101, golden("SetRule"), &[C], [&[L1], &[], &[]]).await;
    let state = f.state();
    assert!(ruled(&state, L1).is_empty());
    assert_eq!(ruled(&state, L2).len(), 1);
    assert!(known(OrganizationTierV1::Owner, GROCERIES, &state, L1));
    assert!(known(OrganizationTierV1::AccountRule, DINING, &state, L2));
}

#[tokio::test]
async fn cur_019_route_lists_rule_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = purchases(&dir).await;
    let definitions = records(vec![
        category(DINING, "Synthetic dining"),
        category(GROCERIES, "Synthetic groceries"),
    ]);
    organize(&mut f, 19_100, definitions, &[], NONE).await;
    organize(&mut f, 19_101, golden("SetRule"), &[C], NONE).await;

    let OperationV1::SetRule(mut second) = golden("SetRule") else {
        panic!("a rule")
    };
    second.id = fixture::id(R2);
    second.revision = RevisionV1::first(second.id);
    second.adopted_value = fixture::id(GROCERIES);
    let conflicts: Lists = [&[], &[], &[L1, L2]];
    let preview = organize(
        &mut f,
        19_102,
        OperationV1::SetRule(second),
        &[C],
        conflicts,
    )
    .await;
    // The plan holds R2's version alone.
    assert_eq!(preview.effects.records, [fixture::id::<RecordId>(R2)]);
    let state = f.state();
    for purchase in [L1, L2] {
        assert_eq!(ruled(&state, purchase).len(), 1);
    }
}

/// The first of the purchases `Longer` adds. Purchase `i` is `LONG` plus
/// ten times `i`, and its observation is seven more.
const LONG: u32 = 1_000_000;

/// The domain planner, except that it plans a `SetRule` over a copy of the
/// service's state with `self.0` more purchases on C, each carrying the
/// owner's category Groceries. It writes each purchase's observation, event
/// and leg into the copy, and the organization engine sets the category:
/// thousands of adoptions through the service would take minutes.
struct Longer(u32);

impl Longer {
    /// The legs of the purchases `Longer` adds, in leg ID order.
    fn legs(&self) -> Vec<LegId> {
        (0..self.0).map(|i| leg(LONG + 10 * i)).collect()
    }
}

impl CommandPlanner for Longer {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<currents_planning::calendar::CalendarEngine>,
    ) -> Result<service_api::CommandPlan, EngineError> {
        if !matches!(body.operation, OperationV1::SetRule(_)) {
            return DomainPlanner.prepare(body, state, trail, import, calendar);
        }
        let mut longer = state.clone();
        let mut purchases = vec![];
        for i in 0..self.0 {
            let n = LONG + 10 * i;
            let source = fixture::evidence(&mut longer, n + 7, -96, None);
            let request = fixture::posted(source, n, E1);
            let [adopted] = <[_; 1]>::try_from(request.legs).unwrap();
            longer.records_mut().extend([
                AuthoritativeRecordV1::FinancialEvent(request.event),
                AuthoritativeRecordV1::FinancialLeg(adopted.leg),
            ]);
            purchases.push(n);
        }
        let held = OrganizationChangeV1 {
            records: vec![],
            values: vec![categorize(&purchases, GROCERIES, OverrideActionV1::Replace)],
        };
        let held = OrganizationEngine::set(&longer, &held, AuthorityKind::Owner, None)?;
        longer.records_mut().extend(held.plan.records);
        DomainPlanner.prepare(body, &longer, trail, import, calendar)
    }

    fn query(
        &self,
        query: &QueryV1,
        scope: &currents_service::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<currents_protocol::QueryResponseV1, EngineError> {
        DomainPlanner.query(query, scope, state, trail)
    }
}

/// Previews and submits the golden rule on C over `extra` more purchases
/// that carry the owner's category, after the categories are defined.
/// Returns the preview. The rule sets Dining on L1 and L2.
async fn rule_over(dir: &tempfile::TempDir, extra: u32) -> PreviewV1 {
    let mut f = purchases_with(dir, Arc::new(Longer(extra))).await;
    let definitions = records(vec![
        category(DINING, "Synthetic dining"),
        category(GROCERIES, "Synthetic groceries"),
    ]);
    organize(&mut f, 19_100, definitions, &[], NONE).await;
    let body = body(&f, 19_101, golden("SetRule")).await;
    let preview = f.service.preview(f.ctx(), body.clone()).await.unwrap();
    let approval = f.approval(&body);
    let result = f.service.submit(f.ctx(), body, approval).await.unwrap();
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(result.effects, preview.effects);
    let state = f.state();
    for purchase in [L1, L2] {
        assert!(known(
            OrganizationTierV1::AccountRule,
            DINING,
            &state,
            purchase
        ));
    }
    f.service.close().await.unwrap();
    preview
}

#[tokio::test]
async fn cur_019_route_rule_samples_skipped_legs() {
    // The rule skips more legs than one list of an answer may hold.
    let extra = u32::try_from(MAX_COLLECTION_ITEMS).unwrap() + 1;
    let dir = tempfile::tempdir().unwrap();
    let preview = rule_over(&dir, extra).await;
    let legs = Longer(extra).legs();
    assert_eq!(preview.skipped, legs[..PREVIEW_SAMPLE_LEGS]);
    assert_eq!(preview.skipped_count, Count(u64::from(extra)));
    assert!(preview.party_changes.is_empty() && preview.conflicts.is_empty());
    assert_eq!(
        (preview.party_changes_count, preview.conflicts_count),
        (Count(0), Count(0))
    );
    assert!(encode_answer(&ResponseV1::Preview(preview)).is_ok());
}

#[tokio::test]
async fn cur_019_route_rule_lists_every_skipped_leg_of_a_sample() {
    let extra = u32::try_from(PREVIEW_SAMPLE_LEGS).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let preview = rule_over(&dir, extra).await;
    assert_eq!(preview.skipped, Longer(extra).legs());
    assert_eq!(preview.skipped_count, Count(u64::from(extra)));
}

#[tokio::test]
async fn cur_019_route_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = purchases(&dir).await;
    let dining = records(vec![category(DINING, "Synthetic dining")]);
    organize(&mut f, 19_100, dining, &[], NONE).await;
    organize(&mut f, 19_101, golden("SetRule"), &[C], NONE).await;

    let OperationV1::SetRuleGrant(mut unrecorded) = golden("SetRuleGrant") else {
        panic!("a rule grant")
    };
    unrecorded.rule_version = 2;
    let clear = LegValueRequestV1 {
        change: ValueChangeV1::Clear,
        ..categorize(&[L1], DINING, OverrideActionV1::Replace)
    };
    let head = f.prefix().await.through;
    for (n, operation, field) in [
        (19_200, records(vec![]), "values"),
        (
            19_201,
            OperationV1::SetOrganization(OrganizationChangeV1 {
                records: vec![],
                values: vec![clear],
            }),
            "values.change",
        ),
        (
            19_202,
            OperationV1::SetRuleGrant(unrecorded),
            "rule_version",
        ),
    ] {
        let body = body(&f, n, operation).await;
        let refused = refuses(f.service.preview(f.ctx(), body).await, field);
        assert_eq!(refused.class, ErrorClass::InvalidReference);
        assert_eq!(f.prefix().await.through, head);
    }
}

/// The admitted transfer family with category K on its first leg, and the
/// remap that replaces each family leg with the same movement on a fresh
/// leg and moves K to the first leg's replacement: revision 7000, event
/// 7100, legs from 7200, recognitions from 7300, lineages from 7400 and
/// postings from 7500.
fn organized_family_remap() -> (DomainState, AssociationRequestV1) {
    let (state, family) = association_fixtures::transfer_request();
    let state = admission::admitted(&state, &IdentityEngine::associate(&state, &family).unwrap());
    let first = family.legs[0].id;
    let change = OrganizationChangeV1 {
        records: vec![category(DINING, "Synthetic dining")],
        values: vec![LegValueRequestV1 {
            legs: vec![first],
            ..categorize(&[], DINING, OverrideActionV1::Replace)
        }],
    };
    let set = OrganizationEngine::set(&state, &change, AuthorityKind::Owner, None).unwrap();
    let state = admission::admitted(&state, &set.plan);
    let resolver = OrganizationEngine::resolver(&state);
    let owner =
        OrganizationEngine::owner_assignment(&resolver, first, OrganizationFieldV1::Category)
            .unwrap()
            .id;

    let mut next = family.clone();
    next.revision.id = fixture::id(7000);
    next.revision.revision = family.revision.revision.after(family.revision.id).unwrap();
    next.revision.retired_recognitions = family.revision.recognitions.clone();
    next.events[0].id = fixture::id(7100);
    for (n, leg) in (0u32..).zip(&mut next.legs) {
        let old = leg.id;
        leg.id = fixture::id(7200 + n);
        leg.event_id = fixture::id(7100);
        for edge in &mut next.revision.captured_allocations {
            if edge.leg == old {
                edge.leg = leg.id;
            }
        }
        let recognition = &mut next.recognitions[n as usize];
        recognition.id = fixture::id(7300 + n);
        recognition.lineage = fixture::id(7400 + n);
        recognition.leg_ids = vec![leg.id];
        recognition.postings[0].id = fixture::id(7500 + 2 * n);
        recognition.postings[1].id = fixture::id(7501 + 2 * n);
    }
    next.revision.legs = next.legs.iter().map(|l| l.id).collect();
    next.revision.recognitions = next.recognitions.iter().map(|r| r.id).collect();
    next.events[0].legs = next.revision.legs.clone();
    next.remapping = vec![OrganizationRemapV1::Assignment(AssignmentRemapV1 {
        supersedes: owner,
        values: vec![LegAssignedValueV1 {
            leg: next.legs[0].id,
            value: AssignedValueV1::Definition(fixture::id(DINING)),
        }],
    })];
    (state, next)
}

#[test]
fn cur_019_route_remap_names_replacement_accounts() {
    let (state, remap) = organized_family_remap();
    let replacement = remap.legs[0].clone();
    let body = CommandBodyV1 {
        protocol_version: ProtocolVersion,
        dataset_id: support::id(1000),
        command_id: support::id(19_300),
        expected_head: state.through(),
        operation: OperationV1::AssociateLegs(remap),
    };
    let trail = AuditTrail::verified(&state).unwrap();
    let plan = DomainPlanner
        .prepare(&body, &state, &trail, None, None)
        .unwrap();
    // The plan moves K to the replacement leg, which only the plan writes,
    // and the approval scope names that leg's account.
    let moved = plan.decision_plan.records.iter().any(|r| {
        matches!(r, AuthoritativeRecordV1::OrganizationAssignment(a) if a.legs == [replacement.id])
    });
    assert!(moved);
    assert!(
        plan.approval_scope
            .accounts
            .contains(&replacement.account_id)
    );
}

/// Rule R3, below R1 in ID order, sets tag T3 on C under grant G3.
const WEEKDAY: u32 = 630;
const R3: u32 = 650;
const TAGGED: u32 = 680;

/// The service from `purchases_with`, with K defined, the golden rule R1
/// set, and, when `granted`, the golden grant G.
async fn ruled_purchases(
    dir: &tempfile::TempDir,
    planner: Arc<dyn CommandPlanner>,
    granted: bool,
) -> support::Fixture {
    let mut f = purchases_with(dir, planner).await;
    organize_rule(&mut f, 19_100, granted).await;
    f
}

/// Defines K, sets the golden rule R1 on C and, when `granted`, grants it,
/// as commands from `n`.
async fn organize_rule(f: &mut support::Fixture, n: u128, granted: bool) {
    let dining = records(vec![category(DINING, "Synthetic dining")]);
    organize(f, n, dining, &[], NONE).await;
    organize(f, n + 1, golden("SetRule"), &[C], NONE).await;
    if granted {
        organize(f, n + 2, golden("SetRuleGrant"), &[C], NONE).await;
    }
}

/// The command ID of `rule`'s commit after owner command `owner`.
fn rule_command(owner: CommandId, rule: u32) -> CommandId {
    use sha2::Digest as _;
    let mut hash = sha2::Sha256::new();
    hash.update(b"currents/rule-command/v1\0");
    hash.update(owner.uuid().as_bytes());
    hash.update(fixture::id::<RuleId>(rule).uuid().as_bytes());
    let digest: [u8; 32] = hash.finalize().into();
    let bytes: [u8; 16] = digest[..16].try_into().unwrap();
    CommandId::new(uuid::Builder::from_custom_bytes(bytes).into_uuid()).unwrap()
}

/// The rule commit's command body: rule `rule` on L3's leg, after owner
/// command `owner`, at `head`.
fn rule_body(f: &support::Fixture, owner: CommandId, rule: u32, head: CommitSeq) -> CommandBodyV1 {
    CommandBodyV1 {
        command_id: rule_command(owner, rule),
        expected_head: head,
        operation: OperationV1::AdoptRuleValues(RuleAdoptionRequestV1 {
            rule: fixture::id(rule),
            legs: vec![leg(L3)],
        }),
        ..f.body(1)
    }
}

/// A visit that commits `adopted` as command `command_id` at `commit`.
fn committed(rule: u32, command_id: CommandId, commit: CommitSeq, adopted: &[u32]) -> RuleRunV1 {
    RuleRunV1 {
        rule: fixture::id(rule),
        command_id: Some(command_id),
        commit: Some(commit),
        adopted: adopted.iter().map(|&p| leg(p)).collect(),
        proposals: vec![],
        error: None,
    }
}

/// A visit that commits nothing.
fn uncommitted(rule: u32, proposals: &[u32], error: Option<ErrorClass>) -> RuleRunV1 {
    RuleRunV1 {
        rule: fixture::id(rule),
        command_id: None,
        commit: None,
        adopted: vec![],
        proposals: proposals.iter().map(|&p| leg(p)).collect(),
        error,
    }
}

/// The one decision of command `command`.
fn decision(state: &DomainState, command: CommandId) -> DecisionEnvelopeV1 {
    let decisions = state.records();
    let mut of = decisions
        .of::<DecisionEnvelopeV1>()
        .filter(|d| d.command_id == command);
    let decision = of.next().expect("a decision").clone();
    assert_eq!(of.next(), None);
    decision
}

#[tokio::test]
async fn cur_019_rule_run_adopts_granted_values() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = ruled_purchases(&dir, Arc::new(DomainPlanner), true).await;
    let head = f.prefix().await.through;

    let result = submit(&mut f, 19_200, adopt(L3)).await;
    let owner = result.command_id;
    let adoption = CommitSeq(head.0 + 1);
    let ruled_at = CommitSeq(head.0 + 2);
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(result.commit, Some(adoption));
    let rule_command = rule_command(owner, R1);
    assert_eq!(
        result.rule_runs,
        [committed(R1, rule_command, ruled_at, &[L3])]
    );
    assert_eq!(f.prefix().await.through, ruled_at);

    let state = f.state();
    let [assignment] = assignments(&state, L3).try_into().unwrap();
    let source = RuleSourceV1 {
        rule: fixture::id(R1),
        version: 1,
        grant: Some(fixture::id(GRANT)),
    };
    assert_eq!(assignment.source, OrganizationSourceV1::Rule(source));
    assert!(known(OrganizationTierV1::AccountRule, DINING, &state, L3));
    let decision = decision(&state, rule_command);
    let body = rule_body(&f, owner, R1, adoption);
    assert_eq!(decision.commit, ruled_at);
    assert_eq!(decision.decision_type, DecisionKind::Organization);
    assert_eq!(decision.authority, AuthorityKind::StandingRule);
    assert_eq!(decision.actor, f.ctx().authenticated_client);
    assert_eq!(decision.grant_id, None);
    assert_eq!(decision.policy, None);
    assert_eq!(decision.command_digest, command_digest(&body).unwrap());
    assert_eq!(decision.adopted_result, [RecordId::from(assignment.id)]);
    replays_identically(f, &dir.path().join("cur019.db")).await;
}

#[tokio::test]
async fn cur_019_rule_run_proposes_uncovered_legs() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = ruled_purchases(&dir, Arc::new(DomainPlanner), false).await;
    let head = f.prefix().await.through;

    let result = submit(&mut f, 19_200, adopt(L3)).await;
    assert_eq!(result.commit, Some(CommitSeq(head.0 + 1)));
    assert_eq!(result.rule_runs, [uncommitted(R1, &[L3], None)]);
    assert_eq!(f.prefix().await.through, CommitSeq(head.0 + 1));
    assert!(ruled(&f.state(), L3).is_empty());
    // The history stores the result with no rule runs.
    let lookup = f
        .service
        .command_result(f.ctx(), result.command_id, result.digest)
        .await
        .unwrap();
    assert_eq!(lookup.state, CommandState::Committed);
    assert!(lookup.rule_runs.is_empty());
}

#[tokio::test]
async fn cur_019_rule_run_follows_rule_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = ruled_purchases(&dir, Arc::new(DomainPlanner), true).await;
    let tag = OrganizationKindV1::Tag { parent: None };
    let weekday = records(vec![definition(WEEKDAY, tag, "Synthetic weekday")]);
    organize(&mut f, 19_103, weekday, &[], NONE).await;
    let OperationV1::SetRule(mut tagging) = golden("SetRule") else {
        panic!("a rule")
    };
    tagging.id = fixture::id(R3);
    tagging.revision = RevisionV1::first(tagging.id);
    tagging.field = OrganizationFieldV1::Tag;
    tagging.adopted_value = fixture::id(WEEKDAY);
    organize(&mut f, 19_104, OperationV1::SetRule(tagging), &[C], NONE).await;
    let OperationV1::SetRuleGrant(mut grant) = golden("SetRuleGrant") else {
        panic!("a rule grant")
    };
    grant.id = fixture::id(TAGGED);
    grant.revision = RevisionV1::first(grant.id);
    grant.rule_id = fixture::id(R3);
    grant.operation_kinds = vec![OrganizationFieldV1::Tag];
    organize(&mut f, 19_105, OperationV1::SetRuleGrant(grant), &[C], NONE).await;
    let head = f.prefix().await.through;

    let result = submit(&mut f, 19_200, adopt(L3)).await;
    let owner = result.command_id;
    let tagged_at = CommitSeq(head.0 + 2);
    let categorized_at = CommitSeq(head.0 + 3);
    assert_eq!(
        result.rule_runs,
        [
            committed(R3, rule_command(owner, R3), tagged_at, &[L3]),
            committed(R1, rule_command(owner, R1), categorized_at, &[L3]),
        ]
    );
    assert_eq!(f.prefix().await.through, categorized_at);
    let state = f.state();
    assert_eq!(decision(&state, rule_command(owner, R3)).commit, tagged_at);
    assert_eq!(
        decision(&state, rule_command(owner, R1)).commit,
        categorized_at
    );
    assert!(known(OrganizationTierV1::AccountRule, DINING, &state, L3));
}

#[tokio::test]
async fn cur_019_rule_run_after_loan_payment() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = world(&dir, Arc::new(DomainPlanner)).await;
    organize_rule(&mut f, 24_100, true).await;
    let head = f.prefix().await.through;

    let result = submit(&mut f, 24_200, golden("RecordLoanPayment")).await;
    let owner = result.command_id;
    let ruled_at = CommitSeq(head.0 + 2);
    let cash = fixture::id::<LegId>(CASH_LEG);
    assert_eq!(
        result.rule_runs,
        [RuleRunV1 {
            adopted: vec![cash],
            ..committed(R1, rule_command(owner, R1), ruled_at, &[])
        }]
    );
    let state = f.state();
    let on_cash: Vec<_> = state
        .records()
        .of::<OrganizationAssignmentV1>()
        .filter(|a| a.legs == [cash])
        .collect();
    let [assignment] = on_cash.as_slice() else {
        panic!("one assignment on the cash leg")
    };
    let source = RuleSourceV1 {
        rule: fixture::id(R1),
        version: 1,
        grant: Some(fixture::id(GRANT)),
    };
    assert_eq!(assignment.source, OrganizationSourceV1::Rule(source));
}

/// The domain planner, except that it refuses every rule adoption.
struct RefusesAdoption;

impl CommandPlanner for RefusesAdoption {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<currents_planning::calendar::CalendarEngine>,
    ) -> Result<service_api::CommandPlan, EngineError> {
        if matches!(body.operation, OperationV1::AdoptRuleValues(_)) {
            return Err(EngineError {
                class: ErrorClass::IntegrityFailure,
                affected_scope: vec![],
                field: None,
                next_action: SafeNextAction::Recover,
                detail: None,
            });
        }
        DomainPlanner.prepare(body, state, trail, import, calendar)
    }

    fn query(
        &self,
        query: &QueryV1,
        scope: &currents_service::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<currents_protocol::QueryResponseV1, EngineError> {
        DomainPlanner.query(query, scope, state, trail)
    }
}

#[tokio::test]
async fn cur_019_rule_run_failure_keeps_owner_commit() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = ruled_purchases(&dir, Arc::new(RefusesAdoption), true).await;
    let head = f.prefix().await.through;

    let result = submit(&mut f, 19_200, adopt(L3)).await;
    let adoption = CommitSeq(head.0 + 1);
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(result.commit, Some(adoption));
    assert_eq!(
        result.rule_runs,
        [uncommitted(R1, &[], Some(ErrorClass::IntegrityFailure))]
    );
    assert_eq!(f.prefix().await.through, adoption);
    assert!(ruled(&f.state(), L3).is_empty());
}

#[tokio::test]
async fn cur_019_clients_cannot_send_rule_adoption() {
    let dir = tempfile::tempdir().unwrap();
    let f = ruled_purchases(&dir, Arc::new(DomainPlanner), true).await;
    let head = f.prefix().await.through;
    let body = rule_body(&f, support::id(19_200), R1, head);

    let preview = f.service.preview(f.ctx(), body.clone()).await;
    refuses(preview, ErrorClass::Unauthorized);
    let auth = f.auth(Some("synthetic-approval".into()));
    refuses(
        f.service.submit(f.ctx(), body, auth).await,
        ErrorClass::Unauthorized,
    );
    assert_eq!(f.prefix().await.through, head);
}

/// CUR-038: R1's second version, which sets K2; the rule built from it at
/// another priority; and the rules whose predicates are too long for one
/// page to hold all of them. Each big rule's predicate takes about 300 KiB,
/// so a page holds the two small rules and two big ones.
const R1_V2: u32 = 6901;
const PRIORITIZED: u32 = 6902;
const BIG_RULES: [u32; 3] = [6912, 6911, 6913];

/// One page of `listing` at commit `through`, after `cursor`.
async fn rules_at(
    f: &support::Fixture,
    through: CommitSeq,
    listing: RulesListingV1,
    cursor: Option<String>,
) -> Result<RulesPageV1, EngineError> {
    let query = QueryV1::QueryRules(RulesQueryV1 {
        basis: f.basis(through),
        listing,
        page_cursor: cursor,
    });
    let QueryOutputV1::Rules(page) = f.service.query(f.ctx(), query).await?.output else {
        panic!("a rules page")
    };
    Ok(page)
}

/// Commits `operation` as command `n`.
async fn commit(f: &mut support::Fixture, n: u128, operation: OperationV1) {
    let result = submit(f, n, operation).await;
    assert_eq!(result.state, CommandState::Committed);
}

#[tokio::test]
async fn cur_038_rules_query() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = purchases(&dir).await;
    let categories = records(vec![
        category(DINING, "Synthetic dining"),
        category(GROCERIES, "Synthetic groceries"),
    ]);
    commit(&mut f, 38_100, categories).await;
    let OperationV1::SetRule(first) = golden("SetRule") else {
        panic!("a rule")
    };
    commit(&mut f, 38_101, OperationV1::SetRule(first.clone())).await;
    let second = RuleDefinitionV1 {
        id: fixture::id(R1_V2),
        revision: first.revision.after(first.id).unwrap(),
        adopted_value: fixture::id(GROCERIES),
        ..first
    };
    commit(&mut f, 38_102, OperationV1::SetRule(second.clone())).await;
    let OperationV1::SetRuleGrant(golden_grant) = golden("SetRuleGrant") else {
        panic!("a rule grant")
    };
    let grant = RuleGrantV1 {
        rule_version: 2,
        ..golden_grant
    };
    commit(&mut f, 38_103, OperationV1::SetRuleGrant(grant.clone())).await;
    let head = f.prefix().await.through;

    // Each listing holds its current revisions and leaves the other list
    // empty.
    let empty = RulesPageV1 {
        rules: vec![],
        grants: vec![],
        next_cursor: None,
    };
    let rules = rules_at(&f, head, RulesListingV1::Rules, None)
        .await
        .unwrap();
    assert_eq!(
        rules,
        RulesPageV1 {
            rules: vec![second.clone()],
            ..empty.clone()
        }
    );
    assert_eq!(second.revision.version, 2);
    let grants = rules_at(&f, head, RulesListingV1::Grants, None).await;
    assert_eq!(
        grants.unwrap(),
        RulesPageV1 {
            grants: vec![grant.clone()],
            ..empty.clone()
        }
    );

    // A rule built from the listed rule with a new priority commits. A rule
    // revision keeps its priority, so the new priority makes a new rule.
    let listed = rules.rules[0].clone();
    let prioritized = RuleDefinitionV1 {
        id: fixture::id(PRIORITIZED),
        revision: RevisionV1::first(fixture::id(PRIORITIZED)),
        priority: listed.priority + 1,
        ..listed
    };
    commit(&mut f, 38_104, OperationV1::SetRule(prioritized.clone())).await;

    // The grants listing gives the grant's revoking revision.
    let revoked = RuleGrantV1 {
        id: fixture::id(REVOKED),
        revision: grant.revision.after(grant.id).unwrap(),
        ..grant
    };
    commit(&mut f, 38_105, OperationV1::SetRuleGrant(revoked.clone())).await;
    let head = f.prefix().await.through;
    let grants = rules_at(&f, head, RulesListingV1::Grants, None).await;
    assert_eq!(grants.unwrap().grants, [revoked]);

    // Over more rules than one page holds, the cursor gives the rest in ID
    // order with no repeats. The big rules commit out of ID order.
    let mut big = vec![];
    for (n, id) in (38_110..).zip(BIG_RULES) {
        let rule = RuleDefinitionV1 {
            id: fixture::id(id),
            revision: RevisionV1::first(fixture::id(id)),
            predicate: vec![ReportedFieldV1 {
                name: "description".into(),
                value: SourceValue::Known(format!("{id}").repeat(75 * 1024)),
            }],
            ..prioritized.clone()
        };
        commit(&mut f, n, OperationV1::SetRule(rule.clone())).await;
        big.push(rule);
    }
    big.sort_by_key(|rule| rule.id);
    let head = f.prefix().await.through;
    let first_page = rules_at(&f, head, RulesListingV1::Rules, None).await;
    let first_page = first_page.unwrap();
    let cursor = first_page.next_cursor.clone().expect("a second page");
    let rest = rules_at(&f, head, RulesListingV1::Rules, Some(cursor.clone())).await;
    let rest = rest.unwrap();
    assert_eq!(rest.next_cursor, None);
    assert!(rest.grants.is_empty());
    let listed: Vec<RuleDefinitionV1> = first_page.rules.into_iter().chain(rest.rules).collect();
    let expected: Vec<RuleDefinitionV1> = [second, prioritized].into_iter().chain(big).collect();
    assert_eq!(listed, expected);
    // A cursor from one listing is refused in the other.
    refuses(
        rules_at(&f, head, RulesListingV1::Grants, Some(cursor)).await,
        "page_cursor",
    );

    // A session bound with the owner's agent grant, as an MCP session is,
    // reads only the accounts the grant names, so it may not list rules.
    let agent = SetAgentAccessV1 {
        prior_version: None,
        reads: AgentReadsV1::Accounts(vec![account(C)]),
        proposals: false,
    };
    commit(&mut f, 38_120, OperationV1::SetAgentAccess(agent)).await;
    let scope = f.service.agent_scope().await.unwrap();
    let service_api::AccountsV1::Only(accounts) = scope.accounts else {
        panic!("an agent grant reads only the accounts it names")
    };
    *f.host.read_scope.lock().unwrap() =
        service_api::ReadScope::Accounts(accounts.into_iter().collect());
    let head = f.prefix().await.through;
    refuses(
        rules_at(&f, head, RulesListingV1::Rules, None).await,
        ErrorClass::Unauthorized,
    );
}
