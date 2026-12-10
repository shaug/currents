//! C03 evidence staging over the wire: a client stages an import file in
//! chunks with `StageEvidence`, then previews and submits a `PublishImport`
//! that names the staged file, its parser profile and its import context.
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use currents_protocol::{
    CommandBodyV1, EvidenceBytesV1, EvidenceChunkV1, OperationV1, RequestV1, ResponseV1, decode,
    encode_request,
};
use currents_service::{self as service_api, DomainPlanner};
use currents_types::{
    errors::{EngineError, ErrorClass},
    evidence::SourceIdentityV1,
    ids::{Count, Digest, ReceiptId, RecordId, UnitId},
    ledger::{UnitDefinition, UnitKind},
    records::AuthoritativeRecordV1,
    requests::{
        HoldingsProfileV1, ImportContextV1, ImportProfileV1, PublishImportV1, RatesProfileV1,
        RowProfileV1, StagedImportV1,
    },
    results::CommandState,
    time::SourceValue,
};
use refusal::refuses;
use sha2::{Digest as _, Sha256};
use std::sync::Arc;
use support::Fixture;
use support_financial::{bootstrap, bootstrap_genesis, submit};

/// The fixture's USD unit, which genesis declares.
const USD: u32 = 1;
const EUR: u32 = 2;

/// A synthetic CSV whose rows are tagged `tag`.
fn csv(tag: &str, rows: u32) -> Vec<u8> {
    let mut csv = String::from("original_id,amount,unit,effective,description\n");
    for i in 0..rows {
        csv.push_str(&format!("{tag}-{i},-12.50,USD,2026-11-01,synthetic row\n"));
    }
    csv.into_bytes()
}

fn digest(bytes: &[u8]) -> Digest {
    Digest(Sha256::digest(bytes).into())
}

/// The service's answer to `request`, decoded.
async fn send(f: &Fixture, request: &RequestV1) -> Result<ResponseV1, EngineError> {
    let answer: ResponseV1 = decode(
        &f.service
            .dispatch(f.ctx(), &encode_request(request).unwrap())
            .await,
    )
    .unwrap();
    match answer {
        ResponseV1::Error(error) => Err(error),
        answer => Ok(answer),
    }
}

/// Stages `bytes` at `offset` of the `length`-byte file `file`, and returns
/// the `received` the owner answers.
async fn chunk(
    f: &Fixture,
    file: Digest,
    length: usize,
    offset: usize,
    bytes: &[u8],
) -> Result<Count, EngineError> {
    let chunk = EvidenceChunkV1 {
        dataset_id: support::id(1000),
        file,
        length: Count(length as u64),
        offset: Count(offset as u64),
        bytes: EvidenceBytesV1::new(bytes.to_vec()).unwrap(),
    };
    match send(f, &RequestV1::StageEvidence(chunk)).await? {
        ResponseV1::Staged(staged) => {
            assert_eq!(staged.file, file);
            Ok(staged.received)
        }
        other => panic!("answered {other:?}"),
    }
}

/// Stages all of `bytes` in one chunk and returns its digest.
async fn stage(f: &Fixture, bytes: &[u8]) -> Digest {
    let file = digest(bytes);
    let received = chunk(f, file, bytes.len(), 0, bytes).await.unwrap();
    assert_eq!(received, Count(bytes.len() as u64));
    file
}

fn csv_profile(unit: u32) -> ImportProfileV1 {
    ImportProfileV1::SyntheticCsv(RowProfileV1 {
        parser_version: "1".into(),
        unit: fixture::id(unit),
    })
}

/// Command `n`: a `PublishImport` of the staged file `file` as `profile`,
/// with `rows` rows, under receipt `n`.
fn import(f: &Fixture, n: u32, file: Digest, profile: ImportProfileV1, rows: u64) -> CommandBodyV1 {
    let mut body = f.body(n.into());
    body.expected_head = f.state().through();
    body.operation = OperationV1::PublishImport(PublishImportV1 {
        staged_batch_digest: file,
        receipt: fixture::id(n),
        checkpoint: SourceValue::Absent,
        staged: Some(StagedImportV1 {
            profile,
            context: ImportContextV1 {
                source: SourceIdentityV1 {
                    source: "synthetic".into(),
                    connection_id: fixture::id(102),
                    device_id: None,
                },
                captured_at: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
                coverage: vec![],
                rows: Count(rows),
            },
        }),
    });
    body
}

