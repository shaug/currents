//! Replay with an audit trail accepts and refuses exactly what replay with
//! full audits does. Each commit here is admitted both ways by
//! `admission::admit`, which panics when the two disagree. The refused cases
//! are the ones the trail must not clear on its own: a new record that an
//! earlier adoption's audit reads, and an adoption or expiry that reuses owned
//! evidence or an already consumed pending adoption. Each admitted case after
//! an adoption that `admission::clears` names is one the trail clears, and
//! `admit` then also shows that the trail audits no earlier adoption again.
//! Planning and queries read pending adoptions from a trail the same way.
use currents_domain::{
    associations::IdentityEngine, audit_trail::AuditTrail, catalog::CatalogEngine,
    dataset::DatasetEngine, expiry::PendingExpiryEngine, investments::InvestmentEngine,
    manual::ManualEngine, policy::PolicyEngine, position::PositionEngine,
    recognition::RecognitionEngine,
};
use currents_types::{
    accounting::NativeAccountMappingV1,
    associations::{
        RELATIONSHIP_CORRECTION_MEDIA, RELATIONSHIP_CORRECTION_PARSER, RelationshipSourceRowV1,
    },
    errors::ErrorClass,
    evidence::{ContentReferenceV1, ObservationKind},
    ids::{AccountId, CommitSeq, Count, DatasetId, Digest, Fraction, RecordId},
    ledger::{AccountClass, DecisionKind, Lifecycle, UnitDefinition, UnitKind},
    manual::ManualPositionV1,
    planning::ForecastCalendarDataV1,
    policy::{DefineDatasetV1, OwnershipV1, PolicyChangeV1, PolicyReferenceV1, SetDatasetPolicyV1},
    queries::AccountScope,
    recognition::{
        AccountOriginV1, ActivityAdoptionV1, ActivityRequestV1, ControlRoleV1, PendingExpiryV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan},
    state::DomainState,
    time::{ReadBasis, SourceValue},
};
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::refusal::refuses;
use admission::{Candidate, admit, admitted, clears, planned, rejected, unposted};
#[path = "support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
#[path = "support/corrections.rs"]
#[allow(dead_code)]
mod corrections;
#[path = "support/investments.rs"]
#[allow(dead_code)]
mod investments;
use association_fixtures::{retained_relationships, transfer_request};

/// The expense account the fixture's purchases debit.
const EXPENSE: u32 = 30;

/// A replayed state holding one purchase adopted from observation 8000.
fn adopted() -> (DomainState, ActivityRequestV1) {
    let mut state = monetary_state();
    // Native paths the frozen batches can post to.
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let binding = evidence(&mut state, 8000, 9600, None);
    let request = posted(binding, 8050, EXPENSE);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    (admitted(&state, &plan), request)
}

/// Admit `c` after `state`, which holds an adoption, as a commit the trail
/// clears.
fn cleared(state: &DomainState, c: &Candidate) -> DomainState {
    assert!(
        clears(state, c),
        "the trail does not clear {:?}",
        c.commit.records
    );
    admit(state, c).unwrap()
}

/// A replayed state holding the purchase and the pending adoption 8150 of
/// observation 8100.
fn authorized() -> DomainState {
    let (mut state, _) = adopted();
    let binding = evidence(&mut state, 8100, 4000, None);
    let plan = RecognitionEngine::adopt(&state, &pending(binding, 8150)).unwrap();
    admitted(&state, &plan)
}

/// The posted adoption 8250 of a revision of observation 8100, which
/// consumes the pending adoption 8150 and shares its fact.
fn settling(state: &mut DomainState) -> ActivityRequestV1 {
    let revision = evidence(state, 8200, 4200, Some(id(8100)));
    let mut request = posted(revision, 8250, EXPENSE);
    request.movement_mut().prior_pending = Some(id(8150));
    request
}

/// The owner's expiry 8400 of the pending adoption 8150.
fn expiry() -> PendingExpiryV1 {
    let mut interpretation = interpretation();
    interpretation.evidence = vec![id(8100)];
    PendingExpiryV1 {
        id: id(8400),
        pending_adoption: id(8150),
        interpretation,
        governing_policy: PolicyReferenceV1 {
            identity: id(104),
            version: 1,
        },
    }
}

