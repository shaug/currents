//! CUR-040 read scopes: a session whose capability names accounts reads
//! history and reports as if the household held only those accounts, and
//! every query kind that does not filter by account answers `unauthorized`. Each test
//! builds two synthetic datasets that agree on visible account A and differ
//! on hidden account B.
use currents_domain::{history::HistoryEngine, reports::ReportEngine};
use currents_protocol::{
    HistoryQueryV1, OperationV1, QueryOutputV1, QueryResponseV1, QueryV1, ReportQueryV1,
};
use currents_service::{self as service_api, ReadScope};
use currents_types::{
    associations::{AssociationRequestV1, AssociationRevisionV1, RelationshipSourceRowV1},
    errors::{EngineError, ErrorClass, SafeNextAction},
    evidence::{ObservationKind, RelationshipKind},
    ids::{AccountId, CommitSeq, RecordId},
    queries::{
        DirectoryRequestV1, HistoryFilterV1, HistoryListingV1, RefundDatingV1, ReportGroupV1,
        ReportGroupingV1, ReportKindV1, ReportRequestV1, ReportResponseV1,
    },
    recognition::SourceFacetBindingV1,
    records::RevisionV1,
    time::DateScope,
};
use fixture::TermsMut;
use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;

#[path = "../../currents-domain/tests/support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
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
#[path = "../../currents-domain/tests/support/transfers.rs"]
#[allow(dead_code)]
mod transfers;
use refusal::refuses;
use support::Fixture;
use support_financial::*;

/// The visible account and the hidden one.
const A: u32 = 10;
const B: u32 = 60;
/// The records on B: its account, its two legs, the observation of its own
/// leg, that leg's adoption and both legs' recognitions.
const ON_B: [u32; 7] = [B, 341, 3002, 240, 340, 343, 3011];

/// A dataset whose commands, IDs and order are the same for each
/// `variant`: November legs of −40 and 25 on A and one on B, a December
/// refund of 15 on A, a refund family of A's −40 purchase, that refund and
/// B's leg, and a transfer of 100 from A to B. B's own leg differs by
/// variant in amount and text.
async fn dataset(path: &Path, variant: usize) -> Fixture {
    let text = ["synthetic payee one", "synthetic payee two"][variant];
    let legs = [
        (200, -40, A, "synthetic grocery", "2026-11-01"),
        (220, 25, A, "synthetic paycheck", "2026-11-01"),
        (240, [10, 12][variant], B, text, "2026-11-01"),
        (260, 15, A, "synthetic refund", "2026-12-03"),
    ];
    let evidence = legs.map(|(n, value, _, text, day)| RetainedEvidence {
        n,
        value,
        day,
        kind: ObservationKind::Movement,
        text,
    });
    let (mut f, _) = bootstrap_with_evidence(path, &evidence).await;
    let (template, _) = association_fixtures::transfer_request();
    declare_template(&mut f, &template).await;
    let mut policy = None;
    for (n, value, account, _, day) in legs {
        let binding = SourceFacetBindingV1 {
            observation: fixture::id(n),
            parse_product: fixture::id(n + 1),
            facet: fixture::id(900),
            amount: fixture::amount(value),
        };
        let mut request = fixture::posted(binding, n + 100, 30);
        let leg = &mut request.legs[0].leg;
        leg.account_id = fixture::id(account);
        (leg.effective, leg.posting) = (fixture::date(day), fixture::date(day));
        let terms = request.terms_mut();
        terms.postings[0].account_id = fixture::id(account);
        terms.bookkeeping_date = fixture::date(day);
        for posting in &mut terms.postings {
            (posting.effective, posting.posting) = (fixture::date(day), fixture::date(day));
        }
        policy = Some(request.governing_policy.clone());
        let operation = OperationV1::AdoptActivity(request);
        submit(&mut f, 30_000 + u128::from(n), operation).await;
    }
    let refunds = AssociationRevisionV1 {
        id: fixture::id(9100),
        revision: RevisionV1::first(fixture::id(9100)),
        kind: RelationshipKind::Refund,
        legs: [301, 361, 341].map(fixture::id).to_vec(),
        allocations: vec![],
        captured_allocations: vec![],
        recognitions: vec![],
        residuals: vec![],
        superseded_adoptions: vec![],
        survivor: None,
        retired_recognitions: vec![],
        interpretation: fixture::interpretation(),
        governing_policy: policy.unwrap(),
    };
    let link = AssociationRequestV1 {
        revision: refunds,
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    };
    submit(&mut f, 41_000, OperationV1::AssociateLegs(link)).await;
    let row = |record: &str, amount: &str| {
        serde_json::json!({"source_record": record, "source_revision": "original",
            "prior_revision": null, "status": "Posted", "effective": "2026-11-02",
            "facets": [{"lineage": "principal", "role": "Movement", "group": "transfer-1",
                "amount": amount, "unit": "USD"}]})
    };
    let rows: Vec<RelationshipSourceRowV1> = serde_json::from_value(serde_json::json!([
        row("send", "-100"),
        row("receive", "100")
    ]))
    .unwrap();
    publish_relationship_rows(&mut f, 1500, rows.clone()).await;
    let transfer = transfers::clearing_family(fixture::id(1501), &rows, 3000, &[(A, 0), (B, 1)]);
    submit(&mut f, 40_000, OperationV1::AssociateLegs(transfer)).await;
    f
}

