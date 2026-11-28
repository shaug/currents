//! CUR-024 dated manual observations of assets and liabilities, using the
//! synthetic house, family loan and checking account in
//! `fixtures/positions/loans-manual`, and a synthetic loan whose lender
//! reports posted, statement, payoff and accrued-interest balances.
use currents_domain::{
    ReplayEngine, catalog::CatalogEngine, investments::InvestmentEngine, manual::ManualEngine,
    policy::PolicyEngine, position::PositionEngine, recognition::RecognitionEngine,
    reconciliation::ReconciliationEngine,
};
use currents_types::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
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
/// Checking account C: the shared synthetic checking account.
const C: u32 = 10;
/// Source connections S1 and S2, which C's aliases name. S1 is also loan
/// M's lender.
const S1: u32 = 801;
const S2: u32 = 802;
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

/// The fixture's position selection data.
fn selection() -> Value {
    manual()["selection"].clone()
}

/// The fixture's account number for component `name`.
fn named(name: &str) -> u32 {
    match name {
        "H" => H,
        "L" => L,
        "C" => C,
        "J" => J,
        "B" => B,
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
    listed_observation(&manual()["observations"], n, name)
}

/// The fixture's selection observation `name`, recorded with ID `n`.
fn selected(n: u32, name: &str) -> RecordManualPositionV1 {
    listed_observation(&selection()["observations"], n, name)
}

/// The observation `name` in the fixture list `list`, recorded with ID `n`.
fn listed_observation(list: &Value, n: u32, name: &str) -> RecordManualPositionV1 {
    let o = list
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

/// The fixture's catalog request for component `spec`, at the fixture
/// share `share`.
fn declared(spec: &Value, share: &Value) -> CatalogRequestV1 {
    let n = named(spec["name"].as_str().unwrap());
    let mut request = investments::account(n, UnitId(id(1).0), AccountOriginV1::External);
    if spec["class"] == "Liability" {
        request.catalog.account_class = AccountClass::Liability;
        request.catalog.normal_sign = NormalSign::Credit;
    }
    request.catalog.display_name = spec["display_name"].as_str().unwrap().into();
    let SourceValue::Known(catalog_share) = fixture_share(share) else {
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

/// A state and the records of every commit replayed to reach it.
struct Log {
    state: DomainState,
    commits: Vec<Vec<AuthoritativeRecordV1>>,
}

impl Log {
    /// The empty state each log starts from.
    fn genesis() -> DomainState {
        let mut state = state();
        state.accounting = Some(AccountingIndexV1::empty(NativeHead {
            semantics_version: 1,
            checkpoint: Digest([0; 32]),
        }));
        state
    }

    /// Replay `records` as the next commit and keep them.
    fn push(&mut self, records: Vec<AuthoritativeRecordV1>) {
        replay(&mut self.state, records.clone());
        self.commits.push(records);
    }

    /// A state replayed again from genesis through every kept commit.
    fn replayed(&self) -> DomainState {
        let mut state = Self::genesis();
        for records in &self.commits {
            replay(&mut state, records.clone());
        }
        state
    }

    /// Policy family P, a EUR unit, and H and L from the fixture, each
    /// replayed. Each component has the fixture's catalog share, or `share`
    /// when one is given.
    fn world(share: Option<&Value>) -> Self {
        let mut log = Self {
            state: Self::genesis(),
            commits: Vec::new(),
        };
        log.push(vec![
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
        ]);
        for spec in manual()["components"].as_array().unwrap() {
            let request = declared(spec, share.unwrap_or(&spec["share"]));
            let plan = CatalogEngine::set_complete(&log.state, &request).unwrap();
            log.push(plan.records);
        }
        log
    }
}

/// Policy family P, a EUR unit, and H and L from the fixture, each replayed.
fn world() -> DomainState {
    Log::world(None).state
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

/// A threshold revision of family P from 2026-01-01 that sets one freshness
/// threshold of `seconds` for `source`.
fn threshold(state: &DomainState, source: RecordId, seconds: u64) -> SetDatasetPolicyV1 {
    let mut request = perimeter(state, vec![]);
    request.ownership_perimeter = None;
    request.freshness_thresholds = Some(PolicyChangeV1 {
        value: SourceValue::Known(vec![FreshnessThresholdV1 {
            source,
            seconds: CommitSeq(seconds),
        }]),
        basis: basis(state),
    });
    request
}

/// A scope of the components with account numbers `accounts`.
fn scope(accounts: &[u32]) -> AccountScope {
    AccountScope {
        accounts: vec![],
        components: accounts.iter().map(|n| component(*n)).collect(),
    }
}

/// The position of `accounts` on the requested date.
fn position(state: &DomainState, accounts: &[u32]) -> PositionResponseV1 {
    PositionEngine::query(state, &basis(state), &scope(accounts)).unwrap()
}

/// How the position query lists the observation `request` records.
fn listing(request: &RecordManualPositionV1) -> ManualAssertionV1 {
    ManualAssertionV1 {
        id: request.id,
        component: request.component,
        amount: request.amount,
        as_of: request.as_of.clone(),
        method: request.method.clone(),
        ownership_share: request.ownership_share.clone(),
    }
}

fn codes(response: &PositionResponseV1) -> Vec<&str> {
    response.missing_inputs.iter().map(String::as_str).collect()
}

/// The reasons an aggregate names for what it leaves out.
fn obstructions(aggregate: &AggregateV1) -> Vec<String> {
    match aggregate {
        AggregateV1::Indeterminate { obstructions, .. }
        | AggregateV1::KnownSubtotal { obstructions, .. } => obstructions.clone(),
        AggregateV1::Exact(_) | AggregateV1::Range { .. } => vec![],
    }
}

fn exact(text: &str) -> AggregateV1 {
    AggregateV1::Exact(usd(text).normalized().unwrap())
}

fn source(connection: u32) -> SourceIdentityV1 {
    SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: id(connection),
        device_id: None,
    }
}

/// A posted balance of `value` USD on C from `connection` as of `day`:
/// observation `n`, its product `n + 1`, its facet `n + 2` and its receipt
/// `n + 3`. C's alias for the connection binds it.
fn report(n: u32, connection: u32, value: &str, day: &str) -> Vec<AuthoritativeRecordV1> {
    let facet = id(n + 2);
    vec![
        AuthoritativeRecordV1::ImportReceipt(
            serde_json::from_value(json!({
                "id": id(n + 3),
                "source": source(connection),
                "adapter_version": "synthetic/1",
                "parser_version": "1",
                "requested_coverage": [],
                "reported_coverage": [],
                "received_time": "2026-11-27T00:00:00Z",
                "result": "Complete",
                "cursor": {"state": "Absent"},
                "truncated": false,
                "complete": true,
                "contents": []
            }))
            .unwrap(),
        ),
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(n),
            source: source(connection),
            original_ids: vec![format!("C-{connection}")],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: date(day),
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
                    temporal: date(day),
                }],
            },
            balance_kinds: vec![BalanceFacetKindV1 {
                facet,
                kind: BalanceKindV1::Posted,
            }],
        }),
    ]
}

