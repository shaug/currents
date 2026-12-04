//! CUR013 public domain behavior. All identities and evidence are synthetic.
use currents_domain::catalog::CatalogEngine;
use currents_types::{
    accounting::{DateConversionV1, FixedOffsetV1, InstantConversionV1},
    amount::Amount,
    errors::{ErrorClass, FieldPath},
    evidence::{EvidenceAllocationV1, SourceAliasV1, SourceIdentityV1},
    ids::{
        AccountId, CommitSeq, ComponentId, DatasetPolicyId, Fraction, RecordId, SegmentId, UnitId,
    },
    ledger::{AccountClass, Lifecycle, NormalSign, PostingV1, RecognitionKind},
    policy::DatePolicyReferenceV1,
    recognition::{
        AccountOriginV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1, OpeningBasisV1,
        SourceFacetBindingV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    results::AccountingIntent,
    state::DomainState,
    time::{SourceValue, TemporalPrecision, TemporalValue},
};
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::refusal::{Refusal, refuses};

#[test]
fn cur_013_catalog_commands() {
    let mut state = state();
    let before = state.clone();
    let mut request = catalog();
    let plan = CatalogEngine::set(&state, &request).unwrap();
    let AccountingIntent::MetadataDeclaration(declaration) = &plan.accounting else {
        panic!("catalog must use declaration-only intent")
    };
    assert_eq!(declaration.accounts.len(), 1);
    let original = declaration.accounts[0].clone();
    assert_eq!(original.opening_boundary, SourceValue::Unknown);
    assert_eq!(original.ownership, request.ownership);
    apply(&mut state, &plan);
    request.prior_revision = Some(request.revision_id);
    request.revision_id = id(13);
    request.catalog.display_name = "Renamed checking".into();
    request.catalog.lifecycle = Lifecycle::Closed;
    let update = CatalogEngine::set(&state, &request).unwrap();
    assert!(matches!(update.accounting, AccountingIntent::NoEffect(_)));
    assert!(
        update
            .records
            .iter()
            .all(|r| !matches!(r, AuthoritativeRecordV1::AccountComponent(_)))
    );
    apply(&mut state, &update);
    assert_eq!(
        state.records().get(&id(11)),
        Some(&AuthoritativeRecordV1::AccountComponent(original))
    );
    assert_eq!(
        CatalogEngine::current(&state, id(11))
            .unwrap()
            .catalog
            .display_name,
        "Renamed checking"
    );
    refuses(CatalogEngine::current(&before, id(11)), "component_id");
    refuses(CatalogEngine::set(&state, &request), "revision_id");
    request.prior_revision = Some(id(13));
    request.revision_id = id(14);
    request.catalog.unit_id = id::<UnitId>(999);
    refuses(
        CatalogEngine::set(&state, &request),
        ErrorClass::IncompleteBasis,
    );
}
#[test]
fn catalog_missing_ownership_and_invalid_control_reject() {
    let mut state = state();
    state.records_mut().remove(&id(100));
    let mut request = catalog();
    assert_eq!(
        CatalogEngine::set(&state, &request).unwrap_err().class,
        ErrorClass::IncompleteBasis
    );
    request.origin = AccountOriginV1::Internal(InternalAccountV1 {
        role: ControlRoleV1::UnresolvedEquity,
        created_at: date("2026-11-01"),
    });
    refuses(
        CatalogEngine::set(&state, &request),
        "catalog.account_class",
    );
    request.catalog.account_class = AccountClass::Equity;
    request.catalog.normal_sign = NormalSign::Credit;
    let plan = CatalogEngine::set(&state, &request).unwrap();
    let AccountingIntent::MetadataDeclaration(d) = plan.accounting else {
        panic!()
    };
    assert_eq!(
        d.accounts[0].opening_boundary,
        SourceValue::Known(date("2026-11-01"))
    );
    assert!(
        plan.records
            .iter()
            .all(|r| !matches!(r, AuthoritativeRecordV1::Recognition(_)))
    );
}
#[test]
fn pending_is_explicit_durable_domain_only_and_never_age_expires() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = activity_state();
    let binding = evidence(&mut state, 200, 80, None);
    let request = pending(binding.clone(), 300);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    assert!(
        plan.records
            .iter()
            .all(|r| !matches!(r, AuthoritativeRecordV1::Recognition(_)))
    );
    apply(&mut state, &plan);
    let exposures = RecognitionEngine::pending(&state).unwrap();
    assert_eq!(exposures.len(), 1);
    assert_eq!(exposures[0].id, id(300));
    assert_eq!(exposures[0].facets[0].source, binding);
    // Projection has no clock/expiry argument; later unrelated commits cannot expire evidence.
    state.set_through(CommitSeq(10_000));
    assert_eq!(RecognitionEngine::pending(&state).unwrap(), exposures);
    refuses(RecognitionEngine::adopt(&state, &request), "adoption_id");
    refuses(
        RecognitionEngine::adopt(&state, &pending(binding, 400)),
        "facets",
    );
}
#[test]
fn pending_requires_exact_adopted_product_policy_and_facet() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = activity_state();
    let binding = evidence(&mut state, 200, 80, None);
    let valid = pending(binding, 300);
    assert!(RecognitionEngine::adopt(&state, &valid).is_ok());
    let mut bad = valid.clone();
    bad.legs[0].sources[0].parse_product = id(200);
    refuses(
        RecognitionEngine::adopt(&state, &bad),
        ErrorClass::IncompleteBasis,
    );
    let mut bad = valid.clone();
    bad.governing_policy.version = 2;
    refuses(
        RecognitionEngine::adopt(&state, &bad),
        ErrorClass::IncompleteBasis,
    );
    let mut bad = valid.clone();
    bad.legs[0].sources[0].facet = id(901);
    refuses(
        RecognitionEngine::adopt(&state, &bad),
        "legs.leg.allocations",
    );
    let mut bad = valid;
    bad.legs[0].leg.movement = amount(96);
    refuses(
        RecognitionEngine::adopt(&state, &bad),
        "legs.sources.amount",
    );
}

