//! CUR015 association behavior, using synthetic identities and exact public interfaces.
use currents_domain::catalog::CatalogEngine;
use currents_types::{
    accounting::{DateConversionPolicyV1, FrozenEntryV1, FrozenPostingV1},
    associations::{
        AssociationRequestV1, AssociationRevisionV1, CapturedFacetBindingV1, FacetAllocationModeV1,
        FactKeyV1, QuantifiedFacetAllocationV1, RelationshipFacetRoleV1, RelationshipSourceRowV1,
        RelationshipSourceStatusV1,
    },
    commands::AccountingIntent,
    errors::{EngineError, ErrorClass},
    evidence::{ContentReferenceV1, RelationshipKind, SourceAliasV1, SourceIdentityV1},
    ids::{AccountId, CommitSeq, Count, Digest, LegId, RecordId, UnitId},
    ledger::{AccountClass, RecognitionV1},
    policy::PolicyReferenceV1,
    recognition::{AccountOriginV1, CatalogRequestV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    state::DomainState,
    time::{SourceValue, TemporalValue},
};
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
#[path = "support/associations.rs"]
mod association_fixtures;
use association_fixtures::*;

#[test]
fn explicit_clearing_and_prepayment_are_declared_assets_not_external_openings() {
    for role in ["Clearing", "TaxPrepayment"] {
        let state = state();
        let mut wire = serde_json::to_value(catalog()).unwrap();
        wire["origin"] = serde_json::json!({"kind":"Internal","value":{
            "role":role,"created_at":date("2026-11-01")
        }});
        let mut request: CatalogRequestV1 = serde_json::from_value(wire).unwrap();
        let plan = CatalogEngine::set(&state, &request).unwrap();
        let AccountingIntent::MetadataDeclaration(declaration) = plan.accounting else {
            panic!("creation is metadata, not a financial recognition")
        };
        assert_eq!(declaration.accounts.len(), 1);
        assert_eq!(declaration.accounts[0].account_class, AccountClass::Asset);
        assert_eq!(
            declaration.accounts[0].opening_boundary,
            SourceValue::Known(date("2026-11-01"))
        );
        assert!(plan.records.iter().all(|record| !matches!(
            record,
            AuthoritativeRecordV1::Recognition(_) | AuthoritativeRecordV1::AccountingSegment(_)
        )));
        request.catalog.account_class = AccountClass::Expense;
        assert!(CatalogEngine::set(&state, &request).is_err());
        request.catalog.account_class = AccountClass::Asset;
        request.origin = AccountOriginV1::External;
        let external = CatalogEngine::set(&state, &request).unwrap();
        let AccountingIntent::MetadataDeclaration(declaration) = external.accounting else {
            panic!()
        };
        assert_eq!(
            declaration.accounts[0].opening_boundary,
            SourceValue::Unknown
        );
    }
}

#[test]
fn cur_015_4_explicit_owner_expiry_is_nonmonetary_and_absence_is_not_expiry() {
    use currents_domain::recognition::RecognitionEngine;
    use fixture::*;
    let mut state = activity_state();
    let source = evidence(&mut state, 200, 80, None);
    let request = pending(source, 300);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    apply(&mut state, &plan);
    assert_eq!(RecognitionEngine::pending(&state).unwrap().len(), 1);
    state.set_through(CommitSeq(100_000));
    assert_eq!(RecognitionEngine::pending(&state).unwrap().len(), 1);
    let expiry: AuthoritativeRecordV1 = serde_json::from_value(serde_json::json!({
        "kind":"PendingExpiry", "value":{
            "id":id::<RecordId>(400), "pending_adoption":id::<RecordId>(300),
            "interpretation":interpretation(), "governing_policy":request.governing_policy
        }
    }))
    .unwrap();
    let AuthoritativeRecordV1::PendingExpiry(expiry_value) = &expiry else {
        panic!("expiry required")
    };
    let expiration =
        currents_domain::expiry::PendingExpiryEngine::expire(&state, expiry_value).unwrap();
    assert!(matches!(
        expiration.accounting,
        AccountingIntent::NoEffect(_)
    ));
    assert_eq!(expiration.records, vec![expiry.clone()]);
    for case in 0..3 {
        let mut bad = expiry_value.clone();
        match case {
            0 => bad.interpretation.reason.clear(),
            1 => bad.governing_policy.version = 999,
            _ => bad.interpretation.evidence.push(id(999)),
        }
        assert!(currents_domain::expiry::PendingExpiryEngine::expire(&state, &bad).is_err());
    }
    state.records_mut().insert(id(400), expiry.clone());
    assert!(currents_domain::expiry::PendingExpiryEngine::expire(&state, expiry_value).is_err());
    assert!(RecognitionEngine::pending(&state).unwrap().is_empty());
    assert!(
        state.records().contains_key(&id(300)),
        "expiry cannot delete historical adoption"
    );
    assert!(
        !state
            .records()
            .values()
            .any(|r| matches!(r, AuthoritativeRecordV1::Recognition(_)))
    );
    let mut bad = serde_json::to_value(expiry).unwrap();
    bad["value"]["pending_adoption"] = serde_json::to_value(id::<RecordId>(999)).unwrap();
    state
        .records_mut()
        .insert(id(400), serde_json::from_value(bad).unwrap());
    assert!(
        RecognitionEngine::pending(&state).is_err(),
        "projection cannot accept an unrelated expiry"
    );
}

#[test]
fn association_revision_prefixes_are_immutable_and_forks_are_rejected() {
    use currents_domain::associations::IdentityEngine;
    use fixture::*;
    let first = AssociationRevisionV1 {
        id: id(600),
        revision: RevisionV1::first(id(600)),
        kind: RelationshipKind::Transfer,
        legs: vec![id::<LegId>(301)],
        allocations: vec![],
        captured_allocations: vec![],
        recognitions: vec![],
        residuals: vec![],
        superseded_adoptions: vec![],
        survivor: None,
        retired_recognitions: vec![],
        interpretation: interpretation(),
        governing_policy: PolicyReferenceV1 {
            identity: id(110),
            version: 1,
        },
    };
    let original_bytes = serde_json::to_vec(&first).unwrap();
    let mut second = first.clone();
    second.id = id(601);
    second.revision = RevisionV1 {
        identity: first.id,
        version: 2,
        prior: Some(first.id),
    };
    second.legs = vec![id::<LegId>(401)];
    // A first revision is its own identity at version 1, and a later one
    // follows its identity's current revision.
    IdentityEngine::check_revision(&first, None).unwrap();
    IdentityEngine::check_revision(&second, Some(&first)).unwrap();
    assert_eq!(serde_json::to_vec(&first).unwrap(), original_bytes);
    let refused = |revision: &AssociationRevisionV1, field| {
        Err(EngineError {
            class: ErrorClass::AllocationConflict,
            ..EngineError::refused(field).naming(revision.id)
        })
    };
    // A fork follows a revision that is no longer current.
    let mut fork = second.clone();
    fork.id = id(602);
    assert_eq!(
        IdentityEngine::check_revision(&fork, Some(&second)),
        refused(&fork, "revision.revision")
    );
    let mut payroll = second.clone();
    payroll.kind = RelationshipKind::Payroll;
    assert_eq!(
        IdentityEngine::check_revision(&payroll, Some(&first)),
        refused(&payroll, "revision.kind")
    );
    for case in 0..4 {
        let mut bad = second.clone();
        match case {
            0 => bad.revision.prior = Some(bad.id),
            1 => bad.revision.identity = id(999),
            2 => bad.revision.version = 3,
            _ => bad.revision.prior = Some(id(999)),
        }
        assert_eq!(
            IdentityEngine::check_revision(&bad, Some(&first)),
            refused(&bad, "revision.revision"),
            "case {case}"
        );
    }
    // With no current revision, only the identity's own first revision
    // follows.
    let mut elsewhere = first.clone();
    elsewhere.id = id(603);
    for bad in [&elsewhere, &second] {
        assert_eq!(
            IdentityEngine::check_revision(bad, None),
            refused(bad, "revision.revision")
        );
    }
}

#[test]
fn captured_facets_have_exact_typed_identity_and_explicit_revision_order() {
    use currents_domain::associations::IdentityEngine;
    use fixture::*;
    let rows: Vec<RelationshipSourceRowV1> = serde_json::from_slice(include_bytes!(
        "../../../fixtures/journeys/s3/relationship-source.json"
    ))
    .unwrap();
    let mut state = state();
    let capture = retained_relationships(&mut state, 1000, rows.clone());
    let binding = CapturedFacetBindingV1 {
        parse_revision: None,
        capture,
        source_record: "paystub-1".into(),
        source_revision: "original".into(),
        facet: "gross".into(),
    };
    let first = IdentityEngine::captured_facet(&state, &binding, id::<UnitId>(1)).unwrap();
    assert_eq!(
        first.fact_key,
        FactKeyV1 {
            source: SourceIdentityV1 {
                source: "synthetic".into(),
                connection_id: id(900),
                device_id: None,
            },
            source_record: "paystub-1".into(),
            facet: "gross".into(),
        }
    );
    assert_eq!(first.amount, amount(5000));
    assert_eq!(first.role, RelationshipFacetRoleV1::GrossPay);
    let mut missing = binding.clone();
    missing.facet = "guess".into();
    assert!(IdentityEngine::captured_facet(&state, &missing, id::<UnitId>(1)).is_err());
    let mut revised = rows.clone();
    revised[0].source_revision = "revised".into();
    revised[0].prior_revision = Some("original".into());
    revised[0].facets[0].amount = "5200".into();
    let next_capture = retained_relationships(&mut state, 1010, revised);
    let next = CapturedFacetBindingV1 {
        capture: next_capture,
        source_revision: "revised".into(),
        ..binding.clone()
    };
    let current = IdentityEngine::captured_facet(&state, &next, id::<UnitId>(1)).unwrap();
    assert_eq!(current.amount, amount(5200));
    assert_eq!(current.fact_key, first.fact_key);
    assert!(IdentityEngine::captured_facet(&state, &binding, id::<UnitId>(1)).is_err());
    let mut ambiguous = rows;
    ambiguous[0].source_revision = "unordered".into();
    retained_relationships(&mut state, 1020, ambiguous);
    assert!(IdentityEngine::captured_facet(&state, &next, id::<UnitId>(1)).is_err());
    let historic = IdentityEngine::retained_facet(&state, &binding, id::<UnitId>(1)).unwrap();
    assert_eq!(
        historic, first,
        "later evidence cannot rewrite the previously captured basis"
    );
}

/// A captured facet reads only captures whose receipt states the parser
/// version that relationship admission records.
#[test]
fn captured_facets_need_the_admitted_parser_version() {
    use currents_domain::associations::IdentityEngine;
    use fixture::*;
    let rows: Vec<RelationshipSourceRowV1> = serde_json::from_slice(include_bytes!(
        "../../../fixtures/journeys/s3/relationship-source.json"
    ))
    .unwrap();
    let mut state = state();
    retained_relationships(&mut state, 1000, rows.clone());
    let mut revised = rows;
    revised[0].source_revision = "revised".into();
    revised[0].prior_revision = Some("original".into());
    let binding = CapturedFacetBindingV1 {
        parse_revision: None,
        capture: retained_relationships(&mut state, 1010, revised),
        source_record: "paystub-1".into(),
        source_revision: "revised".into(),
        facet: "gross".into(),
    };
    assert!(IdentityEngine::captured_facet(&state, &binding, id::<UnitId>(1)).is_ok());
    let Some(AuthoritativeRecordV1::ImportReceipt(receipt)) =
        state.records_mut().get_mut(&id(1000))
    else {
        panic!("the original capture's receipt")
    };
    receipt.parser_version = "2".into();
    let refused = IdentityEngine::captured_facet(&state, &binding, id::<UnitId>(1)).unwrap_err();
    assert_eq!(refused.class, ErrorClass::AllocationConflict);
    assert!(refused.affected_scope.contains(&id(1000)));
}

/// A transfer recognition with an unknown date policy or bookkeeping date is
/// a wrong request, which the owner corrects.
#[test]
fn transfer_recognition_dates_are_corrected_input() {
    use currents_domain::associations::IdentityEngine;
    let (state, request) = transfer_request();
    let mut unknown_policy = request.clone();
    unknown_policy.recognitions[0].date_policy.identity = id(999);
    let mut unknown_day = request;
    unknown_day.recognitions[0].bookkeeping_date = TemporalValue::Unknown {
        original_text: "someday".into(),
    };
    for wrong in [unknown_policy, unknown_day] {
        let error = IdentityEngine::associate(&state, &wrong).unwrap_err();
        assert_eq!(error.class, ErrorClass::InvalidReference);
    }
}

#[test]
fn cur_015_1_complete_transfer_preserves_dates_and_separate_fee() {
    use currents_domain::associations::IdentityEngine;
    let (state, request) = transfer_request();
    let plan = IdentityEngine::associate(&state, &request).unwrap();
    let AccountingIntent::Recognitions(entries) = plan.accounting else {
        panic!("initial atomic entries required")
    };
    assert_eq!(entries.len(), 4);
    assert_eq!(
        entries[0].postings[0].effective,
        fixture::date("2026-11-01")
    );
    assert_eq!(
        entries[1].postings[0].effective,
        fixture::date("2026-11-03")
    );
    assert_eq!(
        entries[2].postings[0].effective,
        fixture::date("2026-11-05")
    );
    for case in 0..4 {
        let mut bad = request.clone();
        match case {
            0 => bad.recognitions[0].postings[1].account_id = fixture::id::<AccountId>(30),
            1 => bad
                .revision
                .captured_allocations
                .push(bad.revision.captured_allocations[0].clone()),
            2 => bad.legs[1].effective = fixture::date("2026-11-01"),
            _ => bad.revision.residuals = vec![fixture::amount(1)],
        }
        assert!(
            IdentityEngine::associate(&state, &bad).is_err(),
            "case {case}"
        );
    }
}

#[test]
fn transfer_source_arrival_permutations_have_identical_financial_plan() {
    use currents_domain::associations::IdentityEngine;
    let (state, request) = transfer_request();
    let expected = IdentityEngine::associate(&state, &request).unwrap();
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut alternative = state.clone();
        let Some(AuthoritativeRecordV1::RelationshipCapture(capture)) =
            alternative.records_mut().get_mut(&fixture::id(1501))
        else {
            panic!()
        };
        let original = capture.rows.clone();
        capture.rows = order
            .into_iter()
            .map(|n| original[n].clone())
            .chain(std::iter::once(original[3].clone()))
            .collect();
        assert_eq!(
            IdentityEngine::associate(&alternative, &request).unwrap(),
            expected
        );
    }
}