/// Plan the observation `request` records, check that it posts nothing, and
/// commit it.
fn record(state: &mut DomainState, request: &RecordManualPositionV1) {
    let plan = ManualEngine::observe(state, request).unwrap();
    recorded(&plan);
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    apply(state, &plan);
}

/// Adopt C's opening from the fixture as its anchor.
fn anchor_checking(state: &mut DomainState) {
    let checking = &selection()["checking"];
    let opening = usd(checking["anchor"].as_str().unwrap());
    open(
        state,
        C,
        opening,
        checking["cutoff"].as_str().unwrap(),
        (250, 700, 707),
    );
}

/// Adopt `opening` as the anchor of account `n` at the end of `cutoff`: a
/// balance observation as of the cutoff, posted against opening equity.
/// `ids` names the observation, the adoption and the segment.
fn open(state: &mut DomainState, n: u32, opening: Amount, cutoff: &str, ids: (u32, u32, u32)) {
    let (observed, adopted, segment) = ids;
    let mut balance = evidence(state, observed, 0, None);
    balance.amount = opening;
    let Some(AuthoritativeRecordV1::ObservationVersion(observation)) =
        state.records.get_mut(&id(observed))
    else {
        panic!("balance observation")
    };
    observation.semantic_kind = ObservationKind::Balance;
    observation.temporal = date(cutoff);
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records.get_mut(&id(observed + 1))
    else {
        panic!("balance product")
    };
    let facet = &mut product.product.facets[0];
    facet.kind = ObservationKind::Balance;
    facet.amount = SourceValue::Known(opening);
    facet.temporal = date(cutoff);
    let mut request = posted(balance.clone(), adopted, 50);
    for item in &mut request.legs {
        item.leg.account_id = account(n);
        item.leg.movement = opening;
        item.leg.effective = date(cutoff);
        item.leg.posting = date(cutoff);
        for allocation in &mut item.leg.allocations {
            allocation.amount = opening;
        }
    }
    let terms = request.financial.as_mut().unwrap();
    terms.postings[0].account_id = account(n);
    terms.bookkeeping_date = date(cutoff);
    for posting in &mut terms.postings {
        posting.effective = date(cutoff);
        posting.posting = date(cutoff);
    }
    terms.opening = Some(OpeningBasisV1 {
        segment_id: id(segment),
        component_id: component(n),
        amount: opening,
        cutoff: date(cutoff),
        evidence: balance,
        included_activity: vec![],
    });
    let plan = RecognitionEngine::adopt(state, &request).unwrap();
    apply(state, &plan);
}

