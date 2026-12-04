//! CUR-018 effective-dated dataset policy revisions and position selection,
//! using synthetic identities and exact public interfaces.
use currents_domain::{
    audit_trail::AuditTrail, catalog::CatalogEngine, policy::PolicyEngine,
    position::PositionEngine, recognition::RecognitionEngine, reconciliation::ReconciliationEngine,
};
use currents_types::{
    accounting::NativeAccountMappingV1,
    amount::Amount,
    associations::{
        AssociationRequestV1, AssociationRevisionV1, FacetAllocationModeV1,
        QuantifiedFacetAllocationV1,
    },
    errors::{EngineError, ErrorClass},
    evidence::{
        AddressedParseProductV1, BalanceFacetKindV1, BalanceKindV1, CoverageStatus, CoverageV1,
        EvidenceAllocationV1, MovementFacetV1, ObservationKind, ObservationVersionV1,
        ParseProductV1, RelationshipKind, SourceAliasV1, SourceIdentityV1,
    },
    ids::{
        AccountId, CommitSeq, ComponentId, DatasetId, Digest, Fraction, LegId, RecordId, Seconds,
        SegmentId, UnitId,
    },
    ledger::{
        AccountClass, AccountComponentV1, FinancialLegV1, Lifecycle, NormalSign, UnitCatalogV1,
        UnitDefinition, UnitKind,
    },
    policy::{
        DatasetPolicyRevisionV1, FreshnessSourceV1, FreshnessThresholdV1, GoverningPolicyV1,
        OwnershipV1, PolicyChangeV1, PolicyReferenceV1, PolicySettingV1, SetDatasetPolicyV1,
    },
    queries::{
        AccountMovementV1, AccountScope, AggregateComponentV1, AggregateObstructionV1, AggregateV1,
        AnchoredBalanceV1, BalanceCoverageV1, ExplanationNodeKindV1, ExplanationRelationshipV1,
        ExplanationV1, FreshnessStatus, FreshnessV1, MissingInputV1, MovementSummaryV1,
        OmissionReasonV1, PositionAssertionV1, PositionResponseV1,
    },
    recognition::{
        ActivityRequestV1, ActivityStatusV1, CatalogRequestV1, OpeningBasisV1, PostedActivityV1,
        SourceFacetBindingV1,
    },
    reconciliation::{
        ClaimReasonV1, ReconciliationClaimV1, ReconciliationKindV1, ReconciliationRequestV1,
        ReconciliationStatus,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{Date, DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use serde_json::json;
use std::collections::BTreeMap;
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::{admitted, indexed, refusal, refused, unfrozen};
#[path = "support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;

/// Policy family P, and a second family Q.
const P: u32 = 700;
const Q: u32 = 701;
/// Connections S1 and S2.
const S1: u32 = 801;
const S2: u32 = 802;
/// Accounts A (checking) and B (savings), each in USD.
const A: u32 = 810;
const B: u32 = 820;
/// A declared analytical unit, which is not a currency.
const POINTS: u32 = 731;

fn account(n: u32) -> AccountId {
    id::<AccountId>(n)
}

fn day(civil: &str) -> Date {
    scope(Some(civil), None).start.unwrap()
}

fn scope(start: Option<&str>, end: Option<&str>) -> DateScope {
    serde_json::from_value(json!({"start":start,"end":end,"basis":"Effective"})).unwrap()
}

fn basis(state: &DomainState) -> ReadBasis {
    serde_json::from_value(json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": state.through(),
        "effective_scope": {"start":null,"end":null,"basis":"Effective"},
        "evaluation_instant": "2026-11-27T00:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

fn change<T>(state: &DomainState, value: SourceValue<T>) -> Option<PolicyChangeV1<T>> {
    Some(PolicyChangeV1 {
        value,
        basis: basis(state),
    })
}

/// A request for family P that changes no field.
fn request(prior_version: Option<u32>, effective_scope: DateScope) -> SetDatasetPolicyV1 {
    SetDatasetPolicyV1 {
        policy_id: id(P),
        prior_version,
        effective_scope,
        ownership_perimeter: None,
        source_priority: None,
        freshness_thresholds: None,
        timezone: None,
        reporting_currency: None,
    }
}

fn priority(
    state: &DomainState,
    prior: Option<u32>,
    s: DateScope,
    order: [u32; 2],
) -> SetDatasetPolicyV1 {
    let mut r = request(prior, s);
    r.source_priority = change(state, SourceValue::Known(order.map(id).to_vec()));
    r
}

fn share(n: u32, numerator: i64, denominator: i64) -> OwnershipV1 {
    OwnershipV1 {
        account_id: account(n),
        share: Fraction::new(numerator, denominator).unwrap(),
    }
}

fn threshold(source: u32, seconds: u64) -> FreshnessThresholdV1 {
    FreshnessThresholdV1 {
        source: FreshnessSourceV1::Connection(id(source)),
        seconds: Seconds(seconds),
    }
}

/// The engine refuses `request` with no plan, and `state` keeps its head.
/// Returns the field the refusal names.
fn refuses(state: &DomainState, request: &SetDatasetPolicyV1) -> Option<String> {
    let before = (
        state.through(),
        state.domain_digest(),
        state.records().clone(),
    );
    let Err(error) = PolicyEngine::set(state, request) else {
        panic!("accepted {request:?}")
    };
    assert_eq!(
        (
            state.through(),
            state.domain_digest(),
            state.records().clone()
        ),
        before
    );
    error.field.map(|field| field.as_str().to_owned())
}

fn revision(plan: &DecisionPlan) -> DatasetPolicyRevisionV1 {
    let [AuthoritativeRecordV1::DatasetPolicyRevision(revision)] = plan.records.as_slice() else {
        panic!("one policy revision")
    };
    revision.clone()
}

fn not_set() -> GoverningPolicyV1 {
    GoverningPolicyV1 {
        ownership_perimeter: PolicySettingV1::NotSet,
        source_priority: PolicySettingV1::NotSet,
        freshness_thresholds: PolicySettingV1::NotSet,
        timezone: PolicySettingV1::NotSet,
        reporting_currency: PolicySettingV1::NotSet,
    }
}

fn policy(n: u32) -> AuthoritativeRecordV1 {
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
    policy.id = id(n);
    policy.revision = RevisionV1::first(policy.id);
    policy.opening_policy = id(n);
    policy.withholding_policy = id(n);
    AuthoritativeRecordV1::DatasetPolicy(policy)
}

fn checking(n: u32, connection: u32, name: &str) -> CatalogRequestV1 {
    let mut request = catalog();
    request.revision_id = id(n + 2);
    request.catalog.account_id = account(n);
    request.catalog.component_id = id(n + 1);
    request.catalog.display_name = name.into();
    request.catalog.aliases = vec![SourceAliasV1 {
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: id(connection),
            device_id: None,
        },
        original_id: format!("{name}-1"),
    }];
    request.ownership.account_id = account(n);
    request
}

/// A points unit, then families P and Q and accounts A and B whose aliases
/// use connections S1 and S2, each admitted. The points unit has no native
/// form, so the starting state holds it beside the dataset's USD.
fn world() -> DomainState {
    let mut genesis = state();
    genesis
        .records_mut()
        .insert(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(730),
            revision: RevisionV1::first(id(730)),
            units: vec![UnitDefinition {
                id: id::<UnitId>(POINTS),
                exponent: 0,
                native_code: "PTS".into(),
                kind: UnitKind::Analytical,
            }],
        }));
    let genesis = indexed(genesis);
    let mut state = unfrozen(&genesis, vec![policy(P), policy(Q)]).unwrap();
    for request in [checking(A, S1, "A"), checking(B, S2, "B")] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        state = admitted(&state, &plan);
    }
    state
}

#[test]
fn cur_018_policy_revision_round_trip() {
    let mut state = world();
    let p = state.records().get(&id(P)).cloned();
    let ownership = vec![share(A, 1, 1), share(B, 1, 2)];
    let order = vec![id(S2), id(S1)];
    let thresholds = vec![threshold(S1, 86_400)];
    let mut r = request(None, scope(Some("2026-11-01"), None));
    r.ownership_perimeter = change(&state, SourceValue::Known(ownership.clone()));
    r.source_priority = change(&state, SourceValue::Known(order.clone()));
    r.freshness_thresholds = change(&state, SourceValue::Known(thresholds.clone()));
    let plan = PolicyEngine::set(&state, &r).unwrap();
    let recorded = revision(&plan);
    assert_eq!(recorded.policy_id, id(P));
    assert_eq!(recorded.version, 1);
    assert_eq!(recorded.prior_version, None);
    assert_eq!(recorded.effective_scope, r.effective_scope);
    assert_eq!(recorded.ownership_perimeter, r.ownership_perimeter);
    assert_eq!(recorded.source_priority, r.source_priority);
    assert_eq!(recorded.freshness_thresholds, r.freshness_thresholds);
    assert_eq!(recorded.timezone, None);
    assert_eq!(recorded.reporting_currency, None);
    assert!(plan.invalidations.is_empty());
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));

    state = admitted(&state, &plan);
    assert_eq!(
        state.records().get(&RecordId::from(recorded.id)),
        Some(&AuthoritativeRecordV1::DatasetPolicyRevision(recorded))
    );
    // The bootstrap policy record is unchanged.
    assert_eq!(state.records().get(&id(P)).cloned(), p);

    let governing = PolicyEngine::governing(&state, day("2026-11-05")).unwrap();
    assert_eq!(
        governing,
        GoverningPolicyV1 {
            ownership_perimeter: PolicySettingV1::Set {
                version: 1,
                value: SourceValue::Known(ownership),
            },
            source_priority: PolicySettingV1::Set {
                version: 1,
                value: SourceValue::Known(order),
            },
            freshness_thresholds: PolicySettingV1::Set {
                version: 1,
                value: SourceValue::Known(thresholds),
            },
            timezone: PolicySettingV1::NotSet,
            reporting_currency: PolicySettingV1::NotSet,
        }
    );
    assert_eq!(
        PolicyEngine::governing(&state, day("2026-10-31")).unwrap(),
        not_set()
    );
}

#[test]
fn cur_018_policy_unknown_stays_unknown() {
    let mut state = world();
    let mut r = request(None, scope(Some("2026-11-01"), None));
    r.timezone = change(&state, SourceValue::Unknown);
    r.reporting_currency = change(&state, SourceValue::Unknown);
    let plan = PolicyEngine::set(&state, &r).unwrap();
    let recorded = revision(&plan);
    assert_eq!(recorded.timezone.unwrap().value, SourceValue::Unknown);
    assert_eq!(
        recorded.reporting_currency.unwrap().value,
        SourceValue::Unknown
    );
    state = admitted(&state, &plan);
    let governing = PolicyEngine::governing(&state, day("2026-11-05")).unwrap();
    assert_eq!(
        governing.timezone,
        PolicySettingV1::Set {
            version: 1,
            value: SourceValue::Unknown,
        }
    );
    assert_eq!(
        governing.reporting_currency,
        PolicySettingV1::Set {
            version: 1,
            value: SourceValue::Unknown,
        }
    );
}

#[test]
fn cur_018_policy_later_revision_wins_inside_its_dates() {
    let mut state = world();
    let v1 = PolicyEngine::set(
        &state,
        &priority(&state, None, scope(Some("2026-11-01"), None), [S1, S2]),
    )
    .unwrap();
    state = admitted(&state, &v1);
    let through_v1 = state.clone();
    let v2 = PolicyEngine::set(
        &state,
        &priority(
            &state,
            Some(1),
            scope(Some("2026-11-10"), Some("2026-11-20")),
            [S2, S1],
        ),
    )
    .unwrap();
    assert_eq!(revision(&v2).version, 2);
    assert_eq!(revision(&v2).prior_version, Some(1));
    state = admitted(&state, &v2);

    let order = |state: &DomainState, civil: &str| {
        PolicyEngine::governing(state, day(civil))
            .unwrap()
            .source_priority
    };
    let set = |version: u32, order: [u32; 2]| PolicySettingV1::Set {
        version,
        value: SourceValue::Known(order.map(id).to_vec()),
    };
    assert_eq!(order(&state, "2026-11-15"), set(2, [S2, S1]));
    assert_eq!(order(&state, "2026-11-25"), set(1, [S1, S2]));
    assert_eq!(order(&through_v1, "2026-11-15"), set(1, [S1, S2]));
}

#[test]
fn cur_018_policy_rejects_bad_requests() {
    let mut state = world();
    let from = scope(Some("2026-11-01"), None);
    let valid = priority(&state, None, from.clone(), [S1, S2]);
    let mutated = |edit: &dyn Fn(&mut SetDatasetPolicyV1)| {
        let mut r = valid.clone();
        edit(&mut r);
        r
    };
    let known = |state: &DomainState| basis(state);
    let s = state.clone();
    let bad = [
        // A family that names no DatasetPolicy record.
        mutated(&|r| r.policy_id = id(999)),
        mutated(&|r| r.policy_id = id(100)),
        // A prior version for the first revision.
        mutated(&|r| r.prior_version = Some(1)),
        // An effective scope on another basis, or ending before it starts.
        mutated(&|r| r.effective_scope.basis = DateBasis::Posting),
        mutated(&|r| r.effective_scope = scope(Some("2026-11-20"), Some("2026-11-10"))),
        // No changed field.
        mutated(&|r| r.source_priority = None),
        // A basis for another dataset, or after the state's commit.
        mutated(&|r| r.source_priority.as_mut().unwrap().basis.dataset_id = id::<DatasetId>(999)),
        mutated(&|r| {
            r.source_priority.as_mut().unwrap().basis.through_commit =
                CommitSeq(known(&s).through_commit.0 + 1)
        }),
        // Ownership of an undeclared account, a share below zero, a share
        // above one, and an account listed twice.
        mutated(&|r| {
            r.ownership_perimeter = change(&s, SourceValue::Known(vec![share(999, 1, 1)]))
        }),
        mutated(&|r| r.ownership_perimeter = change(&s, SourceValue::Known(vec![share(A, -1, 2)]))),
        mutated(&|r| r.ownership_perimeter = change(&s, SourceValue::Known(vec![share(B, 3, 2)]))),
        mutated(&|r| {
            r.ownership_perimeter =
                change(&s, SourceValue::Known(vec![share(A, 1, 1), share(A, 1, 2)]))
        }),
        // A priority that names an unused connection or one twice.
        mutated(&|r| r.source_priority = change(&s, SourceValue::Known(vec![id(S1), id(999)]))),
        mutated(&|r| r.source_priority = change(&s, SourceValue::Known(vec![id(S1), id(S1)]))),
        // A threshold for an unused connection, one twice, or zero seconds.
        mutated(&|r| {
            r.freshness_thresholds = change(&s, SourceValue::Known(vec![threshold(999, 60)]))
        }),
        mutated(&|r| {
            r.freshness_thresholds = change(
                &s,
                SourceValue::Known(vec![threshold(S1, 60), threshold(S1, 120)]),
            )
        }),
        mutated(&|r| {
            r.freshness_thresholds = change(&s, SourceValue::Known(vec![threshold(S2, 0)]))
        }),
        // A reporting currency that is undeclared or not a currency.
        mutated(&|r| r.reporting_currency = change(&s, SourceValue::Known(id::<UnitId>(999)))),
        mutated(&|r| r.reporting_currency = change(&s, SourceValue::Known(id::<UnitId>(POINTS)))),
    ];
    // The field each refusal names, in the same order. An undeclared unit
    // leaves the basis incomplete, which names no field.
    let fields = [
        Some("policy_id"),
        Some("policy_id"),
        Some("prior_version"),
        Some("effective_scope"),
        Some("effective_scope"),
        Some("reporting_currency"),
        Some("source_priority.basis"),
        Some("source_priority.basis"),
        Some("ownership_perimeter.value"),
        Some("ownership_perimeter.value"),
        Some("ownership_perimeter.value"),
        Some("ownership_perimeter.value"),
        Some("source_priority.value"),
        Some("source_priority.value"),
        Some("freshness_thresholds.value"),
        Some("freshness_thresholds.value.source"),
        Some("freshness_thresholds.value"),
        None,
        Some("reporting_currency.value"),
    ];
    assert_eq!(bad.len(), fields.len());
    for (bad, field) in bad.into_iter().zip(fields) {
        assert_eq!(refuses(&state, &bad).as_deref(), field, "{bad:?}");
    }
    // Each valid field value is accepted on its own.
    for good in [
        mutated(&|r| r.ownership_perimeter = change(&s, SourceValue::Known(vec![share(B, 0, 1)]))),
        mutated(&|r| {
            r.freshness_thresholds = change(&s, SourceValue::Known(vec![threshold(S2, 1)]))
        }),
        mutated(&|r| r.reporting_currency = change(&s, SourceValue::Known(id::<UnitId>(1)))),
    ] {
        assert!(PolicyEngine::set(&state, &good).is_ok(), "refused {good:?}");
    }

    let plan = PolicyEngine::set(&state, &valid).unwrap();
    state = admitted(&state, &plan);
    // After version 1, the prior version must be 1.
    for prior in [None, Some(0), Some(2)] {
        let request = priority(&state, prior, from.clone(), [S2, S1]);
        assert_eq!(refuses(&state, &request).as_deref(), Some("prior_version"));
    }
    // A dataset has one revision family.
    let mut other = priority(&state, None, from.clone(), [S2, S1]);
    other.policy_id = id(Q);
    assert_eq!(refuses(&state, &other).as_deref(), Some("policy_id"));
    assert!(PolicyEngine::set(&state, &priority(&state, Some(1), from, [S2, S1])).is_ok());
}