#[test]
fn a_second_adoption_is_admitted_both_ways() {
    let (mut state, _) = adopted();
    let binding = evidence(&mut state, 8100, 4000, None);
    let request = posted(binding, 8150, EXPENSE);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let next = cleared(&state, &planned(&state, &plan));
    assert!(next.records().contains_key(&id(8150)));
}

#[test]
fn imported_evidence_is_adopted_in_the_next_commit_both_ways() {
    let (state, _) = adopted();
    // Observation 8100 and its parse product arrive in their own commit.
    let mut scratch = state.clone();
    let binding = evidence(&mut scratch, 8100, 4000, None);
    let imported = [id::<RecordId>(8100), id(8101)].map(|n| scratch.records()[&n].clone());
    let state = admit(&state, &unposted(&state, imported.to_vec())).unwrap();
    let request = posted(binding, 8150, EXPENSE);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert!(next.records().contains_key(&id(8150)));
}

#[test]
fn an_adoption_of_owned_evidence_is_refused_both_ways() {
    let (state, first) = adopted();
    let request = posted(first.legs[0].sources[0].clone(), 8150, EXPENSE);
    // The planner refuses it, so plan it where the purchase is not adopted.
    let mut forged = state.clone();
    forged.records_mut().retain(|_, record| {
        !matches!(
            record,
            AuthoritativeRecordV1::ActivityAdoption(_) | AuthoritativeRecordV1::Recognition(_)
        )
    });
    let plan = RecognitionEngine::adopt(&forged, &request).unwrap();
    rejected(&state, &planned(&state, &plan), "legs.sources.facet");
}

#[test]
fn a_recognition_in_an_adopted_lineage_is_refused_both_ways() {
    let (state, first) = adopted();
    let mut recognition = recognized(&first);
    recognition.id = id(8300);
    recognition.leg_ids = vec![];
    recognition.evidence_allocations = vec![];
    for (n, posting) in recognition.postings.iter_mut().enumerate() {
        posting.id = id(8301 + u32::try_from(n).unwrap());
    }
    // It posts natively and binds no evidence, so only the audit can refuse it.
    let plan = DecisionPlan {
        records: vec![AuthoritativeRecordV1::Recognition(recognition.clone())],
        invalidations: vec![],
        accounting: AccountingIntent::Recognitions(vec![recognition]),
    };
    // Freezing refuses a lineage the index holds, so freeze where it is unknown.
    let mut forged = state.clone();
    forged.accounting_mut().unwrap().lineages.clear();
    let error = admit(&state, &planned(&forged, &plan)).unwrap_err();
    assert_eq!(error.class, ErrorClass::DuplicateRecognition);
}

#[test]
fn a_reparse_of_adopted_evidence_is_audited_in_full_both_ways() {
    let (state, _) = adopted();
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records().get(&id(8001))
    else {
        panic!("the purchase's parse product")
    };
    // The same facet again: every adoption still audits.
    let mut same = product.clone();
    same.id = id(8002);
    let next = admit(
        &state,
        &unposted(
            &state,
            vec![AuthoritativeRecordV1::AddressedParseProduct(same)],
        ),
    )
    .unwrap();
    assert!(next.records().contains_key(&id(8002)));
    // A new facet key for the adopted fact: the purchase's audit fails.
    let mut other = product.clone();
    other.id = id(8003);
    other.product.facets[0].lineage_key = id(901);
    rejected(
        &state,
        &unposted(
            &state,
            vec![AuthoritativeRecordV1::AddressedParseProduct(other)],
        ),
        "facet",
    );
}

#[test]
fn a_pending_adoption_is_cleared_by_the_trail() {
    let (mut state, _) = adopted();
    let binding = evidence(&mut state, 8100, 4000, None);
    let plan = RecognitionEngine::adopt(&state, &pending(binding, 8150)).unwrap();
    let next = cleared(&state, &planned(&state, &plan));
    assert_eq!(RecognitionEngine::pending(&next).unwrap().len(), 1);
}

