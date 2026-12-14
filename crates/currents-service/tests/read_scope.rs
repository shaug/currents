//! CUR-040 read scopes: a session whose capability names accounts reads
//! history, reports, positions, the review inbox and the directory as if the
//! household held only those accounts, and every other query kind answers
//! `unauthorized`. Each test builds two synthetic datasets that agree on
//! visible account A and differ on hidden account B.
use currents_domain::{
    history::HistoryEngine, position::PositionEngine, reports::ReportEngine, review::ReviewEngine,
};
use currents_protocol::{
    HistoryQueryV1, OperationV1, PositionQueryV1, QueryOutputV1, QueryResponseV1, QueryV1,
    ReportQueryV1, ReviewQueryV1,
};
use currents_service::{self as service_api, ReadScope};
use currents_types::{
    associations::{AssociationRequestV1, AssociationRevisionV1, RelationshipSourceRowV1},
    errors::{EngineError, ErrorClass, SafeNextAction},
    evidence::{ObservationKind, RelationshipKind},
    ids::{AccountId, CommitSeq, ComponentId, Fraction, RecordId},
    manual::ManualPositionV1,
    queries::{
        AccountScope, AggregateV1, DirectoryEntryV1, DirectoryRequestV1, HistoryFilterV1,
        HistoryListingV1, HistoryResponseV1, PositionResponseV1, RefundDatingV1, ReportGroupV1,
        ReportGroupingV1, ReportKindV1, ReportRequestV1, ReportResponseV1, ReviewFilterV1,
        ReviewItemV1, ReviewResponseV1,
    },
    recognition::SourceFacetBindingV1,
    records::{AuthoritativeRecordV1, ReviewDisposition, RevisionV1},
    requests::ReviewDispositionV1,
    time::{DateScope, ReadBasis, SourceValue},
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

/// The visible account and the hidden one, each with one component.
const A: u32 = 10;
const B: u32 = 60;
/// The records on B: its account, its two legs, the observation of its own
/// leg, that leg's adoption, both legs' recognitions, its component and
/// that component's catalog revision, and its manual observation.
const ON_B: [u32; 10] = [B, 341, 3002, 240, 340, 343, 3011, B + 1, B + 2, 5203];
/// The commands that record the reviews: of A's −40 leg, of A's 25 leg
/// and B's leg, of B's leg alone, of the observation of B's leg, and of the
/// observation of A's −40 leg.
const REVIEWS: [u128; 5] = [43_000, 43_001, 43_002, 43_003, 43_004];

/// The review record command `n` records.
fn review_id(n: u128) -> RecordId {
    support::id(n + 400_000)
}

/// Every record on B, and the reviews that name B's leg or its observation.
fn on_b() -> Vec<RecordId> {
    let reviews = REVIEWS[1..4].iter().map(|n| review_id(*n));
    ON_B.map(fixture::id).into_iter().chain(reviews).collect()
}

/// A dataset whose commands, IDs and order are the same for each
/// `variant`: November legs of −40 and 25 on A and one on B, a December
/// refund of 15 on A, a refund family of A's −40 purchase, that refund and
/// B's leg, and a transfer of 100 from A to B on November 2. A's manual
/// observations say 1,000 on November 1 and 900 on November 3, and B's,
/// which the household holds half of, says 500 or 700 on November 1. The
/// five reviews of `REVIEWS` follow. B's own leg, observation and reviews
/// differ by variant.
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
    let (mut template, _) = association_fixtures::transfer_request();
    let mut root = (template.records().find::<ComponentId>(fixture::id(B + 1)))
        .unwrap()
        .clone();
    root.ownership.share = Fraction::new(1, 2).unwrap();
    template
        .records_mut()
        .insert(AuthoritativeRecordV1::AccountComponent(root));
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
    let observations = [
        (5201, A + 1, 1000, "2026-11-01"),
        (5202, A + 1, 900, "2026-11-03"),
        (5203, B + 1, [500, 700][variant], "2026-11-01"),
    ];
    for (n, component, value, day) in observations {
        let share = if component == B + 1 {
            Fraction::new(1, 2).unwrap()
        } else {
            Fraction::ONE
        };
        let observation = ManualPositionV1 {
            id: fixture::id(n),
            prior_observation: None,
            component: fixture::id(component),
            amount: fixture::amount(value),
            as_of: fixture::date(day),
            method: "synthetic appraisal".into(),
            evidence: vec![],
            ownership_share: SourceValue::Known(share),
        };
        let operation = OperationV1::RecordManualPosition(observation);
        submit(&mut f, 42_000 + u128::from(n), operation).await;
    }
    let note = ["synthetic note one", "synthetic note two"][variant];
    let reviews = [
        (vec![301], "synthetic check"),
        (vec![321, 341], "synthetic pair"),
        (vec![341], note),
        (vec![240], note),
        (vec![200], "synthetic source"),
    ];
    for (n, (targets, reason)) in REVIEWS.into_iter().zip(reviews) {
        let review = ReviewDispositionV1 {
            targets: targets.into_iter().map(fixture::id).collect(),
            disposition: ReviewDisposition::Reviewed,
            reason: reason.into(),
        };
        submit(&mut f, n, OperationV1::SetReviewDisposition(review)).await;
    }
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
    names_nothing_on_b(&answers[0].0);
    answers.remove(0).1.output
}

