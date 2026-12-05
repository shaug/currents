//! Segment replacement through the public preview, replay and C05 adapter:
//! an earlier opening and backfilled activity replace an account's segment.
use currents_accounting::AccountingAdapter;
use currents_domain::{
    associations::IdentityEngine,
    catalog::CatalogEngine,
    dependents::OrganizationQuestionV1,
    recognition::RecognitionEngine,
    segments::{SegmentEngine, SegmentPreviewV1},
};
use currents_types::segments::{SegmentReplacementV1, TransferJoinV1};
use currents_types::{
    accounting::{
        AccountingBatchV1, AccountingExpectationsV1, FrozenEntryV1, FrozenNativeOperationV1,
    },
    associations::AssociationRequestV1,
    errors::ErrorClass,
    evidence::{EvidenceAllocationV1, ObservationKind},
    ids::{Count, LegId, RecordId, ReemissionId, UnitId},
    ledger::RecognitionV1,
    organization::OrganizationKindV1,
    planning::{CivilDateV1, ForecastStartingPositionV1},
    recognition::{ControlRoleV1, SourceFacetBindingV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    results::AccountingIntent,
    state::DomainState,
    time::{SourceValue, TemporalValue},
};
use std::collections::BTreeSet;
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
#[path = "support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
#[path = "support/transfers.rs"]
mod transfers;
use admission::{admit, invalidating, planned, refused_commit, rejected};
#[path = "support/refusal.rs"]
mod refusal;
use refusal::{Refusal, refuses};

#[path = "support/corrections.rs"]
#[allow(dead_code)]
mod corrections;
use corrections::*;
const OLD_OPENING: u32 = 703;
/// A batch with changed operations, its counts and digests bound again so
/// only the operations themselves differ.
fn rebound(mut batch: AccountingBatchV1) -> AccountingBatchV1 {
    let count = Count(batch.operations.len() as u64);
    batch.result_expectations = AccountingExpectationsV1 {
        native_operation_count: count,
        financial_entry_count: count,
    };
    batch.decision_digest = AccountingAdapter::prebinding_digest(&batch).unwrap();
    for op in &mut batch.operations {
        if let FrozenNativeOperationV1::Entry(e) = op {
            e.generated_document = batch.decision_digest;
        }
    }
    batch
}

#[test]
fn cur_016_1_replacement_proves_old_boundary() {
    let mut state = anchored();
    let request = replacement(&mut state, 3400, "2026-10-30", &[(-100, "2026-10-31")]);
    let plan = ready(&state, &request);
    let AccountingIntent::Corrections(corrections) = &plan.accounting else {
        panic!("a replacement retires the old opening")
    };
    let [correction] = corrections.as_slice() else {
        panic!("a replacement retires the old opening")
    };
    assert_eq!(correction.active_recognition, recognition(OLD_OPENING));
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let entries: Vec<_> = batch
        .operations
        .iter()
        .map(|op| match op {
            FrozenNativeOperationV1::Entry(e) => e,
            other => panic!("unexpected native operation {other:?}"),
        })
        .collect();
    let [reversal, opening, backfill] = entries.as_slice() else {
        panic!("one reversal, one opening and one backfill: {entries:?}")
    };
    assert_eq!(reversal.recognition_id, recognition(OLD_OPENING));
    assert!(reversal.reverses.is_some());
    assert_eq!(reversal.booking_date, "2026-11-01");
    assert_eq!(reversal.value_date, "2026-11-01");
    assert_eq!(on_account(reversal, 10), amount(-3300));
    assert_eq!(on_account(reversal, EQUITY), amount(3300));
    assert_eq!(opening.recognition_id, recognition(3013));
    assert!(opening.reverses.is_none());
    assert_eq!(
        (opening.booking_date.as_str(), opening.value_date.as_str()),
        ("2026-10-30", "2026-10-30")
    );
    assert_eq!(on_account(opening, 10), amount(3400));
    assert_eq!(backfill.recognition_id, recognition(3113));
    assert_eq!(
        (backfill.booking_date.as_str(), backfill.value_date.as_str()),
        ("2026-10-31", "2026-10-31")
    );
    assert_eq!(on_account(backfill, 10), amount(-100));
    assert_eq!(on_account(backfill, EXPENSE), amount(100));
    let segment = successor(&plan);
    assert_eq!(segment.id, id(3017));
    assert_eq!(segment.prior_segment, Some(id(OLD_SEGMENT)));
    assert_eq!(segment.opening, recognition(3013));
    assert_eq!(segment.included_activity, [recognition(3113)]);
    assert_eq!(segment.replacement_closure, [recognition(OLD_OPENING)]);
    assert_eq!(
        segment
            .approved_accounts
            .iter()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([account(10), account(EQUITY), account(EXPENSE)])
    );
}

#[test]
fn cur_016_1_unresolved_residual_blocks_without_plug() {
    let mut state = anchored();
    let request = replacement(&mut state, 3400, "2026-10-30", &[(-90, "2026-10-31")]);
    let before = snapshot(&state);
    let balances_before = balances(&state);
    assert_eq!(
        SegmentEngine::replace(&state, &request).unwrap(),
        SegmentPreviewV1::UnresolvedResidual(amount(10))
    );
    assert_eq!(snapshot(&state), before);
    assert_eq!(balances(&state), balances_before);
    assert_eq!(balances(&state)[&account(EQUITY)], amount(-3300));
}

#[test]
fn cur_016_anchor_correction_at_same_boundary() {
    let mut state = anchored();
    let request = replacement(&mut state, 3300, "2026-11-01", &[]);
    let plan = ready(&state, &request);
    assert!(successor(&plan).included_activity.is_empty());
    let replaced = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balances(&replaced)[&account(10)], amount(3300));

    let mut state = anchored();
    let request = replacement(&mut state, 3250, "2026-11-01", &[]);
    assert_eq!(
        SegmentEngine::replace(&state, &request).unwrap(),
        SegmentPreviewV1::UnresolvedResidual(amount(-50))
    );
}