#[test]
fn cur_018_policy_replay_rejects_forged_revision() {
    let mut state = world();
    let from = scope(Some("2026-11-01"), None);
    let v1 = PolicyEngine::set(&state, &priority(&state, None, from.clone(), [S1, S2])).unwrap();
    // A second revision on the same prior version, planned before version 1.
    let rival = PolicyEngine::set(&state, &priority(&state, None, from.clone(), [S2, S1])).unwrap();
    state = admitted(&state, &v1);
    refused(&state, rival.records, "prior_version");

    // Two revisions on the same prior version in one commit.
    let a = PolicyEngine::set(&state, &priority(&state, Some(1), from.clone(), [S2, S1])).unwrap();
    let mut late = request(Some(1), from.clone());
    late.freshness_thresholds = change(&state, SourceValue::Known(vec![threshold(S1, 60)]));
    let b = PolicyEngine::set(&state, &late).unwrap();
    refused(
        &state,
        a.records.iter().chain(&b.records).cloned().collect(),
        "records",
    );

    // A stale prior version: version 2 is committed, then a revision that
    // still names version 1.
    state = admitted(&state, &a);
    refused(&state, b.records, "prior_version");

    // An ownership share of 3/2 the engine would refuse.
    let mut owned = request(Some(2), from);
    owned.ownership_perimeter = change(&state, SourceValue::Known(vec![share(B, 1, 2)]));
    let plan = PolicyEngine::set(&state, &owned).unwrap();
    let mut forged = revision(&plan);
    forged.ownership_perimeter.as_mut().unwrap().value = SourceValue::Known(vec![share(B, 3, 2)]);
    refused(
        &state,
        vec![AuthoritativeRecordV1::DatasetPolicyRevision(forged)],
        "ownership_perimeter.value",
    );
    // A revision under another ID than the one its family and version derive.
    let mut renamed = revision(&plan);
    renamed.id = id(999);
    refused(
        &state,
        vec![AuthoritativeRecordV1::DatasetPolicyRevision(renamed)],
        "records",
    );
    // The engine's own plan is admitted.
    admitted(&state, &plan);
}

// Position selection. Component A is the fixture's USD checking account,
// with an alias for connection S1 and another for S2. Savings account B has
// an alias for S1 only.

/// The fixture's checking account (A) and a savings account (B).
const CHECKING: u32 = 10;
const SAVINGS: u32 = 60;
const EXPENSE: u32 = 30;
const EUR: u32 = 740;

fn precedence() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../fixtures/journeys/position/source-precedence.json"
    ))
    .unwrap()
}

fn connection(name: &str) -> u32 {
    match name {
        "S1" => S1,
        "S2" => S2,
        _ => panic!("unknown source {name}"),
    }
}

fn from(connection: u32) -> SourceIdentityV1 {
    SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: id(connection),
        device_id: None,
    }
}

fn alias(connection: u32, original_id: &str) -> SourceAliasV1 {
    SourceAliasV1 {
        source: from(connection),
        original_id: original_id.into(),
    }
}

/// A date for a civil `YYYY-MM-DD` value, an instant for an RFC 3339 value.
fn as_of(value: &str) -> TemporalValue {
    if value.contains('T') {
        serde_json::from_value(json!({
            "kind": "Instant",
            "utc": value,
            "original_offset": null,
            "original_zone": null,
            "precision": "Second",
            "original_text": value
        }))
        .unwrap()
    } else {
        date(value)
    }
}

/// Publish `records` as the next commit. The accounting index follows it,
/// and each receipt records this commit, as replay does.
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

/// Receipt `n` from `connection`, which reports `coverage`.
fn receipt(n: u32, connection: u32, coverage: Vec<CoverageV1>) -> AuthoritativeRecordV1 {
    AuthoritativeRecordV1::ImportReceipt(
        serde_json::from_value(json!({
            "id": id::<RecordId>(n),
            "source": from(connection),
            "adapter_version": "synthetic/1",
            "parser_version": "1",
            "requested_coverage": [],
            "reported_coverage": coverage,
            "received_time": "2026-11-07T00:00:00Z",
            "result": "Complete",
            "cursor": {"state": "Absent"},
            "contents": []
        }))
        .unwrap(),
    )
}

/// One source balance: observation `n`, its product `n + 1`, its facet
/// `n + 2` and its receipt `n + 3`.
struct Report {
    n: u32,
    connection: u32,
    /// The balance this one revises, if any.
    prior: Option<u32>,
    original_ids: Vec<&'static str>,
    value: i128,
    unit: u32,
    as_of: TemporalValue,
    kind: BalanceKindV1,
    coverage: Vec<CoverageV1>,
}

impl Report {
    /// A posted USD balance for A from `connection`.
    fn posted(n: u32, connection: u32, value: i128, day: &str) -> Self {
        Self {
            n,
            connection,
            prior: None,
            original_ids: vec![if connection == S1 { "A-1" } else { "A-2" }],
            value,
            unit: 1,
            as_of: as_of(day),
            kind: BalanceKindV1::Posted,
            coverage: vec![],
        }
    }

    fn records(&self) -> Vec<AuthoritativeRecordV1> {
        let source = from(self.connection);
        let facet = id(self.n + 2);
        vec![
            receipt(self.n + 3, self.connection, self.coverage.clone()),
            AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
                id: id(self.n),
                // Each revision here revises a first version.
                revision: match self.prior {
                    Some(prior) => RevisionV1::first(id(prior)).after(id(prior)).unwrap(),
                    None => RevisionV1::first(id(self.n)),
                },
                source,
                original_ids: self.original_ids.iter().map(|s| s.to_string()).collect(),
                sanitized_representation: "synthetic".into(),
                reported_fields: vec![],
                temporal: self.as_of.clone(),
                semantic_kind: ObservationKind::Balance,
                tombstone_of: None,
                content_digest: Digest([0; 32]),
            }),
            AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
                id: id(self.n + 1),
                product: ParseProductV1 {
                    source_version_id: id(self.n),
                    parser_id: "synthetic".into(),
                    parser_version: "1".into(),
                    facets: vec![MovementFacetV1 {
                        lineage_key: facet,
                        kind: ObservationKind::Balance,
                        amount: SourceValue::Known(
                            Amount::new(self.value, 0, id::<UnitId>(self.unit)).unwrap(),
                        ),
                        temporal: self.as_of.clone(),
                    }],
                },
                balance_kinds: vec![BalanceFacetKindV1 {
                    facet,
                    kind: self.kind,
                }],
            }),
        ]
    }
}

/// A with aliases for S1 and S2, B owned 1/2 with an alias for S1, and a
/// EUR unit.
fn positions() -> DomainState {
    let mut state = monetary_state();
    let current = CatalogEngine::current(&state, id(CHECKING + 1)).unwrap();
    let mut revision = catalog();
    revision.revision_id = id(CHECKING + 3);
    revision.prior_revision = Some(current.id);
    revision.catalog = current.catalog;
    revision.catalog.aliases = vec![alias(S1, "A-1"), alias(S2, "A-2")];
    let plan = CatalogEngine::set(&state, &revision).unwrap();
    apply(&mut state, &plan);
    let mut savings = catalog();
    savings.revision_id = id(SAVINGS + 2);
    savings.catalog.component_id = id(SAVINGS + 1);
    savings.catalog.account_id = account(SAVINGS);
    savings.ownership.account_id = account(SAVINGS);
    savings.ownership.share = Fraction::new(1, 2).unwrap();
    savings.catalog.display_name = "Synthetic savings".into();
    savings.catalog.aliases = vec![alias(S1, "B-1")];
    let plan = CatalogEngine::set(&state, &savings).unwrap();
    apply(&mut state, &plan);
    publish(
        &mut state,
        vec![AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(EUR + 1),
            revision: RevisionV1::first(id(EUR + 1)),
            units: vec![UnitDefinition {
                id: id::<UnitId>(EUR),
                exponent: 2,
                native_code: "EUR".into(),
                kind: UnitKind::Currency,
            }],
        })],
    );
    state
}

fn read_basis(state: &DomainState, requested: &str) -> ReadBasis {
    let mut read = basis(state);
    read.effective_scope = scope(None, Some(requested));
    read
}

fn only(component: u32) -> AccountScope {
    AccountScope {
        accounts: vec![],
        components: vec![id(component + 1)],
    }
}

fn query(state: &DomainState, requested: &str) -> PositionResponseV1 {
    PositionEngine::query(state, &read_basis(state, requested), &only(CHECKING)).unwrap()
}

fn codes(response: &PositionResponseV1) -> &[MissingInputV1] {
    &response.missing_inputs
}

fn listed(response: &PositionResponseV1) -> Vec<RecordId> {
    let mut ids: Vec<RecordId> = response.assertions.iter().map(|a| a.id.into()).collect();
    ids.sort();
    ids
}

/// Each component's unlisted balances and manual observations.
fn unlisted(response: &PositionResponseV1) -> Vec<(ComponentId, u32, u32)> {
    response
        .unlisted
        .iter()
        .map(|u| (u.component, u.assertions, u.manual_assertions))
        .collect()
}

/// The explanation's `Evidence` nodes.
fn evidence_nodes(explanation: &ExplanationV1) -> Vec<RecordId> {
    let evidence = explanation
        .nodes
        .iter()
        .filter(|n| n.kind == ExplanationNodeKindV1::Evidence);
    evidence.map(|n| n.id).collect()
}

/// Commit the owner's source priority `order` from `start` on.
fn adopt_priority(state: &mut DomainState, order: &[u32], start: &str) {
    let mut r = request(None, scope(Some(start), None));
    r.policy_id = id(104);
    r.source_priority = change(
        state,
        SourceValue::Known(order.iter().map(|c| id(*c)).collect()),
    );
    let plan = PolicyEngine::set(state, &r).unwrap();
    apply(state, &plan);
}

/// Commit the fixture case `name`'s reports, each in its own receipt, in
/// fixture order or reversed, then check each query against the fixture.
fn precedence_case(name: &str, reversed: bool) -> Vec<PositionResponseV1> {
    let fixture = precedence();
    let case = fixture["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap();
    let mut state = positions();
    let mut observations = BTreeMap::new();
    let mut reports: Vec<_> = case["reports"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .collect();
    if reversed {
        reports.reverse();
    }
    for (i, report) in reports {
        let n = 2000 + 10 * u32::try_from(i).unwrap();
        let posted = Report::posted(
            n,
            connection(report["source"].as_str().unwrap()),
            report["amount"].as_i64().unwrap().into(),
            report["as_of"].as_str().unwrap(),
        );
        publish(&mut state, posted.records());
        observations.insert(report["name"].as_str().unwrap().to_string(), id(n));
    }
    let named = |names: &serde_json::Value| {
        let mut ids: Vec<RecordId> = names
            .as_array()
            .unwrap()
            .iter()
            .map(|n| observations[n.as_str().unwrap()])
            .collect();
        ids.sort();
        ids
    };
    let mut responses = Vec::new();
    for q in case["queries"].as_array().unwrap() {
        if let Some(priority) = q.get("priority") {
            let order: Vec<u32> = priority["order"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| connection(s.as_str().unwrap()))
                .collect();
            adopt_priority(&mut state, &order, priority["from"].as_str().unwrap());
        }
        let response = query(&state, q["date"].as_str().unwrap());
        assert_eq!(listed(&response), named(&q["listed"]), "{name} {q}");
        assert_eq!(response.selected_basis, named(&q["selected"]), "{name} {q}");
        assert_eq!(
            codes(&response).contains(&MissingInputV1::Conflict),
            q["conflict"].as_bool().unwrap(),
            "{name} {q}"
        );
        // No anchor, so the journal reports movements only.
        assert!(codes(&response).contains(&MissingInputV1::UnknownOpening));
        assert!(response.anchored_balance.is_empty());
        // A, owned 1/1, counts its selected amount. A conflict or no
        // selection leaves the aggregate without a total.
        let selected = response
            .assertions
            .iter()
            .find(|a| response.selected_basis.contains(&a.id.into()));
        let expected = match (q["conflict"].as_bool().unwrap(), selected) {
            (true, _) => indeterminate(&response, OmissionReasonV1::Conflict),
            (false, Some(assertion)) => AggregateV1::Exact(as_money(assertion.amount)),
            (false, None) => indeterminate(&response, OmissionReasonV1::UnknownOpening),
        };
        assert_eq!(response.aggregate, expected, "{name} {q}");
        responses.push(response);
    }
    responses
}

/// The aggregate of a response whose only component, A, is omitted for
/// `reason`, with its selected amount or `Unknown`.
fn indeterminate(response: &PositionResponseV1, reason: OmissionReasonV1) -> AggregateV1 {
    let selected: Vec<&PositionAssertionV1> = response
        .assertions
        .iter()
        .filter(|a| response.selected_basis.contains(&a.id.into()))
        .collect();
    AggregateV1::Indeterminate {
        components: vec![AggregateComponentV1 {
            component: id(CHECKING + 1),
            amount: selected
                .first()
                .map_or(SourceValue::Unknown, |a| SourceValue::Known(a.amount)),
            evidence: selected.iter().map(|a| a.id.into()).collect(),
        }],
        obstructions: vec![reason.into()],
    }
}

#[test]
fn cur_018_1_older_as_of_received_later_does_not_replace_newer() {
    let [response] = precedence_case("older_as_of_received_later", false)
        .try_into()
        .unwrap();
    let [newer, older] = [id(2000), id(2010)];
    // The 1,000 report arrived later but is as of an earlier date, so it is
    // counted and not listed.
    let amounts: Vec<_> = response
        .assertions
        .iter()
        .map(|a| (a.id, a.amount, a.as_of.clone()))
        .collect();
    assert_eq!(amounts, vec![(newer, amount(1200), date("2026-11-05"))]);
    assert_eq!(response.selected_basis, vec![RecordId::from(newer)]);
    assert_eq!(unlisted(&response), vec![(id(CHECKING + 1), 1, 0)]);
    assert!(!response.assertions.iter().any(|a| a.id == older));
}

#[test]
fn cur_018_1_requested_date_limits_candidates() {
    precedence_case("requested_date_limits_candidates", false);
}

#[test]
fn cur_018_1_overlapping_boundaries_conflict() {
    precedence_case("overlapping_boundaries_conflict", false);
    precedence_case("overlapping_boundaries_corroborate", false);
}

#[test]
fn cur_018_1_equal_boundary_needs_adopted_priority() {
    let forward = precedence_case("equal_boundary_needs_adopted_priority", false);
    let reversed = precedence_case("equal_boundary_needs_adopted_priority", true);
    // Receipt order is not a selection key: committing S2's receipt first
    // gives the same responses.
    assert_eq!(forward, reversed);
}

#[test]
fn cur_018_policy_affected_matches_each_component_s_queries() {
    let mut state = positions();
    // A has conflicting balances from S1 and S2, and B one from S1.
    publish(
        &mut state,
        Report::posted(2000, S1, 1000, "2026-11-05").records(),
    );
    publish(
        &mut state,
        Report::posted(2010, S2, 1100, "2026-11-05").records(),
    );
    let mut savings = Report::posted(2020, S1, 500, "2026-11-05");
    savings.original_ids = vec!["B-1"];
    publish(&mut state, savings.records());
    let trail = AuditTrail::verified(&state).unwrap();
    let basis = read_basis(&state, "2026-11-06");
    // Each component whose query changes once the revision's records are
    // assumed, in ID order.
    let compared = |plan: &DecisionPlan| {
        let after = state.assuming(plan.records.clone());
        let mut changed = Vec::new();
        for component in state.records().of::<AccountComponentV1>() {
            let scope = AccountScope {
                accounts: vec![],
                components: vec![component.id],
            };
            if PositionEngine::query(&state, &basis, &scope).unwrap()
                != PositionEngine::query(&after, &basis, &scope).unwrap()
            {
                changed.push(component.id);
            }
        }
        changed
    };
    let revise = |from: &str| {
        let mut r = request(None, scope(Some(from), None));
        r.policy_id = id(104);
        r
    };
    let mut later = revise("2026-11-10");
    later.source_priority = change(&state, SourceValue::Known(vec![id(S2), id(S1)]));
    let mut perimeter = revise("2026-11-01");
    perimeter.ownership_perimeter = change(
        &state,
        SourceValue::Known(vec![share(CHECKING, 1, 1), share(SAVINGS, 1, 1)]),
    );
    let mut freshness = revise("2026-11-01");
    freshness.freshness_thresholds = change(&state, SourceValue::Known(vec![threshold(S1, 60)]));
    let mut priority = revise("2026-11-01");
    priority.source_priority = change(&state, SourceValue::Known(vec![id(S2), id(S1)]));
    for (request, changes) in [
        (later, false),
        (perimeter, true),
        (freshness, true),
        (priority, true),
    ] {
        let plan = PolicyEngine::set(&state, &request).unwrap();
        let expected = compared(&plan);
        assert_eq!(!expected.is_empty(), changes, "{request:?}");
        assert_eq!(
            PolicyEngine::affected(&state, &trail, &revision(&plan), &basis).unwrap(),
            expected,
            "{request:?}"
        );
    }
}

/// Point a fixture request for A at `account`: its leg and its first
/// posting.
fn on_account(request: &mut ActivityRequestV1, account: AccountId) {
    for item in &mut request.legs {
        item.leg.account_id = account;
    }
    request.terms_mut().postings[0].account_id = account;
}

/// Commit a posted activity on A of `value` on `day` against expense,
/// recognized from movement observation `n`.
fn movement(state: &mut DomainState, n: u32, value: i128, day: &str) -> LegId {
    movement_on(state, account(CHECKING), n, value, day)
}

/// Commit a posted activity on `account` of `value` on `day` against
/// expense, recognized from movement observation `n`.
fn movement_on(
    state: &mut DomainState,
    account: AccountId,
    n: u32,
    value: i128,
    day: &str,
) -> LegId {
    let (evidence, request) = activity(account, n, value, day);
    publish(state, evidence);
    let leg = request.legs[0].leg.id;
    let plan = RecognitionEngine::adopt(state, &request).unwrap();
    apply(state, &plan);
    leg
}

/// Movement observation `n` and its product, and a posted activity on
/// `account` of `value` on `day` against expense that recognizes it.
fn activity(
    account: AccountId,
    n: u32,
    value: i128,
    day: &str,
) -> (Vec<AuthoritativeRecordV1>, ActivityRequestV1) {
    let binding = SourceFacetBindingV1 {
        observation: id(n),
        parse_product: id(n + 1),
        facet: id(n + 2),
        amount: amount(value),
    };
    let evidence = vec![
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(n),
            revision: RevisionV1::first(id(n)),
            source: from(102),
            original_ids: vec![format!("row:{n}")],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: date(day),
            semantic_kind: ObservationKind::Movement,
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
                    lineage_key: binding.facet,
                    kind: ObservationKind::Movement,
                    amount: SourceValue::Known(amount(value)),
                    temporal: date(day),
                }],
            },
            balance_kinds: vec![],
        }),
    ];
    let mut request = posted(binding, n + 10, EXPENSE);
    on_account(&mut request, account);
    for item in &mut request.legs {
        item.leg.effective = date(day);
        item.leg.posting = date(day);
    }
    let terms = request.terms_mut();
    terms.bookkeeping_date = date(day);
    for posting in &mut terms.postings {
        posting.effective = date(day);
        posting.posting = date(day);
    }
    (evidence, request)
}