/// The shared checking account as C, with aliases for S1 and S2 and the
/// fixture's anchor, beside H and L, every component at the fixture's
/// selection share.
fn checking_world() -> DomainState {
    let mut state = monetary_state();
    let current = CatalogEngine::current(&state, component(C)).unwrap();
    let mut revision = catalog();
    revision.revision_id = id(C + 3);
    revision.prior_revision = Some(current.id);
    revision.catalog = current.catalog;
    revision.catalog.aliases = [S1, S2]
        .map(|connection| SourceAliasV1 {
            source: source(connection),
            original_id: format!("C-{connection}"),
        })
        .into();
    let plan = CatalogEngine::set_complete(&state, &revision).unwrap();
    apply(&mut state, &plan);
    let share = selection()["share"].clone();
    for spec in manual()["components"].as_array().unwrap() {
        let plan = CatalogEngine::set_complete(&state, &declared(spec, &share)).unwrap();
        apply(&mut state, &plan);
    }
    anchor_checking(&mut state);
    state
}

/// Each account's total over the postings of every recognition, normalized.
fn journal(state: &DomainState) -> BTreeMap<AccountId, Amount> {
    let mut totals = BTreeMap::new();
    for record in state.records.values() {
        let AuthoritativeRecordV1::Recognition(recognition) = record else {
            continue;
        };
        for posting in &recognition.postings {
            let zero = Amount::new(0, 0, posting.amount.unit_id).unwrap();
            let total = totals.entry(posting.account_id).or_insert(zero);
            *total = total
                .checked_add(&posting.amount)
                .unwrap()
                .normalized()
                .unwrap();
        }
    }
    totals
}

