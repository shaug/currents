//! CUR-024 dated manual observations of assets and liabilities, and loan
//! payments whose split is known, using the synthetic house, family loan and
//! mortgage in `fixtures/positions/loans-manual`.
use currents_domain::{
    ReplayEngine,
    catalog::CatalogEngine,
    correction::CorrectionEngine,
    investments::InvestmentEngine,
    loans::LoanEngine,
    manual::ManualEngine,
    policy::PolicyEngine,
    position::PositionEngine,
    recognition::RecognitionEngine,
    segments::{ReemissionV1, SegmentEngine, SegmentReplacementV1},
};
use currents_types::*;
use serde_json::{Value, json};
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/investments.rs"]
#[allow(dead_code)]
mod investments;

/// Policy family P.
const P: u32 = 700;
/// A declared EUR unit.
const EUR: u32 = 731;
/// House H and family loan L, from the fixture.
const H: u32 = 810;
const L: u32 = 820;
/// An income account, a closed asset and a quantity account in a security
/// unit, none of which takes an observation.
const INCOME: u32 = 830;
const CLOSED: u32 = 840;
const SHARES: u32 = 850;
/// Security S, whose unit is `S + 1`.
const S: u32 = 6000;
/// A financial leg.
const LEG: u32 = 870;
/// Source evidence: an observation version and its parse product.
const SOURCE: u32 = 880;

fn manual() -> Value {
    serde_json::from_str(include_str!(
        "../../../fixtures/positions/loans-manual/manual.json"
    ))
    .unwrap()
}

/// The fixture's account number for component `name`.
fn named(name: &str) -> u32 {
    match name {
        "H" => H,
        "L" => L,
        _ => panic!("unknown component {name}"),
    }
}

fn component(n: u32) -> RecordId {
    id(n + 1)
}

fn account(n: u32) -> AccountId {
    AccountId(id(n).0)
}

/// A decimal amount such as "400000.00" in `unit`.
fn decimal(text: &str, unit: u32) -> Amount {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let coefficient = format!("{whole}{fraction}").parse().unwrap();
    Amount::new(
        coefficient,
        u8::try_from(fraction.len()).unwrap(),
        UnitId(id(unit).0),
    )
    .unwrap()
}

fn usd(text: &str) -> Amount {
    decimal(text, 1)
}

fn share(numerator: u64, denominator: u64) -> SourceValue<OwnershipShareV1> {
    SourceValue::Known(OwnershipShareV1 {
        numerator: CommitSeq(numerator),
        denominator: CommitSeq(denominator),
    })
}

fn fixture_share(value: &Value) -> SourceValue<OwnershipShareV1> {
    match value.as_array() {
        Some(pair) => share(pair[0].as_u64().unwrap(), pair[1].as_u64().unwrap()),
        None => {
            assert_eq!(value, "Unknown");
            SourceValue::Unknown
        }
    }
}

fn instant(text: &str) -> TemporalValue {
    serde_json::from_value(json!({
        "kind": "Instant",
        "utc": text,
        "original_offset": null,
        "original_zone": null,
        "precision": "Second",
        "original_text": text
    }))
    .unwrap()
}

/// The fixture observation `name`, recorded with ID `n`.
fn observation(n: u32, name: &str) -> RecordManualPositionV1 {
    let fixture = manual();
    let o = fixture["observations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["name"] == name)
        .unwrap();
    RecordManualPositionV1 {
        schema_version: 1,
        id: id(n),
        prior_observation: None,
        component: component(named(o["component"].as_str().unwrap())),
        amount: usd(o["amount"].as_str().unwrap()),
        as_of: date(o["as_of"].as_str().unwrap()),
        method: o["method"].as_str().unwrap().into(),
        evidence: vec![],
        ownership_share: fixture_share(&o["share"]),
    }
}

fn house(n: u32) -> RecordManualPositionV1 {
    observation(n, "house_appraisal")
}

fn loan(n: u32) -> RecordManualPositionV1 {
    observation(n, "family_loan_owed")
}

/// The fixture's catalog request for component `name`.
fn declared(spec: &Value) -> CatalogRequestV1 {
    let n = named(spec["name"].as_str().unwrap());
    let mut request = investments::account(n, UnitId(id(1).0), AccountOriginV1::External);
    if spec["class"] == "Liability" {
        request.catalog.account_class = AccountClass::Liability;
        request.catalog.normal_sign = NormalSign::Credit;
    }
    request.catalog.display_name = spec["display_name"].as_str().unwrap().into();
    let SourceValue::Known(catalog_share) = fixture_share(&spec["share"]) else {
        panic!("catalog share")
    };
    request.ownership.numerator = catalog_share.numerator;
    request.ownership.denominator = catalog_share.denominator;
    request
}

fn policy() -> AuthoritativeRecordV1 {
    let mut policy = serde_json::from_str::<Vec<AuthoritativeRecordV1>>(include_str!(
        "../../../fixtures/contracts/v1/records.json"
    ))
    .unwrap()
    .into_iter()
    .find_map(|r| match r {
        AuthoritativeRecordV1::DatasetPolicy(p) => Some(p),
        _ => None,
    })
    .unwrap();
    policy.id = id(P);
    policy.opening_policy = id(P);
    policy.withholding_policy = id(P);
    AuthoritativeRecordV1::DatasetPolicy(policy)
}

/// The committed commit after `state` that holds `records`.
fn commit(state: &DomainState, records: Vec<AuthoritativeRecordV1>) -> DomainCommitV1 {
    let seq = CommitSeq(state.through.0 + 1);
    let command_id = CommandId(id(9000 + u32::try_from(seq.0).unwrap()).0);
    let digest = Digest([77; 32]);
    DomainCommitV1 {
        seq,
        previous_digest: state.domain_digest,
        records,
        decisions: vec![],
        native_head_after: NativeHead {
            semantics_version: 1,
            checkpoint: Digest([0; 32]),
        },
        digest: Digest([u8::try_from(seq.0).unwrap(); 32]),
        command_result: CommandResultV1 {
            command_id,
            digest,
            state: CommandState::Committed,
            commit: Some(seq),
            effects: EffectsV1 {
                records: vec![],
                accounts: vec![],
                amounts: vec![],
                invalidations: vec![],
            },
            health: vec![],
        },
    }
}

/// Replay `records` after `state`. The accounting index follows the head,
/// as a committed result with no accounting effect leaves it.
fn replay(state: &mut DomainState, records: Vec<AuthoritativeRecordV1>) {
    let next = commit(state, records);
    ReplayEngine::apply(state, &next).unwrap();
    if let Some(index) = &mut state.accounting {
        index.prefix.through = state.through;
        index.prefix.domain_digest = state.domain_digest;
    }
}

/// Replay refuses `records` after `state` and keeps the prior head.
fn refused(state: &DomainState, records: Vec<AuthoritativeRecordV1>) {
    let mut copy = state.clone();
    assert!(
        ReplayEngine::apply(&mut copy, &commit(state, records.clone())).is_err(),
        "admitted {records:?}"
    );
    assert_eq!(copy.through, state.through);
    assert_eq!(copy.domain_digest, state.domain_digest);
    assert_eq!(copy.records, state.records);
}

/// `observe` refuses `request` with no plan, and `state` keeps its head.
fn refuses(state: &DomainState, request: &RecordManualPositionV1) {
    let before = (state.through, state.domain_digest, state.records.clone());
    assert!(
        ManualEngine::observe(state, request).is_err(),
        "accepted {request:?}"
    );
    assert_eq!(
        (state.through, state.domain_digest, state.records.clone()),
        before
    );
}

/// The one observation `plan` records.
fn recorded(plan: &DecisionPlan) -> ManualObservationV1 {
    let [AuthoritativeRecordV1::ManualObservation(o)] = plan.records.as_slice() else {
        panic!("one manual observation")
    };
    o.clone()
}

/// Observe `request` and replay its plan.
fn observe(state: &mut DomainState, request: &RecordManualPositionV1) -> ManualObservationV1 {
    let plan = ManualEngine::observe(state, request).unwrap();
    let o = recorded(&plan);
    replay(state, plan.records);
    o
}

/// Policy family P, a EUR unit, and H and L from the fixture, each replayed.
fn world() -> DomainState {
    let mut state = state();
    state.accounting = Some(AccountingIndexV1::empty(NativeHead {
        semantics_version: 1,
        checkpoint: Digest([0; 32]),
    }));
    replay(
        &mut state,
        vec![
            policy(),
            AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
                id: id(730),
                version: 1,
                units: vec![UnitDefinition {
                    id: UnitId(id(EUR).0),
                    exponent: 2,
                    native_code: "EUR".into(),
                    kind: UnitKind::Currency,
                }],
            }),
        ],
    );
    for spec in manual()["components"].as_array().unwrap() {
        let plan = CatalogEngine::set_complete(&state, &declared(spec)).unwrap();
        replay(&mut state, plan.records);
    }
    state
}