#[test]
fn cur_018_unknown_opening_returns_movements_only() {
    let mut state = positions();
    movement(&mut state, 3000, -40, "2026-11-03");
    movement(&mut state, 3100, 15, "2026-11-04");
    let response = query(&state, "2026-11-06");
    assert!(response.anchored_balance.is_empty());
    assert!(response.selected_basis.is_empty());
    assert!(response.assertions.is_empty());
    assert_eq!(response.movements, vec![moved(2, -25)]);
    assert_eq!(codes(&response), vec![MissingInputV1::UnknownOpening]);
    // Known movements are not a position: without an opening, A has no
    // amount to count.
    assert_eq!(
        response.aggregate,
        indeterminate(&response, OmissionReasonV1::UnknownOpening)
    );
    // A movement after the requested date is not counted.
    movement(&mut state, 3200, -10, "2026-11-08");
    assert_eq!(query(&state, "2026-11-06").movements, response.movements);
}

/// A's movement summary: `count` legs whose net movement is `net`.
fn moved(count: u32, net: i128) -> MovementSummaryV1 {
    MovementSummaryV1 {
        account: account(CHECKING),
        component: id(CHECKING + 1),
        count,
        net_movement: SourceValue::Known(amount(net)),
    }
}

/// The civil date `days` after `first`.
fn days_after(first: &str, days: u32) -> String {
    let julian = day(first).to_julian_day() + i32::try_from(days).unwrap();
    Date::from_julian_day(julian).unwrap().to_string()
}

/// `base` with a history of `count` posted activities of -1 on A against
/// expense, on the 300 days from `first`. Each is adopted against `base`
/// with only its own evidence: the activities share nothing, so each plan is
/// the one the whole history would give, and building the history takes
/// time linear in its length.
fn long_history(base: DomainState, count: u32, first: &str) -> DomainState {
    let mut state = base.clone();
    for i in 0..count {
        let day = days_after(first, i % 300);
        let (evidence, request) = activity(account(CHECKING), 100_000 + 20 * i, -1, &day);
        let mut alone = base.clone();
        publish(&mut alone, evidence.clone());
        let plan = RecognitionEngine::adopt(&alone, &request).unwrap();
        publish(&mut state, evidence);
        apply(&mut state, &plan);
    }
    state
}

#[test]
fn cur_018_long_history_keeps_the_response_small() {
    // One entry per leg would take about 435 bytes, so 2,500 legs would
    // pass the 1 MiB message limit.
    let state = long_history(positions(), 2_500, "2026-01-01");
    let response = query(&state, "2026-12-31");
    assert_eq!(response.movements, vec![moved(2_500, -2_500)]);
    let bytes = serde_json::to_vec(&response).unwrap().len();
    assert!(bytes < 4 * 1024, "{bytes} bytes");
}

#[test]
fn cur_018_long_balance_history_keeps_the_response_small() {
    // S1 reports 2,000 posted balances of A on consecutive days, each in its
    // own receipt that reports its date complete, 500 to a commit.
    let mut state = positions();
    let mut last = String::new();
    for batch in 0..4 {
        let mut records = Vec::new();
        for i in 500 * batch..500 * (batch + 1) {
            last = days_after("2021-01-01", i);
            let mut report = Report::posted(100_000 + 10 * i, S1, 1000 + i128::from(i), &last);
            report.coverage = vec![covered(&last, &last, CoverageStatus::Complete)];
            records.extend(report.records());
        }
        publish(&mut state, records);
    }
    let latest = 100_000 + 10 * 1_999;
    let response = query(&state, &last);
    assert_eq!(listed(&response), vec![id(latest)]);
    assert_eq!(response.selected_basis, vec![id(latest)]);
    assert_eq!(unlisted(&response), vec![(id(CHECKING + 1), 1_999, 0)]);
    let entry = BalanceCoverageV1 {
        observation: id(latest),
        receipt: id(latest + 3),
        entries: vec![covered(&last, &last, CoverageStatus::Complete)],
    };
    assert_eq!(response.coverage, vec![entry]);
    let bytes = serde_json::to_vec(&response).unwrap().len();
    assert!(bytes < 8 * 1024, "{bytes} bytes");
    let read = read_basis(&state, &last);
    let explanation = PositionEngine::explain(&state, &read, id(CHECKING + 1)).unwrap();
    assert_eq!(evidence_nodes(&explanation), vec![id(latest)]);
}

#[test]
fn cur_018_long_ledger_keeps_the_discrepancy_small() {
    // After A's anchored 3,200, 2,000 legs of -1 leave the journal at 1,200,
    // and S1 reports 1,250.
    let mut state = long_history(anchored(), 2_000, "2026-11-02");
    let asked = days_after("2026-11-02", 299);
    publish(&mut state, Report::posted(2000, S1, 1250, &asked).records());
    let response = query(&state, &asked);
    assert_eq!(response.movements, vec![moved(2_001, -2_100)]);
    let [entry] = response.discrepancies.as_slice() else {
        panic!("one discrepancy, not {:?}", response.discrepancies)
    };
    assert_eq!(entry.differences, vec![amount(50)]);
    let bytes = serde_json::to_vec(&response).unwrap().len();
    assert!(bytes < 8 * 1024, "{bytes} bytes");
}

#[test]
fn cur_018_conflict_lists_only_the_conflicting_balances() {
    // Under the priority S1 then S2, S1's two balances on 2026-11-05
    // conflict. S1's older balance, and S2's balance on that date that
    // priority removes, are counted and not listed.
    let mut state = positions();
    adopt_priority(&mut state, &[S1, S2], "2026-11-01");
    for report in [
        Report::posted(2000, S1, 1000, "2026-11-03"),
        Report::posted(2010, S1, 1200, "2026-11-05"),
        Report::posted(2020, S1, 1250, "2026-11-05"),
        Report::posted(2030, S2, 1300, "2026-11-05"),
    ] {
        publish(&mut state, report.records());
    }
    let response = query(&state, "2026-11-06");
    assert_eq!(listed(&response), vec![id(2010), id(2020)]);
    assert!(response.selected_basis.is_empty());
    assert!(codes(&response).contains(&MissingInputV1::Conflict));
    assert_eq!(unlisted(&response), vec![(id(CHECKING + 1), 2, 0)]);
    let read = read_basis(&state, "2026-11-06");
    let explanation = PositionEngine::explain(&state, &read, id(CHECKING + 1)).unwrap();
    assert_eq!(evidence_nodes(&explanation), vec![id(2010), id(2020)]);
    assert_eq!(
        edges(&explanation, ExplanationRelationshipV1::ConflictsWith),
        vec![(id(2010), id(2020))]
    );
}

#[test]
fn cur_018_non_candidates_are_counted() {
    // Beside A's selected posted balance, S1 reports available balances on
    // three dates and one with an unknown as-of.
    let mut state = positions();
    publish(
        &mut state,
        Report::posted(2000, S1, 1200, "2026-11-05").records(),
    );
    for (n, day) in [
        (2010, "2026-11-03"),
        (2020, "2026-11-05"),
        (2030, "2026-11-04"),
        (2040, ""),
    ] {
        let mut available = Report::posted(n, S1, 1100, "2026-11-05");
        available.kind = BalanceKindV1::Available;
        if day.is_empty() {
            available.as_of = TemporalValue::Unknown {
                original_text: "synthetic".into(),
            };
        } else {
            available.as_of = as_of(day);
        }
        publish(&mut state, available.records());
    }
    let response = query(&state, "2026-11-06");
    assert_eq!(listed(&response), vec![id(2000), id(2020)]);
    assert_eq!(response.selected_basis, vec![id(2000)]);
    assert_eq!(unlisted(&response), vec![(id(CHECKING + 1), 3, 0)]);
    assert_eq!(
        codes(&response),
        [
            MissingInputV1::IncompatibleBalanceKind,
            MissingInputV1::UnknownAsOf,
            MissingInputV1::UnknownOpening,
        ]
    );
}

#[test]
fn cur_018_anchored_balance_is_not_rolled_forward() {
    let mut state = positions();
    // A's opening of 3,300 at the end of 2026-11-01.
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    apply(&mut state, &plan);
    movement(&mut state, 3000, -100, "2026-11-03");

    let response = query(&state, "2026-11-06");
    let [anchored] = response.anchored_balance.as_slice() else {
        panic!("one anchored balance")
    };
    assert_eq!(anchored.component, id(CHECKING + 1));
    assert_eq!(anchored.opening, opening.terms().unwrap().recognition_id);
    assert_eq!(anchored.amount, SourceValue::Known(amount(3200)));
    assert_eq!(anchored.through, date("2026-11-06"));
    assert_eq!(anchored.dependencies, vec![id(707)]);
    // The leg after the cutoff is counted; the opening is not a movement.
    assert_eq!(response.movements, vec![moved(1, -100)]);
    assert!(response.selected_basis.is_empty());
    assert!(response.missing_inputs.is_empty());
    // Without a selected assertion, A counts its anchored balance.
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(3200)));
    // Before the anchor's cutoff, the opening is unknown.
    let before = query(&state, "2026-10-31");
    assert!(before.anchored_balance.is_empty());
    assert_eq!(codes(&before), vec![MissingInputV1::UnknownOpening]);

    // S1 reports 3,250 as of 2026-11-03, and a -50 leg follows.
    publish(
        &mut state,
        Report::posted(2000, S1, 3250, "2026-11-03").records(),
    );
    movement(&mut state, 3100, -50, "2026-11-04");
    let response = query(&state, "2026-11-06");
    assert_eq!(response.selected_basis, vec![id(2000)]);
    let [assertion] = response.assertions.as_slice() else {
        panic!("one assertion")
    };
    assert_eq!(assertion.amount, amount(3250));
    assert_eq!(assertion.as_of, date("2026-11-03"));
    assert_eq!(assertion.source, from(S1));
    assert_eq!(
        response.anchored_balance[0].amount,
        SourceValue::Known(amount(3150))
    );
    // A selected assertion is the component's amount, not the journal's.
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(3250)));
}

#[test]
fn cur_018_incompatible_candidates_never_selected() {
    type Edit = fn(&mut Report);
    // Each case's code, and whether the newer balance is listed: the latest
    // balance of another kind is, and a posted non-candidate or a balance
    // with an unknown as-of is only counted.
    let cases: [(MissingInputV1, bool, Edit); 5] = [
        (MissingInputV1::IncompatibleBalanceKind, true, |r| {
            r.kind = BalanceKindV1::Available
        }),
        (MissingInputV1::UnknownBalanceKind, true, |r| {
            r.kind = BalanceKindV1::Unknown
        }),
        (MissingInputV1::IncompatibleUnit, false, |r| r.unit = EUR),
        (MissingInputV1::UnknownAsOf, false, |r| {
            r.as_of = serde_json::from_value(json!({"kind":"Unknown","original_text":"recently"}))
                .unwrap()
        }),
        (MissingInputV1::AmbiguousAlias, false, |r| {
            r.original_ids = vec!["A-1", "B-1"]
        }),
    ];
    for (code, shown, edit) in cases {
        // A posted 1,000 as of 2026-11-03, and a newer balance that cannot
        // be selected.
        let mut state = positions();
        publish(
            &mut state,
            Report::posted(2000, S2, 1000, "2026-11-03").records(),
        );
        let mut newer = Report::posted(2010, S1, 1200, "2026-11-05");
        edit(&mut newer);
        publish(&mut state, newer.records());
        let response = query(&state, "2026-11-06");
        let expected = if shown {
            vec![id(2000), id(2010)]
        } else {
            vec![id(2000)]
        };
        assert_eq!(listed(&response), expected, "{code:?}");
        let hidden = u32::from(!shown);
        assert_eq!(
            unlisted(&response),
            vec![(id(CHECKING + 1), hidden, 0)],
            "{code:?}"
        );
        assert_eq!(response.selected_basis, vec![id(2000)], "{code:?}");
        assert_eq!(
            codes(&response),
            vec![code, MissingInputV1::UnknownOpening],
            "{code:?}"
        );
    }
}

#[test]
fn cur_018_revised_balance_gives_way_to_its_revision() {
    let mut state = positions();
    publish(
        &mut state,
        Report::posted(2000, S1, 1200, "2026-11-05").records(),
    );
    let mut revision = Report::posted(2010, S1, 1250, "2026-11-05");
    revision.prior = Some(2000);
    publish(&mut state, revision.records());
    let response = query(&state, "2026-11-06");
    assert_eq!(listed(&response), vec![id(2010)]);
    assert_eq!(response.selected_basis, vec![id(2010)]);
}

#[test]
fn cur_018_query_refuses_stale_basis() {
    let mut state = positions();
    publish(
        &mut state,
        Report::posted(2000, S1, 1200, "2026-11-05").records(),
    );
    let stale = |result: Result<PositionResponseV1, EngineError>| {
        assert_eq!(result.unwrap_err().class, ErrorClass::StaleBasis);
    };
    // A basis that names an earlier commit.
    let mut earlier = read_basis(&state, "2026-11-06");
    earlier.through_commit = CommitSeq(state.through().0 - 1);
    stale(PositionEngine::query(&state, &earlier, &only(CHECKING)));
    // A state whose accounting index lags it.
    let mut lagging = state.clone();
    lagging.accounting_mut().unwrap().prefix.through = CommitSeq(state.through().0 - 1);
    stale(PositionEngine::query(
        &lagging,
        &read_basis(&lagging, "2026-11-06"),
        &only(CHECKING),
    ));
}

#[test]
fn cur_018_query_refuses_bad_scope() {
    let state = positions();
    let valid = read_basis(&state, "2026-11-06");
    let refused = |read: &ReadBasis, scope: &AccountScope| {
        let error = PositionEngine::query(&state, read, scope).unwrap_err();
        assert_eq!(error.class, ErrorClass::InvalidReference, "{scope:?}");
    };
    let named = |accounts: Vec<AccountId>, components: Vec<ComponentId>| AccountScope {
        accounts,
        components,
    };
    // An empty scope, an unknown component or account, and 257 components.
    refused(&valid, &named(vec![], vec![]));
    refused(&valid, &only(999));
    refused(&valid, &named(vec![account(999)], vec![]));
    refused(&valid, &named(vec![], vec![id(CHECKING + 1); 257]));
    // An effective scope with no end, or on the posting basis.
    let mut open = valid.clone();
    open.effective_scope = scope(Some("2026-11-01"), None);
    refused(&open, &only(CHECKING));
    let mut posting = valid.clone();
    posting.effective_scope.basis = DateBasis::Posting;
    refused(&posting, &only(CHECKING));
    // A named account reads its component, once.
    let both = PositionEngine::query(
        &state,
        &valid,
        &named(
            vec![account(CHECKING), account(SAVINGS)],
            vec![id(CHECKING + 1)],
        ),
    )
    .unwrap();
    let AggregateV1::Indeterminate { components, .. } = both.aggregate else {
        panic!("indeterminate")
    };
    let ids: Vec<ComponentId> = components.iter().map(|c| c.component).collect();
    assert_eq!(ids, vec![id(CHECKING + 1), id(SAVINGS + 1)]);
}

// Household aggregation (C09). Reporting currency USD, requested date
// 2026-11-15. Checking A reports 1,000.00 and is owned 1/1; savings B reports
// 500.00 and is owned 1/2. Each added account declares one S1 alias.

/// Account C, which has no assertion and no anchor.
const CASH: u32 = 4100;
/// A EUR account.
const EURO: u32 = 4200;
/// A holdings account in a security unit.
const HOLDINGS: u32 = 4300;
/// A card, which is a liability.
const CARD: u32 = 4400;
/// A declared security unit.
const SHARES: u32 = 750;
const REQUESTED: &str = "2026-11-15";