#[test]
fn cur_016_2_overlapping_active_segments_rejected() {
    let mut state = anchored();
    let request = replacement(&mut state, 3400, "2026-10-30", &[(-100, "2026-10-31")]);
    let other = replacement_from(
        &mut state,
        4000,
        3500,
        "2026-10-29",
        &[(-200, "2026-10-30")],
    );
    let plan = ready(&state, &request);
    let other_plan = ready(&state, &other);
    let first = planned(&state, &plan);
    let replaced = admit(&state, &first).unwrap();

    // The replaced segment is no longer active: a second replacement is refused.
    let before = snapshot(&replaced);
    refuses(SegmentEngine::replace(&replaced, &other), "prior_segment");
    assert_eq!(snapshot(&replaced), before);
    // History cannot add a second successor to the same prior segment.
    let fork = invalidating(
        &replaced,
        other_plan.records.clone(),
        &other_plan.invalidations,
        AccountingAdapter::freeze(&other_plan.accounting, &state).unwrap(),
    );
    refused_commit(&replaced, &fork, "prior_segment");

    // A successor that names itself as its prior segment.
    let mut own = request.clone();
    own.opening.opening_mut().segment_id = id(OLD_SEGMENT);
    let before = snapshot(&state);
    refuses(
        SegmentEngine::replace(&state, &own),
        "opening.status.kind.segment_id",
    );
    assert_eq!(snapshot(&state), before);
    let mut records = plan.records.clone();
    for record in &mut records {
        if let AuthoritativeRecordV1::AccountingSegment(s) = record {
            s.prior_segment = Some(s.id);
        }
    }
    refused_commit(
        &state,
        &invalidating(&state, records, &plan.invalidations, first.batch.clone()),
        ErrorClass::IncompleteBasis,
    );

    // A commit that would leave two active segments for account A.
    let mut records = plan.records.clone();
    let mut second = successor(&plan).clone();
    second.id = id(3999);
    second.prior_segment = None;
    records.push(AuthoritativeRecordV1::AccountingSegment(second));
    refused_commit(
        &state,
        &invalidating(&state, records, &plan.invalidations, first.batch.clone()),
        "records",
    );
    assert_eq!(snapshot(&state), before);
}

#[test]
fn cur_016_replacement_rejects_bad_drafts() {
    let refuse = |refusal: Refusal,
                  change: &dyn Fn(&mut DomainState, &mut SegmentReplacementV1)| {
        let mut state = anchored();
        let mut request = replacement(&mut state, 3400, "2026-10-30", &[(-100, "2026-10-31")]);
        ready(&state, &request);
        change(&mut state, &mut request);
        let before = snapshot(&state);
        refuses(SegmentEngine::replace(&state, &request), refusal);
        assert_eq!(snapshot(&state), before);
    };
    // Backfill dated after the old cutoff, or at the new one.
    for day in ["2026-11-02", "2026-10-30"] {
        refuse("backfill.movements".into(), &|state, request| {
            *request = replacement(state, 3400, "2026-10-30", &[(-100, day)]);
        });
    }
    // Moving the opening to a later cutoff is outside this leaf.
    refuse("opening.status.kind.cutoff".into(), &|state, request| {
        *request = replacement(state, 3200, "2026-11-02", &[]);
    });
    // Backfill in another unit.
    refuse("amount".into(), &|_, request| {
        let other = id::<UnitId>(2);
        let draft = &mut request.movements_mut().movements[0];
        let leg = &mut draft.legs[0];
        leg.leg.movement = in_unit(leg.leg.movement, other);
        leg.leg.allocations[0].amount = in_unit(leg.leg.allocations[0].amount, other);
        leg.sources[0].amount = in_unit(leg.sources[0].amount, other);
        for posting in &mut draft.terms_mut().postings {
            posting.amount = in_unit(posting.amount, other);
        }
    });
    // Backfill whose movement evidence is not retained.
    refuse(ErrorClass::IncompleteBasis.into(), &|state, _| {
        state.records_mut().remove(&id(3100));
        state.records_mut().remove(&id(3101));
    });
    // Approved accounts must be exactly the accounts the plan touches.
    refuse("approved_accounts".into(), &|_, request| {
        request.approved_accounts.retain(|a| *a != account(EXPENSE));
    });
    refuse("approved_accounts".into(), &|_, request| {
        request.approved_accounts.push(account(40))
    });
}