/// The world with an income account, a closed asset, a quantity account in
/// security S's unit, a financial leg and source evidence.
fn wider_world() -> DomainState {
    let mut state = world();
    let plan = InvestmentEngine::declare_security(
        &state,
        &investments::declaration(S, "SCA", "SYN-0001", 4),
    )
    .unwrap();
    replay(&mut state, plan.records);
    let mut closed = investments::account(CLOSED, UnitId(id(1).0), AccountOriginV1::External);
    closed.catalog.lifecycle = Lifecycle::Closed;
    for request in [
        investments::account(
            INCOME,
            UnitId(id(1).0),
            investments::control(ControlRoleV1::IncomeFlow),
        ),
        closed,
        investments::account(SHARES, UnitId(id(S + 1).0), AccountOriginV1::External),
    ] {
        let plan = CatalogEngine::set_complete(&state, &request).unwrap();
        replay(&mut state, plan.records);
    }
    evidence(&mut state, SOURCE, 1, None);
    state.records.insert(
        id(LEG),
        AuthoritativeRecordV1::FinancialLeg(FinancialLegV1 {
            id: LegId(id(LEG).0),
            event_id: id(LEG + 1),
            account_id: account(H),
            movement: usd("1.00"),
            allocations: vec![],
            effective: date("2026-06-30"),
            posting: date("2026-06-30"),
            relationships: vec![],
            unresolved_residual: SourceValue::Unknown,
            interpretation: SourceValue::Unknown,
        }),
    );
    state
}

