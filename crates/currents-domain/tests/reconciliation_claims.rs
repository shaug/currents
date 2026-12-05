//! CUR-017 reconciliation claim records, activity, balance, holdings and
//! relationship claim evaluation, recording, confirming and replaying
//! claims, and when a claim stops applying.
use currents_accounting::AccountingAdapter;
use currents_domain::associations::IdentityEngine;
use currents_domain::catalog::CatalogEngine;
use currents_domain::holdings::{HoldingDifferenceV1, HoldingPositionV1, compare_holdings};
use currents_domain::organization::OrganizationEngine;
use currents_domain::recognition::RecognitionEngine;
use currents_domain::reconciliation::ReconciliationEngine;
use currents_types::organization::{LegValueRequestV1, LegValueV1, OrganizationChangeV1};
use currents_types::{
    amount::Amount,
    associations::AssociationRequestV1,
    errors::ErrorClass,
    evidence::{
        AddressedParseProductV1, BalanceFacetKindV1, BalanceKindV1, CoverageV1,
        EvidenceAllocationV1, ImportReceiptV1, ImportResult, MovementFacetV1, ObservationKind,
        ObservationVersionV1, ParseProductV1, SourceAliasV1, SourceIdentityV1,
    },
    ids::{AccountId, ClaimId, CommitSeq, Digest, LegId, RecognitionId, RecordId, UnitId},
    ledger::{
        AuthorityKind, DecisionKind, FinancialLegV1, PostingV1, RecognitionKind, RecognitionV1,
    },
    measure::Quantity,
    organization::{
        OrganizationFieldV1, OrganizationKindV1, OrganizationRecordV1, OverrideActionV1,
        ValueChangeV1,
    },
    policy::DatePolicyReferenceV1,
    queries::AccountScope,
    recognition::{OpeningBasisV1, SourceFacetBindingV1},
    reconciliation::{
        ClaimApplicabilityV1, ClaimDispositionV1, ClaimReadV1, ClaimReasonV1, EvidenceLineV1,
        InvalidationReasonV1, QuantityMismatchV1, ReconciliationClaimV1,
        ReconciliationDispositionV1, ReconciliationKindV1, ReconciliationRequestV1,
        ReconciliationStatus,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    requests::SetAccountCatalogV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{Date, DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::{KindMut, TermsMut, amount, date, id};
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::refusal::{Refusal, refuses};
#[path = "support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
#[path = "support/transfers.rs"]
#[allow(dead_code)]
mod transfers;
use admission::{Candidate, admit, decided, refused_commit, seal};

/// The claim golden vector from the contract fixtures.
fn golden() -> Value {
    let records: Vec<Value> =
        serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json")).unwrap();
    records
        .into_iter()
        .find(|r| r["kind"] == "ReconciliationClaim")
        .expect("claim fixture")
}
fn canonical(value: &Value) -> Vec<u8> {
    serde_json_canonicalizer::to_vec(value).unwrap()
}
fn decode(value: &Value) -> serde_json::Result<AuthoritativeRecordV1> {
    serde_json::from_slice(&canonical(value))
}

#[test]
fn cur_017_claim_record_round_trip() {
    let id = json!("00000000-0000-0000-0000-000000000096");
    for kind in ["Balance", "Activity", "Relationship", "Holdings"] {
        for status in [
            "Proposed",
            "PartiallySupported",
            "ConfirmedForScope",
            "Disputed",
            "Superseded",
        ] {
            let mut record = golden();
            let value = &mut record["value"];
            value["kind"] = json!(kind);
            value["status"] = json!(status);
            value["accounting_dependencies"] = json!([id]);
            value["reasons"] = json!([
                "UnknownOpening",
                "IncompleteInterval",
                "IncompatibleBalanceKinds",
                "MissingDateMapping",
                "UnexplainedResidual"
            ]);
            let claim = decode(&record).unwrap();
            let encoded = serde_json::to_value(&claim).unwrap();
            assert_eq!(canonical(&encoded), canonical(&record), "{kind} {status}");
        }
    }

    // An unknown kind or status fails.
    for (field, value, message) in [
        ("kind", "Cash", "unknown variant `Cash`"),
        ("status", "Matched", "unknown variant `Matched`"),
        ("status", "Invalidated", "unknown variant `Invalidated`"),
        ("reasons", "UnknownOpening", "expected a sequence"),
    ] {
        let mut record = golden();
        record["value"][field] = json!(value);
        let error = decode(&record).unwrap_err();
        assert!(
            error.to_string().contains(message),
            "{field} {value}: {error}"
        );
    }
}

// Activity coverage over the S9 offsetting-omissions journey.

const ACCOUNT_A: u32 = 10;
const ACCOUNT_B: u32 = 60;
const EXPENSE: u32 = 30;
const RECEIPT: u32 = 1100;
const OPENING: u32 = 1200;
const CLOSING: u32 = 1210;

fn journey() -> Value {
    serde_json::from_str(include_str!(
        "../../../fixtures/journeys/s9/offsetting-omissions.json"
    ))
    .unwrap()
}

fn civil(day: &str) -> Date {
    let TemporalValue::Date { civil, .. } = date(day) else {
        unreachable!()
    };
    civil
}

fn account(n: u32) -> AccountId {
    id::<AccountId>(n)
}

fn basis(value: &str) -> DateBasis {
    serde_json::from_value(json!(value)).unwrap()
}

/// Account A's statement and receipt, with only the fixture's recognized
/// lines recognized.
struct World {
    state: DomainState,
    lines: BTreeMap<String, (EvidenceLineV1, i128, String)>,
    evidence: Vec<RecordId>,
    next: u32,
}

impl World {
    fn new() -> Self {
        let journey = journey();
        let mut world = Self::base();
        world.receipt(RECEIPT, &journey["coverage"]);
        for (n, key) in [(OPENING, "opening"), (CLOSING, "closing")] {
            let balance = &journey[key];
            world.observe(
                n,
                ObservationKind::Balance,
                balance["amount"].as_i64().unwrap().into(),
                date(balance["as_of"].as_str().unwrap()),
            );
            world.evidence.push(id(n));
        }
        for (i, line) in journey["lines"].as_array().unwrap().iter().enumerate() {
            let n = 1300 + 10 * i as u32;
            let value: i128 = line["amount"].as_i64().unwrap().into();
            let day = line["date"].as_str().unwrap().to_string();
            let identity = world.observe(n, ObservationKind::Movement, value, date(&day));
            world.evidence.push(id(n));
            world.lines.insert(
                line["name"].as_str().unwrap().into(),
                (identity, value, day),
            );
        }
        for name in journey["recognized"].as_array().unwrap() {
            world.recognize_line(name.as_str().unwrap());
        }
        world
    }

    /// Accounts A and B with no evidence and no recognitions.
    fn base() -> Self {
        let mut state = fixture::monetary_state();
        let mut savings = fixture::catalog();
        savings.revision_id = id(ACCOUNT_B + 2);
        savings.catalog.component_id = id(ACCOUNT_B + 1);
        savings.catalog.account_id = account(ACCOUNT_B);
        savings.ownership.account_id = account(ACCOUNT_B);
        savings.catalog.display_name = "Synthetic savings".into();
        let plan = CatalogEngine::set(&state, &savings).unwrap();
        fixture::apply(&mut state, &plan);
        // Native accounts, B among them, so adoptions can post.
        let index = state.accounting_mut().unwrap();
        let mut savings = index.accounts[&account(ACCOUNT_A)].clone();
        savings.account_id = account(ACCOUNT_B);
        index.accounts.insert(savings.account_id, savings);
        for mapping in index.accounts.values_mut() {
            mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
        }
        Self {
            state,
            lines: BTreeMap::new(),
            evidence: vec![],
            next: 5000,
        }
    }

    /// The fixture world with every statement line recognized.
    fn complete() -> Self {
        let mut world = Self::new();
        world.recognize_line("deposit");
        world.recognize_line("reversal");
        world
    }

    fn line(&self, name: &str) -> EvidenceLineV1 {
        self.lines[name].0
    }

    /// Import receipt `n` reporting `coverage`, named as evidence.
    fn receipt(&mut self, n: u32, coverage: &Value) {
        self.state
            .records_mut()
            .insert(AuthoritativeRecordV1::ImportReceipt(import_receipt(
                n,
                source(),
                coverage,
            )));
        if !self.evidence.contains(&id(n)) {
            self.evidence.push(id(n));
        }
    }

    /// Observation `n` with one facet, parsed by product `n + 1`.
    fn observe(
        &mut self,
        n: u32,
        kind: ObservationKind,
        value: i128,
        temporal: TemporalValue,
    ) -> EvidenceLineV1 {
        let observation = ObservationVersionV1 {
            id: id(n),
            revision: RevisionV1::first(id(n)),
            source: source(),
            original_ids: vec![format!("row:{n}")],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: temporal.clone(),
            semantic_kind: kind,
            tombstone_of: None,
            content_digest: Digest([0; 32]),
        };
        self.state
            .records_mut()
            .insert(AuthoritativeRecordV1::ObservationVersion(observation));
        let line = EvidenceLineV1 {
            observation: id(n),
            facet: id(n + 2),
        };
        self.state
            .records_mut()
            .insert(AuthoritativeRecordV1::AddressedParseProduct(
                AddressedParseProductV1 {
                    id: id(n + 1),
                    product: ParseProductV1 {
                        source_version_id: id(n),
                        parser_id: "synthetic".into(),
                        parser_version: "1".into(),
                        facets: vec![MovementFacetV1 {
                            lineage_key: line.facet,
                            kind,
                            amount: SourceValue::Known(amount(value)),
                            temporal,
                        }],
                    },
                    balance_kinds: if kind == ObservationKind::Balance {
                        vec![BalanceFacetKindV1 {
                            facet: line.facet,
                            kind: BalanceKindV1::Unknown,
                        }]
                    } else {
                        vec![]
                    },
                },
            ));
        line
    }

    fn recognize_line(&mut self, name: &str) -> (LegId, RecognitionId) {
        let (line, value, day) = self.lines[name].clone();
        self.recognize(line, ACCOUNT_A, value, &day, &day)
    }

    /// A posted activity recognition of `line` on account `on` against
    /// expense, with one leg.
    fn recognize(
        &mut self,
        line: EvidenceLineV1,
        on: u32,
        value: i128,
        effective: &str,
        posting: &str,
    ) -> (LegId, RecognitionId) {
        let n = self.next;
        self.next += 10;
        let allocation = allocation(line, value);
        let leg = FinancialLegV1 {
            id: id::<LegId>(n),
            event_id: id(n + 1),
            account_id: account(on),
            movement: amount(value),
            allocations: vec![allocation.clone()],
            effective: date(effective),
            posting: date(posting),
        };
        let posting_on = |n: u32, on: u32, value: i128| PostingV1 {
            id: id(n),
            account_id: account(on),
            amount: amount(value),
            effective: date(effective),
            posting: date(posting),
        };
        let recognition = RecognitionV1 {
            id: id::<RecognitionId>(n + 2),
            lineage: id(n + 3),
            postings: vec![
                posting_on(n + 4, on, value),
                posting_on(n + 5, EXPENSE, -value),
            ],
            kind: RecognitionKind::Activity,
            evidence_allocations: vec![allocation],
            leg_ids: vec![leg.id],
            scope: DateScope {
                start: Some(civil(effective)),
                end: Some(civil(effective)),
                basis: DateBasis::Effective,
            },
            bookkeeping_date: date(posting),
            date_policy: DatePolicyReferenceV1 {
                identity: id(103),
                version: 1,
            },
        };
        let ids = (leg.id, recognition.id);
        self.state
            .records_mut()
            .insert(AuthoritativeRecordV1::FinancialLeg(leg));
        self.state
            .records_mut()
            .insert(AuthoritativeRecordV1::Recognition(recognition));
        ids
    }

    /// Activity coverage on A over the fixture's coverage interval.
    fn request(&self) -> ReconciliationRequestV1 {
        let coverage = &journey()["coverage"];
        ReconciliationRequestV1 {
            kind: ReconciliationKindV1::Activity,
            scope: AccountScope {
                accounts: vec![account(ACCOUNT_A)],
                components: vec![],
            },
            cutoffs: DateScope {
                start: Some(civil(coverage["start"].as_str().unwrap())),
                end: Some(civil(coverage["end"].as_str().unwrap())),
                basis: basis(coverage["basis"].as_str().unwrap()),
            },
            evidence: self.evidence.clone(),
            exclusions: vec![],
            basis: read_basis(&self.state),
        }
    }

    fn evaluate(&self, request: &ReconciliationRequestV1) -> ReconciliationClaimV1 {
        ReconciliationEngine::evaluate(&self.state, request).unwrap()
    }

    /// Commit the next state. The accounting index follows it.
    fn advance(&mut self) {
        let through = CommitSeq(self.state.through().0 + 1);
        self.state.set_through(through);
        self.state.accounting_mut().unwrap().prefix.through = through;
    }
}

fn source() -> SourceIdentityV1 {
    SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: id(102),
        device_id: None,
    }
}

/// Import receipt `n` from `from` reporting `coverage`.
fn import_receipt(n: u32, from: SourceIdentityV1, coverage: &Value) -> ImportReceiptV1 {
    let reported = vec![CoverageV1 {
        scope: DateScope {
            start: Some(civil(coverage["start"].as_str().unwrap())),
            end: Some(civil(coverage["end"].as_str().unwrap())),
            basis: basis(coverage["basis"].as_str().unwrap()),
        },
        status: serde_json::from_value(coverage["status"].clone()).unwrap(),
    }];
    ImportReceiptV1 {
        id: id(n),
        source: from,
        adapter_version: "synthetic-file/1".into(),
        parser_version: "1".into(),
        requested_coverage: reported.clone(),
        reported_coverage: reported,
        received_time: serde_json::from_value(json!("2026-12-01T00:00:00Z")).unwrap(),
        result: ImportResult::Complete,
        cursor: SourceValue::Absent,
        contents: vec![],
    }
}

fn read_basis(state: &DomainState) -> ReadBasis {
    serde_json::from_value(json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": state.through(),
        "effective_scope": {"start": null, "end": null, "basis": "Effective"},
        "evaluation_instant": "2026-12-01T00:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

fn allocation(line: EvidenceLineV1, value: i128) -> EvidenceAllocationV1 {
    EvidenceAllocationV1 {
        observation: line.observation,
        facet: line.facet,
        amount: amount(value),
    }
}

#[test]
fn cur_017_1_offsetting_omissions() {
    let journey = journey();
    let world = World::new();
    // The net check alone passes: opening plus recognized movement is the
    // closing.
    let recognized: i64 = journey["recognized"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| world.lines[name.as_str().unwrap()].1 as i64)
        .sum();
    assert_eq!(
        journey["opening"]["amount"].as_i64().unwrap() + recognized,
        journey["closing"]["amount"].as_i64().unwrap()
    );

    let request = world.request();
    let claim = world.evaluate(&request);
    assert_eq!(
        serde_json::to_value(claim.status).unwrap(),
        journey["expected"]["status"]
    );
    let missing: Vec<_> = journey["expected"]["missing_allocations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| ClaimReasonV1::MissingAllocation(world.line(name.as_str().unwrap())))
        .collect();
    assert_eq!(claim.reasons, missing);
    assert!(claim.differences.is_empty());
    assert_eq!(
        claim.matched_allocations,
        vec![allocation(world.line("debit"), -40)]
    );

    // The claim records its inputs and basis.
    assert_eq!(claim.kind, ReconciliationKindV1::Activity);
    assert_eq!(claim.basis, request.basis);
    assert_eq!(claim.scope, request.scope.accounts);
    assert_eq!(claim.unit, id::<UnitId>(1));
    assert_eq!(claim.cutoffs, request.cutoffs);
    let mut evidence = request.evidence.clone();
    evidence.sort();
    assert_eq!(claim.evidence_dependencies, evidence);
    assert!(claim.exclusions.is_empty());

    // Evaluation is deterministic, and the claim's line reasons survive
    // the wire.
    assert_eq!(world.evaluate(&request), claim);
    let record = AuthoritativeRecordV1::ReconciliationClaim(claim);
    let bytes = serde_json::to_vec(&record).unwrap();
    let decoded: AuthoritativeRecordV1 = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, record);
}

#[test]
fn cur_017_1_complete_coverage_is_proposed() {
    let world = World::complete();
    let claim = world.evaluate(&world.request());
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert!(claim.reasons.is_empty());
    assert!(claim.differences.is_empty());
    assert_eq!(
        claim.matched_allocations,
        vec![
            allocation(world.line("debit"), -40),
            allocation(world.line("deposit"), 100),
            allocation(world.line("reversal"), -100),
        ]
    );
    // The claim names the three legs it compared, and no recognition.
    let mut legs: Vec<_> = ["debit", "deposit", "reversal"]
        .iter()
        .map(|name| RecordId::from(world.leg_of(name)))
        .collect();
    legs.sort();
    assert_eq!(claim.accounting_dependencies, legs);
}

#[test]
fn cur_017_activity_explicit_exclusion() {
    let world = World::new();
    let deposit = world.line("deposit").observation;
    let reversal = world.line("reversal").observation;

    let mut request = world.request();
    request.exclusions = vec![reversal.into(), deposit.into()];
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert!(claim.reasons.is_empty());
    let mut both: Vec<RecordId> = vec![deposit.into(), reversal.into()];
    both.sort();
    assert_eq!(claim.exclusions, both);

    request.exclusions = vec![deposit.into()];
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(
        claim.reasons,
        vec![ClaimReasonV1::MissingAllocation(world.line("reversal"))]
    );
    assert_eq!(claim.exclusions, vec![RecordId::from(deposit)]);

    // An exclusion must name a source line or a recognized leg.
    request.exclusions = vec![id(9999)];
    refuses(
        ReconciliationEngine::evaluate(&world.state, &request),
        "exclusions",
    );

    // A recognized leg on A in November that allocates no source line, as
    // an association's transfer leg does, keeps the claim partial until it
    // is excluded.
    let mut world = World::complete();
    let transfer = world.observe(3300, ObservationKind::Movement, -100, date("2026-11-15"));
    let (leg, recognition) = world.recognize(transfer, ACCOUNT_A, -100, "2026-11-15", "2026-11-15");
    for record in world.state.records_mut().values_mut() {
        match record {
            AuthoritativeRecordV1::FinancialLeg(l) if l.id == leg => l.allocations.clear(),
            AuthoritativeRecordV1::Recognition(r) if r.id == recognition => {
                r.evidence_allocations.clear()
            }
            _ => {}
        }
    }
    let mut request = world.request();
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::UnsupportedLeg(leg)]);
    request.exclusions = vec![RecordId::from(leg)];
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert_eq!(claim.exclusions, vec![RecordId::from(leg)]);
}

#[test]
fn cur_017_activity_exclusion_reads_live_legs() {
    // A live leg on B, which no line of A's statement names.
    let mut world = World::complete();
    let line = world.observe(3500, ObservationKind::Movement, -30, date("2026-11-20"));
    let (leg, recognition) = world.recognize(line, ACCOUNT_B, -30, "2026-11-20", "2026-11-20");
    let mut request = world.request();
    request.exclusions = vec![RecordId::from(leg)];
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert_eq!(claim.exclusions, vec![RecordId::from(leg)]);

    // Once its recognition is reversed, the leg is not live.
    world
        .state
        .accounting_mut()
        .unwrap()
        .reversed
        .insert(recognition);
    let refused = refuses(
        ReconciliationEngine::evaluate(&world.state, &request),
        "exclusions",
    );
    assert_eq!(refused.affected_scope, vec![RecordId::from(leg)]);
}

#[test]
fn cur_017_activity_counts_sibling_allocations() {
    // A leg on A inside the interval allocates a line the claim does not
    // name, and a leg on B allocates the same line.
    let mut world = World::complete();
    let line = world.observe(3600, ObservationKind::Movement, -20, date("2026-11-20"));
    world.recognize(line, ACCOUNT_A, -20, "2026-11-20", "2026-11-20");
    world.recognize(line, ACCOUNT_B, -20, "2026-11-20", "2026-11-20");
    let claim = world.evaluate(&world.request());
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::RepeatedIdentity(line)]);
}

