//! A busy store after a commit is retryable, not damage.
use super::*;
use crate::test_support::{Fixture, id};
use currents_storage::HistoryStream;
use currents_types::{commands::ReviewDisposition, commands::ReviewDispositionV1};

/// Commits `body` while every connection of the store's pool is taken after
/// the commit and before its projection step, so the step times out on the
/// pool as it would behind other readers. The pool stays full until the
/// returned streams drop.
async fn commit_then_fill_pool(
    f: &Fixture,
    body: &CommandBodyV1,
) -> (CommandResultV1, Vec<HistoryStream>) {
    let (reached, at_advance) = oneshot::channel();
    let (resume, resumed) = oneshot::channel();
    *f.service.inner.before_advance.lock().unwrap() = Some((reached, resumed));
    let submit = f.spawn(body).await;
    at_advance.await.unwrap();
    let mut held = vec![];
    {
        let store = f.service.inner.store.read().await;
        let history = store.as_ref().unwrap().history();
        for _ in 0..4 {
            held.push(history.stream_prefix(CommitSeq(1)).await.unwrap());
        }
    }
    resume.send(()).unwrap();
    (submit.await.unwrap().unwrap(), held)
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
    let mut query = f.query();
    query.basis.through_commit = CommitSeq(head);
    query
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_store_after_a_commit_is_retryable_not_damage() {
    let f = Fixture::new().await;
    let (result, held) = commit_then_fill_pool(&f, &f.body(90)).await;
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(result.commit, Some(CommitSeq(1)));
    assert_eq!(result.health, vec![Health::Healthy]);
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    // While the store stays busy, a query reports the retryable failure.
    assert_eq!(
        f.service.query(f.ctx(), query_at(&f, 1)).await.unwrap_err(),
        EngineError::unavailable()
    );
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);

    // Once the store is free, the next query finishes the step.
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
async fn the_next_command_finishes_an_interrupted_step() {
    let f = Fixture::new().await;
    let (result, held) = commit_then_fill_pool(&f, &f.body(90)).await;
    assert_eq!(result.health, vec![Health::Healthy]);
    drop(held);

    let next = review_at(&f, 91, 1);
    let result = f
        .service
        .submit(f.ctx(), next.clone(), f.approve(&next).await)
        .await
        .unwrap();
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(result.commit, Some(CommitSeq(2)));
    assert_eq!(result.health, vec![Health::Healthy]);
    assert_eq!(
        f.service.verified_projection().unwrap().through(),
        CommitSeq(2)
    );
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preview_finishes_an_interrupted_step() {
    let f = Fixture::new().await;
    let (_, held) = commit_then_fill_pool(&f, &f.body(90)).await;
    let next = review_at(&f, 91, 1);
    assert_eq!(
        f.service.preview(f.ctx(), next.clone()).await.unwrap_err(),
        EngineError::unavailable()
    );

    drop(held);
    f.service.preview(f.ctx(), next).await.unwrap();
    assert_eq!(
        f.service.verified_projection().unwrap().through(),
        CommitSeq(1)
    );
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    f.service.close().await.unwrap();
}
