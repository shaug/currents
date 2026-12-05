//! Corrections that give a recognition fresh identities or replace its legs,
//! through the public preview, replay and C05 adapter.
use currents_accounting::AccountingAdapter;
use currents_domain::{
    dependents::OrganizationQuestionV1, recognition::RecognitionEngine, segments::SegmentEngine,
};
use currents_types::{
    accounting::{AccountingBatchV1, FrozenEntryV1, FrozenNativeOperationV1},
    errors::{EngineError, ErrorClass},
    evidence::{EvidenceAllocationV1, ObservationKind},
    ids::{CorrectionRevisionId, LegId, ObservationId, RecordId},
    ledger::{
        PostingV1, RecognitionCorrectionRemapV1, RecognitionCorrectionRevisionV1,
        ReplacedAdoptionV1, ReplacedLegsV1,
    },
    organization::{OrganizationKindV1, OrganizationRecordV1, OrganizationRemapV1},
    planning::{CivilDateV1, ForecastStartingPositionV1},
    recognition::{ActivityRequestV1, SourceFacetBindingV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    results::DecisionPlan,
    state::DomainState,
    time::SourceValue,
};
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
#[path = "support/transfers.rs"]
#[allow(dead_code)]
mod transfers;
use admission::{admit, invalidating, planned, refused_commit, rejected};
#[path = "support/refusal.rs"]
mod refusal;
use refusal::refuses;

#[path = "support/corrections.rs"]
#[allow(dead_code)]
mod corrections;
use corrections::*;
/// Recognition `original` again with fresh identities from `base`.
fn identity_correction(
    state: &DomainState,
    original: u32,
    base: u32,
) -> currents_types::ledger::CorrectionV1 {
    let again = transfers::reemission(state, original, base);
    currents_types::ledger::CorrectionV1 {
        active_recognition: again.original,
        replacement: vec![again.replacement],
        remapping: vec![],
        reason: "Correct the posting identities only".into(),
    }
}

#[test]
fn cur_016_identity_correction_and_claims() {
    use currents_domain::correction::CorrectionEngine;
    let state = purchase(&unanchored(), 4100, "2026-10-15");
    let bought = recognition(4113);
    let mut named = claim(4004, EXPENSE, "2026-12-01", "2026-12-31");
    named.accounting_dependencies = vec![RecordId::from(bought)];
    let state = holding(
        &state,
        vec![
            AuthoritativeRecordV1::ReconciliationClaim(claim(K1, 10, "2026-10-01", "2026-10-31")),
            AuthoritativeRecordV1::ReconciliationClaim(named),
        ],
    );
    let request = identity_correction(&state, 4113, 4200);
    let plan = CorrectionEngine::correct_durable(&state, id(4300), &request).unwrap();
    assert!(!plan.invalidations.contains(&id(K1)));
    assert_eq!(plan.invalidations.last(), Some(&id(4004)));
    let good = planned(&state, &plan);
    let corrected = admit(&state, &good).unwrap();
    // Replay rejects the correction when its result omits or adds a claim.
    let omitted = &plan.invalidations[..plan.invalidations.len() - 1];
    let added: Vec<_> = plan.invalidations.iter().copied().chain([id(K1)]).collect();
    for invalidations in [omitted, &added] {
        let records = plan.records.clone();
        refused_commit(
            &state,
            &invalidating(&state, records, invalidations, good.batch.clone()),
            "command_result.effects.invalidations",
        );
    }
    assert!(corrected.accounting().unwrap().reversed.contains(&bought));
    assert!(!corrected.claim_invalidated(id(K1)));
    assert!(corrected.claim_invalidated(id(4004)));
    assert_eq!(corrected.records()[&id(4004)], state.records()[&id(4004)]);
}

#[test]
fn cur_016_unsupported_dependents_still_refuse() {
    use currents_domain::correction::CorrectionEngine;
    let mut state = anchored();
    let request = replacement(&mut state, 3400, "2026-10-30", &[(-100, "2026-10-31")]);
    let state = purchase(&state, 4100, "2026-11-10");
    let correction = identity_correction(&state, 4113, 4200);
    ready(&state, &request);
    CorrectionEngine::correct_durable(&state, id(4300), &correction).unwrap();

    let AuthoritativeRecordV1::Review(mut review) = fixture_record("Review") else {
        panic!("review fixture")
    };
    review.id = id(4021);
    review.targets = vec![id(10)];
    let AuthoritativeRecordV1::ForecastRun(mut run) = fixture_record("ForecastRun") else {
        panic!("forecast fixture")
    };
    run.id = id(4022);
    run.expanded_inputs
        .starting_positions
        .push(ForecastStartingPositionV1 {
            account: account(10),
            as_of: CivilDateV1(civil("2026-11-30")),
            amount: SourceValue::Absent,
            selected_basis: vec![],
            inclusion_map: vec![],
        });
    // Replay refuses a forecast run, so the run goes into the state directly.
    let blocking_run = run.id.into();
    let mut forecast = state.clone();
    forecast
        .records_mut()
        .insert(AuthoritativeRecordV1::ForecastRun(run));
    for (state, blocking) in [
        (
            recorded(&state, vec![AuthoritativeRecordV1::Review(review.clone())]),
            review.id.into(),
        ),
        (forecast, blocking_run),
    ] {
        let before = snapshot(&state);
        // The refusal names the record that blocks the change.
        let refused = SegmentEngine::replace(&state, &request).unwrap_err();
        assert_eq!(refused.class, ErrorClass::UnsupportedVersion);
        assert_eq!(refused.affected_scope, vec![blocking]);
        refuses(
            CorrectionEngine::correct_durable(&state, id(4300), &correction),
            ErrorClass::UnsupportedVersion,
        );
        assert_eq!(snapshot(&state), before);
    }
    // A review whose text spells the account's ID names no record.
    review.targets = vec![];
    review.reason = account(10).to_string();
    let state = recorded(&state, vec![AuthoritativeRecordV1::Review(review)]);
    assert!(SegmentEngine::replace(&state, &request).is_ok());
    CorrectionEngine::correct_durable(&state, id(4300), &correction).unwrap();
}

#[test]
fn cur_016_correction_refuses_held_posting_ids() {
    use currents_domain::correction::CorrectionEngine;
    let state = purchase(&unanchored(), 4100, "2026-10-15");
    let state = purchase(&state, 4500, "2026-10-20");
    let held = state.records().find(recognition(4513)).unwrap().postings[0].id;
    let request = identity_correction(&state, 4113, 4200);
    let before = snapshot(&state);
    // The revision ID is a posting ID the accounting index holds.
    let revision = CorrectionRevisionId::new(held.uuid()).unwrap();
    refuses(
        CorrectionEngine::correct_durable(&state, revision, &request),
        "replacement",
    );
    // The replacement reuses a held posting ID.
    let mut reused = request.clone();
    reused.replacement[0].postings[0].id = held;
    refuses(
        CorrectionEngine::correct_durable(&state, id(4300), &reused),
        "replacement.postings",
    );
    assert_eq!(snapshot(&state), before);
    CorrectionEngine::correct_durable(&state, id(4300), &request).unwrap();
}

/// A pending card authorization `n` for `source` on `day`.
fn authorize(state: &DomainState, source: SourceFacetBindingV1, n: u32, day: &str) -> DomainState {
    let mut hold = pending(source, n);
    hold.legs[0].leg.account_id = account(CARD);
    hold.legs[0].leg.effective = date(day);
    hold.legs[0].leg.posting = date(day);
    let plan = RecognitionEngine::adopt(state, &hold).unwrap();
    recorded(state, plan.records)
}
/// The card purchase after its pending 96 USD authorization `AUTHORIZATION`,
/// which the purchase consumes.
const AUTHORIZATION: u32 = CARD_PURCHASE - 10;
fn authorized_card_purchase() -> DomainState {
    let (state, source) = card_source();
    let state = authorize(&state, source.clone(), AUTHORIZATION, "2026-11-03");
    bought(&state, source, Some(id(AUTHORIZATION)))
}
// Leg corrections: the card purchase's 96 USD leg is replaced by new legs for
// the same source facet. The old adoption is `CARD_PURCHASE + 10`, its leg
// `CARD_PURCHASE + 11`, its event `CARD_PURCHASE + 12` and its recognition
// `CARD_PURCHASE + 13`.
const OLD_ADOPTION: u32 = CARD_PURCHASE + 10;
const OLD_CARD_LEG: u32 = CARD_PURCHASE + 11;
const OLD_PURCHASE: u32 = CARD_PURCHASE + 13;
const NEW_ADOPTION: u32 = 8710;
const LEG_REVISION: u32 = 8790;
type LegCorrection = (currents_types::ledger::CorrectionV1, ActivityRequestV1);

/// A fresh posted adoption from `base` on `day` with one card leg per
/// `(source, amount, counter)`, each bound to `source` for its amount and
/// recognized against `counter`, and the correction that replaces the card
/// purchase with it. The first leg is `base + 1`, leg `i` after it
/// `base + 10 + i`, and the recognition `base + 3`.
fn leg_correction(
    base: u32,
    day: &str,
    legs: &[(&SourceFacetBindingV1, i128, u32)],
) -> LegCorrection {
    let bound = |source: &SourceFacetBindingV1, value: i128| SourceFacetBindingV1 {
        amount: amount(value),
        ..source.clone()
    };
    let (first, value, counter) = legs[0];
    let mut adoption = posted(bound(first, value), base, counter);
    adoption.legs[0].leg.account_id = account(CARD);
    adoption.terms_mut().postings[0].account_id = account(CARD);
    for (&(source, value, counter), i) in legs.iter().zip(0u32..).skip(1) {
        let binding = bound(source, value);
        let mut item = adoption.legs[0].clone();
        item.leg.id = id::<LegId>(base + 10 + i);
        item.leg.movement = binding.amount;
        item.leg.allocations = vec![EvidenceAllocationV1 {
            observation: binding.observation,
            facet: binding.facet,
            amount: binding.amount,
        }];
        item.sources = vec![binding];
        adoption.event.legs.push(item.leg.id);
        adoption.legs.push(item);
        let terms = adoption.terms_mut();
        let template = terms.postings[0].clone();
        terms.postings.push(PostingV1 {
            id: id(base + 20 + 2 * i),
            amount: amount(value),
            ..template.clone()
        });
        terms.postings.push(PostingV1 {
            id: id(base + 21 + 2 * i),
            account_id: account(counter),
            amount: amount(-value),
            ..template
        });
    }
    at(&mut adoption, day);
    let request = currents_types::ledger::CorrectionV1 {
        active_recognition: recognition(OLD_PURCHASE),
        replacement: vec![recognized(&adoption)],
        remapping: vec![],
        reason: "Correct the purchase's legs".into(),
    };
    (request, adoption)
}
fn replace_legs(
    state: &DomainState,
    (request, adoption): &LegCorrection,
) -> Result<currents_domain::correction::CorrectionPreviewV1, EngineError> {
    currents_domain::correction::CorrectionEngine::replace_legs(
        state,
        id(LEG_REVISION),
        request,
        adoption,
    )
}
fn legs_ready(state: &DomainState, correction: &LegCorrection) -> DecisionPlan {
    match replace_legs(state, correction) {
        Ok(currents_domain::correction::CorrectionPreviewV1::Ready(plan)) => *plan,
        other => panic!("expected a ready plan: {other:?}"),
    }
}
/// The one reversal and the one new entry of a correction batch.
fn reversal_and_entry(batch: &AccountingBatchV1) -> (&FrozenEntryV1, &FrozenEntryV1) {
    let [
        FrozenNativeOperationV1::Entry(reversal),
        FrozenNativeOperationV1::Entry(added),
    ] = batch.operations.as_slice()
    else {
        panic!("one reversal, then one new entry")
    };
    (reversal, added)
}
/// The old purchase's adoption, leg, event and recognition are unchanged.
fn old_purchase_kept(before: &DomainState, after: &DomainState) {
    for n in [OLD_ADOPTION, OLD_CARD_LEG, CARD_PURCHASE + 12, OLD_PURCHASE] {
        assert_eq!(
            serde_json::to_vec(&after.records()[&id(n)]).unwrap(),
            serde_json::to_vec(&before.records()[&id(n)]).unwrap()
        );
    }
}

#[test]
fn cur_016_leg_provider_revision() {
    use currents_domain::correction::CorrectionEngine;
    let mut state = card_purchase();
    let old = binding_of(&state, CARD_PURCHASE);
    // The provider revises the posted purchase from 96 to 94 USD.
    let revised = dated(
        &mut state,
        8700,
        -94,
        "2026-11-03",
        ObservationKind::Movement,
    );
    let prior = state
        .records()
        .find::<ObservationId>(id(CARD_PURCHASE))
        .unwrap()
        .revision;
    let Some(AuthoritativeRecordV1::ObservationVersion(version)) =
        state.records_mut().get_mut(&id(8700))
    else {
        panic!("revised version missing")
    };
    version.revision = prior.after(id(CARD_PURCHASE)).unwrap();
    let correction = leg_correction(NEW_ADOPTION, "2026-11-03", &[(&revised, -94, EXPENSE)]);
    let plan = legs_ready(&state, &correction);
    assert_eq!(
        correction_revision(&plan),
        &RecognitionCorrectionRevisionV1 {
            id: id(LEG_REVISION),
            prior_recognition: recognition(OLD_PURCHASE),
            replacement_recognition: recognition(NEW_ADOPTION + 3),
            reason: correction.0.reason.clone(),
            remap_disposition: RecognitionCorrectionRemapV1::ReplacedLegs(
                ReplacedLegsV1::Adoption(ReplacedAdoptionV1 {
                    retired: id(OLD_ADOPTION),
                    replacement: id(NEW_ADOPTION)
                })
            ),
        }
    );
    // The 96 recognition is reversed once at its own dates; the 94
    // recognition binds the revised facet.
    let good = planned(&state, &plan);
    let (reversal, added) = reversal_and_entry(&good.batch);
    let [frozen] = state.accounting().unwrap().recognitions[&recognition(OLD_PURCHASE)].as_slice()
    else {
        panic!("one native entry")
    };
    assert_eq!(reversal.reverses.as_ref(), Some(&frozen.key));
    for entry in [reversal, added] {
        assert_eq!(entry.value_date, "2026-11-03");
        assert_eq!(entry.booking_date, "2026-11-03");
    }
    assert_eq!(on_account(added, CARD), amount(-94));
    let corrected = admit(&state, &good).unwrap();
    let AuthoritativeRecordV1::ActivityAdoption(new) = &corrected.records()[&id(NEW_ADOPTION)]
    else {
        panic!("the new adoption is retained")
    };
    assert_eq!(new.facets[0].source, revised);
    assert_eq!(balance(&corrected, CARD), amount(-94));
    assert_eq!(balance(&corrected, EXPENSE), amount(94));
    // Replay through the earlier commit still shows 96, and the old version
    // stays as evidence.
    assert_eq!(balance(&state, CARD), amount(-96));
    old_purchase_kept(&state, &corrected);
    assert_eq!(
        corrected.records()[&id(CARD_PURCHASE)],
        state.records()[&id(CARD_PURCHASE)]
    );

    // The old version cannot carry the revised amount.
    let stale = leg_correction(NEW_ADOPTION, "2026-11-03", &[(&old, -94, EXPENSE)]);
    refuses(replace_legs(&state, &stale), "legs.sources.amount");
    // Replay refuses a revision that names other adoptions.
    let mut records = plan.records.clone();
    let AuthoritativeRecordV1::RecognitionCorrectionRevision(forged) = &mut records[0] else {
        panic!("revision first")
    };
    forged.remap_disposition =
        RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::Adoption(ReplacedAdoptionV1 {
            retired: id(NEW_ADOPTION),
            replacement: id(OLD_ADOPTION),
        }));
    refused_commit(
        &state,
        &invalidating(&state, records, &plan.invalidations, good.batch.clone()),
        "remap_disposition",
    );
    // The new recognition is the live tip, and its adoption owns it.
    let again = identity_correction(&corrected, NEW_ADOPTION + 3, 8800);
    let plan = CorrectionEngine::correct_durable(&corrected, id(8830), &again).unwrap();
    admit(&corrected, &planned(&corrected, &plan)).unwrap();
}