#[test]
fn pending_reparse_and_source_revision_cannot_create_another_exposure() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = activity_state();
    let binding = evidence(&mut state, 200, 80, None);
    let first = pending(binding.clone(), 300);
    let plan = RecognitionEngine::adopt(&state, &first).unwrap();
    apply(&mut state, &plan);
    // A new parser product for the exact same observation/facet does not free ownership.
    let AuthoritativeRecordV1::AddressedParseProduct(mut reparse) =
        state.records()[&id(201)].clone()
    else {
        panic!()
    };
    reparse.id = id(205);
    reparse.product.parser_version = "2".into();
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::AddressedParseProduct(reparse));
    let mut next = binding;
    next.parse_product = id(205);
    refuses(
        RecognitionEngine::adopt(&state, &pending(next, 400)),
        "facets",
    );
    // Explicit source revisions retain the original fact lineage even with fresh IDs.
    let revision = evidence(&mut state, 210, 80, Some(id(200)));
    refuses(
        RecognitionEngine::adopt(&state, &pending(revision, 500)),
        "facets",
    );
    assert_eq!(RecognitionEngine::pending(&state).unwrap().len(), 1);
}

#[test]
fn cur_013_1() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let binding = evidence(&mut state, 200, -80, None);
    let request = pending(binding, 300);
    let first = RecognitionEngine::adopt(&state, &request).unwrap();
    apply(&mut state, &first);
    let old = state.records().clone();
    let final_source = evidence(&mut state, 210, -96, Some(id(200)));
    let mut request = posted(final_source.clone(), 400, 30);
    request.movement_mut().prior_pending = Some(id(300));
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let recognition = only_recognition(&plan);
    assert_eq!(recognition.postings.len(), 2);
    assert_eq!(recognition.postings[0].amount, amount(-96));
    apply(&mut state, &plan);
    assert!(RecognitionEngine::pending(&state).unwrap().is_empty());
    for (key, value) in old {
        assert_eq!(state.records().get(&key), Some(&value));
    }
    let later = evidence(&mut state, 220, -96, Some(id(210)));
    let mut duplicate = posted(later, 500, 30);
    duplicate.movement_mut().prior_pending = Some(id(300));
    refuses(
        RecognitionEngine::adopt(&state, &duplicate),
        "legs.sources.facet",
    );
    let another = posted(final_source, 600, 30);
    refuses(
        RecognitionEngine::adopt(&state, &another),
        "legs.sources.facet",
    );
    assert!(RecognitionEngine::pending(&state).unwrap().is_empty());
}

