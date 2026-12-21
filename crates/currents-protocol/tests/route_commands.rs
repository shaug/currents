//! Wire vectors for the owner command routes: CUR-017 reconciliation claims,
//! confirmations and disputes, CUR-021 and CUR-022 security, position, trade,
//! disposal basis, lot transfer, corporate action, split correction,
//! reinvestment and security revision commands and the investment queries,
//! CUR-023 currency exchanges, CUR-024 manual observations and loan
//! payments, CUR-019 organization changes, rules and rule grants, and CUR-016
//! recognition corrections and segment replacements, and CUR-038 dataset setup,
//! currency declarations, the withdrawal of an adoption, the unadopted-rows
//! query, the dataset query, the planning query, the import formats query,
//! the catalog query, the claims query and the rules query.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_protocol::{
    CommandBodyV1, QueryOutputV1, QueryV1, canonical_bytes, command_digest, decode,
};
use currents_types::{
    errors::ErrorClass,
    organization::RulesPageV1,
    recognition::AccountOriginV1,
    reconciliation::{ClaimApplicabilityV1, ReconciliationStatus},
    time::SourceValue,
};
use refusal::refuses;
use serde_json::Value;

/// A vector's fixture file, operation kind and recorded command digest. A
/// kind `Operation/Change` names the vector of that operation whose change
/// has that kind.
type Vector = (&'static str, &'static str, &'static str);

const CUR_017: [Vector; 6] = [
    (
        "specified-commands.json",
        "EvaluateReconciliation",
        "1514cba0531afad411bfe5b44a8d3a284f368b68a87be324dfc170570ac41273",
    ),
    (
        "specified-commands.json",
        "ConfirmReconciliation",
        "ec7fa9e538756a34e95b6ccf57111aeed313c97fd3317018e8326b6bfa7f8e11",
    ),
    (
        "specified-commands.json",
        "DisputeReconciliation",
        "f1decdabdb19f44c3dbed63fa240290b0a5ff5715c7f0928a1c467c6c6af9bde",
    ),
    (
        "operations.json",
        "EvaluateReconciliation",
        "c7ff2bbf74abce067f20c7a984b02e16aca9a1b596d9b4be2fd1ff9c2ffb0fe4",
    ),
    (
        "operations.json",
        "ConfirmReconciliation",
        "1aae98f4521f915d6a285d1913819711c4fa23655ce0d652253637b49d3434ca",
    ),
    (
        "operations.json",
        "DisputeReconciliation",
        "9d587a9ddd567a9c4185f9c84aced8bbc0ee92038e198b95711a024eec68fc76",
    ),
];

const CUR_021: [Vector; 8] = [
    (
        "specified-commands.json",
        "DeclareSecurity",
        "87bc804138af3532b81dd3253f1ea11db9b8cf45f000250c71343546cb86c63d",
    ),
    (
        "specified-commands.json",
        "DeclarePosition",
        "544414c99b9ed77f5b512d2a15fa318c21f40e94300de1765f662f0fcb52b762",
    ),
    (
        "specified-commands.json",
        "RecordTrade",
        "e3d83801234fd4ebf7506bea86cbcb2bf60767f808463d2e44cae6314b62367c",
    ),
    (
        "specified-commands.json",
        "RecordCorporateAction",
        "44e6e30e48d98886d7a309ebc7a1d5869a882bad23b8c92f6a85da511f63d04e",
    ),
    (
        "operations.json",
        "DeclareSecurity",
        "c67851d30820aae4bbc43ed8ce4011ba2d3867a4eced605aa499d11a084b5ad1",
    ),
    (
        "operations.json",
        "DeclarePosition",
        "6680f57e01ebe8df359d603b7a46b99429851469115c9be1a38112cc7e0fb645",
    ),
    (
        "operations.json",
        "RecordTrade",
        "1bd16f0ed5176616d8af7aae2afbf46bf410888c1705df51490a5dd7587d7bf4",
    ),
    (
        "operations.json",
        "RecordCorporateAction",
        "7e0dccc96cc8bbd4b577e1fecd2230d21a05c43057853697a96893e32d4edb49",
    ),
];

const CUR_022: [Vector; 10] = [
    (
        "specified-commands.json",
        "AdoptDisposalBasis",
        "4157df1b0f1490cb9ccde5b5648e5ea6c0a08bd72e2a1dfd22de72794b052375",
    ),
    (
        "specified-commands.json",
        "TransferLots",
        "865e7d77c7c3e00b509653eb093f85614a2ba14bd5b53a6bb97a012e9120e044",
    ),
    (
        "specified-commands.json",
        "CorrectSplit",
        "3e6ac880e2539630d0cef44f7f5e48b8b2375fa9d64db43ba70b68bf1697de2a",
    ),
    (
        "operations.json",
        "AdoptDisposalBasis",
        "d37857666c2086a93ba284e385664a5b4383b19a760a77d25c201a8517784e7f",
    ),
    (
        "operations.json",
        "TransferLots",
        "d6c31c9ca8386ac6a6fc233e43a42fc99cc8969ccd7f226cada96f5b33777272",
    ),
    (
        "operations.json",
        "CorrectSplit",
        "aa8bb2b92ee2c7cc7649053fef1fa62cd0cf67d47e2bf311d3bb4e7f5813a0aa",
    ),
    (
        "specified-commands.json",
        "RecordReinvestment",
        "bba680badd2a61fe403449c1443de3284228d663cdd982455351dcf6ff584af0",
    ),
    (
        "specified-commands.json",
        "ReviseSecurity",
        "b35c21cc14658740605cb08a0f502e0efb01f3b12c803929cd87f70a779255ed",
    ),
    (
        "operations.json",
        "RecordReinvestment",
        "c5b367df30b4d5d492ed837f330b1c15a3267e75ce6d23fae46a17bf365fcd22",
    ),
    (
        "operations.json",
        "ReviseSecurity",
        "bb5319f63d7d12c22236e129111ae9ce731b80a5d582e99dc676e24146acf049",
    ),
];

const CUR_023: [Vector; 2] = [
    (
        "specified-commands.json",
        "RecordFxExchange",
        "4a776839a324e4eb424b7a571f99efb942258e4bcf6f4d49300f8cc80ea76c60",
    ),
    (
        "operations.json",
        "RecordFxExchange",
        "66f57d34f9ac7372a375cb5a87f17c6ce414b549e574bb9c22a59b54f409ebe5",
    ),
];

const CUR_024: [Vector; 4] = [
    (
        "specified-commands.json",
        "RecordManualPosition",
        "a1c886875789fb38b6cabe8ef1af53fc39a30dd426b1bbb19f48b7b0d9984994",
    ),
    (
        "specified-commands.json",
        "RecordLoanPayment",
        "557a2fa76e486122981d5fbe2a7b197646aed65c92a74d10903f1ff2f5d6f3fe",
    ),
    (
        "operations.json",
        "RecordManualPosition",
        "88539dd79b8b8e15805562ffce70798714407e6574532831a7a9b6b877124c38",
    ),
    (
        "operations.json",
        "RecordLoanPayment",
        "967f1263ca26c3b1be82f3cc568193d5ef20d966564eba4a5365d58e5869b6cd",
    ),
];

const CUR_019: [Vector; 6] = [
    (
        "specified-commands.json",
        "SetOrganization",
        "23a45dd3bf84dea6d80fbbc6f9d8a37ba5414c0e477fae8df0ba84080aad4270",
    ),
    (
        "specified-commands.json",
        "SetRule",
        "5186c62ebdf339753a10a556bca4a41568567576560372f19f57f0e18bd1c4f4",
    ),
    (
        "specified-commands.json",
        "SetRuleGrant",
        "46e91c895490119d8f9385b03f7fc071fecd1f9953090d05101d8aa24e5a71e9",
    ),
    (
        "operations.json",
        "SetOrganization",
        "faa95cf94c780c2742fbce1104701f9e00afa5e7e24aa25450a89f1456aba427",
    ),
    (
        "operations.json",
        "SetRule",
        "a3b7095f6282069cf806bc66ef25661adb0c046fcc125e216091be2b161fc6b7",
    ),
    (
        "operations.json",
        "SetRuleGrant",
        "566191a1d612a2ef99a23c60931e5609bfbd57a739f97bb22612e1c6d8d35d8b",
    ),
];

const CUR_016: [Vector; 4] = [
    (
        "specified-commands.json",
        "CorrectRecognition",
        "b3a115a0b37ca63f8690a6286c887d2bba5cc1a5b95cb6147ad38d9ed51e67a9",
    ),
    (
        "specified-commands.json",
        "ReplaceAccountingSegment",
        "1fcb2061ce4aac370e6d980128b78b0d8012b653a85107bc436ac814e2bb25e1",
    ),
    (
        "operations.json",
        "CorrectRecognition",
        "99af44ae832922c05a107edda6ed13741eb188af3d80a6a22766dd90b28353a3",
    ),
    (
        "operations.json",
        "ReplaceAccountingSegment",
        "fbe91412497a4bc434b3185072345cf42a5073d75c25d1983e518aec98a282fe",
    ),
];

const CUR_038: [Vector; 6] = [
    (
        "specified-commands.json",
        "DefineDataset",
        "e515bd98bca3fa1d6711c123328fddda1db1d759f7854fd93c4424cb7354b04f",
    ),
    (
        "specified-commands.json",
        "DeclareCurrency",
        "c04f86d5d03108e7c97748d01fc681d88b89ee192bdcb4328bcbd5bc3f8cdbb3",
    ),
    (
        "operations.json",
        "DefineDataset",
        "86e8dae844b3a6af83ec9fd43ee9f664ed5ba0b5b7fc2c8c34e80f66dad5192e",
    ),
    (
        "operations.json",
        "DeclareCurrency",
        "1fa5cf340c5cd32d69bcc466223759cafaa71db5ecadb8d71c105d6f00b0cde1",
    ),
    (
        "operations.json",
        "PublishImport",
        "045c9468b7815d9dea8c7a1fc09e8d9be5dfef3ffcf49dbc57a254a15195d33f",
    ),
    (
        "specified-commands.json",
        "CorrectRecognition/Withdraw",
        "575ab6a0a630a0206b8212e6fafcdc7c686423d164a621d20a77e40a0d7e8743",
    ),
];

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/contracts/v1");
    serde_json::from_slice(&std::fs::read(path.join(name)).unwrap()).unwrap()
}

