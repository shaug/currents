//! CUR-024 dated manual observations of assets and liabilities, using the
//! synthetic house, family loan and checking account in
//! `fixtures/positions/loans-manual`, a synthetic loan whose lender reports
//! posted, statement, payoff and accrued-interest balances, and loan payments
//! on the synthetic mortgage whose split is known or partly unknown.
use currents_domain::{
    catalog::CatalogEngine, correction::CorrectionEngine, investments::InvestmentEngine,
    loans::LoanEngine, manual::ManualEngine, policy::PolicyEngine, position::PositionEngine,
    recognition::RecognitionEngine, reconciliation::ReconciliationEngine, segments::SegmentEngine,
};
use currents_types::segments::{
    MovementBackfillV1, ReemissionV1, SegmentBackfillV1, SegmentReplacementV1,
};
use currents_types::{
    accounting::{
        DateConversionV1, FixedOffsetV1, FrozenNativeOperationV1, InstantConversionV1,
        NativeAccountMappingV1,
    },
    amount::Amount,
    associations::AssociationRevisionV1,
    errors::{EngineError, ErrorClass, SafeNextAction},
    evidence::{
        AddressedParseProductV1, BalanceFacetKindV1, BalanceKindV1, EvidenceAllocationV1,
        MovementFacetV1, ObservationKind, ObservationVersionV1, ParseProductV1, RelationshipKind,
        SourceAliasV1, SourceIdentityV1,
    },
    ids::{
        AccountId, ComponentId, Digest, Fraction, LegId, LoanPaymentId, ManualObservationId,
        ObservationId, RecognitionId, RecordId, Seconds, UnitId,
    },
    ledger::{
        AccountClass, CorrectionV1, FinancialEventV1, FinancialLegV1, Lifecycle, NormalSign,
        PostingV1, RecognitionCorrectionRemapV1, RecognitionKind, ReplacedLegsV1,
        ReplacedLoanPaymentV1, UnitCatalogV1, UnitDefinition, UnitKind,
    },
    loans::{
        LoanAmountV1, LoanFeeV1, LoanInterestV1, LoanPaymentRecordV1, LoanPaymentV1,
        LoanPortionsV1, LoanUnresolvedPortionV1,
    },
    manual::{ManualObservationV1, ManualPositionV1},
    measure::Money,
    organization::{AssignmentRemapV1, OrganizationRemapV1},
    policy::{
        DatePolicyReferenceV1, FreshnessSourceV1, FreshnessThresholdV1, OwnershipV1,
        PolicyChangeV1, PolicyReferenceV1, SetDatasetPolicyV1,
    },
    queries::{
        AccountScope, AggregateObstructionV1, AggregateOmissionV1, AggregateV1,
        ExplanationNodeKindV1, ExplanationNodeV1, ExplanationRelationshipV1, FreshnessStatus,
        FreshnessV1, ManualAssertionV1, MissingInputV1, OmissionReasonV1, OwnershipEffectV1,
        PositionResponseV1,
    },
    recognition::{
        AccountOriginV1, ActivityRequestV1, AdoptedLegV1, CatalogRequestV1, ControlRoleV1,
        OpeningBasisV1, RecognitionTermsV1, SourceFacetBindingV1,
    },
    reconciliation::{
        ClaimReasonV1, ReconciliationKindV1, ReconciliationRequestV1, ReconciliationStatus,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{ReadBasis, SourceValue, TemporalValue},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::refusal::{self, Refusal};
use admission::refused;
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

fn component(n: u32) -> ComponentId {
    id(n + 1)
}

fn account(n: u32) -> AccountId {
    id::<AccountId>(n)
}

/// A decimal amount such as "400000.00" in `unit`.
fn decimal(text: &str, unit: u32) -> Amount {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let coefficient = format!("{whole}{fraction}").parse().unwrap();
    Amount::new(
        coefficient,
        u8::try_from(fraction.len()).unwrap(),
        id::<UnitId>(unit),
    )
    .unwrap()
}

fn usd(text: &str) -> Amount {
    decimal(text, 1)
}

/// `usd(text)` as money.
fn usd_money(text: &str) -> Money {
    investments::money_of(usd(text))
}

fn share(numerator: i64, denominator: i64) -> SourceValue<Fraction> {
    SourceValue::Known(Fraction::new(numerator, denominator).unwrap())
}

fn fixture_share(value: &Value) -> SourceValue<Fraction> {
    match value.as_array() {
        Some(pair) => share(pair[0].as_i64().unwrap(), pair[1].as_i64().unwrap()),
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
fn observation(n: u32, name: &str) -> ManualPositionV1 {
    listed_observation(&manual()["observations"], n, name)
}

/// The fixture's selection observation `name`, recorded with ID `n`.
fn selected(n: u32, name: &str) -> ManualPositionV1 {
    listed_observation(&selection()["observations"], n, name)
}

/// The observation `name` in the fixture list `list`, recorded with ID `n`.
fn listed_observation(list: &Value, n: u32, name: &str) -> ManualPositionV1 {
    let o = list
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["name"] == name)
        .unwrap();
    ManualPositionV1 {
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

fn house(n: u32) -> ManualPositionV1 {
    observation(n, "house_appraisal")
}

fn loan(n: u32) -> ManualPositionV1 {
    observation(n, "family_loan_owed")
}

/// The fixture's catalog request for component `spec`, at the fixture
/// share `share`.
fn declared(spec: &Value, share: &Value) -> CatalogRequestV1 {
    let n = named(spec["name"].as_str().unwrap());
    let mut request = investments::account(n, id::<UnitId>(1), AccountOriginV1::External);
    if spec["class"] == "Liability" {
        request.catalog.account_class = AccountClass::Liability;
        request.catalog.normal_sign = NormalSign::Credit;
    }
    request.catalog.display_name = spec["display_name"].as_str().unwrap().into();
    let SourceValue::Known(catalog_share) = fixture_share(share) else {
        panic!("catalog share")
    };
    request.ownership.share = catalog_share;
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
    policy.revision = RevisionV1::first(policy.id);
    AuthoritativeRecordV1::DatasetPolicy(policy)
}

/// `observe` refuses `request` with no plan for `field`, and `state` keeps
/// its head.
fn refuses(state: &DomainState, request: &ManualPositionV1, field: &'static str) {
    let before = (
        state.through(),
        state.domain_digest(),
        state.records().clone(),
    );
    refusal::refuses(ManualEngine::observe(state, request), field);
    assert_eq!(
        (
            state.through(),
            state.domain_digest(),
            state.records().clone()
        ),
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
fn observe(state: &mut DomainState, request: &ManualPositionV1) -> ManualObservationV1 {
    let plan = ManualEngine::observe(state, request).unwrap();
    let o = recorded(&plan);
    *state = admission::admitted(state, &plan);
    o
}

/// A state and the plan of every commit admitted to reach it.
struct Log {
    state: DomainState,
    commits: Vec<DecisionPlan>,
}

impl Log {
    /// The empty state each log starts from. Its native index holds the
    /// dataset's USD unit.
    fn genesis() -> DomainState {
        admission::indexed(state())
    }

    /// Admit `plan` as the next commit and keep it.
    fn push(&mut self, plan: DecisionPlan) {
        self.state = admission::admitted(&self.state, &plan);
        self.commits.push(plan);
    }

    /// A state admitted again from genesis through every kept commit.
    fn replayed(&self) -> DomainState {
        let mut state = Self::genesis();
        for plan in &self.commits {
            state = admission::admitted(&state, plan);
        }
        state
    }

    /// Policy family P, a EUR unit, and H and L from the fixture, each
    /// admitted. Each component has the fixture's catalog share, or `share`
    /// when one is given.
    fn world(share: Option<&Value>) -> Self {
        let mut log = Self {
            state: Self::genesis(),
            commits: Vec::new(),
        };
        let eur = UnitDefinition {
            id: id::<UnitId>(EUR),
            exponent: 2,
            native_code: "EUR".into(),
            kind: UnitKind::Currency,
        };
        log.push(admission::declaring(id(730), vec![eur], vec![policy()]));
        for spec in manual()["components"].as_array().unwrap() {
            let request = declared(spec, share.unwrap_or(&spec["share"]));
            let plan = CatalogEngine::set(&log.state, &request).unwrap();
            log.push(plan);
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
    state = admission::admitted(&state, &plan);
    let mut closed = investments::account(CLOSED, id::<UnitId>(1), AccountOriginV1::External);
    closed.catalog.lifecycle = Lifecycle::Closed;
    for request in [
        investments::account(
            INCOME,
            id::<UnitId>(1),
            investments::control(ControlRoleV1::IncomeFlow),
        ),
        closed,
        investments::account(SHARES, id::<UnitId>(S + 1), AccountOriginV1::External),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        state = admission::admitted(&state, &plan);
    }
    evidence(&mut state, SOURCE, 1, None);
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::FinancialLeg(FinancialLegV1 {
            id: id::<LegId>(LEG),
            event_id: id(LEG + 1),
            account_id: account(H),
            movement: usd("1.00"),
            allocations: vec![],
            effective: date("2026-06-30"),
            posting: date("2026-06-30"),
        }));
    state
}

fn basis(state: &DomainState) -> ReadBasis {
    serde_json::from_value(json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": state.through(),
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
        reporting_currency: None,
    }
}

fn entry(n: u32, numerator: i64, denominator: i64) -> OwnershipV1 {
    OwnershipV1 {
        account_id: account(n),
        share: Fraction::new(numerator, denominator).unwrap(),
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
            revision: RevisionV1::first(id(900)),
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
    refused(
        &state,
        mutated(&|o| o.amount = decimal("400000.00", EUR)),
        "amount.unit_id",
    );
    refused(
        &state,
        mutated(&|o| o.amount = usd("400000.001")),
        "amount.scale",
    );
    refused(
        &state,
        mutated(&|o| o.as_of = instant("2026-06-30T00:00:00Z")),
        "as_of",
    );
    refused(&state, mutated(&|o| o.method = " ".into()), "method");
    refused(
        &state,
        mutated(&|o| o.ownership_share = share(1, 1)),
        "ownership_share",
    );
    state = admission::admitted(&state, &plan);
    assert_eq!(
        state.records().get(&id(900)),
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
    let mutated = |edit: &dyn Fn(&mut ManualPositionV1)| {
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
    let fields = [
        "component",
        "component",
        "component",
        "component",
        "amount.unit_id",
        "amount.scale",
        "as_of",
        "method",
        "evidence",
        "evidence",
        "ownership_share",
        "ownership_share",
        "ownership_share",
        "id",
        "id",
    ];
    let cases = [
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
        // Shares -1/2, 3/2, and 1/1 while H's catalog share is 1/2.
        mutated(&|r| r.ownership_share = share(-1, 2)),
        mutated(&|r| r.ownership_share = share(3, 2)),
        mutated(&|r| r.ownership_share = share(1, 1)),
        // A reused ID.
        mutated(&|r| r.id = ManualObservationId::new(component(H).uuid()).unwrap()),
        mutated(&|r| r.id = id(SOURCE)),
    ];
    for (bad, field) in cases.iter().zip(fields) {
        refuses(&state, bad, field);
    }
    // Source evidence is accepted.
    ManualEngine::observe(&state, &mutated(&|r| r.evidence = vec![id(SOURCE)])).unwrap();

    // A perimeter revision that governs 2026-06-30 and leaves H's account
    // out refuses any known share on H. An unknown share is still accepted.
    let mut perimeter_state = state.clone();
    let plan = PolicyEngine::set(&state, &perimeter(&state, vec![entry(L, 1, 1)])).unwrap();
    perimeter_state = admission::admitted(&perimeter_state, &plan);
    refuses(&perimeter_state, &valid, "ownership_share");
    refuses(
        &perimeter_state,
        &mutated(&|r| r.ownership_share = share(1, 1)),
        "ownership_share",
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
    unknown = admission::admitted(&unknown, &plan);
    ManualEngine::observe(&unknown, &mutated(&|r| r.ownership_share = share(1, 1))).unwrap();
    let over = mutated(&|r| r.ownership_share = share(3, 2));
    refuses(&unknown, &over, "ownership_share");
    let under = mutated(&|r| r.ownership_share = share(-1, 2));
    refuses(&unknown, &under, "ownership_share");

    // A perimeter that lists H governs its share in place of the catalog's.
    let mut listed = state.clone();
    let plan = PolicyEngine::set(&state, &perimeter(&state, vec![entry(H, 1, 1)])).unwrap();
    listed = admission::admitted(&listed, &plan);
    refuses(&listed, &valid, "ownership_share");
    ManualEngine::observe(&listed, &mutated(&|r| r.ownership_share = share(1, 1))).unwrap();

    // An ID that an earlier observation already uses.
    let mut observed = state.clone();
    observe(&mut observed, &valid);
    refuses(&observed, &valid, "id");
    let later = mutated(&|r| r.as_of = date("2026-07-31"));
    refuses(&observed, &later, "id");
    // Replay refuses a commit that writes that ID over the earlier
    // observation, or one ID twice, and keeps the prior head.
    let plans = |requests: &[&ManualPositionV1]| -> Vec<AuthoritativeRecordV1> {
        requests
            .iter()
            .flat_map(|r| ManualEngine::observe(&state, r).unwrap().records)
            .collect()
    };
    refused(&observed, plans(&[&later]), "id");
    refused(&state, plans(&[&valid, &later]), "id");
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
    assert_eq!(
        recorded(&plan).revision,
        RevisionV1 {
            identity: first.id,
            version: 2,
            prior: Some(first.id),
        }
    );
    let revised = recorded(&plan);
    state = admission::admitted(&state, &plan);

    // A third observation that also names the first would fork the chain.
    let mut third = house(903);
    third.prior_observation = Some(first.id);
    refuses(&state, &third, "prior_observation");
    refused(
        &state,
        ManualEngine::observe(&before_second, &third)
            .unwrap()
            .records,
        "prior_observation",
    );
    // One that names an observation of L, and one that names no observation.
    third.prior_observation = Some(owed.id);
    refuses(&state, &third, "prior_observation");
    third.prior_observation = Some(ManualObservationId::new(component(H).uuid()).unwrap());
    refuses(&state, &third, "prior_observation");
    // The current observation of H takes a revision.
    third.prior_observation = Some(revised.id);
    observe(&mut state, &third);
}

/// A threshold revision of family P from 2026-01-01 that sets one freshness
/// threshold of `seconds` for `source`.
fn threshold(state: &DomainState, source: ComponentId, seconds: u64) -> SetDatasetPolicyV1 {
    let mut request = perimeter(state, vec![]);
    request.ownership_perimeter = None;
    request.freshness_thresholds = Some(PolicyChangeV1 {
        value: SourceValue::Known(vec![FreshnessThresholdV1 {
            source: FreshnessSourceV1::Component(source),
            seconds: Seconds(seconds),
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
fn listing(request: &ManualPositionV1) -> ManualAssertionV1 {
    ManualAssertionV1 {
        id: request.id,
        component: request.component,
        amount: request.amount,
        as_of: request.as_of.clone(),
        method: request.method.clone(),
        ownership_share: request.ownership_share.clone(),
    }
}

/// Each component's unlisted balances and manual observations.
fn unlisted(response: &PositionResponseV1) -> Vec<(ComponentId, u32, u32)> {
    response
        .unlisted
        .iter()
        .map(|u| (u.component, u.assertions, u.manual_assertions))
        .collect()
}

fn codes(response: &PositionResponseV1) -> &[MissingInputV1] {
    &response.missing_inputs
}

/// The reasons an aggregate names for what it leaves out.
fn obstructions(aggregate: &AggregateV1) -> Vec<AggregateObstructionV1> {
    match aggregate {
        AggregateV1::Indeterminate { obstructions, .. }
        | AggregateV1::KnownSubtotal { obstructions, .. } => obstructions.clone(),
        AggregateV1::Exact(_) | AggregateV1::Range { .. } => vec![],
    }
}

fn exact(text: &str) -> AggregateV1 {
    AggregateV1::Exact(usd_money(text))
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
    report_of(n, "C", connection, value, day)
}

/// `report`'s balance on component `name`, whose alias for the connection
/// is `"{name}-{connection}"`.
fn report_of(
    n: u32,
    name: &str,
    connection: u32,
    value: &str,
    day: &str,
) -> Vec<AuthoritativeRecordV1> {
    let facet = id(n + 2);
    vec![
        AuthoritativeRecordV1::ImportReceipt(
            serde_json::from_value(json!({
                "id": id::<RecordId>(n + 3),
                "source": source(connection),
                "adapter_version": "synthetic/1",
                "parser_version": "1",
                "requested_coverage": [],
                "reported_coverage": [],
                "received_time": "2026-11-27T00:00:00Z",
                "result": "Complete",
                "cursor": {"state": "Absent"},
                "contents": []
            }))
            .unwrap(),
        ),
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(n),
            revision: RevisionV1::first(id(n)),
            source: source(connection),
            original_ids: vec![format!("{name}-{connection}")],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: date(day),
            semantic_kind: ObservationKind::Balance,
            tombstone_of: None,
            content_digest: Digest([0; 32]),
        }),
        AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(n + 1),
            product: ParseProductV1 {
                source_version_id: id(n),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![MovementFacetV1 {
                    lineage_key: facet,
                    kind: ObservationKind::Balance,
                    amount: SourceValue::Known(usd(value)),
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
fn record(state: &mut DomainState, request: &ManualPositionV1) {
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
    let mut balance = balance_evidence(state, observed, 0);
    balance.amount = opening;
    let Some(AuthoritativeRecordV1::ObservationVersion(observation)) =
        state.records_mut().get_mut(&id(observed))
    else {
        panic!("balance observation")
    };
    observation.temporal = date(cutoff);
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records_mut().get_mut(&id(observed + 1))
    else {
        panic!("balance product")
    };
    let facet = &mut product.product.facets[0];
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
    let terms = request.terms_mut();
    terms.postings[0].account_id = account(n);
    terms.bookkeeping_date = date(cutoff);
    for posting in &mut terms.postings {
        posting.effective = date(cutoff);
        posting.posting = date(cutoff);
    }
    request.set_opening(OpeningBasisV1 {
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
    let plan = CatalogEngine::set(&state, &revision).unwrap();
    apply(&mut state, &plan);
    let share = selection()["share"].clone();
    for spec in manual()["components"].as_array().unwrap() {
        let plan = CatalogEngine::set(&state, &declared(spec, &share)).unwrap();
        apply(&mut state, &plan);
    }
    anchor_checking(&mut state);
    state
}

/// Each account's total over the postings of every recognition.
fn journal(state: &DomainState) -> BTreeMap<AccountId, Amount> {
    let mut totals = BTreeMap::new();
    for record in state.records().values() {
        let AuthoritativeRecordV1::Recognition(recognition) = record else {
            continue;
        };
        for posting in &recognition.postings {
            let zero = Amount::zero(posting.amount.unit_id());
            let total = totals.entry(posting.account_id).or_insert(zero);
            *total = total.checked_add(&posting.amount, "amount").unwrap();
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
    log.push(plan);
    let at = |state: &DomainState, instant: &str| {
        let mut basis = serde_json::to_value(basis(state)).unwrap();
        basis["evaluation_instant"] = json!(instant);
        let basis = serde_json::from_value(basis).unwrap();
        PositionEngine::query(state, &basis, &scope(&[H])).unwrap()
    };
    let label = |status, seconds| FreshnessV1 {
        source: house.id.into(),
        status,
        as_of: date("2026-06-30"),
        threshold_seconds: Seconds(seconds),
    };

    // Without a threshold for H, the observation is selected and its age is
    // not assessed.
    let unassessed = at(&log.state, "2026-11-28T12:00:00Z");
    assert_eq!(unassessed.manual_assertions, vec![listing(&house)]);
    assert_eq!(unassessed.selected_basis, vec![RecordId::from(house.id)]);
    assert_eq!(
        unassessed.freshness,
        vec![label(FreshnessStatus::NotAssessed, 0)]
    );

    // An owner threshold of 180 days for H from 2026-01-01.
    let seconds = fixture["house_threshold_seconds"].as_u64().unwrap();
    assert_eq!(seconds, 180 * 24 * 60 * 60);
    let request = threshold(&log.state, component(H), seconds);
    let plan = PolicyEngine::set(&log.state, &request).unwrap();
    log.push(plan);

    let fresh = at(&log.state, "2026-11-28T12:00:00Z");
    assert_eq!(fresh.manual_assertions, vec![listing(&house)]);
    assert_eq!(fresh.selected_basis, vec![RecordId::from(house.id)]);
    assert_eq!(
        fresh.freshness,
        vec![label(FreshnessStatus::Fresh, seconds)]
    );
    assert_eq!(fresh.aggregate, exact("400000.00"));

    // The explanation names the selected observation and the threshold
    // revision that labels it.
    let revision = log
        .state
        .records()
        .values()
        .find_map(|r| match r {
            AuthoritativeRecordV1::DatasetPolicyRevision(r) => Some(r.id),
            _ => None,
        })
        .unwrap();
    let explanation =
        PositionEngine::explain(&log.state, &basis(&log.state), component(H)).unwrap();
    assert!(explanation.nodes.contains(&ExplanationNodeV1 {
        id: house.id.into(),
        kind: ExplanationNodeKindV1::Evidence,
        summary: "selected manual observation as of 2026-06-30".into(),
    }));
    let edges: Vec<_> = explanation
        .edges
        .iter()
        .map(|e| (e.from, e.to, e.relationship))
        .collect();
    assert!(edges.contains(&(
        RecordId::from(component(H)),
        house.id.into(),
        ExplanationRelationshipV1::Selected
    )));
    assert!(edges.contains(&(
        revision.into(),
        house.id.into(),
        ExplanationRelationshipV1::Labels
    )));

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
    let head = |state: &DomainState| {
        (
            state.through(),
            state.domain_digest(),
            state.records().clone(),
        )
    };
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
    assert_eq!(unlisted(&response), vec![(component(C), 0, 0)]);
    assert_eq!(response.selected_basis, vec![RecordId::from(estimate.id)]);
    let [anchored] = response.anchored_balance.as_slice() else {
        panic!("one anchored balance")
    };
    assert_eq!(anchored.amount, SourceValue::Known(usd("10000.00")));
    assert_eq!(response.aggregate, exact("9800.00"));

    // A posted S1 balance is selected over the later observation, which is
    // counted and not listed. So is the revision of an earlier observation;
    // the observation it revises and one dated after the requested date are
    // not counted.
    publish(&mut state, report(2000, S1, "10250.00", "2026-11-10"));
    let mut earlier = selected(3001, "checking_estimate");
    earlier.as_of = date("2026-11-15");
    record(&mut state, &earlier);
    let mut revised = selected(3002, "checking_estimate");
    revised.prior_observation = Some(earlier.id);
    revised.as_of = date("2026-11-16");
    record(&mut state, &revised);
    let mut after = selected(3003, "checking_estimate");
    after.as_of = date("2026-12-01");
    record(&mut state, &after);
    let response = position(&state, &[C]);
    assert_eq!(response.selected_basis, vec![id(2000)]);
    assert!(response.manual_assertions.is_empty());
    assert_eq!(unlisted(&response), vec![(component(C), 0, 2)]);
    assert_eq!(response.aggregate, exact("10250.00"));
    assert!(!codes(&response).contains(&MissingInputV1::ManualConflict));

    // S2 reports another amount for the same date. The source conflict
    // stays a conflict, and the observation does not replace it.
    publish(&mut state, report(2010, S2, "10300.00", "2026-11-10"));
    let response = position(&state, &[C]);
    assert!(response.selected_basis.is_empty());
    assert!(response.manual_assertions.is_empty());
    assert_eq!(unlisted(&response), vec![(component(C), 0, 2)]);
    assert!(codes(&response).contains(&MissingInputV1::Conflict));
    assert!(!codes(&response).contains(&MissingInputV1::ManualConflict));
    assert_eq!(
        obstructions(&response.aggregate),
        vec![AggregateObstructionV1::Conflict]
    );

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
    assert_eq!(unlisted(&response), vec![(component(H), 0, 0)]);
    assert_eq!(response.selected_basis, vec![RecordId::from(revision.id)]);
    assert_eq!(response.aggregate, exact("410000.00"));

    // An observation dated after the requested date is not listed.
    let mut later = selected(3012, "house_appraisal");
    later.amount = usd("420000.00");
    later.as_of = date("2026-12-01");
    record(&mut state, &later);
    let response = position(&state, &[H]);
    assert_eq!(response.manual_assertions, vec![listing(&revision)]);
    assert_eq!(response.selected_basis, vec![RecordId::from(revision.id)]);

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
    assert!(codes(&response).contains(&MissingInputV1::ManualConflict));
    assert_eq!(
        obstructions(&response.aggregate),
        vec![AggregateObstructionV1::ManualConflict]
    );

    // Of 300 current observations of H on distinct dates, only the latest is
    // listed, and it is selected.
    let mut state = checking_world();
    let mut latest = None;
    for i in 0..300 {
        let mut appraisal = selected(4000 + i, "house_appraisal");
        appraisal.as_of = date(&format!("2026-{:02}-{:02}", 1 + i / 28, 1 + i % 28));
        record(&mut state, &appraisal);
        latest = Some(appraisal);
    }
    let latest = latest.unwrap();
    let response = position(&state, &[H]);
    assert_eq!(response.manual_assertions, vec![listing(&latest)]);
    assert_eq!(response.selected_basis, vec![RecordId::from(latest.id)]);
    assert_eq!(unlisted(&response), vec![(component(H), 0, 299)]);
}

#[test]
fn cur_024_4_manual_liability_sign() {
    let mut state = checking_world();
    let before = journal(&state);
    let recognitions = |state: &DomainState| {
        state
            .records()
            .values()
            .filter(|r| matches!(r, AuthoritativeRecordV1::Recognition(_)))
            .count()
    };
    let recognized = recognitions(&state);

    // 4,000.00 owed on L counts against C's anchored 10,000.00.
    let october = selected(3020, "loan_owed_october");
    record(&mut state, &october);
    let response = position(&state, &[C, L]);
    assert_eq!(response.selected_basis, vec![RecordId::from(october.id)]);
    assert_eq!(response.aggregate, exact("6000.00"));

    // A later observation of 3,000.00 owed is selected in its place.
    let november = selected(3021, "loan_owed_november");
    record(&mut state, &november);
    let response = position(&state, &[C, L]);
    assert_eq!(response.manual_assertions, vec![listing(&november)]);
    assert_eq!(response.selected_basis, vec![RecordId::from(november.id)]);
    assert_eq!(response.aggregate, exact("7000.00"));

    // Neither observation recognizes or posts anything, and every income
    // and expense account keeps a zero balance.
    assert_eq!(recognitions(&state), recognized);
    let after = journal(&state);
    assert_eq!(after, before);
    let mut checked = 0;
    for record in state.records().values() {
        let AuthoritativeRecordV1::AccountComponent(c) = record else {
            continue;
        };
        if matches!(
            c.account_class,
            AccountClass::Income | AccountClass::Expense
        ) {
            checked += 1;
            let total = after.get(&c.account_id).map_or(0, |a| a.coefficient());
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
        refusal::refuses(
            PolicyEngine::set(&state, &threshold(&state, refused, seconds)),
            "freshness_thresholds.value",
        );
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

/// S1's report `n` of M's balance of `kind` on the loan day.
fn lender_report(n: u32, value: &str, kind: BalanceKindV1) -> Vec<AuthoritativeRecordV1> {
    lender_report_on(n, value, kind, LOAN_DAY)
}

/// S1's report `n` of M's balance of `kind` as of `day`: observation `n`,
/// its product `n + 1`, its balance facet `n + 2` and its receipt `n + 3`.
fn lender_report_on(
    n: u32,
    value: &str,
    kind: BalanceKindV1,
    day: &str,
) -> Vec<AuthoritativeRecordV1> {
    let facet = id(n + 2);
    let as_of = date(day);
    let receipt = serde_json::from_value(json!({
        "id": id::<RecordId>(n + 3),
        "source": lender(),
        "adapter_version": "synthetic/1",
        "parser_version": "1",
        "requested_coverage": [],
        "reported_coverage": [],
        "received_time": "2026-12-01T00:00:00Z",
        "result": "Complete",
        "cursor": {"state": "Absent"},
        "contents": []
    }))
    .unwrap();
    vec![
        AuthoritativeRecordV1::ImportReceipt(receipt),
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(n),
            revision: RevisionV1::first(id(n)),
            source: lender(),
            original_ids: vec!["M-1".into()],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: as_of.clone(),
            semantic_kind: ObservationKind::Balance,
            tombstone_of: None,
            content_digest: Digest([0; 32]),
        }),
        AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(n + 1),
            product: ParseProductV1 {
                source_version_id: id(n),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![MovementFacetV1 {
                    lineage_key: facet,
                    kind: ObservationKind::Balance,
                    amount: SourceValue::Known(usd(value)),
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
            let through = state.through();
            state
                .first_commits_mut()
                .entry(receipt.id.into())
                .or_insert(through);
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
    let plan = CatalogEngine::set(&state, &request).unwrap();
    apply(&mut state, &plan);
    state.accounting_mut().unwrap().accounts.insert(
        account(M),
        NativeAccountMappingV1 {
            account_id: account(M),
            unit_id: id::<UnitId>(1),
            account_class: AccountClass::Liability,
            path: format!("fixture/{}", account(M).uuid()),
        },
    );

    let balance = balance_evidence(&mut state, 5000, 9450);
    // The amount owed credits M, balanced against opening equity.
    let mut opening = posted(balance.clone(), 5100, 50);
    for item in &mut opening.legs {
        item.leg.account_id = account(M);
        item.leg.movement = amount(-9450);
    }
    let terms = opening.terms_mut();
    terms.postings[0].account_id = account(M);
    terms.postings[0].amount = amount(-9450);
    terms.postings[1].amount = amount(9450);
    opening.set_opening(OpeningBasisV1 {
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
type Listed = (ObservationId, BalanceKindV1, Amount, TemporalValue);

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
    assert_eq!(
        response.missing_inputs,
        vec![MissingInputV1::IncompatibleBalanceKind]
    );
    // Only the posted balance is compared with the journal's 9,450.00 owed.
    let [discrepancy] = response.discrepancies.as_slice() else {
        panic!("one discrepancy")
    };
    assert_eq!(discrepancy.observation, id(POSTED));
    // M counts 9,300.00 owed.
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(-9300)));

    // Without the posted balance nothing is selected from S1, and M's
    // anchored balance of 9,450.00 owed decides its amount.
    let state = loan_world(&LENDER_REPORTS[1..]);
    let response = loan_position(&state);
    assert_eq!(listed(&response), reported(&LENDER_REPORTS[1..]));
    assert!(response.selected_basis.is_empty());
    assert_eq!(
        response.missing_inputs,
        vec![MissingInputV1::IncompatibleBalanceKind]
    );
    assert!(response.discrepancies.is_empty());
    let [anchored] = response.anchored_balance.as_slice() else {
        panic!("one anchored balance")
    };
    assert_eq!(anchored.amount, SourceValue::Known(amount(-9450)));
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(-9450)));
}

#[test]
fn cur_024_latest_lender_balance_of_each_kind_listed() {
    // S1's balance of each kind on the loan day is listed, and the posted one
    // is selected.
    let mut state = loan_world(&LENDER_REPORTS);
    let response = loan_position(&state);
    assert_eq!(listed(&response), reported(&LENDER_REPORTS));
    assert_eq!(response.selected_basis, vec![id(POSTED)]);
    assert_eq!(unlisted(&response), vec![(component(M), 0, 0)]);

    // An older balance of each kind is counted and not listed.
    for (n, value, kind) in LENDER_REPORTS {
        publish(
            &mut state,
            lender_report_on(n + 100, value, kind, "2026-11-15"),
        );
    }
    let response = loan_position(&state);
    assert_eq!(listed(&response), reported(&LENDER_REPORTS));
    assert_eq!(response.selected_basis, vec![id(POSTED)]);
    assert_eq!(unlisted(&response), vec![(component(M), 4, 0)]);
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
        let plan = CatalogEngine::set(&state, &declared(spec, &spec["share"])).unwrap();
        apply(&mut state, &plan);
    }
    anchor_checking(&mut state);
    let fixture = ownership();
    let cutoff = fixture["cutoff"].as_str().unwrap();
    for spec in fixture["savings"].as_array().unwrap() {
        let n = named(spec["name"].as_str().unwrap());
        let plan = CatalogEngine::set(&state, &declared(spec, &spec["share"])).unwrap();
        apply(&mut state, &plan);
        state.accounting_mut().unwrap().accounts.insert(
            account(n),
            NativeAccountMappingV1 {
                account_id: account(n),
                unit_id: id::<UnitId>(1),
                account_class: AccountClass::Asset,
                path: format!("fixture/{}", account(n).uuid()),
            },
        );
        let opening = usd(spec["opening"].as_str().unwrap());
        let opened = spec["opened"].as_str().unwrap();
        open(&mut state, n, opening, opened, (n + 50, n + 60, n + 70));
        // An opening never posts zero, so an account that holds nothing at
        // the cutoff spends its opening on that day.
        let anchor = usd(spec["anchor"].as_str().unwrap());
        if anchor != opening {
            let spent = anchor
                .checked_add(&opening.checked_neg().unwrap(), "amount")
                .unwrap();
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
    publish(state, movement_row(base, movement, day));
    let (leg, plan) = adoption(state, base, n, movement, day);
    apply(state, &plan);
    leg
}

/// What `recognize` commits, planned against `state` without changing it:
/// the movement row, then the adoption. A test that builds a long history
/// plans each leg against a state without the others and commits the
/// records together, so the history costs time in proportion to its
/// length.
fn recognition(
    state: &DomainState,
    base: u32,
    n: u32,
    movement: Amount,
    day: &str,
) -> (LegId, Vec<AuthoritativeRecordV1>) {
    let mut records = movement_row(base, movement, day);
    let mut planned = state.clone();
    publish(&mut planned, records.clone());
    let (leg, plan) = adoption(&planned, base, n, movement, day);
    records.extend(plan.records);
    (leg, records)
}

/// Movement observation `base` of `movement` on `day`, its parse product
/// `base + 1` and its facet `base + 2`.
fn movement_row(base: u32, movement: Amount, day: &str) -> Vec<AuthoritativeRecordV1> {
    vec![
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(base),
            revision: RevisionV1::first(id(base)),
            source: source(102),
            original_ids: vec![format!("row:{base}")],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: date(day),
            semantic_kind: ObservationKind::Movement,
            tombstone_of: None,
            content_digest: Digest([0; 32]),
        }),
        AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(base + 1),
            product: ParseProductV1 {
                source_version_id: id(base),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![MovementFacetV1 {
                    lineage_key: id(base + 2),
                    kind: ObservationKind::Movement,
                    amount: SourceValue::Known(movement),
                    temporal: date(day),
                }],
            },
            balance_kinds: vec![],
        }),
    ]
}

/// The adoption of `movement_row(base, movement, day)` as a leg on account `n`,
/// planned against `state`, which holds the row, and the leg's ID.
fn adoption(
    state: &DomainState,
    base: u32,
    n: u32,
    movement: Amount,
    day: &str,
) -> (LegId, DecisionPlan) {
    let binding = SourceFacetBindingV1 {
        observation: id(base),
        parse_product: id(base + 1),
        facet: id(base + 2),
        amount: movement,
    };
    let mut request = posted(binding, base + 10, 30);
    for item in &mut request.legs {
        item.leg.account_id = account(n);
        item.leg.effective = date(day);
        item.leg.posting = date(day);
    }
    let terms = request.terms_mut();
    terms.postings[0].account_id = account(n);
    terms.bookkeeping_date = date(day);
    for posting in &mut terms.postings {
        posting.effective = date(day);
        posting.posting = date(day);
    }
    let leg = request.legs[0].leg.id;
    (leg, RecognitionEngine::adopt(state, &request).unwrap())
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
    publish(state, vec![linked(association, sent, receipt)]);
}

/// Transfer association `n` from leg `sent` to leg `received`.
fn linked(n: u32, sent: LegId, received: LegId) -> AuthoritativeRecordV1 {
    AuthoritativeRecordV1::AssociationRevision(AssociationRevisionV1 {
        id: id(n),
        revision: RevisionV1::first(id(n)),
        kind: RelationshipKind::Transfer,
        legs: vec![sent, received],
        allocations: vec![],
        captured_allocations: vec![],
        recognitions: vec![],
        residuals: vec![usd("0")],
        superseded_adoptions: vec![],
        survivor: None,
        retired_recognitions: vec![],
        interpretation: interpretation(),
        governing_policy: PolicyReferenceV1 {
            identity: id(104),
            version: 1,
        },
    })
}

/// The connection of every movement row that `recognize` reads.
const ROWS: u32 = 102;

/// Give component `name`, owned at `share`, the alias `"{name}-102"` for
/// the movement rows' connection, as catalog revision `n + 3` of its
/// account `n`.
fn aliased(state: &mut DomainState, name: &str, share: Fraction) {
    aliased_on(state, name, ROWS, share);
}

/// `aliased`, with the alias `"{name}-{connection}"` for `connection`.
fn aliased_on(state: &mut DomainState, name: &str, connection: u32, share: Fraction) {
    let n = named(name);
    let current = CatalogEngine::current(state, component(n)).unwrap();
    let mut request = catalog();
    request.revision_id = id(n + 3);
    request.prior_revision = Some(current.id);
    request.catalog = current.catalog;
    request.catalog.aliases.push(SourceAliasV1 {
        source: source(connection),
        original_id: format!("{name}-{connection}"),
    });
    request.ownership = OwnershipV1 {
        account_id: account(n),
        share,
    };
    request.origin = current.origin;
    let plan = CatalogEngine::set(state, &request).unwrap();
    apply(state, &plan);
}

/// The movement rows' balance of `value` USD on component `name` as of
/// `day`, as `report_of` numbers it, with receipt `n + 4`, which reports
/// complete posting-date coverage through `day`. That coverage lets the
/// balance exclude a leg dated after it.
fn covered_report(n: u32, name: &str, value: &str, day: &str) -> Vec<AuthoritativeRecordV1> {
    let mut records = report_of(n, name, ROWS, value, day);
    records.push(AuthoritativeRecordV1::ImportReceipt(
        serde_json::from_value(json!({
            "id": id::<RecordId>(n + 4),
            "source": source(ROWS),
            "adapter_version": "synthetic/1",
            "parser_version": "1",
            "requested_coverage": [],
            "reported_coverage": [{
                "scope": {"start": null, "end": day, "basis": "Posting"},
                "status": "Complete"
            }],
            "received_time": "2026-11-27T00:00:00Z",
            "result": "Complete",
            "cursor": {"state": "Absent"},
            "contents": []
        }))
        .unwrap(),
    ));
    records
}

/// Record the owner's observation `n` of component `name`'s `value` USD
/// at `share` as of `day`.
fn observed(state: &mut DomainState, n: u32, name: &str, value: &str, share: Fraction, day: &str) {
    let mut request = house(n);
    request.component = component(named(name));
    request.amount = usd(value);
    request.as_of = date(day);
    request.ownership_share = SourceValue::Known(share);
    record(state, &request);
}

/// Each component's unlisted ownership effects.
fn unlisted_effects(response: &PositionResponseV1) -> Vec<(ComponentId, u32)> {
    response
        .unlisted
        .iter()
        .map(|u| (u.component, u.ownership_effects))
        .collect()
}

/// The fixture transfer from C to J, as the position lists it: half the
/// 1,000.00 leaves the household.
fn c_to_j() -> OwnershipEffectV1 {
    OwnershipEffectV1 {
        association: id(C_TO_J),
        sending: component(C),
        receiving: component(J),
        amount: usd("1000.00"),
        sending_share: owned_share(1, 1),
        receiving_share: owned_share(1, 2),
        household_change: SourceValue::Known(usd("-500.00")),
    }
}

fn owned_share(numerator: i64, denominator: i64) -> Fraction {
    Fraction::new(numerator, denominator).unwrap()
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
    assert_eq!(response.selected_basis, vec![RecordId::from(house.id)]);
    assert_eq!(response.manual_assertions, vec![listing(&house)]);
    let explanation = PositionEngine::explain(&state, &basis(&state), component(H)).unwrap();
    let edges: Vec<_> = explanation
        .edges
        .iter()
        .map(|e| (e.from, e.to, e.relationship))
        .collect();
    assert!(edges.contains(&(
        RecordId::from(component(H)),
        house.id.into(),
        ExplanationRelationshipV1::Selected
    )));
    assert!(response.ownership_effects.is_empty());
}

#[test]
fn cur_024_3_unknown_ownership_not_counted() {
    let mut state = owned_world();
    let unknown = listed_observation(&ownership()["observations"], 3110, "house_share_unknown");
    assert_eq!(unknown.ownership_share, SourceValue::Unknown);
    record(&mut state, &unknown);
    let omitted = AggregateV1::KnownSubtotal {
        known: usd_money("10000.00"),
        omitted: vec![AggregateOmissionV1 {
            component: component(H),
            amount: SourceValue::Known(usd("400000.00")),
            evidence: vec![unknown.id.into()],
            reason: OmissionReasonV1::UnknownOwnership,
        }],
        obstructions: vec![AggregateObstructionV1::UnknownOwnership],
    };

    // The owner does not know the share, so H is left out even though its
    // catalog share is known. Its observation is still selected.
    let response = position(&state, &[C, H]);
    assert_eq!(response.selected_basis, vec![RecordId::from(unknown.id)]);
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
    assert_eq!(
        obstructions(&aggregate),
        vec![AggregateObstructionV1::UnknownOwnership]
    );
}

#[test]
fn cur_024_3_boundary_transfer_classified() {
    let fixture = ownership()["transfer"].clone();
    let before = fixture["before"].as_str().unwrap();
    let after = fixture["after"].as_str().unwrap();
    let mut state = owned_world();
    transfer(&mut state, J, TO_J, C_TO_J);

    // Before the transfer, C's 10,000.00 and half of J's 4,000.00 count,
    // and neither balance holds the transfer yet, so it is neither listed
    // nor counted.
    let response = position_on(&state, &[C, J], before);
    assert_eq!(response.aggregate, exact("12000.00"));
    assert!(response.ownership_effects.is_empty());
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 0), (component(J), 0)]
    );

    // After it, C holds 9,000.00 and half of J's 5,000.00 counts: half the
    // 1,000.00 left the household. Both balances hold the transfer, so C
    // counts it and nothing lists it.
    let response = position_on(&state, &[C, J], after);
    assert_eq!(response.aggregate, exact("11500.00"));
    assert!(response.ownership_effects.is_empty());
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 1), (component(J), 0)]
    );

    // The same transfer from C to B, both owned 1/1, stays inside the
    // household and adds no count.
    let mut state = owned_world();
    transfer(&mut state, B, TO_B, C_TO_B);
    let response = position_on(&state, &[C, B], after);
    assert_eq!(response.aggregate, exact("10000.00"));
    assert!(response.ownership_effects.is_empty());
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 0), (component(B), 0)]
    );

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

#[test]
fn cur_024_3_completed_transfers_are_counted() {
    let fixture = ownership()["transfer"].clone();
    let day = fixture["on"].as_str().unwrap();
    let after = fixture["after"].as_str().unwrap();
    let world = owned_world();
    let mut state = world.clone();
    // C sends J 2.00 500 times, 1,000.00 in all, each a transfer of its own.
    // Each transfer's legs and association commit together, 100 transfers
    // at a time.
    let transfers: Vec<_> = (0..500)
        .map(|k| {
            let base = 100_000 + 40 * k;
            let (sent, mut records) = recognition(&world, base, C, usd("-2.00"), day);
            let (received, receipt) = recognition(&world, base + 20, J, usd("2.00"), day);
            records.extend(receipt);
            records.push(linked(200_000 + k, sent, received));
            records
        })
        .collect();
    for chunk in transfers.chunks(100) {
        publish(&mut state, chunk.concat());
    }

    // Both balances hold every transfer, so the aggregate is the one
    // 1,000.00 transfer's, nothing is listed, and C counts all 500.
    let response = position_on(&state, &[C, J], after);
    assert_eq!(response.aggregate, exact("11500.00"));
    assert!(response.ownership_effects.is_empty());
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 500), (component(J), 0)]
    );
}

#[test]
fn cur_024_3_transfer_in_flight_is_listed() {
    let fixture = ownership()["transfer"].clone();
    let before = fixture["before"].as_str().unwrap();
    let after = fixture["after"].as_str().unwrap();
    let mut state = owned_world();
    aliased(&mut state, "C", owned_share(1, 1));
    aliased(&mut state, "J", owned_share(1, 2));
    transfer(&mut state, J, TO_J, C_TO_J);
    // C's balance is dated after the transfer, so it includes the sending
    // leg. J's is dated before it, and its source reports every posting
    // through that date, so it excludes the receiving leg.
    publish(&mut state, report_of(9100, "C", ROWS, "9000.00", after));
    publish(&mut state, covered_report(9200, "J", "4000.00", before));

    // The funds are in flight: the transfer is listed and not counted. Both
    // balances are selected, and the 1,000.00 J does not hold yet counts at
    // J's half share.
    let response = position_on(&state, &[C, J], after);
    assert_eq!(response.selected_basis, vec![id(9100), id(9200)]);
    assert_eq!(response.aggregate, exact("11500.00"));
    assert_eq!(response.ownership_effects, vec![c_to_j()]);
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 0), (component(J), 0)]
    );

    // Before the transfer, C's balance is its anchor, and neither balance
    // holds the transfer yet: it is neither listed nor counted.
    let response = position_on(&state, &[C, J], before);
    assert!(response.ownership_effects.is_empty());
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 0), (component(J), 0)]
    );
}

#[test]
fn cur_024_3_unknown_memberships_are_counted() {
    let fixture = ownership()["transfer"].clone();
    let before = fixture["before"].as_str().unwrap();
    let after = fixture["after"].as_str().unwrap();
    // J's balance before the transfer comes from S2, which no receipt
    // reports coverage for and which reports none of the transfer's rows,
    // so it leaves J's receiving leg unknown.
    let world = |c: Vec<AuthoritativeRecordV1>| {
        let mut state = owned_world();
        aliased(&mut state, "C", owned_share(1, 1));
        aliased_on(&mut state, "J", S2, owned_share(1, 2));
        transfer(&mut state, J, TO_J, C_TO_J);
        publish(&mut state, c);
        publish(&mut state, report_of(9200, "J", S2, "4000.00", before));
        state
    };

    // C's balance is dated after the transfer, so it includes the sending
    // leg. The funds are not in flight: C counts the pair and nothing lists
    // it.
    let state = world(report_of(9100, "C", ROWS, "9000.00", after));
    let response = position_on(&state, &[C, J], after);
    assert_eq!(response.selected_basis, vec![id(9100), id(9200)]);
    assert!(response.ownership_effects.is_empty());
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 1), (component(J), 0)]
    );

    // C's covered balance before the transfer excludes the sending leg. The
    // receiving leg is still unknown, so C counts the pair and nothing lists
    // it.
    let state = world(covered_report(9100, "C", "10000.00", before));
    let response = position_on(&state, &[C, J], after);
    assert_eq!(response.selected_basis, vec![id(9100), id(9200)]);
    assert!(response.ownership_effects.is_empty());
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 1), (component(J), 0)]
    );
}

#[test]
fn cur_024_manual_transfer_range_stays_narrow() {
    // C sends B 200.00 a day from 2026-11-02 through 2026-11-11, each a
    // transfer of its own, committed together.
    let mut world = owned_world();
    aliased(&mut world, "C", owned_share(1, 1));
    let transfers: Vec<_> = (0..10)
        .flat_map(|k| {
            let day = format!("2026-11-{:02}", k + 2);
            let base = 100_000 + 40 * k;
            let (sent, mut records) = recognition(&world, base, C, usd("-200.00"), &day);
            let (received, receipt) = recognition(&world, base + 20, B, usd("200.00"), &day);
            records.extend(receipt);
            records.push(linked(200_000 + k, sent, received));
            records
        })
        .collect();
    // C's balance of 8,600.00 and the owner's 1,400.00 for B, both as of
    // 2026-11-08, hold the first seven transfers.
    let day = "2026-11-08";
    let position = |balance: Vec<AuthoritativeRecordV1>| {
        let mut state = world.clone();
        publish(&mut state, transfers.clone());
        publish(&mut state, balance);
        observed(&mut state, 9400, "B", "1400.00", owned_share(1, 1), day);
        position_on(&state, &[C, B], "2026-11-30")
    };

    // B's observation excludes the three later transfers. C's balance has
    // no coverage, so it may hold them or not, and only they widen the
    // range.
    let response = position(report_of(9100, "C", ROWS, "8600.00", day));
    assert_eq!(response.selected_basis, vec![id(9100), id(9400)]);
    assert_eq!(
        response.aggregate,
        AggregateV1::Range {
            low: usd_money("10000.00"),
            high: usd_money("10600.00"),
        }
    );

    // C's covered balance excludes them too, so the total is exact.
    let response = position(covered_report(9100, "C", "8600.00", day));
    assert_eq!(response.aggregate, exact("10000.00"));
}

#[test]
fn cur_024_manual_observation_dates_transfer_legs() {
    let fixture = ownership()["transfer"].clone();
    let before = fixture["before"].as_str().unwrap();
    let on = fixture["on"].as_str().unwrap();
    let after = fixture["after"].as_str().unwrap();
    // C's covered balance after the transfer includes the sending leg, and
    // the owner observes J's `value` as of `day`.
    let world = |transfer: fn(&mut DomainState), value: &str, day: &str| {
        let mut state = owned_world();
        aliased(&mut state, "C", owned_share(1, 1));
        transfer(&mut state);
        publish(&mut state, covered_report(9100, "C", "9000.00", after));
        observed(&mut state, 9401, "J", value, owned_share(1, 2), day);
        state
    };
    let fixture_transfer: fn(&mut DomainState) = |state| transfer(state, J, TO_J, C_TO_J);

    // An observation on the transfer's own date includes J's leg. Both
    // amounts hold the transfer: nothing lists it, and C counts it.
    let state = world(fixture_transfer, "5000.00", on);
    let response = position_on(&state, &[C, J], after);
    assert_eq!(response.selected_basis, vec![id(9100), id(9401)]);
    assert_eq!(response.aggregate, exact("11500.00"));
    assert!(response.ownership_effects.is_empty());
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 1), (component(J), 0)]
    );

    // An observation the day before excludes J's leg. The funds are in
    // flight, so the position lists the pair.
    let state = world(fixture_transfer, "4000.00", before);
    let response = position_on(&state, &[C, J], after);
    assert_eq!(response.aggregate, exact("11500.00"));
    assert_eq!(response.ownership_effects, vec![c_to_j()]);
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 0), (component(J), 0)]
    );

    // J's leg has no known effective date, so no observation decides it,
    // and the 500.00 J's half would hold stays open.
    let unknown_receipt: fn(&mut DomainState) = |state| {
        let on = ownership()["transfer"]["on"].as_str().unwrap().to_owned();
        let sent = recognize(state, SENT, C, usd("-1000.00"), &on);
        let received = AuthoritativeRecordV1::FinancialLeg(FinancialLegV1 {
            id: id(TO_J),
            event_id: id(TO_J + 1),
            account_id: account(J),
            movement: usd("1000.00"),
            allocations: vec![],
            effective: TemporalValue::Unknown {
                original_text: "synthetic".into(),
            },
            posting: date(&on),
        });
        publish(state, vec![received, linked(C_TO_J, sent, id(TO_J))]);
    };
    let state = world(unknown_receipt, "4000.00", before);
    let response = position_on(&state, &[C, J], after);
    assert_eq!(
        response.aggregate,
        AggregateV1::Range {
            low: usd_money("11000.00"),
            high: usd_money("11500.00"),
        }
    );

    // The owner observes both C and J after the transfer, so both include
    // their legs: nothing lists the transfer, and C counts it.
    let mut state = owned_world();
    transfer(&mut state, J, TO_J, C_TO_J);
    observed(&mut state, 9400, "C", "9000.00", owned_share(1, 1), after);
    observed(&mut state, 9401, "J", "5000.00", owned_share(1, 2), after);
    let response = position_on(&state, &[C, J], after);
    assert_eq!(response.selected_basis, vec![id(9400), id(9401)]);
    assert_eq!(response.aggregate, exact("11500.00"));
    assert!(response.ownership_effects.is_empty());
    assert_eq!(
        unlisted_effects(&response),
        vec![(component(C), 1), (component(J), 0)]
    );
}