/// A posted adoption consumes only a pending adoption that exists.
#[test]
fn a_posted_adoption_of_a_missing_or_posted_adoption_is_refused() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let binding = evidence(&mut state, 200, -80, None);
    let purchase = RecognitionEngine::adopt(&state, &posted(binding, 300, 30)).unwrap();
    apply(&mut state, &purchase);
    let source = evidence(&mut state, 210, -96, None);
    let mut request = posted(source, 400, 30);
    // No adoption 350 exists.
    request.movement_mut().prior_pending = Some(id(350));
    let error = RecognitionEngine::adopt(&state, &request).unwrap_err();
    assert_eq!(error.class, ErrorClass::IncompleteBasis, "{error:?}");
    // Adoption 300 is posted, not pending.
    request.movement_mut().prior_pending = Some(id(300));
    let error = RecognitionEngine::adopt(&state, &request).unwrap_err();
    assert_eq!(
        error.field.as_ref().map(FieldPath::as_str),
        Some("status.kind.prior_pending"),
        "{error:?}"
    );
}
/// An adoption's reason must hold text, as every owner decision's must.
#[test]
fn adoption_refuses_a_reason_of_only_whitespace() {
    use currents_domain::recognition::RecognitionEngine;
    use currents_types::ledger::InterpretationV1;
    let mut state = monetary_state();
    let binding = evidence(&mut state, 200, -96, None);
    let mut request = posted(binding, 300, 30);
    let blank = InterpretationV1 {
        reason: " \t".into(),
        ..interpretation()
    };
    request.interpretation = blank.clone();
    let error = RecognitionEngine::adopt(&state, &request).unwrap_err();
    assert_eq!(
        error.field.as_ref().map(FieldPath::as_str),
        Some("interpretation"),
        "{error:?}"
    );
}
/// An adoption's recognition holds at most the 1,024 postings one native
/// entry allows.
#[test]
fn adoption_refuses_more_postings_than_one_entry_holds() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let binding = evidence(&mut state, 200, -96, None);
    // The expense side of a -96 purchase, split into `count - 1` postings
    // that still total 96.
    let with_postings = |count: usize| {
        let mut request = posted(binding.clone(), 300, 30);
        let terms = request.terms_mut();
        let extra = u32::try_from(count - 2).unwrap();
        terms.postings[1].amount = amount(96 - i128::from(extra));
        let template = terms.postings[1].clone();
        for k in 0..extra {
            terms.postings.push(PostingV1 {
                id: id(10_000 + k),
                amount: amount(1),
                ..template.clone()
            });
        }
        request
    };
    assert!(RecognitionEngine::adopt(&state, &with_postings(1_024)).is_ok());
    let error = RecognitionEngine::adopt(&state, &with_postings(1_025)).unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidReference);
}
#[test]
fn cur_013_2() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let source = evidence(&mut state, 200, -96, None);
    let corroboration = evidence(&mut state, 210, -96, None);
    let mut request = posted(source.clone(), 300, 30);
    request.legs[0].sources.push(corroboration.clone());
    request.legs[0].leg.allocations.push(EvidenceAllocationV1 {
        observation: corroboration.observation,
        facet: corroboration.facet,
        amount: corroboration.amount,
    });
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let r = only_recognition(&plan);
    assert_eq!(r.postings[0].amount, amount(-96));
    assert_eq!(r.leg_ids.len(), 1);
    assert_eq!(r.evidence_allocations.len(), 2);
    apply(&mut state, &plan);
    let mut same_leg = posted(source.clone(), 400, 30);
    same_leg.legs[0].leg.id = request.legs[0].leg.id;
    same_leg.event.legs = vec![request.legs[0].leg.id];
    refuses(RecognitionEngine::adopt(&state, &same_leg), "adoption_id");
    refuses(
        RecognitionEngine::adopt(&state, &posted(source, 500, 30)),
        "legs.sources.facet",
    );
    refuses(
        RecognitionEngine::adopt(&state, &posted(corroboration, 600, 30)),
        "legs.sources.facet",
    );
}
fn unknown_opening_case() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let source = evidence(&mut state, 200, 3300, None);
    let mut request = posted(source, 300, 40);
    request.movement_mut().unresolved_account = Some(id::<AccountId>(40));
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let r = only_recognition(&plan);
    assert_eq!(r.kind, RecognitionKind::Activity);
    assert_eq!(r.postings[0].amount, amount(3300));
    assert_eq!(r.postings[1].account_id, id::<AccountId>(40));
    assert!(
        plan.records
            .iter()
            .all(|r| !matches!(r, AuthoritativeRecordV1::AccountingSegment(_)))
    );
    let Some(AuthoritativeRecordV1::AccountComponent(c)) = state.records().get(&id(11)) else {
        panic!()
    };
    assert_eq!(c.opening_boundary, SourceValue::Unknown);
    let mut bad = request;
    bad.movement_mut().unresolved_account = None;
    refuses(
        RecognitionEngine::adopt(&state, &bad),
        ErrorClass::IncompleteBasis,
    );
}
#[test]
fn cur_013_4() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let source = evidence(&mut state, 200, -96, None);
    let valid = posted(source, 300, 30);
    assert!(RecognitionEngine::adopt(&state, &valid).is_ok());
    let mut invalid: Vec<(_, Refusal)> = Vec::new();
    let mut bad = valid.clone();
    bad.terms_mut().postings.pop();
    invalid.push((bad, "status.terms.postings".into()));
    let mut bad = valid.clone();
    bad.terms_mut().postings.clear();
    invalid.push((bad, "status.terms.postings".into()));
    let mut bad = valid.clone();
    bad.terms_mut().postings[1].amount = amount(95);
    invalid.push((bad, "status.terms.postings".into()));
    let mut bad = valid.clone();
    let posting = &mut bad.terms_mut().postings[1];
    posting.amount = in_unit(posting.amount, id::<UnitId>(999));
    invalid.push((bad, ErrorClass::IncompleteBasis.into()));
    let mut bad = valid.clone();
    bad.terms_mut().postings[0].amount = Amount::new(-96001, 3, id::<UnitId>(1)).unwrap();
    invalid.push((bad, ErrorClass::PrecisionOrOverflow.into()));
    let mut bad = valid.clone();
    bad.terms_mut().bookkeeping_date = TemporalValue::Unknown {
        original_text: "missing".into(),
    };
    invalid.push((bad, ErrorClass::IncompleteBasis.into()));
    let mut bad = valid.clone();
    bad.terms_mut().date_policy = DatePolicyReferenceV1 {
        identity: id(104),
        version: 1,
    };
    invalid.push((bad, ErrorClass::IncompleteBasis.into()));
    let before = state.records().clone();
    for (bad, refusal) in invalid {
        refuses(RecognitionEngine::adopt(&state, &bad), refusal);
        assert_eq!(state.records(), &before);
    }
    state.clear_accounting();
    refuses(
        RecognitionEngine::adopt(&state, &valid),
        ErrorClass::IncompleteBasis,
    );
}