fn basis(state: &DomainState) -> ReadBasis {
    serde_json::from_value(json!({
        "dataset_id": id(100),
        "through_commit": state.through,
        "effective_scope": {"start": null, "end": "2026-11-28", "basis": "Effective"},
        "evaluation_instant": "2026-11-28T12:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

/// A perimeter revision of family P from 2026-01-01 that lists `entries`.
fn perimeter(state: &DomainState, entries: Vec<OwnershipV1>) -> SetDatasetPolicyV1 {
    SetDatasetPolicyV1 {
        policy_id: id(P),
        prior_version: None,
        effective_scope: serde_json::from_value(
            json!({"start": "2026-01-01", "end": null, "basis": "Effective"}),
        )
        .unwrap(),
        ownership_perimeter: Some(PolicyChangeV1 {
            value: SourceValue::Known(entries),
            basis: basis(state),
        }),
        source_priority: None,
        freshness_thresholds: None,
        timezone: None,
        reporting_currency: None,
    }
}

fn entry(n: u32, numerator: u64, denominator: u64) -> OwnershipV1 {
    OwnershipV1 {
        account_id: account(n),
        numerator: CommitSeq(numerator),
        denominator: CommitSeq(denominator),
    }
}

#[test]
fn cur_024_manual_observation_recorded() {
    let mut state = world();
    let request = house(900);
    assert_eq!(request.amount, usd("400000.00"));
    assert_eq!(request.as_of, date("2026-06-30"));
    assert_eq!(request.method, "synthetic appraisal");
    assert_eq!(request.ownership_share, share(1, 2));
    let plan = ManualEngine::observe(&state, &request).unwrap();
    let o = recorded(&plan);
    assert_eq!(
        o,
        ManualObservationV1 {
            id: id(900),
            schema_version: 1,
            prior_observation: None,
            component: component(H),
            amount: usd("400000.00"),
            as_of: date("2026-06-30"),
            method: "synthetic appraisal".into(),
            evidence: vec![],
            ownership_share: share(1, 2),
        }
    );
    assert!(plan.invalidations.is_empty());
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));

    // A record that differs from the one `observe` derives at the prior head
    // in amount, date, method or share is refused.
    let mutated = |edit: &dyn Fn(&mut ManualObservationV1)| {
        let mut changed = o.clone();
        edit(&mut changed);
        vec![AuthoritativeRecordV1::ManualObservation(changed)]
    };
    refused(&state, mutated(&|o| o.amount = decimal("400000.00", EUR)));
    refused(&state, mutated(&|o| o.amount = usd("400000.001")));
    refused(
        &state,
        mutated(&|o| o.as_of = instant("2026-06-30T00:00:00Z")),
    );
    refused(&state, mutated(&|o| o.method = " ".into()));
    refused(&state, mutated(&|o| o.ownership_share = share(1, 1)));
    replay(&mut state, plan.records);
    assert_eq!(
        state.records.get(&id(900)),
        Some(&AuthoritativeRecordV1::ManualObservation(o))
    );

    // The loan's amount is the positive amount owed, and its share is unknown.
    let request = loan(901);
    assert_eq!(request.amount, usd("4000.00"));
    assert_eq!(request.ownership_share, SourceValue::Unknown);
    let o = observe(&mut state, &request);
    assert_eq!(o.component, component(L));
    assert_eq!(o.amount, usd("4000.00"));
    assert_eq!(o.ownership_share, SourceValue::Unknown);
}

#[test]
fn cur_024_manual_observation_refusals() {
    let state = wider_world();
    let valid = house(900);
    ManualEngine::observe(&state, &valid).unwrap();
    let mutated = |edit: &dyn Fn(&mut RecordManualPositionV1)| {
        let mut r = valid.clone();
        edit(&mut r);
        r
    };
    // Each other component has catalog share 1, so only its kind refuses it.
    let on = |n: u32, amount: Amount| {
        mutated(&|r| {
            r.component = component(n);
            r.amount = amount;
            r.ownership_share = share(1, 1);
        })
    };
    for bad in [
        // A component that is not declared, an income component, a closed
        // component and a component in a security unit.
        mutated(&|r| r.component = id(999)),
        on(INCOME, usd("1.00")),
        on(CLOSED, usd("1.00")),
        on(SHARES, decimal("1", S + 1)),
        // A EUR amount on H, and a scale beyond USD's exponent.
        mutated(&|r| r.amount = decimal("400000.00", EUR)),
        mutated(&|r| r.amount = usd("400000.001")),
        // An instant as-of, and a blank method.
        mutated(&|r| r.as_of = instant("2026-06-30T00:00:00Z")),
        mutated(&|r| r.method = " \t".into()),
        // Evidence that names a leg, and a repeated evidence ID.
        mutated(&|r| r.evidence = vec![id(LEG)]),
        mutated(&|r| r.evidence = vec![id(SOURCE), id(SOURCE)]),
        // Shares 0/0, 3/2, and 1/1 while H's catalog share is 1/2.
        mutated(&|r| r.ownership_share = share(0, 0)),
        mutated(&|r| r.ownership_share = share(3, 2)),
        mutated(&|r| r.ownership_share = share(1, 1)),
        // A reused ID, and a schema version other than 1.
        mutated(&|r| r.id = component(H)),
        mutated(&|r| r.id = id(SOURCE)),
        mutated(&|r| r.schema_version = 2),
    ] {
        refuses(&state, &bad);
    }
    // Source evidence is accepted.
    ManualEngine::observe(&state, &mutated(&|r| r.evidence = vec![id(SOURCE)])).unwrap();

    // A perimeter revision that governs 2026-06-30 and leaves H's account
    // out refuses any known share on H. An unknown share is still accepted.
    let mut perimeter_state = state.clone();
    let plan = PolicyEngine::set(&state, &perimeter(&state, vec![entry(L, 1, 1)])).unwrap();
    replay(&mut perimeter_state, plan.records);
    refuses(&perimeter_state, &valid);
    refuses(
        &perimeter_state,
        &mutated(&|r| r.ownership_share = share(1, 1)),
    );
    ManualEngine::observe(
        &perimeter_state,
        &mutated(&|r| r.ownership_share = SourceValue::Unknown),
    )
    .unwrap();

    // An unknown perimeter accepts any valid known share.
    let mut unknown = state.clone();
    let mut request = perimeter(&state, vec![]);
    request.ownership_perimeter = Some(PolicyChangeV1 {
        value: SourceValue::Unknown,
        basis: basis(&state),
    });
    let plan = PolicyEngine::set(&state, &request).unwrap();
    replay(&mut unknown, plan.records);
    ManualEngine::observe(&unknown, &mutated(&|r| r.ownership_share = share(1, 1))).unwrap();
    refuses(&unknown, &mutated(&|r| r.ownership_share = share(3, 2)));
    refuses(&unknown, &mutated(&|r| r.ownership_share = share(0, 0)));

    // A perimeter that lists H governs its share in place of the catalog's.
    let mut listed = state.clone();
    let plan = PolicyEngine::set(&state, &perimeter(&state, vec![entry(H, 1, 1)])).unwrap();
    replay(&mut listed, plan.records);
    refuses(&listed, &valid);
    ManualEngine::observe(&listed, &mutated(&|r| r.ownership_share = share(1, 1))).unwrap();

    // An ID that an earlier observation already uses.
    let mut observed = state.clone();
    observe(&mut observed, &valid);
    refuses(&observed, &valid);
    refuses(&observed, &mutated(&|r| r.as_of = date("2026-07-31")));
}

#[test]
fn cur_024_manual_revision_replaces_prior() {
    let mut state = world();
    let first = observe(&mut state, &house(900));
    let owed = observe(&mut state, &loan(901));
    let before_second = state.clone();

    let mut second = house(902);
    second.prior_observation = Some(first.id);
    second.amount = usd("410000.00");
    let plan = ManualEngine::observe(&state, &second).unwrap();
    assert_eq!(recorded(&plan).prior_observation, Some(first.id));
    let revised = recorded(&plan);
    replay(&mut state, plan.records);

    // A third observation that also names the first would fork the chain.
    let mut third = house(903);
    third.prior_observation = Some(first.id);
    refuses(&state, &third);
    refused(
        &state,
        ManualEngine::observe(&before_second, &third)
            .unwrap()
            .records,
    );
    // One that names an observation of L, and one that names no observation.
    third.prior_observation = Some(owed.id);
    refuses(&state, &third);
    third.prior_observation = Some(component(H));
    refuses(&state, &third);
    // The current observation of H takes a revision.
    third.prior_observation = Some(revised.id);
    observe(&mut state, &third);

    // Replay refuses a commit that holds two revisions of one prior.
    let mut other = house(904);
    other.prior_observation = Some(first.id);
    let both: Vec<_> = [second, other]
        .iter()
        .flat_map(|r| ManualEngine::observe(&before_second, r).unwrap().records)
        .collect();
    refused(&before_second, both);
}

#[test]
fn cur_024_manual_observation_changes_no_position() {
    let mut state = world();
    let scope = AccountScope {
        accounts: vec![],
        components: vec![component(H), component(L)],
    };
    let read = |state: &DomainState| {
        let basis = basis(state);
        let mut response = PositionEngine::query(state, &basis, &scope).unwrap();
        let mut explanations: Vec<_> = [H, L]
            .map(|n| PositionEngine::explain(state, &basis, component(n)).unwrap())
            .into();
        // Only the read basis names the commit.
        response.basis.through_commit = CommitSeq(0);
        for explanation in &mut explanations {
            explanation.basis.through_commit = CommitSeq(0);
        }
        (response, explanations)
    };
    let before = read(&state);
    let head = state.through;
    observe(&mut state, &house(900));
    observe(&mut state, &loan(901));
    assert_eq!(state.through.0, head.0 + 2);
    assert_eq!(read(&state), before);
}

/// Loan M, interest expense I, fee expense F and interest income G, from
/// `loan-payments.json`. Checking C is the recognition fixture's account 10,
/// and opening equity is its account 50.
const M: u32 = 1100;
const I: u32 = 1110;
const F: u32 = 1120;
const G: u32 = 1130;
const C: u32 = 10;
const OPENING_EQUITY: u32 = 50;
/// The recognition fixture's expense account, which no portion names.
const OTHER_EXPENSE: u32 = 30;
/// An external EUR account.
const EURO: u32 = 1140;
/// An external USD asset, and a closed external USD liability.
const SAVINGS: u32 = 1150;
const CLOSED_LOAN: u32 = 1160;
/// The payment's cash row on C and the lender's principal row on M.
const PAID: u32 = 1200;
const LENDER: u32 = 1210;
/// The first ID of a payment request.
const PAYMENT: u32 = 1300;

fn payments() -> Value {
    serde_json::from_str(include_str!(
        "../../../fixtures/positions/loans-manual/loan-payments.json"
    ))
    .unwrap()
}

/// The account number of the fixture's account `name`.
fn ledger(name: &Value) -> u32 {
    match name.as_str().unwrap() {
        "C" => C,
        "M" => M,
        "I" => I,
        "F" => F,
        "G" => G,
        other => panic!("unknown account {other}"),
    }
}

/// The account number of `id`.
fn ledger_of(id: AccountId) -> u32 {
    [C, M, I, F, G, OTHER_EXPENSE, OPENING_EQUITY, EURO, SAVINGS]
        .into_iter()
        .find(|&n| account(n) == id)
        .unwrap()
}

/// A fixture amount such as "-1000.00" in USD.
fn money(value: &Value) -> Amount {
    usd(value.as_str().unwrap())
}

/// `text` in USD, normalized as balances and positions report it.
fn normal(text: &str) -> Amount {
    usd(text).normalized().unwrap()
}

/// Source row `n` on `day`: an observation of `kind` and its parse product
/// `n + 1`, whose one facet `n + 2` reports `amount`.
fn row(
    state: &mut DomainState,
    n: u32,
    kind: ObservationKind,
    amount: Amount,
    day: &str,
) -> SourceFacetBindingV1 {
    let binding = SourceFacetBindingV1 {
        observation: id(n),
        parse_product: id(n + 1),
        facet: id(n + 2),
        amount,
    };
    state.records.insert(
        id(n),
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(n),
            source: SourceIdentityV1 {
                source: "synthetic".into(),
                connection_id: id(102),
                device_id: None,
            },
            original_ids: vec![format!("row:{n}")],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: date(day),
            semantic_kind: kind,
            prior_version: None,
            tombstone_of: None,
            content_digest: Digest([0; 32]),
        }),
    );
    state.records.insert(
        id(n + 1),
        AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(n + 1),
            schema_version: 1,
            product: ParseProductV1 {
                source_version_id: id(n),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![MovementFacetV1 {
                    lineage_key: binding.facet,
                    kind,
                    amount: SourceValue::Known(amount),
                    relationships: vec![],
                    temporal: date(day),
                }],
            },
            balance_kinds: vec![],
        }),
    );
    binding
}