/// Declare external account `n` of `class` in `unit`, owned 1/1, with the
/// S1 alias `"{name}-1"`.
fn add_account(state: &mut DomainState, n: u32, class: AccountClass, unit: u32, name: &str) {
    let mut request = catalog();
    request.revision_id = id(n + 2);
    request.catalog.component_id = id(n + 1);
    request.catalog.account_id = account(n);
    request.ownership.account_id = account(n);
    request.catalog.account_class = class;
    if class == AccountClass::Liability {
        request.catalog.normal_sign = NormalSign::Credit;
    }
    request.catalog.unit_id = id::<UnitId>(unit);
    request.catalog.display_name = name.into();
    request.catalog.aliases = vec![alias(S1, &format!("{name}-1"))];
    let plan = CatalogEngine::set(state, &request).unwrap();
    apply(state, &plan);
}

/// A posted S1 balance of `value` in `unit` as of 2026-11-10 for the account
/// whose alias is `"{alias}"`.
fn report(n: u32, alias: &'static str, value: i128, unit: u32) -> Vec<AuthoritativeRecordV1> {
    let mut report = Report::posted(n, S1, value, "2026-11-10");
    report.original_ids = vec![alias];
    report.unit = unit;
    report.records()
}

/// A reports 1,000.00 and B reports `savings`.
fn household(savings: i128) -> DomainState {
    let mut state = positions();
    publish(&mut state, report(2000, "A-1", 1000, 1));
    publish(&mut state, report(2010, "B-1", savings, 1));
    state
}

/// The aggregate for `accounts` on `requested`.
fn total(state: &DomainState, requested: &str, accounts: &[u32]) -> AggregateV1 {
    let scope = AccountScope {
        accounts: vec![],
        components: accounts.iter().map(|n| id(n + 1)).collect(),
    };
    PositionEngine::query(state, &read_basis(state, requested), &scope)
        .unwrap()
        .aggregate
}

/// The known amount and each omission's component and reason, after
/// checking that the obstructions are the distinct reasons in order.
fn subtotal(aggregate: &AggregateV1) -> (Amount, Vec<(ComponentId, OmissionReasonV1)>) {
    let AggregateV1::KnownSubtotal {
        known,
        omitted,
        obstructions,
    } = aggregate
    else {
        panic!("known subtotal, not {aggregate:?}")
    };
    let mut reasons: Vec<AggregateObstructionV1> =
        omitted.iter().map(|o| o.reason.into()).collect();
    reasons.sort_unstable();
    reasons.dedup();
    assert_eq!(obstructions, &reasons);
    (
        known.amount(),
        omitted.iter().map(|o| (o.component, o.reason)).collect(),
    )
}

/// Commit family 104's next revision, effective from `start`, which sets
/// the ownership perimeter to `perimeter`.
fn adopt_perimeter(
    state: &mut DomainState,
    prior: Option<u32>,
    start: Option<&str>,
    perimeter: SourceValue<Vec<OwnershipV1>>,
) {
    let mut r = request(prior, scope(start, None));
    r.policy_id = id(104);
    r.ownership_perimeter = change(state, perimeter);
    let plan = PolicyEngine::set(state, &r).unwrap();
    apply(state, &plan);
}

/// Commit family 104's next revision, effective from 2026-11-01, which sets
/// the reporting currency to `currency`.
fn adopt_currency(state: &mut DomainState, prior: Option<u32>, currency: SourceValue<UnitId>) {
    let mut r = request(prior, scope(Some("2026-11-01"), None));
    r.policy_id = id(104);
    r.reporting_currency = change(state, currency);
    let plan = PolicyEngine::set(state, &r).unwrap();
    apply(state, &plan);
}

#[test]
fn cur_018_3_exact_total_needs_every_input() {
    let state = household(500);
    // 1,000.00 at 1/1 and 500.00 at 1/2.
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, SAVINGS]),
        AggregateV1::Exact(dollars(1250))
    );
}

#[test]
fn cur_018_3_missing_opening_is_not_zero() {
    let mut state = household(500);
    add_account(&mut state, CASH, AccountClass::Asset, 1, "C");
    let aggregate = total(&state, REQUESTED, &[CHECKING, SAVINGS, CASH]);
    assert_eq!(
        subtotal(&aggregate),
        (
            amount(1250),
            vec![(id(CASH + 1), OmissionReasonV1::UnknownOpening)]
        )
    );
    let AggregateV1::KnownSubtotal { omitted, .. } = &aggregate else {
        unreachable!()
    };
    assert_eq!(omitted[0].amount, SourceValue::Unknown);
    assert!(omitted[0].evidence.is_empty());
}

#[test]
fn cur_018_3_missing_rate_is_not_zero() {
    let mut state = household(500);
    add_account(&mut state, EURO, AccountClass::Asset, EUR, "E");
    publish(&mut state, report(2020, "E-1", 100, EUR));
    let all = [CHECKING, SAVINGS, EURO];
    let aggregate = total(&state, REQUESTED, &all);
    assert_eq!(
        subtotal(&aggregate),
        (
            amount(1250),
            vec![(id(EURO + 1), OmissionReasonV1::MissingRate)]
        )
    );
    let AggregateV1::KnownSubtotal { omitted, .. } = &aggregate else {
        unreachable!()
    };
    let euros = Amount::new(100, 0, id::<UnitId>(EUR)).unwrap();
    assert_eq!(omitted[0].amount, SourceValue::Known(euros));
    assert_eq!(omitted[0].evidence, vec![id(2020)]);

    // A governing EUR reporting currency counts the EUR account and omits
    // the USD ones.
    adopt_currency(&mut state, None, SourceValue::Known(id::<UnitId>(EUR)));
    assert_eq!(
        subtotal(&total(&state, REQUESTED, &all)),
        (
            euros,
            vec![
                (id(CHECKING + 1), OmissionReasonV1::MissingRate),
                (id(SAVINGS + 1), OmissionReasonV1::MissingRate),
            ]
        )
    );
    // An unknown reporting currency counts nothing.
    adopt_currency(&mut state, Some(1), SourceValue::Unknown);
    let AggregateV1::Indeterminate {
        components,
        obstructions,
    } = total(&state, REQUESTED, &all)
    else {
        panic!("indeterminate")
    };
    assert_eq!(components.len(), 3);
    assert_eq!(
        obstructions,
        vec![AggregateObstructionV1::UnknownReportingCurrency]
    );
}

#[test]
fn cur_018_3_missing_value_is_not_zero() {
    let mut state = household(500);
    publish(
        &mut state,
        vec![AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(SHARES + 1),
            revision: RevisionV1::first(id(SHARES + 1)),
            units: vec![UnitDefinition {
                id: id::<UnitId>(SHARES),
                exponent: 0,
                native_code: "SYN".into(),
                kind: UnitKind::Security,
            }],
        })],
    );
    add_account(&mut state, HOLDINGS, AccountClass::Asset, SHARES, "H");
    publish(&mut state, report(2030, "H-1", 10, SHARES));
    assert_eq!(
        subtotal(&total(&state, REQUESTED, &[CHECKING, SAVINGS, HOLDINGS])),
        (
            amount(1250),
            vec![(id(HOLDINGS + 1), OmissionReasonV1::MissingValue)]
        )
    );
}

#[test]
fn cur_018_3_unknown_ownership_is_not_full() {
    let mut state = household(500);
    adopt_perimeter(&mut state, None, None, SourceValue::Unknown);
    let components = vec![
        AggregateComponentV1 {
            component: id(CHECKING + 1),
            amount: SourceValue::Known(amount(1000)),
            evidence: vec![id(2000)],
        },
        AggregateComponentV1 {
            component: id(SAVINGS + 1),
            amount: SourceValue::Known(amount(500)),
            evidence: vec![id(2010)],
        },
    ];
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, SAVINGS]),
        AggregateV1::Indeterminate {
            components,
            obstructions: vec![AggregateObstructionV1::UnknownOwnership],
        }
    );
}

#[test]
fn cur_018_ownership_is_effective_dated() {
    let mut state = household(500);
    let before = state.clone();
    adopt_perimeter(
        &mut state,
        None,
        Some("2026-12-01"),
        SourceValue::Known(vec![share(CHECKING, 1, 1), share(SAVINGS, 1, 4)]),
    );
    let both = [CHECKING, SAVINGS];
    assert_eq!(
        total(&state, REQUESTED, &both),
        AggregateV1::Exact(dollars(1250))
    );
    assert_eq!(
        total(&state, "2026-12-15", &both),
        AggregateV1::Exact(dollars(1125))
    );
    // Through the commit before the revision, the catalog share applies.
    assert_eq!(
        total(&before, "2026-12-15", &both),
        AggregateV1::Exact(dollars(1250))
    );
}

#[test]
fn cur_018_inexact_share_is_omitted() {
    let mut state = household(100);
    adopt_perimeter(
        &mut state,
        None,
        None,
        SourceValue::Known(vec![share(CHECKING, 1, 1), share(SAVINGS, 1, 3)]),
    );
    let both = [CHECKING, SAVINGS];
    assert_eq!(
        subtotal(&total(&state, REQUESTED, &both)),
        (
            amount(1000),
            vec![(id(SAVINGS + 1), OmissionReasonV1::InexactShare)]
        )
    );
    // 1/8 of 100.00 is exactly 12.50.
    adopt_perimeter(
        &mut state,
        Some(1),
        None,
        SourceValue::Known(vec![share(CHECKING, 1, 1), share(SAVINGS, 1, 8)]),
    );
    assert_eq!(
        total(&state, REQUESTED, &both),
        AggregateV1::Exact(as_money(Amount::new(10125, 1, id::<UnitId>(1)).unwrap()))
    );
}

#[test]
fn cur_018_liability_subtracts() {
    let mut state = household(500);
    add_account(&mut state, CARD, AccountClass::Liability, 1, "D");
    // The card reports 400.00 owed.
    publish(&mut state, report(2040, "D-1", 400, 1));
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, SAVINGS, CARD]),
        AggregateV1::Exact(dollars(850))
    );
}

/// Household A and B with card D, whose accounting index maps it.
fn carded() -> DomainState {
    let mut state = household(500);
    add_account(&mut state, CARD, AccountClass::Liability, 1, "D");
    state.accounting_mut().unwrap().accounts.insert(
        account(CARD),
        NativeAccountMappingV1 {
            account_id: account(CARD),
            unit_id: id::<UnitId>(1),
            account_class: AccountClass::Liability,
            path: format!("fixture/{}", account(CARD).uuid()),
        },
    );
    state
}

/// The request that opens card D at the end of 2026-11-01 from a balance
/// of `owed` and posts `posted` to the card, balanced against account 50.
/// The balance evidence binds no alias, so it is never a selected
/// assertion.
fn card_opening(state: &mut DomainState, owed: i128, posted_to_card: i128) -> ActivityRequestV1 {
    let balance = balance_evidence(state, 5000, owed);
    let mut opening = posted(balance.clone(), 5100, 50);
    on_account(&mut opening, account(CARD));
    opening.legs[0].leg.movement = amount(posted_to_card);
    let terms = opening.terms_mut();
    terms.postings[0].amount = amount(posted_to_card);
    terms.postings[1].amount = amount(-posted_to_card);
    opening.set_opening(OpeningBasisV1 {
        segment_id: id(5200),
        component_id: id(CARD + 1),
        amount: balance.amount,
        cutoff: date("2026-11-01"),
        evidence: balance,
        included_activity: vec![],
    });
    opening
}

#[test]
fn cur_018_liability_opening_credits_the_amount_owed() {
    // A card balance of 400.00 owed opens the card with a 400.00 credit.
    let mut state = carded();
    let opening = card_opening(&mut state, 400, -400);
    assert!(RecognitionEngine::adopt(&state, &opening).is_ok());
    // Debiting the card by the amount owed contradicts the evidence.
    let mut state = carded();
    let opening = card_opening(&mut state, 400, 400);
    refusal::refuses(
        RecognitionEngine::adopt(&state, &opening),
        "legs.sources.amount",
    );
    // So does crediting it by a balance in journal sign.
    let mut state = carded();
    let opening = card_opening(&mut state, -400, -400);
    refusal::refuses(
        RecognitionEngine::adopt(&state, &opening),
        "legs.sources.amount",
    );
}

/// A balance claim on card D at the end of 2026-11-10 from the balance in
/// observation `n`.
fn card_claim(state: &DomainState, n: u32) -> ReconciliationClaimV1 {
    let request = ReconciliationRequestV1 {
        kind: ReconciliationKindV1::Balance,
        scope: AccountScope {
            accounts: vec![account(CARD)],
            components: vec![],
        },
        cutoffs: scope(None, Some("2026-11-10")),
        evidence: vec![id(n)],
        exclusions: vec![],
        basis: read_basis(state, "2026-11-10"),
    };
    ReconciliationEngine::evaluate(state, &request).unwrap()
}

#[test]
fn cur_018_card_opening_purchase_claim_and_aggregate_agree() {
    let mut state = carded();
    // The card opens at 400.00 owed at the end of 2026-11-01.
    let opening = card_opening(&mut state, 400, -400);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    apply(&mut state, &plan);
    // A 50.00 purchase on 2026-11-03 credits the card.
    movement_on(&mut state, account(CARD), 5300, -50, "2026-11-03");
    let household = AccountScope {
        accounts: vec![],
        components: [CHECKING, SAVINGS, CARD].map(|n| id(n + 1)).to_vec(),
    };

    let response =
        PositionEngine::query(&state, &read_basis(&state, REQUESTED), &household).unwrap();
    // The journal reports the card's credit balance; 450.00 is owed.
    let [anchored] = response.anchored_balance.as_slice() else {
        panic!("one anchored balance")
    };
    assert_eq!(anchored.amount, SourceValue::Known(amount(-450)));
    // 1,000.00 + 250.00 - 450.00.
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(800)));

    // An unbound report of 450.00 owed agrees with the journal.
    let mut agreeing = Report::posted(6000, S1, 450, "2026-11-10");
    agreeing.original_ids = vec!["unbound"];
    publish(&mut state, agreeing.records());
    let claim = card_claim(&state, 6000);
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert!(claim.differences.is_empty());
    assert_eq!(claim.matched_allocations[0].amount, amount(450));
    // A report of 460.00 owed differs by 10.00 more owed than the journal.
    let mut higher = Report::posted(6100, S1, 460, "2026-11-10");
    higher.original_ids = vec!["unbound"];
    publish(&mut state, higher.records());
    let claim = card_claim(&state, 6100);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::UnexplainedResidual]);
    assert_eq!(claim.differences, vec![amount(10)]);

    // An activity statement from 400.00 owed through the purchase to
    // 450.00 owed has no residual; one that closes at 460.00 owed is
    // 10.00 short.
    let mut opened = Report::posted(6300, S1, 400, "2026-11-02");
    opened.original_ids = vec!["unbound"];
    publish(&mut state, opened.records());
    let activity = |closing: u32| {
        let request = ReconciliationRequestV1 {
            kind: ReconciliationKindV1::Activity,
            scope: AccountScope {
                accounts: vec![account(CARD)],
                components: vec![],
            },
            cutoffs: scope(Some("2026-11-03"), Some("2026-11-10")),
            evidence: vec![id(5300), id(6300), id(closing)],
            exclusions: vec![],
            basis: read_basis(&state, "2026-11-10"),
        };
        ReconciliationEngine::evaluate(&state, &request).unwrap()
    };
    let claim = activity(6000);
    assert!(!claim.reasons.contains(&ClaimReasonV1::UnexplainedResidual));
    assert!(claim.differences.is_empty());
    assert_eq!(activity(6100).differences, vec![amount(10)]);

    // Selected, the card's own report of 450.00 owed subtracts the same.
    publish(&mut state, report(6200, "D-1", 450, 1));
    let response =
        PositionEngine::query(&state, &read_basis(&state, REQUESTED), &household).unwrap();
    assert!(response.selected_basis.contains(&id(6200)));
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(800)));
}

#[test]
fn cur_018_outside_perimeter_contributes_nothing() {
    let mut state = household(500);
    adopt_perimeter(
        &mut state,
        None,
        None,
        SourceValue::Known(vec![share(CHECKING, 1, 1)]),
    );
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, SAVINGS]),
        AggregateV1::Exact(dollars(1000))
    );
}

// Brokerage overlap. Brokerage total T is declared over cash C and holdings
// H, each a USD asset owned 1/1. C reports 2,000.00.

/// Brokerage total T.
const BROKERAGE: u32 = 4500;

/// A request that declares T, a USD asset owned 1/1 with the S1 alias
/// `"T-1"`, over `parts`.
fn brokerage_total(parts: &[u32]) -> CatalogRequestV1 {
    let mut request = checking(BROKERAGE, S1, "T");
    request.overlaps = parts.iter().map(|n| id(n + 1)).collect();
    request
}

/// T over C and H, where C reports 2,000.00. T reports `total` and H a
/// market value of `holdings`; `None` reports nothing.
fn brokerage(total: Option<i128>, holdings: Option<i128>) -> DomainState {
    let mut state = positions();
    add_account(&mut state, CASH, AccountClass::Asset, 1, "C");
    add_account(&mut state, HOLDINGS, AccountClass::Asset, 1, "H");
    let plan = CatalogEngine::set(&state, &brokerage_total(&[CASH, HOLDINGS])).unwrap();
    apply(&mut state, &plan);
    publish(&mut state, report(7000, "C-1", 2000, 1));
    if let Some(value) = holdings {
        publish(&mut state, report(7010, "H-1", value, 1));
    }
    if let Some(value) = total {
        publish(&mut state, report(7020, "T-1", value, 1));
    }
    state
}

const BROKERED: &[u32] = &[BROKERAGE, CASH, HOLDINGS];

#[test]
fn cur_018_brokerage_total_counts_once() {
    let state = brokerage(Some(10000), Some(8000));
    assert_eq!(
        total(&state, REQUESTED, BROKERED),
        AggregateV1::Exact(dollars(10000))
    );
}