#[test]
fn catalog_closure_does_not_erase_previously_adopted_pending() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = activity_state();
    let source = evidence(&mut state, 200, 80, None);
    let request = pending(source, 300);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    apply(&mut state, &plan);
    let mut closed = catalog();
    closed.revision_id = id(13);
    closed.prior_revision = Some(id(12));
    closed.catalog.lifecycle = Lifecycle::Closed;
    let plan = CatalogEngine::set(&state, &closed).unwrap();
    apply(&mut state, &plan);
    assert_eq!(RecognitionEngine::pending(&state).unwrap().len(), 1);
}

#[test]
fn cur_013_3() {
    unknown_opening_case();
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let request = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let recognition = only_recognition(&plan);
    assert_eq!(recognition.kind, RecognitionKind::Opening);
    let segment = plan
        .records
        .iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::AccountingSegment(s) => Some(s),
            _ => None,
        })
        .unwrap();
    assert_eq!(segment.id, id(707));
    assert_eq!(segment.component, id(11));
    assert_eq!(segment.opening, recognition.id);
    let inclusion = request.opening().unwrap().included_activity[0].clone();
    apply(&mut state, &plan);
    refuses(
        RecognitionEngine::adopt(&state, &posted(inclusion.clone(), 800, 30)),
        ErrorClass::IncompleteBasis,
    );
    let revision = evidence(&mut state, 270, -96, Some(inclusion.observation));
    refuses(
        RecognitionEngine::adopt(&state, &posted(revision, 900, 30)),
        ErrorClass::IncompleteBasis,
    );
    // A second anchor cannot silently replace the approved initial segment.
    let mut again = request;
    again.adoption_id = id(1000);
    refuses(
        RecognitionEngine::adopt(&state, &again),
        ErrorClass::IncompleteBasis,
    );
}
#[test]
fn unsupported_or_contradictory_opening_basis_rejects() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let valid = supported_opening(&mut state);
    assert!(RecognitionEngine::adopt(&state, &valid).is_ok());
    let mut bad = valid.clone();
    bad.opening_mut().component_id = id(31);
    refuses(RecognitionEngine::adopt(&state, &bad), "legs");
    let mut bad = valid.clone();
    bad.opening_mut().amount = amount(3301);
    refuses(RecognitionEngine::adopt(&state, &bad), "status.kind.amount");
    let mut bad = valid.clone();
    bad.opening_mut().cutoff = TemporalValue::Unknown {
        original_text: "unknown".into(),
    };
    refuses(
        RecognitionEngine::adopt(&state, &bad),
        ErrorClass::IncompleteBasis,
    );
    let mut bad = valid.clone();
    bad.opening_mut().included_activity[0].amount = amount(-97);
    refuses(RecognitionEngine::adopt(&state, &bad), "amount");
    let mut bad = valid;
    bad.set_movement();
    refuses(RecognitionEngine::adopt(&state, &bad), "legs.sources.facet");
}

