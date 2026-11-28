//! CUR-024 dated manual observations of assets and liabilities, using the
//! synthetic house and family loan in `fixtures/positions/loans-manual`, and a
//! synthetic loan whose lender reports posted, statement, payoff and
//! accrued-interest balances.
use currents_domain::{
    ReplayEngine, catalog::CatalogEngine, investments::InvestmentEngine, manual::ManualEngine,
    policy::PolicyEngine, position::PositionEngine, recognition::RecognitionEngine,
    reconciliation::ReconciliationEngine,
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

// Loan M owes a lender that reports through connection S1. Each report is one
// balance of M as of 2026-11-30, and M's journal opens at 9,450.00 owed at the
// end of 2026-11-01.

/// Lender connection S1.
const S1: u32 = 801;
/// Loan M, a USD liability owned 1/1 with the S1 alias "M-1".
const M: u32 = 4400;
/// S1's reports for M.
const POSTED: u32 = 6000;
const STATEMENT: u32 = 6010;
const PAYOFF: u32 = 6020;
const ACCRUED: u32 = 6030;
const LOAN_DAY: &str = "2026-11-30";

/// S1's posted, statement, payoff and accrued-interest balances for M.
const LENDER_REPORTS: [(u32, &str, BalanceKindV1); 4] = [
    (POSTED, "9300.00", BalanceKindV1::Posted),
    (STATEMENT, "9550.00", BalanceKindV1::Statement),
    (PAYOFF, "9412.50", BalanceKindV1::Payoff),
    (ACCRUED, "112.50", BalanceKindV1::AccruedInterest),
];

fn lender() -> SourceIdentityV1 {
    SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: id(S1),
        device_id: None,
    }
}

/// S1's report `n` of M's balance of `kind`: observation `n`, its version-2
/// product `n + 1`, its balance facet `n + 2` and its receipt `n + 3`.
fn lender_report(n: u32, value: &str, kind: BalanceKindV1) -> Vec<AuthoritativeRecordV1> {
    let facet = id(n + 2);
    let as_of = date(LOAN_DAY);
    let receipt = serde_json::from_value(json!({
        "id": id(n + 3),
        "source": lender(),
        "adapter_version": "synthetic/1",
        "parser_version": "1",
        "requested_coverage": [],
        "reported_coverage": [],
        "received_time": "2026-12-01T00:00:00Z",
        "result": "Complete",
        "cursor": {"state": "Absent"},
        "truncated": false,
        "complete": true,
        "contents": []
    }))
    .unwrap();
    vec![
        AuthoritativeRecordV1::ImportReceipt(receipt),
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(n),
            source: lender(),
            original_ids: vec!["M-1".into()],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: as_of.clone(),
            semantic_kind: ObservationKind::Balance,
            prior_version: None,
            tombstone_of: None,
            content_digest: Digest([0; 32]),
        }),
        AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(n + 1),
            schema_version: 2,
            product: ParseProductV1 {
                source_version_id: id(n),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![MovementFacetV1 {
                    lineage_key: facet,
                    kind: ObservationKind::Balance,
                    amount: SourceValue::Known(usd(value)),
                    relationships: vec![],
                    temporal: as_of,
                }],
            },
            balance_kinds: vec![BalanceFacetKindV1 { facet, kind }],
        }),
    ]
}

/// Commit `records` with no accounting effect. Each receipt records this
/// commit, as replay does.
fn publish(state: &mut DomainState, records: Vec<AuthoritativeRecordV1>) {
    let plan = DecisionPlan {
        records,
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "synthetic".into(),
        }),
    };
    apply(state, &plan);
    for record in &plan.records {
        if let AuthoritativeRecordV1::ImportReceipt(receipt) = record {
            state
                .receipt_commits
                .entry(receipt.id)
                .or_insert(state.through);
        }
    }
}

/// Loan M, opened at 9,450.00 owed at the end of 2026-11-01, then S1's
/// `reports`. The opening's balance evidence binds no alias, so it is never
/// an assertion of M.
fn loan_world(reports: &[(u32, &str, BalanceKindV1)]) -> DomainState {
    let mut state = monetary_state();
    let mut request = catalog();
    request.revision_id = id(M + 2);
    request.catalog.component_id = component(M);
    request.catalog.account_id = account(M);
    request.ownership.account_id = account(M);
    request.catalog.account_class = AccountClass::Liability;
    request.catalog.normal_sign = NormalSign::Credit;
    request.catalog.display_name = "Synthetic loan M".into();
    request.catalog.aliases = vec![SourceAliasV1 {
        source: lender(),
        original_id: "M-1".into(),
    }];
    let plan = CatalogEngine::set_complete(&state, &request).unwrap();
    apply(&mut state, &plan);
    state.accounting.as_mut().unwrap().accounts.insert(
        account(M),
        NativeAccountMappingV1 {
            account_id: account(M),
            unit_id: UnitId(id(1).0),
            account_class: AccountClass::Liability,
            path: format!("fixture/{}", account(M).0),
        },
    );

    let balance = evidence(&mut state, 5000, 9450, None);
    let Some(AuthoritativeRecordV1::ObservationVersion(observation)) =
        state.records.get_mut(&id(5000))
    else {
        panic!("opening observation")
    };
    observation.semantic_kind = ObservationKind::Balance;
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records.get_mut(&id(5001))
    else {
        panic!("opening product")
    };
    product.product.facets[0].kind = ObservationKind::Balance;
    // The amount owed credits M, balanced against opening equity.
    let mut opening = posted(balance.clone(), 5100, 50);
    for item in &mut opening.legs {
        item.leg.account_id = account(M);
        item.leg.movement = amount(-9450);
    }
    let terms = opening.financial.as_mut().unwrap();
    terms.postings[0].account_id = account(M);
    terms.postings[0].amount = amount(-9450);
    terms.postings[1].amount = amount(9450);
    terms.opening = Some(OpeningBasisV1 {
        segment_id: id(5200),
        component_id: component(M),
        amount: balance.amount,
        cutoff: date("2026-11-01"),
        evidence: balance,
        included_activity: vec![],
    });
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    apply(&mut state, &plan);

    for (n, value, kind) in reports {
        publish(&mut state, lender_report(*n, value, *kind));
    }
    state
}