async fn preview(f: &Fixture, body: &CommandBodyV1) -> Result<ResponseV1, EngineError> {
    send(f, &RequestV1::Preview(body.clone())).await
}

/// Previews and submits `body`, checks that its commit publishes `rows`
/// observations, their products and the receipt, and returns its effects.
async fn commit(f: &Fixture, body: &CommandBodyV1, rows: usize) -> Vec<RecordId> {
    let ResponseV1::Preview(previewed) = preview(f, body).await.unwrap() else {
        panic!("a preview")
    };
    let receipt: RecordId =
        fixture::id::<ReceiptId>(body.command_id.uuid().as_u128() as u32).into();
    assert!(previewed.effects.records.contains(&receipt));
    submitted(f, body).await;
    let records = f.state();
    let published = previewed
        .effects
        .records
        .iter()
        .map(|id| records.records().get(id));
    let observations = published
        .filter(|r| matches!(r, Some(AuthoritativeRecordV1::ObservationVersion(_))))
        .count();
    assert_eq!(observations, rows);
    previewed.effects.records
}

/// Submits `body` with its last preview's approval and checks it commits.
async fn submitted(f: &Fixture, body: &CommandBodyV1) {
    let submit = RequestV1::Submit {
        body: body.clone(),
        authorization: f.approval(body),
    };
    let ResponseV1::Result(result) = send(f, &submit).await.unwrap() else {
        panic!("a result")
    };
    assert_eq!(result.state, CommandState::Committed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_stages_in_three_ordered_chunks() {
    let f = Fixture::new().await;
    let bytes = csv("ordered", 3);
    let file = digest(&bytes);
    let (a, b) = (bytes.len() / 3, 2 * bytes.len() / 3);
    for (offset, end) in [(0, a), (a, b), (b, bytes.len())] {
        let received = chunk(&f, file, bytes.len(), offset, &bytes[offset..end]).await;
        assert_eq!(received.unwrap(), Count(end as u64));
    }
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeat_answers_received_and_a_gap_or_overrun_is_refused() {
    let f = Fixture::new().await;
    let bytes = csv("repeat", 3);
    let (file, length) = (digest(&bytes), bytes.len());
    for _ in 0..2 {
        let received = chunk(&f, file, length, 0, &bytes[..10]).await;
        assert_eq!(received.unwrap(), Count(10));
    }
    refuses(chunk(&f, file, length, 11, &bytes[11..20]).await, "offset");
    let overrun = [&bytes[10..], b"x"].concat();
    refuses(chunk(&f, file, length, 10, &overrun).await, "offset");
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_over_the_cap_is_refused() {
    let f = Fixture::new().await;
    let refused = chunk(&f, digest(b"large"), 104_857_601, 0, b"large").await;
    refuses(refused, "length");
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_whose_digest_differs_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (f, _) = bootstrap(&dir.path().join("digest.db")).await;
    let earlier = stage(&f, &csv("earlier", 3)).await;
    let bytes = csv("mismatched", 3);
    let claimed = digest(b"another file");
    refuses(chunk(&f, claimed, bytes.len(), 0, &bytes).await, "file");
    let named = import(&f, 41_000, claimed, csv_profile(USD), 3);
    refuses(preview(&f, &named).await, "staged_batch_digest");
    let earlier = import(&f, 41_100, earlier, csv_profile(USD), 3);
    assert!(matches!(
        preview(&f, &earlier).await,
        Ok(ResponseV1::Preview(_))
    ));
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_file_drops_the_partial_file() {
    let f = Fixture::new().await;
    let first = csv("first", 3);
    let second = csv("second", 3);
    let file = digest(&first);
    chunk(&f, file, first.len(), 0, &first[..10]).await.unwrap();
    let other = chunk(&f, digest(&second), second.len(), 0, &second[..10]).await;
    assert_eq!(other.unwrap(), Count(10));
    refuses(
        chunk(&f, file, first.len(), 10, &first[10..]).await,
        "offset",
    );
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_staged_csv_previews_and_commits() {
    let dir = tempfile::tempdir().unwrap();
    let (f, _) = bootstrap(&dir.path().join("csv.db")).await;
    let file = stage(&f, &csv("csv", 3)).await;
    let effects = commit(&f, &import(&f, 42_000, file, csv_profile(USD), 3), 3).await;
    // Each row's observation and product, and the receipt.
    assert_eq!(effects.len(), 7);
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_holdings_and_rates_preview_and_commit() {
    let dir = tempfile::tempdir().unwrap();
    let eur = UnitDefinition {
        id: fixture::id(EUR),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    };
    let path = dir.path().join("holdings.db");
    let planner = Arc::new(DomainPlanner);
    let (mut f, _) = bootstrap_genesis(&path, &[], |_, _, _| {}, planner, &[eur]).await;
    let rates = include_bytes!("../../../fixtures/fx/rates-2026-11.json");
    let file = stage(&f, rates).await;
    let profile = ImportProfileV1::SyntheticRates(RatesProfileV1 {
        currencies: vec![fixture::id::<UnitId>(USD), fixture::id(EUR)],
    });
    let effects = commit(&f, &import(&f, 43_000, file, profile, 4), 4).await;
    let rates = effects
        .iter()
        .filter_map(|id| f.state().records().get(id).cloned());
    assert_eq!(
        rates
            .filter(|r| matches!(r, AuthoritativeRecordV1::FxRates(_)))
            .count(),
        1
    );
    // The holdings file covers account 6100.
    let mut account = fixture::catalog();
    account.revision_id = fixture::id(6102);
    account.catalog.component_id = fixture::id(6101);
    account.catalog.account_id = fixture::id(6100);
    account.ownership.account_id = fixture::id(6100);
    submit(&mut f, 43_050, OperationV1::SetAccountCatalog(account)).await;
    let holdings = include_bytes!("../../../fixtures/fx/holdings-q-2026-11-29.json");
    let file = stage(&f, holdings).await;
    let profile = ImportProfileV1::SyntheticHoldings(HoldingsProfileV1 {
        currency: fixture::id(USD),
        securities: vec![],
    });
    let effects = commit(&f, &import(&f, 43_100, file, profile, 2), 2).await;
    let snapshots = effects
        .iter()
        .filter_map(|id| f.state().records().get(id).cloned());
    assert_eq!(
        snapshots
            .filter(|r| matches!(r, AuthoritativeRecordV1::HoldingsSnapshot(_)))
            .count(),
        1
    );
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_or_row_count_that_disagrees_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (f, _) = bootstrap(&dir.path().join("disagrees.db")).await;
    let file = stage(&f, &csv("disagrees", 3)).await;
    let unknown = import(&f, 44_000, file, csv_profile(77), 3);
    refuses(preview(&f, &unknown).await, "profile");
    let short = import(&f, 44_100, file, csv_profile(USD), 2);
    refuses(preview(&f, &short).await, ErrorClass::InvalidReference);
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completing_a_second_file_discards_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let (f, _) = bootstrap(&dir.path().join("second.db")).await;
    let first = stage(&f, &csv("first", 3)).await;
    let previewed = import(&f, 45_000, first, csv_profile(USD), 3);
    assert!(matches!(
        preview(&f, &previewed).await,
        Ok(ResponseV1::Preview(_))
    ));
    stage(&f, &csv("second", 3)).await;
    let late = import(&f, 45_100, first, csv_profile(USD), 3);
    refuses(preview(&f, &late).await, "staged_batch_digest");
    // The preview keeps its parsed capture, so its submit still commits.
    submitted(&f, &previewed).await;
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reopen_forgets_staged_files() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = bootstrap(&dir.path().join("reopen.db")).await;
    let file = stage(&f, &csv("reopen", 3)).await;
    // Reopening is the behavior under test.
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    let body = import(&f, 46_000, file, csv_profile(USD), 3);
    refuses(preview(&f, &body).await, "staged_batch_digest");
    f.service.close().await.unwrap();
}