#[test]
fn complete_catalog_ownership_is_explicit_and_conflicts_reject() {
    let mut state = state();
    let mut request = catalog();
    assert!(CatalogEngine::set(&state, &request).is_ok());
    let mut wire = serde_json::to_value(&request).unwrap();
    wire.as_object_mut().unwrap().remove("ownership");
    let error = serde_json::from_value::<CatalogRequestV1>(wire).unwrap_err();
    assert!(
        error.to_string().contains("missing field `ownership`"),
        "{error}"
    );
    request.ownership.share = Fraction::new(-1, 1).unwrap();
    refuses(CatalogEngine::set(&state, &request), "ownership");
    request.ownership.share = Fraction::new(2, 1).unwrap();
    refuses(CatalogEngine::set(&state, &request), "ownership");
    request = catalog();
    request.ownership.account_id = id::<AccountId>(99);
    refuses(CatalogEngine::set(&state, &request), "ownership.account_id");
    request = catalog();
    let Some(AuthoritativeRecordV1::Dataset(dataset)) = state.records_mut().get_mut(&id(100))
    else {
        panic!()
    };
    let mut conflict = request.ownership.clone();
    conflict.share = Fraction::new(1, 2).unwrap();
    dataset.ownership_perimeter.push(conflict);
    refuses(
        CatalogEngine::set(&state, &request),
        ErrorClass::IncompleteBasis,
    );
}

#[test]
fn opening_segment_identity_cannot_alias_another_new_record() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let valid = supported_opening(&mut state);
    assert!(RecognitionEngine::adopt(&state, &valid).is_ok());
    for collision in [
        RecordId::from(valid.adoption_id),
        RecordId::from(valid.event.id),
        RecordId::from(valid.legs[0].leg.id),
        RecordId::from(valid.terms().unwrap().recognition_id),
    ] {
        let mut bad = valid.clone();
        bad.opening_mut().segment_id = SegmentId::new(collision.uuid()).unwrap();
        refuses(
            RecognitionEngine::adopt(&state, &bad),
            "status.kind.segment_id",
        );
    }
}
#[test]
fn stored_adoption_audit_rejects_reused_recognition_lineage() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let first = evidence(&mut state, 200, -96, None);
    let request = posted(first, 300, 30);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    apply(&mut state, &plan);
    let next = evidence(&mut state, 210, -96, None);
    let request = posted(next, 400, 30);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    apply(&mut state, &plan);
    assert!(RecognitionEngine::audit(&state).is_ok());
    let Some(AuthoritativeRecordV1::Recognition(r)) = state.records_mut().get_mut(&id(403)) else {
        panic!()
    };
    r.lineage = id(304);
    refuses(RecognitionEngine::audit(&state), "status.terms.lineage");
}
#[test]
fn stored_initial_opening_audit_rejects_two_independent_anchors_on_one_component() {
    use currents_domain::recognition::RecognitionEngine;
    let mut base = monetary_state();
    let first = supported_opening(&mut base);
    let second_source = balance_evidence(&mut base, 280, 3300);
    let mut second = posted(second_source.clone(), 800, 50);
    second.set_opening(OpeningBasisV1 {
        segment_id: id(807),
        component_id: id(11),
        amount: amount(3300),
        cutoff: date("2026-11-01"),
        evidence: second_source,
        included_activity: vec![],
    });
    let a = RecognitionEngine::adopt(&base, &first).unwrap();
    let b = RecognitionEngine::adopt(&base, &second).unwrap();
    let mut alone = base.clone();
    apply(&mut alone, &a);
    assert!(RecognitionEngine::audit(&alone).is_ok());
    // Each anchor is individually well formed; their combined history is not.
    apply(&mut alone, &b);
    refuses(RecognitionEngine::audit(&alone), "prior_segment");
}