/// The first command in `file` whose operation is `kind`.
fn vector(file: &str, kind: &str) -> Value {
    let (operation, change) = kind.split_once('/').unzip();
    fixture(file)
        .as_array()
        .unwrap()
        .iter()
        .find(|case| {
            case["operation"]["kind"] == operation.unwrap_or(kind)
                && change.is_none_or(|c| case["operation"]["value"]["change"]["kind"] == c)
        })
        .unwrap_or_else(|| panic!("{file} has no {kind} vector"))
        .clone()
}

#[test]
fn cur_017_wire_vectors_round_trip() {
    round_trip(&CUR_017);
}

#[test]
fn cur_021_wire_vectors_round_trip() {
    round_trip(&CUR_021);
}

#[test]
fn cur_022_wire_vectors_round_trip() {
    round_trip(&CUR_022);
    // Each investment query and each of their outputs decodes, re-encodes
    // to its canonical bytes and satisfies the schema.
    let schema: Value =
        serde_json::from_slice(include_bytes!("../../../schemas/v1/contracts.json")).unwrap();
    let queries = fixture("queries.json");
    let outputs = fixture("query-outputs.json");
    let reads = (queries.as_array().unwrap().iter())
        .filter(|q| INVESTMENT_QUERIES.contains(&q["kind"].as_str().unwrap()));
    for query in reads.clone() {
        let decoded: QueryV1 = decode(&serde_json::to_vec(query).unwrap()).unwrap();
        assert_eq!(
            canonical_bytes(&decoded).unwrap(),
            canonical_bytes(query).unwrap()
        );
        assert!(accepts(&schema["$defs"]["QueryV1"], query));
    }
    assert_eq!(reads.count(), INVESTMENT_QUERIES.len());
    for output in outputs["investments"].as_array().unwrap() {
        let decoded: QueryOutputV1 = decode(&serde_json::to_vec(output).unwrap()).unwrap();
        assert_eq!(
            canonical_bytes(&decoded).unwrap(),
            canonical_bytes(output).unwrap()
        );
        assert!(accepts(
            &schema["$defs"]["QueryResponseV1"]["properties"]["output"],
            output
        ));
    }
}