#[test]
fn cur_024_2_manual_age_stays_at_as_of() {
    let fixture = selection();
    let mut log = Log::world(Some(&fixture["share"]));
    let house = selected(900, "house_appraisal");
    let plan = ManualEngine::observe(&log.state, &house).unwrap();
    log.push(plan.records);
    let at = |state: &DomainState, instant: &str| {
        let mut basis = serde_json::to_value(basis(state)).unwrap();
        basis["evaluation_instant"] = json!(instant);
        let basis = serde_json::from_value(basis).unwrap();
        PositionEngine::query(state, &basis, &scope(&[H])).unwrap()
    };
    let label = |status, seconds| FreshnessV1 {
        source: house.id,
        status,
        as_of: date("2026-06-30"),
        threshold_seconds: CommitSeq(seconds),
    };

    // Without a threshold for H, the observation is selected and its age is
    // not assessed.
    let unassessed = at(&log.state, "2026-11-28T12:00:00Z");
    assert_eq!(unassessed.manual_assertions, vec![listing(&house)]);
    assert_eq!(unassessed.selected_basis, vec![house.id]);
    assert_eq!(
        unassessed.freshness,
        vec![label(FreshnessStatus::NotAssessed, 0)]
    );

    // An owner threshold of 180 days for H from 2026-01-01.
    let seconds = fixture["house_threshold_seconds"].as_u64().unwrap();
    assert_eq!(seconds, 180 * 24 * 60 * 60);
    let request = threshold(&log.state, component(H), seconds);
    let plan = PolicyEngine::set(&log.state, &request).unwrap();
    log.push(plan.records);

    let fresh = at(&log.state, "2026-11-28T12:00:00Z");
    assert_eq!(fresh.manual_assertions, vec![listing(&house)]);
    assert_eq!(fresh.selected_basis, vec![house.id]);
    assert_eq!(
        fresh.freshness,
        vec![label(FreshnessStatus::Fresh, seconds)]
    );
    assert_eq!(fresh.aggregate, exact("400000.00"));

    // The explanation names the selected observation and the threshold
    // revision that labels it.
    let revision = log
        .state
        .records
        .values()
        .find_map(|r| match r {
            AuthoritativeRecordV1::DatasetPolicyRevision(r) => Some(r.id),
            _ => None,
        })
        .unwrap();
    let explanation =
        PositionEngine::explain(&log.state, &basis(&log.state), component(H)).unwrap();
    assert!(explanation.nodes.contains(&ExplanationNodeV1 {
        id: house.id,
        kind: ExplanationNodeKindV1::Evidence,
        summary: "selected manual observation as of 2026-06-30".into(),
    }));
    let edges: Vec<_> = explanation
        .edges
        .iter()
        .map(|e| (e.from, e.to, e.relationship.as_str()))
        .collect();
    assert!(edges.contains(&(component(H), house.id, "selected")));
    assert!(edges.contains(&(revision, house.id, "labels")));

    // Later, the same observation is stale: its amount and as-of stay put.
    let stale = at(&log.state, "2027-01-15T12:00:00Z");
    assert_eq!(stale.manual_assertions, fresh.manual_assertions);
    assert_eq!(stale.selected_basis, fresh.selected_basis);
    assert_eq!(stale.aggregate, fresh.aggregate);
    assert_eq!(
        stale.freshness,
        vec![label(FreshnessStatus::Stale, seconds)]
    );

    // Reading again, or reading a state replayed from the same history,
    // gives the same answer, and no read moves the head.
    let head = |state: &DomainState| (state.through, state.domain_digest, state.records.clone());
    let before = head(&log.state);
    assert_eq!(at(&log.state, "2026-11-28T12:00:00Z"), fresh);
    let replayed = log.replayed();
    assert_eq!(head(&replayed), before);
    assert_eq!(at(&replayed, "2026-11-28T12:00:00Z"), fresh);
    assert_eq!(head(&log.state), before);
}

