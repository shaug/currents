//! CUR-020 review dispositions: the record a disposition plans, the record
//! that governs each target, and the paged review query. Each test builds
//! its state in memory and admits its commits as the service does.
use currents_accounting::AccountingAdapter;
use currents_domain::position::PositionEngine;
use currents_domain::recognition::RecognitionEngine;
use currents_domain::reconciliation::ReconciliationEngine;
use currents_domain::review::ReviewEngine;
use currents_types::{
    errors::ErrorClass,
    ids::{AccountId, ClaimId, LegId, RecordId, ReviewId},
    ledger::DecisionKind,
    queries::{AccountScope, ReviewFilterV1, ReviewResponseV1},
    reconciliation::{ReconciliationKindV1, ReconciliationRequestV1},
    records::{AuthoritativeRecordV1, ReviewDisposition, ReviewRecordV1},
    requests::ReviewDispositionV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{DateBasis, DateScope, ReadBasis, TemporalValue},
};
use serde_json::json;

#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::id;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use ReviewDisposition::{Flagged, Reviewed, Unreviewed};
use admission::refusal::refuses;
use admission::{admit, decided, refused_commit};

/// Checking C, the fixture's account, and the expense account.
const C: u32 = 10;
const EXPENSE: u32 = 30;

/// The basis at `state`'s commit, on 2026-11-30 by effective date.
fn read_basis(state: &DomainState) -> ReadBasis {
    serde_json::from_value(json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": state.through(),
        "effective_scope": {"start": null, "end": "2026-11-30", "basis": "Effective"},
        "evaluation_instant": "2026-12-01T00:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

fn civil(day: &str) -> Option<currents_types::time::Date> {
    let TemporalValue::Date { civil, .. } = fixture::date(day) else {
        unreachable!()
    };
    Some(civil)
}

/// `state` after committing `plan` with one owner decision of `kind`.
fn commit(state: &DomainState, plan: &DecisionPlan, kind: DecisionKind) -> DomainState {
    admit(state, &decided(state, plan, kind)).unwrap()
}

/// A request that sets `disposition` on `targets`.
fn request(targets: &[RecordId], disposition: ReviewDisposition) -> ReviewDispositionV1 {
    ReviewDispositionV1 {
        targets: targets.to_vec(),
        disposition,
        reason: "synthetic review".into(),
    }
}

/// `state` after committing review `n`, which sets `disposition` on
/// `targets`.
fn review(
    state: &DomainState,
    n: u32,
    targets: &[RecordId],
    disposition: ReviewDisposition,
) -> DomainState {
    let plan = ReviewEngine::set(state, id(n), &request(targets, disposition)).unwrap();
    commit(state, &plan, DecisionKind::Review)
}

/// The plan of review records with no accounting effect, as a commit that
/// holds several would read.
fn reviews(records: Vec<ReviewRecordV1>) -> DecisionPlan {
    DecisionPlan {
        records: records
            .into_iter()
            .map(AuthoritativeRecordV1::Review)
            .collect(),
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "synthetic reviews".into(),
        }),
    }
}

fn filter(targets: &[RecordId], dispositions: &[ReviewDisposition]) -> ReviewFilterV1 {
    ReviewFilterV1 {
        targets: targets.to_vec(),
        dispositions: dispositions.to_vec(),
        page_cursor: None,
    }
}

fn query(state: &DomainState, filter: &ReviewFilterV1) -> ReviewResponseV1 {
    ReviewEngine::query(state, &read_basis(state), filter).unwrap()
}

/// The IDs of the items `filter` selects at `state`, on one page.
fn listed(state: &DomainState, filter: &ReviewFilterV1) -> Vec<ReviewId> {
    let response = query(state, filter);
    assert_eq!(response.next_cursor, None);
    response.items.iter().map(|r| r.id).collect()
}

/// A posted purchase of 96 on C as leg L, recognized from observation 200,
/// and an Activity claim on C over November, each in its own commit.
fn purchase() -> (DomainState, LegId, ClaimId) {
    let mut state = fixture::monetary_state();
    let binding = fixture::evidence(&mut state, 200, -96, None);
    let adoption = fixture::posted(binding, 300, EXPENSE);
    let leg = adoption.legs[0].leg.id;
    let plan = RecognitionEngine::adopt(&state, &adoption).unwrap();
    let state = commit(&state, &plan, DecisionKind::Recognition);
    let claim = ReconciliationRequestV1 {
        kind: ReconciliationKindV1::Activity,
        scope: AccountScope {
            accounts: vec![id::<AccountId>(C)],
            components: vec![],
        },
        cutoffs: DateScope {
            start: civil("2026-11-01"),
            end: civil("2026-11-30"),
            basis: DateBasis::Effective,
        },
        evidence: vec![id(200)],
        exclusions: vec![],
        basis: read_basis(&state),
    };
    let plan = ReconciliationEngine::record(&state, &claim).unwrap();
    let [AuthoritativeRecordV1::ReconciliationClaim(claim)] = plan.records.as_slice() else {
        panic!("one claim")
    };
    let claim = claim.id;
    (
        commit(&state, &plan, DecisionKind::Reconciliation),
        leg,
        claim,
    )
}

