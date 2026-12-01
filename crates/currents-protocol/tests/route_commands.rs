//! Wire vectors for the owner command routes: CUR-023 currency exchanges, and
//! CUR-024 manual observations and loan payments.
use currents_protocol::{CommandBodyV1, canonical_bytes, command_digest, decode};
use serde_json::Value;

/// A vector's fixture file, operation kind and recorded command digest.
type Vector = (&'static str, &'static str, &'static str);

const CUR_023: [Vector; 2] = [
    (
        "specified-commands.json",
        "RecordFxExchange",
        "b4dd1f06eb9754619d64fa170ec0d7f9f24b9aa601672eb6000b00035c427b14",
    ),
    (
        "operations.json",
        "RecordFxExchange",
        "b3fed55da6ce6e316faedeab7a442999b281df09323c8b3d8bb1305c3c4cee60",
    ),
];

const CUR_024: [Vector; 4] = [
    (
        "specified-commands.json",
        "RecordManualPosition",
        "ca0acb59214c680ed4249da0058863368a7ca81882cf65a83d98b75ad258d8d0",
    ),
    (
        "specified-commands.json",
        "RecordLoanPayment",
        "da3ee192cc83603744955e45630f0c88d94f82facfc7b665e9acc5bf9fdbd34e",
    ),
    (
        "operations.json",
        "RecordManualPosition",
        "01ab7d36b151a4da5ec6b246ce8c6e44790244b819572396139abe27f79bf15e",
    ),
    (
        "operations.json",
        "RecordLoanPayment",
        "4cf9b5a15d4b73da0f6a4cb1ae03054d2170c488089e8de8d75f657a6e8b5c0b",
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