#[test]
fn cur_016_replay_readmits_only_the_exact_plan() {
    let mut state = anchored();
    let request = replacement(&mut state, 3400, "2026-10-30", &[(-100, "2026-10-31")]);
    let plan = ready(&state, &request);
    let good = planned(&state, &plan);
    let replaced = admit(&state, &good).unwrap();
    for kept in [id(OLD_SEGMENT), id(OLD_OPENING), id(700)] {
        assert_eq!(
            serde_json::to_vec(&replaced.records()[&kept]).unwrap(),
            serde_json::to_vec(&state.records()[&kept]).unwrap()
        );
    }
    let index = replaced.accounting().unwrap();
    assert!(index.reversed.contains(&recognition(OLD_OPENING)));
    let totals = balances(&replaced);
    assert_eq!(totals[&account(10)], amount(3300));
    assert_eq!(totals[&account(EQUITY)], amount(-3400));
    assert_eq!(totals[&account(EXPENSE)], amount(100));

    // A changed amount in the typed records.
    let mut records = plan.records.clone();
    for record in &mut records {
        if let AuthoritativeRecordV1::Recognition(r) = record
            && r.id == recognition(3113)
        {
            r.postings[0].amount = shifted(r.postings[0].amount, -1);
            r.postings[1].amount = shifted(r.postings[1].amount, 1);
        }
    }
    refused_commit(
        &state,
        &invalidating(&state, records, &plan.invalidations, good.batch.clone()),
        "legs",
    );

    // Native operations that differ from the plan derived again. The adapter
    // itself refuses each one, and so does the whole replay.
    let native = |batch: AccountingBatchV1| {
        let batch = rebound(batch);
        refuses(
            AccountingAdapter::verify_correspondence(&good.commit, &batch, index, state.records()),
            ErrorClass::InvalidReference,
        );
        rejected(
            &state,
            &invalidating(&state, plan.records.clone(), &plan.invalidations, batch),
            ErrorClass::InvalidReference,
        );
    };
    let mut missing = good.batch.clone();
    missing.operations.remove(0);
    native(missing);
    let mut extra = good.batch.clone();
    let Some(FrozenNativeOperationV1::Entry(mut copy)) = extra.operations.last().cloned() else {
        panic!("backfill entry missing")
    };
    copy.key.push_str("/extra");
    extra.operations.push(FrozenNativeOperationV1::Entry(copy));
    native(extra);
    let mut reordered = good.batch.clone();
    reordered.operations.swap(1, 2);
    native(reordered);
}

