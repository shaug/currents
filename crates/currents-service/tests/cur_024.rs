//! CUR-024 manual observations and loan payments through the encrypted
//! service, from their golden wire commands (ruling G2 on #33).
use currents_protocol::{CommandBodyV1, OperationV1, RequestContext};
// The lifecycle support names the service crate this way.
use currents_service as service_api;
use currents_types::{
    accounting::FrozenEntryV1,
    commands::{CommandResultV1, CommandState, NativeHead},
    errors::ErrorClass,
    evidence::ObservationKind,
    ids::{AccountId, CommitSeq, Digest, RecognitionId, RecordId},
    ledger::{AccountClass, DecisionKind, NormalSign},
    policy::{OwnershipShareV1, OwnershipV1},
    recognition::{AccountOriginV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1},
    records::AuthoritativeRecordV1,
    state::{DomainState, Records},
    time::SourceValue,
};
use std::sync::atomic::Ordering::SeqCst;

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

/// A service that starts from the dataset bootstrap and one import of the
/// bank row that pays the loan, then declares the six accounts.
async fn world(dir: &tempfile::TempDir) -> (support::Fixture, NativeHead) {
    let (mut f, empty) = bootstrap_with_evidence(
        &dir.path().join("cur024.db"),
        &[RetainedEvidence {
            n: PAID,
            value: -1000,
            day: DAY,
            kind: ObservationKind::Movement,
            text: "synthetic loan payment from checking",
        }],
    )
    .await;
    for (n, request) in (24_000..).zip(declarations()) {
        submit(&mut f, n, OperationV1::SetAccountCatalog(request)).await;
        refresh_financial(&mut f, None).await;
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
    refresh_financial(f, None).await;
    result
}

/// The head, domain records and frozen native entries of a state.
type Replayed = (
    CommitSeq,
    Digest,
    Records,
    std::collections::BTreeMap<RecognitionId, Vec<FrozenEntryV1>>,
);
fn replayed(state: &DomainState) -> Replayed {
    let index = state.accounting().unwrap();
    (
        state.through(),
        state.domain_digest(),
        state.records().clone(),
        index.recognitions.clone(),
    )
}

#[tokio::test]
async fn cur_024_wire_commands() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, empty) = world(&dir).await;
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

    let live = f.service.verified_projection().unwrap();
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
    f.service.close().await.unwrap();
    let store = open(&dir.path().join("cur024.db")).await;
    let witness = open(&dir.path().join("witness.db")).await;
    let rebuilt = replay::replay_through(&store.history(), live.through(), &witness).await;
    witness.close().await.unwrap();
    store.close().await.unwrap();
    assert_eq!(replayed(&rebuilt), replayed(&live));
    assert_eq!(
        rebuilt.accounting().unwrap().prefix.native_head,
        live.accounting().unwrap().prefix.native_head
    );
    assert_ne!(live.accounting().unwrap().prefix.native_head, empty);
}

#[tokio::test]
async fn cur_024_wire_commands_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = world(&dir).await;
    let state = refresh_financial(&mut f, None).await;
    let counting = std::sync::Arc::new(Counting {
        inner: currents_service::DomainPlanner::new(state, None),
        prepared: std::sync::atomic::AtomicUsize::new(0),
    });
    f.planner.set(counting.clone());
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
    assert_eq!(counting.prepared.load(SeqCst), 0);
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