#[test]
fn cur_024_manual_selection_order() {
    let mut state = checking_world();
    let estimate = selected(3000, "checking_estimate");
    record(&mut state, &estimate);

    // C has only its observation and its anchor: the observation is
    // selected, and the anchored balance is still reported.
    let response = position(&state, &[C]);
    assert_eq!(response.manual_assertions, vec![listing(&estimate)]);
    assert_eq!(response.selected_basis, vec![estimate.id]);
    let [anchored] = response.anchored_balance.as_slice() else {
        panic!("one anchored balance")
    };
    assert_eq!(
        anchored.amount,
        SourceValue::Known(usd("10000.00").normalized().unwrap())
    );
    assert_eq!(response.aggregate, exact("9800.00"));

    // A posted S1 balance is selected over the later observation, which is
    // only listed.
    publish(&mut state, report(2000, S1, "10250.00", "2026-11-10"));
    let response = position(&state, &[C]);
    assert_eq!(response.selected_basis, vec![id(2000)]);
    assert_eq!(response.manual_assertions, vec![listing(&estimate)]);
    assert_eq!(response.aggregate, exact("10250.00"));
    assert!(!codes(&response).contains(&"manual_conflict"));

    // S2 reports another amount for the same date. The source conflict
    // stays a conflict, and the observation does not replace it.
    publish(&mut state, report(2010, S2, "10300.00", "2026-11-10"));
    let response = position(&state, &[C]);
    assert!(response.selected_basis.is_empty());
    assert_eq!(response.manual_assertions, vec![listing(&estimate)]);
    assert!(codes(&response).contains(&"conflict"));
    assert!(!codes(&response).contains(&"manual_conflict"));
    assert_eq!(obstructions(&response.aggregate), vec!["conflict"]);

    // A revised observation of H is not listed; its revision is.
    let first = selected(3010, "house_appraisal");
    record(&mut state, &first);
    let mut revision = selected(3011, "house_appraisal");
    revision.prior_observation = Some(first.id);
    revision.amount = usd("410000.00");
    revision.as_of = date("2026-09-30");
    record(&mut state, &revision);
    let response = position(&state, &[H]);
    assert_eq!(response.manual_assertions, vec![listing(&revision)]);
    assert_eq!(response.selected_basis, vec![revision.id]);
    assert_eq!(response.aggregate, exact("410000.00"));

    // An observation dated after the requested date is not listed.
    let mut later = selected(3012, "house_appraisal");
    later.amount = usd("420000.00");
    later.as_of = date("2026-12-01");
    record(&mut state, &later);
    let response = position(&state, &[H]);
    assert_eq!(response.manual_assertions, vec![listing(&revision)]);
    assert_eq!(response.selected_basis, vec![revision.id]);

    // Two current observations of H on one date with different amounts
    // conflict, and neither is selected.
    let mut rival = selected(3013, "house_appraisal");
    rival.amount = usd("415000.00");
    rival.as_of = date("2026-09-30");
    record(&mut state, &rival);
    let response = position(&state, &[H]);
    assert_eq!(
        response.manual_assertions,
        vec![listing(&revision), listing(&rival)]
    );
    assert!(response.selected_basis.is_empty());
    assert!(response.freshness.is_empty());
    assert!(codes(&response).contains(&"manual_conflict"));
    assert_eq!(obstructions(&response.aggregate), vec!["manual_conflict"]);
}

#[test]
fn cur_024_4_manual_liability_sign() {
    let mut state = checking_world();
    let before = journal(&state);
    let recognitions = |state: &DomainState| {
        state
            .records
            .values()
            .filter(|r| matches!(r, AuthoritativeRecordV1::Recognition(_)))
            .count()
    };
    let recognized = recognitions(&state);

    // 4,000.00 owed on L counts against C's anchored 10,000.00.
    let october = selected(3020, "loan_owed_october");
    record(&mut state, &october);
    let response = position(&state, &[C, L]);
    assert_eq!(response.selected_basis, vec![october.id]);
    assert_eq!(response.aggregate, exact("6000.00"));

    // A later observation of 3,000.00 owed is selected in its place.
    let november = selected(3021, "loan_owed_november");
    record(&mut state, &november);
    let response = position(&state, &[C, L]);
    assert_eq!(
        response.manual_assertions,
        vec![listing(&october), listing(&november)]
    );
    assert_eq!(response.selected_basis, vec![november.id]);
    assert_eq!(response.aggregate, exact("7000.00"));

    // Neither observation recognizes or posts anything, and every income
    // and expense account keeps a zero balance.
    assert_eq!(recognitions(&state), recognized);
    let after = journal(&state);
    assert_eq!(after, before);
    let mut checked = 0;
    for record in state.records.values() {
        let AuthoritativeRecordV1::AccountComponent(c) = record else {
            continue;
        };
        if matches!(
            c.account_class,
            AccountClass::Income | AccountClass::Expense
        ) {
            checked += 1;
            let total = after.get(&c.account_id).map_or(0, |a| a.coefficient);
            assert_eq!(total, 0, "{:?}", c.account_id);
        }
    }
    assert!(checked > 0);
}