/// A read of `state` through 2026-11-30.
fn loan_basis(state: &DomainState) -> ReadBasis {
    let mut read = basis(state);
    read.effective_scope =
        serde_json::from_value(json!({"start": null, "end": LOAN_DAY, "basis": "Effective"}))
            .unwrap();
    read
}

fn loan_position(state: &DomainState) -> PositionResponseV1 {
    let scope = AccountScope {
        accounts: vec![],
        components: vec![component(M)],
    };
    PositionEngine::query(state, &loan_basis(state), &scope).unwrap()
}

/// An assertion's observation, kind, amount and as-of value.
type Listed = (RecordId, BalanceKindV1, Amount, TemporalValue);

fn listed(response: &PositionResponseV1) -> Vec<Listed> {
    response
        .assertions
        .iter()
        .map(|a| (a.id, a.kind, a.amount, a.as_of.clone()))
        .collect()
}

/// What S1's `reports` list, in observation order.
fn reported(reports: &[(u32, &str, BalanceKindV1)]) -> Vec<Listed> {
    reports
        .iter()
        .map(|(n, value, kind)| (id(*n), *kind, usd(value), date(LOAN_DAY)))
        .collect()
}

#[test]
fn cur_024_loan_balance_kinds_kept_apart() {
    let state = loan_world(&LENDER_REPORTS);
    let response = loan_position(&state);
    // Every balance is listed with its kind; only the posted one is selected.
    assert_eq!(listed(&response), reported(&LENDER_REPORTS));
    assert_eq!(response.selected_basis, vec![id(POSTED)]);
    assert_eq!(response.missing_inputs, vec!["incompatible_balance_kind"]);
    // Only the posted balance is compared with the journal's 9,450.00 owed.
    let [discrepancy] = response.discrepancies.as_slice() else {
        panic!("one discrepancy")
    };
    assert_eq!(discrepancy.evidence_dependencies, vec![id(POSTED)]);
    // M counts 9,300.00 owed, normalized.
    assert_eq!(response.aggregate, AggregateV1::Exact(amount(-9300)));

    // Without the posted balance nothing is selected from S1, and M's
    // anchored balance of 9,450.00 owed decides its amount.
    let state = loan_world(&LENDER_REPORTS[1..]);
    let response = loan_position(&state);
    assert_eq!(listed(&response), reported(&LENDER_REPORTS[1..]));
    assert!(response.selected_basis.is_empty());
    assert_eq!(response.missing_inputs, vec!["incompatible_balance_kind"]);
    assert!(response.discrepancies.is_empty());
    let [anchored] = response.anchored_balance.as_slice() else {
        panic!("one anchored balance")
    };
    assert_eq!(anchored.amount, SourceValue::Known(amount(-9450)));
    assert_eq!(response.aggregate, AggregateV1::Exact(amount(-9450)));
}

#[test]
fn cur_024_loan_payoff_not_reconciled() {
    let state = loan_world(&LENDER_REPORTS);
    let claim = |n: u32| {
        let request = ReconciliationRequestV1 {
            kind: ReconciliationKindV1::Balance,
            scope: AccountScope {
                accounts: vec![account(M)],
                components: vec![],
            },
            cutoffs: loan_basis(&state).effective_scope,
            evidence: vec![id(n)],
            exclusions: vec![],
            basis: loan_basis(&state),
        };
        ReconciliationEngine::evaluate(&state, &request).unwrap()
    };
    // A claim on the payoff balance, or on the accrued interest, compares
    // nothing.
    for n in [PAYOFF, ACCRUED] {
        let claim = claim(n);
        assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
        assert_eq!(claim.reasons, vec![ClaimReasonV1::IncompatibleBalanceKinds]);
        assert!(claim.differences.is_empty());
        assert!(claim.matched_allocations.is_empty());
    }
    // The posted balance compares: S1 reports 150.00 less owed than the
    // journal.
    let posted = claim(POSTED);
    assert_eq!(posted.reasons, vec![ClaimReasonV1::UnexplainedResidual]);
    assert_eq!(posted.differences, vec![amount(-150)]);
}