#[test]
fn cur_016_leg_date_correction() {
    let claims = [
        claim(8501, CARD, "2026-11-03", "2026-11-03"),
        claim(8502, CARD, "2026-11-02", "2026-11-02"),
        claim(8503, EXPENSE, "2026-11-02", "2026-11-02"),
        claim(8504, CARD, "2026-11-01", "2026-11-01"),
    ];
    let state = holding(
        &card_purchase(),
        claims
            .into_iter()
            .map(AuthoritativeRecordV1::ReconciliationClaim)
            .collect(),
    );
    let source = binding_of(&state, CARD_PURCHASE);
    let correction = leg_correction(NEW_ADOPTION, "2026-11-02", &[(&source, -96, EXPENSE)]);
    let plan = legs_ready(&state, &correction);
    let good = planned(&state, &plan);
    let (reversal, added) = reversal_and_entry(&good.batch);
    assert_eq!(reversal.value_date, "2026-11-03");
    assert_eq!(reversal.booking_date, "2026-11-03");
    assert_eq!(added.value_date, "2026-11-02");
    assert_eq!(added.booking_date, "2026-11-02");
    // Claims covering either date become invalid; 2026-11-01 stays.
    assert_eq!(
        plan.invalidations,
        [OLD_PURCHASE, OLD_CARD_LEG, 8501, 8502, 8503].map(id)
    );
    let corrected = admit(&state, &good).unwrap();
    for n in [8501, 8502, 8503] {
        assert!(corrected.claim_invalidated(id(n)));
    }
    assert!(!corrected.claim_invalidated(id(8504)));
    assert_eq!(
        dated_postings(&state, CARD),
        vec![("2026-11-03".to_string(), amount(-96))]
    );
    assert_eq!(
        dated_postings(&corrected, CARD),
        vec![("2026-11-02".to_string(), amount(-96))]
    );
    old_purchase_kept(&state, &corrected);
}