/// What a review must leave alone: the leg's recognitions, the native
/// index's recognitions, C's position and the claim's status and
/// applicability.
fn financial(state: &DomainState, leg: LegId, claim: ClaimId) -> String {
    let scope = AccountScope {
        accounts: vec![id(C)],
        components: vec![],
    };
    let mut position = PositionEngine::query(state, &read_basis(state), &scope).unwrap();
    position.basis.through_commit = Default::default();
    format!(
        "{:?}",
        (
            state.records().listing(leg).collect::<Vec<_>>(),
            &state.accounting().unwrap().recognitions,
            position,
            ReconciliationEngine::lifecycle(state, claim).unwrap(),
            ReconciliationEngine::applicability(state, claim).unwrap(),
        )
    )
}

#[test]
fn cur_020_1_review_has_no_financial_effect() {
    let (state, leg, claim) = purchase();
    let before = financial(&state, leg, claim);

    // A `Reviewed` disposition plans one review record, no invalidations
    // and no accounting effect.
    let plan = ReviewEngine::set(&state, id(9000), &request(&[leg.into()], Reviewed)).unwrap();
    assert_eq!(
        plan.records,
        vec![AuthoritativeRecordV1::Review(ReviewRecordV1 {
            id: id(9000),
            targets: vec![leg.into()],
            disposition: Reviewed,
            reason: "synthetic review".into(),
        })]
    );
    assert!(plan.invalidations.is_empty());
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    assert!(batch.operations.is_empty());

    // Neither it nor a later `Flagged` record changes the recognition, the
    // position or the claim.
    let reviewed = commit(&state, &plan, DecisionKind::Review);
    assert_eq!(financial(&reviewed, leg, claim), before);
    let flagged = review(&reviewed, 9001, &[leg.into()], Flagged);
    assert_eq!(financial(&flagged, leg, claim), before);
}

#[test]
fn cur_020_6_governing_disposition() {
    let (state, leg, claim) = purchase();
    let (leg, claim): (RecordId, RecordId) = (leg.into(), claim.into());

    // A later record governs, and the earlier one governs nothing.
    let state = review(&state, 9000, &[leg], Reviewed);
    assert_eq!(listed(&state, &filter(&[], &[])), [id::<ReviewId>(9000)]);
    let state = review(&state, 9001, &[leg], Flagged);
    assert_eq!(listed(&state, &filter(&[], &[])), [id::<ReviewId>(9001)]);
    assert_eq!(listed(&state, &filter(&[leg], &[Reviewed])), []);
    assert_eq!(listed(&state, &filter(&[leg], &[Flagged])), [id(9001)]);
    // So does a later `Unreviewed` record.
    let state = review(&state, 9002, &[leg], Unreviewed);
    assert_eq!(listed(&state, &filter(&[leg], &[])), [id::<ReviewId>(9002)]);
    assert_eq!(listed(&state, &filter(&[], &[Flagged])), []);

    // A record that governs one of its targets is listed whole, sorted by
    // the smallest target it governs, and only for a filter that one
    // passes. Record 9003 governs only the claim once 9004 names the leg.
    let state = review(&state, 9003, &[leg, claim], Flagged);
    let state = review(&state, 9004, &[leg], Reviewed);
    let both = query(&state, &filter(&[], &[]));
    let mut expected = [(leg, 9004), (claim, 9003)];
    expected.sort();
    let ids: Vec<ReviewId> = both.items.iter().map(|r| r.id).collect();
    assert_eq!(ids, expected.map(|(_, n)| id::<ReviewId>(n)));
    let whole = both.items.iter().find(|r| r.id == id(9003)).unwrap();
    assert_eq!(whole.targets, [leg, claim]);
    assert_eq!(listed(&state, &filter(&[leg], &[Flagged])), []);
    assert_eq!(listed(&state, &filter(&[claim], &[])), [id(9003)]);
    assert_eq!(listed(&state, &filter(&[leg], &[])), [id(9004)]);

    // The request checks name the field, and the target when there is one.
    let set = |targets: &[RecordId], reason: &str| {
        let mut request = request(targets, Reviewed);
        request.reason = reason.into();
        ReviewEngine::set(&state, id(9100), &request)
    };
    let twice = refuses(set(&[leg, claim, leg], "ok"), "targets");
    assert_eq!(twice.affected_scope, [leg]);
    let missing = refuses(set(&[leg, id(9999)], "ok"), "targets");
    assert_eq!(missing.affected_scope, [id::<RecordId>(9999)]);
    assert!(refuses(set(&[], "ok"), "targets").affected_scope.is_empty());
    let many: Vec<RecordId> = (0..1_001).map(|n| id(20_000 + n)).collect();
    assert!(
        refuses(set(&many, "ok"), "targets")
            .affected_scope
            .is_empty()
    );
    refuses(set(&[leg], &"r".repeat(1_025)), "reason");
    set(&[leg], &"r".repeat(1_024)).unwrap();

    // Domain replay refuses a commit whose review records name one target
    // twice, in two records or in one.
    let record = |n: u32, targets: Vec<RecordId>| ReviewRecordV1 {
        id: id(n),
        targets,
        disposition: Reviewed,
        reason: "synthetic".into(),
    };
    for plan in [
        reviews(vec![
            record(9200, vec![leg]),
            record(9201, vec![claim, leg]),
        ]),
        reviews(vec![record(9200, vec![leg, leg])]),
    ] {
        let commit = decided(&state, &plan, DecisionKind::Review);
        refused_commit(&state, &commit, "targets");
    }
    let mut copy = state.clone();
    let commit = decided(
        &state,
        &reviews(vec![record(9200, vec![leg]), record(9201, vec![leg])]),
        DecisionKind::Review,
    );
    let error = currents_domain::ReplayEngine::apply(&mut copy, &commit.commit).unwrap_err();
    assert_eq!(
        (error.class, error.affected_scope),
        (ErrorClass::InvalidReference, vec![leg])
    );
}

