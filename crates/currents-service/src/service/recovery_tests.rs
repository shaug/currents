//! Status, cancel and close must not wait for a running recovery, and a
//! recovery that checks nothing changes nothing.
use super::*;
use crate::test_support::{Fixture, wait_for, wait_pending};
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_types::records::ReviewDisposition;
use currents_types::requests::ReviewDispositionV1;
use std::{future::Future, pin::pin, task::Context, task::Poll, time::Duration};

/// A fresh recovery destination in `dir`.
async fn destination(dir: &tempfile::TempDir) -> EncryptedStore {
    EncryptedStore::open(
        &dir.path().join("replay.db"),
        DatasetKey::new([0x56; 32]),
        CipherProfileV1,
    )
    .await
    .unwrap()
}

/// Commits one command, then starts a recovery that waits at its first
/// checkpoint, before it reads any commit. The returned directory
/// holds the recovery destination.
async fn held_recovery(
    f: &Fixture,
) -> (
    CommandBodyV1,
    tempfile::TempDir,
    tokio::task::JoinHandle<Result<currents_storage::ReplayReport, EngineError>>,
) {
    let body = f.body(90);
    let committed = f
        .service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap();
    assert_eq!(committed.state, CommandState::Committed);
    let dir = tempfile::tempdir().unwrap();
    let destination = destination(&dir).await;
    f.service.hold_recovery(true);
    let service = f.service.clone();
    let recovery = tokio::spawn(async move { service.recover_into(destination).await });
    wait_for(&f.service.inner.recovery.reached, || {
        f.service.recovery_held() == 1
    })
    .await;
    (body, dir, recovery)
}

/// Polls once: a call that waits on the running recovery is still pending.
fn ready_now<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(std::task::Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("call waited for the running recovery"),
    }
}

/// A review command on top of the first commit, which every planner state
/// accepts.
fn after_first(f: &Fixture, n: u128) -> CommandBodyV1 {
    let mut body = f.body(n);
    body.expected_head = CommitSeq(1);
    body.operation = OperationV1::SetReviewDisposition(ReviewDispositionV1 {
        targets: vec![crate::test_support::id(700)],
        disposition: ReviewDisposition::Reviewed,
        reason: "synthetic".into(),
    });
    body
}

/// Awaits a call that reads storage but must not wait for the running
/// recovery, which stays held until the test releases it.
async fn answers<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), future)
        .await
        .expect("call waited for the running recovery")
}