#[test]
fn cur_024_3_counts_need_both_components() {
    let after = ownership()["transfer"]["after"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut state = owned_world();
    transfer(&mut state, J, TO_J, C_TO_J);

    // C counts the transfer only beside J, the component it reaches.
    let both = position_on(&state, &[C, J], &after);
    assert_eq!(
        unlisted_effects(&both),
        vec![(component(C), 1), (component(J), 0)]
    );
    let alone = position_on(&state, &[C], &after);
    assert!(alone.ownership_effects.is_empty());
    assert_eq!(unlisted_effects(&alone), vec![(component(C), 0)]);
}

/// Loan M, interest expense I, fee expense F and interest income G, from
/// `loan-payments.json`. Checking C is the recognition fixture's account 10,
/// and opening equity is its account 50. The balance-kind tests above own the
/// name `M`, so mortgage M is `MORTGAGE` here.
const MORTGAGE: u32 = 1100;
const I: u32 = 1110;
const F: u32 = 1120;
const G: u32 = 1130;
const OPENING_EQUITY: u32 = 50;
/// The recognition fixture's expense account, which no portion names.
const OTHER_EXPENSE: u32 = 30;
/// An external EUR account.
const EURO: u32 = 1140;
/// An external USD asset, and a closed external USD liability.
const SAVINGS: u32 = 1150;
const CLOSED_LOAN: u32 = 1160;
/// Unresolved payments U, an `UnresolvedEquity` account.
const U: u32 = 1170;
/// The lender's posted balance of M, as S1's report.
const LENDER_BALANCE: u32 = 1180;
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
        "M" => MORTGAGE,
        "I" => I,
        "F" => F,
        "G" => G,
        "U" => U,
        other => panic!("unknown account {other}"),
    }
}