/// `json` names no record on B.
fn names_nothing_on_b(json: &str) {
    for id in on_b() {
        let uuid = id.to_string();
        assert!(!json.contains(&uuid), "{uuid} in {json}");
    }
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

    // Every query kind that does not read by account is refused.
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
    ];
    let refused: Vec<QueryV1> = kinds.iter().map(|kind| vector(f, kind)).collect();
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

/// `f`'s basis, with the requested date November 15.
fn mid_november(f: &Fixture) -> ReadBasis {
    ReadBasis {
        effective_scope: serde_json::from_value(serde_json::json!(
            {"start": null, "end": "2026-11-15", "basis": "Effective"}
        ))
        .unwrap(),
        ..f.basis(head(f))
    }
}

fn position(f: &Fixture, accounts: Vec<AccountId>, components: Vec<ComponentId>) -> QueryV1 {
    QueryV1::QueryPosition(PositionQueryV1 {
        basis: mid_november(f),
        scope: AccountScope {
            accounts,
            components,
        },
    })
}

fn positions(output: QueryOutputV1) -> PositionResponseV1 {
    let QueryOutputV1::Position(answer) = output else {
        panic!("a position")
    };
    answer
}

fn listing(f: &Fixture, listing: HistoryListingV1, components: Vec<ComponentId>) -> QueryV1 {
    QueryV1::QueryHistory(HistoryQueryV1 {
        basis: f.basis(head(f)),
        filter: HistoryFilterV1 {
            components,
            ..history_filter(listing, vec![])
        },
    })
}

fn history_page(output: QueryOutputV1) -> HistoryResponseV1 {
    let QueryOutputV1::History(page) = output else {
        panic!("a history page")
    };
    page
}

fn review(f: &Fixture, targets: Vec<RecordId>) -> QueryV1 {
    QueryV1::QueryReview(ReviewQueryV1 {
        basis: f.basis(head(f)),
        filter: ReviewFilterV1 {
            targets,
            dispositions: vec![],
            new_counterparty: false,
            min_amount: None,
            suspected_duplicate: false,
            page_cursor: None,
        },
    })
}

fn inbox(output: QueryOutputV1) -> ReviewResponseV1 {
    let QueryOutputV1::Review(page) = output else {
        panic!("a review page")
    };
    page
}

/// The refusal of `query`, which names `id`, without that ID.
async fn refusal_naming(
    f: &Fixture,
    query: QueryV1,
    field: &'static str,
    id: RecordId,
) -> EngineError {
    let mut error = refuses(answer(f, query).await, field);
    assert_eq!(std::mem::take(&mut error.affected_scope), [id]);
    error
}