#[test]
fn cur_017_activity_needs_complete_interval() {
    let world = World::complete();

    // Without the receipt's coverage report.
    let mut request = world.request();
    request.evidence.retain(|e| *e != id(RECEIPT));
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::IncompleteInterval]);

    // An interval that extends past the reported coverage. The statement
    // has no closing balance at its new end either.
    let mut request = world.request();
    request.cutoffs.end = Some(civil("2026-12-01"));
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(
        claim.reasons,
        vec![
            ClaimReasonV1::IncompleteInterval,
            ClaimReasonV1::UnknownClosing
        ]
    );

    // A coverage report by another date basis, or a partial one.
    for (basis, status) in [("Effective", "Complete"), ("Posting", "Partial")] {
        let mut world = World::complete();
        let mut coverage = journey()["coverage"].clone();
        coverage["basis"] = json!(basis);
        coverage["status"] = json!(status);
        world.receipt(RECEIPT, &coverage);
        let claim = world.evaluate(&world.request());
        assert_eq!(claim.reasons, vec![ClaimReasonV1::IncompleteInterval]);
    }
}

#[test]
fn cur_017_activity_scope_and_basis() {
    let mut world = World::complete();
    let before = world.evaluate(&world.request());
    assert_eq!(before.status, ReconciliationStatus::Proposed);

    // A recognized leg on account B in November.
    let savings = world.observe(3000, ObservationKind::Movement, 500, date("2026-11-10"));
    world.recognize(savings, ACCOUNT_B, 500, "2026-11-10", "2026-11-10");
    // A recognized leg on A that posts on 2026-12-01.
    let late = world.observe(3100, ObservationKind::Movement, -7, date("2026-11-30"));
    let (late_leg, _) = world.recognize(late, ACCOUNT_A, -7, "2026-11-30", "2026-12-01");

    let claim = world.evaluate(&world.request());
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert_eq!(claim.matched_allocations, before.matched_allocations);
    assert_eq!(
        claim.accounting_dependencies,
        before.accounting_dependencies
    );
    assert_eq!(claim.dependency_digest, before.dependency_digest);

    // By effective date, the late leg falls in November, and the source
    // does not report its line.
    let mut coverage = journey()["coverage"].clone();
    coverage["basis"] = json!("Effective");
    world.receipt(1150, &coverage);
    let mut request = world.request();
    request.cutoffs.basis = DateBasis::Effective;
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(
        claim.reasons,
        vec![ClaimReasonV1::UnexpectedAllocation(late)]
    );
    assert!(
        claim
            .accounting_dependencies
            .contains(&RecordId::from(late_leg))
    );

    // A named line without a civil date cannot be placed in the interval.
    let unknown = world.observe(
        3200,
        ObservationKind::Movement,
        3,
        serde_json::from_value(json!({"kind":"Unknown","original_text":"sometime"})).unwrap(),
    );
    let mut request = world.request();
    request.evidence.push(unknown.observation.into());
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::MissingDateMapping]);
}