/// The account number of `id`.
fn ledger_of(id: AccountId) -> u32 {
    [
        C,
        MORTGAGE,
        I,
        F,
        G,
        OTHER_EXPENSE,
        OPENING_EQUITY,
        EURO,
        SAVINGS,
        U,
    ]
    .into_iter()
    .find(|&n| account(n) == id)
    .unwrap()
}

/// A fixture amount such as "-1000.00" in USD.
fn money(value: &Value) -> Amount {
    usd(value.as_str().unwrap())
}

/// The fixture portions `spec`, each amount in USD or `Unknown`.
fn fixture_portions(spec: &Value) -> LoanPortionsV1 {
    let amount = |value: &Value| match value.as_str().unwrap() {
        "Unknown" => LoanAmountV1::Unknown,
        _ => LoanAmountV1::Known(investments::money_of(money(value))),
    };
    LoanPortionsV1 {
        principal: amount(&spec["principal"]),
        interest: LoanInterestV1 {
            account: account(ledger(&spec["interest"]["account"])),
            amount: amount(&spec["interest"]["amount"]),
        },
        fees: spec["fees"]
            .as_array()
            .unwrap()
            .iter()
            .map(|fee| LoanFeeV1 {
                account: account(ledger(&fee["account"])),
                amount: investments::money_of(money(&fee["amount"])),
            })
            .collect(),
    }
}

