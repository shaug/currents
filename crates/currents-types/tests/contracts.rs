//! Public contract conformance, synthetic inputs only.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use refusal::refuses;
use std::{fs, path::PathBuf};
fn fixture(name: &str) -> String {
    fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/contracts/v1")
            .join(name),
    )
    .expect("CUR-002 must publish this versioned contract fixture")
}
#[test]
fn cur_002_1() {
    assert!(fixture("canonical.json").contains("utf16"));
    canonical_vectors();
}
#[test]
fn cur_002_2() {
    assert!(fixture("bounds.json").contains("scale19"));
    specified_commands();
    record_ids();
    schema_versions();
    review_states();
    strict_bounds();
    investment_results();
    nil_identifiers();
    error_contracts();
    canonical_boundary_limits();
}
#[test]
fn cur_002_3() {
    assert!(fixture("temporal.json").contains("original_text"));
    temporal_precision();
}
#[test]
fn cur_002_4() {
    assert!(fixture("command.json").contains("expected_head"));
    digest_auth();
    history_preimage_budget();
}

use currents_protocol::{
    AuthorizationEnvelope, CommandBodyV1, MAX_MESSAGE_BYTES, canonical_bytes, command_digest,
    decode,
};
use currents_types::{
    amount::Amount,
    errors::ErrorClass,
    ids::{CommitSeq, ComponentId, Count, Fraction, Ordinal, Seconds, UnitId},
    queries::{
        AggregateComponentV1, AggregateObstructionV1, AggregateV1, MissingInputV1,
        UnlistedEvidenceV1,
    },
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1},
    time::{SourceValue, TemporalValue},
};
use serde_json::{Value, json};
fn amount(coefficient: i128, scale: u8) -> Amount {
    Amount::new(
        coefficient,
        scale,
        UnitId::new(uuid::Uuid::from_u128(1)).unwrap(),
    )
    .unwrap()
}
fn canonical_vectors() {
    let vectors: Value = serde_json::from_str(&fixture("canonical.json")).unwrap();
    let input = &vectors["utf16"]["input"];
    let bytes = canonical_bytes(input).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let mut last = 0;
    for key in vectors["utf16"]["expected_keys"].as_array().unwrap() {
        let needle = serde_json::to_string(key).unwrap();
        let position = text.find(&needle).unwrap();
        assert!(position >= last);
        last = position;
    }
    let expected = "{\"\\r\":\"Carriage Return\",\"1\":\"One\",\"\u{80}\":\"Control\",\"ö\":\"Latin Small Letter O With Diaeresis\",\"€\":\"Euro Sign\",\"😀\":\"Emoji: Grinning Face\",\"דּ\":\"Hebrew Letter Dalet With Dagesh\"}";
    assert_eq!(text, expected);
    assert_eq!(
        canonical_bytes(&vectors["escaping"]["input"]).unwrap(),
        vectors["escaping"]["expected"].as_str().unwrap().as_bytes()
    );
    assert_eq!(amount(12300, 4).decimal_string().unwrap(), "1.23");
    assert_eq!(amount(0, 18).decimal_string().unwrap(), "0");
    let zero: Amount = decode(
        br#"{"coefficient":"-0","scale":18,"unit_id":"00000000-0000-0000-0000-000000000001"}"#,
    )
    .unwrap();
    assert_eq!(serde_json::to_value(zero).unwrap()["coefficient"], "0");
    assert_eq!(
        amount(1, 18).decimal_string().unwrap(),
        "0.000000000000000001"
    );
    assert_eq!(
        amount(i128::MAX, 0).checked_ratio(2, 2, 0).unwrap(),
        amount(i128::MAX, 0)
    );
    refuses(
        amount(1, 1).coefficient_at(0),
        ErrorClass::PrecisionOrOverflow,
    );
    refuses(
        amount(1, 0).checked_ratio(1, 3, 0),
        ErrorClass::PrecisionOrOverflow,
    );
    assert_eq!(
        serde_json::to_value(CommitSeq(u64::MAX)).unwrap(),
        u64::MAX.to_string()
    );
    // Counts, seconds and ordinals are decimal strings too; a fraction is
    // two of them, its numerator signed.
    assert_eq!(
        serde_json::to_value((Count(u64::MAX), Seconds(86_400), Ordinal(0))).unwrap(),
        json!([u64::MAX.to_string(), "86400", "0"])
    );
    let third = Fraction::new(-1, 3).unwrap();
    assert_eq!(
        serde_json::to_value(third).unwrap(),
        json!({"numerator":"-1","denominator":"3"})
    );
    assert_eq!(
        decode::<Fraction>(br#"{"numerator":"-1","denominator":"3"}"#).unwrap(),
        third
    );
    assert_eq!(
        Fraction::new(1, 6)
            .unwrap()
            .checked_add(Fraction::new(1, 3).unwrap())
            .unwrap(),
        Fraction::new(1, 2).unwrap()
    );
    // A fraction holds one form for each value: terms reduce on
    // construction and on decoding, so equal values compare and hash equal.
    let fraction = |n, d| Fraction::new(n, d).unwrap();
    let decoded = decode::<Fraction>(br#"{"numerator":"2","denominator":"4"}"#).unwrap();
    assert_eq!(decoded, fraction(1, 2));
    assert_eq!(
        serde_json::to_value(decoded).unwrap(),
        json!({"numerator":"1","denominator":"2"})
    );
    assert_eq!(fraction(-2, 4), fraction(-1, 2));
    assert_eq!(fraction(0, 5), Fraction::ZERO);
    let hash = |f: Fraction| {
        let mut hasher = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&f, &mut hasher);
        std::hash::Hasher::finish(&hasher)
    };
    assert_eq!(hash(fraction(2, 4)), hash(fraction(1, 2)));
    // Fractions order by value.
    let ordered = [
        fraction(-1, 2),
        Fraction::ZERO,
        fraction(1, 3),
        fraction(1, 2),
        Fraction::ONE,
    ];
    assert!(ordered.windows(2).all(|w| w[0] < w[1]));
    let mut shuffled = [ordered[3], ordered[0], ordered[4], ordered[2], ordered[1]];
    shuffled.sort();
    assert_eq!(shuffled, ordered);
}
fn strict_bounds() {
    let specified: Value = serde_json::from_str(&fixture("position-incomplete.json")).unwrap();
    let position: currents_protocol::QueryResponseV1 =
        decode(&serde_json::to_vec(&specified).unwrap())
            .expect("C09 incomplete position contract must decode");
    // The C09 codes decode to their typed values.
    let currents_protocol::QueryOutputV1::Position(response) = &position.output else {
        panic!("a position response")
    };
    assert_eq!(
        response.missing_inputs,
        vec![MissingInputV1::UnknownOpening]
    );
    let component: ComponentId =
        serde_json::from_value(json!("00000000-0000-0000-0000-000000000002")).unwrap();
    assert_eq!(
        response.aggregate,
        AggregateV1::Indeterminate {
            components: vec![AggregateComponentV1 {
                component,
                amount: SourceValue::Unknown,
                evidence: vec![],
            }],
            obstructions: vec![AggregateObstructionV1::UnknownOpening],
        }
    );
    // The component's unlisted counts include its ownership effects.
    assert_eq!(
        response.unlisted,
        vec![UnlistedEvidenceV1 {
            component,
            assertions: 0,
            manual_assertions: 0,
            ownership_effects: 0,
        }]
    );
    assert_eq!(serde_json::to_value(position).unwrap(), specified);
    let outputs: Value = serde_json::from_str(&fixture("query-outputs.json")).unwrap();
    for aggregate in outputs["aggregate"].as_array().unwrap() {
        let a: currents_types::queries::AggregateV1 =
            decode(&serde_json::to_vec(aggregate).unwrap()).unwrap();
        assert_eq!(serde_json::to_value(a).unwrap(), *aggregate);
    }
    let h: currents_types::queries::HistoryResponseV1 =
        decode(&serde_json::to_vec(&outputs["history"]).unwrap()).unwrap();
    // A register item holds its leg's resolved values and description.
    let values = &h.items[0].values;
    assert_eq!(
        values.description,
        SourceValue::Known("CORNER MARKET".into())
    );
    assert!(matches!(
        values.category,
        currents_types::organization::ResolvedValueV1::Split { ref portions, .. } if portions.len() == 2
    ));
    assert_eq!(serde_json::to_value(&h).unwrap(), outputs["history"]);
    assert!(h.unknown_date_bucket.is_empty());
    assert!(h.incomplete_buckets.is_empty());
    let e: currents_types::queries::ExplanationV1 =
        decode(&serde_json::to_vec(&outputs["explanation"]).unwrap()).unwrap();
    assert!(e.nodes.is_empty());
    // Every listed position assertion states its balance kind.
    let assertion = &outputs["position_assertion"];
    let a: currents_types::queries::PositionAssertionV1 =
        decode(&serde_json::to_vec(assertion).unwrap()).unwrap();
    assert_eq!(a.kind, currents_types::evidence::BalanceKindV1::Payoff);
    assert_eq!(serde_json::to_value(a).unwrap(), *assertion);
    // An ownership effect states both shares and the household change.
    let effect = &outputs["ownership_effect"];
    let o: currents_types::queries::OwnershipEffectV1 =
        decode(&serde_json::to_vec(effect).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(o).unwrap(), *effect);
    let mut unkinded = assertion.clone();
    unkinded.as_object_mut().unwrap().remove("kind");
    refuses(
        decode::<currents_types::queries::PositionAssertionV1>(
            &serde_json::to_vec(&unkinded).unwrap(),
        ),
        ErrorClass::InvalidReference,
    );

    let unit = json!({"id":"00000000-0000-0000-0000-000000000001","exponent":18,"native_code":"USD","kind":"Currency"});
    assert!(
        decode::<currents_types::ledger::UnitDefinition>(&serde_json::to_vec(&unit).unwrap())
            .is_ok()
    );
    let mut bad_unit = unit.clone();
    bad_unit["exponent"] = json!(19);
    refuses(
        decode::<currents_types::ledger::UnitDefinition>(&serde_json::to_vec(&bad_unit).unwrap()),
        ErrorClass::InvalidReference,
    );
    bad_unit = unit;
    bad_unit["native_code"] = json!("usd");
    refuses(
        decode::<currents_types::ledger::UnitDefinition>(&serde_json::to_vec(&bad_unit).unwrap()),
        ErrorClass::InvalidReference,
    );
    let dtos: Value = serde_json::from_str(&fixture("dtos.json")).unwrap();
    macro_rules! roundtrip {
        ($ty:ty,$name:literal) => {
            let value: $ty = decode(&serde_json::to_vec(&dtos[$name]).unwrap()).unwrap();
            assert_eq!(
                decode::<$ty>(&canonical_bytes(&value).unwrap()).unwrap(),
                value
            );
        };
    }
    roundtrip!(currents_types::time::ReadBasis, "ReadBasis");
    roundtrip!(currents_types::results::DomainCommitV1, "DomainCommitV1");
    roundtrip!(currents_types::results::CommandResultV1, "CommandResultV1");
    roundtrip!(currents_protocol::PreviewV1, "PreviewV1");
    roundtrip!(currents_protocol::QueryV1, "QueryV1");
    roundtrip!(currents_protocol::QueryResponseV1, "QueryResponseV1");
    roundtrip!(currents_types::results::DecisionPlan, "DecisionPlan");
    roundtrip!(
        currents_types::segments::SegmentReplacementV1,
        "SegmentReplacementV1"
    );
    roundtrip!(
        currents_types::organization::OrganizationChangeV1,
        "OrganizationChangeV1"
    );
    let requests: Vec<currents_protocol::RequestV1> =
        decode(fixture("requests.json").as_bytes()).unwrap();
    assert_eq!(requests.len(), 7);
    let mut missing = dtos["CommandResultV1"].clone();
    missing.as_object_mut().unwrap().remove("commit");
    refuses(
        decode::<currents_types::results::CommandResultV1>(&serde_json::to_vec(&missing).unwrap()),
        ErrorClass::InvalidReference,
    );

    let bounds: Value = serde_json::from_str(&fixture("bounds.json")).unwrap();
    for value in bounds.as_object().unwrap().values() {
        refuses(
            decode::<Amount>(&serde_json::to_vec(value).unwrap()),
            ErrorClass::InvalidReference,
        );
    }
    for coefficient in [
        "1e2",
        "+1",
        "01",
        "1.0",
        "99999999999999999999999999999999999999999999999999999999999",
    ] {
        refuses(decode::<Amount>(&serde_json::to_vec(&json!({"coefficient":coefficient,"scale":0,"unit_id":"00000000-0000-0000-0000-000000000001"})).unwrap()), ErrorClass::InvalidReference);
    }
    refuses(
        amount(i128::MAX, 0).coefficient_at(1),
        ErrorClass::PrecisionOrOverflow,
    );
    // An overflow in arithmetic names the caller's field.
    let overflow = amount(i128::MAX, 0)
        .checked_add(&amount(1, 0), "legs.movement")
        .unwrap_err();
    assert_eq!(
        (overflow.class, overflow.field.unwrap().as_str()),
        (ErrorClass::PrecisionOrOverflow, "legs.movement")
    );
    refuses(
        amount(i128::MAX, 0).checked_ratio(2, 1, 0),
        ErrorClass::PrecisionOrOverflow,
    );
    let baseline: CommandBodyV1 = decode(fixture("command.json").as_bytes()).unwrap();
    let digest = command_digest(&baseline).unwrap();
    let mut unknown = serde_json::to_value(&baseline).unwrap();
    unknown["operation"]["kind"] = json!("UnknownFinancialCommand");
    refuses(
        decode::<CommandBodyV1>(&serde_json::to_vec(&unknown).unwrap()),
        ErrorClass::InvalidReference,
    );
    unknown = serde_json::to_value(&baseline).unwrap();
    unknown["protocol_version"] = json!(2);
    refuses(
        decode::<CommandBodyV1>(&serde_json::to_vec(&unknown).unwrap()),
        ErrorClass::InvalidReference,
    );
    refuses(
        decode::<AuthoritativeRecordV1>(br#"{"kind":"UnknownFinancialEvent","value":{}}"#),
        ErrorClass::InvalidReference,
    );
    refuses(
        decode::<Value>(&vec![b' '; MAX_MESSAGE_BYTES + 1]),
        ErrorClass::InvalidReference,
    );
    let nested = format!("{}0{}", "[".repeat(65), "]".repeat(65));
    // A message refused as a whole names no field.
    assert_eq!(
        decode::<Value>(nested.as_bytes()),
        Err(currents_types::errors::EngineError::malformed())
    );
    refuses(
        decode::<Value>(br#"{"x":1,"x":2}"#),
        ErrorClass::InvalidReference,
    );
    refuses(
        decode::<Value>(br#"{"x":1,"\u0078":2}"#),
        ErrorClass::InvalidReference,
    );
    refuses(
        decode::<CommitSeq>(b"9007199254740993"),
        ErrorClass::InvalidReference,
    );
    refuses(
        decode::<CommitSeq>(br#""18446744073709551616""#),
        ErrorClass::InvalidReference,
    );
    refuses(decode::<Seconds>(b"60"), ErrorClass::InvalidReference);
    refuses(decode::<Count>(br#""-1""#), ErrorClass::InvalidReference);
    assert!(Fraction::new(1, 0).is_none());
    for (numerator, denominator) in [
        ("1", "0"),
        ("1", "-2"),
        ("-0", "1"),
        ("01", "2"),
        ("1", "9223372036854775808"),
    ] {
        let wire = json!({"numerator":numerator,"denominator":denominator});
        refuses(
            decode::<Fraction>(&serde_json::to_vec(&wire).unwrap()),
            ErrorClass::InvalidReference,
        );
    }
    refuses(
        decode::<Fraction>(br#"{"numerator":1,"denominator":2}"#),
        ErrorClass::InvalidReference,
    );
    assert_eq!(
        command_digest(&baseline).unwrap(),
        digest,
        "decode has no mutation authority"
    );
    let records: Vec<AuthoritativeRecordV1> = decode(fixture("records.json").as_bytes()).unwrap();
    assert_eq!(records.len(), 50);
    let operations: Vec<CommandBodyV1> = decode(fixture("operations.json").as_bytes()).unwrap();
    assert_eq!(operations.len(), 35);
    for record in records {
        let bytes = canonical_bytes(&record).unwrap();
        assert_eq!(decode::<AuthoritativeRecordV1>(&bytes).unwrap(), record);
    }
    for body in operations {
        let bytes = canonical_bytes(&body).unwrap();
        assert_eq!(decode::<CommandBodyV1>(&bytes).unwrap(), body);
    }
    let schema: Value = serde_json::from_str(
        &fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/v1/contracts.json"),
        )
        .unwrap(),
    )
    .unwrap();
    use currents_types::schema::Schema;
    assert_eq!(
        schema["$defs"]["AuthoritativeRecordV1"],
        AuthoritativeRecordV1::schema()
    );
    assert_eq!(schema["$defs"]["CommandBodyV1"], CommandBodyV1::schema());
    assert_eq!(schema["$defs"]["Amount"], Amount::schema());
    assert_eq!(
        schema["$defs"]["SegmentReplacementV1"],
        currents_types::segments::SegmentReplacementV1::schema()
    );
    assert_eq!(
        schema["$defs"]["OrganizationChangeV1"],
        currents_types::organization::OrganizationChangeV1::schema()
    );
}
/// A client reads each C11 valuation and basis result: the contract schema
/// lists each read's result, and every value `investment-results.json`
/// holds, one of each variant, decodes and encodes back to the same JSON.
fn investment_results() {
    use currents_types::{investments::*, schema::Schema};
    let schema: Value = serde_json::from_str(
        &fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/v1/contracts.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let results: Value = serde_json::from_str(&fixture("investment-results.json")).unwrap();
    macro_rules! read {
        ($($ty:ident),+ $(,)?) => {$(
            let name = stringify!($ty);
            for value in results[name].as_array().unwrap() {
                let decoded: $ty = decode(&serde_json::to_vec(value).unwrap()).unwrap();
                assert_eq!(serde_json::to_value(decoded).unwrap(), *value, "{name}");
            }
        )+};
    }
    macro_rules! listed {
        ($($ty:ident),+ $(,)?) => {$(
            assert_eq!(schema["$defs"][stringify!($ty)], $ty::schema());
            read!($ty);
        )+};
    }
    listed!(
        AccountValuationV1,
        AllocationV1,
        ReportedValueV1,
        LotV1,
        BasisResultV1,
        UnrealizedV1,
    );
    read!(
        HoldingValueV1,
        UnknownValueV1,
        UnknownBasisV1,
        UnrealizedGapV1
    );
}
fn temporal_precision() {
    let temporal: TemporalValue = decode(fixture("temporal.json").as_bytes()).unwrap();
    let TemporalValue::Date {
        civil,
        original_text,
    } = &temporal
    else {
        panic!("not a civil date")
    };
    assert_eq!(civil.to_string(), "2026-11-09");
    assert_eq!(original_text, "11/09/2026");
    let text = String::from_utf8(canonical_bytes(&temporal).unwrap()).unwrap();
    assert!(!text.contains("00:00"));
    let values = [
        SourceValue::<String>::Missing,
        SourceValue::Unknown,
        SourceValue::Null,
        SourceValue::Absent,
        SourceValue::Deleted,
    ];
    let mut seen = std::collections::BTreeSet::new();
    for value in values {
        let bytes = canonical_bytes(&value).unwrap();
        assert!(seen.insert(bytes.clone()));
        assert_eq!(decode::<SourceValue<String>>(&bytes).unwrap(), value);
    }
    refuses(
        decode::<SourceValue<String>>(b"null"),
        ErrorClass::InvalidReference,
    );
    let unknown = TemporalValue::Unknown {
        original_text: "9am somewhere".into(),
    };
    assert_eq!(
        decode::<TemporalValue>(&canonical_bytes(&unknown).unwrap()).unwrap(),
        unknown
    );
    refuses(decode::<TemporalValue>(br#"{"kind":"Instant","utc":"2026-11-09T09:00:00","original_offset":null,"original_zone":null,"precision":"Unknown","original_text":"9am"}"#), ErrorClass::InvalidReference);
    let instant=br#"{"kind":"Instant","utc":"2026-11-09T09:00:00Z","original_offset":null,"original_zone":null,"precision":"Unknown","original_text":"9am"}"#;
    let t: TemporalValue = decode(instant).unwrap();
    let TemporalValue::Instant {
        original_zone,
        original_offset,
        ..
    } = t
    else {
        panic!()
    };
    assert_eq!(original_zone, None);
    assert_eq!(original_offset, None);
}
fn digest_auth() {
    let dtos: Value = serde_json::from_str(&fixture("dtos.json")).unwrap();
    let mut commit: currents_types::results::DomainCommitV1 =
        decode(&serde_json::to_vec(&dtos["DomainCommitV1"]).unwrap()).unwrap();
    let digest = currents_protocol::commit_digest(&commit).unwrap();
    commit.digest = currents_types::ids::Digest([7; 32]);
    assert_eq!(currents_protocol::commit_digest(&commit).unwrap(), digest);
    commit.native_head_after.checkpoint = currents_types::ids::Digest([8; 32]);
    assert_ne!(currents_protocol::commit_digest(&commit).unwrap(), digest);
    let golden: Value = serde_json::from_str(&fixture("command-digest.json")).unwrap();
    let body: CommandBodyV1 = decode(fixture("command.json").as_bytes()).unwrap();
    assert_eq!(
        canonical_bytes(&body).unwrap(),
        golden["canonical_utf8"].as_str().unwrap().as_bytes()
    );
    assert_eq!(
        serde_json::to_value(command_digest(&body).unwrap()).unwrap(),
        golden["sha256"]
    );

    let body: CommandBodyV1 = decode(fixture("command.json").as_bytes()).unwrap();
    let digest = command_digest(&body).unwrap();
    let auth1:AuthorizationEnvelope=decode(br#"{"session":"00000000-0000-0000-0000-000000000001","capability":"CANARY-BEARER-ONE","approval":null}"#).unwrap();
    let auth2:AuthorizationEnvelope=decode(br#"{"session":"00000000-0000-0000-0000-000000000002","capability":"CANARY-BEARER-TWO","approval":"CANARY-APPROVAL"}"#).unwrap();
    assert_ne!(auth1.session, auth2.session);
    assert_eq!(command_digest(&body).unwrap(), digest);
    let mut changed = body.clone();
    changed.expected_head = CommitSeq(body.expected_head.0 + 1);
    assert_ne!(command_digest(&changed).unwrap(), digest);
    let operations: Vec<CommandBodyV1> = decode(fixture("operations.json").as_bytes()).unwrap();
    let mut monetary = operations
        .into_iter()
        .find(|b| {
            matches!(
                b.operation,
                currents_protocol::OperationV1::RecordManualPosition(_)
            )
        })
        .unwrap();
    let original = command_digest(&monetary).unwrap();
    if let currents_protocol::OperationV1::RecordManualPosition(ref mut p) = monetary.operation {
        p.amount = amount(2, 0);
    }
    assert_ne!(command_digest(&monetary).unwrap(), original);
    let records: Value = serde_json::from_str(&fixture("records.json")).unwrap();
    let decision = records
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "Decision")
        .unwrap()["value"]
        .clone();
    let d: DecisionEnvelopeV1 = decode(&serde_json::to_vec(&decision).unwrap()).unwrap();
    let bytes = canonical_bytes(&d).unwrap();
    assert!(!String::from_utf8(bytes).unwrap().contains("CANARY"));
    let mut injection = decision;
    injection["capability"] = json!(auth1.capability);
    refuses(
        decode::<DecisionEnvelopeV1>(&serde_json::to_vec(&injection).unwrap()),
        ErrorClass::InvalidReference,
    );
}

fn specified_commands() {
    let rejected: Vec<Value> = serde_json::from_str(&fixture("rejected-commands.json")).unwrap();
    for case in rejected {
        refuses(
            decode::<CommandBodyV1>(&serde_json::to_vec(&case).unwrap()),
            ErrorClass::InvalidReference,
        );
    }
    let cases: Vec<Value> = serde_json::from_str(&fixture("specified-commands.json")).unwrap();
    for case in cases {
        let kind = case["operation"]["kind"].as_str().unwrap();
        let body: CommandBodyV1 = decode(&serde_json::to_vec(&case).unwrap())
            .unwrap_or_else(|e| panic!("specified {kind} payload must decode: {e}"));
        assert_eq!(serde_json::to_value(&body).unwrap(), case);
        if kind == "SaveForecast" {
            for months in [1, 3, 12] {
                let mut horizon = case.clone();
                horizon["operation"]["value"]["request"]["months"] = json!(months);
                assert!(decode::<CommandBodyV1>(&serde_json::to_vec(&horizon).unwrap()).is_ok());
            }
            for months in [0, 2, 13] {
                let mut horizon = case.clone();
                horizon["operation"]["value"]["request"]["months"] = json!(months);
                refuses(
                    decode::<CommandBodyV1>(&serde_json::to_vec(&horizon).unwrap()),
                    ErrorClass::InvalidReference,
                );
            }
            let mut invalid_date = case.clone();
            invalid_date["operation"]["value"]["request"]["start"] = json!("2026-02-30");
            refuses(
                decode::<CommandBodyV1>(&serde_json::to_vec(&invalid_date).unwrap()),
                ErrorClass::InvalidReference,
            );
        }
        if kind == "SetCommitment" {
            planning_shapes(&case);
        }
        // Every specified field is explicit, even an optional/unknown change.
        for field in case["operation"]["value"].as_object().unwrap().keys() {
            let mut missing = case.clone();
            missing["operation"]["value"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            // {kind}.{field} cannot silently disappear
            refuses(
                decode::<CommandBodyV1>(&serde_json::to_vec(&missing).unwrap()),
                ErrorClass::InvalidReference,
            );
        }
        let mut injected = case.clone();
        injected["operation"]["value"]["capability"] = json!("CANARY");
        refuses(
            decode::<CommandBodyV1>(&serde_json::to_vec(&injected).unwrap()),
            ErrorClass::InvalidReference,
        );
    }
}

/// Each recurrence cadence decodes with only the fields it uses, and planning
/// amounts are one nominal amount or a whole low, base and high range.
fn planning_shapes(case: &Value) {
    let decodes = |field: &str, value: &Value| {
        let mut changed = case.clone();
        changed["operation"]["value"][field] = value.clone();
        decode::<CommandBodyV1>(&serde_json::to_vec(&changed).unwrap()).is_ok()
    };
    let day = json!({"kind": "Day", "value": 31});
    for (recurrence, accepted) in [
        (json!({"kind": "Once", "value": {}}), true),
        (json!({"kind": "Once", "value": {"interval": 1}}), false),
        (json!({"kind": "Daily", "value": {"interval": 2}}), true),
        (
            json!({"kind": "Daily", "value": {"interval": 1, "day": day}}),
            false,
        ),
        (json!({"kind": "Weekly", "value": {"interval": 1}}), true),
        (
            json!({"kind": "Weekly", "value": {"interval": 1, "month": 2}}),
            false,
        ),
        (
            json!({"kind": "Monthly", "value": {"interval": 1, "day": day}}),
            true,
        ),
        (
            json!({"kind": "Monthly", "value": {"interval": 1, "month": 2, "day": day}}),
            false,
        ),
        (
            json!({"kind": "Annual", "value": {"interval": 1, "month": 2, "day": day}}),
            true,
        ),
    ] {
        assert_eq!(decodes("recurrence", &recurrence), accepted, "{recurrence}");
    }
    let amount = case["operation"]["value"]["amounts"]["value"].clone();
    for (amounts, accepted) in [
        (json!({"kind": "Nominal", "value": amount}), true),
        (
            json!({"kind": "Range", "value": {"low": amount, "base": amount, "high": amount}}),
            true,
        ),
        (
            json!({"kind": "Range", "value": {"low": amount, "high": amount}}),
            false,
        ),
        (
            json!({"kind": "Nominal", "value": {"low": amount, "base": amount, "high": amount}}),
            false,
        ),
    ] {
        assert_eq!(decodes("amounts", &amounts), accepted, "{amounts}");
    }
    // A `Skip` holds no date or legs, and only a `Replace` holds either.
    let skip =
        json!({"ordinal": "1", "action": {"kind": "Skip", "value": {}}, "reason": "Synthetic"});
    let mut skipped = case.clone();
    skipped["operation"]["value"]["exceptions"] = json!([skip]);
    let body = decode::<CommandBodyV1>(&serde_json::to_vec(&skipped).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&body).unwrap(), skipped);
    let leg = case["operation"]["value"]["legs"][0].clone();
    let date = case["operation"]["value"]["due_date"].clone();
    let action = |action: Value| json!({"ordinal": "1", "action": action, "reason": "Synthetic"});
    let mut dated_skip = skip.clone();
    dated_skip["due_date"] = date.clone();
    let mut skip_with_legs = skip.clone();
    skip_with_legs["legs"] = json!([leg]);
    for (exception, accepted) in [
        (skip.clone(), true),
        (
            action(json!({"kind": "Replace", "value": {"due_date": date, "legs": []}})),
            true,
        ),
        (
            action(json!({"kind": "Replace", "value": {"due_date": null, "legs": [leg]}})),
            true,
        ),
        (
            action(json!({"kind": "Skip", "value": {"legs": [leg]}})),
            false,
        ),
        (
            action(json!({"kind": "Skip", "value": {"due_date": date}})),
            false,
        ),
        (dated_skip, false),
        (skip_with_legs, false),
        (action(json!({"kind": "Cancel", "value": {}})), false),
        (action(json!("Skip")), false),
    ] {
        assert_eq!(
            decodes("exceptions", &json!([exception])),
            accepted,
            "{exception}"
        );
    }
    // Settlement has no holiday calendar, and calendar data no holidays.
    let calendar = |rule: Value| json!({"kind": "HolidayCalendar", "value": rule});
    let holiday = calendar(json!({"id": leg["account_id"], "version": 1}));
    assert!(!decodes("settlement", &holiday));
    let mut with_holidays = case["operation"]["value"]["calendar_data"].clone();
    assert!(decodes("calendar_data", &with_holidays));
    with_holidays["holidays"] = json!([]);
    assert!(!decodes("calendar_data", &with_holidays));
    let schema = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/v1/contracts.json"),
    )
    .unwrap();
    assert!(!schema.contains("HolidayCalendar") && !schema.contains("\"holidays\""));
}

/// Every record kind has an ID of its own, and `id()` returns it.
fn record_ids() {
    use currents_types::{ids::RecordId, state::KINDS};
    let records: Vec<Value> = serde_json::from_str(&fixture("records.json")).unwrap();
    let mut kinds = vec![];
    for (n, mut record) in records.into_iter().enumerate() {
        let kind = record["kind"].as_str().unwrap().to_owned();
        let id = RecordId::new(uuid::Uuid::from_u128(1000 + n as u128)).unwrap();
        let held = &mut record["value"]["id"];
        assert!(!held.is_null(), "{kind} holds no ID");
        *held = json!(id);
        let decoded: AuthoritativeRecordV1 = decode(&serde_json::to_vec(&record).unwrap())
            .unwrap_or_else(|e| panic!("{kind} must decode: {e}"));
        assert_eq!(decoded.id(), id, "{kind}");
        kinds.push(kind);
    }
    assert_eq!(kinds, KINDS);
}

/// A domain decision records its schema version (technical design section
/// 3); no other contract shape states one.
fn schema_versions() {
    use currents_types::schema::Schema;
    let schema: Value = serde_json::from_str(
        &fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/v1/contracts.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let envelope = DecisionEnvelopeV1::schema();
    let mut stated = 0;
    let mut pending = vec![&schema];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(map) => {
                if let Some(Value::Object(properties)) = map.get("properties")
                    && properties.contains_key("schema_version")
                {
                    let fields: Vec<_> = properties.keys().collect();
                    assert!(*value == envelope, "{fields:?} states schema_version");
                    stated += 1;
                }
                pending.extend(map.values());
            }
            Value::Array(items) => pending.extend(items),
            _ => {}
        }
    }
    assert!(stated > 0);
}

/// A review is `Unreviewed`, `Reviewed`, `Flagged` or `Resolved`, the
/// states the technical design names, and a review disposition command
/// carries each one.
fn review_states() {
    use currents_types::{records::ReviewDisposition, schema::Schema};
    let states = ["Unreviewed", "Reviewed", "Flagged", "Resolved"];
    assert_eq!(
        ReviewDisposition::schema(),
        json!({"type": "string", "enum": states})
    );
    let cases: Vec<Value> = serde_json::from_str(&fixture("specified-commands.json")).unwrap();
    let review = cases
        .iter()
        .find(|case| case["operation"]["kind"] == "SetReviewDisposition")
        .unwrap();
    for state in states {
        let mut case = review.clone();
        case["operation"]["value"]["disposition"] = json!(state);
        let body: CommandBodyV1 = decode(&serde_json::to_vec(&case).unwrap())
            .unwrap_or_else(|e| panic!("a {state} review must decode: {e}"));
        assert_eq!(serde_json::to_value(&body).unwrap(), case);
    }
}

fn history_preimage_budget() {
    use currents_protocol::{
        CanonicalLimits, canonical_bytes_with_limits, commit_digest_with_limits,
    };
    let dtos: Value = serde_json::from_str(&fixture("dtos.json")).unwrap();
    let mut commit: currents_types::results::DomainCommitV1 =
        decode(&serde_json::to_vec(&dtos["DomainCommitV1"]).unwrap()).unwrap();
    // Synthetic history larger than a transport message, not a production history policy.
    let records: Vec<AuthoritativeRecordV1> = decode(fixture("records.json").as_bytes()).unwrap();
    let mut record = records
        .into_iter()
        .find(|r| matches!(r, AuthoritativeRecordV1::Review(_)))
        .unwrap();
    if let AuthoritativeRecordV1::Review(ref mut review) = record {
        review.reason = "x".repeat(MAX_MESSAGE_BYTES);
    }
    commit.records.push(record);
    let wire = serde_json::to_vec(&commit).unwrap();
    assert!(wire.len() > MAX_MESSAGE_BYTES);
    refuses(
        decode::<currents_types::results::DomainCommitV1>(&wire),
        ErrorClass::InvalidReference,
    );
    refuses(canonical_bytes(&commit), ErrorClass::InvalidReference);
    refuses(
        currents_protocol::commit_digest(&commit),
        ErrorClass::InvalidReference,
    );
    let limits = CanonicalLimits {
        max_bytes: wire.len(),
        max_collection_items: 20000,
    };
    let bytes = canonical_bytes_with_limits(&commit, limits).unwrap();
    assert_eq!(bytes.len(), wire.len());
    let digest = commit_digest_with_limits(&commit, limits).unwrap();
    commit.digest = currents_types::ids::Digest([9; 32]);
    assert_eq!(digest, commit_digest_with_limits(&commit, limits).unwrap());
    let too_small = CanonicalLimits {
        max_bytes: wire.len() - 1,
        ..limits
    };
    refuses(
        canonical_bytes_with_limits(&commit, too_small),
        ErrorClass::InvalidReference,
    );
    refuses(
        commit_digest_with_limits(&commit, too_small),
        ErrorClass::InvalidReference,
    );
    let many = vec![0u8; currents_protocol::MAX_COLLECTION_ITEMS + 1];
    refuses(canonical_bytes(&many), ErrorClass::InvalidReference);
    assert!(canonical_bytes_with_limits(&many, limits).is_ok());
    refuses(
        canonical_bytes_with_limits(
            &many,
            CanonicalLimits {
                max_collection_items: many.len() - 1,
                ..limits
            },
        ),
        ErrorClass::InvalidReference,
    );
    let operations: Vec<CommandBodyV1> = decode(fixture("operations.json").as_bytes()).unwrap();
    let mut body = operations
        .into_iter()
        .find(|b| {
            matches!(
                b.operation,
                currents_protocol::OperationV1::AdoptInterpretation(_)
            )
        })
        .unwrap();
    if let currents_protocol::OperationV1::AdoptInterpretation(ref mut adoption) = body.operation {
        adoption.interpretation.reason = "x".repeat(MAX_MESSAGE_BYTES);
    }
    refuses(
        currents_protocol::command_digest(&body),
        ErrorClass::InvalidReference,
    );
}

fn error_contracts() {
    use currents_types::errors::{EngineError, ErrorClass, ErrorDetailV1, SafeNextAction};
    use currents_types::schema::Schema;
    let vectors: Value = serde_json::from_str(&fixture("errors.json")).unwrap();
    let schema: Value = serde_json::from_str(
        &fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../schemas/v1/contracts.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let expected = json!({
        "type":"object", "additionalProperties":false,
        "required":["class","affected_scope","field","next_action","detail"],
        "properties":{
            "class":{"type":"string","enum":vectors["classes"]},
            "affected_scope":{"type":"array","maxItems":16384,"items":{"type":"string","format":"uuid","not":{"const":"00000000-0000-0000-0000-000000000000"}}},
            "field":{"anyOf":[{"type":"string","pattern":"^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*$","maxLength":128},{"type":"null"}]},
            "next_action":{"type":"string","enum":vectors["next_actions"]},
            "detail":Option::<ErrorDetailV1>::schema()
        }
    });
    assert_eq!(
        schema["$defs"]["EngineError"], expected,
        "public EngineError schema must exist and match the stable safe error contract"
    );
    assert_eq!(EngineError::schema(), expected);
    assert_eq!(
        SafeNextAction::schema(),
        expected["properties"]["next_action"]
    );
    for value in vectors["classes"].as_array().unwrap() {
        let class: ErrorClass = decode(&serde_json::to_vec(value).unwrap()).unwrap();
        assert_eq!(serde_json::to_value(class).unwrap(), *value);
    }
    for value in vectors["next_actions"].as_array().unwrap() {
        let action: SafeNextAction = decode(&serde_json::to_vec(value).unwrap()).unwrap();
        assert_eq!(serde_json::to_value(action).unwrap(), *value);
    }
    for value in vectors["errors"].as_array().unwrap() {
        let error: EngineError = decode(&serde_json::to_vec(value).unwrap()).unwrap();
        assert_eq!(serde_json::to_value(&error).unwrap(), *value);
        assert_eq!(
            decode::<EngineError>(&canonical_bytes(&error).unwrap()).unwrap(),
            error
        );
        for field in ["class", "affected_scope", "field", "next_action", "detail"] {
            let mut missing = value.clone();
            missing.as_object_mut().unwrap().remove(field);
            refuses(
                decode::<EngineError>(&serde_json::to_vec(&missing).unwrap()),
                ErrorClass::InvalidReference,
            );
        }
        // A field path names fields; it cannot carry caller text.
        for text in [
            "SYNTHETIC-PRIVATE-CANARY",
            "a..b",
            "a b",
            "",
            "a".repeat(129).as_str(),
        ] {
            let mut free_text = value.clone();
            free_text["field"] = json!(text);
            refuses(
                decode::<EngineError>(&serde_json::to_vec(&free_text).unwrap()),
                ErrorClass::InvalidReference,
            );
        }
        for field in ["sql", "path", "capability", "diagnostic"] {
            let mut unsafe_field = value.clone();
            unsafe_field[field] = json!("SYNTHETIC-PRIVATE-CANARY");
            refuses(
                decode::<EngineError>(&serde_json::to_vec(&unsafe_field).unwrap()),
                ErrorClass::InvalidReference,
            );
        }
        for field in ["class", "next_action"] {
            let mut unknown = value.clone();
            unknown[field] = json!("future_unknown_semantics");
            refuses(
                decode::<EngineError>(&serde_json::to_vec(&unknown).unwrap()),
                ErrorClass::InvalidReference,
            );
        }
    }
}

fn canonical_boundary_limits() {
    use currents_protocol::{
        CanonicalLimits, MAX_COLLECTION_ITEMS, MAX_DEPTH, canonical_bytes_with_limits,
    };
    // Structural depth counts containers, not delimiter characters inside strings.
    for depth in [MAX_DEPTH, MAX_DEPTH + 1] {
        for (open, close) in [("[", "]"), ("{\"child\":", "}")] {
            let wire = format!("{}0{}", open.repeat(depth), close.repeat(depth));
            let value: Value = serde_json::from_str(&wire).unwrap();
            assert_eq!(decode::<Value>(wire.as_bytes()).is_ok(), depth == MAX_DEPTH);
            assert_eq!(canonical_bytes(&value).is_ok(), depth == MAX_DEPTH);
        }
    }
    assert!(decode::<Value>(br#"{"text":"[[[{{{\"\\"}"#).is_ok());
    for count in [MAX_COLLECTION_ITEMS, MAX_COLLECTION_ITEMS + 1] {
        let array = json!(vec![0; count]);
        let map = Value::Object((0..count).map(|i| (i.to_string(), json!(0))).collect());
        for value in [array, map] {
            let wire = serde_json::to_vec(&value).unwrap();
            assert!(wire.len() < MAX_MESSAGE_BYTES);
            assert_eq!(
                decode::<Value>(&wire).is_ok(),
                count == MAX_COLLECTION_ITEMS
            );
            assert_eq!(
                canonical_bytes(&value).is_ok(),
                count == MAX_COLLECTION_ITEMS
            );
        }
    }
    for limit in [0, 2] {
        let limits = CanonicalLimits {
            max_bytes: MAX_MESSAGE_BYTES,
            max_collection_items: limit,
        };
        for count in [limit, limit + 1] {
            let array = json!(vec![0; count]);
            let map = Value::Object((0..count).map(|i| (i.to_string(), json!(0))).collect());
            for value in [array, map] {
                assert_eq!(
                    canonical_bytes_with_limits(&value, limits).is_ok(),
                    count == limit
                );
            }
        }
    }
    refuses(
        decode::<Value>(br#"{"duplicate":0,"duplicate":1}"#),
        ErrorClass::InvalidReference,
    );
}

/// No identifier names the nil UUID: construction and decoding refuse it.
fn nil_identifiers() {
    use currents_types::ids::{Id, RecordId, TradeId};
    let nil = uuid::Uuid::nil();
    assert!(RecordId::new(nil).is_none());
    assert!(<TradeId as Id>::new(nil).is_none());
    assert!(
        serde_json::from_value::<RecordId>(json!(nil))
            .unwrap_err()
            .to_string()
            .contains("nil identifier")
    );
    refuses(
        decode::<TradeId>(&serde_json::to_vec(&json!(nil)).unwrap()),
        ErrorClass::InvalidReference,
    );
    let named = uuid::Uuid::from_u128(1);
    let id: TradeId = serde_json::from_value(json!(named)).unwrap();
    assert_eq!(id.uuid(), named);
    assert_eq!(serde_json::to_value(id).unwrap(), json!(named));
}
