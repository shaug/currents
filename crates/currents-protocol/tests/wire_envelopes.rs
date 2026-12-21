//! C03 and C13 wire vectors: one payload per query kind, the response
//! envelope, staged evidence chunks and host maintenance requests.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_protocol::{
    ArchivePathV1, ArchiveReportV1, AuthorizationEnvelope, CanonicalLimits, CommandBodyV1,
    EvidenceBytesV1, MAX_DEPTH, MAX_EVIDENCE_CHUNK_BYTES, MAX_MESSAGE_BYTES, MaintenanceRequestV1,
    MaintenanceResponseV1, QueryV1, RebuildReportV1, RequestV1, ResponseV1, VerifyRequestV1,
    canonical_bytes, canonical_bytes_with_limits, decode, encode_answer_with_limits,
    encode_request,
};
use currents_types::{
    errors::{ErrorClass, SafeNextAction},
    schema::Schema,
};
use refusal::refuses;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/contracts/v1");
    serde_json::from_slice(&std::fs::read(path.join(name)).unwrap()).unwrap()
}

fn schema(name: &str) -> Value {
    let schema: Value =
        serde_json::from_slice(include_bytes!("../../../schemas/v1/contracts.json")).unwrap();
    schema["$defs"][name].clone()
}

/// Each vector in `file` decodes as `T` and re-encodes to its own canonical
/// bytes. Returns the vectors' kinds in order.
fn round_trip<T: DeserializeOwned + Serialize>(file: &str) -> Vec<String> {
    let vectors = fixture(file);
    let vectors = vectors.as_array().unwrap();
    for vector in vectors {
        let value: T = decode(&serde_json::to_vec(vector).unwrap()).unwrap();
        assert_eq!(
            canonical_bytes(&value).unwrap(),
            canonical_bytes(vector).unwrap(),
            "{file} {} re-encodes to its canonical bytes",
            vector["kind"]
        );
    }
    vectors
        .iter()
        .map(|v| v["kind"].as_str().unwrap().to_owned())
        .collect()
}

fn decodes<T: DeserializeOwned>(value: &Value) -> bool {
    decode::<T>(&serde_json::to_vec(value).unwrap()).is_ok()
}

#[test]
fn each_query_kind_carries_its_own_payload() {
    assert_eq!(schema("QueryV1"), QueryV1::schema());
    assert_eq!(
        round_trip::<QueryV1>("queries.json"),
        [
            "QueryPosition",
            "QueryHistory",
            "Explain",
            "QueryReview",
            "RunForecast",
            "CompareForecast",
            "QueryClaim",
            "QueryReport",
            "QuerySuggestions",
            "QueryValuation",
            "QueryAllocation",
            "QueryAccountHistory",
            "QueryPositionHistory",
            "QueryLots",
            "QueryUnrealized",
            "QueryUnadopted",
            "QueryDataset",
            "QueryPlanning",
            "QueryImportFormats",
            "QueryCatalog",
            "QueryClaims",
            "QueryRules"
        ]
    );
    let queries = fixture("queries.json");
    let [
        position,
        history,
        _,
        review,
        forecast,
        compare,
        claim,
        report,
        suggestions,
        valuation,
        _,
        account_history,
        position_history,
        lots,
        unrealized,
        unadopted,
        dataset,
        planning,
        import_formats,
        catalog,
        claims,
        rules,
    ] = queries.as_array().unwrap().as_slice()
    else {
        panic!("one vector per query kind")
    };
    // A history query reads a history filter, a review query a review
    // filter, a forecast a forecast request, a comparison a saved run ID, a
    // claim query a claim ID, a report query a report request and a
    // suggestion query an account; another kind's payload is refused. An
    // allocation reads a valuation's arguments, each history its scope, and
    // a lot or unrealized read a position on a day. An unadopted-rows query
    // or catalog query reads only its basis and cursor, a dataset or import
    // formats query only its basis, a planning or rules query its listing
    // beside them, and a claims query its accounts beside them. Each
    // listing names its own query's records.
    for (kind, payload) in [
        ("QueryHistory", &position["value"]),
        ("QueryReview", &history["value"]),
        ("RunForecast", &review["value"]),
        ("QueryPosition", &forecast["value"]),
        ("CompareForecast", &forecast["value"]),
        ("QueryClaim", &compare["value"]),
        ("QueryClaim", &position["value"]),
        ("Explain", &claim["value"]),
        ("QueryHistory", &report["value"]),
        ("QueryReport", &history["value"]),
        ("QuerySuggestions", &report["value"]),
        ("QueryClaim", &suggestions["value"]),
        ("QueryValuation", &account_history["value"]),
        ("QueryAccountHistory", &valuation["value"]),
        ("QueryPositionHistory", &lots["value"]),
        ("QueryLots", &position_history["value"]),
        ("QueryLots", &unrealized["value"]),
        ("QueryUnrealized", &lots["value"]),
        ("QueryUnadopted", &review["value"]),
        ("QueryReview", &unadopted["value"]),
        ("QueryDataset", &unadopted["value"]),
        ("QueryUnadopted", &dataset["value"]),
        ("QueryPlanning", &unadopted["value"]),
        ("QueryUnadopted", &planning["value"]),
        ("QueryImportFormats", &unadopted["value"]),
        ("QueryReview", &import_formats["value"]),
        ("QueryCatalog", &dataset["value"]),
        ("QueryDataset", &catalog["value"]),
        ("QueryClaims", &unadopted["value"]),
        ("QueryClaim", &claims["value"]),
        ("QueryRules", &unadopted["value"]),
        ("QueryRules", &planning["value"]),
        ("QueryPlanning", &rules["value"]),
    ] {
        assert!(!decodes::<QueryV1>(
            &json!({"kind": kind, "value": payload})
        ));
    }
    let request = json!({"kind": "Query", "value": history});
    assert!(decodes::<RequestV1>(&request));
}