/// Portions with a principal, interest on I and one fee on F for each of
/// `fees`, each amount in USD, or `Unknown` for `None`.
fn portions(principal: Option<&str>, interest: Option<&str>, fees: &[&str]) -> LoanPortionsV1 {
    let amount = |text: Option<&str>| {
        text.map_or(LoanAmountV1::Unknown, |t| LoanAmountV1::Known(usd_money(t)))
    };
    LoanPortionsV1 {
        principal: amount(principal),
        interest: LoanInterestV1 {
            account: account(I),
            amount: amount(interest),
        },
        fees: fees
            .iter()
            .map(|text| LoanFeeV1 {
                account: account(F),
                amount: usd_money(text),
            })
            .collect(),
    }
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
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::ObservationVersion(
            ObservationVersionV1 {
                id: id(n),
                revision: RevisionV1::first(id(n)),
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
                tombstone_of: None,
                content_digest: Digest([0; 32]),
            },
        ));
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::AddressedParseProduct(
            AddressedParseProductV1 {
                id: id(n + 1),
                product: ParseProductV1 {
                    source_version_id: id(n),
                    parser_id: "synthetic".into(),
                    parser_version: "1".into(),
                    facets: vec![MovementFacetV1 {
                        lineage_key: binding.facet,
                        kind,
                        amount: SourceValue::Known(amount),
                        temporal: date(day),
                    }],
                },
                balance_kinds: if kind == ObservationKind::Balance {
                    vec![BalanceFacetKindV1 {
                        facet: binding.facet,
                        kind: BalanceKindV1::Unknown,
                    }]
                } else {
                    vec![]
                },
            },
        ));
    binding
}

