//! C03 byte dispatch: one `RequestV1` in, one `ResponseV1` out.
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
use currents_protocol::{
    EvidenceBytesV1, EvidenceChunkV1, RequestV1, ResponseV1, command_digest, decode, encode_request,
};
use currents_service as service_api;
use currents_types::{
    errors::{EngineError, ErrorClass, Health, SafeNextAction},
    ids::{CommandId, CommitSeq, Count, DatasetId, Digest},
    results::{CommandResultV1, CommandState},
};
use serde_json::{Value, json};
use support::*;

/// The service's answer to `request`, decoded.
async fn send(f: &Fixture, request: &[u8]) -> ResponseV1 {
    decode(&f.service.dispatch(f.ctx(), request).await).unwrap()
}

async fn send_request(f: &Fixture, request: &RequestV1) -> ResponseV1 {
    send(f, &encode_request(request).unwrap()).await
}

#[track_caller]
fn refusal(response: ResponseV1) -> EngineError {
    match response {
        ResponseV1::Error(error) => error,
        other => panic!("answered {other:?}"),
    }
}

#[track_caller]
fn result(response: ResponseV1) -> CommandResultV1 {
    match response {
        ResponseV1::Result(result) => result,
        other => panic!("answered {other:?}"),
    }
}

fn dataset() -> DatasetId {
    id(1000)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_request_kind_answers_through_bytes() {
    let f = Fixture::new().await;
    let body = f.body(1);
    let digest = command_digest(&body).unwrap();
    let ResponseV1::Preview(preview) = send_request(&f, &RequestV1::Preview(body.clone())).await
    else {
        panic!("a preview answers Preview");
    };
    assert_eq!(
        (preview.digest, preview.expected_head),
        (digest, CommitSeq(0))
    );
    let submit = RequestV1::Submit {
        body: body.clone(),
        authorization: f.approval(&body),
    };
    let committed = result(send_request(&f, &submit).await);
    assert_eq!(
        (committed.command_id, committed.digest, committed.state),
        (body.command_id, digest, CommandState::Committed)
    );
    assert_eq!(committed.commit, Some(CommitSeq(1)));
    let query = f.review_query(CommitSeq(1), vec![id(700)]);
    assert_eq!(
        send_request(&f, &RequestV1::Query(query.clone())).await,
        ResponseV1::Query(f.service.query(f.ctx(), query).await.unwrap())
    );
    let lookup = RequestV1::GetCommandResult {
        dataset_id: dataset(),
        command_id: body.command_id,
        digest,
    };
    assert_eq!(
        result(send_request(&f, &lookup).await),
        f.service
            .command_result(f.ctx(), body.command_id, digest)
            .await
            .unwrap()
    );
    let cancel = RequestV1::Cancel {
        dataset_id: dataset(),
        command_id: body.command_id,
        digest,
    };
    let canceled = result(send_request(&f, &cancel).await);
    assert_eq!(
        canceled,
        f.service
            .cancel(f.ctx(), body.command_id, digest)
            .await
            .unwrap()
    );
    assert_eq!(canceled.state, CommandState::Committed);
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_protocol_version_answers_unsupported_version() {
    let f = Fixture::new().await;
    let mut body = serde_json::to_value(f.body(2)).unwrap();
    body["protocol_version"] = json!(2);
    // A later version's body need not decode as version 1.
    let mut later = body.clone();
    later["operation"] = json!({"kind": "LaterOperation", "value": {}});
    let authorization = json!({
        "session": f.ctx().session,
        "capability": "synthetic-capability",
        "approval": null,
    });
    for request in [
        json!({"kind": "Preview", "value": body}),
        json!({"kind": "Preview", "value": later}),
        json!({"kind": "Submit", "value": {"body": body, "authorization": authorization}}),
        json!({"kind": "Submit", "value": {"body": later, "authorization": authorization}}),
    ] {
        let error = refusal(send(&f, &serde_json::to_vec(&request).unwrap()).await);
        assert_eq!(
            (error.class, error.next_action),
            (ErrorClass::UnsupportedVersion, SafeNextAction::Upgrade),
            "{request}"
        );
    }
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undecodable_bytes_answer_invalid_reference() {
    let f = Fixture::new().await;
    let body = serde_json::to_value(f.body(3)).unwrap();
    let with_version = |version: Option<Value>| {
        let mut body = body.clone();
        match version {
            Some(version) => body["protocol_version"] = version,
            None => {
                body.as_object_mut().unwrap().remove("protocol_version");
            }
        }
        serde_json::to_vec(&json!({"kind": "Preview", "value": body})).unwrap()
    };
    for request in [
        b"not json".to_vec(),
        b"[]".to_vec(),
        serde_json::to_vec(&body).unwrap(),
        serde_json::to_vec(&json!({"kind": "Unknown", "value": {}})).unwrap(),
        serde_json::to_vec(&json!({"kind": "Cancel", "value": {}})).unwrap(),
        with_version(None),
        with_version(Some(Value::Null)),
        with_version(Some(json!("2"))),
        with_version(Some(json!(1.5))),
    ] {
        let error = refusal(send(&f, &request).await);
        assert_eq!(
            (error.class, error.field),
            (ErrorClass::InvalidReference, None),
            "{}",
            String::from_utf8_lossy(&request)
        );
    }
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lookup_or_cancel_for_another_dataset_is_refused() {
    let f = Fixture::new().await;
    let body = f.body(4);
    let digest = command_digest(&body).unwrap();
    let foreign = id::<DatasetId>(1001);
    for request in [
        RequestV1::GetCommandResult {
            dataset_id: foreign,
            command_id: body.command_id,
            digest,
        },
        RequestV1::Cancel {
            dataset_id: foreign,
            command_id: body.command_id,
            digest,
        },
    ] {
        assert_eq!(
            refusal(send_request(&f, &request).await).class,
            ErrorClass::Unauthorized
        );
    }
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_for_an_unknown_command_answers_its_digest() {
    let f = Fixture::new().await;
    let cancel = |command: u128, digest: Digest| RequestV1::Cancel {
        dataset_id: dataset(),
        command_id: id::<CommandId>(command),
        digest,
    };
    let absent = result(send_request(&f, &cancel(50, Digest([5; 32]))).await);
    assert_eq!(
        (absent.command_id, absent.digest, absent.state),
        (
            id(50),
            Digest([5; 32]),
            CommandState::DefinitelyNotCommitted
        )
    );
    // A command task that panics leaves the prefix unreadable.
    let body = f.body(51);
    f.host.panic_at_execution(body.command_id);
    let auth = f.approve(&body).await;
    let unknown = f.service.submit(f.ctx(), body, auth).await.unwrap();
    assert_eq!(unknown.state, CommandState::ResultUnknown);
    let missing = result(send_request(&f, &cancel(52, Digest([6; 32]))).await);
    assert_eq!(
        (missing.command_id, missing.digest, missing.state),
        (id(52), Digest([6; 32]), CommandState::ResultUnknown)
    );
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staging_evidence_answers_unsupported_version() {
    let f = Fixture::new().await;
    let chunk = RequestV1::StageEvidence(EvidenceChunkV1 {
        dataset_id: dataset(),
        file: Digest([1; 32]),
        length: Count(1),
        offset: Count(0),
        bytes: EvidenceBytesV1::new(vec![0]).unwrap(),
    });
    let error = refusal(send_request(&f, &chunk).await);
    assert_eq!(
        (error.class, error.next_action),
        (ErrorClass::UnsupportedVersion, SafeNextAction::Upgrade)
    );
    f.service.close().await.unwrap();
}