#[test]
fn cur_017_activity_digest_ignores_posting_ids() {
    let mut world = World::complete();
    let claim = world.evaluate(&world.request());

    // An identity-only correction: the debit's recognition is reversed and
    // replaced with fresh recognition and posting IDs on the same leg.
    let debit = world.line("debit");
    let original = world
        .state
        .records()
        .values()
        .find_map(|record| match record {
            AuthoritativeRecordV1::Recognition(r)
                if r.evidence_allocations[0].observation == debit.observation =>
            {
                Some(r.clone())
            }
            _ => None,
        })
        .unwrap();
    let mut replacement = original.clone();
    replacement.id = id::<RecognitionId>(7000);
    for (i, posting) in replacement.postings.iter_mut().enumerate() {
        posting.id = id(7001 + i as u32);
    }
    world
        .state
        .records_mut()
        .insert(AuthoritativeRecordV1::Recognition(replacement));
    world
        .state
        .accounting_mut()
        .unwrap()
        .reversed
        .insert(original.id);
    world.advance();
    let corrected = world.evaluate(&world.request());
    assert_eq!(corrected.status, ReconciliationStatus::Proposed);
    assert_eq!(corrected.dependency_digest, claim.dependency_digest);
    assert_eq!(
        corrected.accounting_dependencies,
        claim.accounting_dependencies
    );

    // A recognized line's amount changes.
    let mut changed = World::complete();
    let leg = changed
        .state
        .records_mut()
        .values_mut()
        .find_map(|record| match record {
            AuthoritativeRecordV1::FinancialLeg(l)
                if l.allocations[0].observation == debit.observation =>
            {
                Some(l)
            }
            _ => None,
        })
        .unwrap();
    leg.movement = amount(-45);
    leg.allocations[0].amount = amount(-45);
    let after = changed.evaluate(&changed.request());
    assert_ne!(after.dependency_digest, claim.dependency_digest);

    // A named observation gains a newer version. A claim compares current
    // evidence only, so evaluation refuses the superseded version.
    let mut revised = World::complete();
    let deposit = revised.line("deposit").observation;
    revised.observe(7100, ObservationKind::Movement, 100, date("2026-11-12"));
    let revision = revised.state.records().find(deposit).unwrap().revision;
    let Some(AuthoritativeRecordV1::ObservationVersion(next)) =
        revised.state.records_mut().get_mut(&id(7100))
    else {
        unreachable!()
    };
    next.revision = revision.after(deposit).unwrap();
    let error = ReconciliationEngine::evaluate(&revised.state, &revised.request()).unwrap_err();
    assert_eq!(error.class, ErrorClass::StaleBasis);
}

#[test]
fn cur_017_activity_refuses_other_bases() {
    let world = World::complete();
    let mut request = world.request();
    request.basis.through_commit = CommitSeq(world.state.through().0 + 1);
    let error = ReconciliationEngine::evaluate(&world.state, &request).unwrap_err();
    assert_eq!(error.class, ErrorClass::StaleBasis);

    // An Activity interval and evidence do not make a relationship or
    // holdings request.
    for kind in [
        ReconciliationKindV1::Relationship,
        ReconciliationKindV1::Holdings,
    ] {
        let mut request = world.request();
        request.kind = kind;
        let error = ReconciliationEngine::evaluate(&world.state, &request).unwrap_err();
        assert_eq!(error.class, ErrorClass::InvalidReference);
    }
}

// Recording, confirming and replaying claims. K is the November activity
// claim on A with every statement line recognized, so it is `Proposed`.

fn only_claim(plan: &DecisionPlan) -> ReconciliationClaimV1 {
    let [AuthoritativeRecordV1::ReconciliationClaim(claim)] = plan.records.as_slice() else {
        panic!("one claim")
    };
    claim.clone()
}

fn only_disposition(plan: &DecisionPlan) -> ReconciliationDispositionV1 {
    let [AuthoritativeRecordV1::ReconciliationDisposition(d)] = plan.records.as_slice() else {
        panic!("one disposition")
    };
    d.clone()
}

fn lifecycle(state: &DomainState, claim: ClaimId) -> ReconciliationStatus {
    ReconciliationEngine::lifecycle(state, claim).unwrap()
}

fn bytes(state: &DomainState, record: RecordId) -> Vec<u8> {
    serde_json::to_vec(&state.records()[&record]).unwrap()
}

impl World {
    /// Commit `plan` with one `Reconciliation` decision.
    fn commit(&mut self, plan: &DecisionPlan) -> Candidate {
        let commit = decided(&self.state, plan, DecisionKind::Reconciliation);
        self.state = admit(&self.state, &commit).unwrap();
        commit
    }

    /// Record the claim `request` evaluates.
    fn record(&mut self, request: &ReconciliationRequestV1) -> ReconciliationClaimV1 {
        let plan = ReconciliationEngine::record(&self.state, request).unwrap();
        self.commit(&plan);
        only_claim(&plan)
    }

    /// Recognize a backdated -20 line on A on 2026-11-08.
    fn backdate(&mut self) {
        let line = self.observe(3400, ObservationKind::Movement, -20, date("2026-11-08"));
        self.recognize(line, ACCOUNT_A, -20, "2026-11-08", "2026-11-08");
        self.advance();
    }
}

#[test]
fn cur_017_record_and_replay_claim() {
    let world = World::complete();
    let request = world.request();
    let plan = ReconciliationEngine::record(&world.state, &request).unwrap();
    let k = world.evaluate(&request);
    assert_eq!(k.status, ReconciliationStatus::Proposed);
    assert_eq!(
        plan.records,
        vec![AuthoritativeRecordV1::ReconciliationClaim(k.clone())]
    );
    assert!(plan.invalidations.is_empty());
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    let batch = AccountingAdapter::freeze(&plan.accounting, &world.state).unwrap();
    assert!(batch.operations.is_empty());

    // The commit holds one claim and one `Reconciliation` decision.
    let good = decided(&world.state, &plan, DecisionKind::Reconciliation);
    let claims = good
        .commit
        .records
        .iter()
        .filter(|r| matches!(r, AuthoritativeRecordV1::ReconciliationClaim(_)))
        .count();
    assert_eq!(claims, 1);
    assert_eq!(good.commit.decisions.len(), 1);
    assert_eq!(
        good.commit.decisions[0].decision_type,
        DecisionKind::Reconciliation
    );
    let recorded = admit(&world.state, &good).unwrap();
    assert_eq!(recorded.records()[&RecordId::from(k.id)], plan.records[0]);
    assert_eq!(lifecycle(&recorded, k.id), ReconciliationStatus::Proposed);
    let index = |s: &DomainState| s.accounting().unwrap().recognitions.clone();
    assert_eq!(index(&recorded), index(&world.state));

    // Replay derives the claim again and rejects any that differ.
    let forged = |change: &dyn Fn(&mut ReconciliationClaimV1)| {
        let mut claim = k.clone();
        change(&mut claim);
        let mut plan = plan.clone();
        plan.records = vec![AuthoritativeRecordV1::ReconciliationClaim(claim)];
        decided(&world.state, &plan, DecisionKind::Reconciliation)
    };
    refused_commit(
        &world.state,
        &forged(&|c| c.status = ReconciliationStatus::ConfirmedForScope),
        "records",
    );
    refused_commit(
        &world.state,
        &forged(&|c| c.status = ReconciliationStatus::PartiallySupported),
        "records",
    );
    refused_commit(
        &world.state,
        &forged(&|c| c.differences.push(amount(1))),
        "records",
    );
    refused_commit(
        &world.state,
        &forged(&|c| c.exclusions.push(world.line("deposit").observation.into())),
        "records",
    );
    refused_commit(
        &world.state,
        &forged(&|c| c.dependency_digest = Digest([1; 32])),
        "records",
    );

    // So does a claim commit with another decision kind, a second decision,
    // or an invalidation.
    refused_commit(
        &world.state,
        &decided(&world.state, &plan, DecisionKind::Correction),
        "decisions",
    );
    let mut twice = good.clone();
    let mut second = twice.commit.decisions[0].clone();
    second.id = id(8999);
    twice.commit.decisions.push(second);
    seal(&mut twice.commit);
    refused_commit(&world.state, &twice, "decisions");
    let mut invalidating = plan.clone();
    invalidating.invalidations = vec![k.id.into()];
    refused_commit(
        &world.state,
        &decided(&world.state, &invalidating, DecisionKind::Reconciliation),
        "command_result.effects.invalidations",
    );
    // A claim whose basis is not the prior commit cannot be derived again.
    let mut later = world.state.clone();
    let through = CommitSeq(later.through().0 + 1);
    later.set_through(through);
    later.accounting_mut().unwrap().prefix.through = through;
    refused_commit(
        &later,
        &decided(&later, &plan, DecisionKind::Reconciliation),
        ErrorClass::StaleBasis,
    );
}

