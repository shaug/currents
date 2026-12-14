//! CUR-040 read scopes: a session whose capability names accounts reads
//! history as if the household held only those accounts, and every query
//! kind that does not filter by account answers `unauthorized`. Each test
//! builds two synthetic datasets that agree on visible account A and differ
//! on hidden account B.
use currents_domain::history::HistoryEngine;
use currents_protocol::{HistoryQueryV1, OperationV1, QueryOutputV1, QueryResponseV1, QueryV1};
use currents_service::{self as service_api, ReadScope};
use currents_types::{
    associations::RelationshipSourceRowV1,
    errors::{EngineError, ErrorClass, SafeNextAction},
    evidence::ObservationKind,
    ids::{AccountId, CommitSeq, RecordId},
    queries::{HistoryFilterV1, HistoryListingV1},
    recognition::SourceFacetBindingV1,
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
/// `variant`: legs of −40 and 25 on A, a leg on B, and a transfer of 100
/// from A to B. B's own leg differs by variant in amount and text.
async fn dataset(path: &Path, variant: usize) -> Fixture {
    let text = ["synthetic payee one", "synthetic payee two"][variant];
    let legs = [
        (200, -40, A, "synthetic grocery"),
        (220, 25, A, "synthetic paycheck"),
        (240, [-55, -70][variant], B, text),
    ];
    let evidence = legs.map(|(n, value, _, text)| RetainedEvidence {
        n,
        value,
        day: "2026-11-01",
        kind: ObservationKind::Movement,
        text,
    });
    let (mut f, _) = bootstrap_with_evidence(path, &evidence).await;
    let (template, _) = association_fixtures::transfer_request();
    declare_template(&mut f, &template).await;
    for (n, value, account, _) in legs {
        let binding = SourceFacetBindingV1 {
            observation: fixture::id(n),
            parse_product: fixture::id(n + 1),
            facet: fixture::id(900),
            amount: fixture::amount(value),
        };
        let mut request = fixture::posted(binding, n + 100, 30);
        request.legs[0].leg.account_id = fixture::id(account);
        request.terms_mut().postings[0].account_id = fixture::id(account);
        let operation = OperationV1::AdoptActivity(request);
        submit(&mut f, 30_000 + u128::from(n), operation).await;
    }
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

    // Naming B is naming an account that does not exist.
    let f = &sets[0];
    let random: AccountId = fixture::id(987_654);
    let hidden = naming(f, history(f, vec![fixture::id(B)]), fixture::id(B)).await;
    assert_eq!(hidden, naming(f, history(f, vec![random]), random).await);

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
    // The scope is what refuses them: a session that reads every account
    // is not refused as unauthorized.
    *f.host.read_scope.lock().unwrap() = ReadScope::Every;
    for query in refused {
        let class = answer(f, query).await.err().map(|e| e.class);
        assert_ne!(class, Some(ErrorClass::Unauthorized));
    }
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
    }
}