#[test]
fn cur_015_2_payroll_requires_distinct_facets_and_explicit_withholding_choice() {
    use currents_domain::associations::IdentityEngine;
    let (state, request) = payroll_request();
    let plan = IdentityEngine::associate(&state, &request).unwrap();
    let AccountingIntent::Recognitions(entries) = plan.accounting else {
        panic!()
    };
    assert_eq!(entries.len(), 5);
    assert_eq!(
        entries
            .iter()
            .map(|r| r.postings[0].amount.coefficient())
            .collect::<Vec<_>>(),
        vec![-5000, 1000, 500, 200, 3300]
    );
    let mut prepayment = request.clone();
    prepayment.legs[1].account_id = fixture::id::<AccountId>(120);
    prepayment.recognitions[1].postings[0].account_id = prepayment.legs[1].account_id;
    assert!(IdentityEngine::associate(&state, &prepayment).is_ok());
    let mut unresolved = request.clone();
    unresolved.legs[1].account_id = fixture::id::<AccountId>(40);
    unresolved.recognitions[1].postings[0].account_id = unresolved.legs[1].account_id;
    assert!(IdentityEngine::associate(&state, &unresolved).is_err());
    let mut net = request.clone();
    net.legs = vec![request.legs[4].clone()];
    net.recognitions = vec![request.recognitions[4].clone()];
    net.revision.legs = vec![net.legs[0].id];
    net.revision.recognitions = vec![net.recognitions[0].id];
    net.revision.captured_allocations = vec![request.revision.captured_allocations[4].clone()];
    net.revision.residuals = vec![fixture::amount(3300)];
    net.events[0].legs = net.revision.legs.clone();
    assert!(IdentityEngine::associate(&state, &net).is_err());
}