/// The C11 investment reads' query kinds.
const INVESTMENT_QUERIES: [&str; 6] = [
    "QueryValuation",
    "QueryAllocation",
    "QueryAccountHistory",
    "QueryPositionHistory",
    "QueryLots",
    "QueryUnrealized",
];

#[test]
fn cur_023_wire_vectors_round_trip() {
    round_trip(&CUR_023);
}

#[test]
fn cur_024_wire_vectors_round_trip() {
    round_trip(&CUR_024);
}

#[test]
fn cur_019_wire_vectors_round_trip() {
    round_trip(&CUR_019);
}

#[test]
fn cur_016_route_wire_vectors() {
    round_trip(&CUR_016);
}

/// Each vector decodes, re-encodes to its canonical bytes, has its recorded
/// digest and satisfies the schema, which refuses it with a nil ID. The
/// staged import's context holds no row count. The unadopted-rows, dataset,
/// planning, import formats, catalog, claims and rules queries and their
/// output samples decode, re-encode to their canonical bytes and satisfy the
/// schema.
#[test]
fn cur_038_wire_vectors_round_trip() {
    round_trip(&CUR_038);
    let import = vector("operations.json", "PublishImport");
    let context = import["operation"]["value"]["staged"]["context"]
        .as_object()
        .unwrap();
    assert_eq!(
        context.keys().collect::<Vec<_>>(),
        ["captured_at", "coverage", "source"]
    );
    let schema: Value =
        serde_json::from_slice(include_bytes!("../../../schemas/v1/contracts.json")).unwrap();
    let queries = fixture("queries.json");
    let outputs = fixture("query-outputs.json");
    for (kind, sample) in [
        ("QueryUnadopted", "unadopted"),
        ("QueryDataset", "dataset"),
        ("QueryPlanning", "planning"),
        ("QueryImportFormats", "import_formats"),
        ("QueryCatalog", "catalog"),
        ("QueryClaims", "claims"),
        ("QueryRules", "rules"),
    ] {
        let query = (queries.as_array().unwrap().iter())
            .find(|q| q["kind"] == kind)
            .unwrap();
        let decoded: QueryV1 = decode(&serde_json::to_vec(query).unwrap()).unwrap();
        assert_eq!(
            canonical_bytes(&decoded).unwrap(),
            canonical_bytes(query).unwrap()
        );
        assert!(accepts(&schema["$defs"]["QueryV1"], query));
        let output = &outputs[sample];
        let decoded: QueryOutputV1 = decode(&serde_json::to_vec(output).unwrap()).unwrap();
        assert_eq!(
            canonical_bytes(&decoded).unwrap(),
            canonical_bytes(output).unwrap()
        );
        assert!(accepts(
            &schema["$defs"]["QueryResponseV1"]["properties"]["output"],
            output
        ));
    }
    let QueryOutputV1::Unadopted(page) =
        decode(&serde_json::to_vec(&outputs["unadopted"]).unwrap()).unwrap()
    else {
        panic!("an unadopted page")
    };
    assert_eq!(page.rows.len(), 2);
    let QueryOutputV1::Dataset(dataset) =
        decode(&serde_json::to_vec(&outputs["dataset"]).unwrap()).unwrap()
    else {
        panic!("a dataset")
    };
    assert_eq!(
        dataset.definition.household_timezone,
        SourceValue::Known("America/New_York".into())
    );
    assert_eq!(
        dataset.definition.household_calendar.timezone,
        "America/New_York"
    );
    let QueryOutputV1::Planning(planning) =
        decode(&serde_json::to_vec(&outputs["planning"]).unwrap()).unwrap()
    else {
        panic!("a planning page")
    };
    let [run] = planning.runs.as_slice() else {
        panic!("one saved run")
    };
    assert_eq!(run.request.commitment_versions[0].version, 2);
    assert!(planning.commitments.is_empty() && planning.next_cursor.is_none());
    let QueryOutputV1::ImportFormats(formats) =
        decode(&serde_json::to_vec(&outputs["import_formats"]).unwrap()).unwrap()
    else {
        panic!("the import formats")
    };
    assert_eq!(formats.formats.len(), 5);
    let QueryOutputV1::Catalog(catalog) =
        decode(&serde_json::to_vec(&outputs["catalog"]).unwrap()).unwrap()
    else {
        panic!("a catalog page")
    };
    let [created, declared] = catalog.entries.as_slice() else {
        panic!("two catalog entries")
    };
    assert!(created.revision.is_some() && created.origin == Some(AccountOriginV1::External));
    assert!(declared.revision.is_none() && declared.origin.is_none());
    assert!(catalog.next_cursor.is_none());
    let QueryOutputV1::Claims(claims) =
        decode(&serde_json::to_vec(&outputs["claims"]).unwrap()).unwrap()
    else {
        panic!("a claims page")
    };
    let [superseded, current] = claims.claims.as_slice() else {
        panic!("two claims")
    };
    assert!(superseded.claim.id < current.claim.id);
    assert_eq!(superseded.status, ReconciliationStatus::Superseded);
    assert_eq!(current.applicability, ClaimApplicabilityV1::Current);
    assert_eq!(claims.next_cursor, None);
    let QueryOutputV1::Rules(RulesPageV1 {
        rules,
        grants,
        next_cursor,
    }) = decode(&serde_json::to_vec(&outputs["rules"]).unwrap()).unwrap()
    else {
        panic!("a rules page")
    };
    let [revoked] = grants.as_slice() else {
        panic!("one grant")
    };
    assert_eq!(revoked.revision.version, 2);
    assert_eq!(revoked.revision.prior, Some(revoked.revision.identity));
    assert!(rules.is_empty() && next_cursor.is_none());
}

