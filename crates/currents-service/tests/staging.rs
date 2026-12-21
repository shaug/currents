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
    CommandBodyV1, EvidenceBytesV1, EvidenceChunkV1, ImportFormatsQueryV1,
    MAX_EVIDENCE_CHUNK_BYTES, OperationV1, QueryOutputV1, QueryV1, RequestV1, ResponseV1,
    UnadoptedQueryV1, decode, encode_request,
};
use currents_service::{self as service_api, DomainPlanner, ReadScope};
use currents_types::{
    errors::{EngineError, ErrorClass},
    evidence::SourceIdentityV1,
    ids::{Count, Digest, ReceiptId, RecordId, UnitId},
    ledger::{UnitDefinition, UnitKind},
    records::AuthoritativeRecordV1,
    requests::{
        HoldingsProfileV1, ImportContextV1, ImportFormatsV1, ImportParametersV1, ImportProfileV1,
        PublishImportV1, RatesProfileV1, RowProfileV1, StagedImportV1,
    },
    results::CommandState,
    time::SourceValue,
};
use refusal::refuses;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;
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
    dispatch(f, &encode_request(request).unwrap()).await
}

/// The service's answer to the request `bytes` encode, decoded.
async fn dispatch(f: &Fixture, bytes: &[u8]) -> Result<ResponseV1, EngineError> {
    let answer: ResponseV1 = decode(&f.service.dispatch(f.ctx(), bytes).await).unwrap();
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

/// Stages all of `bytes` in chunks of the largest size and returns its
/// digest.
async fn stage(f: &Fixture, bytes: &[u8]) -> Digest {
    let file = digest(bytes);
    for (n, part) in bytes.chunks(MAX_EVIDENCE_CHUNK_BYTES).enumerate() {
        let offset = n * MAX_EVIDENCE_CHUNK_BYTES;
        let received = chunk(f, file, bytes.len(), offset, part).await.unwrap();
        assert_eq!(received, Count((offset + part.len()) as u64));
    }
    file
}

fn csv_profile(unit: u32) -> ImportProfileV1 {
    ImportProfileV1::SyntheticCsv(RowProfileV1 {
        parser_version: "1".into(),
        unit: fixture::id(unit),
    })
}

/// Command `n`: a `PublishImport` of the staged file `file` as `profile`,
/// under receipt `n`.
fn import(f: &Fixture, n: u32, file: Digest, profile: ImportProfileV1) -> CommandBodyV1 {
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
    let named = import(&f, 41_000, claimed, csv_profile(USD));
    refuses(preview(&f, &named).await, "staged_batch_digest");
    let earlier = import(&f, 41_100, earlier, csv_profile(USD));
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
    let effects = commit(&f, &import(&f, 42_000, file, csv_profile(USD)), 3).await;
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
    let effects = commit(&f, &import(&f, 43_000, file, profile), 4).await;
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
    let effects = commit(&f, &import(&f, 43_100, file, profile), 2).await;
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
async fn a_disagreeing_profile_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (f, _) = bootstrap(&dir.path().join("disagrees.db")).await;
    let file = stage(&f, &csv("disagrees", 3)).await;
    let unknown = import(&f, 44_000, file, csv_profile(77));
    refuses(preview(&f, &unknown).await, "profile");
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completing_a_second_file_discards_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let (f, _) = bootstrap(&dir.path().join("second.db")).await;
    let first = stage(&f, &csv("first", 3)).await;
    let previewed = import(&f, 45_000, first, csv_profile(USD));
    assert!(matches!(
        preview(&f, &previewed).await,
        Ok(ResponseV1::Preview(_))
    ));
    stage(&f, &csv("second", 3)).await;
    let late = import(&f, 45_100, first, csv_profile(USD));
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
    let body = import(&f, 46_000, file, csv_profile(USD));
    refuses(preview(&f, &body).await, "staged_batch_digest");
    f.service.close().await.unwrap();
}

/// The `request` bytes with `rows` in the import context, as a client that
/// still counts the rows would send them.
fn with_rows(request: &RequestV1) -> Vec<u8> {
    let mut value: serde_json::Value =
        serde_json::from_slice(&encode_request(request).unwrap()).unwrap();
    let body = match request {
        RequestV1::Submit { .. } => "/value/body",
        _ => "/value",
    };
    let context = value
        .pointer_mut(&format!("{body}/operation/value/staged/context"))
        .unwrap();
    context["rows"] = "3".into();
    serde_json::to_vec(&value).unwrap()
}

/// The owner counts a staged file's rows under its profile: a CSV, a
/// holdings snapshot and a rates file publish one observation for each row
/// they hold. A context that sends a count does not decode, and a file
/// over the parser's limit is refused. Neither commits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_038_import_rows() {
    let dir = tempfile::tempdir().unwrap();
    let eur = UnitDefinition {
        id: fixture::id(EUR),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    };
    let path = dir.path().join("rows.db");
    let planner = Arc::new(DomainPlanner);
    let (mut f, _) = bootstrap_genesis(&path, &[], |_, _, _| {}, planner, &[eur]).await;

    let file = stage(&f, &csv("counted", 3)).await;
    let counted = import(&f, 47_000, file, csv_profile(USD));
    let effects = commit(&f, &counted, 3).await;
    let query = QueryV1::QueryUnadopted(UnadoptedQueryV1 {
        basis: f.basis(f.state().through()),
        page_cursor: None,
    });
    let QueryOutputV1::Unadopted(page) = f.service.query(f.ctx(), query).await.unwrap().output
    else {
        panic!("an unadopted page")
    };
    assert_eq!(page.rows.len(), 3);
    assert!(
        (page.rows.iter()).all(|row| effects.contains(&row.observation.into())),
        "{page:?}"
    );

    // Account 6100 is the snapshot's scope.
    let mut account = fixture::catalog();
    account.revision_id = fixture::id(6102);
    account.catalog.component_id = fixture::id(6101);
    account.catalog.account_id = fixture::id(6100);
    account.ownership.account_id = fixture::id(6100);
    submit(&mut f, 47_050, OperationV1::SetAccountCatalog(account)).await;
    let holdings = br#"{
  "as_of": "2026-11-29",
  "scope": ["00000000-0000-0000-0000-000000006100"],
  "completeness": "Partial",
  "market_value": null,
  "positions": [
    {"source": "synthetic-broker", "identifier": "SYN-0001", "symbol": "SYNA", "quantity": "10", "market_value": null},
    {"source": "synthetic-broker", "identifier": "SYN-0002", "symbol": "SYNB", "quantity": "4", "market_value": null}
  ],
  "prices": [
    {"source": "synthetic-broker", "identifier": "SYN-0001", "venue": "synthetic-exchange", "price": "25.00", "currency": "USD", "observed": "2026-11-29", "precision": 2, "basis": 1}
  ]
}"#;
    let file = stage(&f, holdings).await;
    let profile = ImportProfileV1::SyntheticHoldings(HoldingsProfileV1 {
        currency: fixture::id(USD),
        securities: vec![],
    });
    commit(&f, &import(&f, 47_100, file, profile), 3).await;
    let rates = br#"[
  {"base": "EUR", "quote": "USD", "rate": "1.08", "observed": "2026-11-05", "venue": "synthetic-bank", "precision": 4},
  {"base": "EUR", "quote": "USD", "rate": "1.10", "observed": "2026-11-10", "venue": "synthetic-bank", "precision": 4}
]"#;
    let file = stage(&f, rates).await;
    let profile = ImportProfileV1::SyntheticRates(RatesProfileV1 {
        currencies: vec![fixture::id::<UnitId>(USD), fixture::id(EUR)],
    });
    commit(&f, &import(&f, 47_200, file, profile), 2).await;

    let head = f.state().through();
    let file = stage(&f, &csv("sent", 3)).await;
    let sent = import(&f, 47_300, file, csv_profile(USD));
    let previewed = RequestV1::Preview(sent.clone());
    refuses(
        dispatch(&f, &with_rows(&previewed)).await,
        ErrorClass::InvalidReference,
    );
    preview(&f, &sent).await.unwrap();
    let submitted = RequestV1::Submit {
        body: sent.clone(),
        authorization: f.approval(&sent),
    };
    refuses(
        dispatch(&f, &with_rows(&submitted)).await,
        ErrorClass::InvalidReference,
    );
    assert_eq!(f.state().through(), head);

    let file = stage(&f, &csv("over", 9_999)).await;
    let over = import(&f, 47_400, file, csv_profile(USD));
    refuses(preview(&f, &over).await, ErrorClass::InvalidReference);
    assert_eq!(f.state().through(), head);
    f.service.close().await.unwrap();
}