#[test]
fn complete_association_replay_rejects_balanced_wrong_role_atomically() {
    let (state, request) = transfer_request();
    let plan = currents_domain::associations::IdentityEngine::associate(&state, &request).unwrap();
    let candidate = admission::planned(&state, &plan);
    admission::admit(&state, &candidate).unwrap();
    let commit = candidate.commit;
    let mut bad = commit.clone();
    let Some(AuthoritativeRecordV1::Recognition(recognition)) = bad
        .records
        .iter_mut()
        .find(|r| matches!(r, AuthoritativeRecordV1::Recognition(_)))
    else {
        panic!()
    };
    recognition.postings[1].account_id = fixture::id::<AccountId>(30);
    let mut rejected = state.clone();
    assert!(currents_domain::ReplayEngine::apply(&mut rejected, &bad).is_err());
    assert_eq!(rejected.through(), state.through());
    assert_eq!(rejected.records(), state.records());
}

fn retain_association(projection: &mut DomainState, request: &AssociationRequestV1) {
    let plan =
        currents_domain::associations::IdentityEngine::associate(projection, request).unwrap();
    for record in plan.records {
        assert!(
            matches!(
                record,
                AuthoritativeRecordV1::FinancialEvent(_)
                    | AuthoritativeRecordV1::FinancialLeg(_)
                    | AuthoritativeRecordV1::Recognition(_)
                    | AuthoritativeRecordV1::AssociationRevision(_)
            ),
            "unexpected association record"
        );
        projection.records_mut().insert(record.id(), record);
    }
    let index = projection.accounting_mut().unwrap();
    for id in &request.revision.retired_recognitions {
        index.reversed.insert(*id);
    }
    cache_recognitions(projection, &request.recognitions);
}
fn cache_recognitions(projection: &mut DomainState, recognitions: &[RecognitionV1]) {
    let policies: Vec<_> = recognitions
        .iter()
        .map(|r| DateConversionPolicyV1::named(projection.records(), &r.date_policy).cloned())
        .collect();
    let index = projection.accounting_mut().unwrap();
    for (recognition, date_policy) in recognitions.iter().zip(policies) {
        // Domain fixture models a previously verified frozen prefix. Native
        // operation correspondence is separately exercised by storage tests.
        index.lineages.insert(recognition.lineage);
        assert!(
            index.recognitions.record(FrozenEntryV1 {
                recognition_id: recognition.id,
                key: format!("fixture/{}", recognition.id.uuid()),
                booking_date: "2026-11-01".into(),
                value_date: "2026-11-01".into(),
                postings: recognition
                    .postings
                    .iter()
                    .map(|p| FrozenPostingV1 {
                        original: p.clone(),
                        native_coefficient: p.amount.coefficient().to_string(),
                        path: index.accounts[&p.account_id].path.clone(),
                        unit: index.units[&p.amount.unit_id()].clone(),
                    })
                    .collect(),
                date_policy: date_policy.unwrap(),
                generated_document: Digest([0; 32]),
                reverses: None,
            })
        );
    }
}

