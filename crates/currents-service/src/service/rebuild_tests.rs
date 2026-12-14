//! A commit that replay refuses leaves history as it was and drops the
//! projection. The next caller rebuilds it, and a busy store meanwhile is
//! retryable, not damage.
use super::*;
use crate::test_support::{Fixture, Planner, id};
use currents_domain::audit_trail::AuditTrail;
use currents_storage::HistoryStream;
use currents_types::{
    ids::UnitId,
    ledger::{UnitCatalogV1, UnitDefinition, UnitKind},
    records::{ReviewDisposition, RevisionV1},
    requests::ReviewDispositionV1,
};

/// The test planner, except that the review of command 92 also writes a
/// unit catalog the native ledger never declares, so replay refuses it.
struct Refusing;
impl CommandPlanner for Refusing {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        let mut plan = Planner.prepare(body, state, trail, import, calendar)?;
        if body.command_id == id(92) {
            let catalog = id(7006);
            plan.decision_plan
                .records
                .push(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
                    id: catalog,
                    revision: RevisionV1::first(catalog),
                    units: vec![UnitDefinition {
                        id: id::<UnitId>(7005),
                        exponent: 2,
                        native_code: "EUR".into(),
                        kind: UnitKind::Currency,
                    }],
                }));
            plan.effects.records.push(catalog.into());
        }
        Ok(plan)
    }
    fn query(
        &self,
        query: &QueryV1,
        scope: &crate::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<QueryResponseV1, EngineError> {
        Planner.query(query, scope, state, trail)
    }
}

/// Commits a policy, has replay refuse command 92, then takes every
/// connection of the store's pool, so a rebuild times out on the pool as it
/// would behind other readers. The pool stays full until the returned
/// streams drop.
async fn refuse_then_fill_pool(f: &Fixture) -> Vec<HistoryStream> {
    let body = f.body(90);
    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap();
    assert_eq!(result.commit, Some(CommitSeq(1)));
    let refused = review_at(f, 92, 1);
    let error = f
        .service
        .submit(f.ctx(), refused.clone(), f.approve(&refused).await)
        .await
        .unwrap_err();
    assert_eq!(error.class, ErrorClass::IntegrityFailure);
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    // No caller has rebuilt the projection yet.
    assert_eq!(
        f.service.verified_projection().unwrap_err().class,
        ErrorClass::IncompleteBasis
    );
    let mut held = vec![];
    let store = f.service.inner.store.read().await;
    let history = store.as_ref().unwrap().history();
    for _ in 0..4 {
        held.push(history.stream_prefix(CommitSeq(1)).await.unwrap());
    }
    held
}

/// A review command on top of `head`, which every planner state accepts.
fn review_at(f: &Fixture, n: u128, head: u64) -> CommandBodyV1 {
    let mut body = f.body(n);
    body.expected_head = CommitSeq(head);
    body.operation = OperationV1::SetReviewDisposition(ReviewDispositionV1 {
        targets: vec![id(700)],
        disposition: ReviewDisposition::Reviewed,
        reason: "synthetic".into(),
    });
    body
}

fn query_at(f: &Fixture, head: u64) -> QueryV1 {
    f.review_query(CommitSeq(head), vec![id(700)])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_store_during_a_rebuild_is_retryable_not_damage() {
    let f = Fixture::with_planner(Arc::new(Refusing)).await;
    let held = refuse_then_fill_pool(&f).await;
    // While the store stays busy, a query reports the retryable failure.
    assert_eq!(
        f.service.query(f.ctx(), query_at(&f, 1)).await.unwrap_err(),
        EngineError::unavailable()
    );
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);

    // Once the store is free, the next query rebuilds the projection.
    drop(held);
    let response = f.service.query(f.ctx(), query_at(&f, 1)).await.unwrap();
    assert_eq!(response.processed_head, CommitSeq(1));
    assert_eq!(
        f.service.verified_projection().unwrap().through(),
        CommitSeq(1)
    );
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preview_rebuilds_the_projection_for_the_next_command() {
    let f = Fixture::with_planner(Arc::new(Refusing)).await;
    let held = refuse_then_fill_pool(&f).await;
    let next = review_at(&f, 91, 1);
    assert_eq!(
        f.service.preview(f.ctx(), next.clone()).await.unwrap_err(),
        EngineError::unavailable()
    );

    drop(held);
    let result = f
        .service
        .submit(f.ctx(), next.clone(), f.approve(&next).await)
        .await
        .unwrap();
    assert_eq!(result.commit, Some(CommitSeq(2)));
    assert_eq!(result.health, vec![Health::Healthy]);
    assert_eq!(
        f.service.verified_projection().unwrap().through(),
        CommitSeq(2)
    );
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panic_holding_the_projection_drops_it() {
    let f = Fixture::new().await;
    let body = f.body(90);
    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap();
    assert_eq!(result.commit, Some(CommitSeq(1)));
    let before = f.service.prefix().unwrap();
    let guard = f.service.write_projection().await;
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _guard = guard;
        panic!("synthetic panic holding the projection");
    }));
    panicked.expect_err("the closure panics");
    assert!(f.service.inner.projection.read().await.is_none());
    // The next preview rebuilds the projection at the unchanged prefix.
    let preview = f.service.preview(f.ctx(), review_at(&f, 91, 1)).await;
    assert_eq!(preview.unwrap().expected_head, CommitSeq(1));
    assert_eq!(f.service.prefix().unwrap(), before);
    assert_eq!(
        f.service.verified_projection().unwrap().through(),
        CommitSeq(1)
    );
    f.service.close().await.unwrap();
}
