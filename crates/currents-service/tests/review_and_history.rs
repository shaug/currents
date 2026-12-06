//! CUR-020 review and history: the `SetReviewDisposition` route, the
//! `QueryReview`, `QueryHistory` and `QueryReport` answers and refund links
//! through one real encrypted service, and review previews planned from
//! in-memory state.
use admission::refusal::refuses;
use currents_domain::audit_trail::AuditTrail;
use currents_domain::{history::HistoryEngine, refunds, reports::ReportEngine};
use currents_protocol::{
    CommandBodyV1, HistoryQueryV1, OperationV1, ProtocolVersion, QueryOutputV1, QueryV1,
    ReportQueryV1, ReviewQueryV1,
};
use currents_service::{self as service_api, CommandPlan, CommandPlanner, DomainPlanner};
use currents_types::{
    associations::{AssociationRequestV1, AssociationRevisionV1},
    errors::{EngineError, ErrorClass},
    evidence::{ObservationKind, RelationshipKind},
    ids::{AccountId, CommandId, LegId, RecordId, ReviewId},
    ledger::DecisionKind,
    policy::DatasetDefinitionV1,
    queries::{
        HistoryFilterV1, HistoryListingV1, RefundDatingV1, ReportGroupV1, ReportKindV1,
        ReportRequestV1, ReviewFilterV1, ReviewItemV1,
    },
    recognition::SourceFacetBindingV1,
    records::{AuthoritativeRecordV1, ReviewDisposition, ReviewRecordV1, RevisionV1},
    requests::ReviewDispositionV1,
    state::DomainState,
};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering::SeqCst;

#[path = "../../currents-domain/tests/support/admission.rs"]
#[allow(dead_code)]
mod admission;
#[path = "../../currents-domain/tests/support/corrections.rs"]
#[allow(dead_code)]
mod corrections;
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use support_financial::*;

const EXPENSE: u32 = 30;