/// Both datasets, each with a session that reads `scope` and may name any
/// account or record.
async fn datasets(dir: &Path, scope: &ReadScope) -> [Fixture; 2] {
    let mut sets = Vec::new();
    for variant in 0..2 {
        let f = dataset(&dir.join(format!("{variant}.db")), variant).await;
        *f.host.read_scope.lock().unwrap() = scope.clone();
        f.host.every_account.store(true, SeqCst);
        f.host.every_record.store(true, SeqCst);
        sets.push(f);
    }
    sets.try_into().ok().unwrap()
}

fn only_a() -> ReadScope {
    ReadScope::Accounts([fixture::id(A)].into())
}

fn head(f: &Fixture) -> CommitSeq {
    f.state().through()
}

/// November 2026 by effective date.
fn november() -> DateScope {
    serde_json::from_value(serde_json::json!(
        {"start": "2026-11-01", "end": "2026-11-30", "basis": "Effective"}
    ))
    .unwrap()
}

fn history_filter(listing: HistoryListingV1, accounts: Vec<AccountId>) -> HistoryFilterV1 {
    HistoryFilterV1 {
        listing,
        accounts,
        components: vec![],
        parties: vec![],
        categories: vec![],
        tags: vec![],
        dates: november(),
        page_cursor: None,
    }
}

fn history(f: &Fixture, accounts: Vec<AccountId>) -> QueryV1 {
    QueryV1::QueryHistory(HistoryQueryV1 {
        basis: f.basis(head(f)),
        filter: history_filter(HistoryListingV1::Legs, accounts),
    })
}

/// `query`, a report, with refunds restated at their purchases' dates.
fn restated(mut query: QueryV1) -> QueryV1 {
    if let QueryV1::QueryReport(report) = &mut query {
        report.request.refunds = RefundDatingV1::Restated;
    }
    query
}

fn report(f: &Fixture, kind: ReportKindV1, accounts: Vec<AccountId>) -> QueryV1 {
    QueryV1::QueryReport(ReportQueryV1 {
        basis: f.basis(head(f)),
        request: ReportRequestV1 {
            kind,
            accounts,
            dates: november(),
            refunds: RefundDatingV1::ActualDate,
            page_cursor: None,
        },
    })
}

/// Every report kind.
fn kinds() -> [ReportKindV1; 6] {
    use ReportGroupingV1::{Account, Category, Party};
    [
        ReportKindV1::SpendingByParty,
        ReportKindV1::SpendingByCategory,
        ReportKindV1::CashFlowByAccount,
        ReportKindV1::MonthlyTrend(Party),
        ReportKindV1::MonthlyTrend(Category),
        ReportKindV1::MonthlyTrend(Account),
    ]
}

/// The report `output` holds.
fn rows(output: QueryOutputV1) -> ReportResponseV1 {
    let QueryOutputV1::Report(page) = output else {
        panic!("a report page")
    };
    page
}