/// The binding of row `n` as `state` holds it.
fn bound(state: &DomainState, n: u32) -> SourceFacetBindingV1 {
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) = state.records.get(&id(n + 1))
    else {
        panic!("row {n}")
    };
    let SourceValue::Known(amount) = product.product.facets[0].amount else {
        panic!("a known amount")
    };
    SourceFacetBindingV1 {
        observation: id(n),
        parse_product: id(n + 1),
        facet: id(n + 2),
        amount,
    }
}

/// The recognition fixture's monetary state with M, I, F and G from the
/// fixture, a EUR unit and the external EUR account.
fn loan_world() -> DomainState {
    let mut state = monetary_state();
    let euros = UnitDefinition {
        id: UnitId(id(EUR).0),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    };
    state.records.insert(
        id(730),
        AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(730),
            version: 1,
            units: vec![euros.clone()],
        }),
    );
    let index = state.accounting.as_mut().unwrap();
    index.units.insert(euros.id, euros);
    let mut requests = Vec::new();
    for spec in payments()["accounts"].as_array().unwrap() {
        let n = ledger(&spec["name"]);
        let origin = match spec["kind"].as_str().unwrap() {
            "Liability" => AccountOriginV1::External,
            "ExpenseFlow" => investments::control(ControlRoleV1::ExpenseFlow),
            "IncomeFlow" => investments::control(ControlRoleV1::IncomeFlow),
            other => panic!("unknown kind {other}"),
        };
        let mut request = investments::account(n, UnitId(id(1).0), origin);
        if spec["kind"] == "Liability" {
            request.catalog.account_class = AccountClass::Liability;
            request.catalog.normal_sign = NormalSign::Credit;
        }
        request.catalog.display_name = spec["display_name"].as_str().unwrap().into();
        requests.push(request);
    }
    requests.push(investments::account(
        EURO,
        UnitId(id(EUR).0),
        AccountOriginV1::External,
    ));
    requests.push(investments::account(
        SAVINGS,
        UnitId(id(1).0),
        AccountOriginV1::External,
    ));
    let mut closed = investments::account(CLOSED_LOAN, UnitId(id(1).0), AccountOriginV1::External);
    closed.catalog.account_class = AccountClass::Liability;
    closed.catalog.normal_sign = NormalSign::Credit;
    closed.catalog.lifecycle = Lifecycle::Closed;
    requests.push(closed);
    for request in requests {
        let plan = CatalogEngine::set_complete(&state, &request).unwrap();
        investments::commit_metadata(&mut state, &plan);
    }
    // Frozen entries name each account by its native path.
    for mapping in state.accounting.as_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.0.simple());
    }
    state
}