#[test]
fn cur_018_brokerage_parts_when_total_unknown() {
    let state = brokerage(None, Some(8000));
    assert_eq!(
        total(&state, REQUESTED, BROKERED),
        AggregateV1::Exact(dollars(10000))
    );
}

#[test]
fn cur_018_brokerage_unresolved_overlap() {
    let state = brokerage(None, None);
    assert_eq!(
        subtotal(&total(&state, REQUESTED, BROKERED)),
        (
            amount(2000),
            vec![
                (id(HOLDINGS + 1), OmissionReasonV1::OverlapUnresolved),
                (id(BROKERAGE + 1), OmissionReasonV1::OverlapUnresolved),
            ]
        )
    );
}

#[test]
fn cur_018_brokerage_total_wins_when_parts_disagree() {
    let state = brokerage(Some(10000), Some(7900));
    assert_eq!(
        total(&state, REQUESTED, BROKERED),
        AggregateV1::Exact(dollars(10000))
    );
}

#[test]
fn cur_018_overlap_declaration_rules() {
    // Parts C and H, part R, which a revision closes, part P owned 1/2, and
    // part Q.
    const C: u32 = 830;
    const H: u32 = 840;
    const R: u32 = 860;
    const P: u32 = 880;
    const Q: u32 = 890;
    let mut state = world();
    for (n, name) in [(C, "C"), (H, "H"), (R, "R"), (Q, "Q")] {
        let plan = CatalogEngine::set(&state, &checking(n, S1, name)).unwrap();
        state = admitted(&state, &plan);
    }
    let mut half = checking(P, S1, "P");
    half.ownership.share = Fraction::new(1, 2).unwrap();
    let plan = CatalogEngine::set(&state, &half).unwrap();
    state = admitted(&state, &plan);
    let mut closed = checking(R, S1, "R");
    closed.revision_id = id(R + 3);
    closed.prior_revision = Some(id(R + 2));
    closed.catalog.lifecycle = Lifecycle::Closed;
    let plan = CatalogEngine::set(&state, &closed).unwrap();
    state = admitted(&state, &plan);

    let refuses = |state: &DomainState, request: &CatalogRequestV1| {
        refusal::refuses(CatalogEngine::set(state, request), "overlaps");
    };
    // An overlap list on a revision.
    let mut revision = checking(Q, S1, "Q");
    revision.revision_id = id(Q + 3);
    revision.prior_revision = Some(id(Q + 2));
    revision.overlaps = vec![id(C + 1)];
    refuses(&state, &revision);
    revision.overlaps = vec![];
    assert!(CatalogEngine::set(&state, &revision).is_ok());
    // A total owned 2/4 over part P, owned 1/2: the same share.
    let mut request = brokerage_total(&[P]);
    request.ownership.share = Fraction::new(2, 4).unwrap();
    assert!(CatalogEngine::set(&state, &request).is_ok());
    // An undeclared part, a closed part, the total itself, which does not
    // exist yet, a repeated part and a part owned at another share.
    for parts in [
        vec![id(999)],
        vec![id(R + 1)],
        vec![id(BROKERAGE + 1)],
        vec![id(C + 1), id(C + 1)],
        vec![id(P + 1)],
    ] {
        let mut request = brokerage_total(&[]);
        request.overlaps = parts;
        refuses(&state, &request);
    }

    // T over C and H. Its component lists the parts, and replay re-admits it.
    let plan = CatalogEngine::set(&state, &brokerage_total(&[H, C])).unwrap();
    let AuthoritativeRecordV1::AccountComponent(root) = &plan.records[0] else {
        panic!("the total's component")
    };
    assert_eq!(root.overlapping_components, vec![id(C + 1), id(H + 1)]);
    let mut forged = plan.records.clone();
    if let AuthoritativeRecordV1::AccountComponent(root) = &mut forged[0] {
        root.overlapping_components = vec![id(C + 1), id(R + 1)];
    }
    refused(&state, forged, "overlaps");
    state = admitted(&state, &plan);

    // A second total over a part T lists, or over T itself, is refused; one
    // over Q is not.
    let second = |parts: Vec<ComponentId>| {
        let mut request = checking(870, S1, "U");
        request.overlaps = parts;
        request
    };
    refuses(&state, &second(vec![id(C + 1)]));
    refuses(&state, &second(vec![id(BROKERAGE + 1)]));
    assert!(CatalogEngine::set(&state, &second(vec![id(Q + 1)])).is_ok());
}

/// A's position on `requested`, evaluated at `instant`.
fn query_at(state: &DomainState, requested: &str, instant: &str) -> PositionResponseV1 {
    let mut read = serde_json::to_value(read_basis(state, requested)).unwrap();
    read["evaluation_instant"] = json!(instant);
    let read: ReadBasis = serde_json::from_value(read).unwrap();
    PositionEngine::query(state, &read, &only(CHECKING)).unwrap()
}

/// Commit family 104's next revision, effective from 2026-11-01, which sets
/// the freshness thresholds to `thresholds`.
fn adopt_thresholds(
    state: &mut DomainState,
    prior: Option<u32>,
    thresholds: SourceValue<Vec<FreshnessThresholdV1>>,
) {
    let mut r = request(prior, scope(Some("2026-11-01"), None));
    r.policy_id = id(104);
    r.freshness_thresholds = change(state, thresholds);
    let plan = PolicyEngine::set(state, &r).unwrap();
    apply(state, &plan);
}

/// The one freshness label, on the one selected assertion, with its
/// threshold in seconds.
fn label(response: &PositionResponseV1) -> (FreshnessStatus, u64) {
    let [freshness] = response.freshness.as_slice() else {
        panic!("one label, not {:?}", response.freshness)
    };
    assert_eq!(response.selected_basis, vec![freshness.source]);
    let selected = response
        .assertions
        .iter()
        .find(|a| RecordId::from(a.id) == freshness.source)
        .unwrap();
    assert_eq!(freshness.as_of, selected.as_of);
    (freshness.status, freshness.threshold_seconds.0)
}

#[test]
fn cur_018_1_no_freshness_threshold_is_not_assessed() {
    let mut state = positions();
    publish(
        &mut state,
        Report::posted(2000, S1, 1200, "2026-11-05").records(),
    );
    // No revision sets a threshold.
    let response = query(&state, "2026-11-06");
    assert_eq!(label(&response), (FreshnessStatus::NotAssessed, 0));
    // A threshold for S2 alone sets none for S1.
    adopt_thresholds(
        &mut state,
        None,
        SourceValue::Known(vec![threshold(S2, 60)]),
    );
    for instant in ["2026-11-05T00:00:00Z", "2026-12-31T00:00:00Z"] {
        let response = query_at(&state, "2026-11-06", instant);
        assert_eq!(label(&response), (FreshnessStatus::NotAssessed, 0));
    }
}

#[test]
fn cur_018_freshness_of_an_instant() {
    let mut state = positions();
    publish(
        &mut state,
        Report::posted(2000, S1, 1200, "2026-11-05T12:00:00Z").records(),
    );
    adopt_thresholds(
        &mut state,
        None,
        SourceValue::Known(vec![threshold(S1, 86_400)]),
    );
    for (instant, status) in [
        ("2026-11-06T11:00:00Z", FreshnessStatus::Fresh),
        ("2026-11-06T13:00:00Z", FreshnessStatus::Stale),
    ] {
        let response = query_at(&state, "2026-11-06", instant);
        assert_eq!(label(&response), (status, 86_400), "{instant}");
    }
    // A later revision that sets the threshold `Unknown` labels it so.
    adopt_thresholds(&mut state, Some(1), SourceValue::Unknown);
    let response = query_at(&state, "2026-11-06", "2026-11-06T11:00:00Z");
    assert_eq!(label(&response), (FreshnessStatus::Unknown, 0));
}

#[test]
fn cur_018_freshness_of_a_date() {
    let mut state = positions();
    publish(
        &mut state,
        Report::posted(2000, S1, 1200, "2026-11-05").records(),
    );
    adopt_thresholds(
        &mut state,
        None,
        SourceValue::Known(vec![threshold(S1, 172_800)]),
    );
    // The date spans 2026-11-04T10:00Z to 2026-11-06T12:00Z.
    for (instant, status) in [
        ("2026-11-06T09:00:00Z", FreshnessStatus::Fresh),
        ("2026-11-07T12:00:00Z", FreshnessStatus::Unknown),
        ("2026-11-09T00:00:00Z", FreshnessStatus::Stale),
    ] {
        let response = query_at(&state, "2026-11-06", instant);
        assert_eq!(label(&response), (status, 172_800), "{instant}");
    }
}

/// A's opening of 3,300 at the end of 2026-11-01 and a -100 leg on
/// 2026-11-03, so A's anchored balance is 3,200 from then on.
fn anchored() -> DomainState {
    let mut state = positions();
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    apply(&mut state, &plan);
    movement(&mut state, 3000, -100, "2026-11-03");
    state
}

#[test]
fn cur_018_3_stale_assertion_stays_labeled() {
    let mut state = anchored();
    publish(
        &mut state,
        Report::posted(2000, S1, 3250, "2026-11-03").records(),
    );
    adopt_thresholds(
        &mut state,
        None,
        SourceValue::Known(vec![threshold(S1, 86_400)]),
    );
    // Evaluated on 2026-11-27, the 2026-11-03 balance is stale.
    let response = query(&state, "2026-11-06");
    assert_eq!(label(&response), (FreshnessStatus::Stale, 86_400));
    assert_eq!(response.selected_basis, vec![id(2000)]);
    assert_eq!(response.assertions[0].amount, amount(3250));
    assert_eq!(
        response.anchored_balance[0].amount,
        SourceValue::Known(amount(3200))
    );
    // The stale assertion is A's amount, not the anchored balance.
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(3250)));
}

/// Date `request`'s legs, postings and bookkeeping on `day`.
fn dated(request: &mut ActivityRequestV1, day: &str) {
    for item in &mut request.legs {
        item.leg.effective = date(day);
        item.leg.posting = date(day);
    }
    if let ActivityStatusV1::Posted(PostedActivityV1 { terms, .. }) = &mut request.status {
        terms.bookkeeping_date = date(day);
        for posting in &mut terms.postings {
            posting.effective = date(day);
            posting.posting = date(day);
        }
    }
}

#[test]
fn cur_018_pending_stays_separate() {
    let mut state = anchored();
    publish(
        &mut state,
        Report::posted(2000, S1, 3200, "2026-11-05").records(),
    );
    let before = query(&state, "2026-11-06");
    assert!(before.pending.is_empty());

    // A pending -80 on A, effective 2026-11-04.
    let binding = evidence(&mut state, 3200, -80, None);
    let mut request = pending(binding, 3300);
    dated(&mut request, "2026-11-04");
    let leg = request.legs[0].leg.id;
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    apply(&mut state, &plan);

    let response = query(&state, "2026-11-06");
    let [held] = response.pending.as_slice() else {
        panic!("one pending movement")
    };
    assert_eq!(held.account, account(CHECKING));
    assert_eq!(held.component, id(CHECKING + 1));
    assert_eq!(held.amount, amount(-80));
    assert_eq!(held.effective, date("2026-11-04"));
    assert_eq!(held.evidence, vec![RecordId::from(leg), id(3200)]);
    // Nothing else changes: the pending amount is not in the anchored
    // balance, the selected amount or the aggregate.
    assert_eq!(response.assertions, before.assertions);
    assert_eq!(response.selected_basis, before.selected_basis);
    assert_eq!(response.anchored_balance, before.anchored_balance);
    assert_eq!(response.movements, before.movements);
    assert_eq!(response.missing_inputs, before.missing_inputs);
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(3200)));
    // Before its effective date it is not listed.
    assert!(query(&state, "2026-11-03").pending.is_empty());

    // A posted adoption consumes it.
    let source = evidence(&mut state, 3210, -80, Some(id(3200)));
    let mut request = posted(source, 3400, EXPENSE);
    request.movement_mut().prior_pending = Some(id(3300));
    dated(&mut request, "2026-11-04");
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    apply(&mut state, &plan);
    let response = query(&state, "2026-11-06");
    assert!(response.pending.is_empty());
    assert_eq!(
        response.anchored_balance[0].amount,
        SourceValue::Known(amount(3120))
    );
}

/// A Balance request on A at the end of `day` for observation `n`.
fn balance_request(state: &DomainState, n: u32, day: &str) -> ReconciliationRequestV1 {
    ReconciliationRequestV1 {
        kind: ReconciliationKindV1::Balance,
        scope: AccountScope {
            accounts: vec![account(CHECKING)],
            components: vec![],
        },
        cutoffs: scope(None, Some(day)),
        evidence: vec![id(n)],
        exclusions: vec![],
        basis: read_basis(state, day),
    }
}

/// The anchored state with observation 2000 from `report`, and A's position
/// on `requested`.
fn reported(report: &Report, requested: &str) -> (DomainState, PositionResponseV1) {
    let mut state = anchored();
    publish(&mut state, report.records());
    let response = query(&state, requested);
    (state, response)
}

#[test]
fn cur_018_discrepancy_only_for_comparable_balances() {
    // A selected posted 3,250 against the anchored 3,200 on 2026-11-05.
    let (state, response) = reported(&Report::posted(2000, S1, 3250, "2026-11-05"), "2026-11-05");
    let [entry] = response.discrepancies.as_slice() else {
        panic!("one discrepancy, not {:?}", response.discrepancies)
    };
    assert_eq!(entry.differences, vec![amount(50)]);
    // It names the claim the reconciliation engine evaluates, unrecorded.
    let request = balance_request(&state, 2000, "2026-11-05");
    let claim = ReconciliationEngine::evaluate(&state, &request).unwrap();
    assert_eq!(
        (entry.claim, &entry.differences, &entry.reasons),
        (claim.id, &claim.differences, &claim.reasons)
    );
    assert!(!state.records().contains_key(&RecordId::from(claim.id)));
    // Neither balance moves.
    assert_eq!(
        response.anchored_balance[0].amount,
        SourceValue::Known(amount(3200))
    );
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(3250)));

    // An equal posted balance yields none.
    let (_, response) = reported(&Report::posted(2000, S1, 3200, "2026-11-05"), "2026-11-05");
    assert_eq!(response.selected_basis, vec![id(2000)]);
    assert!(response.discrepancies.is_empty());

    // An `Available` balance of 3,000 yields none.
    let mut available = Report::posted(2000, S1, 3000, "2026-11-05");
    available.kind = BalanceKindV1::Available;
    let (_, response) = reported(&available, "2026-11-05");
    assert_eq!(listed(&response), vec![id(2000)]);
    assert!(response.discrepancies.is_empty());

    // A posted balance as of an instant has no civil date to compare.
    let instant = Report::posted(2000, S1, 3250, "2026-11-05T12:00:00Z");
    let (_, response) = reported(&instant, "2026-11-06");
    assert_eq!(response.selected_basis, vec![id(2000)]);
    assert!(response.discrepancies.is_empty());
}

#[test]
fn cur_018_anchored_balance_and_balance_claim_add_the_same_legs() {
    // A opens at 3,300 at the end of 2026-11-01. Its legs are -40 before
    // that cutoff, -20 on it, -100 after it and -7 after 2026-11-05.
    // Adoption refuses a leg on or before an opening's cutoff, so the
    // opening is planned before the first two legs commit.
    let mut state = positions();
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    movement(&mut state, 3000, -40, "2026-10-30");
    movement(&mut state, 3100, -20, "2026-11-01");
    apply(&mut state, &plan);
    movement(&mut state, 3200, -100, "2026-11-03");
    movement(&mut state, 3300, -7, "2026-11-08");

    // The position adds only the -100 leg to the opening.
    let response = query(&state, "2026-11-05");
    assert_eq!(response.movements, vec![moved(1, -100)]);
    assert_eq!(
        response.anchored_balance[0].amount,
        SourceValue::Known(amount(3200))
    );

    // The Balance claim adds the same leg, so a posted 3,200 agrees with
    // it, and the position that selects that balance reports no discrepancy.
    let mut differing = state.clone();
    publish(
        &mut state,
        Report::posted(2000, S1, 3200, "2026-11-05").records(),
    );
    let request = balance_request(&state, 2000, "2026-11-05");
    let claim = ReconciliationEngine::evaluate(&state, &request).unwrap();
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert!(claim.differences.is_empty());
    let response = query(&state, "2026-11-05");
    assert_eq!(response.selected_basis, vec![id(2000)]);
    assert!(response.discrepancies.is_empty());

    // A posted 3,260 differs by 60, and the position names the claim.
    publish(
        &mut differing,
        Report::posted(2000, S1, 3260, "2026-11-05").records(),
    );
    let request = balance_request(&differing, 2000, "2026-11-05");
    let claim = ReconciliationEngine::evaluate(&differing, &request).unwrap();
    assert_eq!(claim.differences, vec![amount(60)]);
    let response = query(&differing, "2026-11-05");
    let [entry] = response.discrepancies.as_slice() else {
        panic!("one discrepancy, not {:?}", response.discrepancies)
    };
    assert_eq!(
        (entry.claim, &entry.differences, &entry.reasons),
        (claim.id, &claim.differences, &claim.reasons)
    );
}

