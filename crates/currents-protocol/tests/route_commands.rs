//! Wire vectors for the owner command routes: CUR-021 and CUR-022 security,
//! position, trade, disposal basis, lot transfer, corporate action and split
//! correction commands, CUR-023 currency exchanges, and CUR-024 manual
//! observations and loan payments.
use currents_protocol::{CommandBodyV1, canonical_bytes, command_digest, decode};
use serde_json::Value;

/// A vector's fixture file, operation kind and recorded command digest.
type Vector = (&'static str, &'static str, &'static str);

const CUR_021: [Vector; 8] = [
    (
        "specified-commands.json",
        "DeclareSecurity",
        "0a6fd1f1b62f26ff4ef2b180d299d8d3b8d85d7e4fda1f317c950a62ff7bdc12",
    ),
    (
        "specified-commands.json",
        "DeclarePosition",
        "544414c99b9ed77f5b512d2a15fa318c21f40e94300de1765f662f0fcb52b762",
    ),
    (
        "specified-commands.json",
        "RecordTrade",
        "036aacff4e3ebafa7febc8b58e67855177326b109db6400261b8aa086692ed4f",
    ),
    (
        "specified-commands.json",
        "RecordCorporateAction",
        "c126ef6ac9da2d8bf92602aca019da863482b5fdb6310d9bf352f5daaa32cab6",
    ),
    (
        "operations.json",
        "DeclareSecurity",
        "6347821f9259896c533f489a3c0d1ebf935a24ba4622c4f400bbe3271dbd66b1",
    ),
    (
        "operations.json",
        "DeclarePosition",
        "6680f57e01ebe8df359d603b7a46b99429851469115c9be1a38112cc7e0fb645",
    ),
    (
        "operations.json",
        "RecordTrade",
        "f6f4c5937ffb77d993613dfd51b487d9ffbaff4dafb1788326891f39bde1d42c",
    ),
    (
        "operations.json",
        "RecordCorporateAction",
        "00ccf6a0a2e6769a785036fe983ded7aa85a5cfc23a679aae369854c58ad5ef7",
    ),
];

const CUR_022: [Vector; 6] = [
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
];

const CUR_023: [Vector; 2] = [
    (
        "specified-commands.json",
        "RecordFxExchange",
        "ec6c04e34d078c08c04df1843f01d0f4bead97d86c84b5bfb483029e6576eefa",
    ),
    (
        "operations.json",
        "RecordFxExchange",
        "dfaba6febac296287e908196e13fc15032f639dfb63db2c7e0097a74161d171d",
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
        "cbab0fb76a9de1e1565acc7afdde46b6efdc268a6b88ef4c1914e88fac8ac0db",
    ),
    (
        "operations.json",
        "RecordManualPosition",
        "88539dd79b8b8e15805562ffce70798714407e6574532831a7a9b6b877124c38",
    ),
    (
        "operations.json",
        "RecordLoanPayment",
        "22a3264243ec6d5cd323932bbb023d7dcec47f4b738324e37485e849059084cb",
    ),
];

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/contracts/v1");
    serde_json::from_slice(&std::fs::read(path.join(name)).unwrap()).unwrap()
}

/// The first command in `file` whose operation is `kind`.
fn vector(file: &str, kind: &str) -> Value {
    fixture(file)
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["operation"]["kind"] == kind)
        .unwrap_or_else(|| panic!("{file} has no {kind} vector"))
        .clone()
}

#[test]
fn cur_021_wire_vectors_round_trip() {
    round_trip(&CUR_021);
}

#[test]
fn cur_022_wire_vectors_round_trip() {
    round_trip(&CUR_022);
}

#[test]
fn cur_023_wire_vectors_round_trip() {
    round_trip(&CUR_023);
}

#[test]
fn cur_024_wire_vectors_round_trip() {
    round_trip(&CUR_024);
}

/// Each vector decodes, re-encodes to its canonical bytes, has its recorded
/// digest and satisfies the schema, which refuses it with a nil ID.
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
        assert!(decode::<CommandBodyV1>(&serde_json::to_vec(&nil).unwrap()).is_err());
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