#[test]
fn cur_015_3_source_revision_replaces_all_old_claims_without_mutating_history() {
    use currents_domain::associations::IdentityEngine;
    let (mut state, original) = transfer_request();
    retain_association(&mut state, &original);
    let old_records = state.records().clone();
    let mut rows: Vec<RelationshipSourceRowV1> = serde_json::from_slice(include_bytes!(
        "../../../fixtures/journeys/s2/relationship-source.json"
    ))
    .unwrap();
    for (i, row) in rows.iter_mut().enumerate() {
        row.source_revision = "revised".into();
        row.prior_revision = Some("original".into());
        row.facets[0].amount = ["-1100", "700", "400", "-10"][i].into();
    }
    let capture = retained_relationships(&mut state, 1700, rows);
    let next = revised_transfer(&original, capture);
    let plan = IdentityEngine::associate(&state, &next).unwrap();
    let AccountingIntent::Corrections(corrections) = plan.accounting else {
        panic!("remap must reverse old native authority atomically")
    };
    assert_eq!(
        corrections
            .iter()
            .map(|c| c.active_recognition)
            .collect::<Vec<_>>(),
        original.revision.recognitions
    );
    assert_eq!(
        corrections
            .iter()
            .flat_map(|c| c.replacement.clone())
            .collect::<Vec<_>>(),
        next.recognitions
    );
    for (key, record) in old_records {
        assert_eq!(state.records().get(&key), Some(&record));
    }
    let mut accepted = state.clone();
    retain_association(&mut accepted, &next);
    IdentityEngine::audit(&accepted).unwrap();
    accepted
        .accounting_mut()
        .unwrap()
        .reversed
        .remove(&original.recognitions[0].id);
    assert!(
        IdentityEngine::audit(&accepted).is_err(),
        "historical declaration without native retirement cannot be healthy"
    );
    let mut missing = next.clone();
    missing.revision.retired_recognitions.pop();
    assert!(IdentityEngine::associate(&state, &missing).is_err());
    state
        .accounting_mut()
        .unwrap()
        .reversed
        .insert(original.recognitions[0].id);
    assert!(IdentityEngine::associate(&state, &next).is_err());
}