/// A's opening of 3,300 at the end of 2026-11-01 with a leg of -1 on each
/// of `before`, on or before that cutoff, and a leg of -3 effective on
/// 2026-10-31 and posted on 2026-11-04; then legs of -100 on 2026-11-03,
/// which it returns, and -7 on 2026-11-08, and S1's posted 3,250 as of
/// 2026-11-05.
fn claim_world(before: &[&str]) -> (DomainState, LegId) {
    let mut state = positions();
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    for (i, day) in (0..).zip(before) {
        movement(&mut state, 3000 + 20 * i, -1, day);
    }
    let (evidence, mut late) = activity(account(CHECKING), 3500, -3, "2026-10-31");
    for item in &mut late.legs {
        item.leg.posting = date("2026-11-04");
    }
    for posting in &mut late.terms_mut().postings {
        posting.posting = date("2026-11-04");
    }
    publish(&mut state, evidence);
    let late = RecognitionEngine::adopt(&state, &late).unwrap();
    apply(&mut state, &late);
    apply(&mut state, &plan);
    let after = movement(&mut state, 3600, -100, "2026-11-03");
    movement(&mut state, 3700, -7, "2026-11-08");
    publish(
        &mut state,
        Report::posted(2000, S1, 3250, "2026-11-05").records(),
    );
    (state, after)
}

#[test]
fn cur_018_balance_claim_names_only_legs_after_the_anchor() {
    let (state, after) = claim_world(&["2026-10-30", "2026-11-01"]);
    let request = balance_request(&state, 2000, "2026-11-05");
    let claim = ReconciliationEngine::evaluate(&state, &request).unwrap();
    // The claim names the anchor's segment and the one leg after its cutoff
    // and on or before the boundary.
    let mut named = vec![RecordId::from(id::<SegmentId>(707)), after.into()];
    named.sort();
    assert_eq!(claim.accounting_dependencies, named);
    assert_eq!(claim.differences, vec![amount(50)]);

    // More legs on or before the cutoff change nothing the claim names.
    let (more, _) = claim_world(&["2026-10-28", "2026-10-29", "2026-10-30", "2026-11-01"]);
    let again =
        ReconciliationEngine::evaluate(&more, &balance_request(&more, 2000, "2026-11-05")).unwrap();
    assert_eq!(again.accounting_dependencies, named);
    assert_eq!(again.dependency_digest, claim.dependency_digest);

    // The position's discrepancy names that claim.
    let response = query(&state, "2026-11-05");
    let [entry] = response.discrepancies.as_slice() else {
        panic!("one discrepancy, not {:?}", response.discrepancies)
    };
    assert_eq!(
        (entry.component, entry.observation),
        (id(CHECKING + 1), id(2000))
    );
    assert_eq!(
        (entry.claim, &entry.differences, &entry.reasons),
        (claim.id, &claim.differences, &claim.reasons)
    );

    // By posting date the claim names the same leg, and not the leg
    // effective before the cutoff and posted after it.
    let mut by_posting = request;
    by_posting.cutoffs.basis = DateBasis::Posting;
    let claim = ReconciliationEngine::evaluate(&state, &by_posting).unwrap();
    assert_eq!(claim.accounting_dependencies, named);
}

/// Coverage of effective dates from `start` to `end` with `status`.
fn covered(start: &str, end: &str, status: CoverageStatus) -> CoverageV1 {
    CoverageV1 {
        scope: scope(Some(start), Some(end)),
        status,
    }
}

#[test]
fn cur_018_coverage_of_the_selected_balance_date() {
    // A's balance as of 2026-11-05 comes in S1's receipt R1, which reports
    // that date complete. In one later commit S1's R2 reports October and a
    // partial November, and a receipt with a lower ID reports the date
    // complete. S1's R3, committed last, reports only October, and S2's R4
    // reports the date complete.
    let october = covered("2026-10-01", "2026-10-31", CoverageStatus::Complete);
    let november = covered("2026-11-01", "2026-11-05", CoverageStatus::Partial);
    let complete = covered("2026-11-05", "2026-11-05", CoverageStatus::Complete);
    let mut state = positions();
    let mut selected = Report::posted(2000, S1, 1200, "2026-11-05");
    selected.coverage = vec![complete.clone()];
    publish(&mut state, selected.records());
    publish(
        &mut state,
        vec![
            receipt(1960, S1, vec![complete.clone()]),
            receipt(1980, S1, vec![october.clone(), november.clone()]),
        ],
    );
    publish(&mut state, vec![receipt(1970, S1, vec![october.clone()])]);
    publish(&mut state, vec![receipt(1990, S2, vec![complete])]);
    let response = query(&state, "2026-11-06");
    assert_eq!(response.selected_basis, vec![id(2000)]);
    let entry = BalanceCoverageV1 {
        observation: id(2000),
        receipt: id(1980),
        entries: vec![november],
    };
    assert_eq!(response.coverage, vec![entry]);

    // With no receipt from S1 that covers the date, there is no entry.
    let mut state = positions();
    publish(
        &mut state,
        Report::posted(2000, S1, 1200, "2026-11-05").records(),
    );
    publish(&mut state, vec![receipt(1970, S1, vec![october])]);
    assert!(query(&state, "2026-11-06").coverage.is_empty());
}

// Transfer overlap. Checking A, whose S1 alias is "A-1", sends 1,000.00 to
// savings B, whose S2 alias is "B-2", by one transfer association. Both are
// USD assets owned 1/1. The sending leg is dated 2026-11-04 and each
// receiving leg 2026-11-05. Each balance is as of 2026-11-05.

/// Savings B.
const SAVINGS_B: u32 = 4600;
/// The transfer association's family.
const TRANSFER: u32 = 5000;
const SENT: &str = "2026-11-04";
const RECEIVED: &str = "2026-11-05";
const AS_OF: &str = "2026-11-05";
const ASKED: &str = "2026-11-06";
const SCOPED: &[u32] = &[CHECKING, SAVINGS_B];

/// Declare B, owned 1/1.
fn declare_savings_b(state: &mut DomainState) {
    declare_savings_b_owned(state, 1, 1);
}

/// Declare B, owned `numerator / denominator`.
fn declare_savings_b_owned(state: &mut DomainState, numerator: i64, denominator: i64) {
    let mut request = catalog();
    request.revision_id = id(SAVINGS_B + 2);
    request.catalog.component_id = id(SAVINGS_B + 1);
    request.catalog.account_id = account(SAVINGS_B);
    request.ownership.account_id = account(SAVINGS_B);
    request.ownership.share = Fraction::new(numerator, denominator).unwrap();
    request.catalog.display_name = "B".into();
    request.catalog.aliases = vec![alias(S2, "B-2")];
    let plan = CatalogEngine::set(state, &request).unwrap();
    apply(state, &plan);
}

/// A and B, with no balance or transfer yet.
fn transfer_world() -> DomainState {
    let mut state = positions();
    declare_savings_b(&mut state);
    state
}

/// Movement line `n` from `connection` of `value` dated `day`: observation
/// `n`, its product `n + 1` and its facet `n + 2`.
fn line(
    n: u32,
    connection: u32,
    value: i128,
    day: &str,
) -> (Vec<AuthoritativeRecordV1>, SourceFacetBindingV1) {
    let binding = SourceFacetBindingV1 {
        observation: id(n),
        parse_product: id(n + 1),
        facet: id(n + 2),
        amount: amount(value),
    };
    let records = vec![
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(n),
            revision: RevisionV1::first(id(n)),
            source: from(connection),
            original_ids: vec![format!("line:{n}")],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: date(day),
            semantic_kind: ObservationKind::Movement,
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
                    lineage_key: binding.facet,
                    kind: ObservationKind::Movement,
                    amount: SourceValue::Known(amount(value)),
                    temporal: date(day),
                }],
            },
            balance_kinds: vec![],
        }),
    ];
    (records, binding)
}

/// Transfer leg `n + 5` on `account` of `value` dated `day`. With `lined`,
/// it commits line `n` from `connection` and allocates it to the leg.
fn transfer_leg(
    state: &mut DomainState,
    n: u32,
    connection: u32,
    account: AccountId,
    value: i128,
    day: &str,
    lined: bool,
) -> FinancialLegV1 {
    let mut allocations = vec![];
    if lined {
        let (records, binding) = line(n, connection, value, day);
        publish(state, records);
        allocations.push(EvidenceAllocationV1 {
            observation: binding.observation,
            facet: binding.facet,
            amount: binding.amount,
        });
    }
    FinancialLegV1 {
        id: id::<LegId>(n + 5),
        event_id: id(TRANSFER + 9),
        account_id: account,
        movement: amount(value),
        allocations,
        effective: date(day),
        posting: date(day),
        unresolved_residual: SourceValue::Absent,
        interpretation: SourceValue::Known(interpretation()),
    }
}

/// Revision `n` of the transfer family over `legs`, after `prior`, which
/// allocates `allocations` to the legs.
fn transfer_revision(
    n: u32,
    prior: Option<u32>,
    legs: &[LegId],
    allocations: Vec<QuantifiedFacetAllocationV1>,
) -> AuthoritativeRecordV1 {
    AuthoritativeRecordV1::AssociationRevision(AssociationRevisionV1 {
        id: id(n),
        revision: RevisionV1 {
            identity: id(TRANSFER),
            version: 1 + u32::from(prior.is_some()),
            prior: prior.map(id),
        },
        kind: RelationshipKind::Transfer,
        legs: legs.to_vec(),
        allocations,
        captured_allocations: vec![],
        recognitions: vec![],
        residuals: vec![amount(0)],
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

/// Commit the transfer: A's sending leg of 1,000.00, whose outflow line is
/// committed when `sent`, and one receiving leg on B for each of
/// `received`, whose receipt line is committed when its flag is set. It
/// returns the receiving legs.
fn transfer(state: &mut DomainState, sent: bool, received: &[(i128, bool)]) -> Vec<LegId> {
    let mut legs = vec![transfer_leg(
        state,
        5100,
        S1,
        account(CHECKING),
        -1000,
        SENT,
        sent,
    )];
    for (i, (value, lined)) in received.iter().enumerate() {
        let n = 5200 + 10 * u32::try_from(i).unwrap();
        legs.push(transfer_leg(
            state,
            n,
            S2,
            account(SAVINGS_B),
            *value,
            RECEIVED,
            *lined,
        ));
    }
    let ids: Vec<LegId> = legs.iter().map(|l| l.id).collect();
    let mut records: Vec<_> = legs
        .into_iter()
        .map(AuthoritativeRecordV1::FinancialLeg)
        .collect();
    records.push(transfer_revision(TRANSFER, None, &ids, vec![]));
    publish(state, records);
    ids[1..].to_vec()
}

/// Complete posting-date coverage from `start` through `end`.
fn posting_coverage(start: &str, end: &str) -> CoverageV1 {
    let mut scope = scope(Some(start), Some(end));
    scope.basis = DateBasis::Posting;
    CoverageV1 {
        scope,
        status: CoverageStatus::Complete,
    }
}

/// Receipt `n` from `connection` that reports complete posting-date
/// coverage from 2026-11-01 through 2026-11-05.
fn complete_through_as_of(n: u32, connection: u32) -> AuthoritativeRecordV1 {
    receipt(n, connection, vec![posting_coverage("2026-11-01", AS_OF)])
}

/// A reports `a` and B reports `b`, each a posted balance as of 2026-11-05.
/// The receipt of each source in `complete` reports complete posting-date
/// coverage from 2026-11-01 through 2026-11-05.
fn transfer_balances(state: &mut DomainState, a: i128, b: i128, complete: &[u32]) {
    for (n, connection, original, value) in [(2000, S1, "A-1", a), (2010, S2, "B-2", b)] {
        let mut report = Report::posted(n, connection, value, AS_OF);
        report.original_ids = vec![original];
        if complete.contains(&connection) {
            report.coverage = vec![posting_coverage("2026-11-01", AS_OF)];
        }
        publish(state, report.records());
    }
}

#[test]
fn cur_018_2_sender_included_receiver_excluded_adds_clearing_once() {
    let mut state = transfer_world();
    transfer(&mut state, true, &[(1000, false)]);
    transfer_balances(&mut state, 4000, 2000, &[S2]);
    // The 1,000.00 has left A and has not reached B, so it counts once as
    // clearing: 4,000.00 + 2,000.00 + 1,000.00.
    assert_eq!(
        total(&state, ASKED, SCOPED),
        AggregateV1::Exact(dollars(7000))
    );
}

#[test]
fn cur_018_2_receiver_included_suppresses_clearing() {
    let mut state = transfer_world();
    transfer(&mut state, true, &[(1000, true)]);
    transfer_balances(&mut state, 4000, 3000, &[]);
    assert_eq!(
        total(&state, ASKED, SCOPED),
        AggregateV1::Exact(dollars(7000))
    );
}

#[test]
fn cur_018_2_both_included_removes_overlap_once() {
    let mut state = transfer_world();
    transfer(&mut state, false, &[(1000, true)]);
    transfer_balances(&mut state, 5000, 3000, &[S1]);
    let response = PositionEngine::query(
        &state,
        &read_basis(&state, ASKED),
        &AccountScope {
            accounts: vec![],
            components: SCOPED.iter().map(|n| id(n + 1)).collect(),
        },
    )
    .unwrap();
    // A still holds the 1,000.00 and B already holds it, so it is removed
    // once: 5,000.00 + 3,000.00 - 1,000.00.
    assert_eq!(response.aggregate, AggregateV1::Exact(dollars(7000)));
    // Neither assertion is rewritten.
    let mut amounts: Vec<Amount> = response.assertions.iter().map(|a| a.amount).collect();
    amounts.sort_by_key(|a| a.coefficient());
    assert_eq!(amounts, vec![amount(3000), amount(5000)]);
    assert_eq!(response.selected_basis, vec![id(2000), id(2010)]);
}

#[test]
fn cur_018_2_balance_receipt_before_feed() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/journeys/position/transfer-overlap.json"
    ))
    .unwrap();
    let whole = |v: &serde_json::Value| -> i128 { v.as_i64().unwrap().into() };
    assert_eq!(fixture["unit"], "USD");
    assert_eq!(whole(&fixture["transfer"]["amount"]), 1000);
    assert_eq!(fixture["transfer"]["sent"], SENT);
    assert_eq!(fixture["transfer"]["received"], RECEIVED);
    let requested = fixture["requested"].as_str().unwrap();
    let [a, b] = fixture["balances"].as_array().unwrap().as_slice() else {
        panic!("two balances")
    };
    assert_eq!((&a["component"], &a["source"]), (&json!("A"), &json!("S1")));
    assert_eq!((&b["component"], &b["source"]), (&json!("B"), &json!("S2")));
    assert_eq!((&a["as_of"], &b["as_of"]), (&json!(AS_OF), &json!(AS_OF)));

    let mut state = transfer_world();
    let [receiving] = transfer(
        &mut state,
        a["line"].as_bool().unwrap(),
        &[(1000, b["line"].as_bool().unwrap())],
    )[..] else {
        panic!("one receiving leg")
    };
    transfer_balances(&mut state, whole(&a["amount"]), whole(&b["amount"]), &[]);
    // B's balance arrived before B's feed, so it may or may not include the
    // receipt.
    let before = &fixture["before_feed"];
    assert_eq!(
        total(&state, requested, SCOPED),
        AggregateV1::Range {
            low: dollars(whole(&before["low"])),
            high: dollars(whole(&before["high"])),
        }
    );

    // B's feed brings the receipt line and complete coverage, and the next
    // revision of the association allocates the line to the receiving leg.
    let feed = &fixture["feed"];
    assert_eq!(
        (&feed["component"], &feed["source"]),
        (&json!("B"), &json!("S2"))
    );
    assert!(feed["line"].as_bool().unwrap());
    let (records, binding) = line(5300, S2, 1000, RECEIVED);
    publish(&mut state, records);
    let coverage = &feed["complete_coverage"];
    publish(
        &mut state,
        vec![receipt(
            5310,
            S2,
            vec![posting_coverage(
                coverage["start"].as_str().unwrap(),
                coverage["end"].as_str().unwrap(),
            )],
        )],
    );
    publish(
        &mut state,
        vec![transfer_revision(
            TRANSFER + 1,
            Some(TRANSFER),
            &[id::<LegId>(5105), receiving],
            vec![QuantifiedFacetAllocationV1 {
                source: binding,
                leg: receiving,
                allocated: amount(1000),
                mode: FacetAllocationModeV1::Additive,
            }],
        )],
    );
    assert_eq!(
        total(&state, requested, SCOPED),
        AggregateV1::Exact(dollars(whole(&fixture["after_feed"]["exact"])))
    );
}

#[test]
fn cur_018_2_partial_receipts() {
    let mut state = transfer_world();
    transfer(&mut state, true, &[(600, true), (400, false)]);
    transfer_balances(&mut state, 4000, 2600, &[S2]);
    // Only the 400.00 receipt is in flight: 4,000.00 + 2,600.00 + 400.00.
    assert_eq!(
        total(&state, ASKED, SCOPED),
        AggregateV1::Exact(dollars(7000))
    );
}

#[test]
fn cur_018_2_unknown_amount_is_indeterminate() {
    let mut state = transfer_world();
    let [receiving] = transfer(&mut state, true, &[(1000, false)])[..] else {
        panic!("one receiving leg")
    };
    let Some(AuthoritativeRecordV1::FinancialLeg(leg)) =
        state.records_mut().get_mut(&RecordId::from(receiving))
    else {
        panic!("the receiving leg")
    };
    leg.unresolved_residual = SourceValue::Unknown;
    transfer_balances(&mut state, 4000, 2000, &[S2]);
    let AggregateV1::Indeterminate {
        components,
        obstructions,
    } = total(&state, ASKED, SCOPED)
    else {
        panic!("an indeterminate aggregate")
    };
    assert_eq!(
        obstructions,
        vec![AggregateObstructionV1::TransferMembership]
    );
    assert_eq!(
        components
            .iter()
            .map(|c| (c.component, c.amount.clone()))
            .collect::<Vec<_>>(),
        vec![
            (id(CHECKING + 1), SourceValue::Known(amount(4000))),
            (id(SAVINGS_B + 1), SourceValue::Known(amount(2000))),
        ]
    );
}