#[test]
fn retained_reparse_cannot_rename_an_owned_facet() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let source = evidence(&mut state, 200, -96, None);
    let plan = RecognitionEngine::adopt(&state, &posted(source, 300, 30)).unwrap();
    apply(&mut state, &plan);
    let Some(AuthoritativeRecordV1::AddressedParseProduct(mut p)) =
        state.records().get(&id(201)).cloned()
    else {
        panic!()
    };
    p.id = id(205);
    p.product.parser_version = "2".into();
    p.product.facets[0].lineage_key = id(901);
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::AddressedParseProduct(p));
    let renamed = SourceFacetBindingV1 {
        observation: id(200),
        parse_product: id(205),
        facet: id(901),
        amount: amount(-96),
    };
    refuses(
        RecognitionEngine::adopt(&state, &posted(renamed, 400, 30)),
        "facet",
    );
    refuses(RecognitionEngine::audit(&state), "facet");
}
#[test]
fn source_revision_and_multi_facet_products_cannot_create_new_ownership() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let source = evidence(&mut state, 200, -96, None);
    let plan = RecognitionEngine::adopt(&state, &posted(source, 300, 30)).unwrap();
    apply(&mut state, &plan);
    let mut revised = evidence(&mut state, 210, -96, Some(id(200)));
    let Some(AuthoritativeRecordV1::AddressedParseProduct(p)) =
        state.records_mut().get_mut(&id(211))
    else {
        panic!()
    };
    p.product.facets[0].lineage_key = id(901);
    revised.facet = id(901);
    refuses(
        RecognitionEngine::adopt(&state, &posted(revised, 400, 30)),
        "facet",
    );
    let mut fresh = monetary_state();
    let source = evidence(&mut fresh, 200, -96, None);
    let Some(AuthoritativeRecordV1::AddressedParseProduct(p)) =
        fresh.records_mut().get_mut(&id(201))
    else {
        panic!()
    };
    let mut extra = p.product.facets[0].clone();
    extra.lineage_key = id(901);
    p.product.facets.push(extra);
    refuses(
        RecognitionEngine::adopt(&fresh, &posted(source, 300, 30)),
        ErrorClass::UnsupportedVersion,
    );
}

#[test]
fn an_adoption_names_a_policy_version_the_records_hold() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let source = evidence(&mut state, 200, -96, None);
    let valid = posted(source, 300, 30);
    let mut later = valid.clone();
    later.governing_policy.version = 2;
    refuses(
        RecognitionEngine::adopt(&state, &later),
        ErrorClass::IncompleteBasis,
    );
    // Version 2 of policy 104 is its own record, and version 1 stays.
    let identity: DatasetPolicyId = id(104);
    let mut second = state.records().current(identity).unwrap().clone();
    second.id = id(105);
    second.revision = RevisionV1 {
        identity,
        version: 2,
        prior: Some(identity),
    };
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::DatasetPolicy(second));
    assert!(RecognitionEngine::adopt(&state, &later).is_ok());
    assert!(RecognitionEngine::adopt(&state, &valid).is_ok());
    // A reference names the policy's identity, never a revision's own ID or
    // a record of another kind.
    for other in [id(105), id(103)] {
        let mut wrong = later.clone();
        wrong.governing_policy.identity = other;
        refuses(
            RecognitionEngine::adopt(&state, &wrong),
            ErrorClass::IncompleteBasis,
        );
    }
}

#[test]
fn replay_recognition_rejects_future_policy_and_orphan_authority_atomically() {
    use currents_domain::{ReplayEngine, recognition::RecognitionEngine};
    let mut prior = monetary_state();
    let source = evidence(&mut prior, 200, -96, None);
    let plan = RecognitionEngine::adopt(&prior, &posted(source, 300, 30)).unwrap();
    let seq = CommitSeq(prior.through().0 + 1);
    let candidate = admission::planned(&prior, &plan);
    let positive = admission::admit(&prior, &candidate).unwrap();
    assert_eq!(positive.through(), seq);
    let commit = candidate.commit;
    for (orphan, class) in [
        (true, ErrorClass::UnsupportedVersion),
        (false, ErrorClass::IncompleteBasis),
    ] {
        let mut bad = commit.clone();
        if orphan {
            bad.records
                .retain(|r| !matches!(r, AuthoritativeRecordV1::ActivityAdoption(_)));
        } else {
            for r in &mut bad.records {
                if let AuthoritativeRecordV1::ActivityAdoption(a) = r {
                    a.governing_policy.version = 2;
                }
            }
            // Even co-locating a future policy with the persisted adoption must
            // not replace its actually available command-admission prefix.
            let identity: DatasetPolicyId = id(104);
            let mut future = prior.records().current(identity).unwrap().clone();
            future.id = id(105);
            future.revision = RevisionV1 {
                identity,
                version: 2,
                prior: Some(identity),
            };
            bad.records
                .push(AuthoritativeRecordV1::DatasetPolicy(future));
        }
        let mut unchanged = prior.clone();
        refuses(ReplayEngine::apply(&mut unchanged, &bad), class);
        assert_eq!(unchanged.records(), prior.records());
        assert_eq!(unchanged.through(), prior.through());
        assert_eq!(unchanged.domain_digest(), prior.domain_digest());
    }
}