#[test]
fn cur_016_replacement_refuses_cross_account_and_dependents() {
    // A backfill that is a transfer to a second external account.
    let mut state = anchored();
    let mut external = catalog();
    external.revision_id = id(62);
    external.catalog.account_id = account(60);
    external.catalog.component_id = id(61);
    external.ownership.account_id = account(60);
    let plan = CatalogEngine::set(&state, &external).unwrap();
    apply(&mut state, &plan);
    let index = state.accounting_mut().unwrap();
    let mut mapping = index.accounts[&account(10)].clone();
    mapping.account_id = account(60);
    mapping.path = format!("Currents:A{}", id::<RecordId>(60).uuid().simple());
    index.accounts.insert(account(60), mapping);
    let mut request = replacement(&mut state, 3400, "2026-10-30", &[(-100, "2026-10-31")]);
    let source = dated(
        &mut state,
        3300,
        100,
        "2026-10-31",
        ObservationKind::Movement,
    );
    let draft = &mut request.movements_mut().movements[0];
    let mut leg = draft.legs[0].clone();
    leg.leg.id = id::<LegId>(3310);
    leg.leg.account_id = account(60);
    leg.leg.movement = amount(100);
    leg.leg.allocations = vec![EvidenceAllocationV1 {
        observation: source.observation,
        facet: source.facet,
        amount: amount(100),
    }];
    leg.sources = vec![source];
    draft.event.legs.push(leg.leg.id);
    draft.legs.push(leg);
    draft.terms_mut().postings[1].account_id = account(60);
    request.approved_accounts = vec![account(10), account(EQUITY), account(60)];
    let before = snapshot(&state);
    refuses(
        SegmentEngine::replace(&state, &request),
        ErrorClass::UnsupportedVersion,
    );
    assert_eq!(snapshot(&state), before);

    // An organization record, review record or forecast run that names the
    // account, the old opening or one of its legs.
    let TemporalValue::Date { civil, .. } = date("2026-11-02") else {
        panic!("civil date")
    };
    let mut dependents = vec![];
    if let AuthoritativeRecordV1::Organization(mut organization) = fixture_record("Organization") {
        organization.id = id(3402);
        organization.revision.identity = organization.id;
        organization.kind = OrganizationKindV1::Note {
            targets: vec![id(OLD_OPENING)],
        };
        dependents.push(AuthoritativeRecordV1::Organization(organization));
    }
    if let AuthoritativeRecordV1::Review(mut review) = fixture_record("Review") {
        review.id = id(3403);
        review.targets = vec![id(701)];
        dependents.push(AuthoritativeRecordV1::Review(review));
    }
    if let AuthoritativeRecordV1::ForecastRun(mut run) = fixture_record("ForecastRun") {
        run.id = id(3404);
        run.expanded_inputs
            .starting_positions
            .push(ForecastStartingPositionV1 {
                account: account(10),
                as_of: CivilDateV1(civil),
                amount: SourceValue::Absent,
                selected_basis: vec![],
                inclusion_map: vec![],
            });
        dependents.push(AuthoritativeRecordV1::ForecastRun(run));
    }
    assert_eq!(dependents.len(), 3);
    for dependent in dependents {
        let mut state = anchored();
        let request = replacement(&mut state, 3400, "2026-10-30", &[(-100, "2026-10-31")]);
        ready(&state, &request);
        state.records_mut().insert(dependent);
        let before = snapshot(&state);
        refuses(
            SegmentEngine::replace(&state, &request),
            ErrorClass::UnsupportedVersion,
        );
        assert_eq!(snapshot(&state), before);
    }
}

const OTHER: u32 = 70;
const FAMILY: u32 = 1650;
const RECEIPT: u32 = 1610;

fn associated(state: &DomainState, request: &AssociationRequestV1) -> DomainState {
    let plan = IdentityEngine::associate(state, request).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}