#[test]
fn cur_015_4_source_tombstone_retains_history_and_never_reverses_money() {
    use currents_domain::associations::IdentityEngine;
    let (mut projection, request) = transfer_request();
    retain_association(&mut projection, &request);
    let before = projection.accounting().unwrap().clone();
    let old = projection.records().clone();
    let mut rows: Vec<RelationshipSourceRowV1> = serde_json::from_slice(include_bytes!(
        "../../../fixtures/journeys/s2/relationship-source.json"
    ))
    .unwrap();
    for row in &mut rows {
        row.source_revision = "deleted".into();
        row.prior_revision = Some("original".into());
        row.status = RelationshipSourceStatusV1::Tombstone;
        row.facets.clear();
    }
    retained_relationships(&mut projection, 1800, rows);
    IdentityEngine::audit(&projection).unwrap();
    assert_eq!(
        projection.accounting().unwrap().recognitions,
        before.recognitions
    );
    assert_eq!(projection.accounting().unwrap().reversed, before.reversed);
    for (id, record) in old {
        assert_eq!(projection.records().get(&id), Some(&record));
    }
    for edge in &request.revision.captured_allocations {
        assert!(
            IdentityEngine::captured_facet(&projection, &edge.source, edge.allocated.unit_id())
                .is_err(),
            "deleted source cannot authorize fresh recognition"
        );
        assert!(
            IdentityEngine::retained_facet(&projection, &edge.source, edge.allocated.unit_id())
                .is_ok(),
            "old evidence is not deleted"
        );
    }
}

