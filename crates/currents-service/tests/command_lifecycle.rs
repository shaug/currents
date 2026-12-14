//! CUR010 qualification through the service surface and real encrypted storage.
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
use currents_accounting::test_fixtures::{self, ClosureFault};
use currents_domain::audit_trail::AuditTrail;
use currents_planning::calendar::CalendarEngine;
use currents_protocol::{
    CommandBodyV1, MAX_COLLECTION_ITEMS, MAX_MESSAGE_BYTES, OperationV1, QueryOutputV1,
    QueryResponseV1, QueryV1, canonical_bytes, command_digest,
};
use currents_service::{self as service_api, CommandPlan, CommandPlanner, ImportEvidence};
use currents_types::{
    errors::{EngineError, ErrorClass, Health, SafeNextAction},
    ids::{CommitSeq, Digest, SessionId, UnitId},
    ledger::{UnitCatalogV1, UnitDefinition, UnitKind},
    queries::ReviewItemV1,
    records::{AuthoritativeRecordV1, ReviewDisposition, RevisionV1},
    requests::ReviewDispositionV1,
    results::{AccountingIntent, CommandState, MetadataDeclarationV1},
    state::DomainState,
};
use std::sync::Arc;
use support::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_010_1() {
    let f = Fixture::new().await;
    let body = f.body(10);
    let digest = command_digest(&body).unwrap();
    let control = Arc::new(test_fixtures::fault_control(
        ClosureFault::LostCommitAcknowledgment,
    ));
    f.service
        .set_test_control(body.command_id, control.clone())
        .unwrap();
    let auth = f.approve(&body).await;
    let caller = tokio::spawn({
        let s = f.service.clone();
        let b = body.clone();
        let c = f.ctx();
        async move { s.submit(c, b, auth).await }
    });
    wait_paused(&control).await;
    caller.abort(); // Lost caller, not cancellation of the admitted writer.
    test_fixtures::release_control(&control);
    f.service.drain().await.unwrap();
    f.service.close().await.unwrap();
    let reopened = f.reopen().await;
    // History holds the commit, so status finds it before recovery.
    let found = reopened
        .command_result(f.ctx(), body.command_id, digest)
        .await
        .unwrap();
    assert_eq!(found.state, CommandState::Committed);
    assert_eq!(found.health, vec![Health::RecoveryInProgress]);
    recover_service(&reopened).await;
    f.host.reconnect(); // Same original scope, new session and fresh capability.
    let retry = reopened
        .submit(f.ctx(), body.clone(), f.auth(None))
        .await
        .unwrap();
    assert_eq!(retry.state, CommandState::Committed);
    assert_eq!(retry.commit, Some(CommitSeq(1)));
    assert_eq!(
        retry,
        reopened
            .command_result(f.ctx(), body.command_id, digest)
            .await
            .unwrap()
    );
    let mut changed = body.clone();
    changed.expected_head = CommitSeq(1);
    assert_eq!(
        reopened
            .submit(f.ctx(), changed, f.auth(None))
            .await
            .unwrap_err(),
        EngineError::refused("command_id")
    );
    f.host
        .unrelated
        .store(true, std::sync::atomic::Ordering::SeqCst);
    for d in [digest, Digest([99; 32])] {
        assert_eq!(
            reopened
                .command_result(f.ctx(), body.command_id, d)
                .await
                .unwrap_err()
                .class,
            ErrorClass::Unauthorized
        );
    }
    assert_eq!(
        reopened
            .cancel(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap_err()
            .class,
        ErrorClass::Unauthorized
    );
    f.host
        .unrelated
        .store(false, std::sync::atomic::Ordering::SeqCst);
    reopened.close().await.unwrap();
    f.assert_durable(1, &retry).await;
    // Settled committed commands cannot exhaust the bounded in-flight ledger.
    let f = Fixture::new().await;
    let first = f.body(100);
    f.service
        .submit(f.ctx(), first.clone(), f.approve(&first).await)
        .await
        .unwrap();
    for head in 1..=1025 {
        let mut body = f.body(1000 + u128::from(head));
        body.expected_head = CommitSeq(head);
        body.operation = OperationV1::SetReviewDisposition(ReviewDispositionV1 {
            targets: vec![id(700)],
            disposition: ReviewDisposition::Reviewed,
            reason: "synthetic".into(),
        });
        let result = f
            .service
            .submit(f.ctx(), body.clone(), f.approve(&body).await)
            .await
            .unwrap();
        assert_eq!(result.commit, Some(CommitSeq(head + 1)));
    }
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_010_2() {
    let f = Fixture::new().await;
    let first = f.body(20);
    let second = f.body(21);
    let held = Arc::new(test_fixtures::fault_control(
        ClosureFault::LostCommitAcknowledgment,
    ));
    f.service
        .set_test_control(first.command_id, held.clone())
        .unwrap();
    let approved = f.approve(&second).await;
    let a = f.spawn(&first).await;
    wait_paused(&held).await;
    let b = f.spawn_approved(&second, approved);
    wait_pending(
        &f.service,
        f.ctx(),
        second.command_id,
        command_digest(&second).unwrap(),
    )
    .await;
    assert_eq!(
        f.service
            .command_result(f.ctx(), second.command_id, command_digest(&second).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::Pending
    );
    test_fixtures::release_control(&held);
    assert_eq!(a.await.unwrap().unwrap().state, CommandState::ResultUnknown);
    assert_eq!(
        b.await.unwrap().unwrap_err().class,
        ErrorClass::ResultUnknown
    );
    f.service.close().await.unwrap();
    let reopened = f.reopen().await;
    assert_eq!(
        reopened
            .command_result(f.ctx(), second.command_id, command_digest(&second).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::ResultUnknown
    );
    recover_service(&reopened).await;
    assert_eq!(
        reopened
            .command_result(f.ctx(), second.command_id, command_digest(&second).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::DefinitelyNotCommitted
    );
    assert_eq!(
        reopened
            .command_result(f.ctx(), first.command_id, command_digest(&first).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::Committed
    );
    reopened.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_010_3() {
    let f = Fixture::new().await;
    let first = f.body(30);
    let other = f.body(31);
    let a = f.approve(&first).await;
    let b = f.approve(&other).await;
    let (x, y) = tokio::join!(
        f.service.submit(f.ctx(), first, a),
        f.service.submit(f.ctx(), other, b)
    );
    assert_eq!(usize::from(x.is_ok()) + usize::from(y.is_ok()), 1);
    assert_eq!(x.err().or(y.err()).unwrap().class, ErrorClass::StaleBasis);
    f.service.close().await.unwrap();
    // A queued command must sample current revocation and clock, not admission time.
    for expire in [false, true] {
        let f = Fixture::new().await;
        let held = Arc::new(test_fixtures::fault_control(
            ClosureFault::LostCommitAcknowledgment,
        ));
        let first = f.body(32);
        f.service
            .set_test_control(first.command_id, held.clone())
            .unwrap();
        let second = f.body(33);
        let approved = f.approve(&second).await;
        let a = f.spawn(&first).await;
        wait_paused(&held).await;
        let b = f.spawn_approved(&second, approved);
        wait_pending(
            &f.service,
            f.ctx(),
            second.command_id,
            command_digest(&second).unwrap(),
        )
        .await;
        if expire {
            f.clock.advance(301);
        } else {
            f.host
                .revoked
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        test_fixtures::release_control(&held);
        let _ = a.await.unwrap();
        // An expired approval asks for a new preview; a revoked grant asks
        // the client to authenticate again.
        let error = b.await.unwrap().unwrap_err();
        let expected = if expire {
            (ErrorClass::StaleBasis, SafeNextAction::RefreshBasis)
        } else {
            (ErrorClass::Unauthorized, SafeNextAction::Authenticate)
        };
        assert_eq!((error.class, error.next_action), expected);
        f.service.close().await.unwrap();
    }
    for mismatch in 0..5 {
        let f = Fixture::new().await;
        let mut b = f.body(40);
        let mut a = f.approve(&b).await;
        match mismatch {
            0 => {
                let OperationV1::SetDatasetPolicy(v) = &mut b.operation else {
                    panic!()
                };
                v.prior_version = Some(1);
            }
            1 => {
                f.host.corrupt_approval_effects(b.command_id);
            }
            2 => {
                a.session = id::<SessionId>(777);
            }
            3 => {
                f.clock.advance(300);
            } // Expiry boundary is exclusive.
            _ => {
                f.host.reconnect();
                a = f.auth(a.approval);
            }
        }
        // An expired preview, or none for this session, asks for a new
        // preview; an approval that differs from its preview is refused.
        let error = f.service.submit(f.ctx(), b, a).await.unwrap_err();
        let expected = if mismatch >= 3 {
            (ErrorClass::StaleBasis, SafeNextAction::RefreshBasis)
        } else {
            (ErrorClass::Unauthorized, SafeNextAction::Authenticate)
        };
        assert_eq!((error.class, error.next_action), expected, "{mismatch}");
        f.service.close().await.unwrap();
    }
    let f = Fixture::new().await;
    assert_eq!(
        f.production().await.err().map(|e| e.class),
        Some(ErrorClass::Unauthorized)
    );
    let query = f.query();
    let response = f.service.query(f.ctx(), query.clone()).await.unwrap();
    assert_eq!(response.basis, *query.basis());
    let bytes = canonical_bytes(&response).unwrap();
    assert!(
        !String::from_utf8(bytes)
            .unwrap()
            .contains("EXCLUDED-REVIEW-CANARY")
    );
    let QueryOutputV1::Review(rows) = &response.output else {
        panic!("wrong output")
    };
    assert_eq!(rows.items.len(), 1);
    let forbidden = f.review_query(CommitSeq(0), vec![id(700), id(701)]);
    assert_eq!(
        f.service.query(f.ctx(), forbidden).await.unwrap_err().class,
        ErrorClass::Unauthorized
    );
    f.host
        .unrelated
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        f.service.query(f.ctx(), query).await.unwrap_err().class,
        ErrorClass::Unauthorized
    );
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_010_4() {
    if let Some(path) = std::env::var_os("CUR010_CRASH_PATH") {
        let path = std::path::PathBuf::from(path);
        let f = Fixture::at_path(path.clone()).await;
        let body = f.body(70);
        let control = Arc::new(test_fixtures::fault_control(
            ClosureFault::LostCommitAcknowledgment,
        ));
        f.service
            .set_test_control(body.command_id, control.clone())
            .unwrap();
        let _task = f.spawn(&body).await;
        wait_paused(&control).await;
        use std::io::Write;
        println!("CUR010_COMMIT_SUBMITTED");
        std::io::stdout().flush().unwrap();
        std::future::pending::<()>().await;
        return;
    }
    let f = Fixture::new().await;
    let first = f.body(50);
    let queued = f.body(51);
    let held = Arc::new(test_fixtures::fault_control(
        ClosureFault::LostCommitAcknowledgment,
    ));
    f.service
        .set_test_control(first.command_id, held.clone())
        .unwrap();
    let approved = f.approve(&queued).await;
    let a = f.spawn(&first).await;
    wait_paused(&held).await;
    let b = f.spawn_approved(&queued, approved);
    wait_pending(
        &f.service,
        f.ctx(),
        queued.command_id,
        command_digest(&queued).unwrap(),
    )
    .await;
    assert_eq!(
        f.service
            .cancel(f.ctx(), queued.command_id, command_digest(&queued).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::DefinitelyNotCommitted
    );
    assert_eq!(
        f.service
            .cancel(f.ctx(), first.command_id, command_digest(&first).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::Pending
    );
    test_fixtures::release_control(&held);
    assert_eq!(a.await.unwrap().unwrap().state, CommandState::ResultUnknown);
    assert_eq!(
        b.await.unwrap().unwrap().state,
        CommandState::DefinitelyNotCommitted
    );
    f.service.close().await.unwrap();
    let reopened = f.reopen().await;
    recover_service(&reopened).await;
    assert_eq!(
        reopened
            .cancel(f.ctx(), first.command_id, command_digest(&first).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::Committed
    );
    assert_eq!(
        reopened
            .command_result(f.ctx(), queued.command_id, command_digest(&queued).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::DefinitelyNotCommitted
    );
    reopened.close().await.unwrap();
    // A real precommit native closure rolls back all native/domain/result effects.
    let f = Fixture::new().await;
    let initial = f.prefix().await;
    let body = f.body(52);
    let control = Arc::new(test_fixtures::fault_control(
        ClosureFault::PauseBeforeCommit,
    ));
    f.service
        .set_test_control(body.command_id, control.clone())
        .unwrap();
    let task = f.spawn(&body).await;
    wait_paused(&control).await;
    assert_eq!(control.completed_operations(), 5);
    assert_eq!(
        f.service
            .cancel(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::Pending
    );
    let result = task.await.unwrap();
    assert_eq!(result.unwrap_err().class, ErrorClass::Canceled);
    assert_eq!(
        f.service
            .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::DefinitelyNotCommitted
    );
    f.service.close().await.unwrap();
    let reopened = f.reopen().await;
    recover_service(&reopened).await;
    assert_eq!(
        reopened
            .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::DefinitelyNotCommitted
    );
    reopened.close().await.unwrap();
    assert_eq!(
        f.prefix().await,
        initial,
        "rollback must preserve the exact native/domain prefix"
    );
    // Lock/close cancels queued work and drains a submitted COMMIT before close.
    for submitted in [false, true] {
        let f = Fixture::new().await;
        let first = f.body(60);
        let queued = f.body(61);
        let control = Arc::new(test_fixtures::fault_control(if submitted {
            ClosureFault::LostCommitAcknowledgment
        } else {
            ClosureFault::PauseBeforeCommit
        }));
        f.service
            .set_test_control(first.command_id, control.clone())
            .unwrap();
        let approved = f.approve(&queued).await;
        let a = f.spawn(&first).await;
        wait_paused(&control).await;
        assert!(if submitted {
            control.commit_submitted()
        } else {
            control.completed_operations() == 5
        });
        let b = f.spawn_approved(&queued, approved);
        wait_pending(
            &f.service,
            f.ctx(),
            queued.command_id,
            command_digest(&queued).unwrap(),
        )
        .await;
        let close = tokio::spawn({
            let service = f.service.clone();
            async move { service.close().await }
        });
        wait_for(&f.host.revocation, || {
            f.host.revoked.load(std::sync::atomic::Ordering::SeqCst)
        })
        .await;
        if submitted {
            assert!(!close.is_finished());
            test_fixtures::release_control(&control);
        }
        close.await.unwrap().unwrap();
        let result = a.await.unwrap();
        if submitted {
            assert_eq!(result.unwrap().state, CommandState::ResultUnknown);
        } else {
            assert_eq!(result.unwrap_err().class, ErrorClass::Canceled);
        }
        assert_eq!(
            b.await.unwrap().unwrap().state,
            CommandState::DefinitelyNotCommitted
        );
        assert_eq!(
            f.service
                .command_result(f.ctx(), first.command_id, command_digest(&first).unwrap())
                .await
                .unwrap_err()
                .class,
            ErrorClass::Locked
        );
        let reopened = f.reopen().await;
        recover_service(&reopened).await;
        assert_eq!(
            reopened
                .command_result(f.ctx(), first.command_id, command_digest(&first).unwrap())
                .await
                .unwrap()
                .state,
            if submitted {
                CommandState::Committed
            } else {
                CommandState::DefinitelyNotCommitted
            }
        );
        reopened.close().await.unwrap();
    }
    // Process death after COMMIT submission may resolve to absence, never assume
    // that result until the reopened encrypted authority audit has completed.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("killed.db");
    let output = std::fs::File::create(directory.path().join("child.log")).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "cur_010_4", "--nocapture"])
        .env("CUR010_CRASH_PATH", &path)
        .stdout(std::process::Stdio::piped())
        .stderr(output)
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(stdout).lines() {
            if line.unwrap_or_default().contains("CUR010_COMMIT_SUBMITTED") {
                let _ = send.send(());
                return;
            }
        }
    });
    let submitted = receive
        .recv_timeout(std::time::Duration::from_secs(20))
        .is_ok();
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    reader.join().unwrap();
    assert!(submitted, "child never submitted COMMIT");
    let f = Fixture::unrecovered(path).await;
    let body = f.body(70);
    assert_eq!(
        f.service
            .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::ResultUnknown
    );
    recover_service(&f.service).await;
    let body = f.body(70);
    assert_eq!(
        f.service
            .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::DefinitelyNotCommitted
    );
    assert_eq!(f.prefix().await.through, CommitSeq(0));
    f.service.close().await.unwrap();
}

/// The default planner, with one part of command 81's plan changed.
struct Altered(fn(&mut CommandPlan, &DomainState));
impl CommandPlanner for Altered {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        let mut plan = Planner.prepare(body, state, trail, import, calendar)?;
        if body.command_id == id(81) {
            (self.0)(&mut plan, state);
        }
        Ok(plan)
    }
    fn query(
        &self,
        query: &QueryV1,
        scope: &currents_service::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<QueryResponseV1, EngineError> {
        Planner.query(query, scope, state, trail)
    }
}

/// Answers as `Planner` does, with each review row naming its first target
/// `targets` times and giving `reason` as its reason.
struct Padded {
    targets: usize,
    reason: String,
}
impl CommandPlanner for Padded {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        Planner.prepare(body, state, trail, import, calendar)
    }
    fn query(
        &self,
        query: &QueryV1,
        scope: &currents_service::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<QueryResponseV1, EngineError> {
        let mut response = Planner.query(query, scope, state, trail)?;
        if let QueryOutputV1::Review(rows) = &mut response.output {
            for item in &mut rows.items {
                let ReviewItemV1::Recorded(row) = item else {
                    continue;
                };
                row.targets = vec![row.targets[0]; self.targets];
                row.reason.clone_from(&self.reason);
            }
        }
        Ok(response)
    }
}

#[tokio::test]
async fn an_oversized_response_names_the_limit() {
    // One array past the item limit in a response under the byte limit,
    // then a response past the byte limit.
    for (targets, reason, under_byte_limit) in [
        (MAX_COLLECTION_ITEMS + 1, "synthetic".to_string(), true),
        (1, "x".repeat(MAX_MESSAGE_BYTES), false),
    ] {
        let padded = Arc::new(Padded { targets, reason });
        let f = Fixture::with_planner(padded.clone()).await;
        let answer = padded
            .query(
                &f.query(),
                &currents_service::ReadScope::Every,
                &f.state(),
                &AuditTrail::default(),
            )
            .unwrap();
        let bytes = serde_json::to_vec(&answer).unwrap().len();
        assert_eq!(bytes < MAX_MESSAGE_BYTES, under_byte_limit, "{bytes} bytes");
        let error = f.service.query(f.ctx(), f.query()).await.unwrap_err();
        assert_eq!(error.class, ErrorClass::ResponseTooLarge);
        assert_eq!(error.next_action, SafeNextAction::CorrectInput);
        f.service.close().await.unwrap();
    }
}

/// Pads command 81's effects to `records` records, each a new ID.
fn padded(plan: &mut CommandPlan, records: u128) {
    plan.effects.records = (0..records).map(|n| id(1_000_000 + n)).collect();
}

/// Checks that `f` refuses to preview command 81 with `ResponseTooLarge`.
async fn refuses_an_oversized_preview(f: &Fixture) {
    let error = f.service.preview(f.ctx(), f.body(81)).await.unwrap_err();
    assert_eq!(
        (error.class, error.next_action),
        (ErrorClass::ResponseTooLarge, SafeNextAction::CorrectInput)
    );
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn an_oversized_preview_names_the_limit() {
    // The closure holds 16,385 records within its 65,536-item limit, and
    // the preview passes the 16,384-item message limit.
    let f = Fixture::with_planner(Arc::new(Altered(|plan, _| padded(plan, 16_385)))).await;
    refuses_an_oversized_preview(&f).await;
}

#[tokio::test]
async fn an_oversized_plan_closure_names_the_limit() {
    // The closure passes its own 65,536-item limit.
    let f = Fixture::with_planner(Arc::new(Altered(|plan, _| padded(plan, 65_537)))).await;
    refuses_an_oversized_preview(&f).await;
}

fn review(f: &Fixture, n: u128, head: u64) -> CommandBodyV1 {
    let mut body = f.body(n);
    body.expected_head = CommitSeq(head);
    body.operation = OperationV1::SetReviewDisposition(ReviewDispositionV1 {
        targets: vec![id(700)],
        disposition: ReviewDisposition::Reviewed,
        reason: "synthetic".into(),
    });
    body
}

/// A unit the catalog command does not declare.
fn euro() -> UnitDefinition {
    UnitDefinition {
        id: id::<UnitId>(7005),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    }
}

async fn declare_catalog(f: &Fixture) {
    let body = f.body(80);
    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap();
    assert_eq!(result.commit, Some(CommitSeq(1)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_a_frozen_batch_that_differs_from_its_plan() {
    use currents_accounting::AccountingAdapter;
    // A well-formed batch for another intent: it declares a unit natively
    // while the plan's accounting has no effect.
    let f = Fixture::with_planner(Arc::new(Altered(|plan, state| {
        plan.frozen_batch = AccountingAdapter::freeze(
            &AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
                accounts: vec![],
                units: vec![euro()],
            }),
            state,
        )
        .unwrap();
    })))
    .await;
    declare_catalog(&f).await;
    let before = f.prefix().await;
    let body = review(&f, 81, 1);
    let error = f
        .service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap_err();
    assert_eq!(error.class, ErrorClass::IntegrityFailure);
    // Neither the domain history nor the native ledger moved.
    assert_eq!(f.prefix().await, before);
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    // A plan whose batch matches still goes through.
    let body = review(&f, 82, 1);
    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap();
    assert_eq!(result.commit, Some(CommitSeq(2)));
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_replay_refuses_is_refused_before_commit() {
    // The plan's batch is its own freeze, but its records name a unit that the
    // native ledger never declares, so replay's correspondence check refuses
    // the commit.
    let f = Fixture::with_planner(Arc::new(Altered(|plan, _| {
        let catalog = id(7006);
        plan.decision_plan
            .records
            .push(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
                id: catalog,
                revision: RevisionV1::first(catalog),
                units: vec![euro()],
            }));
        plan.effects.records.push(catalog.into());
    })))
    .await;
    declare_catalog(&f).await;
    let before = f.prefix().await;
    let body = review(&f, 81, 1);
    let error = f
        .service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap_err();
    assert_eq!(error.class, ErrorClass::IntegrityFailure);
    // Neither the domain history nor the native ledger moved.
    assert_eq!(f.prefix().await, before);
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    let found = f
        .service
        .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
        .await
        .unwrap();
    assert_eq!(found.state, CommandState::DefinitelyNotCommitted);
    assert_eq!(found.health, vec![Health::Healthy]);
    // The next command commits on the same head.
    let next = review(&f, 82, 1);
    let result = f
        .service
        .submit(f.ctx(), next.clone(), f.approve(&next).await)
        .await
        .unwrap();
    assert_eq!(result.commit, Some(CommitSeq(2)));
    assert_eq!(result.health, vec![Health::Healthy]);
    f.service.close().await.unwrap();
}

/// A cancel at the pause before COMMIT stops the commit before replay's
/// check moves the projection, so the projection stays at the prior head.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_commit_keeps_the_projection() {
    let f = Fixture::new().await;
    let before = f.state();
    let body = f.body(53);
    let control = Arc::new(test_fixtures::fault_control(
        ClosureFault::PauseBeforeCommit,
    ));
    f.service
        .set_test_control(body.command_id, control.clone())
        .unwrap();
    let task = f.spawn(&body).await;
    wait_paused(&control).await;
    f.service
        .cancel(f.ctx(), body.command_id, command_digest(&body).unwrap())
        .await
        .unwrap();
    assert_eq!(task.await.unwrap().unwrap_err().class, ErrorClass::Canceled);
    // No preview, command or query rebuilt it.
    let kept = f.service.verified_projection().unwrap();
    assert_eq!(kept.through(), before.through());
    assert_eq!(kept.domain_digest(), before.domain_digest());
    assert_eq!(kept.records(), before.records());
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_after_a_lost_acknowledgment_reads_history() {
    let f = Fixture::new().await;
    let body = f.body(120);
    let digest = command_digest(&body).unwrap();
    let control = Arc::new(test_fixtures::fault_control(
        ClosureFault::LostCommitAcknowledgment,
    ));
    f.service
        .set_test_control(body.command_id, control.clone())
        .unwrap();
    let auth = f.approve(&body).await;
    let task = f.spawn_approved(&body, f.auth(auth.approval.clone()));
    wait_paused(&control).await;
    test_fixtures::release_control(&control);
    let unknown = task.await.unwrap().unwrap();
    assert_eq!(unknown.state, CommandState::ResultUnknown);
    assert_eq!(unknown.health, vec![Health::ReopenRequired]);
    assert_eq!(f.service.replay_health().unwrap(), Health::ReopenRequired);
    // The same service answers the retry from history, with no reopen.
    let retry = f.service.submit(f.ctx(), body.clone(), auth).await.unwrap();
    assert_eq!(retry.state, CommandState::Committed);
    assert_eq!(retry.commit, Some(CommitSeq(1)));
    assert_eq!(retry.health, vec![Health::ReopenRequired]);
    assert_eq!(
        retry,
        f.service
            .command_result(f.ctx(), body.command_id, digest)
            .await
            .unwrap()
    );
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panicked_command_task_leaves_an_unknown_outcome() {
    let f = Fixture::new().await;
    let body = f.body(110);
    let digest = command_digest(&body).unwrap();
    f.host.panic_at_execution(body.command_id);
    let auth = f.approve(&body).await;
    let unknown = f
        .service
        .submit(f.ctx(), body.clone(), f.auth(auth.approval.clone()))
        .await
        .unwrap();
    assert_eq!(unknown.state, CommandState::ResultUnknown);
    // The service reports what a lost COMMIT acknowledgment reports.
    assert_eq!(f.service.replay_health().unwrap(), Health::ReopenRequired);
    assert_eq!(unknown.health, vec![Health::ReopenRequired]);
    assert_eq!(
        f.service
            .command_result(f.ctx(), body.command_id, digest)
            .await
            .unwrap(),
        unknown
    );
    assert_eq!(
        f.service
            .preview(f.ctx(), f.body(111))
            .await
            .unwrap_err()
            .class,
        ErrorClass::IncompleteBasis
    );
    assert_eq!(
        f.service.query(f.ctx(), f.query()).await.unwrap_err().class,
        ErrorClass::ResultUnknown
    );
    // An identical retry answers; a reused ID with other content is refused.
    let retry = f.service.submit(f.ctx(), body.clone(), auth).await.unwrap();
    assert_eq!(retry, unknown);
    let mut changed = body.clone();
    changed.expected_head = CommitSeq(1);
    assert_eq!(
        f.service
            .submit(f.ctx(), changed.clone(), f.approval(&body))
            .await
            .unwrap_err(),
        EngineError::refused("command_id")
    );
    f.service.close().await.unwrap();
    let reopened = f.reopen().await;
    recover_service(&reopened).await;
    assert_eq!(
        reopened
            .command_result(f.ctx(), body.command_id, digest)
            .await
            .unwrap()
            .state,
        CommandState::DefinitelyNotCommitted
    );
    reopened.close().await.unwrap();
}

/// Answers as `Planner` does, except that each query response claims an
/// integrity failure.
struct Alarmed;
impl CommandPlanner for Alarmed {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        Planner.prepare(body, state, trail, import, calendar)
    }
    fn query(
        &self,
        query: &QueryV1,
        scope: &currents_service::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<QueryResponseV1, EngineError> {
        let mut response = Planner.query(query, scope, state, trail)?;
        response.health = vec![Health::IntegrityFailed];
        Ok(response)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_report_the_services_health_and_history_stores_none() {
    let f = Fixture::with_planner(Arc::new(Alarmed)).await;
    let body = f.body(130);
    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.approve(&body).await)
        .await
        .unwrap();
    let health = vec![f.service.replay_health().unwrap()];
    assert_eq!(result.health, health);
    let response = f
        .service
        .query(f.ctx(), f.review_query(CommitSeq(1), vec![id(700)]))
        .await
        .unwrap();
    assert_eq!(response.health, health);
    f.service.close().await.unwrap();
    f.assert_durable(1, &result).await;
}