#[test]
fn a_posted_adoption_that_consumes_a_pending_one_is_cleared_by_the_trail() {
    let mut state = authorized();
    let request = settling(&mut state);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let next = cleared(&state, &planned(&state, &plan));
    assert!(RecognitionEngine::pending(&next).unwrap().is_empty());
}

#[test]
fn a_second_posted_adoption_of_one_pending_adoption_is_refused_both_ways() {
    let mut prior = authorized();
    let first = settling(&mut prior);
    // Evidence of its own, so only the consumed pending adoption refuses it.
    let binding = evidence(&mut prior, 8300, 500, None);
    let state = admitted(&prior, &RecognitionEngine::adopt(&prior, &first).unwrap());
    let mut second = posted(binding, 8350, EXPENSE);
    second.movement_mut().prior_pending = Some(id(8150));
    // The planner refuses it, so plan it before the first one consumed 8150.
    let plan = RecognitionEngine::adopt(&prior, &second).unwrap();
    let error = admit(&state, &planned(&state, &plan)).unwrap_err();
    assert_eq!(error.class, ErrorClass::DuplicateRecognition);
}

#[test]
fn a_posted_adoption_on_other_accounts_than_its_pending_one_is_refused_both_ways() {
    let mut state = authorized();
    // A second external account, 60.
    let mut account = catalog();
    account.revision_id = id(62);
    account.catalog.component_id = id(61);
    account.catalog.account_id = id::<AccountId>(60);
    account.ownership.account_id = account.catalog.account_id;
    let plan = CatalogEngine::set(&state, &account).unwrap();
    apply(&mut state, &plan);
    state.accounting_mut().unwrap().accounts.insert(
        id(60),
        NativeAccountMappingV1 {
            account_id: id(60),
            unit_id: id(1),
            account_class: AccountClass::Asset,
            path: format!("Currents:A{}", id::<AccountId>(60).uuid().simple()),
        },
    );
    let mut request = settling(&mut state);
    request.legs[0].leg.account_id = id(60);
    request.terms_mut().postings[0].account_id = id(60);
    // The planner refuses it, so plan it where the pending leg is on 60 too.
    let mut forged = state.clone();
    let Some(AuthoritativeRecordV1::FinancialLeg(leg)) = forged.records_mut().get_mut(&id(8151))
    else {
        panic!("the pending adoption's leg")
    };
    leg.account_id = id(60);
    let plan = RecognitionEngine::adopt(&forged, &request).unwrap();
    rejected(&state, &planned(&state, &plan), "legs");
}

#[test]
fn an_opening_is_cleared_by_the_trail() {
    let mut state = monetary_state();
    // A pending adoption on the opening's account, so the trail has an
    // earlier adoption to skip.
    let binding = evidence(&mut state, 8100, 4000, None);
    let plan = RecognitionEngine::adopt(&state, &pending(binding, 8150)).unwrap();
    let mut state = admitted(&state, &plan);
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    let next = cleared(&state, &planned(&state, &plan));
    assert!(next.records().contains_key(&id(707)));
}

#[test]
fn a_pending_adoption_of_an_opening_s_included_fact_is_refused_both_ways() {
    let mut prior = monetary_state();
    let opening = supported_opening(&mut prior);
    let included = opening.opening().unwrap().included_activity[0].clone();
    let state = admitted(&prior, &RecognitionEngine::adopt(&prior, &opening).unwrap());
    // The planner refuses it, so plan it before the opening.
    let plan = RecognitionEngine::adopt(&prior, &pending(included, 8550)).unwrap();
    let error = admit(&state, &planned(&state, &plan)).unwrap_err();
    assert_eq!(error.class, ErrorClass::DuplicateRecognition);
}

#[test]
fn an_opening_that_includes_an_adopted_fact_is_refused_both_ways() {
    let mut prior = monetary_state();
    let opening = supported_opening(&mut prior);
    let included = opening.opening().unwrap().included_activity[0].clone();
    let state = admitted(
        &prior,
        &RecognitionEngine::adopt(&prior, &pending(included, 8550)).unwrap(),
    );
    // The planner refuses it, so plan it before the pending adoption.
    let plan = RecognitionEngine::adopt(&prior, &opening).unwrap();
    let error = admit(&state, &planned(&state, &plan)).unwrap_err();
    assert_eq!(error.class, ErrorClass::DuplicateRecognition);
}