#[test]
fn cur_016_leg_split() {
    let state = card_purchase();
    let source = binding_of(&state, CARD_PURCHASE);
    let split = [(&source, -60, EXPENSE), (&source, -36, EXPENSE_B)];
    let plan = legs_ready(&state, &leg_correction(NEW_ADOPTION, "2026-11-03", &split));
    let corrected = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balance(&corrected, CARD), amount(-96));
    assert_eq!(balance(&corrected, EXPENSE), amount(60));
    assert_eq!(balance(&corrected, EXPENSE_B), amount(36));
    // Both new legs bind the one facet, whose bound total stays 96.
    let AuthoritativeRecordV1::ActivityAdoption(new) = &corrected.records()[&id(NEW_ADOPTION)]
    else {
        panic!("the new adoption is retained")
    };
    assert_eq!(new.legs.len(), 2);
    let mut total = amount(0);
    for facet in &new.facets {
        assert_eq!(
            (facet.source.observation, facet.source.facet),
            (source.observation, source.facet)
        );
        total = total.checked_add(&facet.source.amount, "amount").unwrap();
    }
    assert_eq!(total, amount(-96));
    old_purchase_kept(&state, &corrected);

    // The split recognition is the live tip: its legs stay while a
    // reinterpretation swaps the two expense accounts.
    let AuthoritativeRecordV1::Recognition(split) = &corrected.records()[&id(NEW_ADOPTION + 3)]
    else {
        panic!("the split recognition is retained")
    };
    let mut swapped = split.clone();
    swapped.id = recognition(8800);
    for (posting, n) in swapped.postings.iter_mut().zip(8801..) {
        posting.id = id(n);
    }
    swapped.postings[1].account_id = account(EXPENSE_B);
    swapped.postings[3].account_id = account(EXPENSE);
    let request = currents_types::ledger::CorrectionV1 {
        active_recognition: split.id,
        replacement: vec![swapped],
        remapping: vec![],
        reason: "Reinterpret the split purchase".into(),
    };
    let plan = reinterpret(&corrected, 8820, &request, None).unwrap();
    let reinterpreted = admit(&corrected, &planned(&corrected, &plan)).unwrap();
    assert_eq!(balance(&reinterpreted, EXPENSE), amount(36));
    assert_eq!(balance(&reinterpreted, EXPENSE_B), amount(60));

    // A split totaling 95 is refused with no plan.
    let short = [(&source, -60, EXPENSE), (&source, -35, EXPENSE_B)];
    let before = snapshot(&state);
    refuses(
        replace_legs(&state, &leg_correction(NEW_ADOPTION, "2026-11-03", &short)),
        "legs.sources.amount",
    );
    assert_eq!(snapshot(&state), before);
}