/// The fixture's opening of `name` from balance row `n`, as adoption
/// `n + 10` with segment `n + 20`. A liability's balance is the positive
/// amount owed, so its leg and posting credit the account.
fn loan_opening(state: &mut DomainState, name: &str, n: u32) -> ActivityRequestV1 {
    let fixture = payments();
    let spec = fixture["openings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["account"] == name)
        .unwrap();
    let target = ledger(&spec["account"]);
    let cutoff = spec["cutoff"].as_str().unwrap();
    let balance = row(
        state,
        n,
        ObservationKind::Balance,
        money(&spec["balance"]),
        cutoff,
    );
    let journal = if target == M {
        balance.amount.checked_neg().unwrap()
    } else {
        balance.amount
    };
    let mut request = posted(balance.clone(), n + 10, OPENING_EQUITY);
    for item in &mut request.legs {
        item.leg.account_id = account(target);
        item.leg.movement = journal;
        item.leg.effective = date(cutoff);
        item.leg.posting = date(cutoff);
    }
    let terms = request.financial.as_mut().unwrap();
    terms.postings[0].account_id = account(target);
    terms.postings[0].amount = journal;
    terms.postings[1].amount = journal.checked_neg().unwrap();
    for posting in &mut terms.postings {
        posting.effective = date(cutoff);
        posting.posting = date(cutoff);
    }
    terms.bookkeeping_date = date(cutoff);
    terms.opening = Some(OpeningBasisV1 {
        segment_id: id(n + 20),
        component_id: component(target),
        amount: balance.amount,
        cutoff: date(cutoff),
        evidence: balance,
        included_activity: vec![],
    });
    request
}

/// `plan` frozen, committed and replayed after `state`.
fn admitted(state: &DomainState, plan: &DecisionPlan) -> DomainState {
    investments::admit(state, &investments::planned(state, plan)).unwrap()
}

/// Place the fixture payment's cash row on C.
fn cash_row(state: &mut DomainState) {
    let fixture = payments();
    let spec = &fixture["payment"];
    row(
        state,
        PAID,
        ObservationKind::Movement,
        money(&spec["movement"]),
        spec["date"].as_str().unwrap(),
    );
}

/// The loan world with M and C opened, the payment's cash row and the
/// lender's principal row.
fn opened() -> DomainState {
    let mut state = loan_world();
    for (name, n) in [("M", 1000), ("C", 1050)] {
        let opening = loan_opening(&mut state, name, n);
        let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
        state = admitted(&state, &plan);
    }
    cash_row(&mut state);
    let fixture = payments();
    let spec = &fixture["payment"];
    row(
        &mut state,
        LENDER,
        ObservationKind::Movement,
        money(&spec["lender_principal_movement"]),
        spec["date"].as_str().unwrap(),
    );
    state
}

/// The fixture payment as request `n`, paid from row `cash` on account
/// `from`. Its IDs start at `n`: the payment, its event, the cash leg, the
/// principal leg, the recognition, its lineage, then its postings: the cash
/// account, M, then each other portion's account. The principal leg binds
/// the lender's row when `lender` names it.
fn loan_payment(
    state: &DomainState,
    n: u32,
    cash: u32,
    from: u32,
    lender: Option<u32>,
) -> RecordLoanPaymentV1 {
    let fixture = payments();
    let spec = &fixture["payment"];
    let day = date(spec["date"].as_str().unwrap());
    let cash = bound(state, cash);
    let lender = lender.map(|n| bound(state, n));
    let mut adopted = interpretation();
    adopted.evidence = std::iter::once(&cash)
        .chain(&lender)
        .map(|b| b.observation)
        .collect();
    let leg =
        |k: u32, on: u32, movement: Amount, sources: Vec<SourceFacetBindingV1>| AdoptedLegV1 {
            leg: FinancialLegV1 {
                id: LegId(id(n + k).0),
                event_id: id(n + 1),
                account_id: account(on),
                movement,
                allocations: sources
                    .iter()
                    .map(|s| EvidenceAllocationV1 {
                        observation: s.observation,
                        facet: s.facet,
                        amount: s.amount,
                    })
                    .collect(),
                effective: day.clone(),
                posting: day.clone(),
                relationships: vec![],
                unresolved_residual: SourceValue::Absent,
                interpretation: SourceValue::Known(adopted.clone()),
            },
            sources,
        };
    let portions: Vec<LoanPortionV1> = spec["portions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| LoanPortionV1 {
            class: serde_json::from_value(p["class"].clone()).unwrap(),
            account: account(ledger(&p["account"])),
            amount: SourceValue::Known(money(&p["amount"])),
        })
        .collect();
    let mut postings = vec![(from, cash.amount)];
    for portion in &portions {
        let SourceValue::Known(amount) = portion.amount else {
            panic!("a known portion")
        };
        postings.push((ledger_of(portion.account), amount));
    }
    let cash_leg = leg(2, from, cash.amount, vec![cash.clone()]);
    let principal_leg = leg(3, M, postings[1].1, lender.into_iter().collect());
    let postings = postings
        .into_iter()
        .enumerate()
        .map(|(k, (on, amount))| PostingV1 {
            id: id(n + 6 + u32::try_from(k).unwrap()),
            account_id: account(on),
            amount,
            effective: day.clone(),
            posting: day.clone(),
        })
        .collect();
    RecordLoanPaymentV1 {
        schema_version: 1,
        id: id(n),
        loan: component(M),
        event: FinancialEventV1 {
            id: id(n + 1),
            legs: vec![cash_leg.leg.id, principal_leg.leg.id],
            relationships: vec![],
            interpretation: SourceValue::Known(adopted.clone()),
        },
        cash: cash_leg,
        principal_leg: Some(principal_leg),
        portions,
        terms: RecognitionTermsV1 {
            recognition_id: RecognitionId(id(n + 4).0),
            lineage: id(n + 5),
            postings,
            bookkeeping_date: day.clone(),
            date_policy: PolicyReferenceV1 {
                id: id(103),
                version: 1,
            },
            unresolved_account: None,
            opening: None,
        },
        interpretation: adopted,
        governing_policy: PolicyReferenceV1 {
            id: id(104),
            version: 1,
        },
    }
}

/// The fixture payment from C, with no lender row.
fn fixture_payment(state: &DomainState) -> RecordLoanPaymentV1 {
    loan_payment(state, PAYMENT, PAID, C, None)
}