#[test]
fn explicit_n_way_duplicates_keep_chosen_survivor_and_reverse_every_redundant_original() {
    use currents_domain::{associations::IdentityEngine, recognition::RecognitionEngine};
    let mut projection = monetary_state();
    let mut requests = Vec::new();
    let mut bindings = Vec::new();
    for n in [200, 220, 240] {
        let source = evidence(&mut projection, n, -96, None);
        let request = posted(source.clone(), n + 100, 30);
        let plan = RecognitionEngine::adopt(&projection, &request).unwrap();
        let recognition = only_recognition(&plan);
        apply(&mut projection, &plan);
        cache_recognitions(&mut projection, std::slice::from_ref(recognition));
        requests.push(request);
        bindings.push(source);
    }
    let survivor = requests[1].event.legs[0];
    let revision = AssociationRevisionV1 {
        id: id(9000),
        revision: RevisionV1::first(id(9000)),
        kind: RelationshipKind::Duplicate,
        legs: requests.iter().map(|r| r.event.legs[0]).collect(),
        allocations: bindings
            .into_iter()
            .map(|source| QuantifiedFacetAllocationV1 {
                source,
                leg: survivor,
                allocated: amount(-96),
                mode: FacetAllocationModeV1::Corroborating,
            })
            .collect(),
        captured_allocations: vec![],
        recognitions: vec![requests[1].terms().unwrap().recognition_id],
        residuals: vec![],
        superseded_adoptions: vec![requests[0].adoption_id, requests[2].adoption_id],
        survivor: Some(survivor),
        retired_recognitions: vec![
            requests[0].terms().unwrap().recognition_id,
            requests[2].terms().unwrap().recognition_id,
        ],
        interpretation: interpretation(),
        governing_policy: requests[0].governing_policy.clone(),
    };
    let request = AssociationRequestV1 {
        revision,
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    };
    let plan = IdentityEngine::associate(&projection, &request).unwrap();
    assert_eq!(
        plan.records,
        vec![AuthoritativeRecordV1::AssociationRevision(
            request.revision.clone()
        )]
    );
    // Admission audits every old adoption again; none is skipped.
    let candidate = admission::planned(&projection, &plan);
    admission::admit(&projection, &candidate).unwrap();
    let mut corrupt = candidate.commit;
    let AuthoritativeRecordV1::AssociationRevision(r) = &mut corrupt.records[0] else {
        panic!()
    };
    r.retired_recognitions.pop();
    let mut untouched = projection.clone();
    assert!(currents_domain::ReplayEngine::apply(&mut untouched, &corrupt).is_err());
    assert_eq!(untouched.records(), projection.records());
    let AccountingIntent::Corrections(corrections) = plan.accounting else {
        panic!()
    };
    assert_eq!(corrections.len(), 2);
    assert!(corrections.iter().all(|c| c.replacement.is_empty()));
    assert!(
        corrections
            .iter()
            .all(|c| c.active_recognition != request.revision.recognitions[0])
    );
    let mut implicit = request.clone();
    implicit.revision.survivor = None;
    assert!(IdentityEngine::associate(&projection, &implicit).is_err());
    let mut partial = request.clone();
    partial.revision.retired_recognitions.pop();
    assert!(IdentityEngine::associate(&projection, &partial).is_err());
    let mut self_reversal = request;
    self_reversal.revision.retired_recognitions[0] = self_reversal.revision.recognitions[0];
    assert!(IdentityEngine::associate(&projection, &self_reversal).is_err());
}