#[test]
fn anchor_posting_date_opening_must_equal_cutoff() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let valid = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &valid).unwrap();
    for effective in [date("2026-10-31"), date("2026-11-02")] {
        let mut bad = valid.clone();
        for posting in &mut bad.terms_mut().postings {
            posting.effective = effective.clone();
        }
        refuses(
            RecognitionEngine::adopt(&state, &bad),
            "status.terms.postings",
        );
        let mut corrupted = state.clone();
        let mut stored = plan.clone();
        for record in &mut stored.records {
            if let AuthoritativeRecordV1::Recognition(r) = record {
                for posting in &mut r.postings {
                    posting.effective = effective.clone();
                }
            }
        }
        apply(&mut corrupted, &stored);
        refuses(
            RecognitionEngine::audit(&corrupted),
            "status.terms.postings",
        );
    }
}

#[test]
fn anchor_posting_date_activity_must_follow_cutoff() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    apply(&mut state, &plan);
    let source = evidence(&mut state, 280, -96, None);
    let mut valid = posted(source, 800, 30);
    valid.legs[0].leg.effective = date("2026-11-02");
    for p in &mut valid.terms_mut().postings {
        p.effective = date("2026-11-02");
    }
    assert!(RecognitionEngine::adopt(&state, &valid).is_ok());
    for effective in [date("2026-10-31"), date("2026-11-01")] {
        let mut bad = valid.clone();
        for p in &mut bad.terms_mut().postings {
            p.effective = effective.clone();
        }
        refuses(
            RecognitionEngine::adopt(&state, &bad),
            ErrorClass::IncompleteBasis,
        );
    }
}

fn reject_replayed_anchor_date(opening: bool) {
    use currents_domain::{ReplayEngine, recognition::RecognitionEngine};
    let mut prior = monetary_state();
    let anchor = supported_opening(&mut prior);
    let anchor_plan = RecognitionEngine::adopt(&prior, &anchor).unwrap();
    let plan = if opening {
        anchor_plan
    } else {
        apply(&mut prior, &anchor_plan);
        let source = evidence(&mut prior, 280, -96, None);
        let mut request = posted(source, 800, 30);
        request.legs[0].leg.effective = date("2026-11-02");
        for p in &mut request.terms_mut().postings {
            p.effective = date("2026-11-02");
        }
        RecognitionEngine::adopt(&prior, &request).unwrap()
    };
    let candidate = admission::planned(&prior, &plan);
    admission::admit(&prior, &candidate).unwrap();
    let mut commit = candidate.commit;
    for r in &mut commit.records {
        if let AuthoritativeRecordV1::Recognition(r) = r {
            for p in &mut r.postings {
                p.effective = date("2026-10-31");
            }
            let TemporalValue::Date { civil, .. } = date("2026-10-31") else {
                panic!()
            };
            r.scope.start = Some(civil);
            r.scope.end = Some(civil);
        }
    }
    let mut unchanged = prior.clone();
    // The opening's postings now precede its cutoff; the activity's precede
    // the anchor, whose basis it cannot use.
    let refusal: Refusal = if opening {
        "status.terms.postings".into()
    } else {
        ErrorClass::IncompleteBasis.into()
    };
    refuses(ReplayEngine::apply(&mut unchanged, &commit), refusal);
    assert_eq!(unchanged.records(), prior.records());
    assert_eq!(unchanged.through(), prior.through());
    assert_eq!(unchanged.domain_digest(), prior.domain_digest());
    assert_eq!(
        unchanged.accounting().unwrap().prefix,
        prior.accounting().unwrap().prefix
    );
    assert_eq!(
        unchanged.accounting().unwrap().recognitions,
        prior.accounting().unwrap().recognitions
    );
}

#[test]
fn anchor_posting_date_replay_opening_rejects_atomically() {
    reject_replayed_anchor_date(true);
}
#[test]
fn anchor_posting_date_replay_activity_rejects_atomically() {
    reject_replayed_anchor_date(false);
}