/// The lender's interest charge on M as ordinary activity against I, from
/// movement row `n`, as adoption `n + 10`.
fn interest_charge(state: &mut DomainState, n: u32) -> ActivityRequestV1 {
    let fixture = payments();
    let spec = &fixture["interest_charge"];
    let day = spec["date"].as_str().unwrap();
    let binding = row(
        state,
        n,
        ObservationKind::Movement,
        money(&spec["movement"]),
        day,
    );
    let mut request = posted(binding, n + 10, ledger(&spec["expense"]));
    for item in &mut request.legs {
        item.leg.account_id = account(ledger(&spec["account"]));
        item.leg.effective = date(day);
        item.leg.posting = date(day);
    }
    let terms = request.financial.as_mut().unwrap();
    terms.postings[0].account_id = account(ledger(&spec["account"]));
    for posting in &mut terms.postings {
        posting.effective = date(day);
        posting.posting = date(day);
    }
    terms.bookkeeping_date = date(day);
    request
}

/// The position of the fixture accounts `names` on the fixture's requested
/// date.
fn loan_position(state: &DomainState, names: &[&str]) -> PositionResponseV1 {
    let scope = AccountScope {
        accounts: vec![],
        components: names
            .iter()
            .map(|name| component(ledger(&json!(name))))
            .collect(),
    };
    let mut read = basis(state);
    let TemporalValue::Date { civil, .. } = date(payments()["requested"].as_str().unwrap()) else {
        panic!("a civil requested date")
    };
    read.effective_scope.end = Some(civil);
    PositionEngine::query(state, &read, &scope).unwrap()
}

/// The anchored balance of the fixture account `name`, in journal sign.
fn anchored(state: &DomainState, name: &str) -> Amount {
    let response = loan_position(state, &[name]);
    let [balance] = response.anchored_balance.as_slice() else {
        panic!("one anchored balance for {name}")
    };
    let SourceValue::Known(amount) = balance.amount else {
        panic!("a known anchored balance for {name}")
    };
    amount
}

/// The native balances of I, F and G that are not zero.
fn expenses(state: &DomainState) -> Vec<(u32, Amount)> {
    let balances = investments::balances(state);
    [I, F, G]
        .into_iter()
        .filter_map(|n| balances.get(&account(n)).map(|amount| (n, *amount)))
        .filter(|(_, amount)| amount.coefficient != 0)
        .collect()
}

/// The one loan payment record `plan` holds.
fn payment_record(plan: &DecisionPlan) -> LoanPaymentRecordV1 {
    let records: Vec<_> = plan
        .records
        .iter()
        .filter_map(|r| match r {
            AuthoritativeRecordV1::LoanPayment(p) => Some(p.clone()),
            _ => None,
        })
        .collect();
    let [record] = records.as_slice() else {
        panic!("one loan payment record")
    };
    record.clone()
}

/// Each posting of `plan`'s activity recognition as an account number and
/// its normalized amount.
fn posted_by(plan: &DecisionPlan) -> Vec<(u32, Amount)> {
    let AccountingIntent::Recognition(recognition) = &plan.accounting else {
        panic!("a recognition")
    };
    recognition
        .postings
        .iter()
        .map(|p| (ledger_of(p.account_id), p.amount.normalized().unwrap()))
        .collect()
}

#[test]
fn cur_024_1_known_payment_decomposed() {
    let state = opened();
    let request = fixture_payment(&state);
    let plan = LoanEngine::recognize(&state, &request).unwrap();
    assert_eq!(
        posted_by(&plan),
        vec![
            (C, normal("-1000.00")),
            (M, normal("700.00")),
            (I, normal("250.00")),
            (F, normal("50.00")),
        ]
    );
    let AccountingIntent::Recognition(recognition) = &plan.accounting else {
        panic!("a recognition")
    };
    assert_eq!(recognition.kind, RecognitionKind::Activity);
    assert!(plan.invalidations.is_empty());

    // The plan holds the event, the cash and principal legs, the record and
    // the recognition.
    let kinds: Vec<_> = plan
        .records
        .iter()
        .map(|r| serde_json::to_value(r).unwrap()["kind"].clone())
        .collect();
    assert_eq!(
        kinds,
        [
            "FinancialEvent",
            "FinancialLeg",
            "FinancialLeg",
            "LoanPayment",
            "Recognition"
        ]
    );
    let record = payment_record(&plan);
    assert_eq!(record.loan, component(M));
    assert_eq!(record.recognition, request.terms.recognition_id);
    assert_eq!(record.cash.source, bound(&state, PAID));
    // With no lender row, the owner's adoption is the principal's authority.
    let principal = record.principal_leg.as_ref().unwrap();
    assert_eq!(principal.leg_id, LegId(id(PAYMENT + 3).0));
    assert_eq!(principal.source, None);
    let classes: Vec<_> = record
        .portions
        .iter()
        .map(|p| (p.class, ledger_of(p.account), p.amount.clone()))
        .collect();
    assert_eq!(
        classes,
        vec![
            (
                LoanPortionClassV1::Principal,
                M,
                SourceValue::Known(usd("700.00"))
            ),
            (
                LoanPortionClassV1::Interest,
                I,
                SourceValue::Known(usd("250.00"))
            ),
            (LoanPortionClassV1::Fee, F, SourceValue::Known(usd("50.00"))),
        ]
    );

    // After replay, M owes 9,300.00 and C holds 11,000.00. I and F hold the
    // interest and the fee, and no income account moves.
    let state = admitted(&state, &plan);
    assert_eq!(anchored(&state, "M"), normal("-9300.00"));
    assert_eq!(anchored(&state, "C"), normal("11000.00"));
    assert_eq!(
        expenses(&state),
        vec![(I, normal("250.00")), (F, normal("50.00"))]
    );
}