#[test]
fn cur_016_leg_split_asks_organization_remap() {
    use currents_domain::correction::CorrectionPreviewV1;
    const NOTE: u32 = 8601;
    let state = recorded(&card_purchase(), vec![note(NOTE, id(OLD_CARD_LEG))]);
    let source = binding_of(&state, CARD_PURCHASE);
    let split = [(&source, -60, EXPENSE), (&source, -36, EXPENSE_B)];
    let mut correction = leg_correction(NEW_ADOPTION, "2026-11-03", &split);
    let before = snapshot(&state);
    assert_eq!(
        replace_legs(&state, &correction).unwrap(),
        CorrectionPreviewV1::NeedsOrganizationDecision(vec![OrganizationQuestionV1 {
            record: id(NOTE),
            leg: id::<LegId>(OLD_CARD_LEG),
        }])
    );
    assert_eq!(snapshot(&state), before);

    // One successor version on a replacement leg makes the plan ready.
    let AuthoritativeRecordV1::Organization(prior) = &state.records()[&id(NOTE)] else {
        panic!("note missing")
    };
    let successor = OrganizationRecordV1 {
        id: id(8602),
        revision: RevisionV1 {
            identity: prior.revision.identity,
            version: prior.revision.version + 1,
            prior: Some(id(NOTE)),
        },
        kind: OrganizationKindV1::Note {
            targets: vec![id(NEW_ADOPTION + 1)],
        },
        ..prior.clone()
    };
    correction.0.remapping = vec![OrganizationRemapV1::Record(successor.clone())];
    let plan = legs_ready(&state, &correction);
    assert_eq!(
        plan.records.last(),
        Some(&AuthoritativeRecordV1::Organization(successor.clone()))
    );
    let good = planned(&state, &plan);
    let corrected = admit(&state, &good).unwrap();
    assert_eq!(
        serde_json::to_vec(&corrected.records()[&id(NOTE)]).unwrap(),
        serde_json::to_vec(&state.records()[&id(NOTE)]).unwrap()
    );
    assert_eq!(
        corrected.records()[&id(8602)],
        AuthoritativeRecordV1::Organization(successor.clone())
    );
    // Replay refuses the commit without the successor.
    let dropped = plan.records[..plan.records.len() - 1].to_vec();
    refused_commit(
        &state,
        &invalidating(&state, dropped, &plan.invalidations, good.batch.clone()),
        "remapping",
    );

    // A remap that drops or duplicates the note, or targets a retired leg, is
    // refused. One successor may organize both replacement legs.
    let unrelated = OrganizationRecordV1 {
        revision: RevisionV1 {
            prior: Some(id(8699)),
            ..successor.revision
        },
        ..successor.clone()
    };
    let twice = OrganizationRecordV1 {
        id: id(8603),
        ..successor.clone()
    };
    let retired = OrganizationRecordV1 {
        kind: OrganizationKindV1::Note {
            targets: vec![id(OLD_CARD_LEG)],
        },
        ..successor.clone()
    };
    for remapping in [
        vec![unrelated],
        vec![successor.clone(), twice],
        vec![retired],
    ] {
        correction.0.remapping = remapping
            .into_iter()
            .map(OrganizationRemapV1::Record)
            .collect();
        refuses(replace_legs(&state, &correction), "remapping");
    }
    correction.0.remapping = vec![OrganizationRemapV1::Record(OrganizationRecordV1 {
        kind: OrganizationKindV1::Note {
            targets: vec![id(NEW_ADOPTION + 1), id(NEW_ADOPTION + 11)],
        },
        ..successor
    })];
    legs_ready(&state, &correction);
    assert_eq!(snapshot(&state), before);
}

