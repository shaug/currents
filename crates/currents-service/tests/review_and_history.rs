//! CUR-020 review dispositions through the service: the
//! `SetReviewDisposition` route and the `QueryReview` answer.
use currents_protocol::{OperationV1, QueryOutputV1, QueryV1, ReviewQueryV1};
use currents_service as service_api;
use currents_types::{
    ids::{CommandId, RecordId, ReviewId},
    ledger::DecisionKind,
    queries::ReviewFilterV1,
    records::{ReviewDisposition, ReviewRecordV1},
    requests::ReviewDispositionV1,
};
use std::sync::atomic::Ordering::SeqCst;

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
    assert!(result.effects.accounts.is_empty());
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
            page_cursor: None,
        },
    });
    let response = f.service.query(f.ctx(), query).await.unwrap();
    let QueryOutputV1::Review(page) = response.output else {
        panic!("a review page")
    };
    assert_eq!((page.items, page.next_cursor), (vec![expected], None));
    f.service.close().await.unwrap();
}