#[test]
fn cur_024_loan_payment_refusals() {
    let state = opened();
    let valid = fixture_payment(&state);
    LoanEngine::recognize(&state, &valid).unwrap();
    let refuses = |state: &DomainState, request: &RecordLoanPaymentV1| {
        let before = (state.through, state.domain_digest, state.records.clone());
        assert!(
            LoanEngine::recognize(state, request).is_err(),
            "accepted {request:?}"
        );
        assert_eq!(
            (state.through, state.domain_digest, state.records.clone()),
            before
        );
    };
    let mutated = |edit: &dyn Fn(&mut RecordLoanPaymentV1)| {
        let mut r = valid.clone();
        edit(&mut r);
        r
    };
    // Names account `n` as the loan, with the principal on it.
    let as_loan = |r: &mut RecordLoanPaymentV1, n: u32| {
        r.loan = component(n);
        r.portions[0].account = account(n);
        r.principal_leg.as_mut().unwrap().leg.account_id = account(n);
        r.terms.postings[1].account_id = account(n);
    };
    // Pays nothing on the principal: interest takes its 700.00, and neither
    // a principal leg nor a loan posting remains.
    let unpaid = |r: &mut RecordLoanPaymentV1| {
        r.portions[0].amount = SourceValue::Known(usd("0.00"));
        r.portions[1].amount = SourceValue::Known(usd("950.00"));
        r.terms.postings[2].amount = usd("950.00");
        r.terms.postings.remove(1);
        r.principal_leg = None;
        r.event.legs.pop();
    };
    // A payment with no principal is accepted.
    LoanEngine::recognize(&state, &mutated(&|r| unpaid(r))).unwrap();
    // Sets portion `k` and its posting `k + 1` to `amount`.
    let portion = |r: &mut RecordLoanPaymentV1, k: usize, amount: &str| {
        r.portions[k].amount = SourceValue::Known(usd(amount));
        r.terms.postings[k + 1].amount = usd(amount);
    };
    for bad in [
        // Portions of 700.00, 250.00 and 40.00 leave 10.00 of the payment
        // unexplained. A negative fee offsets a larger principal.
        mutated(&|r| portion(r, 2, "40.00")),
        mutated(&|r| {
            portion(r, 0, "800.00");
            portion(r, 2, "-50.00");
            r.principal_leg.as_mut().unwrap().leg.movement = usd("800.00");
        }),
        // Interest sent to income account G, and to checking C.
        mutated(&|r| {
            r.portions[1].account = account(G);
            r.terms.postings[2].account_id = account(G);
        }),
        mutated(&|r| r.portions[1].account = account(C)),
        // A fee posted to an expense account the portions do not name.
        mutated(&|r| r.terms.postings[3].account_id = account(OTHER_EXPENSE)),
        // A posting the portions do not ask for.
        mutated(&|r| {
            r.terms.postings[3].amount = usd("40.00");
            r.terms.postings.push(PostingV1 {
                id: id(PAYMENT + 10),
                account_id: account(OTHER_EXPENSE),
                amount: usd("10.00"),
                effective: date("2026-11-15"),
                posting: date("2026-11-15"),
            });
        }),
        // An asset, and an expense account, as the loan. The principal
        // moves the named account.
        mutated(&|r| as_loan(r, SAVINGS)),
        mutated(&|r| as_loan(r, I)),
        // The portions out of order, a fee in the interest's place, and a
        // principal on another account.
        mutated(&|r| r.portions.swap(1, 2)),
        mutated(&|r| r.portions[1].class = LoanPortionClassV1::Fee),
        mutated(&|r| r.portions[0].account = account(C)),
        // A principal dated 2026-10-31, at M's opening cutoff.
        mutated(&|r| {
            let leg = &mut r.principal_leg.as_mut().unwrap().leg;
            leg.effective = date("2026-10-31");
            leg.posting = date("2026-10-31");
            r.terms.postings[1].effective = date("2026-10-31");
            r.terms.postings[1].posting = date("2026-10-31");
        }),
        // An unknown interest.
        mutated(&|r| r.portions[1].amount = SourceValue::Unknown),
        // Interest and a fee beyond USD's exponent that still sum to the
        // payment.
        mutated(&|r| {
            portion(r, 1, "250.001");
            portion(r, 2, "49.999");
        }),
        // The same interest and fee on one expense account, posted as one
        // 300.00 that fits the exponent.
        mutated(&|r| {
            portion(r, 1, "250.001");
            r.portions[2].amount = SourceValue::Known(usd("49.999"));
            r.portions[2].account = account(I);
            r.terms.postings[2].amount = usd("300.00");
            r.terms.postings.pop();
        }),
        // A principal with no leg, and a leg for a zero principal.
        mutated(&|r| {
            r.principal_leg = None;
            r.event.legs.pop();
        }),
        mutated(&|r| {
            unpaid(r);
            r.principal_leg = valid.principal_leg.clone();
            r.event.legs = valid.event.legs.clone();
        }),
        // A closed liability, with no principal posted to it.
        mutated(&|r| {
            unpaid(r);
            r.loan = component(CLOSED_LOAN);
            r.portions[0].account = account(CLOSED_LOAN);
        }),
        // A reused ID, and a schema version other than 1.
        mutated(&|r| r.id = component(M)),
        mutated(&|r| r.schema_version = 2),
    ] {
        refuses(&state, &bad);
    }

    // A cash leg on M itself, on internal account I, in EUR, and one that
    // is not an outflow.
    let mut rows = state.clone();
    for (n, on, value) in [
        (1220, M, usd("-1000.00")),
        (1230, I, usd("-1000.00")),
        (1240, EURO, decimal("-1000.00", EUR)),
        (1250, C, usd("1000.00")),
    ] {
        row(&mut rows, n, ObservationKind::Movement, value, "2026-11-15");
        refuses(&rows, &loan_payment(&rows, PAYMENT, n, on, None));
    }

    // A cash row that an ordinary adoption already binds.
    let mut adoption = posted(bound(&state, PAID), 1400, OTHER_EXPENSE);
    for item in &mut adoption.legs {
        item.leg.effective = date("2026-11-15");
        item.leg.posting = date("2026-11-15");
    }
    let terms = adoption.financial.as_mut().unwrap();
    terms.bookkeeping_date = date("2026-11-15");
    for posting in &mut terms.postings {
        posting.effective = date("2026-11-15");
        posting.posting = date("2026-11-15");
    }
    let adopted = admitted(
        &state,
        &RecognitionEngine::adopt(&state, &adoption).unwrap(),
    );
    refuses(&adopted, &fixture_payment(&adopted));
}

#[test]
fn cur_024_4_loan_liability_sign() {
    let mut state = loan_world();
    // The opening credits M by 10,000.00 against opening equity.
    let opening = loan_opening(&mut state, "M", 1000);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    assert_eq!(
        posted_by(&plan),
        vec![
            (M, normal("-10000.00")),
            (OPENING_EQUITY, normal("10000.00"))
        ]
    );
    state = admitted(&state, &plan);
    let opening = loan_opening(&mut state, "C", 1050);
    state = admitted(&state, &RecognitionEngine::adopt(&state, &opening).unwrap());
    assert_eq!(anchored(&state, "M"), normal("-10000.00"));
    assert!(expenses(&state).is_empty());

    // The payment leaves 9,300.00 owed.
    cash_row(&mut state);
    let plan = LoanEngine::recognize(&state, &fixture_payment(&state)).unwrap();
    state = admitted(&state, &plan);
    assert_eq!(anchored(&state, "M"), normal("-9300.00"));
    assert_eq!(
        expenses(&state),
        vec![(I, normal("250.00")), (F, normal("50.00"))]
    );

    // The lender's 40.00 interest charge, adopted as ordinary activity,
    // raises it to 9,340.00 owed.
    let charge = interest_charge(&mut state, 1500);
    let plan = RecognitionEngine::adopt(&state, &charge).unwrap();
    assert_eq!(
        posted_by(&plan),
        vec![(M, normal("-40.00")), (I, normal("40.00"))]
    );
    state = admitted(&state, &plan);
    assert_eq!(anchored(&state, "M"), normal("-9340.00"));

    // C holds 11,000.00 and M owes 9,340.00, so together they are exactly
    // 1,660.00. No income account has moved.
    let response = loan_position(&state, &["C", "M"]);
    let AggregateV1::Exact(total) = response.aggregate else {
        panic!("an exact aggregate, not {:?}", response.aggregate)
    };
    assert_eq!(total.normalized().unwrap(), normal("1660.00"));
    assert_eq!(
        expenses(&state),
        vec![(I, normal("290.00")), (F, normal("50.00"))]
    );
}