/// The binding of row `n` as `state` holds it.
fn bound(state: &DomainState, n: u32) -> SourceFacetBindingV1 {
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records().get(&id(n + 1))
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

/// The recognition fixture's monetary state with M, I, F, G and U from the
/// fixture, a EUR unit and the external EUR account. S1 reports M under its
/// lender alias.
fn payment_world() -> DomainState {
    let mut state = monetary_state();
    let euros = UnitDefinition {
        id: id::<UnitId>(EUR),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    };
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(730),
            revision: RevisionV1::first(id(730)),
            units: vec![euros.clone()],
        }));
    let index = state.accounting_mut().unwrap();
    index.units.insert(euros.id, euros);
    let mut requests = Vec::new();
    for spec in payments()["accounts"].as_array().unwrap() {
        let n = ledger(&spec["name"]);
        let origin = match spec["kind"].as_str().unwrap() {
            "Liability" => AccountOriginV1::External,
            "ExpenseFlow" => investments::control(ControlRoleV1::ExpenseFlow),
            "IncomeFlow" => investments::control(ControlRoleV1::IncomeFlow),
            "UnresolvedEquity" => investments::control(ControlRoleV1::UnresolvedEquity),
            other => panic!("unknown kind {other}"),
        };
        let mut request = investments::account(n, id::<UnitId>(1), origin);
        if spec["kind"] == "Liability" {
            request.catalog.account_class = AccountClass::Liability;
            request.catalog.normal_sign = NormalSign::Credit;
        }
        request.catalog.display_name = spec["display_name"].as_str().unwrap().into();
        if let Some(alias) = spec["lender_alias"].as_str() {
            request.catalog.aliases = vec![SourceAliasV1 {
                source: lender(),
                original_id: alias.into(),
            }];
        }
        requests.push(request);
    }
    requests.push(investments::account(
        EURO,
        id::<UnitId>(EUR),
        AccountOriginV1::External,
    ));
    requests.push(investments::account(
        SAVINGS,
        id::<UnitId>(1),
        AccountOriginV1::External,
    ));
    let mut closed = investments::account(CLOSED_LOAN, id::<UnitId>(1), AccountOriginV1::External);
    closed.catalog.account_class = AccountClass::Liability;
    closed.catalog.normal_sign = NormalSign::Credit;
    closed.catalog.lifecycle = Lifecycle::Closed;
    requests.push(closed);
    for request in requests {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        investments::commit_metadata(&mut state, &plan);
    }
    // Frozen entries name each account by its native path.
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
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
    let journal = if target == MORTGAGE {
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
    let terms = request.terms_mut();
    terms.postings[0].account_id = account(target);
    terms.postings[0].amount = journal;
    terms.postings[1].amount = journal.checked_neg().unwrap();
    for posting in &mut terms.postings {
        posting.effective = date(cutoff);
        posting.posting = date(cutoff);
    }
    terms.bookkeeping_date = date(cutoff);
    request.set_opening(OpeningBasisV1 {
        segment_id: id(n + 20),
        component_id: component(target),
        amount: balance.amount,
        cutoff: date(cutoff),
        evidence: balance,
        included_activity: vec![],
    });
    request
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
    let mut state = payment_world();
    for (name, n) in [("M", 1000), ("C", 1050)] {
        let opening = loan_opening(&mut state, name, n);
        let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
        state = admission::admitted(&state, &plan);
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
) -> LoanPaymentV1 {
    let fixture = payments();
    let spec = &fixture["payment"];
    let day = date(spec["date"].as_str().unwrap());
    let cash = bound(state, cash);
    let lender = lender.map(|n| bound(state, n));
    let mut adopted = interpretation();
    adopted.evidence = std::iter::once(&cash)
        .chain(&lender)
        .map(|b| b.observation.into())
        .collect();
    let leg =
        |k: u32, on: u32, movement: Amount, sources: Vec<SourceFacetBindingV1>| AdoptedLegV1 {
            leg: FinancialLegV1 {
                id: id::<LegId>(n + k),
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
            },
            sources,
        };
    let portions = fixture_portions(&spec["portions"]);
    let known = |value: LoanAmountV1| value.known().expect("a known portion");
    let mut postings = vec![
        (from, cash.amount),
        (MORTGAGE, known(portions.principal).amount()),
        (
            ledger_of(portions.interest.account),
            known(portions.interest.amount).amount(),
        ),
    ];
    for fee in &portions.fees {
        postings.push((ledger_of(fee.account), fee.amount.amount()));
    }
    let cash_leg = leg(2, from, cash.amount, vec![cash.clone()]);
    let principal_leg = leg(3, MORTGAGE, postings[1].1, lender.into_iter().collect());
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
    LoanPaymentV1 {
        id: id(n),
        loan: component(MORTGAGE),
        event: FinancialEventV1 {
            id: id(n + 1),
            legs: vec![cash_leg.leg.id, principal_leg.leg.id],
        },
        cash: cash_leg,
        principal_leg: Some(principal_leg),
        portions,
        unresolved_account: None,
        terms: RecognitionTermsV1 {
            recognition_id: id::<RecognitionId>(n + 4),
            lineage: id(n + 5),
            postings,
            bookkeeping_date: day.clone(),
            date_policy: DatePolicyReferenceV1 {
                identity: id(103),
                version: 1,
            },
        },
        interpretation: adopted,
        governing_policy: PolicyReferenceV1 {
            identity: id(104),
            version: 1,
        },
    }
}

/// The fixture payment from C, with no lender row.
fn fixture_payment(state: &DomainState) -> LoanPaymentV1 {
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
    let terms = request.terms_mut();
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
fn payment_position(state: &DomainState, names: &[&str]) -> PositionResponseV1 {
    payment_position_on(state, names, payments()["requested"].as_str().unwrap())
}

/// The position of the fixture accounts `names` on `day`.
fn payment_position_on(state: &DomainState, names: &[&str], day: &str) -> PositionResponseV1 {
    let scope = AccountScope {
        accounts: vec![],
        components: names
            .iter()
            .map(|name| component(ledger(&json!(name))))
            .collect(),
    };
    let mut read = basis(state);
    let TemporalValue::Date { civil, .. } = date(day) else {
        panic!("a civil date")
    };
    read.effective_scope.end = Some(civil);
    PositionEngine::query(state, &read, &scope).unwrap()
}

/// The anchored balance of the fixture account `name`, in journal sign.
fn anchored(state: &DomainState, name: &str) -> Amount {
    let response = payment_position(state, &[name]);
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
        .filter(|(_, amount)| amount.coefficient() != 0)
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
/// its amount.
fn posted_by(plan: &DecisionPlan) -> Vec<(u32, Amount)> {
    let recognition = only_recognition(plan);
    recognition
        .postings
        .iter()
        .map(|p| (ledger_of(p.account_id), p.amount))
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
            (C, usd("-1000.00")),
            (MORTGAGE, usd("700.00")),
            (I, usd("250.00")),
            (F, usd("50.00")),
        ]
    );
    let recognition = only_recognition(&plan);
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
    assert_eq!(record.loan, component(MORTGAGE));
    assert_eq!(record.recognition, request.terms.recognition_id);
    assert_eq!(record.cash.source, bound(&state, PAID));
    // With no lender row, the owner's adoption is the principal's authority.
    let principal = record.principal_leg.as_ref().unwrap();
    assert_eq!(principal.leg_id, id::<LegId>(PAYMENT + 3));
    assert_eq!(principal.source, None);
    assert_eq!(
        record.portions,
        portions(Some("700.00"), Some("250.00"), &["50.00"])
    );

    // After replay, M owes 9,300.00 and C holds 11,000.00. I and F hold the
    // interest and the fee, and no income account moves.
    let state = admission::admitted(&state, &plan);
    assert_eq!(anchored(&state, "M"), usd("-9300.00"));
    assert_eq!(anchored(&state, "C"), usd("11000.00"));
    assert_eq!(
        expenses(&state),
        vec![(I, usd("250.00")), (F, usd("50.00"))]
    );
}

#[test]
fn cur_024_loan_payment_refusals() {
    let state = opened();
    let valid = fixture_payment(&state);
    LoanEngine::recognize(&state, &valid).unwrap();
    let refuses = |state: &DomainState, request: &LoanPaymentV1, expected: Refusal| {
        let before = (
            state.through(),
            state.domain_digest(),
            state.records().clone(),
        );
        refusal::refuses(LoanEngine::recognize(state, request), expected);
        assert_eq!(
            (
                state.through(),
                state.domain_digest(),
                state.records().clone()
            ),
            before
        );
    };
    let mutated = |edit: &dyn Fn(&mut LoanPaymentV1)| {
        let mut r = valid.clone();
        edit(&mut r);
        r
    };
    // Names account `n` as the loan, with the principal on it.
    let as_loan = |r: &mut LoanPaymentV1, n: u32| {
        r.loan = component(n);
        r.principal_leg.as_mut().unwrap().leg.account_id = account(n);
        r.terms.postings[1].account_id = account(n);
    };
    // Pays nothing on the principal: interest takes its 700.00, and neither
    // a principal leg nor a loan posting remains.
    let unpaid = |r: &mut LoanPaymentV1| {
        r.portions.principal = LoanAmountV1::Known(usd_money("0.00"));
        r.portions.interest.amount = LoanAmountV1::Known(usd_money("950.00"));
        r.terms.postings[2].amount = usd("950.00");
        r.terms.postings.remove(1);
        r.principal_leg = None;
        r.event.legs.pop();
    };
    // A payment with no principal is accepted.
    LoanEngine::recognize(&state, &mutated(&|r| unpaid(r))).unwrap();
    // Set the interest or the fee, and its posting, to `amount`.
    let interest = |r: &mut LoanPaymentV1, amount: &str| {
        r.portions.interest.amount = LoanAmountV1::Known(usd_money(amount));
        r.terms.postings[2].amount = usd(amount);
    };
    let fee = |r: &mut LoanPaymentV1, amount: &str| {
        r.portions.fees[0].amount = usd_money(amount);
        r.terms.postings[3].amount = usd(amount);
    };
    let expected: [Refusal; 16] = [
        "unresolved_account".into(),
        "portions.fees".into(),
        "portions.interest".into(),
        "portions.interest".into(),
        "terms.postings".into(),
        "terms.postings".into(),
        "loan".into(),
        "loan".into(),
        ErrorClass::IncompleteBasis.into(),
        "unresolved_account".into(),
        ErrorClass::PrecisionOrOverflow.into(),
        ErrorClass::PrecisionOrOverflow.into(),
        "principal_leg".into(),
        "principal_leg".into(),
        "loan".into(),
        "id".into(),
    ];
    let cases = [
        // Portions of 700.00, 250.00 and 40.00 leave 10.00 of the payment
        // unexplained. A negative fee offsets a larger principal.
        mutated(&|r| fee(r, "40.00")),
        mutated(&|r| {
            r.portions.principal = LoanAmountV1::Known(usd_money("800.00"));
            r.terms.postings[1].amount = usd("800.00");
            fee(r, "-50.00");
            r.principal_leg.as_mut().unwrap().leg.movement = usd("800.00");
        }),
        // Interest sent to income account G, and to checking C.
        mutated(&|r| {
            r.portions.interest.account = account(G);
            r.terms.postings[2].account_id = account(G);
        }),
        mutated(&|r| r.portions.interest.account = account(C)),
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
        // A principal dated 2026-10-31, at M's opening cutoff.
        mutated(&|r| {
            let leg = &mut r.principal_leg.as_mut().unwrap().leg;
            leg.effective = date("2026-10-31");
            leg.posting = date("2026-10-31");
            r.terms.postings[1].effective = date("2026-10-31");
            r.terms.postings[1].posting = date("2026-10-31");
        }),
        // An unknown interest with no unresolved account to take it.
        mutated(&|r| r.portions.interest.amount = LoanAmountV1::Unknown),
        // Interest and a fee beyond USD's exponent that still sum to the
        // payment.
        mutated(&|r| {
            interest(r, "250.001");
            fee(r, "49.999");
        }),
        // The same interest and fee on one expense account, posted as one
        // 300.00 that fits the exponent.
        mutated(&|r| {
            interest(r, "250.001");
            r.portions.fees[0] = LoanFeeV1 {
                account: account(I),
                amount: usd_money("49.999"),
            };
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
        }),
        // A reused ID.
        mutated(&|r| r.id = LoanPaymentId::new(component(MORTGAGE).uuid()).unwrap()),
    ];
    for (bad, refusal) in cases.iter().zip(expected) {
        refuses(&state, bad, refusal);
    }

    // A cash leg on M itself, on internal account I, in EUR, and one that
    // is not an outflow.
    let mut rows = state.clone();
    for (n, on, value, field) in [
        (1220, MORTGAGE, usd("-1000.00"), "cash.leg.account_id"),
        (1230, I, usd("-1000.00"), "account_id"),
        (1240, EURO, decimal("-1000.00", EUR), "cash.leg.movement"),
        (1250, C, usd("1000.00"), "unresolved_account"),
    ] {
        row(&mut rows, n, ObservationKind::Movement, value, "2026-11-15");
        let payment = loan_payment(&rows, PAYMENT, n, on, None);
        refuses(&rows, &payment, field.into());
    }

    // A cash row that an ordinary adoption already binds.
    let mut adoption = posted(bound(&state, PAID), 1400, OTHER_EXPENSE);
    for item in &mut adoption.legs {
        item.leg.effective = date("2026-11-15");
        item.leg.posting = date("2026-11-15");
    }
    let terms = adoption.terms_mut();
    terms.bookkeeping_date = date("2026-11-15");
    for posting in &mut terms.postings {
        posting.effective = date("2026-11-15");
        posting.posting = date("2026-11-15");
    }
    let adopted = admission::admitted(
        &state,
        &RecognitionEngine::adopt(&state, &adoption).unwrap(),
    );
    refuses(&adopted, &fixture_payment(&adopted), "sources".into());
}

#[test]
fn cur_024_4_loan_liability_sign() {
    let mut state = payment_world();
    // The opening credits M by 10,000.00 against opening equity.
    let opening = loan_opening(&mut state, "M", 1000);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    assert_eq!(
        posted_by(&plan),
        vec![
            (MORTGAGE, usd("-10000.00")),
            (OPENING_EQUITY, usd("10000.00"))
        ]
    );
    state = admission::admitted(&state, &plan);
    let opening = loan_opening(&mut state, "C", 1050);
    state = admission::admitted(&state, &RecognitionEngine::adopt(&state, &opening).unwrap());
    assert_eq!(anchored(&state, "M"), usd("-10000.00"));
    assert!(expenses(&state).is_empty());

    // The payment leaves 9,300.00 owed.
    cash_row(&mut state);
    let plan = LoanEngine::recognize(&state, &fixture_payment(&state)).unwrap();
    state = admission::admitted(&state, &plan);
    assert_eq!(anchored(&state, "M"), usd("-9300.00"));
    assert_eq!(
        expenses(&state),
        vec![(I, usd("250.00")), (F, usd("50.00"))]
    );

    // The lender's 40.00 interest charge, adopted as ordinary activity,
    // raises it to 9,340.00 owed.
    let charge = interest_charge(&mut state, 1500);
    let plan = RecognitionEngine::adopt(&state, &charge).unwrap();
    assert_eq!(
        posted_by(&plan),
        vec![(MORTGAGE, usd("-40.00")), (I, usd("40.00"))]
    );
    state = admission::admitted(&state, &plan);
    assert_eq!(anchored(&state, "M"), usd("-9340.00"));

    // C holds 11,000.00 and M owes 9,340.00, so together they are exactly
    // 1,660.00. No income account has moved.
    let response = payment_position(&state, &["C", "M"]);
    let AggregateV1::Exact(total) = response.aggregate else {
        panic!("an exact aggregate, not {:?}", response.aggregate)
    };
    assert_eq!(total, usd_money("1660.00"));
    assert_eq!(
        expenses(&state),
        vec![(I, usd("290.00")), (F, usd("50.00"))]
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
    let batch = admission::planned(&state, &plan).batch;

    // A record that moves an amount or an account between portions is
    // refused.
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
        admission::candidate(&state, records, batch.clone())
    };
    // Each edit, and the field replay names when it refuses it.
    type Edit<'a> = (&'a dyn Fn(&mut LoanPaymentRecordV1), &'static str);
    let edits: [Edit<'_>; 3] = [
        // Interest and fee trade accounts.
        (
            &|p| {
                p.portions.interest.account = account(F);
                p.portions.fees[0].account = account(I);
            },
            "terms.postings",
        ),
        // The principal reads as interest.
        (
            &|p| {
                p.portions.principal = LoanAmountV1::Known(usd_money("0.00"));
                p.portions.interest.amount = LoanAmountV1::Known(usd_money("950.00"));
            },
            "principal_leg",
        ),
        // 10.00 of interest moves to the fee.
        (
            &|p| {
                p.portions.interest.amount = LoanAmountV1::Known(usd_money("260.00"));
                p.portions.fees[0].amount = usd_money("40.00");
            },
            "terms.postings",
        ),
    ];
    for (edit, field) in edits {
        admission::rejected(&state, &changed(edit), field);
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
    interest.original.amount = interest
        .original
        .amount
        .checked_add(&fee, "amount")
        .unwrap();
    let total = interest.native_coefficient.parse::<i128>().unwrap() + fee_native;
    interest.native_coefficient = total.to_string();
    let c = admission::candidate(&state, plan.records.clone(), investments::rebound(feeless));
    admission::rejected(&state, &c, ErrorClass::InvalidReference);

    // The commit as planned replays.
    let paid =
        admission::admit(&state, &admission::candidate(&state, plan.records, batch)).unwrap();
    assert_eq!(anchored(&paid, "M"), usd("-9300.00"));

    // A correction of the payment's recognition is refused, and so is a
    // segment replacement of M whose closure includes it.
    let original = request.terms.recognition_id;
    let Some(AuthoritativeRecordV1::Recognition(recognition)) =
        paid.records().get(&RecordId::from(original))
    else {
        panic!("the payment's recognition")
    };
    let mut again = recognition.clone();
    again.id = id::<RecognitionId>(1700);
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
        identity: id(104),
        version: 1,
    };
    let head = (paid.through(), paid.domain_digest());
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
    let terms = opening.terms_mut();
    for posting in &mut terms.postings {
        posting.effective = cutoff.clone();
        posting.posting = cutoff.clone();
    }
    terms.bookkeeping_date = cutoff.clone();
    opening.opening_mut().cutoff = cutoff;
    let replacement = SegmentReplacementV1 {
        prior_segment: id(1020),
        opening,
        approved_accounts: vec![account(MORTGAGE)],
        backfill: SegmentBackfillV1::Movements(MovementBackfillV1 {
            movements: vec![],
            transfers: vec![],
            reemissions: vec![ReemissionV1 {
                id: id(1760),
                original,
                replacement: again,
            }],
        }),
    };
    match SegmentEngine::replace(&earlier, &replacement) {
        Err(error) => unsupported(error),
        Ok(preview) => panic!("a segment replacement was not refused: {preview:?}"),
    }
    assert_eq!((paid.through(), paid.domain_digest()), head);
}

/// The fixture's unknown-split payment from C, as request `PAYMENT`. Its
/// interest is unknown, and so is its principal unless `principal` states
/// it. The unknown rest of the payment posts to U on the cash leg's dates.
fn unresolved_payment(state: &DomainState, principal: Option<&str>) -> LoanPaymentV1 {
    unknown_split(fixture_payment(state), principal)
}

/// The known payment `request` with the fixture's unknown split, as
/// `unresolved_payment` describes.
fn unknown_split(mut request: LoanPaymentV1, principal: Option<&str>) -> LoanPaymentV1 {
    let fixture = payments();
    let spec = &fixture["unknown_payment"];
    request.portions = fixture_portions(&spec["portions"]);
    let unresolved = account(ledger(&spec["unresolved_account"]));
    request.unresolved_account = Some(unresolved);
    let mut rest = request.cash.leg.movement.checked_neg().unwrap();
    let mut postings = vec![request.terms.postings[0].clone()];
    match principal {
        Some(text) => {
            let amount = usd(text);
            request.portions.principal = LoanAmountV1::Known(usd_money(text));
            request.principal_leg.as_mut().unwrap().leg.movement = amount;
            let mut posting = request.terms.postings[1].clone();
            posting.amount = amount;
            postings.push(posting);
            rest = rest
                .checked_add(&amount.checked_neg().unwrap(), "amount")
                .unwrap();
        }
        None => {
            request.principal_leg = None;
            request.event.legs.pop();
        }
    }
    let mut posting = request.terms.postings[2].clone();
    posting.account_id = unresolved;
    posting.amount = rest;
    postings.push(posting);
    request.terms.postings = postings;
    request
}

/// The fixture's unknown-split payment with the owner's stated principal of
/// 700.00 and unknown interest.
fn stated_payment(state: &DomainState) -> LoanPaymentV1 {
    let fixture = payments();
    let principal = fixture["unknown_payment"]["known_principal"].as_str();
    unresolved_payment(state, principal)
}

#[test]
fn cur_024_1_unknown_payment_never_reduces_principal() {
    let state = opened();
    let request = unresolved_payment(&state, None);
    let plan = LoanEngine::recognize(&state, &request).unwrap();
    // The cash leaves C, and the whole payment waits on U. M does not move.
    assert_eq!(
        posted_by(&plan),
        vec![(C, usd("-1000.00")), (U, usd("1000.00"))]
    );
    let record = payment_record(&plan);
    assert_eq!(record.principal_leg, None);
    assert_eq!(
        record.unresolved,
        Some(LoanUnresolvedPortionV1 {
            account: account(U),
            amount: usd_money("1000.00"),
        })
    );
    assert_eq!(record.portions, portions(None, None, &[]));

    // After replay M still owes 10,000.00 and C holds 11,000.00.
    let state = admission::admitted(&state, &plan);
    assert_eq!(anchored(&state, "M"), usd("-10000.00"));
    assert_eq!(anchored(&state, "C"), usd("11000.00"));
    assert!(expenses(&state).is_empty());

    // On 2026-11-28 M's position says an unresolved payment affects it, and
    // the aggregate counts C alone.
    let response = payment_position(&state, &["M"]);
    assert_eq!(
        codes(&response),
        vec![MissingInputV1::UnresolvedLoanPayment]
    );
    let response = payment_position(&state, &["C", "M"]);
    assert_eq!(
        codes(&response),
        vec![MissingInputV1::UnresolvedLoanPayment]
    );
    let AggregateV1::KnownSubtotal {
        known,
        omitted,
        obstructions: reasons,
    } = &response.aggregate
    else {
        panic!("a known subtotal, not {:?}", response.aggregate)
    };
    assert_eq!(*known, usd_money("11000.00"));
    let [omission] = omitted.as_slice() else {
        panic!("one omission")
    };
    assert_eq!(omission.component, component(MORTGAGE));
    assert_eq!(omission.reason, OmissionReasonV1::UnresolvedLoanPayment);
    assert_eq!(
        reasons,
        &vec![AggregateObstructionV1::UnresolvedLoanPayment]
    );

    // Before the payment's date, M's anchored balance decides it as usual.
    let response = payment_position_on(&state, &["M"], "2026-11-14");
    assert!(codes(&response).is_empty());
    assert_eq!(response.aggregate, exact("-10000.00"));

    // Paid from savings, which has no opening, with the cash dated by an
    // instant rather than a civil date, the payment may fall on any day, so
    // it still affects M. The date policy converts instants at UTC, so the
    // payment commits.
    let mut state = opened();
    let utc = DateConversionV1::Instants(InstantConversionV1::FixedOffset(FixedOffsetV1 {
        offset: "+00:00".into(),
    }));
    let Some(AuthoritativeRecordV1::DateConversionPolicy(policy)) =
        state.records_mut().get_mut(&id(103))
    else {
        panic!("the date policy")
    };
    policy.conversion = utc;
    row(
        &mut state,
        1260,
        ObservationKind::Movement,
        usd("-1000.00"),
        "2026-11-15",
    );
    let mut request = unknown_split(loan_payment(&state, PAYMENT, 1260, SAVINGS, None), None);
    let at = instant("2026-11-15T12:00:00Z");
    request.cash.leg.effective = at.clone();
    request.cash.leg.posting = at.clone();
    for posting in &mut request.terms.postings {
        posting.effective = at.clone();
        posting.posting = at.clone();
    }
    let state = admission::admitted(&state, &LoanEngine::recognize(&state, &request).unwrap());
    let response = payment_position(&state, &["M"]);
    assert_eq!(
        codes(&response),
        vec![MissingInputV1::UnresolvedLoanPayment]
    );
    assert_eq!(
        obstructions(&response.aggregate),
        vec![AggregateObstructionV1::UnresolvedLoanPayment]
    );

    // A known principal of the whole payment leaves nothing unknown, so an
    // unknown interest is refused.
    let state = opened();
    let mut whole = unresolved_payment(&state, Some("1000.00"));
    assert_eq!(whole.terms.postings[2].amount.coefficient(), 0);
    whole.terms.postings.pop();
    let before = (
        state.through(),
        state.domain_digest(),
        state.records().clone(),
    );
    refusal::refuses(LoanEngine::recognize(&state, &whole), "unresolved_account");
    assert_eq!(
        (
            state.through(),
            state.domain_digest(),
            state.records().clone()
        ),
        before
    );
}

#[test]
fn cur_024_1_known_principal_unknown_interest() {
    let state = opened();
    let plan = LoanEngine::recognize(&state, &stated_payment(&state)).unwrap();
    assert_eq!(
        posted_by(&plan),
        vec![
            (C, usd("-1000.00")),
            (MORTGAGE, usd("700.00")),
            (U, usd("300.00")),
        ]
    );
    let record = payment_record(&plan);
    assert_eq!(
        record.unresolved,
        Some(LoanUnresolvedPortionV1 {
            account: account(U),
            amount: usd_money("300.00"),
        })
    );
    assert_eq!(
        record.portions.interest.amount,
        LoanAmountV1::Unknown,
        "the interest stays unknown"
    );

    // Replay refuses a record that drops the unresolved entry or names
    // another amount.
    let batch = admission::planned(&state, &plan).batch;
    // Each edit, and the field replay names when it refuses it.
    type Edit<'a> = (&'a dyn Fn(&mut LoanPaymentRecordV1), &'static str);
    let edits: [Edit<'_>; 2] = [
        (&|p| p.unresolved = None, "unresolved_account"),
        (
            &|p| p.unresolved.as_mut().unwrap().amount = usd_money("250.00"),
            "records",
        ),
    ];
    for (edit, field) in edits {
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
        admission::rejected(
            &state,
            &admission::candidate(&state, records, batch.clone()),
            field,
        );
    }

    // M owes 9,300.00, and its position still says an unresolved payment
    // affects it.
    let state = admission::admitted(&state, &plan);
    assert_eq!(anchored(&state, "M"), usd("-9300.00"));
    let response = payment_position(&state, &["M"]);
    assert_eq!(
        codes(&response),
        vec![MissingInputV1::UnresolvedLoanPayment]
    );
    assert_eq!(
        obstructions(&response.aggregate),
        vec![AggregateObstructionV1::UnresolvedLoanPayment]
    );
}

#[test]
fn cur_024_unresolved_payment_with_lender_balance() {
    let mut state = opened();
    let plan = LoanEngine::recognize(&state, &stated_payment(&state)).unwrap();
    state = admission::admitted(&state, &plan);
    let fixture = payments();
    let spec = &fixture["lender_balance"];
    let day = spec["as_of"].as_str().unwrap();
    // Without the lender's balance, M's anchored balance decides it.
    let response = payment_position_on(&state, &["M"], day);
    assert_eq!(
        codes(&response),
        vec![MissingInputV1::UnresolvedLoanPayment]
    );

    // S1 reports M's posted balance through M's alias.
    assert_eq!(day, LOAN_DAY);
    let kind: BalanceKindV1 = serde_json::from_value(spec["kind"].clone()).unwrap();
    assert_eq!(kind, BalanceKindV1::Posted);
    publish(
        &mut state,
        lender_report(LENDER_BALANCE, spec["amount"].as_str().unwrap(), kind),
    );
    let response = payment_position_on(&state, &["M"], day);
    assert_eq!(response.selected_basis, vec![id(LENDER_BALANCE)]);
    assert!(!codes(&response).contains(&MissingInputV1::UnresolvedLoanPayment));
    assert_eq!(response.aggregate, exact("-9300.00"));
}

#[test]
fn cur_024_unresolved_account_refusals() {
    let state = opened();
    let valid = stated_payment(&state);
    LoanEngine::recognize(&state, &valid).unwrap();
    let mutated = |base: &LoanPaymentV1, edit: &dyn Fn(&mut LoanPaymentV1)| {
        let mut r = base.clone();
        edit(&mut r);
        r
    };
    let known = fixture_payment(&state);
    let fields = [
        "unresolved_account",
        "unresolved_account",
        "unresolved_account",
        "terms.postings",
        "terms.postings",
        "principal_leg",
    ];
    let cases = [
        // An `ExpenseFlow` account named as the unresolved account.
        mutated(&valid, &|r| {
            r.unresolved_account = Some(account(OTHER_EXPENSE));
            r.terms.postings[2].account_id = account(OTHER_EXPENSE);
        }),
        // A fully known payment that names U.
        mutated(&known, &|r| r.unresolved_account = Some(account(U))),
        // An unknown interest whose rest posts to U with no unresolved
        // account named, and one that names U but posts the rest elsewhere.
        mutated(&valid, &|r| r.unresolved_account = None),
        mutated(&valid, &|r| {
            r.terms.postings[2].account_id = account(OTHER_EXPENSE)
        }),
        // U takes less than the unknown rest, and M more than its
        // principal.
        mutated(&valid, &|r| {
            r.terms.postings[1].amount = usd("750.00");
            r.terms.postings[2].amount = usd("250.00");
        }),
        // An unknown principal that keeps its principal leg, with the whole
        // payment on U.
        mutated(&valid, &|r| {
            r.portions.principal = LoanAmountV1::Unknown;
            r.terms.postings.remove(1);
            r.terms.postings[1].amount = usd("1000.00");
        }),
    ];
    for (bad, field) in cases.iter().zip(fields) {
        let before = (
            state.through(),
            state.domain_digest(),
            state.records().clone(),
        );
        refusal::refuses(LoanEngine::recognize(&state, bad), field);
        assert_eq!(
            (
                state.through(),
                state.domain_digest(),
                state.records().clone()
            ),
            before
        );
    }

    // An all-unknown payment from the EUR account, whose whole payment
    // posts to a EUR `UnresolvedEquity` account. No known portion ties the
    // cash to the loan's unit.
    const EURO_UNRESOLVED: u32 = 1190;
    let mut euros = state.clone();
    let request = investments::account(
        EURO_UNRESOLVED,
        id::<UnitId>(EUR),
        investments::control(ControlRoleV1::UnresolvedEquity),
    );
    let plan = CatalogEngine::set(&euros, &request).unwrap();
    investments::commit_metadata(&mut euros, &plan);
    for mapping in euros.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let n = 1240;
    row(
        &mut euros,
        n,
        ObservationKind::Movement,
        decimal("-1000.00", EUR),
        "2026-11-15",
    );
    let mut bad = unknown_split(loan_payment(&euros, PAYMENT, n, EURO, None), None);
    bad.unresolved_account = Some(account(EURO_UNRESOLVED));
    bad.terms.postings[1].account_id = account(EURO_UNRESOLVED);
    bad.terms.postings[1].amount = decimal("1000.00", EUR);
    let before = (
        euros.through(),
        euros.domain_digest(),
        euros.records().clone(),
    );
    refusal::refuses(LoanEngine::recognize(&euros, &bad), "cash.leg.movement");
    assert_eq!(
        (
            euros.through(),
            euros.domain_digest(),
            euros.records().clone()
        ),
        before
    );
}

/// The first ID of the payment that resolves another, and of its
/// correction revision.
const RESOLVED: u32 = 1400;
const RESOLUTION: u32 = 1450;

/// A known payment `request` of `principal`, which the principal leg moves M
/// by, `interest` on its account and each fee on its account, each posting
/// after the cash in that order.
fn split(
    mut request: LoanPaymentV1,
    principal: &str,
    interest: (u32, &str),
    fees: &[(u32, &str)],
) -> LoanPaymentV1 {
    let charges: Vec<_> = std::iter::once(interest)
        .chain(fees.iter().copied())
        .collect();
    request.terms.postings.truncate(2 + charges.len());
    request.terms.postings[1].amount = usd(principal);
    for (&(on, text), posting) in charges.iter().zip(&mut request.terms.postings[2..]) {
        posting.account_id = account(on);
        posting.amount = usd(text);
    }
    request.portions = LoanPortionsV1 {
        principal: LoanAmountV1::Known(usd_money(principal)),
        interest: LoanInterestV1 {
            account: account(interest.0),
            amount: LoanAmountV1::Known(usd_money(interest.1)),
        },
        fees: fees
            .iter()
            .map(|&(on, text)| LoanFeeV1 {
                account: account(on),
                amount: usd_money(text),
            })
            .collect(),
    };
    request.principal_leg.as_mut().unwrap().leg.movement = usd(principal);
    request
}

/// The correction that replaces the recognition of the committed payment
/// `paid` with the one the fresh payment `payment` derives, once the paid
/// recognition no longer binds its facts.
fn resolution(
    state: &DomainState,
    paid: &LoanPaymentV1,
    payment: LoanPaymentV1,
) -> (CorrectionV1, LoanPaymentV1) {
    let original = paid.terms.recognition_id;
    let mut released = state.clone();
    let Some(AuthoritativeRecordV1::Recognition(r)) =
        released.records_mut().get_mut(&RecordId::from(original))
    else {
        panic!("the paid recognition")
    };
    r.evidence_allocations.clear();
    let AccountingIntent::Recognitions(replacement) = LoanEngine::recognize(&released, &payment)
        .unwrap()
        .accounting
    else {
        panic!("a recognition")
    };
    let correction = CorrectionV1 {
        active_recognition: original,
        replacement,
        remapping: vec![],
        reason: "Synthetic resolution of the payment's split".into(),
    };
    (correction, payment)
}

/// Plan the resolution `(request, payment)` as revision `n`.
fn resolve(
    state: &DomainState,
    n: u32,
    (request, payment): &(CorrectionV1, LoanPaymentV1),
) -> Result<DecisionPlan, EngineError> {
    CorrectionEngine::resolve_loan_payment(state, id(n), request, payment)
}

#[test]
fn cur_024_1_unresolved_portion_resolved() {
    // Two payments from C leave their whole split unknown, so U holds
    // 2,000.00 and M still owes 10,000.00.
    let mut state = opened();
    const SECOND_ROW: u32 = 1220;
    const SECOND: u32 = 1500;
    row(
        &mut state,
        SECOND_ROW,
        ObservationKind::Movement,
        usd("-1000.00"),
        "2026-11-15",
    );
    let first = unresolved_payment(&state, None);
    state = admission::admitted(&state, &LoanEngine::recognize(&state, &first).unwrap());
    let second = unknown_split(loan_payment(&state, SECOND, SECOND_ROW, C, None), None);
    state = admission::admitted(&state, &LoanEngine::recognize(&state, &second).unwrap());
    assert_eq!(anchored(&state, "M"), usd("-10000.00"));

    // The owner states the first payment's split: 700.00 principal, 250.00
    // interest and a 50.00 fee. The plan retires the payment for a new one
    // through a leg correction and reverses the old recognition.
    let correction = resolution(
        &state,
        &first,
        loan_payment(&state, RESOLVED, PAID, C, None),
    );
    let plan = resolve(&state, RESOLUTION, &correction).unwrap();
    let AuthoritativeRecordV1::RecognitionCorrectionRevision(revision) = &plan.records[0] else {
        panic!("a correction revision first")
    };
    assert_eq!(
        revision.remap_disposition,
        RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::LoanPayment(
            ReplacedLoanPaymentV1 {
                retired: id(PAYMENT),
                replacement: id(RESOLVED)
            }
        ))
    );
    assert_eq!(
        plan.accounting,
        AccountingIntent::Corrections(vec![correction.0.clone()])
    );
    let record = payment_record(&plan);
    assert_eq!(record.unresolved, None);
    assert_eq!(
        record.portions,
        portions(Some("700.00"), Some("250.00"), &["50.00"])
    );

    // After replay M owes 9,300.00, U holds the second payment alone, and I
    // and F hold the first payment's interest and fee. The retired payment
    // record stays as it was.
    let retired = state.records().get(&id(PAYMENT)).cloned();
    state = admission::admitted(&state, &plan);
    assert_eq!(state.records().get(&id(PAYMENT)).cloned(), retired);
    assert_eq!(anchored(&state, "M"), usd("-9300.00"));
    assert_eq!(anchored(&state, "C"), usd("10000.00"));
    assert_eq!(
        expenses(&state),
        vec![(I, usd("250.00")), (F, usd("50.00"))]
    );
    assert_eq!(
        investments::balances(&state).get(&account(U)),
        Some(&usd("1000.00"))
    );

    // The second payment is still unresolved, so M's position still says so.
    let response = payment_position(&state, &["C", "M"]);
    assert_eq!(
        codes(&response),
        vec![MissingInputV1::UnresolvedLoanPayment]
    );
    assert_eq!(
        obstructions(&response.aggregate),
        vec![AggregateObstructionV1::UnresolvedLoanPayment]
    );

    // Once the owner resolves the second payment too, the position lists no
    // unresolved payment and the aggregate counts M again.
    let correction = resolution(
        &state,
        &second,
        loan_payment(&state, SECOND + 50, SECOND_ROW, C, None),
    );
    state = admission::admitted(&state, &resolve(&state, SECOND + 90, &correction).unwrap());
    assert_eq!(anchored(&state, "M"), usd("-8600.00"));
    assert!(
        investments::balances(&state)
            .get(&account(U))
            .is_none_or(|amount| amount.coefficient() == 0)
    );
    let response = payment_position(&state, &["M"]);
    assert!(codes(&response).is_empty());
    assert_eq!(response.aggregate, exact("-8600.00"));
    let response = payment_position(&state, &["C", "M"]);
    assert!(codes(&response).is_empty());
    assert_eq!(response.aggregate, exact("1400.00"));
}