#[test]
fn every_response_vector_round_trips() {
    assert_eq!(schema("ResponseV1"), ResponseV1::schema());
    assert_eq!(
        round_trip::<ResponseV1>("responses.json"),
        ["Preview", "Result", "Query", "Staged", "Error", "Directory"]
    );
}

#[test]
fn every_request_vector_encodes_to_its_canonical_bytes() {
    assert_eq!(schema("RequestV1"), RequestV1::schema());
    let vectors = fixture("requests.json");
    let vectors = vectors.as_array().unwrap();
    for vector in vectors {
        let request: RequestV1 = decode(&serde_json::to_vec(vector).unwrap()).unwrap();
        assert_eq!(
            encode_request(&request).unwrap(),
            canonical_bytes(vector).unwrap(),
            "{} encodes to its canonical bytes",
            vector["kind"]
        );
    }
    let kinds: Vec<_> = vectors.iter().map(|v| v["kind"].clone()).collect();
    assert_eq!(
        kinds,
        [
            "Preview",
            "Submit",
            "Query",
            "GetCommandResult",
            "Cancel",
            "StageEvidence",
            "Directory"
        ]
    );
}

#[test]
fn an_authorization_without_approval_is_refused() {
    let mut authorization = json!({
        "session": "00000000-0000-0000-0000-000000000001",
        "capability": "synthetic",
        "approval": null,
    });
    assert!(decodes::<AuthorizationEnvelope>(&authorization));
    authorization.as_object_mut().unwrap().remove("approval");
    refuses(
        decode::<AuthorizationEnvelope>(&serde_json::to_vec(&authorization).unwrap()).map(drop),
        ErrorClass::InvalidReference,
    );
}

#[test]
fn an_evidence_chunk_fits_one_message() {
    let requests = fixture("requests.json");
    let stage = requests
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "StageEvidence")
        .unwrap();
    let with = |bytes: Value| {
        let mut request = stage.clone();
        request["value"]["bytes"] = bytes;
        request
    };
    let largest = EvidenceBytesV1::new(vec![0xab; MAX_EVIDENCE_CHUNK_BYTES]).unwrap();
    let largest = with(serde_json::to_value(&largest).unwrap());
    let bytes = serde_json::to_vec(&largest).unwrap();
    assert!(bytes.len() < MAX_MESSAGE_BYTES);
    assert!(decode::<RequestV1>(&bytes).is_ok());
    for refused in [
        "ab".repeat(MAX_EVIDENCE_CHUNK_BYTES + 1),
        String::new(),
        "abc".into(),
        "AB".into(),
        "zz".into(),
    ] {
        assert!(!decodes::<RequestV1>(&with(json!(refused))), "{refused:.8}");
    }
    assert!(EvidenceBytesV1::new(vec![]).is_none());
    assert!(EvidenceBytesV1::new(vec![0; MAX_EVIDENCE_CHUNK_BYTES + 1]).is_none());
    // Debug names the length, never the bytes.
    let chunk = EvidenceBytesV1::new(b"synthetic evidence".to_vec()).unwrap();
    assert_eq!(format!("{chunk:?}"), "EvidenceBytesV1(18 bytes)");
}