#[test]
fn cur_015_4_reconnect_is_an_explicit_stable_account_alias_not_new_money() {
    let mut projection = activity_state();
    let mut revision = catalog();
    revision.revision_id = id(8000);
    revision.prior_revision = Some(id(12));
    let alias = SourceAliasV1 {
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: id(8001),
            device_id: None,
        },
        original_id: "old-provider-account".into(),
    };
    revision.catalog.aliases = vec![alias.clone()];
    let first = CatalogEngine::set(&projection, &revision).unwrap();
    assert!(matches!(first.accounting, AccountingIntent::NoEffect(_)));
    apply(&mut projection, &first);
    let before = projection.records().clone();
    let reconnected = SourceAliasV1 {
        source: SourceIdentityV1 {
            connection_id: id(8002),
            ..alias.source.clone()
        },
        original_id: "new-provider-account".into(),
    };
    assert!(
        !CatalogEngine::current(&projection, id(11))
            .unwrap()
            .catalog
            .aliases
            .contains(&reconnected)
    );
    revision.prior_revision = Some(revision.revision_id);
    revision.revision_id = id(8003);
    revision.catalog.aliases.push(reconnected.clone());
    let plan = CatalogEngine::set(&projection, &revision).unwrap();
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    apply(&mut projection, &plan);
    let current = CatalogEngine::current(&projection, id(11)).unwrap();
    assert_eq!(current.account_id, id::<AccountId>(10));
    assert_eq!(current.catalog.aliases, vec![alias, reconnected]);
    for (key, record) in before {
        assert_eq!(projection.records().get(&key), Some(&record));
    }
    assert!(!plan.records.iter().any(|r| matches!(
        r,
        AuthoritativeRecordV1::Recognition(_) | AuthoritativeRecordV1::AccountComponent(_)
    )));
    let mut inferred = revision;
    inferred.prior_revision = None;
    inferred.revision_id = id(8004);
    assert!(CatalogEngine::set(&projection, &inferred).is_err());
}