#[test]
fn cur_017_confirm_rechecks_digest() {
    let mut world = World::complete();
    let k = world.record(&world.request());
    let at_claim = world.state.clone();

    let error = ReconciliationEngine::confirm(&world.state, k.id, Digest([7; 32])).unwrap_err();
    assert_eq!(error.class, ErrorClass::StaleBasis);
    let plan = ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest).unwrap();
    assert!(plan.invalidations.is_empty());
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    let confirmation = only_disposition(&plan);
    assert_eq!(confirmation.claim, k.id);
    assert_eq!(confirmation.dependency_digest, k.dependency_digest);
    assert_eq!(
        confirmation.disposition,
        ClaimDispositionV1::ConfirmedForScope
    );
    world.commit(&plan);
    assert_eq!(lifecycle(&at_claim, k.id), ReconciliationStatus::Proposed);
    assert_eq!(
        lifecycle(&world.state, k.id),
        ReconciliationStatus::ConfirmedForScope
    );
    assert_eq!(
        bytes(&world.state, k.id.into()),
        bytes(&at_claim, k.id.into())
    );
    // A confirmed claim is not confirmed or disputed again.
    refuses(
        ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest),
        "claim",
    );
    refuses(
        ReconciliationEngine::dispute(&world.state, k.id, k.dependency_digest, "Wrong"),
        "claim",
    );

    // After a backdated November line on A is recognized, K's digest no
    // longer matches the current one.
    let mut late = World::complete();
    let k = late.record(&late.request());
    late.backdate();
    let error = ReconciliationEngine::confirm(&late.state, k.id, k.dependency_digest).unwrap_err();
    assert_eq!(error.class, ErrorClass::StaleBasis);
    assert_eq!(lifecycle(&late.state, k.id), ReconciliationStatus::Proposed);
}

#[test]
fn cur_017_partial_claim_cannot_be_confirmed() {
    let mut world = World::new();
    let claim = world.record(&world.request());
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    let at_claim = world.state.clone();
    let digest = claim.dependency_digest;
    refuses(
        ReconciliationEngine::confirm(&world.state, claim.id, digest),
        "claim",
    );

    let reason = "The deposit and its reversal are on the statement";
    refuses(
        ReconciliationEngine::dispute(&world.state, claim.id, Digest([7; 32]), reason),
        ErrorClass::StaleBasis,
    );
    refuses(
        ReconciliationEngine::dispute(&world.state, claim.id, digest, " "),
        "reason",
    );
    let plan = ReconciliationEngine::dispute(&world.state, claim.id, digest, reason).unwrap();
    let dispute = only_disposition(&plan);
    assert_eq!(dispute.disposition, ClaimDispositionV1::Disputed);
    assert_eq!(dispute.dependency_digest, digest);
    assert_eq!(dispute.reason, reason);
    world.commit(&plan);
    assert_eq!(
        lifecycle(&at_claim, claim.id),
        ReconciliationStatus::PartiallySupported
    );
    assert_eq!(
        lifecycle(&world.state, claim.id),
        ReconciliationStatus::Disputed
    );
    assert_eq!(
        bytes(&world.state, claim.id.into()),
        bytes(&at_claim, claim.id.into())
    );
    refuses(
        ReconciliationEngine::dispute(&world.state, claim.id, digest, reason),
        "claim",
    );
}

#[test]
fn cur_017_supersession() {
    let mut world = World::complete();
    let k = world.record(&world.request());
    let original = bytes(&world.state, k.id.into());

    // A December claim on A leaves K unchanged.
    let mut december = world.request();
    december.cutoffs.start = Some(civil("2026-12-01"));
    december.cutoffs.end = Some(civil("2026-12-31"));
    let other = world.record(&december);
    assert_eq!(
        lifecycle(&world.state, k.id),
        ReconciliationStatus::Proposed
    );
    assert_eq!(lifecycle(&world.state, other.id), other.status);
    let before = world.state.clone();

    // A second November activity claim on A supersedes K from its commit.
    let newer = world.record(&world.request());
    assert_ne!(newer.id, k.id);
    assert_eq!(lifecycle(&before, k.id), ReconciliationStatus::Proposed);
    assert_eq!(
        lifecycle(&world.state, k.id),
        ReconciliationStatus::Superseded
    );
    assert_eq!(
        lifecycle(&world.state, newer.id),
        ReconciliationStatus::Proposed
    );
    assert_eq!(lifecycle(&world.state, other.id), other.status);
    assert_eq!(bytes(&world.state, k.id.into()), original);
    // A superseded claim is not confirmed or disputed.
    refuses(
        ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest),
        "claim",
    );
    refuses(
        ReconciliationEngine::dispute(&world.state, k.id, k.dependency_digest, "Stale"),
        "claim",
    );
}

#[test]
fn cur_017_original_confirmation_reproducible() {
    let mut world = World::complete();
    let base = world.state.clone();
    let mut commits = Vec::new();
    let plan = ReconciliationEngine::record(&world.state, &world.request()).unwrap();
    let k = only_claim(&plan);
    commits.push(world.commit(&plan));
    let original = bytes(&world.state, k.id.into());
    let plan = ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest).unwrap();
    let confirmation = only_disposition(&plan);
    commits.push(world.commit(&plan));
    let plan = ReconciliationEngine::record(&world.state, &world.request()).unwrap();
    commits.push(world.commit(&plan));

    // Replay through the confirmation commit, then through the supersession.
    let mut state = base;
    for commit in &commits[..2] {
        state = admit(&state, commit).unwrap();
    }
    assert_eq!(
        lifecycle(&state, k.id),
        ReconciliationStatus::ConfirmedForScope
    );
    let Some(AuthoritativeRecordV1::ReconciliationDisposition(replayed)) =
        state.records().get(&RecordId::from(confirmation.id))
    else {
        panic!("the confirmation is replayed")
    };
    assert_eq!(replayed.dependency_digest, k.dependency_digest);
    assert_eq!(bytes(&state, k.id.into()), original);

    state = admit(&state, &commits[2]).unwrap();
    assert_eq!(lifecycle(&state, k.id), ReconciliationStatus::Superseded);
    assert_eq!(bytes(&state, k.id.into()), original);
    assert_eq!(
        state.records()[&RecordId::from(confirmation.id)],
        AuthoritativeRecordV1::ReconciliationDisposition(confirmation)
    );
    assert_eq!(state.records(), world.state.records());
}

#[test]
fn cur_017_replay_rejects_forged_confirmation() {
    let mut world = World::complete();
    let k = world.record(&world.request());
    let plan = ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest).unwrap();
    let with = |change: &dyn Fn(&mut ReconciliationDispositionV1)| {
        let mut confirmation = only_disposition(&plan);
        change(&mut confirmation);
        let mut plan = plan.clone();
        plan.records = vec![AuthoritativeRecordV1::ReconciliationDisposition(
            confirmation,
        )];
        decided(&world.state, &plan, DecisionKind::Reconciliation)
    };
    refused_commit(
        &world.state,
        &with(&|c| c.dependency_digest = Digest([5; 32])),
        ErrorClass::StaleBasis,
    );
    refused_commit(
        &world.state,
        &with(&|c| c.disposition = ClaimDispositionV1::Disputed),
        "records",
    );
    refused_commit(&world.state, &with(&|c| c.claim = id(9999)), "claim");
    admit(
        &world.state,
        &decided(&world.state, &plan, DecisionKind::Reconciliation),
    )
    .unwrap();

    // After a backdated line, the digest derived again at the prior history
    // differs from K's, so the confirmation K's digest earned earlier is
    // rejected.
    world.backdate();
    refused_commit(
        &world.state,
        &decided(&world.state, &plan, DecisionKind::Reconciliation),
        ErrorClass::StaleBasis,
    );
}

// Claim applicability. K is the November activity claim on A, recorded and
// confirmed. A claim stops applying from the commit that changes an input in
// its scope.

fn applicability(state: &DomainState, claim: ClaimId) -> ClaimApplicabilityV1 {
    ReconciliationEngine::applicability(state, claim).unwrap()
}

fn invalidated(reason: InvalidationReasonV1) -> ClaimApplicabilityV1 {
    ClaimApplicabilityV1::Invalidated(vec![reason])
}