#[test]
fn maintenance_requests_name_absolute_paths() {
    assert_eq!(
        schema("MaintenanceRequestV1"),
        MaintenanceRequestV1::schema()
    );
    let verify = |path: &str| json!({"kind": "Verify", "value": {"archive": path}});
    assert!(decodes::<MaintenanceRequestV1>(&verify(
        "/synthetic/archive"
    )));
    for refused in [
        "synthetic/archive".to_owned(),
        String::new(),
        "/synthetic\0archive".into(),
        format!("/{}", "a".repeat(4096)),
    ] {
        assert!(!decodes::<MaintenanceRequestV1>(&verify(&refused)));
    }
}

/// Maintenance requests and answers round-trip their vectors, and neither
/// maintenance nor client answers can carry an archive path.
#[test]
fn cur_029_7_vectors() {
    assert_eq!(
        round_trip::<MaintenanceRequestV1>("maintenance.json"),
        ["Export", "Verify", "Rebuild", "Migrate"]
    );
    let export = &fixture("maintenance.json")[0]["value"];
    assert!(!decodes::<MaintenanceRequestV1>(
        &json!({"kind": "Backup", "value": export})
    ));
    assert_eq!(
        schema("MaintenanceResponseV1"),
        MaintenanceResponseV1::schema()
    );
    assert_eq!(schema("ArchiveReportV1"), ArchiveReportV1::schema());
    assert_eq!(schema("RebuildReportV1"), RebuildReportV1::schema());
    assert_eq!(
        round_trip::<MaintenanceResponseV1>("maintenance-responses.json"),
        ["Archive", "Rebuilt", "Error"]
    );
    let report = &fixture("maintenance-responses.json")[0]["value"];
    let decoded: ArchiveReportV1 = decode(&serde_json::to_vec(report).unwrap()).unwrap();
    assert_eq!(
        canonical_bytes(&decoded).unwrap(),
        canonical_bytes(report).unwrap()
    );
    let path = ArchivePathV1::schema().to_string();
    assert!(MaintenanceRequestV1::schema().to_string().contains(&path));
    for answer in [ResponseV1::schema(), MaintenanceResponseV1::schema()] {
        assert!(!answer.to_string().contains(&path));
    }
    assert_eq!(
        round_trip::<ResponseV1>("responses.json"),
        ["Preview", "Result", "Query", "Staged", "Error", "Directory"]
    );
}

#[test]
fn an_answer_past_a_limit_is_too_large() {
    let limits = CanonicalLimits {
        max_bytes: 64,
        max_collection_items: 4,
    };
    let fits = json!(["a", "b", "c", "d"]);
    assert_eq!(
        encode_answer_with_limits(&fits, limits).unwrap(),
        canonical_bytes(&fits).unwrap()
    );
    // A 66-byte string, and a fifth item.
    for value in [json!("x".repeat(64)), json!(["a", "b", "c", "d", "e"])] {
        let error = refuses(
            encode_answer_with_limits(&value, limits),
            ErrorClass::ResponseTooLarge,
        );
        assert_eq!(error.next_action, SafeNextAction::CorrectInput);
        // A value that may hold caller input is refused as a whole.
        refuses(
            canonical_bytes_with_limits(&value, limits),
            ErrorClass::InvalidReference,
        );
    }
    // An answer nested past the depth limit fits its size limits.
    let mut deep = json!(0);
    for _ in 0..=MAX_DEPTH {
        deep = json!([deep]);
    }
    let roomy = CanonicalLimits {
        max_bytes: MAX_MESSAGE_BYTES,
        ..limits
    };
    refuses(
        encode_answer_with_limits(&deep, roomy),
        ErrorClass::InvalidReference,
    );
}

/// Debug output of an archive path names the type and never the path.
#[test]
fn cur_029_8() {
    let path = ArchivePathV1::new("/synthetic/private/archive".into()).unwrap();
    assert_eq!(format!("{path:?}"), "ArchivePathV1(..)");
    let request = MaintenanceRequestV1::Verify(VerifyRequestV1 { archive: path });
    assert!(!format!("{request:?}").contains("synthetic"));
}

#[test]
fn an_import_without_staged_is_refused() {
    let operations = fixture("operations.json");
    let mut import = operations
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["operation"]["kind"] == "PublishImport")
        .unwrap()
        .clone();
    import["operation"]["value"]["staged"] = Value::Null;
    assert!(decodes::<CommandBodyV1>(&import));
    import["operation"]["value"]
        .as_object_mut()
        .unwrap()
        .remove("staged");
    refuses(
        decode::<CommandBodyV1>(&serde_json::to_vec(&import).unwrap()).map(drop),
        ErrorClass::InvalidReference,
    );
}