#[test]
fn cur_024_manual_threshold_policy() {
    let state = wider_world();
    let seconds = selection()["house_threshold_seconds"].as_u64().unwrap();
    // A threshold may name a declared external asset or liability.
    for accepted in [H, L] {
        let request = threshold(&state, component(accepted), seconds);
        let plan = PolicyEngine::set(&state, &request).unwrap();
        let [AuthoritativeRecordV1::DatasetPolicyRevision(revision)] = plan.records.as_slice()
        else {
            panic!("one revision")
        };
        assert_eq!(revision.freshness_thresholds, request.freshness_thresholds);
    }
    // It refuses an income component and an ID no record declares.
    for refused in [component(INCOME), id(999)] {
        assert!(PolicyEngine::set(&state, &threshold(&state, refused, seconds)).is_err());
    }
}

// Loan M owes a lender that reports through connection S1. Each report is one
// balance of M as of 2026-11-30, and M's journal opens at 9,450.00 owed at the
// end of 2026-11-01.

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

// Owned shares (#201). House H keeps the fixture's catalog share of 1/2.
// Checking account C, owned 1/1, opens at 10,000.00, joint savings J, owned
// 1/2, at 4,000.00, and savings B, owned 1/1, at zero, each at the end of
// 2026-10-31.

/// Joint savings J and savings B, from the fixture's ownership section.
const J: u32 = 4600;
const B: u32 = 4700;
/// The transfer's sending leg on C, its receiving legs on J and on B, and
/// the two transfer associations.
const SENT: u32 = 7000;
const TO_J: u32 = 7100;
const TO_B: u32 = 7200;
const C_TO_J: u32 = 7300;
const C_TO_B: u32 = 7310;

/// The fixture's ownership data.
fn ownership() -> Value {
    manual()["ownership"].clone()
}

/// H and L at their fixture catalog shares, and C, J and B, each with its
/// fixture balance at the end of the cutoff.
fn owned_world() -> DomainState {
    let mut state = monetary_state();
    for spec in manual()["components"].as_array().unwrap() {
        let plan = CatalogEngine::set_complete(&state, &declared(spec, &spec["share"])).unwrap();
        apply(&mut state, &plan);
    }
    anchor_checking(&mut state);
    let fixture = ownership();
    let cutoff = fixture["cutoff"].as_str().unwrap();
    for spec in fixture["savings"].as_array().unwrap() {
        let n = named(spec["name"].as_str().unwrap());
        let plan = CatalogEngine::set_complete(&state, &declared(spec, &spec["share"])).unwrap();
        apply(&mut state, &plan);
        state.accounting.as_mut().unwrap().accounts.insert(
            account(n),
            NativeAccountMappingV1 {
                account_id: account(n),
                unit_id: UnitId(id(1).0),
                account_class: AccountClass::Asset,
                path: format!("fixture/{}", account(n).0),
            },
        );
        let opening = usd(spec["opening"].as_str().unwrap());
        let opened = spec["opened"].as_str().unwrap();
        open(&mut state, n, opening, opened, (n + 50, n + 60, n + 70));
        // An opening never posts zero, so an account that holds nothing at
        // the cutoff spends its opening on that day.
        let anchor = usd(spec["anchor"].as_str().unwrap());
        if anchor != opening {
            let spent = anchor.checked_add(&opening.checked_neg().unwrap()).unwrap();
            recognize(&mut state, n + 80, n, spent, cutoff);
        }
    }
    state
}

/// The position of `accounts` on `day`.
fn position_on(state: &DomainState, accounts: &[u32], day: &str) -> PositionResponseV1 {
    let mut read = basis(state);
    read.effective_scope =
        serde_json::from_value(json!({"start": null, "end": day, "basis": "Effective"})).unwrap();
    PositionEngine::query(state, &read, &scope(accounts)).unwrap()
}

/// Commit family 104's revision from 2026-01-01 that sets the ownership
/// perimeter to `value`.
fn adopt_perimeter(state: &mut DomainState, value: SourceValue<Vec<OwnershipV1>>) {
    let mut request = perimeter(state, vec![]);
    request.policy_id = id(104);
    request.ownership_perimeter.as_mut().unwrap().value = value;
    let plan = PolicyEngine::set(state, &request).unwrap();
    apply(state, &plan);
}