#[test]
fn cur_024_loan_payment_resolution_refusals() {
    // The owner stated a principal of 700.00, so 300.00 of interest is
    // unresolved.
    let state = opened();
    let stated = stated_payment(&state);
    let state = admission::admitted(&state, &LoanEngine::recognize(&state, &stated).unwrap());
    let fresh = || loan_payment(&state, RESOLVED, PAID, C, None);
    let valid = resolution(&state, &stated, fresh());
    resolve(&state, RESOLUTION, &valid).unwrap();

    let refused = |correction: &(CorrectionV1, LoanPaymentV1), expected: Refusal| {
        let before = (
            state.through(),
            state.domain_digest(),
            state.records().clone(),
        );
        refusal::refuses(resolve(&state, RESOLUTION, correction), expected);
        assert_eq!(
            (
                state.through(),
                state.domain_digest(),
                state.records().clone()
            ),
            before
        );
    };
    // New amounts that sum to 290.00 rather than the unresolved 300.00.
    let short = split(fresh(), "700.00", (I, "240.00"), &[(F, "50.00")]);
    refused(&(valid.0.clone(), short), "unresolved_account".into());
    let later = {
        let mut later = fresh();
        let day = date("2026-11-16");
        let principal = later.principal_leg.as_mut().unwrap();
        for leg in [&mut later.cash.leg, &mut principal.leg] {
            leg.effective = day.clone();
            leg.posting = day.clone();
        }
        for posting in &mut later.terms.postings {
            posting.effective = day.clone();
            posting.posting = day.clone();
        }
        later
    };
    for (bad, field) in [
        // The stated principal changes.
        (
            split(fresh(), "650.00", (I, "300.00"), &[(F, "50.00")]),
            "portions",
        ),
        // The interest moves to another expense account.
        (
            split(fresh(), "700.00", (OTHER_EXPENSE, "300.00"), &[]),
            "portions",
        ),
        // The interest stays unknown.
        (unknown_split(fresh(), Some("700.00")), "portions"),
        // The cash leg moves to another day.
        (later, "cash.leg.effective"),
    ] {
        refused(&resolution(&state, &stated, bad), field.into());
    }
    // An answer for an organization record, when no leg carries one.
    let mut remapped = valid.clone();
    remapped.0.remapping = vec![OrganizationRemapV1::Assignment(AssignmentRemapV1 {
        supersedes: id(1490),
        values: vec![],
    })];
    refused(&remapped, ErrorClass::UnsupportedVersion.into());

    // Every other correction route still refuses the payment.
    let unsupported = |error: EngineError| assert_eq!(error.class, ErrorClass::UnsupportedVersion);
    unsupported(CorrectionEngine::correct_durable(&state, id(RESOLUTION), &valid.0).unwrap_err());
    // A payment with nothing to resolve is refused at the field naming it.
    let nothing = |result: Result<DecisionPlan, EngineError>, payment: LoanPaymentId| {
        let error = refusal::refuses(result, "active_recognition");
        assert_eq!(
            (error.class, error.next_action),
            (ErrorClass::InvalidReference, SafeNextAction::CorrectInput)
        );
        assert_eq!(error.affected_scope, vec![RecordId::from(payment)]);
    };

    // A known payment has nothing to resolve.
    let paid = opened();
    let known = fixture_payment(&paid);
    let paid = admission::admitted(&paid, &LoanEngine::recognize(&paid, &known).unwrap());
    let correction = resolution(&paid, &known, loan_payment(&paid, RESOLVED, PAID, C, None));
    nothing(resolve(&paid, RESOLUTION, &correction), known.id);

    // Once resolved, the new payment has nothing to resolve, and the
    // retired one is no longer live.
    let resolved = admission::admitted(&state, &resolve(&state, RESOLUTION, &valid).unwrap());
    let mut again = valid.clone();
    again.0.active_recognition = valid.1.terms.recognition_id;
    let replacement = &mut again.0.replacement[0];
    replacement.id = id::<RecognitionId>(1460);
    for (posting, n) in replacement.postings.iter_mut().zip(1461..) {
        posting.id = id(n);
    }
    nothing(resolve(&resolved, 1470, &again), valid.1.id);
    again.0.active_recognition = stated.terms.recognition_id;
    refusal::refuses(resolve(&resolved, 1470, &again), "active_recognition");
}