#[test]
fn cur_018_journal_balance_membership() {
    // A's anchored balance adds its live legs after the cutoff, so it
    // includes a sending leg dated on or before the requested date.
    let mut state = anchored();
    declare_savings_b(&mut state);
    let sending = movement(&mut state, 3100, -1000, SENT);
    let receiving = transfer_leg(
        &mut state,
        5200,
        S2,
        account(SAVINGS_B),
        1000,
        RECEIVED,
        false,
    );
    let receiving_id = receiving.id;
    publish(
        &mut state,
        vec![
            AuthoritativeRecordV1::FinancialLeg(receiving),
            transfer_revision(TRANSFER, None, &[sending, receiving_id], vec![]),
        ],
    );
    let mut report = Report::posted(2010, S2, 2000, AS_OF);
    report.original_ids = vec!["B-2"];
    publish(&mut state, report.records());
    // A's 3,300.00 opening less 100.00 and 1,000.00 is 2,200.00. B may or
    // may not include the receipt: 4,200.00 to 5,200.00.
    assert_eq!(
        total(&state, ASKED, SCOPED),
        AggregateV1::Range {
            low: dollars(4200),
            high: dollars(5200),
        }
    );
    // Complete coverage shows that B excludes it, so it is in flight.
    publish(&mut state, vec![complete_through_as_of(5310, S2)]);
    assert_eq!(
        total(&state, ASKED, SCOPED),
        AggregateV1::Exact(dollars(5200))
    );
}

#[test]
fn cur_018_transfer_beside_an_omission() {
    let mut state = transfer_world();
    add_account(&mut state, CASH, AccountClass::Asset, 1, "C");
    transfer(&mut state, true, &[(1000, false)]);
    transfer_balances(&mut state, 4000, 2000, &[]);
    let scoped = [CHECKING, SAVINGS_B, CASH];
    // C has no amount, and B may or may not include the receipt. A known
    // subtotal holds one amount, so the aggregate has none.
    let AggregateV1::Indeterminate { obstructions, .. } = total(&state, ASKED, &scoped) else {
        panic!("an indeterminate aggregate")
    };
    assert_eq!(
        obstructions,
        vec![
            AggregateObstructionV1::TransferMembership,
            AggregateObstructionV1::UnknownOpening
        ]
    );
    // Once coverage shows that B excludes the receipt, the subtotal adds it.
    publish(&mut state, vec![complete_through_as_of(5310, S2)]);
    assert_eq!(
        subtotal(&total(&state, ASKED, &scoped)),
        (
            amount(7000),
            vec![(id(CASH + 1), OmissionReasonV1::UnknownOpening)]
        )
    );
}

#[test]
fn cur_018_transfer_into_a_represented_part() {
    // Total T counts in place of its cash part C, so C's own lines never
    // show whether T's balance includes a receipt on C.
    let mut state = brokerage(Some(10000), Some(8000));
    publish(&mut state, report(2030, "A-1", 4000, 1));
    let sending = transfer_leg(&mut state, 5100, S1, account(CHECKING), -1000, SENT, true);
    let receiving = transfer_leg(&mut state, 5200, S1, account(CASH), 1000, RECEIVED, true);
    let legs = [sending.id, receiving.id];
    publish(
        &mut state,
        vec![
            AuthoritativeRecordV1::FinancialLeg(sending),
            AuthoritativeRecordV1::FinancialLeg(receiving),
            transfer_revision(TRANSFER, None, &legs, vec![]),
        ],
    );
    // A includes the outflow. T may or may not include the receipt:
    // 4,000.00 + 10,000.00, up to 1,000.00 more in flight.
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, BROKERAGE, CASH, HOLDINGS]),
        AggregateV1::Range {
            low: dollars(14000),
            high: dollars(15000),
        }
    );
}

#[test]
fn cur_018_transfer_inside_one_counted_total() {
    // Total T counts in place of cash C and holdings H, so 1,000.00 moving
    // from C to H stays inside T's amount.
    let mut state = brokerage(Some(10000), Some(8000));
    let sending = transfer_leg(&mut state, 5100, S1, account(CASH), -1000, SENT, false);
    let receiving = transfer_leg(
        &mut state,
        5200,
        S1,
        account(HOLDINGS),
        1000,
        RECEIVED,
        false,
    );
    let legs = [sending.id, receiving.id];
    publish(
        &mut state,
        vec![
            AuthoritativeRecordV1::FinancialLeg(sending),
            AuthoritativeRecordV1::FinancialLeg(receiving),
            transfer_revision(TRANSFER, None, &legs, vec![]),
        ],
    );
    assert_eq!(
        total(&state, REQUESTED, BROKERED),
        AggregateV1::Exact(dollars(10000))
    );
}

/// The relationship source of the S2 transfer's captured rows.
const RELATIONSHIPS: u32 = 900;

/// The S2 transfer as admitted: 1,000.00 leaves checking A (account 10)
/// for accounts 60 and 70 as 600.00 and 400.00, and a separate 10.00 fee
/// leg leaves A as well. Each leg allocates a captured row from the
/// relationship source. Each account gets an alias from `connection`.
fn admitted_s2(connection: u32) -> (DomainState, AssociationRequestV1) {
    let (mut state, request) = association_fixtures::transfer_request();
    for (n, original) in [(CHECKING, "A-1"), (60, "S-1"), (70, "T-1")] {
        let current = CatalogEngine::current(&state, id(n + 1)).unwrap();
        let mut revision = catalog();
        revision.revision_id = id(n + 3);
        revision.prior_revision = Some(current.id);
        revision.catalog = current.catalog;
        revision.catalog.aliases = vec![alias(connection, original)];
        revision.ownership.account_id = account(n);
        let plan = CatalogEngine::set(&state, &revision).unwrap();
        apply(&mut state, &plan);
    }
    (state, request)
}

/// Commit `request`'s legs and association revision.
fn admit(state: &mut DomainState, request: AssociationRequestV1) {
    let mut records: Vec<_> = request
        .legs
        .into_iter()
        .map(AuthoritativeRecordV1::FinancialLeg)
        .collect();
    records.push(AuthoritativeRecordV1::AssociationRevision(request.revision));
    publish(state, records);
}

/// Posted balances from `connection` as of 2026-11-10 of 4,000.00 for A,
/// 600.00 for 60 and 400.00 for 70, each receipt reporting `coverage`.
fn s2_balances(state: &mut DomainState, connection: u32, coverage: Vec<CoverageV1>) {
    s2_reported(state, connection, coverage, [4000, 600, 400]);
}

/// Posted balances from `connection` as of 2026-11-10 of `values` for A, 60
/// and 70, each receipt reporting `coverage`.
fn s2_reported(
    state: &mut DomainState,
    connection: u32,
    coverage: Vec<CoverageV1>,
    values: [i128; 3],
) {
    for ((n, original), value) in [(6000, "A-1"), (6010, "S-1"), (6020, "T-1")]
        .into_iter()
        .zip(values)
    {
        let mut report = Report::posted(n, connection, value, "2026-11-10");
        report.original_ids = vec![original];
        report.coverage = coverage.clone();
        publish(state, report.records());
    }
}

#[test]
fn cur_018_transfer_fee_leg_moves_no_funds() {
    let (mut state, mut request) = admitted_s2(S1);
    // Each S1 balance as of 2026-11-10 includes its movement line. The fee
    // line has not arrived, and no coverage rules it out.
    for (i, leg) in request.legs.iter_mut().take(3).enumerate() {
        let n = 6100 + 10 * u32::try_from(i).unwrap();
        let TemporalValue::Date { civil, .. } = leg.effective else {
            panic!("a dated leg")
        };
        let (records, binding) = line(n, S1, leg.movement.coefficient(), &civil.to_string());
        publish(&mut state, records);
        leg.allocations = vec![EvidenceAllocationV1 {
            observation: binding.observation,
            facet: binding.facet,
            amount: binding.amount,
        }];
    }
    admit(&mut state, request);
    s2_balances(&mut state, S1, vec![]);
    // Every balance includes its share of the transfer, and the fee moves
    // no funds between them, so nothing is in flight.
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, 60, 70]),
        AggregateV1::Exact(dollars(5000))
    );
}

#[test]
fn cur_018_admitted_transfer_rows_decide_membership() {
    // The balances come from the relationship source, whose captured rows,
    // dated 2026-11-01 to 2026-11-05, are on or before their as-of.
    let (mut state, request) = admitted_s2(RELATIONSHIPS);
    admit(&mut state, request);
    s2_balances(&mut state, RELATIONSHIPS, vec![]);
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, 60, 70]),
        AggregateV1::Exact(dollars(5000))
    );
    // Balances from S1 have no S1 line on the legs, and a relationship row
    // never stands for one, so complete S1 coverage proves nothing:
    // 5,000.00, less or plus 1,000.00.
    let (mut state, request) = admitted_s2(S1);
    admit(&mut state, request);
    s2_balances(
        &mut state,
        S1,
        vec![posting_coverage("2026-11-01", "2026-11-10")],
    );
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, 60, 70]),
        AggregateV1::Range {
            low: dollars(4000),
            high: dollars(6000),
        }
    );
}

/// The S2 transfer with an S1 bank line matched to each movement leg whose
/// entry in `days` gives the line's date: A's outflow, then the receipts on
/// 60 and 70.
fn matched_s2(days: [Option<&str>; 3]) -> (DomainState, AssociationRequestV1) {
    let (mut state, mut request) = admitted_s2(S1);
    for (i, day) in days.into_iter().enumerate() {
        let Some(day) = day else { continue };
        let leg = &request.legs[i];
        let n = 6100 + 10 * u32::try_from(i).unwrap();
        let (records, binding) = line(n, S1, leg.movement.coefficient(), day);
        publish(&mut state, records);
        request
            .revision
            .allocations
            .push(QuantifiedFacetAllocationV1 {
                source: binding,
                leg: leg.id,
                allocated: leg.movement,
                mode: FacetAllocationModeV1::Corroborating,
            });
    }
    (state, request)
}

#[test]
fn cur_018_matched_bank_lines_decide_admitted_membership() {
    use currents_domain::associations::IdentityEngine;
    let coverage = || vec![posting_coverage("2026-11-01", "2026-11-10")];
    // Admission allocates S1's own lines to the legs: A's outflow line is
    // dated 2026-11-01, and the receipt lines are dated 2026-11-12, after
    // the as-of. Complete S1 coverage then shows that 60 and 70 exclude
    // their receipts, so 1,000.00 is in flight: 4,000.00 + 1,000.00.
    let (mut state, request) =
        matched_s2([Some("2026-11-01"), Some("2026-11-12"), Some("2026-11-12")]);
    let plan = IdentityEngine::associate(&state, &request).unwrap();
    apply(&mut state, &plan);
    s2_reported(&mut state, S1, coverage(), [4000, 0, 0]);
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, 60, 70]),
        AggregateV1::Exact(dollars(5000))
    );
    // Without a matched S1 line, the receipts' relationship rows never
    // stand for S1's lines, so coverage proves nothing: 4,000.00 to
    // 5,000.00.
    let (mut state, request) = matched_s2([Some("2026-11-01"), None, None]);
    let plan = IdentityEngine::associate(&state, &request).unwrap();
    apply(&mut state, &plan);
    s2_reported(&mut state, S1, coverage(), [4000, 0, 0]);
    assert_eq!(
        total(&state, REQUESTED, &[CHECKING, 60, 70]),
        AggregateV1::Range {
            low: dollars(4000),
            high: dollars(5000),
        }
    );
}

#[test]
fn cur_018_admission_checks_matched_bank_lines() {
    use currents_domain::associations::IdentityEngine;
    let (state, request) = matched_s2([Some("2026-11-01"), None, None]);
    IdentityEngine::associate(&state, &request).unwrap();
    for case in 0..4 {
        let (mut state, mut bad) = (state.clone(), request.clone());
        let edge = &mut bad.revision.allocations[0];
        match case {
            // A bank line restates the leg whole; it does not add to it.
            0 => edge.mode = FacetAllocationModeV1::Additive,
            // The allocation is the leg's amount.
            1 => edge.allocated = amount(-900),
            // The line is a movement of the leg's amount.
            2 => {
                let (records, binding) = line(6200, S1, -900, "2026-11-01");
                publish(&mut state, records);
                edge.source = binding;
                edge.allocated = amount(-900);
            }
            // Each line is allocated once.
            _ => {
                let again = edge.clone();
                bad.revision.allocations.push(again);
            }
        }
        refusal::refuses(
            IdentityEngine::associate(&state, &bad),
            "revision.allocations",
        );
    }
}

/// The connection of the source whose balance anchors A.
const OPENING: u32 = 102;

/// A, anchored by a 3,300.00 opening at the end of 2026-11-01, sends
/// 1,000.00 to B on that cutoff. The outflow allocates a line from the
/// opening's source dated `line_day`, which the opening's
/// `included_activity` names when `named`. B reports 2,000.00 as of
/// 2026-11-05 and includes the receipt.
fn opened_transfer(line_day: &str, named: bool) -> DomainState {
    let mut state = positions();
    declare_savings_b(&mut state);
    let (records, binding) = line(5100, OPENING, -1000, line_day);
    publish(&mut state, records);
    let mut opening = supported_opening(&mut state);
    if named {
        let basis = opening.opening_mut();
        basis.included_activity.push(binding.clone());
    }
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    apply(&mut state, &plan);
    let mut sending = transfer_leg(
        &mut state,
        5100,
        OPENING,
        account(CHECKING),
        -1000,
        "2026-11-01",
        false,
    );
    sending.allocations = vec![EvidenceAllocationV1 {
        observation: binding.observation,
        facet: binding.facet,
        amount: binding.amount,
    }];
    let receiving = transfer_leg(
        &mut state,
        5200,
        S2,
        account(SAVINGS_B),
        1000,
        RECEIVED,
        true,
    );
    let legs = [sending.id, receiving.id];
    publish(
        &mut state,
        vec![
            AuthoritativeRecordV1::FinancialLeg(sending),
            AuthoritativeRecordV1::FinancialLeg(receiving),
            transfer_revision(TRANSFER, None, &legs, vec![]),
        ],
    );
    let mut report = Report::posted(2010, S2, 2000, AS_OF);
    report.original_ids = vec!["B-2"];
    publish(&mut state, report.records());
    state
}

#[test]
fn cur_018_opening_inclusion_decides_earlier_legs() {
    // The opening names the outflow's line, so A's 3,300.00 already left
    // with it, and B holds the funds once: 5,300.00.
    assert_eq!(
        total(&opened_transfer("2026-11-01", true), ASKED, SCOPED),
        AggregateV1::Exact(dollars(5300))
    );
    // The line is dated 2026-11-02, after the cutoff, and the opening does
    // not name it. Without coverage, A may still hold the funds: 4,300.00
    // to 5,300.00.
    let mut state = opened_transfer("2026-11-02", false);
    assert_eq!(
        total(&state, ASKED, SCOPED),
        AggregateV1::Range {
            low: dollars(4300),
            high: dollars(5300),
        }
    );
    // Complete coverage from the opening's source through the cutoff makes
    // the inclusion set complete, so A still holds the funds that B also
    // counts: 5,300.00 less 1,000.00.
    publish(
        &mut state,
        vec![receipt(
            5400,
            OPENING,
            vec![posting_coverage("2026-11-01", "2026-11-01")],
        )],
    );
    assert_eq!(
        total(&state, ASKED, SCOPED),
        AggregateV1::Exact(dollars(4300))
    );
}

#[test]
fn cur_018_transfer_between_unequal_shares() {
    // B is owned 1/2. After the transfer the household holds 1,000.00 less
    // in A and 500.00 more through B, so both orders of arrival give
    // 5,500.00.
    let half = || {
        let mut state = positions();
        declare_savings_b_owned(&mut state, 1, 2);
        state
    };
    // A still holds the funds and B holds them too: 5,000.00 + 1,500.00,
    // less A's copy of 1,000.00 at A's share.
    let mut state = half();
    transfer(&mut state, false, &[(1000, true)]);
    transfer_balances(&mut state, 5000, 3000, &[S1]);
    assert_eq!(
        total(&state, ASKED, SCOPED),
        AggregateV1::Exact(dollars(5500))
    );
    // The funds are in flight: 4,000.00 + 1,000.00, plus 1,000.00 at B's
    // share.
    let mut state = half();
    transfer(&mut state, true, &[(1000, false)]);
    transfer_balances(&mut state, 4000, 2000, &[S2]);
    assert_eq!(
        total(&state, ASKED, SCOPED),
        AggregateV1::Exact(dollars(5500))
    );
}

/// A, owned 1/1, and savings S, owned 1/2, send 600.00 and 400.00 to B.
/// A and S report under complete S1 coverage without their outflow lines,
/// so both still hold the funds, and B holds them too.
fn two_senders() -> DomainState {
    let mut state = transfer_world();
    let legs = [
        transfer_leg(&mut state, 5100, S1, account(CHECKING), -600, SENT, false),
        transfer_leg(&mut state, 5110, S1, account(SAVINGS), -400, SENT, false),
        transfer_leg(
            &mut state,
            5200,
            S2,
            account(SAVINGS_B),
            1000,
            RECEIVED,
            true,
        ),
    ];
    let ids: Vec<LegId> = legs.iter().map(|l| l.id).collect();
    let mut records: Vec<_> = legs
        .into_iter()
        .map(AuthoritativeRecordV1::FinancialLeg)
        .collect();
    records.push(transfer_revision(TRANSFER, None, &ids, vec![]));
    publish(&mut state, records);
    transfer_balances(&mut state, 5000, 3000, &[S1]);
    let mut savings = Report::posted(2020, S1, 2000, AS_OF);
    savings.original_ids = vec!["B-1"];
    publish(&mut state, savings.records());
    state
}

