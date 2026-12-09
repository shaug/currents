//! CUR-032 lock timing: a locked service writes nothing and refuses every
//! client request, the host's schedule locks after 15 minutes of client
//! inactivity and starts the monthly replay check only while unlocked and
//! idle, and a lock cancels a running check.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
use currents_cipher::{CipherProfileV1, DatasetKey, RecoveryKey};
use currents_protocol::{
    ArchivePathV1, ArchiveRequestV1, MaintenanceRequestV1, MaintenanceResponseV1, RebuildRequestV1,
    RequestV1, ResponseV1, VerifyRequestV1, command_digest, decode, encode_request,
};
use currents_service::{
    self as service_api, HostAction, HostSchedule, INACTIVITY_LOCK, REPLAY_CHECK_IDLE,
    REPLAY_CHECK_INTERVAL, ScheduleInputs,
};
use currents_storage::EncryptedStore;
use currents_types::{
    errors::{EngineError, ErrorClass},
    ids::{CommitSeq, DatasetId},
    results::CommandState,
};
use refusal::refuses;
use std::{path::Path, time::Duration};
use support::{Fixture, id};

fn dataset() -> DatasetId {
    id(1000)
}

/// A fixture over `path` with one committed command.
async fn committed(path: &Path) -> Fixture {
    let f = Fixture::at_path(path.to_owned()).await;
    let body = f.body(1);
    let authorization = f.approve(&body).await;
    let result = f
        .service
        .submit(f.ctx(), body, authorization)
        .await
        .unwrap();
    assert_eq!(result.state, CommandState::Committed);
    f
}

/// The dispatched answer to `request`: its refusal, or the answer itself.
async fn dispatched(f: &Fixture, request: RequestV1) -> Result<ResponseV1, EngineError> {
    let bytes = f
        .service
        .dispatch(f.ctx(), &encode_request(&request).unwrap())
        .await;
    match decode(&bytes).unwrap() {
        ResponseV1::Error(error) => Err(error),
        answer => Ok(answer),
    }
}

/// The maintenance answer to `request`: its refusal, or the answer itself.
async fn maintained(
    f: &Fixture,
    request: MaintenanceRequestV1,
    key: Option<&RecoveryKey>,
) -> Result<MaintenanceResponseV1, EngineError> {
    match f.service.maintain(f.ctx(), request, key).await {
        MaintenanceResponseV1::Error(error) => Err(error),
        answer => Ok(answer),
    }
}

fn rebuild() -> MaintenanceRequestV1 {
    MaintenanceRequestV1::Rebuild(RebuildRequestV1 {
        dataset_id: dataset(),
    })
}

/// Each file in `dir` by name, with the bytes of `dataset.db` and its
/// `-wal` file.
fn files(dir: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let bytes = ["dataset.db", "dataset.db-wal"]
                .contains(&name.as_str())
                .then(|| std::fs::read(dir.join(&name)).unwrap());
            (name, bytes)
        })
        .collect();
    found.sort();
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_032_1_locked_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let f = committed(&dir.path().join("dataset.db")).await;
    let first = f.body(1);
    let digest = command_digest(&first).unwrap();
    f.service.close().await.unwrap();
    let closed = files(dir.path());
    assert!(closed.iter().any(|(name, _)| name == "dataset.db"));

    let next = f.body(2);
    let requests = [
        RequestV1::Preview(next.clone()),
        RequestV1::Submit {
            body: next,
            authorization: f.auth(None),
        },
        RequestV1::Query(f.review_query(CommitSeq(1), vec![id(700)])),
        RequestV1::GetCommandResult {
            dataset_id: dataset(),
            command_id: first.command_id,
            digest,
        },
        RequestV1::Cancel {
            dataset_id: dataset(),
            command_id: first.command_id,
            digest,
        },
    ];
    for request in requests {
        refuses(dispatched(&f, request).await, ErrorClass::Locked);
    }

    refuses(maintained(&f, rebuild(), None).await, ErrorClass::Locked);
    let key = RecoveryKey::new([0x32; 16], [0x63; 32]);
    let archive = || ArchivePathV1::new(dir.path().join("full.archive").to_str().unwrap().into());
    let export = MaintenanceRequestV1::Export(ArchiveRequestV1 {
        basis: f.basis(CommitSeq(1)),
        destination: archive().unwrap(),
    });
    let verify = MaintenanceRequestV1::Verify(VerifyRequestV1 {
        archive: archive().unwrap(),
    });
    for request in [export, verify] {
        refuses(
            maintained(&f, request, Some(&key)).await,
            ErrorClass::Locked,
        );
    }
    assert_eq!(files(dir.path()), closed);
}