#[test]
fn cur_020_7_review_paging() {
    let (state, leg, _) = purchase();
    // 501 records in one commit, each governing one target. Their target
    // order differs from their ID order.
    let records = (0..501)
        .map(|n| ReviewRecordV1 {
            id: id(30_000 + n),
            targets: vec![id(20_000 + (n * 7) % 501)],
            disposition: Reviewed,
            reason: "synthetic".into(),
        })
        .collect();
    let state = commit(&state, &reviews(records), DecisionKind::Review);

    // Following the cursors at one basis lists each record once, sorted by
    // target, and the last page answers no cursor.
    let all = filter(&[], &[]);
    let first = query(&state, &all);
    assert_eq!(first.items.len(), 500);
    let cursor = first.next_cursor.clone().expect("a second page");
    let mut next = all.clone();
    next.page_cursor = Some(cursor.clone());
    let second = query(&state, &next);
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.next_cursor, None);
    let targets: Vec<RecordId> = (first.items.iter().chain(&second.items))
        .map(|r| r.targets[0])
        .collect();
    let expected: Vec<RecordId> = (0..501).map(|n| id(20_000 + n)).collect();
    assert_eq!(targets, expected);

    // A cursor fails with another filter, at another basis commit, or when
    // it does not decode.
    let mut other = filter(&[], &[Reviewed]);
    other.page_cursor = Some(cursor.clone());
    let basis = read_basis(&state);
    refuses(ReviewEngine::query(&state, &basis, &other), "page_cursor");
    let later = review(&state, 9000, &[leg.into()], Flagged);
    refuses(
        ReviewEngine::query(&later, &read_basis(&later), &next),
        "page_cursor",
    );
    for garbled in ["zz", "7b7d", &cursor[..cursor.len() - 1]] {
        let mut bad = all.clone();
        bad.page_cursor = Some(garbled.into());
        refuses(ReviewEngine::query(&state, &basis, &bad), "page_cursor");
    }
    // The basis must be the state's own commit.
    refuses(
        ReviewEngine::query(&later, &basis, &all),
        ErrorClass::StaleBasis,
    );

    // A page ends before its records' targets pass 1,000, and holds at
    // least one record.
    let wide = |n: u32| ReviewRecordV1 {
        id: id(40_000 + n),
        targets: (0..600).map(|t| id(50_000 + n * 1_000 + t)).collect(),
        disposition: Flagged,
        reason: "synthetic".into(),
    };
    let state = commit(
        &state,
        &reviews(vec![wide(0), wide(1)]),
        DecisionKind::Review,
    );
    let flagged = filter(&[], &[Flagged]);
    let first = query(&state, &flagged);
    assert_eq!(first.items, [wide(0)]);
    let mut next = flagged.clone();
    next.page_cursor = first.next_cursor;
    let second = query(&state, &next);
    assert_eq!((second.items, second.next_cursor), (vec![wide(1)], None));

    // Each page of 500 records whose 1,024-byte reasons JSON must escape
    // stays under the 1 MiB message limit, and the pages list them all.
    let escaped = (0..500)
        .map(|n| ReviewRecordV1 {
            id: id(60_000 + n),
            targets: vec![id(70_000 + n)],
            disposition: Unreviewed,
            reason: "\"\u{1}".repeat(512),
        })
        .collect();
    let state = commit(&state, &reviews(escaped), DecisionKind::Review);
    let unreviewed = filter(&[], &[Unreviewed]);
    let mut page = query(&state, &unreviewed);
    let mut listed = 0;
    loop {
        assert!(serde_json::to_vec(&page).unwrap().len() < 1_048_576);
        listed += page.items.len();
        let Some(cursor) = page.next_cursor else {
            break;
        };
        let mut next = unreviewed.clone();
        next.page_cursor = Some(cursor);
        page = query(&state, &next);
    }
    assert_eq!(listed, 500);
}