/// The staged import formats the owner lists at the head.
async fn import_formats(f: &Fixture) -> Result<ImportFormatsV1, EngineError> {
    let query = QueryV1::QueryImportFormats(ImportFormatsQueryV1 {
        basis: f.basis(f.state().through()),
    });
    match send(f, &RequestV1::Query(query)).await? {
        ResponseV1::Query(answer) => match answer.output {
            QueryOutputV1::ImportFormats(formats) => Ok(formats),
            other => panic!("answered {other:?}"),
        },
        other => panic!("answered {other:?}"),
    }
}

/// A client lists the staged import formats: each format's `ImportProfileV1`
/// tag, its parser versions and the kind of values its profile holds. A
/// profile built from the listed CSV entry previews a staged CSV. A session
/// that reads only some accounts, as an MCP session under an agent grant
/// does, may not list them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_038_import_formats() {
    let dir = tempfile::tempdir().unwrap();
    let (f, _) = bootstrap(&dir.path().join("formats.db")).await;
    let formats = import_formats(&f).await.unwrap().formats;
    let listed: Vec<(&str, Vec<&str>, ImportParametersV1)> = (formats.iter())
        .map(|format| {
            let versions = format.parser_versions.iter().map(String::as_str);
            (format.kind.as_str(), versions.collect(), format.parameters)
        })
        .collect();
    let rows = |kind| (kind, vec!["1", "2"], ImportParametersV1::Unit);
    assert_eq!(
        listed,
        [
            rows("SyntheticCsv"),
            rows("SyntheticManual"),
            rows("InertText"),
            ("SyntheticHoldings", vec!["1"], ImportParametersV1::Holdings),
            ("SyntheticRates", vec!["1"], ImportParametersV1::Rates),
        ]
    );
    // Each `parameters` value is its kind alone, with no fields.
    let parameters: Vec<Value> = (formats.iter())
        .map(|format| serde_json::to_value(format).unwrap()["parameters"].clone())
        .collect();
    assert_eq!(
        parameters,
        ["Unit", "Unit", "Unit", "Holdings", "Rates"].map(Value::from)
    );

    // The listed kinds are the schema's profile tags, each listed once.
    let schema: Value =
        serde_json::from_slice(include_bytes!("../../../schemas/v1/contracts.json")).unwrap();
    let operations = schema["$defs"]["CommandBodyV1"]["properties"]["operation"]["oneOf"]
        .as_array()
        .unwrap();
    let publish = (operations.iter())
        .find(|operation| operation["properties"]["kind"]["const"] == "PublishImport")
        .unwrap();
    let staged = publish["properties"]["value"]["properties"]["staged"]["anyOf"]
        .as_array()
        .unwrap();
    let staged = staged.iter().find(|s| s["type"] == "object").unwrap();
    let tags: BTreeSet<&str> = staged["properties"]["profile"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|profile| profile["properties"]["kind"]["const"].as_str().unwrap())
        .collect();
    let kinds: BTreeSet<&str> = formats.iter().map(|format| format.kind.as_str()).collect();
    assert_eq!(kinds, tags);
    assert_eq!(kinds.len(), formats.len());

    // A client builds a profile from the CSV entry, parser version 2 and USD.
    let entry = (formats.iter())
        .find(|format| format.kind == "SyntheticCsv")
        .unwrap();
    assert!(entry.parser_versions.iter().any(|version| version == "2"));
    let profile: ImportProfileV1 = serde_json::from_value(json!({
        "kind": entry.kind,
        "value": {"parser_version": "2", "unit": fixture::id::<UnitId>(USD)},
    }))
    .unwrap();
    let file = stage(&f, &csv("listed", 3)).await;
    let body = import(&f, 48_000, file, profile);
    let ResponseV1::Preview(previewed) = preview(&f, &body).await.unwrap() else {
        panic!("a preview")
    };
    // Each row's observation and product, and the receipt.
    assert_eq!(previewed.effects.records.len(), 7);

    *f.host.read_scope.lock().unwrap() = ReadScope::Accounts([fixture::id(6100)].into());
    refuses(import_formats(&f).await, ErrorClass::Unauthorized);
    // The scope is what refuses it.
    *f.host.read_scope.lock().unwrap() = ReadScope::Every;
    assert_eq!(import_formats(&f).await.unwrap().formats, formats);
    f.service.close().await.unwrap();
}