impl World {
    /// `World::complete` with K recorded and confirmed.
    fn confirmed() -> (Self, ReconciliationClaimV1) {
        let mut world = Self::complete();
        let k = world.record(&world.request());
        let plan = ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest).unwrap();
        world.commit(&plan);
        (world, k)
    }

    /// The adoption plan that recognizes a new `value` line on account `on`
    /// dated `day`, from observation `n`, which no claim names.
    fn adoption(&mut self, n: u32, on: u32, value: i128, day: &str) -> DecisionPlan {
        let line = self.observe(n, ObservationKind::Movement, value, date(day));
        let binding = SourceFacetBindingV1 {
            observation: line.observation,
            parse_product: id(n + 1),
            facet: line.facet,
            amount: amount(value),
        };
        let mut request = fixture::posted(binding, n + 10, EXPENSE);
        for item in &mut request.legs {
            item.leg.account_id = account(on);
            item.leg.effective = date(day);
            item.leg.posting = date(day);
        }
        let terms = request.terms_mut();
        terms.bookkeeping_date = date(day);
        terms.postings[0].account_id = account(on);
        for posting in &mut terms.postings {
            posting.effective = date(day);
            posting.posting = date(day);
        }
        RecognitionEngine::adopt(&self.state, &request).unwrap()
    }

    /// Commit `plan` with one decision of `kind`.
    fn commit_as(&mut self, plan: &DecisionPlan, kind: DecisionKind) {
        let commit = decided(&self.state, plan, kind);
        self.state = admit(&self.state, &commit).unwrap();
    }

    /// Commit revision `n` of A's catalog after `change`.
    fn revise_catalog(&mut self, n: u32, change: &dyn Fn(&mut SetAccountCatalogV1)) {
        let current = CatalogEngine::current(&self.state, id(ACCOUNT_A + 1)).unwrap();
        let mut request = fixture::catalog();
        request.revision_id = id(n);
        request.prior_revision = Some(current.id);
        request.catalog = current.catalog;
        change(&mut request.catalog);
        let plan = CatalogEngine::set(&self.state, &request).unwrap();
        self.commit_as(&plan, DecisionKind::Catalog);
    }

    /// The leg that allocates the statement line `name`.
    fn leg_of(&self, name: &str) -> LegId {
        let line = self.line(name);
        self.state
            .records()
            .values()
            .find_map(|record| match record {
                AuthoritativeRecordV1::FinancialLeg(l)
                    if l.allocations
                        .iter()
                        .any(|a| a.observation == line.observation) =>
                {
                    Some(l.id)
                }
                _ => None,
            })
            .unwrap()
    }
}

#[test]
fn cur_017_3_backdated_posting_invalidates() {
    let (mut world, k) = World::confirmed();
    let at_confirmation = world.state.clone();
    assert_eq!(
        applicability(&world.state, k.id),
        ClaimApplicabilityV1::Current
    );

    // A new 25 USD purchase on A posted 2026-11-12, from a line K never named.
    let plan = world.adoption(3500, ACCOUNT_A, -25, "2026-11-12");
    assert!(!plan.invalidations.contains(&RecordId::from(k.id)));
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::ScopeActivity)
    );
    // The claim record and its confirmation keep their contents.
    assert_eq!(
        bytes(&world.state, k.id.into()),
        bytes(&at_confirmation, k.id.into())
    );
    assert_eq!(
        lifecycle(&world.state, k.id),
        ReconciliationStatus::ConfirmedForScope
    );
    // The history through K's confirmation still reports K current.
    assert_eq!(
        applicability(&at_confirmation, k.id),
        ClaimApplicabilityV1::Current
    );
    assert_eq!(
        lifecycle(&at_confirmation, k.id),
        ReconciliationStatus::ConfirmedForScope
    );
}

#[test]
fn cur_017_3_outside_scope_keeps_claim() {
    // A line on A posted 2026-12-02, after K's interval.
    let (mut world, k) = World::confirmed();
    let plan = world.adoption(3500, ACCOUNT_A, -25, "2026-12-02");
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert_eq!(
        applicability(&world.state, k.id),
        ClaimApplicabilityV1::Current
    );

    // A line on B posted 2026-11-12, inside K's interval.
    let (mut world, k) = World::confirmed();
    let plan = world.adoption(3500, ACCOUNT_B, -25, "2026-11-12");
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert_eq!(
        applicability(&world.state, k.id),
        ClaimApplicabilityV1::Current
    );
}

#[test]
fn cur_017_3_cosmetic_tag_keeps_claim() {
    let (mut world, k) = World::confirmed();
    // An organization tag on a leg K compared.
    let leg = world.leg_of("debit");
    assert!(k.accounting_dependencies.contains(&RecordId::from(leg)));
    let tag = OrganizationRecordV1 {
        id: id(3600),
        revision: RevisionV1 {
            identity: id(3600),
            version: 1,
            prior: None,
        },
        kind: OrganizationKindV1::Tag { parent: None },
        text: "groceries".into(),
    };
    let preview = OrganizationEngine::set(
        &world.state,
        &OrganizationChangeV1 {
            records: vec![tag],
            values: vec![LegValueRequestV1 {
                field: OrganizationFieldV1::Tag,
                legs: vec![leg],
                change: ValueChangeV1::Set {
                    value: LegValueV1::Tags(vec![id(3600)]),
                    action: OverrideActionV1::Replace,
                },
                adopts: None,
            }],
        },
        AuthorityKind::Owner,
        None,
    )
    .unwrap();
    world.commit_as(&preview.plan, DecisionKind::Organization);
    assert_eq!(
        applicability(&world.state, k.id),
        ClaimApplicabilityV1::Current
    );

    // A new display name for A.
    world.revise_catalog(3610, &|catalog| {
        catalog.display_name = "Everyday checking".into();
    });
    assert_eq!(
        applicability(&world.state, k.id),
        ClaimApplicabilityV1::Current
    );
}

#[test]
fn cur_017_input_changes_invalidate() {
    // A revised version of the deposit line K named.
    let (mut world, k) = World::confirmed();
    let deposit = world.line("deposit").observation;
    world.observe(3700, ObservationKind::Movement, 100, date("2026-11-12"));
    let prior = world.state.records().find(deposit).unwrap().revision;
    let Some(AuthoritativeRecordV1::ObservationVersion(revision)) =
        world.state.records_mut().get_mut(&id(3700))
    else {
        unreachable!()
    };
    revision.revision = prior.after(deposit).unwrap();
    world.advance();
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::EvidenceRevision)
    );

    // A new source alias on A's catalog entry.
    let (mut world, k) = World::confirmed();
    world.revise_catalog(3710, &|catalog| {
        catalog.aliases.push(SourceAliasV1 {
            source: source(),
            original_id: "checking-0042".into(),
        });
    });
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::AccountMapping)
    );

    // The named receipt now reports November partial.
    let (mut world, k) = World::confirmed();
    let mut coverage = journey()["coverage"].clone();
    coverage["status"] = json!("Partial");
    world.receipt(RECEIPT, &coverage);
    world.advance();
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::Coverage)
    );
}

#[test]
fn cur_017_replay_rejects_claim_invalidation_elsewhere() {
    let (mut world, k) = World::confirmed();
    let mut plan = world.adoption(3500, ACCOUNT_A, -25, "2026-11-12");
    plan.invalidations.push(k.id.into());
    refused_commit(
        &world.state,
        &decided(&world.state, &plan, DecisionKind::Interpretation),
        "command_result.effects.invalidations",
    );
    // The same adoption without the invalidation is admitted.
    plan.invalidations.clear();
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert!(!world.state.claim_invalidated(k.id));
}

#[test]
fn cur_017_invalidated_claim_cannot_be_confirmed() {
    let mut world = World::complete();
    let k = world.record(&world.request());
    assert_eq!(
        lifecycle(&world.state, k.id),
        ReconciliationStatus::Proposed
    );
    let plan = world.adoption(3500, ACCOUNT_A, -25, "2026-11-12");
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::ScopeActivity)
    );
    let error = ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest).unwrap_err();
    assert_eq!(error.class, ErrorClass::StaleBasis);
    assert_eq!(
        lifecycle(&world.state, k.id),
        ReconciliationStatus::Proposed
    );
}

// Claim reads. `read` answers the claim record with its lifecycle status,
// its applicability and the owner's disposition at the state.

fn read(state: &DomainState, claim: ClaimId) -> ClaimReadV1 {
    ReconciliationEngine::read(state, &read_basis(state), claim).unwrap()
}

#[test]
fn cur_017_claim_read_follows_lifecycle() {
    let mut world = World::complete();
    let k = world.record(&world.request());
    assert_eq!(
        read(&world.state, k.id),
        ClaimReadV1 {
            claim: k.clone(),
            status: ReconciliationStatus::Proposed,
            applicability: ClaimApplicabilityV1::Current,
            disposition: None,
        }
    );

    let plan = ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest).unwrap();
    world.commit(&plan);
    let confirmation = only_disposition(&plan);
    let confirmed = ClaimReadV1 {
        claim: k.clone(),
        status: ReconciliationStatus::ConfirmedForScope,
        applicability: ClaimApplicabilityV1::Current,
        disposition: Some(confirmation.clone()),
    };
    assert_eq!(read(&world.state, k.id), confirmed);

    // A backdated purchase on A inside K's interval.
    let plan = world.adoption(3500, ACCOUNT_A, -25, "2026-11-12");
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert_eq!(
        read(&world.state, k.id),
        ClaimReadV1 {
            applicability: invalidated(InvalidationReasonV1::ScopeActivity),
            ..confirmed
        }
    );
}

#[test]
fn cur_017_claim_read_refusals() {
    let (world, k) = World::confirmed();
    let state = &world.state;
    let basis = read_basis(state);
    // An ID that names nothing, and the ID of K's confirmation.
    let confirmation = state.records().of::<ReconciliationDispositionV1>().next();
    let other = ClaimId::new(confirmation.unwrap().id.uuid()).unwrap();
    for wrong in [id::<ClaimId>(9900), other] {
        let error = refuses(ReconciliationEngine::read(state, &basis, wrong), "claim");
        assert_eq!(error.class, ErrorClass::InvalidReference);
    }
    let earlier = ReadBasis {
        through_commit: CommitSeq(state.through().0 - 1),
        ..basis
    };
    refuses(
        ReconciliationEngine::read(state, &earlier, k.id),
        ErrorClass::StaleBasis,
    );
}