/// The outflow, inflow and leg count of `page`'s one row, of `group`.
fn only_row(page: &ReportResponseV1, group: ReportGroupV1) -> (i128, i128, u64) {
    let [row] = page.rows.as_slice() else {
        panic!("one row: {page:?}")
    };
    assert_eq!(row.group, group);
    (
        row.outflow.coefficient(),
        row.inflow.coefficient(),
        row.legs.into(),
    )
}

async fn answer(f: &Fixture, query: QueryV1) -> Result<QueryResponseV1, EngineError> {
    f.service.query(f.ctx(), query).await
}

/// The answer to `query` on each dataset, which must be the same JSON on
/// both and name no record on B.
async fn same_on_both(sets: &[Fixture; 2], query: impl Fn(&Fixture) -> QueryV1) -> QueryOutputV1 {
    let mut answers = Vec::new();
    for f in sets {
        let response = answer(f, query(f)).await.unwrap();
        answers.push((serde_json::to_string(&response).unwrap(), response));
    }
    assert_eq!(answers[0].0, answers[1].0);
    for n in ON_B {
        let uuid = fixture::id::<RecordId>(n).to_string();
        assert!(!answers[0].0.contains(&uuid), "{uuid} in {}", answers[0].0);
    }
    answers.remove(0).1.output
}

/// The error of `query`, which names `account`, without that account.
async fn naming(f: &Fixture, query: QueryV1, account: AccountId) -> EngineError {
    let mut error = refuses(answer(f, query).await, "accounts");
    let named = RecordId::new(account.uuid()).unwrap();
    assert_eq!(std::mem::take(&mut error.affected_scope), [named]);
    error
}

/// The `QueryV1` vector of `kind` from the contract fixtures, read at `f`'s
/// head.
fn vector(f: &Fixture, kind: &str) -> QueryV1 {
    let vectors: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../../fixtures/contracts/v1/queries.json")).unwrap();
    let mut query = vectors.into_iter().find(|q| q["kind"] == kind).unwrap();
    query["value"]["basis"] = serde_json::to_value(f.basis(head(f))).unwrap();
    serde_json::from_value(query).unwrap()
}

#[tokio::test]
async fn cur_040_1() {
    let dir = tempfile::tempdir().unwrap();
    let sets = datasets(dir.path(), &only_a()).await;
    let a: AccountId = fixture::id(A);

    // History lists A's legs and the transfer's leg on A, and nothing on B.
    let QueryOutputV1::History(page) = same_on_both(&sets, |f| history(f, vec![])).await else {
        panic!("a history page")
    };
    let legs: Vec<_> = page.items.iter().map(|i| (i.account, i.leg)).collect();
    let on_a = |n: u32| (a, fixture::id(n));
    assert_eq!(legs, [on_a(301), on_a(321), on_a(3001)]);

    // Each report reads only A. The account report's net is the sum of A's
    // listed legs, and the transfer's leg on A counts as an outflow.
    for kind in kinds() {
        same_on_both(&sets, |f| report(f, kind, vec![])).await;
    }
    let cash = rows(same_on_both(&sets, |f| report(f, kinds()[2], vec![])).await);
    assert_eq!(cash.disclosure.accounts, [a]);
    assert_eq!(only_row(&cash, ReportGroupV1::Account(a)), (-140, 25, 3));
    let listed: i128 = (page.items.iter())
        .map(|i| match i.amount {
            currents_types::time::SourceValue::Known(amount) => amount.coefficient(),
            _ => panic!("a known amount"),
        })
        .sum();
    assert_eq!(cash.rows[0].net.coefficient(), listed);
    let category = rows(same_on_both(&sets, |f| report(f, kinds()[1], vec![])).await);
    assert_eq!(only_row(&category, ReportGroupV1::Unknown), (-140, 25, 3));
    // The refund family has a leg on B, so it links nothing: the December
    // refund stays in December.
    let category = |f: &Fixture| restated(report(f, kinds()[1], vec![]));
    let category = rows(same_on_both(&sets, category).await);
    assert_eq!(only_row(&category, ReportGroupV1::Unknown), (-140, 25, 3));

    // Naming B is naming an account that does not exist.
    let f = &sets[0];
    let random: AccountId = fixture::id(987_654);
    let hidden = naming(f, history(f, vec![fixture::id(B)]), fixture::id(B)).await;
    assert_eq!(hidden, naming(f, history(f, vec![random]), random).await);

    let cash = |accounts| report(f, kinds()[2], accounts);
    let hidden = naming(f, cash(vec![fixture::id(B)]), fixture::id(B)).await;
    assert_eq!(hidden, naming(f, cash(vec![random]), random).await);

    // Every query kind that does not filter by account is refused.
    let unauthorized = EngineError {
        class: ErrorClass::Unauthorized,
        affected_scope: vec![],
        field: None,
        next_action: SafeNextAction::Authenticate,
        detail: None,
    };
    let kinds = [
        "Explain",
        "QueryClaim",
        "QuerySuggestions",
        "QueryValuation",
        "RunForecast",
        "QueryPosition",
        "QueryReview",
    ];
    let mut refused: Vec<QueryV1> = kinds.iter().map(|kind| vector(f, kind)).collect();
    refused.push(QueryV1::QueryHistory(HistoryQueryV1 {
        basis: f.basis(head(f)),
        filter: history_filter(HistoryListingV1::Balances, vec![]),
    }));
    for query in &refused {
        let kind = serde_json::to_value(query).unwrap()["kind"].clone();
        let refusal = answer(f, query.clone()).await.err();
        assert_eq!(refusal, Some(unauthorized.clone()), "{kind}");
    }
    let directory = || {
        f.service
            .directory(f.ctx(), DirectoryRequestV1 { page_cursor: None })
    };
    assert_eq!(directory().await.err(), Some(unauthorized.clone()));
    // The scope is what refuses them: a session that reads every account
    // is not refused as unauthorized.
    *f.host.read_scope.lock().unwrap() = ReadScope::Every;
    for query in refused {
        let class = answer(f, query).await.err().map(|e| e.class);
        assert_ne!(class, Some(ErrorClass::Unauthorized));
    }
    assert!(directory().await.is_ok());
}