#[test]
fn anchor_posting_date_instant_conversion_is_not_guessed() {
    use currents_domain::recognition::RecognitionEngine;
    let mut state = monetary_state();
    let Some(AuthoritativeRecordV1::DateConversionPolicy(policy)) =
        state.records_mut().get_mut(&id(103))
    else {
        panic!("the date policy")
    };
    policy.conversion =
        DateConversionV1::Instants(InstantConversionV1::FixedOffset(FixedOffsetV1 {
            offset: "+00:00".into(),
        }));
    let mut request = supported_opening(&mut state);
    let TemporalValue::Date { civil, .. } = date("2026-11-01") else {
        panic!()
    };
    let instant = TemporalValue::Instant {
        utc: civil.with_hms(12, 0, 0).unwrap().assume_utc(),
        original_offset: Some("+00:00".into()),
        original_zone: None,
        precision: TemporalPrecision::Second,
        original_text: "synthetic noon".into(),
    };
    for p in &mut request.terms_mut().postings {
        p.effective = instant.clone();
    }
    refuses(
        RecognitionEngine::adopt(&state, &request),
        ErrorClass::IncompleteBasis,
    );
    let valid = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &valid).unwrap();
    apply(&mut state, &plan);
    let source = evidence(&mut state, 280, -96, None);
    let mut request = posted(source, 800, 30);
    request.legs[0].leg.effective = date("2026-11-02");
    for p in &mut request.terms_mut().postings {
        p.effective = instant.clone();
    }
    refuses(
        RecognitionEngine::adopt(&state, &request),
        ErrorClass::IncompleteBasis,
    );
}

fn catalog_batch_commit(
    prior: &DomainState,
    second_component: ComponentId,
    collision: bool,
) -> admission::Candidate {
    use currents_domain::catalog::CatalogEngine;
    let mut first = CatalogEngine::current(prior, id(11)).unwrap();
    let mut second = CatalogEngine::current(prior, second_component).unwrap();
    for (revision, new_id) in [(&mut first, id(98001)), (&mut second, id(98002))] {
        revision.revision = revision.revision.after(revision.id).unwrap();
        revision.id = new_id;
        if collision {
            revision.catalog.aliases.push(SourceAliasV1 {
                source: SourceIdentityV1 {
                    source: "synthetic".into(),
                    connection_id: id(102),
                    device_id: None,
                },
                original_id: "new-shared-alias".into(),
            });
        }
        let Some(AuthoritativeRecordV1::AccountComponent(root)) =
            prior.records().get(&RecordId::from(revision.component_id))
        else {
            panic!()
        };
        CatalogEngine::set(
            prior,
            &CatalogRequestV1 {
                revision_id: revision.id,
                prior_revision: revision.revision.prior,
                catalog: revision.catalog.clone(),
                ownership: root.ownership.clone(),
                origin: revision.origin.clone(),
                overlaps: vec![],
            },
        )
        .unwrap();
    }
    let records = vec![
        AuthoritativeRecordV1::AccountCatalogRevision(first),
        AuthoritativeRecordV1::AccountCatalogRevision(second),
    ];
    admission::unposted(prior, records)
}
#[test]
fn catalog_batch_alias_replay_is_atomic() {
    let prior = monetary_state();
    let commit = catalog_batch_commit(&prior, id(31), true).commit;
    for reverse in [false, true] {
        let mut candidate = commit.clone();
        if reverse {
            candidate.records.reverse();
        }
        let mut state = prior.clone();
        refuses(
            currents_domain::ReplayEngine::apply(&mut state, &candidate),
            "catalog.aliases",
        );
        assert_eq!(state.records(), prior.records());
        assert_eq!(state.through(), prior.through());
        assert_eq!(state.domain_digest(), prior.domain_digest());
        assert_eq!(
            state.accounting().unwrap().prefix,
            prior.accounting().unwrap().prefix
        );
    }
}
#[test]
fn catalog_batch_independent_replay_and_single_prefixes_pass() {
    use currents_domain::catalog::CatalogEngine;
    let prior = monetary_state();
    let batch = catalog_batch_commit(&prior, id(31), false);
    let state = admission::admit(&prior, &batch).unwrap();
    assert_eq!(
        CatalogEngine::current(&state, id(11)).unwrap().id,
        id(98001)
    );
    assert_eq!(
        CatalogEngine::current(&state, id(31)).unwrap().id,
        id(98002)
    );
    let [
        revisions @ ..,
        AuthoritativeRecordV1::FrozenAccountingManifest(_),
    ] = batch.commit.records.as_slice()
    else {
        panic!("revisions, then the manifest")
    };
    for record in revisions {
        let single = admission::unposted(&prior, vec![record.clone()]);
        let prefix = admission::admit(&prior, &single).unwrap();
        assert_eq!(prefix.through(), batch.commit.seq);
    }
}
