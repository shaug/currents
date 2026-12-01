//! Finished admissions make room for new work; unfinished ones never do.
use super::*;
use crate::test_support::{Fixture, id};

/// An admission of `preview` in `phase`, as a submit leaves it.
fn admitted(preview: &PreviewV1, phase: Phase, order: u64) -> Admission {
    Admission {
        digest: preview.digest,
        actor: id(800),
        grant_id: id(900),
        preview: preview.clone(),
        control: Arc::new(CommitControl::default()),
        phase,
        result: None,
        retained_bytes: 1,
        order,
    }
}

#[tokio::test]
async fn finished_admissions_do_not_count_against_the_limit() {
    let f = Fixture::new().await;
    let preview = f.service.preview(f.ctx(), f.body(91)).await.unwrap();
    {
        let mut admissions = f.service.inner.admissions.lock().await;
        for n in 0..MAX_ADMISSIONS {
            admissions.insert(
                id(5000 + n as u128),
                admitted(&preview, Phase::Queued, n as u64),
            );
        }
    }
    let body = f.body(90);
    let auth = f.approve(&body).await;
    // Unfinished work fills the ledger.
    assert_eq!(
        f.service
            .submit(f.ctx(), body.clone(), f.auth(auth.approval.clone()))
            .await
            .unwrap_err(),
        EngineError::invalid()
    );

    for entry in f.service.inner.admissions.lock().await.values_mut() {
        entry.phase = Phase::Settled;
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
        EngineError::invalid()
    );
    f.service.close().await.unwrap();
}