/// The schedule's answer for these inputs.
fn next(
    unlocked: bool,
    idle: Duration,
    since_replay_check: Option<Duration>,
    replay_check_running: bool,
) -> HostAction {
    HostSchedule::next(&ScheduleInputs {
        unlocked,
        idle,
        since_replay_check,
        replay_check_running,
    })
}
fn minutes(n: u64) -> Duration {
    Duration::from_secs(60 * n)
}
fn days(n: u64) -> Duration {
    Duration::from_secs(24 * 60 * 60 * n)
}
const SECOND: Duration = Duration::from_secs(1);

#[test]
fn cur_032_3_inactivity() {
    assert_eq!(INACTIVITY_LOCK, minutes(15));
    // A check completed a day ago, so none is due.
    let checked = Some(days(1));
    let wait = next(true, minutes(15) - SECOND, checked, false);
    assert_eq!(wait, HostAction::Wait);
    assert_eq!(next(true, minutes(15), checked, false), HostAction::Lock);
    assert_eq!(next(true, minutes(15), None, true), HostAction::Lock);
    for idle in [Duration::ZERO, minutes(15), days(400)] {
        for since in [None, checked] {
            assert_eq!(next(false, idle, since, false), HostAction::Wait);
        }
    }
}

#[test]
fn cur_032_5_replay_check_schedule() {
    assert_eq!(REPLAY_CHECK_IDLE, minutes(1));
    assert_eq!(REPLAY_CHECK_INTERVAL, days(30));
    let start = HostAction::StartReplayCheck;
    let almost = days(30) - minutes(1);
    let wait = next(true, minutes(1) - SECOND, None, false);
    assert_eq!(wait, HostAction::Wait);
    assert_eq!(next(true, minutes(1), None, false), start);
    assert_eq!(
        next(true, minutes(1), Some(almost), false),
        HostAction::Wait
    );
    assert_eq!(next(true, minutes(1), Some(days(30)), false), start);
    assert_eq!(next(true, minutes(1), None, true), HostAction::Wait);

    let idles = [Duration::ZERO, minutes(1), minutes(15), days(400)];
    let ages = [None, Some(almost), Some(days(30)), Some(days(400))];
    for idle in idles {
        for since in ages {
            for running in [false, true] {
                assert_ne!(next(false, idle, since, running), start);
            }
        }
    }
}

/// The `through` of the snapshot stored in the closed store at `path`.
async fn stored_through(path: &Path) -> Option<CommitSeq> {
    let store = EncryptedStore::open(path, DatasetKey::new([0x10; 32]), CipherProfileV1)
        .await
        .unwrap();
    let stored = store.writer().read_snapshot().await.unwrap();
    store.close().await.unwrap();
    stored.map(|(through, _)| through)
}

/// Waits until the service's held recovery reaches a checkpoint.
async fn wait_held(service: &service_api::Service) {
    for _ in 0..6_000 {
        if service.recovery_held() > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the rebuild never reached a checkpoint");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_032_5_lock_cancels_check() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dataset.db");
    let mut f = committed(&path).await;
    f.service.store_snapshot().await.unwrap();
    f.service.close().await.unwrap();
    let through = stored_through(&path).await;
    assert_eq!(through, Some(CommitSeq(1)));
    let launched;
    (f.service, launched) = f.launch().await.unwrap();
    assert_eq!(launched, through);

    f.service.hold_recovery(true);
    let (service, ctx) = (f.service.clone(), f.ctx());
    let running = tokio::spawn(async move { service.maintain(ctx, rebuild(), None).await });
    wait_held(&f.service).await;
    f.service.close().await.unwrap();
    let answer = running.await.unwrap();
    let MaintenanceResponseV1::Error(error) = answer else {
        panic!("the canceled rebuild answered {answer:?}");
    };
    assert_eq!(error.class, ErrorClass::Canceled);

    assert_eq!(stored_through(&path).await, through);
    let relaunched;
    (f.service, relaunched) = f.launch().await.unwrap();
    assert_eq!(relaunched, through);
    f.service.close().await.unwrap();
}