// Later imports. K names receipt RECEIPT, which reports November complete by
// posting date. A later receipt that no claim names may report part of it
// otherwise.

/// Coverage from `start` to `end` by `basis` with `status`.
fn reported(start: &str, end: &str, basis: &str, status: &str) -> Value {
    json!({"start": start, "end": end, "basis": basis, "status": status})
}

impl World {
    /// `World::complete` with K recorded.
    fn recorded() -> (Self, ReconciliationClaimV1) {
        let mut world = Self::complete();
        let k = world.record(&world.request());
        assert_eq!(k.status, ReconciliationStatus::Proposed);
        (world, k)
    }

    /// Commit import receipt `n` from `from` reporting `coverage`. No claim
    /// names it.
    fn import(&mut self, n: u32, from: SourceIdentityV1, coverage: &Value) -> ImportReceiptV1 {
        let receipt = import_receipt(n, from, coverage);
        let plan = DecisionPlan {
            records: vec![AuthoritativeRecordV1::ImportReceipt(receipt.clone())],
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Import a statement".into(),
            }),
        };
        self.commit_as(&plan, DecisionKind::Interpretation);
        receipt
    }
}

#[test]
fn cur_017_later_partial_import_invalidates() {
    let (mut world, k) = World::recorded();
    let at_record = world.state.clone();
    let later = world.import(
        3800,
        source(),
        &reported("2026-11-15", "2026-12-15", "Posting", "Partial"),
    );
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::Coverage)
    );
    // The history through K's commit still reports K current.
    assert_eq!(
        applicability(&at_record, k.id),
        ClaimApplicabilityV1::Current
    );
    assert_eq!(
        bytes(&world.state, k.id.into()),
        bytes(&at_record, k.id.into())
    );
    let error = ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest).unwrap_err();
    assert_eq!(error.class, ErrorClass::StaleBasis);

    // The same request evaluated again, with K's evidence.
    let request = world.request();
    assert_eq!(request.evidence, k.evidence_dependencies);
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::IncompleteInterval]);
    assert_ne!(claim.dependency_digest, k.dependency_digest);
    // Recorded, it replays, supersedes K and applies.
    let newer = world.record(&request);
    assert_eq!(newer, claim);
    assert_eq!(
        lifecycle(&world.state, k.id),
        ReconciliationStatus::Superseded
    );
    assert_eq!(
        applicability(&world.state, newer.id),
        ClaimApplicabilityV1::Current
    );

    // Commit order decides, not the receipt's received time: a later
    // receipt received before the named one still counts.
    let (mut world, k) = World::recorded();
    let mut early = later.clone();
    early.id = id(3810);
    early.received_time = serde_json::from_value(json!("2026-11-20T00:00:00Z")).unwrap();
    let plan = DecisionPlan {
        records: vec![AuthoritativeRecordV1::ImportReceipt(early)],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Import a statement".into(),
        }),
    };
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::Coverage)
    );

    // A second partial receipt after a claim that already lacks a
    // complete interval also changes what that claim compared.
    let mut world = World::complete();
    world.import(
        3800,
        source(),
        &reported("2026-11-15", "2026-12-15", "Posting", "Partial"),
    );
    let partial = world.record(&world.request());
    assert_eq!(partial.reasons, vec![ClaimReasonV1::IncompleteInterval]);
    world.import(
        3820,
        source(),
        &reported("2026-11-01", "2026-11-10", "Posting", "Unknown"),
    );
    assert_eq!(
        applicability(&world.state, partial.id),
        invalidated(InvalidationReasonV1::Coverage)
    );
}

#[test]
fn cur_017_later_complete_import_keeps_claim() {
    let (mut world, k) = World::recorded();
    world.import(
        3800,
        source(),
        &reported("2026-11-01", "2026-11-30", "Posting", "Complete"),
    );
    assert_eq!(
        applicability(&world.state, k.id),
        ClaimApplicabilityV1::Current
    );
    let claim = world.evaluate(&world.request());
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert_eq!(claim.dependency_digest, k.dependency_digest);
}

#[test]
fn cur_017_other_source_import_keeps_claim() {
    let mut other = source();
    other.connection_id = id(105);
    let partial = reported("2026-11-15", "2026-12-15", "Posting", "Partial");
    for (from, coverage) in [
        // Another connection of the same source.
        (other, partial.clone()),
        // The same source, by effective date.
        (
            source(),
            reported("2026-11-15", "2026-12-15", "Effective", "Partial"),
        ),
        // The same source, after November.
        (
            source(),
            reported("2026-12-01", "2026-12-31", "Posting", "Partial"),
        ),
    ] {
        let (mut world, k) = World::recorded();
        world.import(3800, from, &coverage);
        assert_eq!(
            applicability(&world.state, k.id),
            ClaimApplicabilityV1::Current
        );
        let claim = world.evaluate(&world.request());
        assert_eq!(claim.status, ReconciliationStatus::Proposed);
        assert_eq!(claim.dependency_digest, k.dependency_digest);
    }
}

#[test]
fn cur_017_retry_after_partial() {
    let (mut world, k) = World::recorded();
    world.import(
        3800,
        source(),
        &reported("2026-11-15", "2026-12-15", "Posting", "Partial"),
    );
    let newer = world.import(
        3810,
        source(),
        &reported("2026-11-01", "2026-11-30", "Posting", "Complete"),
    );
    // K still names only the older receipt, which the partial one follows.
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::Coverage)
    );

    // A claim that also names the newer receipt.
    let mut request = world.request();
    request.evidence.push(newer.id.into());
    let claim = world.record(&request);
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert_eq!(claim.reasons, vec![]);
    assert_eq!(
        applicability(&world.state, claim.id),
        ClaimApplicabilityV1::Current
    );
    // Only receipts after the newer one count against it.
    world.import(
        3820,
        source(),
        &reported("2026-11-20", "2026-11-25", "Posting", "Partial"),
    );
    assert_eq!(
        applicability(&world.state, claim.id),
        invalidated(InvalidationReasonV1::Coverage)
    );
}

// Balance agreement over the S9 circular-anchor journey. A's opening of
// 1,000 USD at the end of 2026-10-31 was adopted from statement balance S1,
// and the November debit of -40 is recognized after it.

const S0: u32 = 1400;
const S1: u32 = 1410;
const S2: u32 = 1420;
const OCTOBER: u32 = 1430;
const NOVEMBER: u32 = 1431;
const SEGMENT: u32 = 1450;
const OPENING_ADOPTION: u32 = 1460;
const DEBIT: u32 = 1470;
const OPENING_EQUITY: u32 = 50;
const POSTED: BalanceKindV1 = BalanceKindV1::Posted;

fn circular() -> Value {
    serde_json::from_str(include_str!(
        "../../../fixtures/journeys/s9/circular-anchor.json"
    ))
    .unwrap()
}

/// The fixture's expected status and reasons for `case`.
fn expected(case: &str) -> (ReconciliationStatus, Vec<ClaimReasonV1>) {
    let case = &circular()["expected"][case];
    (
        serde_json::from_value(case["status"].clone()).unwrap(),
        serde_json::from_value(case["reasons"].clone()).unwrap(),
    )
}

fn outcome(claim: &ReconciliationClaimV1) -> (ReconciliationStatus, Vec<ClaimReasonV1>) {
    (claim.status, claim.reasons.clone())
}

impl World {
    /// Observation `n` reporting one `kind` balance of `value` at the end of
    /// `day`, parsed by product `n + 1`.
    fn balance(&mut self, n: u32, value: i128, day: &str, kind: BalanceKindV1) -> EvidenceLineV1 {
        let line = self.observe(n, ObservationKind::Balance, value, date(day));
        let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
            self.state.records_mut().get_mut(&id(n + 1))
        else {
            unreachable!()
        };
        product.balance_kinds = vec![BalanceFacetKindV1 {
            facet: line.facet,
            kind,
        }];
        line
    }

    /// The fixture balance `name`, reported as `kind`.
    fn fixture_balance(&mut self, n: u32, name: &str, kind: BalanceKindV1) {
        let balance = &circular()["balances"][name];
        self.balance(
            n,
            balance["amount"].as_i64().unwrap().into(),
            balance["as_of"].as_str().unwrap(),
            kind,
        );
    }

    /// The plan that adopts A's opening from the balance in observation
    /// `n`, at the end of the fixture's cutoff.
    fn opening(&self, n: u32) -> DecisionPlan {
        let anchor = &circular()["anchor"];
        let day = anchor["cutoff"].as_str().unwrap();
        let value: i128 = anchor["amount"].as_i64().unwrap().into();
        let binding = SourceFacetBindingV1 {
            observation: id(n),
            parse_product: id(n + 1),
            facet: id(n + 2),
            amount: amount(value),
        };
        let mut request = fixture::posted(binding.clone(), OPENING_ADOPTION, OPENING_EQUITY);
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
        request.set_opening(OpeningBasisV1 {
            segment_id: id(SEGMENT),
            component_id: id(ACCOUNT_A + 1),
            amount: amount(value),
            cutoff: date(day),
            evidence: binding,
            included_activity: vec![],
        });
        RecognitionEngine::adopt(&self.state, &request).unwrap()
    }

    /// The circular-anchor world: S0 and S1 reported, A's opening adopted
    /// from S1, and the November debit recognized.
    fn anchored() -> Self {
        let mut world = Self::base();
        world.fixture_balance(S0, "S0", POSTED);
        world.fixture_balance(S1, "S1", POSTED);
        let plan = world.opening(S1);
        world.commit_as(&plan, DecisionKind::Interpretation);
        let line = &circular()["lines"][0];
        let value: i128 = line["amount"].as_i64().unwrap().into();
        let day = line["date"].as_str().unwrap().to_string();
        let plan = world.adoption(DEBIT, ACCOUNT_A, value, &day);
        world.commit_as(&plan, DecisionKind::Interpretation);
        let debit = EvidenceLineV1 {
            observation: id(DEBIT),
            facet: id(DEBIT + 2),
        };
        world.lines.insert("debit".into(), (debit, value, day));
        world
    }