#[tokio::test]
async fn status_and_command_cancel_answer_while_recovery_runs() {
    let f = Fixture::new().await;
    let late = f.body(91);
    let late_auth = f.approve(&late).await;
    let (body, _dir, recovery) = held_recovery(&f).await;
    let digest = command_digest(&body).unwrap();

    assert_eq!(
        f.service.replay_health().unwrap(),
        Health::RecoveryInProgress
    );
    // A committed command's history answers; a missing one stays unknown.
    let status = answers(f.service.command_result(f.ctx(), body.command_id, digest))
        .await
        .unwrap();
    assert_eq!(status.state, CommandState::Committed);
    assert_eq!(status.commit, Some(CommitSeq(1)));
    assert_eq!(status.health, vec![Health::RecoveryInProgress]);
    let canceled = answers(f.service.cancel(f.ctx(), body.command_id, digest))
        .await
        .unwrap();
    assert_eq!(canceled.state, CommandState::Committed);
    assert_eq!(canceled.health, vec![Health::RecoveryInProgress]);
    let missing = answers(f.service.command_result(
        f.ctx(),
        late.command_id,
        command_digest(&late).unwrap(),
    ))
    .await
    .unwrap();
    assert_eq!(missing.state, CommandState::ResultUnknown);
    assert_eq!(missing.health, vec![Health::RecoveryInProgress]);
    // A new command reads history before it needs the prefix.
    let refused = answers(f.service.submit(f.ctx(), late, late_auth)).await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::ResultUnknown);

    f.service.hold_recovery(false);
    recovery.await.unwrap().unwrap();
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    let status = f
        .service
        .command_result(f.ctx(), body.command_id, digest)
        .await
        .unwrap();
    assert_eq!(status.state, CommandState::Committed);
    assert_eq!(status.health, vec![Health::Healthy]);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn a_preview_during_recovery_has_an_incomplete_basis() {
    let f = Fixture::new().await;
    let (_body, _dir, recovery) = held_recovery(&f).await;
    let next = after_first(&f, 91);

    let refused = ready_now(f.service.preview(f.ctx(), next.clone()));
    assert_eq!(refused.unwrap_err().class, ErrorClass::IncompleteBasis);

    f.service.hold_recovery(false);
    recovery.await.unwrap().unwrap();
    f.service.preview(f.ctx(), next).await.unwrap();
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cancel_stops_recovery_and_leaves_source_unchanged() {
    let f = Fixture::new().await;
    assert!(!f.service.cancel_recovery().unwrap());
    let (body, _dir, recovery) = held_recovery(&f).await;

    assert!(f.service.cancel_recovery().unwrap());
    let error = recovery.await.unwrap().unwrap_err();
    assert_eq!(error.class, ErrorClass::Canceled);
    assert_eq!(
        f.service.replay_health().unwrap(),
        Health::RecoveryInProgress
    );
    assert_eq!(
        f.service
            .preview(f.ctx(), f.body(91))
            .await
            .unwrap_err()
            .class,
        ErrorClass::IncompleteBasis
    );

    // The canceled run leaves nothing behind: a later recovery succeeds and
    // the source still holds exactly the one committed command.
    f.service.hold_recovery(false);
    crate::test_support::recover_service(&f.service).await;
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    let status = f
        .service
        .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
        .await
        .unwrap();
    assert_eq!(status.state, CommandState::Committed);
    f.service.close().await.unwrap();
    assert_eq!(f.prefix().await.through, CommitSeq(1));
}

#[tokio::test]
async fn cancel_after_the_last_replayed_commit_still_cancels() {
    let f = Fixture::new().await;
    let (_body, _dir, recovery) = held_recovery(&f).await;
    // With one commit, the checkpoints are: at the start,
    // before the commit, after the replay loop, and between the final audits.
    for reached in 2..=4 {
        f.service.step_recovery();
        wait_for(&f.service.inner.recovery.reached, || {
            f.service.recovery_held() == reached
        })
        .await;
    }

    assert!(f.service.cancel_recovery().unwrap());
    assert_eq!(
        recovery.await.unwrap().unwrap_err().class,
        ErrorClass::Canceled
    );
    assert_eq!(
        f.service.replay_health().unwrap(),
        Health::RecoveryInProgress
    );
    f.service.hold_recovery(false);
    f.service.close().await.unwrap();
    assert_eq!(f.prefix().await.through, CommitSeq(1));
}

#[tokio::test]
async fn close_cancels_running_recovery() {
    let f = Fixture::new().await;
    let (_body, _dir, recovery) = held_recovery(&f).await;

    tokio::time::timeout(std::time::Duration::from_secs(20), f.service.close())
        .await
        .expect("close waited for the held recovery")
        .unwrap();
    assert_eq!(
        recovery.await.unwrap().unwrap_err().class,
        ErrorClass::Canceled
    );
    assert!(!f.service.cancel_recovery().unwrap());
    assert_eq!(f.prefix().await.through, CommitSeq(1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_never_calls_a_missing_command_absent_while_recovery_publishes() {
    let f = Fixture::new().await;
    let (_body, _dir, recovery) = held_recovery(&f).await;
    let body = f.body(91);
    let (finished, published) = std::sync::mpsc::channel();
    let recovery = tokio::spawn(async move {
        let report = recovery.await.unwrap();
        let _ = finished.send(());
        report
    });
    // Neither history nor admission holds the command. While cancel asks the
    // host to show that result, the held recovery finishes and publishes.
    let service = f.service.clone();
    *f.host.on_missing.lock().unwrap() = Some(Box::new(move || {
        service.hold_recovery(false);
        published
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("recovery did not publish");
        assert_eq!(service.replay_health().unwrap(), Health::Healthy);
    }));

    let canceled = f
        .service
        .cancel(f.ctx(), body.command_id, command_digest(&body).unwrap())
        .await
        .unwrap();
    assert_eq!(canceled.state, CommandState::ResultUnknown);
    recovery.await.unwrap().unwrap();
    let canceled = f
        .service
        .cancel(f.ctx(), body.command_id, command_digest(&body).unwrap())
        .await
        .unwrap();
    assert_eq!(canceled.state, CommandState::DefinitelyNotCommitted);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn closing_check_rejects_a_source_that_changed_after_replay() {
    let f = Fixture::new().await;
    let dir = tempfile::tempdir().unwrap();
    let destination = destination(&dir).await;
    let empty = crate::replay::empty_destination(&destination)
        .await
        .unwrap();
    let replayed = {
        let store = f.service.inner.store.read().await;
        crate::ReplayCoordinator::rebuild_inner(
            &store.as_ref().unwrap().history(),
            &destination,
            empty,
            &crate::replay::RecoveryControl::default(),
        )
        .await
        .unwrap()
    };
    // The source gains a commit after the replay read it.
    let body = f.body(90);
    f.service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap();
    let (_, closing) = {
        let store = f.service.inner.store.read().await;
        store
            .as_ref()
            .unwrap()
            .writer()
            .audited_evidence()
            .await
            .unwrap()
    };
    assert_eq!(
        replayed.close(closing).unwrap_err().class,
        ErrorClass::IntegrityFailure
    );
    destination.close().await.unwrap();
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn a_recovery_with_work_queued_behind_it_refuses_and_changes_nothing() {
    let f = Fixture::new().await;
    let body = f.body(90);
    let dir = tempfile::tempdir().unwrap();
    // The recovery waits for the writer first; the command queues behind it.
    let serial = f.service.inner.serial.lock().await;
    let mut recovery = pin!(f.service.recover_into(destination(&dir).await));
    assert!(
        recovery
            .as_mut()
            .poll(&mut Context::from_waker(std::task::Waker::noop()))
            .is_pending()
    );
    // This single-threaded runtime runs the recovery task before this one
    // resumes.
    tokio::task::yield_now().await;
    let task = f.spawn(&body).await;
    wait_pending(
        &f.service,
        f.ctx(),
        body.command_id,
        command_digest(&body).unwrap(),
    )
    .await;
    drop(serial);

    assert_eq!(recovery.await.unwrap_err().class, ErrorClass::ResultUnknown);
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    // The prefix stands, so the queued command commits on it.
    let committed = task.await.unwrap().unwrap();
    assert_eq!(committed.commit, Some(CommitSeq(1)));
    assert!(!f.service.cancel_recovery().unwrap());
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn a_nonempty_destination_is_refused_without_changing_the_service() {
    let f = Fixture::new().await;
    let body = f.body(90);
    f.service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap();
    // A destination that already holds a replayed history.
    let dir = tempfile::tempdir().unwrap();
    f.service
        .recover_into(destination(&dir).await)
        .await
        .unwrap();

    let refused = f
        .service
        .recover_into(destination(&dir).await)
        .await
        .unwrap_err();
    assert_eq!(refused, EngineError::refused("destination"));
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    let next = after_first(&f, 91);
    f.service.preview(f.ctx(), next).await.unwrap();
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_store_during_recovery_keeps_the_prior_health() {
    let f = Fixture::new().await;
    let (_body, _dir, recovery) = held_recovery(&f).await;
    // Every source connection is taken before the replay reads history, so
    // the read times out on the pool as it would behind other readers.
    let mut held = vec![];
    {
        let store = f.service.inner.store.read().await;
        let history = store.as_ref().unwrap().history();
        for _ in 0..4 {
            held.push(history.stream_prefix(CommitSeq(1)).await.unwrap());
        }
    }
    f.service.hold_recovery(false);

    assert_eq!(
        recovery.await.unwrap().unwrap_err(),
        EngineError::unavailable()
    );
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    drop(held);
    let next = after_first(&f, 91);
    f.service.preview(f.ctx(), next).await.unwrap();
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn finished_admissions_do_not_block_recovery() {
    let f = Fixture::new().await;
    let body = f.body(90);
    let digest = command_digest(&body).unwrap();
    // Cancel the command while it waits for the writer, so it settles
    // without a commit.
    let serial = f.service.inner.serial.lock().await;
    let task = f.spawn(&body).await;
    wait_pending(&f.service, f.ctx(), body.command_id, digest).await;
    let canceled = f
        .service
        .cancel(f.ctx(), body.command_id, digest)
        .await
        .unwrap();
    assert_eq!(canceled.state, CommandState::DefinitelyNotCommitted);
    drop(serial);
    task.await.unwrap().unwrap();

    crate::test_support::recover_service(&f.service).await;
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    let status = f
        .service
        .command_result(f.ctx(), body.command_id, digest)
        .await
        .unwrap();
    assert_eq!(status.state, CommandState::DefinitelyNotCommitted);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn a_dropped_recovery_caller_leaves_no_recovery_behind() {
    let f = Fixture::new().await;
    let (_body, _dir, recovery) = held_recovery(&f).await;
    recovery.abort();
    assert!(recovery.await.unwrap_err().is_cancelled());

    // The service's own task finishes the recovery.
    f.service.hold_recovery(false);
    // The recovery holds the writer until it publishes.
    drop(
        tokio::time::timeout(Duration::from_secs(20), f.service.inner.serial.lock())
            .await
            .expect("the recovery did not finish"),
    );
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    assert!(!f.service.cancel_recovery().unwrap());
    let next = after_first(&f, 91);
    f.service.preview(f.ctx(), next).await.unwrap();
    f.service.close().await.unwrap();
}
