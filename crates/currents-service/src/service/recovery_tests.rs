//! Status, cancel and close must not wait for a running recovery.
use super::*;
use crate::test_support::{Fixture, wait_for};
use currents_cipher::{CipherProfileV1, DatasetKey};
use std::{future::Future, pin::pin, task::Context, task::Poll};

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
    let destination = EncryptedStore::open(
        &dir.path().join("replay.db"),
        DatasetKey::new([0x56; 32]),
        CipherProfileV1,
    )
    .await
    .unwrap();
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
    let status = ready_now(f.service.command_result(f.ctx(), body.command_id, digest)).unwrap();
    assert_eq!(status.state, CommandState::ResultUnknown);
    assert_eq!(status.health, vec![Health::RecoveryInProgress]);
    let canceled = ready_now(f.service.cancel(f.ctx(), body.command_id)).unwrap();
    assert_eq!(canceled.state, CommandState::ResultUnknown);
    let refused = ready_now(f.service.submit(f.ctx(), late, late_auth));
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
        ErrorClass::ResultUnknown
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
async fn cancel_never_calls_a_committed_command_absent_while_recovery_publishes() {
    let f = Fixture::new().await;
    let (body, _dir, recovery) = held_recovery(&f).await;
    let (finished, published) = std::sync::mpsc::channel();
    let recovery = tokio::spawn(async move {
        let report = recovery.await.unwrap();
        let _ = finished.send(());
        report
    });
    // Cancel finds no admission for the committed command. While it asks the
    // host to show that result, the held recovery finishes and publishes.
    let service = f.service.clone();
    *f.host.on_missing.lock().unwrap() = Some(Box::new(move || {
        service.hold_recovery(false);
        published
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("recovery did not publish");
        assert_eq!(service.replay_health().unwrap(), Health::Healthy);
    }));

    let canceled = f.service.cancel(f.ctx(), body.command_id).await.unwrap();
    assert_eq!(canceled.state, CommandState::ResultUnknown);
    recovery.await.unwrap().unwrap();
    let canceled = f.service.cancel(f.ctx(), body.command_id).await.unwrap();
    assert_eq!(canceled.state, CommandState::Committed);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn closing_check_rejects_a_source_that_changed_after_replay() {
    let f = Fixture::new().await;
    let dir = tempfile::tempdir().unwrap();
    let destination = EncryptedStore::open(
        &dir.path().join("replay.db"),
        DatasetKey::new([0x56; 32]),
        CipherProfileV1,
    )
    .await
    .unwrap();
    let replayed = {
        let store = f.service.inner.store.read().await;
        crate::ReplayCoordinator::rebuild_inner(
            &store.as_ref().unwrap().history(),
            &destination,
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