#[test]
fn cur_024_loan_payment_replay() {
    let state = opened();
    // The principal leg binds the lender's row.
    let request = loan_payment(&state, PAYMENT, PAID, C, Some(LENDER));
    let plan = LoanEngine::recognize(&state, &request).unwrap();
    assert_eq!(
        payment_record(&plan).principal_leg.unwrap().source,
        Some(bound(&state, LENDER))
    );
    let batch = investments::planned(&state, &plan).batch;

    // A record that changes a portion's class or amount is refused.
    let changed = |edit: &dyn Fn(&mut LoanPaymentRecordV1)| {
        let records = plan
            .records
            .iter()
            .map(|r| match r {
                AuthoritativeRecordV1::LoanPayment(p) => {
                    let mut p = p.clone();
                    edit(&mut p);
                    AuthoritativeRecordV1::LoanPayment(p)
                }
                other => other.clone(),
            })
            .collect();
        investments::candidate(&state, records, batch.clone())
    };
    let edits: [&dyn Fn(&mut LoanPaymentRecordV1); 3] = [
        // Interest and fee trade classes.
        &|p| {
            p.portions[1].class = LoanPortionClassV1::Fee;
            p.portions[2].class = LoanPortionClassV1::Interest;
        },
        // The principal reads as a fee.
        &|p| p.portions[0].class = LoanPortionClassV1::Fee,
        // 10.00 of interest moves to the fee.
        &|p| {
            p.portions[1].amount = SourceValue::Known(usd("260.00"));
            p.portions[2].amount = SourceValue::Known(usd("40.00"));
        },
    ];
    for edit in edits {
        investments::rejected(&state, &changed(edit));
    }

    // A frozen batch without the fee posting is refused, even when the
    // interest posting takes the fee so the entry still balances.
    let mut feeless = batch.clone();
    let FrozenNativeOperationV1::Entry(entry) = &mut feeless.operations[0] else {
        panic!("an entry")
    };
    let native = |account_id: AccountId| {
        let posting = entry
            .postings
            .iter()
            .find(|p| p.original.account_id == account(ledger_of(account_id)))
            .unwrap();
        (
            posting.original.amount,
            posting.native_coefficient.parse::<i128>().unwrap(),
        )
    };
    let (fee, fee_native) = native(account(F));
    entry
        .postings
        .retain(|p| p.original.account_id != account(F));
    let interest = entry
        .postings
        .iter_mut()
        .find(|p| p.original.account_id == account(I))
        .unwrap();
    interest.original.amount = interest.original.amount.checked_add(&fee).unwrap();
    let total = interest.native_coefficient.parse::<i128>().unwrap() + fee_native;
    interest.native_coefficient = total.to_string();
    let c = investments::candidate(&state, plan.records.clone(), investments::rebound(feeless));
    investments::rejected(&state, &c);

    // The commit as planned replays.
    let paid =
        investments::admit(&state, &investments::candidate(&state, plan.records, batch)).unwrap();
    assert_eq!(anchored(&paid, "M"), normal("-9300.00"));

    // A correction of the payment's recognition is refused, and so is a
    // segment replacement of M whose closure includes it.
    let original = request.terms.recognition_id;
    let Some(AuthoritativeRecordV1::Recognition(recognition)) =
        paid.records.get(&RecordId(original.0))
    else {
        panic!("the payment's recognition")
    };
    let mut again = recognition.clone();
    again.id = RecognitionId(id(1700).0);
    for (k, posting) in again.postings.iter_mut().enumerate() {
        posting.id = id(1701 + u32::try_from(k).unwrap());
    }
    let correction = CorrectionV1 {
        active_recognition: original,
        replacement: vec![again.clone()],
        remapping: vec![],
        reason: "Synthetic identity correction".into(),
    };
    let policy = PolicyReferenceV1 {
        id: id(104),
        version: 1,
    };
    let head = (paid.through, paid.domain_digest);
    // Each refusal says no rule exists yet, rather than that the request is
    // malformed.
    let unsupported = |error: EngineError| assert_eq!(error.class, ErrorClass::UnsupportedVersion);
    unsupported(CorrectionEngine::correct(&paid, &correction).unwrap_err());
    unsupported(CorrectionEngine::correct_durable(&paid, id(1750), &correction).unwrap_err());
    unsupported(
        CorrectionEngine::reinterpret(&paid, id(1750), &correction, &policy, None).unwrap_err(),
    );

    // The replacement opens M a day earlier from a balance of 10,000.00.
    let mut earlier = paid.clone();
    let mut opening = loan_opening(&mut earlier, "M", 1800);
    let cutoff = date("2026-10-30");
    for item in &mut opening.legs {
        item.leg.effective = cutoff.clone();
        item.leg.posting = cutoff.clone();
    }
    let terms = opening.financial.as_mut().unwrap();
    for posting in &mut terms.postings {
        posting.effective = cutoff.clone();
        posting.posting = cutoff.clone();
    }
    terms.bookkeeping_date = cutoff.clone();
    terms.opening.as_mut().unwrap().cutoff = cutoff;
    let replacement = SegmentReplacementV1 {
        prior_segment: id(1020),
        opening,
        backfill: vec![],
        approved_accounts: vec![account(M)],
        transfers: vec![],
        reemissions: vec![ReemissionV1 {
            id: id(1760),
            original,
            replacement: again,
        }],
    };
    match SegmentEngine::replace(&earlier, &replacement) {
        Err(error) => unsupported(error),
        Ok(preview) => panic!("a segment replacement was not refused: {preview:?}"),
    }
    assert_eq!((paid.through, paid.domain_digest), head);
}