#[test]
fn a_pending_expiry_is_cleared_by_the_trail() {
    let state = authorized();
    let plan = PendingExpiryEngine::expire(&state, &expiry()).unwrap();
    let next = cleared(&state, &planned(&state, &plan));
    assert!(RecognitionEngine::pending(&next).unwrap().is_empty());
}

#[test]
fn a_posted_adoption_of_an_expired_pending_adoption_is_refused_both_ways() {
    let mut prior = authorized();
    let request = settling(&mut prior);
    let state = admitted(
        &prior,
        &PendingExpiryEngine::expire(&prior, &expiry()).unwrap(),
    );
    // The planner refuses it, so plan it before the expiry.
    let plan = RecognitionEngine::adopt(&prior, &request).unwrap();
    let error = admit(&state, &planned(&state, &plan)).unwrap_err();
    assert_eq!(error.class, ErrorClass::DuplicateRecognition);
}

#[test]
fn an_expiry_and_a_posted_adoption_of_one_pending_adoption_in_one_commit_are_refused_both_ways() {
    let mut state = authorized();
    let request = settling(&mut state);
    // Each plan passes against the prior prefix, but together they consume
    // the pending adoption twice.
    let expired = PendingExpiryEngine::expire(&state, &expiry()).unwrap();
    let settled = RecognitionEngine::adopt(&state, &request).unwrap();
    let both = DecisionPlan {
        records: [expired.records, settled.records].concat(),
        invalidations: [expired.invalidations, settled.invalidations].concat(),
        accounting: settled.accounting,
    };
    let error = admit(&state, &planned(&state, &both)).unwrap_err();
    assert_eq!(error.class, ErrorClass::DuplicateRecognition);
}

#[test]
fn a_catalog_revision_that_renames_and_closes_an_adopted_account_is_cleared_by_the_trail() {
    let (state, _) = adopted();
    let mut revision = catalog();
    revision.revision_id = id(8500);
    revision.prior_revision = Some(id(12));
    revision.catalog.display_name = "Closed checking".into();
    revision.catalog.lifecycle = Lifecycle::Closed;
    let plan = CatalogEngine::set(&state, &revision).unwrap();
    cleared(&state, &planned(&state, &plan));
}