#[test]
fn cur_015_opening_boundary_initial_and_remap() {
    let mut failures = vec![];
    use currents_domain::{associations::IdentityEngine, recognition::RecognitionEngine};
    for remap in [false, true] {
        for day in ["2026-10-31", "2026-11-01", "2026-11-03"] {
            let (mut state, mut original) = transfer_request();
            let opening = supported_opening(&mut state);
            let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
            apply(&mut state, &plan);
            association_date(&mut original, "2026-11-03");
            retained_relationships(&mut state, 1500, boundary_rows("2026-11-03", false));
            let request = if remap {
                retain_association(&mut state, &original);
                let capture = retained_relationships(&mut state, 1700, boundary_rows(day, true));
                let mut next = revised_transfer(&original, capture);
                association_date(&mut next, day);
                next
            } else {
                retained_relationships(&mut state, 1500, boundary_rows(day, false));
                association_date(&mut original, day);
                original
            };
            let before = state.records().clone();
            let result = IdentityEngine::associate(&state, &request);
            if result.is_ok() != (day == "2026-11-03") {
                failures.push(format!("remap={remap}, day={day}: {result:?}"));
            }
            assert_eq!(state.records(), &before);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn cur_015_remap_preserves_existing_recognition_lineage() {
    use currents_domain::{associations::IdentityEngine, recognition::RecognitionEngine};
    let (mut state, mut original) = transfer_request();
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    apply(&mut state, &plan);
    let existing_lineage = state
        .records()
        .values()
        .find_map(|record| match record {
            AuthoritativeRecordV1::Recognition(value) => Some(value.lineage),
            _ => None,
        })
        .unwrap();
    association_date(&mut original, "2026-11-03");
    retained_relationships(&mut state, 1500, boundary_rows("2026-11-03", false));
    retain_association(&mut state, &original);
    let capture = retained_relationships(&mut state, 1700, boundary_rows("2026-11-03", true));
    let mut next = revised_transfer(&original, capture);
    association_date(&mut next, "2026-11-03");
    assert!(IdentityEngine::associate(&state, &next).is_ok());
    next.recognitions[0].lineage = existing_lineage;
    assert!(
        IdentityEngine::associate(&state, &next).is_err(),
        "remap must not reuse a retained C08 recognition lineage"
    );
}

#[test]
fn cur_015_3_explicit_parser_correction_orders_without_recapture_capacity() {
    use currents_domain::associations::IdentityEngine;
    let rows: Vec<RelationshipSourceRowV1> = serde_json::from_slice(include_bytes!(
        "../../../fixtures/journeys/s3/relationship-source.json"
    ))
    .unwrap();
    let mut state = state();
    let capture = retained_relationships(&mut state, 18000, rows.clone());
    let baseline = CapturedFacetBindingV1 {
        capture,
        source_record: "paystub-1".into(),
        source_revision: "original".into(),
        facet: "gross".into(),
        parse_revision: None,
    };
    let first = IdentityEngine::captured_facet(&state, &baseline, id::<UnitId>(1)).unwrap();
    let mut row = rows[0].clone();
    row.facets[0].amount = "5200".into();
    let profile = serde_json::json!({"source_record":"paystub-1",
        "source_revision":"original", "corrections":[{"facet":"gross","expected_amount":"5000","amount":"5200"}]});
    let content = ContentReferenceV1 {
        digest: Digest([2; 32]),
        byte_count: Count(100),
        media_type: "application/vnd.currents.synthetic-amount-correction.v1+json".into(),
    };
    let Some(AuthoritativeRecordV1::ImportReceipt(mut receipt)) =
        state.records().get(&id(18000)).cloned()
    else {
        panic!()
    };
    receipt.id = id(18002);
    receipt.parser_version = "amount-correction/1".into();
    receipt.contents = vec![content.clone()];
    state.records_mut().insert(
        receipt.id.into(),
        AuthoritativeRecordV1::ImportReceipt(receipt),
    );
    let wire = serde_json::json!({"kind":"RelationshipParseRevision","value":{
        "id":id::<RecordId>(18003),"receipt_id":id::<RecordId>(18002),"capture":capture,
        "prior_parse":null,"profile":content,"correction":profile,"row":row}});
    let parsed = serde_json::from_value::<AuthoritativeRecordV1>(wire);
    assert!(
        parsed.is_ok(),
        "explicit retained correction must be supported: {parsed:?}"
    );
    state.records_mut().insert(id(18003), parsed.unwrap());
    let corrected = CapturedFacetBindingV1 {
        parse_revision: Some(id(18003)),
        ..baseline.clone()
    };
    let result = IdentityEngine::captured_facet(&state, &corrected, id::<UnitId>(1)).unwrap();
    assert_eq!(result.amount, amount(5200));
    assert_eq!(result.fact_key, first.fact_key);
    assert!(IdentityEngine::captured_facet(&state, &baseline, id::<UnitId>(1)).is_err());
    assert_eq!(
        IdentityEngine::retained_facet(&state, &baseline, id::<UnitId>(1)).unwrap(),
        first
    );
    let recapture = retained_relationships(&mut state, 18010, rows);
    let replayed = CapturedFacetBindingV1 {
        capture: recapture,
        ..baseline
    };
    assert!(
        IdentityEngine::captured_facet(&state, &replayed, id::<UnitId>(1)).is_err(),
        "recapture cannot bypass parse ordering"
    );
    let Some(AuthoritativeRecordV1::RelationshipParseRevision(mut next)) =
        state.records().get(&id(18003)).cloned()
    else {
        panic!()
    };
    let Some(AuthoritativeRecordV1::ImportReceipt(mut next_receipt)) =
        state.records().get(&id(18002)).cloned()
    else {
        panic!()
    };
    next.id = id(18021);
    next.receipt_id = id(18020);
    next.prior_parse = Some(id(18003));
    next.correction.corrections[0].expected_amount = "5200".into();
    next.correction.corrections[0].amount = "5300".into();
    next.row.facets[0].amount = "5300".into();
    next_receipt.id = next.receipt_id;
    state.records_mut().insert(
        next_receipt.id.into(),
        AuthoritativeRecordV1::ImportReceipt(next_receipt.clone()),
    );
    state.records_mut().insert(
        next.id.into(),
        AuthoritativeRecordV1::RelationshipParseRevision(next.clone()),
    );
    let latest = CapturedFacetBindingV1 {
        parse_revision: Some(next.id),
        ..corrected.clone()
    };
    assert_eq!(
        IdentityEngine::captured_facet(&state, &latest, id::<UnitId>(1))
            .unwrap()
            .amount,
        amount(5300)
    );
    assert!(IdentityEngine::captured_facet(&state, &corrected, id::<UnitId>(1)).is_err());
    assert_eq!(
        IdentityEngine::retained_facet(&state, &corrected, id::<UnitId>(1))
            .unwrap()
            .amount,
        amount(5200)
    );
    // A second branch from the same predecessor remains retained but cannot be
    // resolved by arrival order, even if its numerical output is identical.
    next.id = id(18031);
    next.receipt_id = id(18030);
    next_receipt.id = next.receipt_id;
    state.records_mut().insert(
        next_receipt.id.into(),
        AuthoritativeRecordV1::ImportReceipt(next_receipt),
    );
    state.records_mut().insert(
        next.id.into(),
        AuthoritativeRecordV1::RelationshipParseRevision(next),
    );
    assert!(IdentityEngine::captured_facet(&state, &latest, id::<UnitId>(1)).is_err());
    assert_eq!(
        IdentityEngine::retained_facet(&state, &corrected, id::<UnitId>(1))
            .unwrap()
            .amount,
        amount(5200)
    );
}