#[tokio::test]
async fn cur_040_1_positions() {
    let dir = tempfile::tempdir().unwrap();
    let sets = datasets(dir.path(), &only_a()).await;
    let a_component: ComponentId = fixture::id(A + 1);

    // An empty scope reads A's one component. The aggregate is A's selected
    // observation: it adds no clearing asset for the transfer to B and
    // lists no ownership effect.
    let read = positions(same_on_both(&sets, |f| position(f, vec![], vec![])).await);
    let components: Vec<ComponentId> = read.movements.iter().map(|m| m.component).collect();
    assert_eq!(components, [a_component]);
    assert_eq!(read.selected_basis, [fixture::id::<RecordId>(5202)]);
    assert_eq!(read.aggregate, AggregateV1::Exact(fixture::dollars(900)));
    assert!(read.ownership_effects.is_empty());

    // Each history listing that reads positions lists A's evidence only.
    let manual = |f: &Fixture| listing(f, HistoryListingV1::ManualObservations, vec![]);
    let page = history_page(same_on_both(&sets, manual).await);
    let listed: Vec<_> = page.manual_observations.iter().map(|o| o.id).collect();
    assert_eq!(listed, [5201, 5202].map(fixture::id));
    let effects = |f: &Fixture| listing(f, HistoryListingV1::OwnershipEffects, vec![]);
    let page = history_page(same_on_both(&sets, effects).await);
    assert!(page.ownership_effects.is_empty());
    let balances = |f: &Fixture| listing(f, HistoryListingV1::Balances, vec![]);
    same_on_both(&sets, balances).await;

    // Naming B, or B's component, is naming one that does not exist.
    let f = &sets[0];
    let random = 987_654;
    let hidden = answer(f, position(f, vec![fixture::id(B)], vec![])).await;
    let missing = answer(f, position(f, vec![fixture::id(random)], vec![])).await;
    assert_eq!(refuses(hidden, "scope"), refuses(missing, "scope"));
    for field in ["component_id", "components"] {
        let query = |n: u32| {
            let components = vec![fixture::id(n)];
            match field {
                "component_id" => position(f, vec![], components),
                _ => listing(f, HistoryListingV1::ManualObservations, components),
            }
        };
        let hidden = refusal_naming(f, query(B + 1), field, fixture::id(B + 1)).await;
        let missing = refusal_naming(f, query(random), field, fixture::id(random)).await;
        assert_eq!(hidden, missing);
    }
}

#[tokio::test]
async fn cur_040_1_review() {
    let dir = tempfile::tempdir().unwrap();
    let sets = datasets(dir.path(), &only_a()).await;

    // The inbox lists the review of A's −40 leg, and A's other legs as
    // unreviewed: the review that also names B's leg reads as one that does
    // not exist. A review of a record other than a visible leg, such as the
    // observation of A's −40 leg, is not listed.
    let page = inbox(same_on_both(&sets, |f| review(f, vec![])).await);
    let items: Vec<(RecordId, bool)> = (page.items.iter())
        .map(|item| match item {
            ReviewItemV1::Recorded(record) => (record.id.into(), false),
            ReviewItemV1::Unreviewed(leg) => (leg.leg.into(), true),
        })
        .collect();
    let leg = |n: u32| (fixture::id::<RecordId>(n), true);
    let expected = [
        (review_id(REVIEWS[0]), false),
        leg(321),
        leg(361),
        leg(3001),
    ];
    assert_eq!(items, expected);
    assert_eq!(page.next_cursor, None);

    // Naming B's leg or its observation, or a review that is not listed,
    // answers as naming a random record.
    let f = &sets[0];
    let random = answer(f, review(f, vec![fixture::id(987_654)])).await;
    let hidden = [fixture::id(341), fixture::id(240)];
    for hidden in hidden
        .into_iter()
        .chain(REVIEWS[1..].iter().map(|n| review_id(*n)))
    {
        let hidden = answer(f, review(f, vec![hidden])).await;
        assert_eq!(hidden.unwrap(), random.clone().unwrap());
    }
}