#[test]
fn cur_024_loan_payment_resolution_replay() {
    let state = opened();
    let unknown = unresolved_payment(&state, None);
    let state = admission::admitted(&state, &LoanEngine::recognize(&state, &unknown).unwrap());
    let correction = resolution(
        &state,
        &unknown,
        loan_payment(&state, RESOLVED, PAID, C, None),
    );
    let plan = resolve(&state, RESOLUTION, &correction).unwrap();
    let batch = admission::planned(&state, &plan).batch;

    // Replay derives the resolution again from the prior prefix, so it
    // refuses a record whose amounts no longer sum to the payment, one that
    // keeps a portion unresolved, and a revision that retires another
    // record.
    let changed = |edit: &dyn Fn(&mut AuthoritativeRecordV1)| {
        let mut records = plan.records.clone();
        for record in &mut records {
            edit(record);
        }
        admission::invalidating(&state, records, &plan.invalidations, batch.clone())
    };
    // Each edit, and the field replay names when it refuses it.
    type Edit<'a> = (&'a dyn Fn(&mut AuthoritativeRecordV1), &'static str);
    let edits: [Edit<'_>; 3] = [
        (
            &|r| {
                if let AuthoritativeRecordV1::LoanPayment(p) = r {
                    p.portions.interest.amount = LoanAmountV1::Known(usd_money("240.00"));
                }
            },
            "unresolved_account",
        ),
        (
            &|r| {
                if let AuthoritativeRecordV1::LoanPayment(p) = r {
                    p.unresolved = Some(LoanUnresolvedPortionV1 {
                        account: account(U),
                        amount: usd_money("250.00"),
                    });
                }
            },
            "unresolved_account",
        ),
        (
            &|r| {
                if let AuthoritativeRecordV1::RecognitionCorrectionRevision(revision) = r {
                    revision.remap_disposition = RecognitionCorrectionRemapV1::ReplacedLegs(
                        ReplacedLegsV1::LoanPayment(ReplacedLoanPaymentV1 {
                            retired: id(1010),
                            replacement: id(RESOLVED),
                        }),
                    );
                }
            },
            "records",
        ),
    ];
    for (edit, field) in edits {
        admission::rejected(&state, &changed(edit), field);
    }

    // The commit as planned replays, and the audit of every correction
    // chain accepts the new payment as the live one.
    let records = plan.records.clone();
    let resolved = admission::admit(
        &state,
        &admission::invalidating(&state, records, &plan.invalidations, batch),
    )
    .unwrap();
    RecognitionEngine::audit(&resolved).unwrap();
    assert_eq!(anchored(&resolved, "M"), usd("-9300.00"));
}