#[test]
fn cur_016_leg_guards() {
    use currents_domain::correction::CorrectionEngine;
    let state = card_purchase();
    let source = binding_of(&state, CARD_PURCHASE);
    let plan = legs_ready(
        &state,
        &leg_correction(NEW_ADOPTION, "2026-11-03", &[(&source, -96, EXPENSE)]),
    );

    // A facet another adoption owns cannot be bound by the new legs.
    let owned = purchase(&state, 8900, "2026-11-03");
    let elsewhere = binding_of(&owned, 8900);
    let merged = [(&source, -96, EXPENSE), (&elsewhere, -25, EXPENSE)];
    let moved = [(&elsewhere, -25, EXPENSE)];
    for legs in [&merged[..], &moved[..]] {
        let correction = leg_correction(NEW_ADOPTION, "2026-11-03", legs);
        refuses(replace_legs(&owned, &correction), "legs.sources.facet");
    }

    // The retired original cannot be corrected again.
    let good = planned(&state, &plan);
    let corrected = admit(&state, &good).unwrap();
    let (again, adoption) = leg_correction(8910, "2026-11-04", &[(&source, -96, EXPENSE)]);
    refuses(
        CorrectionEngine::replace_legs(&corrected, id(8990), &again, &adoption),
        "active_recognition",
    );
    let identity = identity_correction(&corrected, OLD_PURCHASE, 8920);
    refuses(
        CorrectionEngine::correct_durable(&corrected, id(8930), &identity),
        "active_recognition",
    );

    // The original cannot be reversed a second time.
    refuses(
        AccountingAdapter::freeze(&plan.accounting, &corrected),
        ErrorClass::InvalidReference,
    );
    let replayed = invalidating(
        &corrected,
        plan.records.clone(),
        &plan.invalidations,
        good.batch,
    );
    rejected(&corrected, &replayed, "active_recognition");
}