#[tokio::test]
async fn cur_040_directory_scope() {
    let dir = tempfile::tempdir().unwrap();
    let sets = datasets(dir.path(), &only_a()).await;
    let components = |entries: &[DirectoryEntryV1]| -> Vec<(AccountId, ComponentId)> {
        (entries.iter())
            .filter_map(|entry| match entry {
                DirectoryEntryV1::Component(c) => Some((c.account_id, c.component_id)),
                _ => None,
            })
            .collect()
    };

    // Every page is the same on both datasets and names nothing on B.
    let mut pages: [Vec<String>; 2] = Default::default();
    let mut entries = Vec::new();
    for (f, pages) in sets.iter().zip(&mut pages) {
        let mut cursor = None;
        loop {
            let request = DirectoryRequestV1 {
                page_cursor: cursor,
            };
            let page = f.service.directory(f.ctx(), request).await.unwrap();
            pages.push(serde_json::to_string(&page).unwrap());
            entries.extend(page.entries);
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
    }
    assert_eq!(pages[0], pages[1]);
    pages[0].iter().for_each(|page| names_nothing_on_b(page));
    let a = (fixture::id(A), fixture::id(A + 1));
    assert_eq!(components(&entries), [a, a]);

    // A session that reads every account gets A and B.
    let f = &sets[0];
    *f.host.read_scope.lock().unwrap() = ReadScope::Every;
    let request = DirectoryRequestV1 { page_cursor: None };
    let every = f.service.directory(f.ctx(), request).await.unwrap();
    let listed = components(&every.entries);
    assert!(listed.contains(&a), "{listed:?}");
    assert!(
        listed.contains(&(fixture::id(B), fixture::id(B + 1))),
        "{listed:?}"
    );
}

#[tokio::test]
async fn cur_040_positions_every() {
    let dir = tempfile::tempdir().unwrap();
    for (variant, f) in (datasets(dir.path(), &ReadScope::Every).await)
        .into_iter()
        .enumerate()
    {
        let state = f.state();
        // The position of A and B is the engine's. The household holds half
        // of B, and A's balance holds the transfer while B's does not, so
        // the aggregate adds half the 100 in flight and lists the pair.
        let query = position(&f, vec![fixture::id(A), fixture::id(B)], vec![]);
        let QueryV1::QueryPosition(asked) = &query else {
            unreachable!()
        };
        let expected = PositionEngine::query(&state, &asked.basis, &asked.scope).unwrap();
        let read = positions(answer(&f, query).await.unwrap().output);
        assert_eq!(read, expected);
        let b = [250, 350][variant];
        let total = fixture::dollars(900 + b + 50);
        assert_eq!(read.aggregate, AggregateV1::Exact(total));
        let pairs: Vec<_> = (read.ownership_effects.iter())
            .map(|e| (e.sending, e.receiving))
            .collect();
        assert_eq!(pairs, [(fixture::id(A + 1), fixture::id(B + 1))]);

        // The inbox is the engine's and lists every review.
        let query = review(&f, vec![]);
        let QueryV1::QueryReview(asked) = &query else {
            unreachable!()
        };
        let expected = ReviewEngine::query(&state, &asked.basis, &asked.filter).unwrap();
        let page = inbox(answer(&f, query).await.unwrap().output);
        assert_eq!(page, expected);
        let recorded: Vec<RecordId> = (page.items.iter())
            .filter_map(|item| match item {
                ReviewItemV1::Recorded(record) => Some(record.id.into()),
                ReviewItemV1::Unreviewed(_) => None,
            })
            .collect();
        // They sort by the smallest target each governs: A's observation,
        // B's observation, A's two legs, then B's leg.
        assert_eq!(recorded, [4, 3, 0, 1, 2].map(|i| review_id(REVIEWS[i])));
    }
}