/// Recognize a leg of `movement` on account `n` on `day` from movement
/// observation `base`, against the expense account, and return it.
fn recognize(state: &mut DomainState, base: u32, n: u32, movement: Amount, day: &str) -> LegId {
    let binding = SourceFacetBindingV1 {
        observation: id(base),
        parse_product: id(base + 1),
        facet: id(base + 2),
        amount: movement,
    };
    publish(
        state,
        vec![
            AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
                id: id(base),
                source: source(102),
                original_ids: vec![format!("row:{base}")],
                sanitized_representation: "synthetic".into(),
                reported_fields: vec![],
                temporal: date(day),
                semantic_kind: ObservationKind::Movement,
                prior_version: None,
                tombstone_of: None,
                content_digest: Digest([0; 32]),
            }),
            AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
                id: id(base + 1),
                schema_version: 1,
                product: ParseProductV1 {
                    source_version_id: id(base),
                    parser_id: "synthetic".into(),
                    parser_version: "1".into(),
                    facets: vec![MovementFacetV1 {
                        lineage_key: binding.facet,
                        kind: ObservationKind::Movement,
                        amount: SourceValue::Known(movement),
                        relationships: vec![],
                        temporal: date(day),
                    }],
                },
                balance_kinds: vec![],
            }),
        ],
    );
    let mut request = posted(binding, base + 10, 30);
    for item in &mut request.legs {
        item.leg.account_id = account(n);
        item.leg.effective = date(day);
        item.leg.posting = date(day);
    }
    let terms = request.financial.as_mut().unwrap();
    terms.postings[0].account_id = account(n);
    terms.bookkeeping_date = date(day);
    for posting in &mut terms.postings {
        posting.effective = date(day);
        posting.posting = date(day);
    }
    let leg = request.legs[0].leg.id;
    let plan = RecognitionEngine::adopt(state, &request).unwrap();
    apply(state, &plan);
    leg
}

/// The fixture transfer from C to account `to`: a sending leg on C and a
/// receiving leg on `to` from observation `received`, each recognized on
/// its account, associated as transfer `association`.
fn transfer(state: &mut DomainState, to: u32, received: u32, association: u32) {
    let fixture = &ownership()["transfer"];
    let value = fixture["amount"].as_str().unwrap();
    let day = fixture["on"].as_str().unwrap();
    let sent = recognize(state, SENT, C, usd(&format!("-{value}")), day);
    let receipt = recognize(state, received, to, usd(value), day);
    publish(
        state,
        vec![AuthoritativeRecordV1::AssociationRevision(
            AssociationRevisionV1 {
                id: id(association),
                schema_version: 1,
                root: id(association),
                prior_revision: None,
                kind: RelationshipKind::Transfer,
                legs: vec![sent, receipt],
                allocations: vec![],
                captured_allocations: vec![],
                recognitions: vec![],
                residuals: vec![usd("0")],
                superseded_adoptions: vec![],
                survivor: None,
                retired_recognitions: vec![],
                interpretation: interpretation(),
                governing_policy: PolicyReferenceV1 {
                    id: id(104),
                    version: 1,
                },
            },
        )],
    );
}

fn owned_share(numerator: u64, denominator: u64) -> OwnershipShareV1 {
    OwnershipShareV1 {
        numerator: CommitSeq(numerator),
        denominator: CommitSeq(denominator),
    }
}

#[test]
fn cur_024_3_half_owned_asset_counts_half() {
    let mut state = owned_world();
    let house = house(3100);
    assert_eq!(house.ownership_share, share(1, 2));
    record(&mut state, &house);

    // H's 400,000.00 counts at its half share beside C's 10,000.00.
    let response = position(&state, &[C, H]);
    assert_eq!(response.aggregate, exact("210000.00"));
    // H's amount rests on its observation; C's rests on its anchor.
    assert_eq!(response.selected_basis, vec![house.id]);
    assert_eq!(response.manual_assertions, vec![listing(&house)]);
    let explanation = PositionEngine::explain(&state, &basis(&state), component(H)).unwrap();
    let edges: Vec<_> = explanation
        .edges
        .iter()
        .map(|e| (e.from, e.to, e.relationship.as_str()))
        .collect();
    assert!(edges.contains(&(component(H), house.id, "selected")));
    assert!(response.ownership_effects.is_empty());
}