/// A basis at `state`'s commit whose requested date is `day`.
fn read_basis(state: &DomainState, day: &str) -> ReadBasis {
    serde_json::from_value(serde_json::json!({
        "dataset_id": id::<DatasetId>(100),
        "through_commit": state.through(),
        "effective_scope": {"start": null, "end": day, "basis": "Effective"},
        "evaluation_instant": format!("{day}T12:00:00Z"),
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

/// The first revision of policy 104 from 2026-01-01, which sets the
/// ownership perimeter to `ownership`.
fn perimeter(state: &DomainState, ownership: Vec<OwnershipV1>) -> SetDatasetPolicyV1 {
    SetDatasetPolicyV1 {
        policy_id: id(104),
        prior_version: None,
        effective_scope: serde_json::from_value(
            serde_json::json!({"start": "2026-01-01", "end": null, "basis": "Effective"}),
        )
        .unwrap(),
        ownership_perimeter: Some(PolicyChangeV1 {
            value: SourceValue::Known(ownership),
            basis: read_basis(state, "2026-11-28"),
        }),
        source_priority: None,
        freshness_thresholds: None,
        reporting_currency: None,
    }
}

#[test]
fn a_policy_revision_is_cleared_by_the_trail() {
    let (state, _) = adopted();
    let plan = PolicyEngine::set(&state, &perimeter(&state, vec![catalog().ownership])).unwrap();
    cleared(&state, &planned(&state, &plan));
}

#[test]
fn a_manual_observation_is_cleared_by_the_trail() {
    let (state, _) = adopted();
    let observation = ManualPositionV1 {
        id: id(8500),
        prior_observation: None,
        component: id(11),
        amount: amount(250_000),
        as_of: date("2026-11-15"),
        method: "Owner estimate".into(),
        evidence: vec![],
        ownership_share: SourceValue::Unknown,
    };
    let plan = ManualEngine::observe(&state, &observation).unwrap();
    cleared(&state, &planned(&state, &plan));
}

#[test]
fn a_new_security_its_revision_and_a_position_are_cleared_by_the_trail() {
    use investments::{K, P, Q, SECA, SECA_UNIT, account, control, position, seca, unit_id};
    let (state, _) = adopted();
    let declaration = seca();
    let plan = InvestmentEngine::declare_security(&state, &declaration).unwrap();
    let mut state = cleared(&state, &planned(&state, &plan));
    let mut revision = declaration.security;
    revision.id = id(8500);
    revision.revision = RevisionV1 {
        identity: revision.revision.identity,
        version: 2,
        prior: Some(revision.revision.identity),
    };
    revision.display_symbol = Some("SYNB".into());
    let plan = InvestmentEngine::revise_security(&state, &revision).unwrap();
    state = cleared(&state, &planned(&state, &plan));
    for request in [
        account(Q, unit_id(SECA_UNIT), AccountOriginV1::External),
        account(K, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        state = cleared(&state, &planned(&state, &plan));
    }
    let plan = InvestmentEngine::declare_position(&state, &position(P, SECA, Q, K)).unwrap();
    cleared(&state, &planned(&state, &plan));
}

/// `state` with every adoption's reason cleared, so each adoption fails its
/// audit while the trail of `state` still describes it.
fn unauditable(state: &DomainState) -> DomainState {
    let mut forged = state.clone();
    for record in forged.records_mut().values_mut() {
        if let AuthoritativeRecordV1::ActivityAdoption(adoption) = record {
            adoption.interpretation.reason.clear();
        }
    }
    forged
}

#[test]
fn a_position_query_and_an_expiry_read_pending_adoptions_from_the_trail() {
    let state = authorized();
    let trail = AuditTrail::verified(&state).unwrap();
    let forged = unauditable(&state);
    refuses(RecognitionEngine::pending(&forged), "interpretation");
    let ids =
        |adoptions: Vec<ActivityAdoptionV1>| adoptions.iter().map(|a| a.id).collect::<Vec<_>>();
    assert_eq!(
        ids(RecognitionEngine::pending_traced(&forged, Some(&trail)).unwrap()),
        ids(RecognitionEngine::pending(&state).unwrap())
    );
    let basis = read_basis(&state, "2026-11-15");
    // The pending adoption's leg is on the component's account.
    let scope = AccountScope {
        accounts: vec![],
        components: vec![id(11)],
    };
    let expected = PositionEngine::query(&state, &basis, &scope).unwrap();
    assert_eq!(expected.pending.len(), 1);
    refuses(
        PositionEngine::query(&forged, &basis, &scope),
        "interpretation",
    );
    assert_eq!(
        PositionEngine::query_traced(&forged, &basis, &scope, Some(&trail)).unwrap(),
        expected
    );
    assert_eq!(
        PositionEngine::explain_traced(&forged, &basis, id(11), Some(&trail)).unwrap(),
        PositionEngine::explain(&state, &basis, id(11)).unwrap()
    );
    refuses(
        PendingExpiryEngine::expire(&forged, &expiry()),
        "interpretation",
    );
    assert_eq!(
        PendingExpiryEngine::expire_traced(&forged, &expiry(), &trail).unwrap(),
        PendingExpiryEngine::expire(&state, &expiry()).unwrap()
    );
}

#[test]
fn a_policy_preview_reads_pending_adoptions_from_the_trail() {
    let state = authorized();
    let trail = AuditTrail::verified(&state).unwrap();
    let forged = unauditable(&state);
    let basis = read_basis(&state, "2026-11-15");
    // A perimeter of half of checking leaves every other account outside
    // the household. Each query reads every pending adoption.
    let half = OwnershipV1 {
        account_id: id(10),
        share: Fraction::new(1, 2).unwrap(),
    };
    let plan = PolicyEngine::set(&state, &perimeter(&state, vec![half])).unwrap();
    let [AuthoritativeRecordV1::DatasetPolicyRevision(revision)] = plan.records.as_slice() else {
        panic!("one policy revision")
    };
    let affected = PolicyEngine::affected(&state, &trail, revision, &basis).unwrap();
    assert!(!affected.is_empty());
    assert_eq!(
        PolicyEngine::affected(&forged, &trail, revision, &basis).unwrap(),
        affected
    );
    let scope = AccountScope {
        accounts: vec![],
        components: vec![id(11)],
    };
    refuses(
        PositionEngine::query(&forged, &basis, &scope),
        "interpretation",
    );
}

/// The contract fixture's commitment, as the first revision of commitment
/// `n`.
fn commitment(n: u32) -> AuthoritativeRecordV1 {
    let records: Vec<AuthoritativeRecordV1> =
        serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json")).unwrap();
    let mut c = records
        .into_iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::Commitment(c) => Some(c),
            _ => None,
        })
        .unwrap();
    c.id = id(n);
    c.revision = RevisionV1::first(c.id);
    AuthoritativeRecordV1::Commitment(c)
}

#[test]
fn a_commitment_is_cleared_by_the_trail() {
    let (state, _) = adopted();
    let next = cleared(&state, &unposted(&state, vec![commitment(8500)]));
    assert!(next.records().contains_key(&id(8500)));
}

#[test]
fn a_new_account_is_cleared_by_the_trail() {
    let (state, _) = adopted();
    let mut account = catalog();
    account.revision_id = id(8502);
    account.catalog.component_id = id(8501);
    account.catalog.account_id = id::<AccountId>(8500);
    account.ownership.account_id = account.catalog.account_id;
    let plan = CatalogEngine::set(&state, &account).unwrap();
    let next = cleared(&state, &planned(&state, &plan));
    assert!(next.records().contains_key(&id(8501)));
}

/// The receipt `n` and the relationship capture `n + 1` of a synthetic
/// paystub, as their own commit after `state`.
fn captured(state: &DomainState, n: u32) -> Candidate {
    let rows: Vec<RelationshipSourceRowV1> = serde_json::from_slice(include_bytes!(
        "../../../fixtures/journeys/s3/relationship-source.json"
    ))
    .unwrap();
    let mut scratch = state.clone();
    retained_relationships(&mut scratch, n, rows);
    let records = [id::<RecordId>(n), id(n + 1)].map(|r| scratch.records()[&r].clone());
    unposted(state, records.to_vec())
}

#[test]
fn relationship_evidence_is_cleared_by_the_trail() {
    let (state, _) = adopted();
    let state = cleared(&state, &captured(&state, 8500));
    let Some(AuthoritativeRecordV1::RelationshipCapture(capture)) = state.records().get(&id(8501))
    else {
        panic!("the capture")
    };
    // An owner's correction of the first row's gross amount, under receipt
    // 8502.
    let profile = ContentReferenceV1 {
        digest: Digest([2; 32]),
        byte_count: Count(100),
        media_type: RELATIONSHIP_CORRECTION_MEDIA.into(),
    };
    let Some(AuthoritativeRecordV1::ImportReceipt(mut receipt)) =
        state.records().get(&id(8500)).cloned()
    else {
        panic!("the capture's receipt")
    };
    receipt.id = id(8502);
    receipt.parser_version = RELATIONSHIP_CORRECTION_PARSER.into();
    receipt.contents = vec![profile.clone()];
    let mut row = capture.rows[0].clone();
    let correction = serde_json::json!({
        "source_record": row.source_record,
        "source_revision": row.source_revision,
        "corrections": [{"facet": row.facets[0].lineage, "expected_amount": row.facets[0].amount, "amount": "5200"}]
    });
    row.facets[0].amount = "5200".into();
    let parse: AuthoritativeRecordV1 = serde_json::from_value(serde_json::json!({
        "kind": "RelationshipParseRevision",
        "value": {
            "id": id::<RecordId>(8503),
            "receipt_id": id::<RecordId>(8502),
            "capture": capture.id,
            "prior_parse": null,
            "profile": profile,
            "correction": correction,
            "row": row
        }
    }))
    .unwrap();
    let records = vec![AuthoritativeRecordV1::ImportReceipt(receipt), parse];
    let next = cleared(&state, &unposted(&state, records));
    assert!(next.records().contains_key(&id(8503)));
}

#[test]
fn relationship_evidence_after_an_association_revision_is_audited_in_full_both_ways() {
    let (state, request) = transfer_request();
    let state = admitted(
        &state,
        &IdentityEngine::associate(&state, &request).unwrap(),
    );
    let c = captured(&state, 8500);
    assert!(!clears(&state, &c));
    let next = admit(&state, &c).unwrap();
    assert!(next.records().contains_key(&id(8501)));
}

#[test]
fn a_second_component_on_an_adopted_account_is_refused_both_ways() {
    let (state, _) = adopted();
    let Some(AuthoritativeRecordV1::AccountComponent(mut second)) =
        state.records().get(&id(11)).cloned()
    else {
        panic!("checking's component")
    };
    second.id = id(8500);
    let c = unposted(
        &state,
        vec![AuthoritativeRecordV1::AccountComponent(second)],
    );
    assert!(!clears(&state, &c));
    rejected(&state, &c, "account_id");
}

/// `state` with each record that no commit wrote, such as the fixture's
/// catalogs and observations, written at commit 0, so `DomainState::at`
/// keeps it at every commit.
fn written(mut state: DomainState) -> DomainState {
    let ids: Vec<RecordId> = state.records().keys().copied().collect();
    for id in ids {
        state.first_commits_mut().entry(id).or_insert(CommitSeq(0));
    }
    state
}

/// The purchase, then the pending adoptions 8150 and 8550, the posted
/// adoption that consumes 8150, the expiry of 8550 and the pending adoption
/// 8750, each in its own commit after the fixture's.
fn pending_history() -> DomainState {
    let mut state = authorized();
    let binding = evidence(&mut state, 8500, 700, None);
    let plan = RecognitionEngine::adopt(&state, &pending(binding, 8550)).unwrap();
    state = admitted(&state, &plan);
    let request = settling(&mut state);
    state = admitted(&state, &RecognitionEngine::adopt(&state, &request).unwrap());
    let mut expired = expiry();
    expired.id = id(8600);
    expired.pending_adoption = id(8550);
    expired.interpretation.evidence = vec![id(8500)];
    state = admitted(
        &state,
        &PendingExpiryEngine::expire(&state, &expired).unwrap(),
    );
    let binding = evidence(&mut state, 8700, 900, None);
    let plan = RecognitionEngine::adopt(&state, &pending(binding, 8750)).unwrap();
    written(admitted(&state, &plan))
}

#[test]
fn an_earlier_basis_reads_pending_adoptions_from_the_trail() {
    let state = pending_history();
    let trail = AuditTrail::verified(&state).unwrap();
    let copy = unauditable(&state);
    let scope = AccountScope {
        accounts: vec![],
        components: vec![id(11)],
    };
    let mut held = Vec::new();
    // Each commit from the purchase's to the expiry's.
    let head = state.through().0;
    for b in head - 5..head {
        let expected_state = state.at(CommitSeq(b)).unwrap();
        let earlier = copy.at(CommitSeq(b)).unwrap();
        let basis = read_basis(&earlier, "2026-11-15");
        let at = trail.at(&copy, &earlier).unwrap();
        let expected = PositionEngine::query(&expected_state, &basis, &scope).unwrap();
        refuses(
            PositionEngine::query(&earlier, &basis, &scope),
            "interpretation",
        );
        assert_eq!(
            PositionEngine::query_traced(&earlier, &basis, &scope, Some(&at)).unwrap(),
            expected
        );
        refuses(
            PositionEngine::explain(&earlier, &basis, id(11)),
            "interpretation",
        );
        assert_eq!(
            PositionEngine::explain_traced(&earlier, &basis, id(11), Some(&at)).unwrap(),
            PositionEngine::explain(&expected_state, &basis, id(11)).unwrap()
        );
        held.push(expected.pending.len());
    }
    // 8150 is pending until the posted adoption, and 8550 until its expiry.
    assert_eq!(held, [0, 1, 2, 1, 0]);
}

#[test]
fn a_trail_gives_no_earlier_trail_unless_it_describes_the_head_without_a_correction() {
    let state = pending_history();
    let head = state.through().0;
    let earlier = state.at(CommitSeq(head - 3)).unwrap();
    let trail = AuditTrail::verified(&state).unwrap();
    assert!(trail.at(&state, &earlier).is_some());
    // An earlier commit's trail does not describe the head.
    let stale = AuditTrail::verified(&earlier).unwrap();
    assert!(stale.at(&state, &earlier).is_none());
    // A history whose first adoption is a hold differs from the head's
    // at that commit.
    let mut other = monetary_state();
    let binding = evidence(&mut other, 8100, 4000, None);
    let other = admitted(
        &other,
        &RecognitionEngine::adopt(&other, &pending(binding, 8150)).unwrap(),
    );
    assert_eq!(other.through().0, head - 5);
    assert!(trail.at(&state, &other).is_none());
    assert!(
        trail
            .at(&state, &state.at(other.through()).unwrap())
            .is_some()
    );
    // A correction revision of a deposit moves its credit from unresolved
    // equity to wages.
    let mut deposited = corrections::reinterpretable();
    let source = corrections::dated(
        &mut deposited,
        8000,
        3300,
        "2026-11-02",
        ObservationKind::Movement,
    );
    let mut request = posted(source, 8010, 40);
    corrections::at(&mut request, "2026-11-02");
    request.movement_mut().unresolved_account = Some(id(40));
    let state = admitted(
        &deposited,
        &RecognitionEngine::adopt(&deposited, &request).unwrap(),
    );
    let AuthoritativeRecordV1::Recognition(prior) = &state.records()[&id(8013)] else {
        panic!("the deposit's recognition")
    };
    let mut replacement = prior.clone();
    replacement.id = id(8100);
    replacement.postings[1].account_id = id(corrections::WAGES);
    for (posting, n) in replacement.postings.iter_mut().zip(8101..) {
        posting.id = id(n);
    }
    let correction = currents_types::ledger::CorrectionV1 {
        active_recognition: prior.id,
        replacement: vec![replacement],
        remapping: vec![],
        reason: "Reinterpret the deposit as wages".into(),
    };
    let plan = corrections::reinterpret(&state, 8200, &correction, None).unwrap();
    let corrected = written(admitted(&state, &plan));
    let state = written(state);
    // The commit before the deposit's.
    let basis = CommitSeq(state.through().0 - 1);
    let trail = AuditTrail::verified(&state).unwrap();
    assert!(trail.at(&state, &state.at(basis).unwrap()).is_some());
    let trail = AuditTrail::verified(&corrected).unwrap();
    assert!(
        trail
            .at(&corrected, &corrected.at(basis).unwrap())
            .is_none()
    );
}

/// A dataset's setup in New York, as `DatasetEngine::define` plans it, with
/// `calendar` changing the definition's household calendar.
fn set_up(state: &DomainState, calendar: impl Fn(&mut ForecastCalendarDataV1)) -> Candidate {
    let usd = UnitDefinition {
        id: id(1),
        exponent: 2,
        native_code: "USD".into(),
        kind: UnitKind::Currency,
    };
    let request = DefineDatasetV1 {
        household_timezone: "America/New_York".into(),
        reporting_currency: usd.id,
        unit_catalog: id(101),
        currencies: vec![usd],
        dataset_policy: id(104),
        date_conversion_policy: id(103),
    };
    let mut plan = DatasetEngine::define(state, id(1000), &request).unwrap();
    for record in &mut plan.records {
        if let AuthoritativeRecordV1::Dataset(d) = record {
            calendar(&mut d.household_calendar);
        }
    }
    admission::decided(state, &plan, DecisionKind::Policy)
}

#[test]
fn a_dataset_setup_keeps_its_stored_calendar_both_ways() {
    let state = admission::indexed(DomainState::default());
    // A setup that an earlier bundled timezone database wrote replays.
    admit(
        &state,
        &set_up(&state, |c| c.timezone_data_version = "2019a".into()),
    )
    .unwrap();
    rejected(
        &state,
        &set_up(&state, |c| c.timezone = "Europe/London".into()),
        "household_calendar",
    );
}