fn round_trip(vectors: &[Vector]) {
    let schema: Value =
        serde_json::from_slice(include_bytes!("../../../schemas/v1/contracts.json")).unwrap();
    let command = &schema["$defs"]["CommandBodyV1"];
    for &(file, kind, digest) in vectors {
        let case = vector(file, kind);
        let body: CommandBodyV1 = decode(&serde_json::to_vec(&case).unwrap()).unwrap();
        assert_eq!(
            canonical_bytes(&body).unwrap(),
            canonical_bytes(&case).unwrap(),
            "{file} {kind} re-encodes to its canonical bytes"
        );
        assert_eq!(
            serde_json::to_value(command_digest(&body).unwrap()).unwrap(),
            digest,
            "{file} {kind} has its recorded digest"
        );
        assert!(accepts(command, &case), "the schema accepts {file} {kind}");
        // No identifier names the nil UUID, in the schema or the decoder.
        let mut nil = case.clone();
        nil["dataset_id"] = serde_json::json!("00000000-0000-0000-0000-000000000000");
        assert!(!accepts(command, &nil), "the schema refuses a nil ID");
        refuses(
            decode::<CommandBodyV1>(&serde_json::to_vec(&nil).unwrap()),
            ErrorClass::InvalidReference,
        );
    }
}

