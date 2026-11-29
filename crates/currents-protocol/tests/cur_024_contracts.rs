//! CUR-024 wire vectors for manual observations and loan payments. The
//! `Complete` tags carry the domain requests. The five tags that later tags
//! replaced no longer decode (#278).
use currents_protocol::{CommandBodyV1, canonical_bytes, command_digest, decode};
use serde_json::{Value, json};

/// Each vector's fixture file, operation kind and recorded command digest.
const VECTORS: [(&str, &str, &str); 4] = [
    (
        "specified-commands.json",
        "RecordManualPositionComplete",
        "70150467cc067c501f7efb4d4e686a20997d8acaab18f0c4cb571bc7dd8f9fb1",
    ),
    (
        "specified-commands.json",
        "RecordLoanPaymentComplete",
        "b86ffa1fa737102c372b8aca3edfc6e496a800c53c502ee66f4746a4ff72690a",
    ),
    (
        "operations.json",
        "RecordManualPositionComplete",
        "f968aa7b4f0838868b6062fb361448e4afde76f4204614bc2f2fc23dbe6e917b",
    ),
    (
        "operations.json",
        "RecordLoanPaymentComplete",
        "4dc2e4009bf6d8a42cda361e7e4942d19eeed4c3401ad9c6b50e762a41be9f5a",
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
fn cur_024_wire_vectors_round_trip() {
    let schema: Value =
        serde_json::from_slice(include_bytes!("../../../schemas/v1/contracts.json")).unwrap();
    let command = &schema["$defs"]["CommandBodyV1"];
    for (file, kind, digest) in VECTORS {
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
            "{file} {kind} keeps its digest"
        );
        assert!(accepts(command, &case), "the schema accepts {file} {kind}");
    }
    // A `Complete` tag never takes the old payload shape, and the schema
    // refuses it too.
    for case in fixture("rejected-commands.json").as_array().unwrap() {
        let kind = case["operation"]["kind"].as_str().unwrap();
        if kind.starts_with("Record") && kind.ends_with("Complete") {
            assert!(decode::<CommandBodyV1>(&serde_json::to_vec(case).unwrap()).is_err());
            assert!(!accepts(command, case), "the schema refuses {kind}");
        }
    }
}

/// The five superseded tags, each with a payload it took before #278. None
/// decodes, and the schema refuses each.
#[test]
fn superseded_operation_tags_do_not_decode() {
    let schema: Value =
        serde_json::from_slice(include_bytes!("../../../schemas/v1/contracts.json")).unwrap();
    let command = &schema["$defs"]["CommandBodyV1"];
    let id = "00000000-0000-0000-0000-000000000001";
    let date = json!({"kind":"Date","civil":"2026-11-09","original_text":"synthetic"});
    let amount = json!({"coefficient":"1","scale":1,"unit_id":id});
    let superseded = [
        (
            "SetAccountCatalog",
            json!({"account_class":"Asset","account_id":id,"aliases":[],"component_id":id,
                "display_name":"synthetic","lifecycle":"Open","normal_sign":"Debit","unit_id":id}),
        ),
        (
            "RecordManualPosition",
            json!({"amount":amount,"as_of":date,"component":id,"evidence":[],"method":"synthetic",
                "ownership_share":{"denominator":"1","numerator":"1"}}),
        ),
        (
            "RecordLoanPayment",
            json!({"cash":{"account_id":id,"amount":amount,"effective":date,"id":id,"posting":date},
                "fees":[],"interest":{"state":"Missing"},"principal":{"state":"Missing"},
                "source":{"connection_id":id,"device_id":null,"source":"synthetic"},
                "unknown_allocation":{"state":"Missing"}}),
        ),
        (
            "Recognize",
            json!({"authority_basis":{"id":id,"version":1},"facet_allocations":[],
                "interpretation":{"authority":"Owner","evidence":[],"kind":"Interpretation","reason":"synthetic"},
                "leg_ids":[],"native_dates":[],"postings":[]}),
        ),
        (
            "AssociateLegs",
            json!({"allocations":[],"corrections":[],"facets":[],"kind":"Lifecycle","legs":[],
                "reason":"synthetic","survivor":null}),
        ),
    ];
    let mut body = fixture("command.json");
    for (kind, value) in superseded {
        body["operation"] = json!({"kind":kind,"value":value});
        assert!(
            decode::<CommandBodyV1>(&serde_json::to_vec(&body).unwrap()).is_err(),
            "{kind} no longer decodes"
        );
        assert!(!accepts(command, &body), "the schema refuses {kind}");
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

/// Whether `text` matches `pattern`, one of the four patterns the schema
/// uses.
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