#[tokio::test]
async fn cur_040_read_scope_every() {
    let dir = tempfile::tempdir().unwrap();
    for f in datasets(dir.path(), &ReadScope::Every).await {
        // The answer is the engine's for every account: B's legs are listed.
        let query = history(&f, vec![]);
        let QueryV1::QueryHistory(asked) = &query else {
            unreachable!()
        };
        let expected = HistoryEngine::query(&f.state(), &asked.basis, &asked.filter).unwrap();
        let QueryOutputV1::History(page) = answer(&f, query).await.unwrap().output else {
            panic!("a history page")
        };
        assert_eq!(page, expected);
        let mut legs: Vec<RecordId> = page.items.iter().map(|i| i.leg.into()).collect();
        legs.sort();
        assert_eq!(
            legs,
            [301, 321, 341, 3001, 3002].map(fixture::id::<RecordId>)
        );

        // Each report is the engine's: the account report lists B, and the
        // category report leaves out the paired transfer.
        for kind in kinds() {
            let query = report(&f, kind, vec![]);
            let QueryV1::QueryReport(asked) = &query else {
                unreachable!()
            };
            let expected = ReportEngine::query(&f.state(), &asked.basis, &asked.request).unwrap();
            assert_eq!(rows(answer(&f, query).await.unwrap().output), expected);
        }
        let cash = rows(
            answer(&f, report(&f, kinds()[2], vec![]))
                .await
                .unwrap()
                .output,
        );
        let groups: Vec<_> = cash.rows.iter().map(|row| row.group.clone()).collect();
        let account = |n| ReportGroupV1::Account(fixture::id(n));
        assert_eq!(groups, [account(A), account(B)]);
        let category = rows(
            answer(&f, report(&f, kinds()[1], vec![]))
                .await
                .unwrap()
                .output,
        );
        let b = category.rows[0].inflow.coefficient() - 25;
        assert!(b == 10 || b == 12, "{category:?}");
        assert_eq!(
            only_row(&category, ReportGroupV1::Unknown),
            (-40, 25 + b, 3)
        );
        // Restated, the December refund joins its November purchase.
        let category = restated(report(&f, kinds()[1], vec![]));
        let category = rows(answer(&f, category).await.unwrap().output);
        let restated = only_row(&category, ReportGroupV1::Unknown);
        assert_eq!(restated, (-40, 25 + b + 15, 4));
    }
}