/// Whether `value` satisfies `schema`, for the keywords the generated contract
/// schema uses. Any other keyword fails the check. `format` is only an
/// annotation in draft 2020-12, so it asserts nothing.
fn accepts(schema: &Value, value: &Value) -> bool {
    let Value::Object(rules) = schema else {
        return false;
    };
    let listed = |key: &str| {
        rules
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|p| p.contains_key(key))
    };
    rules.iter().all(|(keyword, rule)| match keyword.as_str() {
        "type" => match rule {
            Value::String(t) => typed(t, value),
            Value::Array(ts) => ts
                .iter()
                .any(|t| t.as_str().is_some_and(|t| typed(t, value))),
            _ => false,
        },
        "const" => value == rule,
        "enum" => rule.as_array().is_some_and(|v| v.contains(value)),
        "oneOf" => rule
            .as_array()
            .is_some_and(|s| s.iter().filter(|s| accepts(s, value)).count() == 1),
        "anyOf" => rule
            .as_array()
            .is_some_and(|s| s.iter().any(|s| accepts(s, value))),
        "not" => !accepts(rule, value),
        "properties" => value.as_object().is_none_or(|o| {
            o.iter()
                .all(|(k, v)| rule.get(k).is_none_or(|s| accepts(s, v)))
        }),
        "required" => value.as_object().is_none_or(|o| {
            rule.as_array().is_some_and(|r| {
                r.iter()
                    .all(|k| k.as_str().is_some_and(|k| o.contains_key(k)))
            })
        }),
        "additionalProperties" => {
            *rule == Value::Bool(false)
                && value
                    .as_object()
                    .is_none_or(|o| o.keys().all(|k| listed(k)))
        }
        "items" => value
            .as_array()
            .is_none_or(|a| a.iter().all(|v| accepts(rule, v))),
        "maxItems" => value
            .as_array()
            .is_none_or(|a| rule.as_u64().is_some_and(|n| a.len() as u64 <= n)),
        "maxLength" => value
            .as_str()
            .is_none_or(|s| rule.as_u64().is_some_and(|n| s.chars().count() as u64 <= n)),
        "minimum" => value
            .as_f64()
            .is_none_or(|v| rule.as_f64().is_some_and(|n| v >= n)),
        "maximum" => value
            .as_f64()
            .is_none_or(|v| rule.as_f64().is_some_and(|n| v <= n)),
        "pattern" => value
            .as_str()
            .is_none_or(|s| rule.as_str().is_some_and(|p| matches(p, s))),
        "format" => true,
        _ => false,
    })
}

fn typed(name: &str, value: &Value) -> bool {
    match name {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        _ => false,
    }
}

/// Whether `text` matches `pattern`, one of the patterns the schema uses.
fn matches(pattern: &str, text: &str) -> bool {
    // "0", or up to `digits` digits with no leading zero.
    let decimal = |s: &str, digits: usize| {
        s == "0"
            || (!s.starts_with('0')
                && (1..=digits).contains(&s.len())
                && s.bytes().all(|b| b.is_ascii_digit()))
    };
    match pattern {
        "^-?(0|[1-9][0-9]{0,38})$" => decimal(text.strip_prefix('-').unwrap_or(text), 39),
        "^(0|[1-9][0-9]{0,19})$" => decimal(text, 20),
        "^(0|-?[1-9][0-9]{0,18})$" => {
            let digits = text.strip_prefix('-').unwrap_or(text);
            text == "0" || (digits != "0" && decimal(digits, 19))
        }
        "^[1-9][0-9]{0,18}$" => text != "0" && decimal(text, 19),
        "^[0-9a-f]{64}$" => {
            text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }
        "^[A-Z0-9]{1,16}$" => {
            (1..=16).contains(&text.len())
                && text
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        }
        _ => false,
    }
}