// Leg corrections of a purchase that consumed its pending authorization: the
// replacement names the authorization as its pending adoption, and the same
// commit releases the retired purchase's consumption.
fn pending_correction(base: u32, day: &str, source: &SourceFacetBindingV1) -> LegCorrection {
    let mut correction = leg_correction(base, day, &[(source, -96, EXPENSE)]);
    correction.1.movement_mut().prior_pending = Some(id(AUTHORIZATION));
    correction
}

#[test]
fn cur_016_leg_pending_date_correction() {
    let state = authorized_card_purchase();
    assert!(RecognitionEngine::pending(&state).unwrap().is_empty());
    let source = binding_of(&state, CARD_PURCHASE);
    let correction = pending_correction(NEW_ADOPTION, "2026-11-02", &source);
    let plan = legs_ready(&state, &correction);
    let good = planned(&state, &plan);
    let corrected = admit(&state, &good).unwrap();
    // The authorization stays consumed, now by the replacement.
    assert!(RecognitionEngine::pending(&corrected).unwrap().is_empty());
    let AuthoritativeRecordV1::ActivityAdoption(new) = &corrected.records()[&id(NEW_ADOPTION)]
    else {
        panic!("the new adoption is retained")
    };
    assert_eq!(new.prior_pending(), Some(id(AUTHORIZATION)));
    assert_eq!(
        dated_postings(&corrected, CARD),
        vec![("2026-11-02".to_string(), amount(-96))]
    );
    // Replay through the earlier commit still shows the old purchase, which
    // consumed the authorization.
    assert_eq!(
        dated_postings(&state, CARD),
        vec![("2026-11-03".to_string(), amount(-96))]
    );
    old_purchase_kept(&state, &corrected);
    let AuthoritativeRecordV1::ActivityAdoption(old) = &corrected.records()[&id(OLD_ADOPTION)]
    else {
        panic!("the old adoption is retained")
    };
    assert_eq!(old.prior_pending(), Some(id(AUTHORIZATION)));

    // Without the authorization the replacement is refused, and replay
    // refuses a commit whose new adoption drops it.
    let mut dropped = correction.clone();
    dropped.1.movement_mut().prior_pending = None;
    refuses(replace_legs(&state, &dropped), "status.kind.prior_pending");
    let mut records = plan.records.clone();
    for record in &mut records {
        if let AuthoritativeRecordV1::ActivityAdoption(a) = record {
            a.movement_mut().prior_pending = None;
        }
    }
    refused_commit(
        &state,
        &invalidating(&state, records, &plan.invalidations, good.batch),
        "status.kind.prior_pending",
    );

    // The replacement is the live tip: a second leg correction takes the
    // consumption over again.
    let (again, adoption) = pending_correction(8910, "2026-11-03", &source);
    let again = currents_types::ledger::CorrectionV1 {
        active_recognition: recognition(NEW_ADOPTION + 3),
        ..again
    };
    let plan = match currents_domain::correction::CorrectionEngine::replace_legs(
        &corrected,
        id(8990),
        &again,
        &adoption,
    ) {
        Ok(currents_domain::correction::CorrectionPreviewV1::Ready(plan)) => *plan,
        other => panic!("expected a ready plan: {other:?}"),
    };
    let twice = admit(&corrected, &planned(&corrected, &plan)).unwrap();
    assert!(RecognitionEngine::pending(&twice).unwrap().is_empty());
}