#[tokio::test]
async fn cur_020_5_review_route() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("review-route.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, 200, "1", "2026-11-01").await;
    let adoption = fixture::posted(csv_binding(200), 300, EXPENSE);
    let leg: RecordId = adoption.legs[0].leg.id.into();
    submit(&mut f, 57_000, OperationV1::AdoptActivity(adoption)).await;

    // The command previews and commits one review record with the ID the
    // route derives from the command ID, under a `Review` decision.
    let reviewed = ReviewDispositionV1 {
        targets: vec![leg],
        disposition: ReviewDisposition::Flagged,
        reason: "synthetic flag".into(),
    };
    let operation = OperationV1::SetReviewDisposition(reviewed.clone());
    let result = submit(&mut f, 57_001, operation).await;
    let review: ReviewId = support::id(57_001 + 400_000);
    assert_eq!(result.effects.records, [RecordId::from(review)]);
    assert_eq!(result.effects.accounts, [fixture::id::<AccountId>(10)]);
    f.assert_decided(support::id::<CommandId>(57_001), DecisionKind::Review, None);
    let expected = ReviewRecordV1 {
        id: review,
        targets: reviewed.targets,
        disposition: reviewed.disposition,
        reason: reviewed.reason,
    };

    // The review survives a reopen, and the review query answers it.
    let head = f.state().through();
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    f.host.every_record.store(true, SeqCst);
    let query = QueryV1::QueryReview(ReviewQueryV1 {
        basis: f.basis(head),
        filter: ReviewFilterV1 {
            targets: vec![leg],
            dispositions: vec![],
            new_counterparty: false,
            min_amount: None,
            suspected_duplicate: false,
            page_cursor: None,
        },
    });
    let response = f.service.query(f.ctx(), query).await.unwrap();
    let QueryOutputV1::Review(page) = response.output else {
        panic!("a review page")
    };
    let expected = vec![ReviewItemV1::Recorded(expected)];
    assert_eq!((page.items, page.next_cursor), (expected, None));
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_020_5_history_route() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = bootstrap(&dir.path().join("history-route.db")).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, 200, "1", "2026-11-01").await;
    let adoption = fixture::posted(csv_binding(200), 300, EXPENSE);
    let leg = adoption.legs[0].leg.id;
    submit(&mut f, 58_000, OperationV1::AdoptActivity(adoption)).await;

    // The service answers the register the history engine gives for the
    // same state and filter.
    let filter = HistoryFilterV1 {
        listing: HistoryListingV1::Legs,
        accounts: vec![],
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
    let basis = f.basis(f.state().through());
    let query = QueryV1::QueryHistory(HistoryQueryV1 {
        basis: basis.clone(),
        filter: filter.clone(),
    });
    let response = f.service.query(f.ctx(), query).await.unwrap();
    let QueryOutputV1::History(page) = response.output else {
        panic!("a history page")
    };
    assert_eq!(
        page,
        HistoryEngine::query(&f.state(), &basis, &filter).unwrap()
    );
    let legs: Vec<LegId> = page.items.iter().map(|item| item.leg).collect();
    assert_eq!(legs, [leg]);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_020_11_report_route() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = bootstrap(&dir.path().join("report-route.db")).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, 200, "1", "2026-11-01").await;
    let adoption = fixture::posted(csv_binding(200), 300, EXPENSE);
    let amount = adoption.legs[0].leg.movement;
    submit(&mut f, 59_000, OperationV1::AdoptActivity(adoption)).await;

    // The service answers the report the report engine gives for the same
    // state and request: the leg, which names no party, in the `Unknown`
    // row.
    let request = ReportRequestV1 {
        kind: ReportKindV1::SpendingByParty,
        accounts: vec![],
        dates: serde_json::from_value(serde_json::json!(
            {"start": "2026-11-01", "end": "2026-11-30", "basis": "Effective"}
        ))
        .unwrap(),
        refunds: RefundDatingV1::ActualDate,
        page_cursor: None,
    };
    let basis = f.basis(f.state().through());
    let query = QueryV1::QueryReport(ReportQueryV1 {
        basis: basis.clone(),
        request: request.clone(),
    });
    let response = f.service.query(f.ctx(), query).await.unwrap();
    let QueryOutputV1::Report(page) = response.output else {
        panic!("a report page")
    };
    assert_eq!(
        page,
        ReportEngine::query(&f.state(), &basis, &request).unwrap()
    );
    let rows: Vec<_> = page
        .rows
        .iter()
        .map(|r| (r.group.clone(), r.net, r.legs))
        .collect();
    assert_eq!(rows, [(ReportGroupV1::Unknown, amount, 1)]);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_020_10_refund_route() {
    // A −80 USD purchase and refunds of 30 and 50 USD on checking.
    let movements = [(200, -80), (220, 30), (240, 50)];
    let evidence: Vec<_> = movements
        .iter()
        .map(|&(n, value)| RetainedEvidence {
            n,
            value,
            day: "2026-11-01",
            kind: ObservationKind::Movement,
            text: "synthetic card activity",
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = bootstrap_with_evidence(&dir.path().join("refunds.db"), &evidence).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    let mut legs = Vec::new();
    let mut governing_policy = None;
    for (n, value) in movements {
        let binding = SourceFacetBindingV1 {
            observation: fixture::id(n),
            parse_product: fixture::id(n + 1),
            facet: fixture::id(900),
            amount: fixture::amount(value),
        };
        let request = fixture::posted(binding, n + 100, 30);
        legs.push(request.legs[0].leg.id);
        governing_policy = Some(request.governing_policy.clone());
        submit(
            &mut f,
            30_000 + u128::from(n),
            OperationV1::AdoptActivity(request),
        )
        .await;
    }
    let request = AssociationRequestV1 {
        revision: AssociationRevisionV1 {
            id: fixture::id(9100),
            revision: RevisionV1::first(fixture::id(9100)),
            kind: RelationshipKind::Refund,
            legs: legs.clone(),
            allocations: vec![],
            captured_allocations: vec![],
            recognitions: vec![],
            residuals: vec![],
            superseded_adoptions: vec![],
            survivor: None,
            retired_recognitions: vec![],
            interpretation: fixture::interpretation(),
            governing_policy: governing_policy.unwrap(),
        },
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    };
    let mut body = f.body(40_000);
    body.expected_head = f.state().through();
    body.operation = OperationV1::AssociateLegs(request.clone());
    let preview = f.service.preview(f.ctx(), body).await.unwrap();
    assert_eq!(preview.effects.records, vec![request.revision.id.into()]);
    assert!(preview.effects.amounts.is_empty());
    let before = f.prefix().await.native_head;
    submit(&mut f, 40_000, OperationV1::AssociateLegs(request.clone())).await;
    let state = f.state();
    let revision = AuthoritativeRecordV1::AssociationRevision(request.revision);
    assert_eq!(state.records().get(&revision.id()), Some(&revision));
    let expected: BTreeMap<LegId, LegId> = [(legs[1], legs[0]), (legs[2], legs[0])].into();
    assert_eq!(refunds::linked(&state), expected);
    // The link adds no native operation.
    assert_eq!(f.prefix().await.native_head, before);
}

/// The plan a preview of a review of `targets` at `state` shows, planned
/// with no service.
fn review_preview(state: &DomainState, targets: Vec<RecordId>) -> Result<CommandPlan, EngineError> {
    let body = CommandBodyV1 {
        protocol_version: ProtocolVersion,
        dataset_id: dataset(state),
        command_id: fixture::id(58_000),
        expected_head: state.through(),
        operation: OperationV1::SetReviewDisposition(ReviewDispositionV1 {
            targets,
            disposition: ReviewDisposition::Reviewed,
            reason: "synthetic review".into(),
        }),
    };
    let trail = AuditTrail::verified(state).unwrap();
    DomainPlanner.prepare(&body, state, &trail, None, None)
}

fn dataset(state: &DomainState) -> currents_types::ids::DatasetId {
    let mut datasets = state.records().of::<DatasetDefinitionV1>();
    datasets.next().expect("one dataset").id
}

#[test]
fn cur_020_review_scope_names_target_accounts() {
    // A card purchase on the card account and a purchase on checking.
    let state = corrections::card_purchase();
    let state = corrections::purchase(&state, 4100, "2026-11-10");
    let card: LegId = fixture::id(corrections::CARD_PURCHASE + 11);
    let checking: LegId = fixture::id(4111);
    for leg in [card, checking] {
        assert!(state.records().find(leg).is_some());
    }

    // A review of the two legs names both accounts in its approval scope.
    let plan = review_preview(&state, vec![checking.into(), card.into()]).unwrap();
    let mut expected = vec![
        corrections::account(10),
        corrections::account(corrections::CARD),
    ];
    expected.sort();
    assert_eq!(plan.approval_scope.accounts, expected);
}

#[test]
fn cur_020_review_refuses_dataset_target() {
    let state = corrections::card_purchase();
    let target: RecordId = dataset(&state).into();
    let refused = refuses(review_preview(&state, vec![target]).map(drop), "targets");
    assert_eq!(refused.class, ErrorClass::InvalidReference);
    assert_eq!(refused.affected_scope, [target]);
}