#[test]
fn cur_018_senders_at_different_shares() {
    // The copy to remove has no single share.
    let AggregateV1::Indeterminate { obstructions, .. } =
        total(&two_senders(), ASKED, &[CHECKING, SAVINGS, SAVINGS_B])
    else {
        panic!("an indeterminate aggregate")
    };
    assert_eq!(
        obstructions,
        vec![AggregateObstructionV1::TransferMembership]
    );
}

/// Savings C, which sends in place of A in `equal_senders`.
const SAVINGS_C: u32 = 4700;

/// Savings S, owned 1/2, and savings C, owned `numerator / denominator`,
/// send 400.00 and 600.00 to B. S and C report under complete S1 coverage
/// without their outflow lines, so both still hold the funds, and B holds
/// them too.
fn equal_senders(numerator: i64, denominator: i64) -> DomainState {
    let mut state = transfer_world();
    let mut request = catalog();
    request.revision_id = id(SAVINGS_C + 2);
    request.catalog.component_id = id(SAVINGS_C + 1);
    request.catalog.account_id = account(SAVINGS_C);
    request.ownership.account_id = account(SAVINGS_C);
    request.ownership.share = Fraction::new(numerator, denominator).unwrap();
    request.catalog.display_name = "C".into();
    request.catalog.aliases = vec![alias(S1, "C-1")];
    let plan = CatalogEngine::set(&state, &request).unwrap();
    apply(&mut state, &plan);
    let legs = [
        transfer_leg(&mut state, 5100, S1, account(SAVINGS_C), -600, SENT, false),
        transfer_leg(&mut state, 5110, S1, account(SAVINGS), -400, SENT, false),
        transfer_leg(
            &mut state,
            5200,
            S2,
            account(SAVINGS_B),
            1000,
            RECEIVED,
            true,
        ),
    ];
    let ids: Vec<LegId> = legs.iter().map(|l| l.id).collect();
    let mut records: Vec<_> = legs
        .into_iter()
        .map(AuthoritativeRecordV1::FinancialLeg)
        .collect();
    records.push(transfer_revision(TRANSFER, None, &ids, vec![]));
    publish(&mut state, records);
    transfer_balances(&mut state, 5000, 3000, &[S1]);
    for (n, original, value) in [(2020, "B-1", 2000), (2030, "C-1", 1000)] {
        let mut report = Report::posted(n, S1, value, AS_OF);
        report.original_ids = vec![original];
        publish(&mut state, report.records());
    }
    state
}

#[test]
fn cur_018_senders_at_equal_shares_written_differently() {
    // Shares of 1/2 and 2/4 are one share, so the copy to remove is known:
    // 1,000.00 + 500.00 at 1/2, plus B's 3,000.00, less 1,000.00 at 1/2.
    let scope = [SAVINGS, SAVINGS_C, SAVINGS_B];
    let halves = total(&equal_senders(1, 2), ASKED, &scope);
    assert_eq!(halves, AggregateV1::Exact(dollars(4000)));
    assert_eq!(total(&equal_senders(2, 4), ASKED, &scope), halves);
}

#[test]
fn cur_018_uncounted_sender_leaves_amount_unknown() {
    // With S out of scope, only A's 600.00 of B's receipt is counted twice,
    // and the receipt alone does not say how much that is.
    let AggregateV1::Indeterminate { obstructions, .. } =
        total(&two_senders(), ASKED, &[CHECKING, SAVINGS_B])
    else {
        panic!("an indeterminate aggregate")
    };
    assert_eq!(
        obstructions,
        vec![AggregateObstructionV1::TransferMembership]
    );
}

#[test]
fn cur_018_later_transfer_needs_coverage() {
    // Both balances are as of 2026-11-03. The outflow and receipt lines are
    // dated 2026-11-04 and 2026-11-05, after the as-of.
    let mut state = transfer_world();
    transfer(&mut state, true, &[(1000, true)]);
    for (n, connection, original, value) in [(2000, S1, "A-1", 5000), (2010, S2, "B-2", 2000)] {
        let mut report = Report::posted(n, connection, value, "2026-11-03");
        report.original_ids = vec![original];
        publish(&mut state, report.records());
    }
    // A later line does not show that the balance excludes the leg, and the
    // leg's own date comes from another source, so without coverage each
    // membership is unknown: 7,000.00, less or plus 1,000.00.
    assert_eq!(
        total(&state, "2026-11-03", SCOPED),
        AggregateV1::Range {
            low: dollars(6000),
            high: dollars(8000),
        }
    );
    // Complete coverage from each source through 2026-11-03 shows that
    // neither balance holds its leg, so no funds have moved for either.
    for (n, connection) in [(5400, S1), (5410, S2)] {
        publish(
            &mut state,
            vec![receipt(
                n,
                connection,
                vec![posting_coverage("2026-11-01", "2026-11-03")],
            )],
        );
    }
    for requested in ["2026-11-03", ASKED] {
        assert_eq!(
            total(&state, requested, SCOPED),
            AggregateV1::Exact(dollars(7000))
        );
    }
}

// One read basis (C09). Components A (checking) and B (savings). Basis B0
// names commit 6, the requested date 2026-11-15 and the evaluation instant
// 2026-11-15T12:00Z.

/// `report`'s records, with a distinctive sanitized representation so that
/// an explanation that repeats it is caught.
fn canary(report: &Report) -> Vec<AuthoritativeRecordV1> {
    let mut records = report.records();
    for record in &mut records {
        if let AuthoritativeRecordV1::ObservationVersion(o) = record {
            o.sanitized_representation = format!("CANARY source text {}", report.n);
        }
    }
    records
}

/// At commit 5, A is anchored at 2026-11-01 with aliases for S1 and S2, and
/// B has an alias for S1. At commit 6, policy revision 1 ranks S1 over S2
/// and sets a one-day threshold for S1 from 2026-11-01; S1 reports A 1,000
/// and B 500 as of 2026-11-14, and S2 reports A 1,100 as of `s2_as_of`. Each
/// commit holds several independent plans.
fn basis_world(s2_as_of: &str) -> DomainState {
    let mut state = monetary_state();
    assert_eq!(state.through(), CommitSeq(4));
    let opening = supported_opening(&mut state);
    let current = CatalogEngine::current(&state, id(CHECKING + 1)).unwrap();
    let mut a = catalog();
    a.revision_id = id(CHECKING + 3);
    a.prior_revision = Some(current.id);
    a.catalog = current.catalog;
    a.catalog.aliases = vec![alias(S1, "A-1"), alias(S2, "A-2")];
    let mut b = catalog();
    b.revision_id = id(SAVINGS + 2);
    b.catalog.component_id = id(SAVINGS + 1);
    b.catalog.account_id = account(SAVINGS);
    b.ownership.account_id = account(SAVINGS);
    b.catalog.display_name = "Synthetic savings".into();
    b.catalog.aliases = vec![alias(S1, "B-1")];
    let plans = [
        RecognitionEngine::adopt(&state, &opening).unwrap(),
        CatalogEngine::set(&state, &a).unwrap(),
        CatalogEngine::set(&state, &b).unwrap(),
    ];
    publish(
        &mut state,
        plans.into_iter().flat_map(|p| p.records).collect(),
    );

    let mut policy = request(None, scope(Some("2026-11-01"), None));
    policy.policy_id = id(104);
    policy.source_priority = change(&state, SourceValue::Known(vec![id(S1), id(S2)]));
    policy.freshness_thresholds = change(&state, SourceValue::Known(vec![threshold(S1, 86_400)]));
    let mut records = PolicyEngine::set(&state, &policy).unwrap().records;
    let mut on_b = Report::posted(2020, S1, 500, "2026-11-14");
    on_b.original_ids = vec!["B-1"];
    for report in [
        Report::posted(2000, S1, 1000, "2026-11-14"),
        Report::posted(2010, S2, 1100, s2_as_of),
        on_b,
    ] {
        records.extend(canary(&report));
    }
    publish(&mut state, records);
    assert_eq!(state.through(), CommitSeq(6));
    state
}

fn b0(state: &DomainState) -> ReadBasis {
    let mut read = serde_json::to_value(read_basis(state, REQUESTED)).unwrap();
    read["evaluation_instant"] = json!("2026-11-15T12:00:00Z");
    let read: ReadBasis = serde_json::from_value(read).unwrap();
    assert_eq!(read.through_commit, CommitSeq(6));
    read
}

/// The scope that names `components`.
fn components_of(components: &[u32]) -> AccountScope {
    AccountScope {
        accounts: vec![],
        components: components.iter().map(|c| id(c + 1)).collect(),
    }
}

/// What a response says about `component` alone: its assertions, selected
/// balances, freshness labels, anchored balance, movements and pending legs.
type Facts = (
    Vec<PositionAssertionV1>,
    Vec<RecordId>,
    Vec<FreshnessV1>,
    Vec<AnchoredBalanceV1>,
    Vec<MovementSummaryV1>,
    Vec<AccountMovementV1>,
);

fn facts(response: &PositionResponseV1, component: u32) -> Facts {
    let component = id(component + 1);
    let assertions: Vec<PositionAssertionV1> = response
        .assertions
        .iter()
        .filter(|a| a.component == component)
        .cloned()
        .collect();
    let mine = |source: &RecordId| assertions.iter().any(|a| RecordId::from(a.id) == *source);
    let pending: Vec<AccountMovementV1> = response
        .pending
        .iter()
        .filter(|m| m.component == component)
        .cloned()
        .collect();
    (
        assertions.clone(),
        response
            .selected_basis
            .iter()
            .copied()
            .filter(mine)
            .collect(),
        response
            .freshness
            .iter()
            .filter(|f| mine(&f.source))
            .cloned()
            .collect(),
        response
            .anchored_balance
            .iter()
            .filter(|a| a.component == component)
            .cloned()
            .collect(),
        response
            .movements
            .iter()
            .filter(|m| m.component == component)
            .cloned()
            .collect(),
        pending,
    )
}

/// The explanation's edges with `relationship`, as (from, to) pairs.
fn edges(
    explanation: &ExplanationV1,
    relationship: ExplanationRelationshipV1,
) -> Vec<(RecordId, RecordId)> {
    explanation
        .edges
        .iter()
        .filter(|e| e.relationship == relationship)
        .map(|e| (e.from, e.to))
        .collect()
}

fn summary(explanation: &ExplanationV1, node: RecordId) -> &str {
    &explanation
        .nodes
        .iter()
        .find(|n| n.id == node)
        .unwrap()
        .summary
}

/// The ID of the only policy revision in `state`.
fn policy_revision(state: &DomainState) -> RecordId {
    let ids: Vec<RecordId> = state
        .records()
        .values()
        .filter_map(|r| match r {
            AuthoritativeRecordV1::DatasetPolicyRevision(r) => Some(r.id.into()),
            _ => None,
        })
        .collect();
    let [revision] = ids.as_slice() else {
        panic!("one policy revision")
    };
    *revision
}

#[test]
fn cur_018_4_pages_and_explanation_share_basis() {
    let state = basis_world("2026-11-14");
    let read = b0(&state);
    let both = PositionEngine::query(&state, &read, &components_of(&[CHECKING, SAVINGS])).unwrap();
    let a = PositionEngine::query(&state, &read, &components_of(&[CHECKING])).unwrap();
    let b = PositionEngine::query(&state, &read, &components_of(&[SAVINGS])).unwrap();
    let explanation = PositionEngine::explain(&state, &read, id(CHECKING + 1)).unwrap();
    for basis in [&both.basis, &a.basis, &b.basis, &explanation.basis] {
        assert_eq!(*basis, read);
    }
    // A's facts are the same alone and beside B, and so are B's.
    let facts_a = facts(&a, CHECKING);
    assert_eq!(facts(&both, CHECKING), facts_a);
    assert_eq!(facts(&both, SAVINGS), facts(&b, SAVINGS));
    assert_eq!(unlisted(&both), [unlisted(&a), unlisted(&b)].concat());
    // Priority removes S2's balance, which A counts and does not list.
    assert_eq!(unlisted(&a), vec![(id(CHECKING + 1), 1, 0)]);
    assert_eq!(facts_a.0.len(), 1);
    assert_eq!(facts_a.1, vec![id(2000)]);
    assert_eq!(facts_a.2.len(), 1);
    assert_eq!(facts_a.3.len(), 1);
    assert_eq!(facts(&b, SAVINGS).1, vec![id(2020)]);
    // The explanation names the same selection and labels.
    assert_eq!(explanation.roots, vec![id(CHECKING + 1)]);
    assert_eq!(
        edges(&explanation, ExplanationRelationshipV1::Selected),
        vec![(id(CHECKING + 1), id(2000))]
    );
    let labels: Vec<(RecordId, RecordId)> = facts_a
        .2
        .iter()
        .map(|f| (policy_revision(&state), f.source))
        .collect();
    assert_eq!(
        edges(&explanation, ExplanationRelationshipV1::Labels),
        labels
    );
    // S1 outranks S2 on the shared date, so S2's report is a candidate with
    // no node.
    assert_eq!(evidence_nodes(&explanation), vec![id(2000)]);
    assert!(edges(&explanation, ExplanationRelationshipV1::ConflictsWith).is_empty());
}

#[test]
fn cur_018_4_explanation_names_selection_inputs() {
    // S2's instant overlaps S1's date without matching it, so priority
    // decides nothing and the amounts conflict. S1's older balance is a
    // candidate with no node.
    let mut state = basis_world("2026-11-14T12:00:00Z");
    let mut read = b0(&state);
    publish(
        &mut state,
        Report::posted(1990, S1, 900, "2026-11-10").records(),
    );
    read.through_commit = state.through();
    let a: RecordId = id(CHECKING + 1);
    let response = PositionEngine::query(&state, &read, &components_of(&[CHECKING])).unwrap();
    assert!(codes(&response).contains(&MissingInputV1::Conflict));
    let explanation = PositionEngine::explain(&state, &read, id(CHECKING + 1)).unwrap();
    let Some(AuthoritativeRecordV1::AccountingSegment(segment)) = state.records().get(&id(707))
    else {
        panic!("A's segment")
    };
    let opening = RecordId::from(segment.opening);
    let revision = policy_revision(&state);
    let nodes: BTreeMap<RecordId, ExplanationNodeKindV1> =
        explanation.nodes.iter().map(|n| (n.id, n.kind)).collect();
    let expected = BTreeMap::from([
        (id(2000), ExplanationNodeKindV1::Evidence),
        (id(2010), ExplanationNodeKindV1::Evidence),
        (id(707), ExplanationNodeKindV1::Decision),
        (opening, ExplanationNodeKindV1::Decision),
        (revision, ExplanationNodeKindV1::Policy),
    ]);
    assert_eq!(nodes, expected);
    assert_eq!(
        edges(&explanation, ExplanationRelationshipV1::ConflictsWith),
        vec![(id(2000), id(2010))]
    );
    let mut anchors = vec![(id(707), a), (opening, id(707))];
    anchors.sort();
    assert_eq!(
        edges(&explanation, ExplanationRelationshipV1::Anchors),
        anchors
    );
    assert_eq!(
        edges(&explanation, ExplanationRelationshipV1::Governs),
        vec![(revision, a)]
    );
    // Nothing is selected, so nothing is labeled.
    assert!(edges(&explanation, ExplanationRelationshipV1::Selected).is_empty());
    assert!(edges(&explanation, ExplanationRelationshipV1::Labels).is_empty());
    // Each summary names a role and a date, never the source's text.
    for node in &explanation.nodes {
        assert!(!node.summary.contains("CANARY"), "{node:?}");
    }
    assert!(summary(&explanation, id(2000)).contains("2026-11-14"));
    assert!(summary(&explanation, id(2010)).contains("2026-11-14"));
    assert!(summary(&explanation, id(707)).contains("2026-11-01"));
    assert!(summary(&explanation, opening).contains("2026-11-01"));
    assert!(summary(&explanation, revision).contains("2026-11-01"));
    // An unknown component is refused.
    let error = PositionEngine::explain(&state, &read, id(999)).unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidReference);
}

#[test]
fn cur_018_4_refuses_another_commit() {
    let mut state = basis_world("2026-11-14");
    let read = b0(&state);
    publish(
        &mut state,
        Report::posted(2030, S1, 1300, "2026-11-15").records(),
    );
    assert_eq!(state.through(), CommitSeq(7));
    let query = PositionEngine::query(&state, &read, &components_of(&[CHECKING]));
    assert_eq!(query.unwrap_err().class, ErrorClass::StaleBasis);
    let explanation = PositionEngine::explain(&state, &read, id(CHECKING + 1));
    assert_eq!(explanation.unwrap_err().class, ErrorClass::StaleBasis);
}

#[test]
fn cur_018_4_lagging_index_refused() {
    let mut state = basis_world("2026-11-14");
    let read = b0(&state);
    state.accounting_mut().unwrap().prefix.through = CommitSeq(5);
    let query = PositionEngine::query(&state, &read, &components_of(&[CHECKING]));
    assert_eq!(query.unwrap_err().class, ErrorClass::StaleBasis);
    let explanation = PositionEngine::explain(&state, &read, id(CHECKING + 1));
    assert_eq!(explanation.unwrap_err().class, ErrorClass::StaleBasis);
}