    /// A balance claim on A at the end of `day`, using observations `named`.
    fn balance_request(&self, day: &str, named: &[u32]) -> ReconciliationRequestV1 {
        ReconciliationRequestV1 {
            kind: ReconciliationKindV1::Balance,
            scope: AccountScope {
                accounts: vec![account(ACCOUNT_A)],
                components: vec![],
            },
            cutoffs: DateScope {
                start: None,
                end: Some(civil(day)),
                basis: basis(circular()["basis"].as_str().unwrap()),
            },
            evidence: named.iter().map(|n| id(*n)).collect(),
            exclusions: vec![],
            basis: read_basis(&self.state),
        }
    }

    /// An activity claim on A over the fixture's `month`, with its receipt
    /// `n` and the records `named`.
    fn month_request(&mut self, month: &str, n: u32, named: &[u32]) -> ReconciliationRequestV1 {
        let journey = circular();
        let mut coverage = journey["coverage"][month].clone();
        coverage["basis"] = journey["basis"].clone();
        self.receipt(n, &coverage);
        ReconciliationRequestV1 {
            kind: ReconciliationKindV1::Activity,
            scope: AccountScope {
                accounts: vec![account(ACCOUNT_A)],
                components: vec![],
            },
            cutoffs: DateScope {
                start: Some(civil(coverage["start"].as_str().unwrap())),
                end: Some(civil(coverage["end"].as_str().unwrap())),
                basis: basis(journey["basis"].as_str().unwrap()),
            },
            evidence: std::iter::once(n)
                .chain(named.iter().copied())
                .map(id)
                .collect(),
            exclusions: vec![],
            basis: read_basis(&self.state),
        }
    }
}

#[test]
fn cur_017_2_circular_anchor() {
    let mut world = World::anchored();
    // S1 established A's opening, so it cannot reconcile that boundary.
    let at_anchor = world.evaluate(&world.balance_request("2026-10-31", &[S1]));
    assert_eq!(outcome(&at_anchor), expected("balance_at_anchor_using_S1"));
    assert!(at_anchor.differences.is_empty());
    assert!(at_anchor.accounting_dependencies.contains(&id(SEGMENT)));

    // October lies before the anchor, so its opening is unknown even though
    // the statement reports S0 and S1 around it.
    let october = world.month_request("october", OCTOBER, &[S0, S1]);
    let claim = world.evaluate(&october);
    assert_eq!(outcome(&claim), expected("october_activity"));
    assert!(claim.differences.is_empty());
    assert!(claim.accounting_dependencies.contains(&id(SEGMENT)));

    // November starts after the anchor, so its claim keeps the activity
    // result although S1 is its opening.
    world.fixture_balance(S2, "S2", POSTED);
    let november = world.month_request("november", NOVEMBER, &[S1, S2, DEBIT]);
    let claim = world.evaluate(&november);
    assert_eq!(outcome(&claim), expected("november_activity"));
    assert!(!claim.accounting_dependencies.contains(&id(SEGMENT)));
}

#[test]
fn cur_017_balance_agreement_proposed() {
    let mut world = World::anchored();
    world.fixture_balance(S2, "S2", POSTED);
    let request = world.balance_request("2026-11-30", &[S2]);
    let claim = world.evaluate(&request);
    assert_eq!(outcome(&claim), expected("balance_at_2026-11-30_using_S2"));
    assert!(claim.differences.is_empty());
    let s2 = EvidenceLineV1 {
        observation: id(S2),
        facet: id(S2 + 2),
    };
    assert_eq!(claim.matched_allocations, vec![allocation(s2, 960)]);
    assert_eq!(claim.kind, ReconciliationKindV1::Balance);
    assert_eq!(claim.unit, id::<UnitId>(1));
    assert_eq!(claim.cutoffs, request.cutoffs);
    assert_eq!(claim.evidence_dependencies, vec![id(S2)]);
    // The claim names the anchor's segment and the debit's leg.
    let mut accounting = vec![id(SEGMENT), RecordId::from(world.leg_of("debit"))];
    accounting.sort();
    assert_eq!(claim.accounting_dependencies, accounting);
    assert_eq!(world.evaluate(&request), claim);
}

#[test]
fn cur_017_balance_difference_is_partial() {
    let mut world = World::anchored();
    world.balance(S2, 950, "2026-11-30", POSTED);
    let request = world.balance_request("2026-11-30", &[S2]);
    let claim = world.evaluate(&request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::UnexplainedResidual]);
    assert_eq!(claim.differences, vec![amount(-10)]);
    assert!(claim.matched_allocations.is_empty());
    // Recording the claim proposes no entry or adjustment.
    let plan = ReconciliationEngine::record(&world.state, &request).unwrap();
    assert_eq!(
        plan.records,
        vec![AuthoritativeRecordV1::ReconciliationClaim(claim)]
    );
    assert!(plan.invalidations.is_empty());
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    let batch = AccountingAdapter::freeze(&plan.accounting, &world.state).unwrap();
    assert!(batch.operations.is_empty());
}

#[test]
fn cur_017_4_available_posted_never_compared() {
    for (kind, reason) in [
        (
            BalanceKindV1::Available,
            ClaimReasonV1::IncompatibleBalanceKinds,
        ),
        (
            BalanceKindV1::Statement,
            ClaimReasonV1::IncompatibleBalanceKinds,
        ),
        (BalanceKindV1::Unknown, ClaimReasonV1::UnknownBalanceKind),
    ] {
        let mut world = World::anchored();
        world.fixture_balance(S2, "S2", kind);
        let claim = world.evaluate(&world.balance_request("2026-11-30", &[S2]));
        assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
        assert_eq!(claim.reasons, vec![reason], "{kind:?}");
        assert!(claim.differences.is_empty());
        assert!(claim.matched_allocations.is_empty());
    }
}

#[test]
fn cur_017_balance_boundary_and_unit() {
    // S2 holds at the end of 2026-11-30, not 2026-11-29.
    let mut world = World::anchored();
    world.fixture_balance(S2, "S2", POSTED);
    let claim = world.evaluate(&world.balance_request("2026-11-29", &[S2]));
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::IncompatibleBoundary]);
    assert!(claim.differences.is_empty());

    // S2 reports another unit.
    let mut world = World::anchored();
    world.fixture_balance(S2, "S2", POSTED);
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        world.state.records_mut().get_mut(&id(S2 + 1))
    else {
        unreachable!()
    };
    product.product.facets[0].amount =
        SourceValue::Known(Amount::new(960, 0, id::<UnitId>(2)).unwrap());
    let claim = world.evaluate(&world.balance_request("2026-11-30", &[S2]));
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::IncompatibleUnits]);
    assert!(claim.differences.is_empty());
}

#[test]
fn cur_017_balance_needs_anchor() {
    // Without an anchor the journal has no balance to compare.
    let mut world = World::base();
    world.fixture_balance(S2, "S2", POSTED);
    let claim = world.evaluate(&world.balance_request("2026-11-30", &[S2]));
    assert_eq!(claim.reasons, vec![ClaimReasonV1::UnknownOpening]);
    assert!(claim.differences.is_empty());
    assert!(claim.accounting_dependencies.is_empty());

    // Nor does it have one before the anchor.
    let mut world = World::anchored();
    let claim = world.evaluate(&world.balance_request("2026-09-30", &[S0]));
    assert_eq!(claim.reasons, vec![ClaimReasonV1::UnknownOpening]);
    assert!(claim.differences.is_empty());

    // A request needs one account, a boundary and no start, one named
    // balance, no movement line and no exclusion.
    world.fixture_balance(S2, "S2", POSTED);
    let good = world.balance_request("2026-11-30", &[S2]);
    assert!(ReconciliationEngine::evaluate(&world.state, &good).is_ok());
    let rejects = |change: &dyn Fn(&mut ReconciliationRequestV1), refusal: Refusal| {
        let mut request = good.clone();
        change(&mut request);
        refuses(
            ReconciliationEngine::evaluate(&world.state, &request),
            refusal,
        );
    };
    rejects(
        &|r| r.cutoffs.start = Some(civil("2026-11-01")),
        "cutoffs".into(),
    );
    rejects(&|r| r.cutoffs.end = None, "cutoffs".into());
    rejects(
        &|r| r.scope.accounts.push(account(ACCOUNT_B)),
        ErrorClass::UnsupportedVersion.into(),
    );
    rejects(&|r| r.evidence.push(id(S1)), "evidence".into());
    rejects(&|r| r.evidence.push(id(DEBIT)), "evidence".into());
    rejects(&|r| r.exclusions.push(id(S2)), "exclusions".into());
}

#[test]
fn cur_017_balance_kind_product() {
    // A product names one kind for each balance facet.
    let mut world = World::base();
    let line = world.balance(S2, 960, "2026-11-30", BalanceKindV1::Available);
    let AuthoritativeRecordV1::AddressedParseProduct(product) =
        world.state.records()[&id(S2 + 1)].clone()
    else {
        unreachable!()
    };
    assert_eq!(product.balance_kind(line.facet), BalanceKindV1::Available);
    let encoded = serde_json::to_value(&product).unwrap();
    assert_eq!(
        encoded["balance_kinds"],
        json!([{"facet": line.facet, "kind": "Available"}])
    );
    assert_eq!(
        serde_json::from_value::<AddressedParseProductV1>(encoded.clone()).unwrap(),
        product
    );

    // A kind for no balance facet, a balance facet with no kind and a
    // repeated kind are refused.
    let invalid = |change: &dyn Fn(&mut AddressedParseProductV1), class: ErrorClass| {
        let mut changed = product.clone();
        change(&mut changed);
        assert_eq!(changed.validate().unwrap_err().class, class);
    };
    invalid(
        &|p| p.product.facets[0].kind = ObservationKind::Movement,
        ErrorClass::InvalidReference,
    );
    invalid(&|p| p.balance_kinds.clear(), ErrorClass::InvalidReference);
    invalid(
        &|p| p.balance_kinds.push(p.balance_kinds[0].clone()),
        ErrorClass::InvalidReference,
    );
    // A refused kind list names the field and the product.
    let mut unkinded = product.clone();
    unkinded.balance_kinds.clear();
    let refused = unkinded.validate().unwrap_err();
    assert_eq!(
        refused.field.as_ref().map(|f| f.as_str()),
        Some("balance_kinds")
    );
    assert_eq!(refused.affected_scope, vec![RecordId::from(product.id)]);

    // Products that disagree about a balance's kind are refused.
    let mut reparsed = product.clone();
    reparsed.id = id(S2 + 5);
    reparsed.balance_kinds[0].kind = BalanceKindV1::Posted;
    world
        .state
        .records_mut()
        .insert(AuthoritativeRecordV1::AddressedParseProduct(reparsed));
    refuses(
        ReconciliationEngine::evaluate(&world.state, &world.balance_request("2026-11-30", &[S2])),
        "evidence",
    );
}

