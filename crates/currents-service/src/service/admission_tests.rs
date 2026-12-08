//! Finished admissions make room for new work; unfinished ones never do.
use super::*;
use crate::test_support::{Fixture, id, wait_pending};

/// An admission of `preview` waiting for the writer, or settled without a
/// commit once its task finished.
fn admitted(preview: &PreviewV1, finished: Option<u64>) -> Admission {
    Admission {
        digest: preview.digest,
        actor: id(800),
        grant_id: id(900),
        preview: preview.clone(),
        control: Arc::new(CommitControl::default()),
        phase: if finished.is_some() {
            Phase::Settled
        } else {
            Phase::Queued
        },
        result: None,
        retained_bytes: 1,
        finished,
    }
}

#[tokio::test]
async fn finished_admissions_do_not_count_against_the_limit() {
    let f = Fixture::new().await;
    let preview = f.service.preview(f.ctx(), f.body(91)).await.unwrap();
    {
        let mut admissions = f.service.inner.admissions.lock().await;
        for n in 0..MAX_ADMISSIONS {
            admissions.insert(id(5000 + n as u128), admitted(&preview, None));
        }
    }
    let body = f.body(90);
    let auth = f.approve(&body).await;
    // Unfinished work fills the ledger, and a retry can work once it
    // finishes.
    assert_eq!(
        f.service
            .submit(f.ctx(), body.clone(), f.auth(auth.approval.clone()))
            .await
            .unwrap_err(),
        EngineError::unavailable()
    );

    for (n, entry) in f
        .service
        .inner
        .admissions
        .lock()
        .await
        .values_mut()
        .enumerate()
    {
        entry.phase = Phase::Settled;
        entry.finished = Some(n as u64);
    }
    let committed = f.service.submit(f.ctx(), body, auth).await.unwrap();
    assert_eq!(committed.commit, Some(CommitSeq(1)));
    // The oldest finished entry made room; the next one still checks its
    // digest.
    let other = Digest([7; 32]);
    let dropped = f
        .service
        .command_result(f.ctx(), id(5000), other)
        .await
        .unwrap();
    assert_eq!(dropped.state, CommandState::DefinitelyNotCommitted);
    assert_eq!(
        f.service
            .command_result(f.ctx(), id(5001), other)
            .await
            .unwrap_err(),
        EngineError::refused("digest")
    );
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn a_canceled_command_waiting_for_the_writer_keeps_its_entry() {
    let f = Fixture::new().await;
    let canceled = f.body(90);
    let digest = command_digest(&canceled).unwrap();
    // Cancel the command while its task waits for the writer.
    let serial = f.service.inner.serial.lock().await;
    let task = f.spawn(&canceled).await;
    wait_pending(&f.service, f.ctx(), canceled.command_id, digest).await;
    f.service
        .cancel(f.ctx(), canceled.command_id, digest)
        .await
        .unwrap();
    let preview = f.service.preview(f.ctx(), f.body(92)).await.unwrap();
    {
        let mut admissions = f.service.inner.admissions.lock().await;
        for n in 1..MAX_ADMISSIONS {
            admissions.insert(id(5000 + n as u128), admitted(&preview, None));
        }
    }

    // Its task has not run, so its entry makes no room. An admitted submit
    // would wait for the writer this test holds.
    let next = f.body(91);
    let auth = f.approve(&next).await;
    let submit = f.service.submit(f.ctx(), next, auth);
    let refused = tokio::time::timeout(std::time::Duration::from_secs(20), submit)
        .await
        .expect("the submit was admitted and waited for the writer");
    assert_eq!(refused.unwrap_err(), EngineError::unavailable());
    drop(serial);
    let settled = task.await.unwrap().unwrap();
    assert_eq!(settled.state, CommandState::DefinitelyNotCommitted);
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_submit_leaves_its_task_tracked() {
    let f = Fixture::new().await;
    let body = f.body(90);
    let auth = f.approve(&body).await;
    // The task cannot finish while the test holds the writer.
    let serial = f.service.inner.serial.lock().await;
    {
        let submit = f.service.submit(f.ctx(), body.clone(), auth);
        let mut submit = std::pin::pin!(submit);
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                let waker = std::task::Waker::noop();
                let poll = submit
                    .as_mut()
                    .poll(&mut std::task::Context::from_waker(waker));
                assert!(poll.is_pending());
                if f.service
                    .inner
                    .admissions
                    .try_lock()
                    .is_ok_and(|admissions| admissions.contains_key(&body.command_id))
                {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the command was not admitted");
    }
    assert_eq!(f.service.inner.tasks.lock().unwrap().len(), 1);
    drop(serial);
    f.service.drain().await.unwrap();
    assert!(f.service.inner.tasks.lock().unwrap().is_empty());
    let found = f
        .service
        .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
        .await
        .unwrap();
    assert_eq!(found.state, CommandState::Committed);
    f.service.close().await.unwrap();
}