#[test]
fn cur_024_3_unknown_ownership_not_counted() {
    let mut state = owned_world();
    let unknown = listed_observation(&ownership()["observations"], 3110, "house_share_unknown");
    assert_eq!(unknown.ownership_share, SourceValue::Unknown);
    record(&mut state, &unknown);
    let omitted = AggregateV1::KnownSubtotal {
        known: usd("10000.00").normalized().unwrap(),
        omitted: vec![AggregateOmissionV1 {
            component: component(H),
            amount: SourceValue::Known(usd("400000.00").normalized().unwrap()),
            evidence: vec![unknown.id],
            reason: "unknown_ownership".into(),
        }],
        obstructions: vec!["unknown_ownership".into()],
    };

    // The owner does not know the share, so H is left out even though its
    // catalog share is known. Its observation is still selected.
    let response = position(&state, &[C, H]);
    assert_eq!(response.selected_basis, vec![unknown.id]);
    assert_eq!(response.aggregate, omitted);

    // A known perimeter that gives H a share does not count it either.
    let mut known = state.clone();
    adopt_perimeter(
        &mut known,
        SourceValue::Known(vec![entry(C, 1, 1), entry(H, 1, 2)]),
    );
    assert_eq!(position(&known, &[C, H]).aggregate, omitted);

    // A perimeter whose value is unknown leaves out every component.
    let mut perimeter_unknown = state.clone();
    adopt_perimeter(&mut perimeter_unknown, SourceValue::Unknown);
    let aggregate = position(&perimeter_unknown, &[C, H]).aggregate;
    assert!(matches!(aggregate, AggregateV1::Indeterminate { .. }));
    assert_eq!(obstructions(&aggregate), vec!["unknown_ownership"]);
}

#[test]
fn cur_024_3_boundary_transfer_classified() {
    let fixture = ownership()["transfer"].clone();
    let before = fixture["before"].as_str().unwrap();
    let after = fixture["after"].as_str().unwrap();
    let mut state = owned_world();
    transfer(&mut state, J, TO_J, C_TO_J);

    // Before the transfer, C's 10,000.00 and half of J's 4,000.00 count,
    // and neither balance holds the transfer yet.
    let response = position_on(&state, &[C, J], before);
    assert_eq!(response.aggregate, exact("12000.00"));
    assert!(response.ownership_effects.is_empty());

    // After it, C holds 9,000.00 and half of J's 5,000.00 counts: half the
    // 1,000.00 left the household.
    let response = position_on(&state, &[C, J], after);
    assert_eq!(response.aggregate, exact("11500.00"));
    assert_eq!(
        response.ownership_effects,
        vec![OwnershipEffectV1 {
            association: id(C_TO_J),
            sending: component(C),
            receiving: component(J),
            amount: usd("1000.00").normalized().unwrap(),
            sending_share: owned_share(1, 1),
            receiving_share: owned_share(1, 2),
            household_change: SourceValue::Known(usd("-500.00").normalized().unwrap()),
        }]
    );

    // The same transfer from C to B, both owned 1/1, stays inside the
    // household.
    let mut state = owned_world();
    transfer(&mut state, B, TO_B, C_TO_B);
    let response = position_on(&state, &[C, B], after);
    assert_eq!(response.aggregate, exact("10000.00"));
    assert!(response.ownership_effects.is_empty());

    // A perimeter that writes C's whole share as 2/2 still gives both the
    // same share.
    adopt_perimeter(
        &mut state,
        SourceValue::Known(vec![entry(C, 2, 2), entry(B, 1, 1)]),
    );
    let response = position_on(&state, &[C, B], after);
    assert_eq!(response.aggregate, exact("10000.00"));
    assert!(response.ownership_effects.is_empty());
}