#[test]
fn cur_017_balance_claim_replay_and_applicability() {
    let mut world = World::anchored();
    world.fixture_balance(S2, "S2", POSTED);
    // Replay derives the recorded claim again.
    let k = world.record(&world.balance_request("2026-11-30", &[S2]));
    assert_eq!(k.status, ReconciliationStatus::Proposed);
    let plan = ReconciliationEngine::confirm(&world.state, k.id, k.dependency_digest).unwrap();
    world.commit(&plan);
    assert_eq!(
        lifecycle(&world.state, k.id),
        ReconciliationStatus::ConfirmedForScope
    );
    assert_eq!(
        applicability(&world.state, k.id),
        ClaimApplicabilityV1::Current
    );

    // A line after the boundary leaves the balance unchanged.
    let plan = world.adoption(3500, ACCOUNT_A, -25, "2026-12-02");
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert_eq!(
        applicability(&world.state, k.id),
        ClaimApplicabilityV1::Current
    );
    // A backdated line before it changes the journal balance.
    let plan = world.adoption(3600, ACCOUNT_A, -25, "2026-11-12");
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::ScopeActivity)
    );
}

#[test]
fn cur_017_anchor_invalidates_activity_claim() {
    // October activity recorded before A had an anchor is proposed.
    let mut world = World::base();
    world.fixture_balance(S0, "S0", POSTED);
    world.fixture_balance(S1, "S1", POSTED);
    let october = world.month_request("october", OCTOBER, &[S0, S1]);
    let k = world.record(&october);
    assert_eq!(k.status, ReconciliationStatus::Proposed);

    // Adopting A's opening from S1 puts October before the anchor.
    let plan = world.opening(S1);
    world.commit_as(&plan, DecisionKind::Interpretation);
    assert_eq!(
        applicability(&world.state, k.id),
        invalidated(InvalidationReasonV1::Anchor)
    );
    let mut again = october.clone();
    again.basis = read_basis(&world.state);
    assert_eq!(
        world.evaluate(&again).reasons,
        vec![ClaimReasonV1::UnknownOpening]
    );
}

// Holdings agreement. Security X has a pre-split quantity basis 1 and a
// post-split basis 2.

const SECURITY_X: u32 = 7000;
const PRE_SPLIT: u32 = 1;
const POST_SPLIT: u32 = 2;

fn x(quantity: i128) -> Quantity {
    Quantity::new(quantity, 0, id::<UnitId>(SECURITY_X)).unwrap()
}

/// `quantity` X under corporate-action basis `basis` at the end of `day`.
fn position(quantity: i128, basis: u32, day: &str) -> HoldingPositionV1 {
    HoldingPositionV1 {
        quantity: x(quantity),
        basis,
        boundary: civil(day),
    }
}

#[test]
fn cur_017_4_holdings_value_match_fails() {
    // 100 X at 10 USD and 50 X at 20 USD are both worth 1,000 USD. A
    // position has no price, so the comparison cannot see that.
    assert_eq!(100 * 10, 50 * 20);
    let source = [position(100, PRE_SPLIT, "2026-11-30")];
    let journal = [position(50, PRE_SPLIT, "2026-11-30")];
    assert_eq!(
        compare_holdings(&source, &journal).unwrap(),
        vec![HoldingDifferenceV1::Quantity(QuantityMismatchV1 {
            source: x(100),
            journal: x(50)
        })]
    );

    // Equal quantities under different bases are not comparable.
    let journal = [position(100, POST_SPLIT, "2026-11-30")];
    assert_eq!(
        compare_holdings(&source, &journal).unwrap(),
        vec![HoldingDifferenceV1::IncompatibleBasis(id::<UnitId>(
            SECURITY_X
        ))]
    );
}

#[test]
fn cur_017_holdings_exact_match() {
    let source = [position(100, PRE_SPLIT, "2026-11-30")];
    let journal = [position(100, PRE_SPLIT, "2026-11-30")];
    assert_eq!(compare_holdings(&source, &journal).unwrap(), vec![]);

    let journal = [position(100, PRE_SPLIT, "2026-11-29")];
    assert_eq!(
        compare_holdings(&source, &journal).unwrap(),
        vec![HoldingDifferenceV1::IncompatibleBoundary(id::<UnitId>(
            SECURITY_X
        ))]
    );
}

// Relationship settlement over the CUR-015 transfer: 1,000 USD out of A,
// received as 600 on account 60 and 400 on account 70, and a separate fee.

const TRANSFER: u32 = 3000;

impl World {
    /// The CUR-015 transfer state, with legs `keep` of its four rows.
    fn transfer(keep: &[usize]) -> Self {
        let (state, mut request) = association_fixtures::transfer_request();
        let mut world = Self {
            state,
            lines: BTreeMap::new(),
            evidence: vec![],
            next: 5000,
        };
        let kept = |i: &usize| keep.contains(i);
        request.legs = (0..4)
            .filter(kept)
            .map(|i| request.legs[i].clone())
            .collect();
        request.recognitions = (0..4)
            .filter(kept)
            .map(|i| request.recognitions[i].clone())
            .collect();
        let revision = &mut request.revision;
        revision.captured_allocations = (0..4)
            .filter(kept)
            .map(|i| revision.captured_allocations[i].clone())
            .collect();
        revision.legs = request.legs.iter().map(|l| l.id).collect();
        revision.recognitions = request.recognitions.iter().map(|r| r.id).collect();
        // The fee leaves the residual; the transfer legs make it.
        let residual = [-1000, 600, 400]
            .into_iter()
            .enumerate()
            .filter(|(i, _)| kept(i))
            .map(|(_, v)| v)
            .sum::<i128>();
        revision.residuals = vec![amount(residual)];
        request.events[0].legs = revision.legs.clone();
        world.associate(&request);
        world
    }

    fn associate(&mut self, request: &AssociationRequestV1) {
        let plan = IdentityEngine::associate(&self.state, request).unwrap();
        self.state = admission::admitted(&self.state, &plan);
    }

    /// A relationship claim on the association revision `named`.
    fn relationship_request(&self, named: u32) -> ReconciliationRequestV1 {
        ReconciliationRequestV1 {
            kind: ReconciliationKindV1::Relationship,
            scope: AccountScope {
                accounts: vec![],
                components: vec![],
            },
            cutoffs: DateScope {
                start: None,
                end: None,
                basis: DateBasis::Effective,
            },
            evidence: vec![id(named)],
            exclusions: vec![],
            basis: read_basis(&self.state),
        }
    }

    /// Activity on account `on` over November 2026, with no evidence.
    fn november(&self, on: u32) -> ReconciliationRequestV1 {
        ReconciliationRequestV1 {
            kind: ReconciliationKindV1::Activity,
            scope: AccountScope {
                accounts: vec![account(on)],
                components: vec![],
            },
            cutoffs: DateScope {
                start: Some(civil("2026-11-01")),
                end: Some(civil("2026-11-30")),
                basis: DateBasis::Effective,
            },
            evidence: vec![],
            exclusions: vec![],
            basis: read_basis(&self.state),
        }
    }
}

#[test]
fn cur_017_relationship_settled() {
    let mut world = World::transfer(&[0, 1, 2, 3]);
    let claim = world.record(&world.relationship_request(TRANSFER));
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert_eq!(claim.reasons, vec![]);
    assert_eq!(claim.differences, vec![]);
    assert_eq!(claim.accounting_dependencies, vec![id(TRANSFER)]);
    assert_eq!(
        applicability(&world.state, claim.id),
        ClaimApplicabilityV1::Current
    );

    // A later revision of the association changes the relationship.
    let (_, original) = association_fixtures::transfer_request();
    let revised = association_fixtures::revised_transfer(&original, id(1701));
    world
        .state
        .records_mut()
        .insert(AuthoritativeRecordV1::AssociationRevision(
            revised.revision.clone(),
        ));
    assert_eq!(
        applicability(&world.state, claim.id),
        invalidated(InvalidationReasonV1::Relationship)
    );
}

#[test]
fn cur_017_relationship_residual_is_partial() {
    // Only the 600 receipt is allocated to the transfer.
    let mut world = World::transfer(&[0, 1, 3]);
    let activity = world.record(&world.november(60));
    let claim = world.record(&world.relationship_request(TRANSFER));
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::UnexplainedResidual]);
    assert_eq!(claim.differences, vec![amount(-400)]);
    assert_eq!(claim.accounting_dependencies, vec![id(TRANSFER)]);

    // An activity request on the receiving account is unaffected.
    assert_eq!(
        applicability(&world.state, activity.id),
        ClaimApplicabilityV1::Current
    );
    let again = world.evaluate(&world.november(60));
    assert_eq!(
        (
            again.status,
            again.reasons,
            again.differences,
            again.dependency_digest
        ),
        (
            activity.status,
            activity.reasons.clone(),
            activity.differences.clone(),
            activity.dependency_digest
        )
    );

    // A claim on another relationship does not supersede this one.
    let rows = transfers::cross_account_rows();
    let capture =
        association_fixtures::retained_relationships(&mut world.state, 6000, rows.clone());
    let other = transfers::clearing_family(capture, &rows, 6100, &[(60, 1)]);
    world.associate(&other);
    world.record(&world.relationship_request(6150));
    assert_eq!(
        lifecycle(&world.state, claim.id),
        ReconciliationStatus::PartiallySupported
    );
}