#[test]
fn cur_016_leg_pending_second_consumer_refused() {
    let state = authorized_card_purchase();
    let source = binding_of(&state, CARD_PURCHASE);
    // A replacement cannot move the consumption to another authorization.
    let (state, other) = {
        let mut state = state;
        let other = dated(
            &mut state,
            8970,
            -96,
            "2026-11-04",
            ObservationKind::Movement,
        );
        (state, other)
    };
    let state = authorize(&state, other, 8980, "2026-11-04");
    let mut elsewhere = pending_correction(NEW_ADOPTION, "2026-11-02", &source);
    elsewhere.1.movement_mut().prior_pending = Some(id(8980));
    refuses(
        replace_legs(&state, &elsewhere),
        "status.kind.prior_pending",
    );

    let plan = legs_ready(
        &state,
        &pending_correction(NEW_ADOPTION, "2026-11-02", &source),
    );
    let corrected = admit(&state, &planned(&state, &plan)).unwrap();
    // A second purchase that names the consumed authorization is refused; it
    // may consume the other one.
    let mut later = corrected.clone();
    let fresh = dated(
        &mut later,
        8950,
        -96,
        "2026-11-04",
        ObservationKind::Movement,
    );
    let mut second = posted(fresh, 8960, EXPENSE);
    at(&mut second, "2026-11-04");
    second.legs[0].leg.account_id = account(CARD);
    second.terms_mut().postings[0].account_id = account(CARD);
    second.movement_mut().prior_pending = Some(id(AUTHORIZATION));
    refuses(
        RecognitionEngine::adopt(&later, &second),
        "status.kind.prior_pending",
    );
    second.movement_mut().prior_pending = Some(id(8980));
    RecognitionEngine::adopt(&later, &second).unwrap();
}