fn with_transfer() -> DomainState {
    let mut state = anchored();
    for (n, role) in [
        (C, None),
        (OTHER, None),
        (CLEARING, Some(ControlRoleV1::Clearing)),
    ] {
        declare(&mut state, n, role);
    }
    let rows = transfers::cross_account_rows();
    let capture = association_fixtures::retained_relationships(&mut state, 1500, rows.clone());
    let both = transfers::clearing_family(capture, &rows, 1600, &[(10, 0), (C, 1)]);
    refuses(
        IdentityEngine::associate(&state, &both),
        ErrorClass::IncompleteBasis,
    );
    associated(
        &state,
        &transfers::clearing_family(capture, &rows, 1600, &[(C, 1)]),
    )
}
/// A's earlier opening of `opening` USD at 2026-10-30 and its 2026-10-31
/// send of 1,000 USD to clearing, which joins C's transfer family.
fn cross_account(state: &mut DomainState, opening: i128) -> SegmentReplacementV1 {
    let mut request = replacement(state, opening, "2026-10-30", &[(-1000, "2026-10-31")]);
    request.movements_mut().movements[0].terms_mut().postings[1].account_id = account(CLEARING);
    request.approved_accounts = vec![account(10), account(EQUITY), account(CLEARING), account(C)];
    request.movements_mut().transfers = vec![TransferJoinV1 {
        revision: id(3500),
        prior_revision: id(FAMILY),
        leg: id::<LegId>(3111),
        source: transfers::row_fact(id(1501), "send-a"),
    }];
    request.movements_mut().reemissions = vec![transfers::reemission(state, RECEIPT, 3600)];
    request
}
#[test]
fn cur_016_1_cross_account_backfill() {
    let mut state = with_transfer();
    let request = cross_account(&mut state, 4300);
    let plan = ready(&state, &request);
    let joined = revision(&plan);
    assert_eq!(
        joined.revision,
        RevisionV1 {
            identity: id(FAMILY),
            version: 2,
            prior: Some(id(FAMILY)),
        }
    );
    assert_eq!(joined.legs, [id::<LegId>(1601), id::<LegId>(3111)]);
    assert_eq!(joined.retired_recognitions, [recognition(RECEIPT)]);
    assert_eq!(joined.recognitions, [recognition(3610), recognition(3113)]);
    assert_eq!(joined.residuals, [amount(0)]);
    let edge = joined.captured_allocations.last().unwrap();
    assert_eq!(edge.source, transfers::row_fact(id(1501), "send-a"));
    assert_eq!(
        (edge.leg, edge.allocated),
        (id::<LegId>(3111), amount(-1000))
    );
    let segment = successor(&plan);
    assert_eq!(
        segment.replacement_closure,
        [recognition(OLD_OPENING), recognition(RECEIPT)]
    );
    assert!(segment.approved_accounts.contains(&account(C)));

    // The receipt is reversed once and issued again, after the replacement.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let entries: Vec<_> = batch
        .operations
        .iter()
        .map(|op| match op {
            FrozenNativeOperationV1::Entry(e) => (e.recognition_id, e.reverses.is_some()),
            other => panic!("unexpected native operation {other:?}"),
        })
        .collect();
    assert_eq!(
        entries,
        [
            (recognition(OLD_OPENING), true),
            (recognition(3013), false),
            (recognition(3113), false),
            (recognition(RECEIPT), true),
            (recognition(3610), false),
        ]
    );
    let replaced = admit(&state, &planned(&state, &plan)).unwrap();
    let index = replaced.accounting().unwrap();
    let [original] = state.accounting().unwrap().recognitions[&recognition(RECEIPT)].as_slice()
    else {
        panic!("one native receipt entry")
    };
    let [again] = index.recognitions[&recognition(3610)].as_slice() else {
        panic!("one native re-emission")
    };
    assert_eq!(
        (&again.booking_date, &again.value_date),
        (&original.booking_date, &original.value_date)
    );
    let economics = |e: &FrozenEntryV1| {
        e.postings
            .iter()
            .map(|p| {
                let mut posting = p.original.clone();
                posting.id = id(1);
                (posting, p.native_coefficient.clone(), p.path.clone())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(economics(again), economics(original));
    assert_eq!(dated_postings(&replaced, C), dated_postings(&state, C));
    assert_eq!(balances(&replaced)[&account(10)], amount(3300));
    assert_eq!(balances(&state)[&account(CLEARING)], amount(-1000));
    assert_eq!(balances(&replaced)[&account(CLEARING)], amount(0));
}

#[test]
fn cur_016_1_post_cutoff_activity_untouched() {
    let mut state = with_transfer();
    let source = dated(
        &mut state,
        1800,
        -50,
        "2026-11-03",
        ObservationKind::Movement,
    );
    let mut purchase = posted(source, 1810, EXPENSE);
    at(&mut purchase, "2026-11-03");
    let plan = RecognitionEngine::adopt(&state, &purchase).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let later = transfers::clearing_family(
        id(1501),
        &transfers::cross_account_rows(),
        1700,
        &[(10, 2), (C, 3)],
    );
    let mut state = associated(&state, &later);
    let kept = [recognition(1813), recognition(1710), recognition(1711)];

    let request = cross_account(&mut state, 4300);
    let replaced = admit(&state, &planned(&state, &ready(&state, &request))).unwrap();
    let index = replaced.accounting().unwrap();
    for id in kept {
        assert!(index.recognitions.contains_key(&id) && !index.reversed.contains(&id));
        assert_eq!(
            replaced.records()[&RecordId::from(id)],
            state.records()[&RecordId::from(id)]
        );
    }

    // A closure that names the purchase or the later transfer is refused.
    for (original, base, extra) in [
        (1813, 3700, Some(EXPENSE)),
        (1710, 3800, None),
        (1711, 3900, None),
    ] {
        let mut named = request.clone();
        named
            .movements_mut()
            .reemissions
            .push(transfers::reemission(&state, original, base));
        named.approved_accounts.extend(extra.map(account));
        let before = snapshot(&state);
        refuses(
            SegmentEngine::replace(&state, &named),
            "backfill.reemissions",
        );
        assert_eq!(snapshot(&state), before);
    }
    // So is joining the backfilled send to the later transfer instead.
    let mut later_family = request.clone();
    later_family.movements_mut().transfers[0].prior_revision = id(1750);
    later_family.movements_mut().reemissions = vec![
        transfers::reemission(&state, 1710, 3700),
        transfers::reemission(&state, 1711, 3800),
    ];
    let refused = SegmentEngine::replace(&state, &later_family).unwrap_err();
    assert_eq!(
        refused.field.as_ref().map(|f| f.as_str()),
        Some("backfill.transfers")
    );
}

/// A replacement at 2026-10-30 whose new opening includes `included` and
/// whose backfill takes each of `backfill` on 2026-10-31.
fn moving(
    state: &mut DomainState,
    included: Vec<SourceFacetBindingV1>,
    backfill: &[&SourceFacetBindingV1],
) -> SegmentReplacementV1 {
    let mut request = replacement(state, 3360, "2026-10-30", &[]);
    request.opening.opening_mut().included_activity = included;
    request.movements_mut().movements = (0u32..)
        .zip(backfill)
        .map(|(i, source)| {
            let mut movement = posted((*source).clone(), 3110 + 20 * i, EXPENSE);
            at(&mut movement, "2026-10-31");
            movement
        })
        .collect();
    request.approved_accounts.push(account(EXPENSE));
    request
}

#[test]
fn cur_016_1_old_inclusion_map_moves() {
    // The old opening included a 40 USD fact on 2026-10-29 and a 60 USD fact
    // on 2026-10-31. A new opening at 2026-10-30 includes the first; the
    // second becomes a backfill.
    let mut state = anchored_with(&[(1900, -40, "2026-10-29"), (1920, -60, "2026-10-31")]);
    let early = binding_of(&state, 1900);
    let late = binding_of(&state, 1920);
    let request = moving(&mut state, vec![early.clone()], &[&late]);
    let plan = ready(&state, &request);
    let replaced = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balances(&replaced)[&account(10)], amount(3300));

    let fresh = dated(
        &mut state,
        1940,
        -60,
        "2026-10-31",
        ObservationKind::Movement,
    );
    // Each case, and the field its refusal names. The new opening's own
    // inclusion map holds each fact once.
    let backfill = "backfill.movements";
    let cases = [
        (
            "drops the early fact",
            moving(&mut state, vec![], &[&late]),
            backfill,
        ),
        (
            "drops the late fact",
            moving(&mut state, vec![early.clone()], &[&fresh]),
            backfill,
        ),
        (
            "repeats the early fact",
            moving(&mut state, vec![early.clone(), early.clone()], &[&late]),
            "status.kind.included_activity",
        ),
        (
            "repeats the late fact",
            moving(&mut state, vec![early.clone()], &[&late, &late]),
            backfill,
        ),
        (
            "backfills a fact the old opening did not include twice",
            moving(&mut state, vec![early.clone()], &[&late, &fresh, &fresh]),
            backfill,
        ),
    ];
    for (name, request, field) in cases {
        let before = snapshot(&state);
        let refused = SegmentEngine::replace(&state, &request).unwrap_err();
        assert_eq!(
            refused.field.as_ref().map(|f| f.as_str()),
            Some(field),
            "{name}: {refused:?}"
        );
        assert_eq!(snapshot(&state), before);
    }
}

#[test]
fn cur_016_1_partial_or_changed_reemission_refused() {
    let refuse = |refusal: Refusal, change: &dyn Fn(&DomainState, &mut SegmentReplacementV1)| {
        let mut state = with_transfer();
        let mut request = cross_account(&mut state, 4300);
        ready(&state, &request);
        change(&state, &mut request);
        let before = snapshot(&state);
        refuses(SegmentEngine::replace(&state, &request), refusal);
        assert_eq!(snapshot(&state), before);
    };
    fn again(request: &mut SegmentReplacementV1) -> &mut RecognitionV1 {
        &mut request.movements_mut().reemissions[0].replacement
    }
    // Changed amount.
    refuse(ErrorClass::UnsupportedVersion.into(), &|_, request| {
        let postings = &mut again(request).postings;
        postings[0].amount = shifted(postings[0].amount, 1);
        postings[1].amount = shifted(postings[1].amount, -1);
    });
    // Changed date.
    refuse(ErrorClass::UnsupportedVersion.into(), &|_, request| {
        for posting in &mut again(request).postings {
            posting.effective = date("2026-11-03");
        }
    });
    // Changed account.
    refuse(ErrorClass::UnsupportedVersion.into(), &|_, request| {
        again(request).postings[0].account_id = account(OTHER);
        request.approved_accounts.push(account(OTHER));
    });
    // Only some postings.
    refuse(ErrorClass::UnsupportedVersion.into(), &|_, request| {
        again(request).postings.pop();
    });
    // Approved accounts without C.
    refuse("approved_accounts".into(), &|_, request| {
        request.approved_accounts.retain(|a| *a != account(C));
    });
    // The transfer named twice.
    refuse("backfill.reemissions".into(), &|state, request| {
        request
            .movements_mut()
            .reemissions
            .push(transfers::reemission(state, RECEIPT, 3700));
    });
    // The transfer left out.
    refuse("backfill.reemissions".into(), &|_, request| {
        request.movements_mut().reemissions.clear();
        request.approved_accounts.retain(|a| *a != account(C));
    });
    // The send's relationship evidence, not the request, places it in a family.
    // Evidence from another transfer.
    refuse("backfill.transfers".into(), &|_, request| {
        request.movements_mut().transfers[0].source = transfers::row_fact(id(1501), "later-send-a");
    });
    // The counterpart's own evidence.
    refuse("backfill.transfers".into(), &|_, request| {
        request.movements_mut().transfers[0].source = transfers::row_fact(id(1501), "receipt-c");
    });

    // A family that holds only C's later receipt is not the send's family,
    // even though it uses the same clearing account.
    let state = with_transfer();
    let rows = transfers::cross_account_rows();
    let unrelated = transfers::clearing_family(id(1501), &rows, 1700, &[(C, 3)]);
    let mut state = associated(&state, &unrelated);
    let mut request = cross_account(&mut state, 4300);
    request.movements_mut().transfers[0].prior_revision = id(1750);
    request.movements_mut().reemissions = vec![transfers::reemission(&state, 1710, 3700)];
    let before = snapshot(&state);
    refuses(
        SegmentEngine::replace(&state, &request),
        "backfill.transfers",
    );
    assert_eq!(snapshot(&state), before);
}

#[test]
fn cur_016_reemission_refuses_held_posting_ids() {
    let mut state = with_transfer();
    let mut request = cross_account(&mut state, 4300);
    ready(&state, &request);
    // The re-emission's ID is a posting ID the accounting index holds.
    let held = state
        .records()
        .find(recognition(OLD_OPENING))
        .unwrap()
        .postings[0]
        .id;
    request.movements_mut().reemissions[0].id = ReemissionId::new(held.uuid()).unwrap();
    let before = snapshot(&state);
    refuses(
        SegmentEngine::replace(&state, &request),
        "backfill.reemissions",
    );
    assert_eq!(snapshot(&state), before);
}

#[test]
fn cur_016_1_cross_account_residual_blocks() {
    let mut state = with_transfer();
    let request = cross_account(&mut state, 4290);
    let before = snapshot(&state);
    let balances_before = balances(&state);
    assert_eq!(
        SegmentEngine::replace(&state, &request).unwrap(),
        SegmentPreviewV1::UnresolvedResidual(amount(-10))
    );
    assert_eq!(snapshot(&state), before);
    assert_eq!(balances(&state), balances_before);
    assert_eq!(balances(&state)[&account(10)], amount(3300));
    assert_eq!(balances(&state)[&account(C)], amount(1000));
}

#[test]
fn cur_016_1_cross_account_replay() {
    let mut state = with_transfer();
    let request = cross_account(&mut state, 4300);
    let plan = ready(&state, &request);
    let good = planned(&state, &plan);
    let family_bytes = serde_json::to_vec(&state.records()[&id(FAMILY)]).unwrap();
    let replaced = admit(&state, &good).unwrap();
    assert_eq!(
        serde_json::to_vec(&replaced.records()[&id(FAMILY)]).unwrap(),
        family_bytes
    );
    IdentityEngine::audit(&replaced).unwrap();

    // Native history that reverses the receipt twice.
    let mut twice = good.batch.clone();
    let position = twice
        .operations
        .iter()
        .position(|op| {
            matches!(op, FrozenNativeOperationV1::Entry(e)
                if e.recognition_id == recognition(RECEIPT) && e.reverses.is_some())
        })
        .unwrap();
    let FrozenNativeOperationV1::Entry(mut repeat) = twice.operations[position].clone() else {
        panic!("reversal entry")
    };
    repeat.key.push_str("/again");
    twice
        .operations
        .insert(position + 1, FrozenNativeOperationV1::Entry(repeat));
    rejected(
        &state,
        &invalidating(
            &state,
            plan.records.clone(),
            &plan.invalidations,
            rebound(twice),
        ),
        ErrorClass::InvalidReference,
    );

    // Native history that issues the receipt to another counterpart.
    let mut other = good.batch.clone();
    for op in &mut other.operations {
        if let FrozenNativeOperationV1::Entry(e) = op
            && e.recognition_id == recognition(3610)
        {
            let posting = &mut e.postings[0];
            assert_eq!(posting.original.account_id, account(C));
            posting.original.account_id = account(OTHER);
            posting.path = format!("Currents:A{}", id::<RecordId>(OTHER).uuid().simple());
        }
    }
    let other = rebound(other);
    let index = replaced.accounting().unwrap();
    refuses(
        AccountingAdapter::verify_correspondence(&good.commit, &other, index, state.records()),
        ErrorClass::InvalidReference,
    );
    rejected(
        &state,
        &invalidating(&state, plan.records.clone(), &plan.invalidations, other),
        ErrorClass::InvalidReference,
    );

    // Domain history whose new revision or re-emission link differs.
    let mut residual = plan.records.clone();
    for record in &mut residual {
        if let AuthoritativeRecordV1::AssociationRevision(r) = record {
            r.residuals = vec![amount(-1000)];
        }
    }
    let mut unlinked = plan.records.clone();
    unlinked.retain(|r| !matches!(r, AuthoritativeRecordV1::SegmentReemission(_)));
    for (records, field) in [(residual, "records"), (unlinked, "backfill.reemissions")] {
        refused_commit(
            &state,
            &invalidating(&state, records, &plan.invalidations, good.batch.clone()),
            field,
        );
    }
}

const N1: u32 = 4011;
const N2: u32 = 4012;
const OLD_LEG: u32 = 701;
const C_LEG: u32 = 1601;

#[test]
fn cur_016_claims_outside_change_stay_current() {
    let mut state = with_transfer();
    let request = cross_account(&mut state, 4300);
    let state = holding(&state, claims());
    let plan = ready(&state, &request);
    assert!(plan.invalidations.contains(&id(K1)));
    assert!(!plan.invalidations.contains(&id(K2)));
    assert!(!plan.invalidations.contains(&id(K3)));
    let replaced = admit(&state, &planned(&state, &plan)).unwrap();
    assert!(replaced.claim_invalidated(id(K1)));
    for kept in [K2, K3] {
        assert!(!replaced.claim_invalidated(id(kept)));
        assert_eq!(replaced.records()[&id(kept)], state.records()[&id(kept)]);
    }
}

#[test]
fn cur_016_organization_on_stable_leg_survives() {
    let mut state = with_transfer();
    let request = cross_account(&mut state, 4300);
    let state = recorded(&state, vec![note(N1, id(C_LEG))]);
    let plan = ready(&state, &request);
    assert!(!plan.invalidations.contains(&id(N1)));
    let replaced = admit(&state, &planned(&state, &plan)).unwrap();
    assert!(!replaced.invalidated().contains_key(&id(N1)));
    assert_eq!(
        serde_json::to_vec(&replaced.records()[&id(N1)]).unwrap(),
        serde_json::to_vec(&state.records()[&id(N1)]).unwrap()
    );
    // The leg N1 targets is in the family's new revision.
    assert!(revision(&plan).legs.contains(&id::<LegId>(C_LEG)));
}

#[test]
fn cur_016_organization_on_retired_leg_asks_owner() {
    let mut state = with_transfer();
    let request = cross_account(&mut state, 4300);
    let state = recorded(&state, vec![note(N1, id(C_LEG)), note(N2, id(OLD_LEG))]);
    let before = snapshot(&state);
    assert_eq!(
        SegmentEngine::replace(&state, &request).unwrap(),
        SegmentPreviewV1::NeedsOrganizationDecision(vec![OrganizationQuestionV1 {
            record: id(N2),
            leg: id::<LegId>(OLD_LEG),
        }])
    );
    assert_eq!(snapshot(&state), before);
}

/// A replacement of the anchored opening with `count` backfill movements of
/// -1 USD on 2026-10-31 and a new opening at 2026-10-30 that reconciles them.
fn many_backfills(state: &mut DomainState, count: usize) -> SegmentReplacementV1 {
    let opening = 3300 + i128::try_from(count).unwrap();
    replacement_from(
        state,
        100_000,
        opening,
        "2026-10-30",
        &vec![(-1, "2026-10-31"); count],
    )
}

#[test]
fn cur_016_4_20001_operations_fail_visibly() {
    // The old opening's reversal, the new opening and 19,999 backfills.
    let mut state = anchored();
    let request = many_backfills(&mut state, 19_999);
    let before = snapshot(&state);
    let heads = state.accounting().unwrap().prefix.clone();
    assert_eq!(
        SegmentEngine::replace(&state, &request).unwrap(),
        SegmentPreviewV1::TooLarge {
            operations: 20_001,
            limit: 20_000,
        }
    );
    assert_eq!(snapshot(&state), before);
    assert_eq!(state.accounting().unwrap().prefix, heads);

    // One movement fewer fits the closure limit, so the preview goes on to
    // check the drafts and refuses the first one, moved to another account.
    let mut fits = request;
    fits.movements_mut().movements.pop();
    fits.movements_mut().movements[0].legs[0].leg.account_id = account(EQUITY);
    assert_eq!(
        SegmentEngine::replace(&state, &fits).unwrap_err().class,
        ErrorClass::UnsupportedVersion
    );
}

#[test]
fn cur_016_4_commit_record_limit() {
    // Each draft adds its event, leg, adoption and recognition; the commit
    // also holds the successor segment and the frozen manifest. 4,998
    // backfills fill the 20,000-record commit limit to 19,998 records.
    let mut state = anchored();
    let request = many_backfills(&mut state, 4_998);
    let plan = ready(&state, &request);
    assert_eq!(plan.records.len() + 1, 19_998);
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    assert_eq!(batch.operations.len(), 5_000);

    // One more backfill adds four records and passes the limit, though its
    // 5,001 native operations fit one closure.
    let mut state = anchored();
    let request = many_backfills(&mut state, 4_999);
    let before = snapshot(&state);
    assert_eq!(
        SegmentEngine::replace(&state, &request).unwrap(),
        SegmentPreviewV1::TooManyRecords {
            records: 20_002,
            limit: 20_000,
        }
    );
    assert_eq!(snapshot(&state), before);
}
