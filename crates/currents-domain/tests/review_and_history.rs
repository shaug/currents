//! CUR-020 review and history: review dispositions, the record that
//! governs each target and the paged review query, and owner refund links
//! through the public association route, replay and audits. Each test
//! builds its state in memory and opens no service.
use ReviewDisposition::{Flagged, Reviewed, Unreviewed};
use ReviewItemV1::Recorded;
use currents_accounting::AccountingAdapter;
use currents_domain::{
    associations::IdentityEngine,
    audit_trail::AuditTrail,
    correction::{CorrectionEngine, CorrectionPreviewV1},
    position::PositionEngine,
    recognition::RecognitionEngine,
    reconciliation::ReconciliationEngine,
    refunds,
    review::ReviewEngine,
};
use currents_types::{
    accounting::NativeAccountMappingV1,
    amount::Amount,
    associations::{AssociationRequestV1, AssociationRevisionV1},
    errors::ErrorClass,
    evidence::{ObservationKind, RelationshipKind},
    ids::{AccountId, ClaimId, LegId, ObservationId, RecordId, UnitId},
    ledger::{
        AccountClass, CorrectionV1, DecisionKind, NormalSign, UnitCatalogV1, UnitDefinition,
        UnitKind,
    },
    queries::{AccountScope, ReviewFilterV1, ReviewItemV1, ReviewResponseV1, UnreviewedActivityV1},
    recognition::{ControlRoleV1, SourceFacetBindingV1},
    reconciliation::{ReconciliationKindV1, ReconciliationRequestV1},
    records::{AuthoritativeRecordV1, ReviewDisposition, ReviewRecordV1, RevisionV1},
    requests::ReviewDispositionV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
    time::{DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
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
use admission::{admit, decided, planned, refusal::refuses, refused, refused_commit};
#[path = "support/corrections.rs"]
#[allow(dead_code)]
mod corrections;
use corrections::*;

// A second card account in USD, and a card and an expense account in EUR.
const CARD_2: u32 = 95;
const EUR: u32 = 7000;
const EUR_CARD: u32 = 7010;
const EUR_EXPENSE: u32 = 7070;

// The movements' evidence numbers. Movement `n`'s leg is `n + 11` and its
// recognition `n + 13`.
const PURCHASE: u32 = 6100;
const REFUND_30: u32 = 6200;
const REFUND_50: u32 = 6300;
const REFUND_40: u32 = 6400;
const REFUND_50_01: u32 = 6500;
const REFUND_EUR: u32 = 6600;
const PURCHASE_20: u32 = 6700;
const PENDING_10: u32 = 6800;
const PURCHASE_30: u32 = 6900;

fn leg(n: u32) -> LegId {
    id(n + 11)
}
fn usd(cents: i128) -> Amount {
    Amount::new(cents, 2, id::<UnitId>(1)).unwrap()
}

/// Declare account `n` in EUR, as `declare_as` declares one in USD.
fn declare_eur(
    state: &mut DomainState,
    n: u32,
    class: AccountClass,
    sign: NormalSign,
    role: Option<ControlRoleV1>,
) {
    declare_as(state, n, class, sign, role);
    let Some(AuthoritativeRecordV1::AccountComponent(component)) =
        state.records_mut().get_mut(&id(n + 1))
    else {
        panic!("component missing")
    };
    component.unit_id = id(EUR);
    state.accounting_mut().unwrap().accounts.insert(
        account(n),
        NativeAccountMappingV1 {
            account_id: account(n),
            unit_id: id(EUR),
            account_class: class,
            path: format!("Currents:A{}", id::<RecordId>(n).uuid().simple()),
        },
    );
}

/// The card accounts and EUR, before any movement.
fn accounts() -> DomainState {
    let mut state = reinterpretable();
    let (liability, credit) = (AccountClass::Liability, NormalSign::Credit);
    declare_as(&mut state, CARD_2, liability, credit, None);
    let eur = UnitDefinition {
        id: id(EUR),
        exponent: 2,
        native_code: "EUR".into(),
        kind: UnitKind::Currency,
    };
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(EUR + 1),
            revision: RevisionV1::first(id(EUR + 1)),
            units: vec![eur.clone()],
        }));
    state.accounting_mut().unwrap().units.insert(eur.id, eur);
    declare_eur(&mut state, EUR_CARD, liability, credit, None);
    let expense = Some(ControlRoleV1::ExpenseFlow);
    let (class, sign) = (AccountClass::Expense, NormalSign::Debit);
    declare_eur(&mut state, EUR_EXPENSE, class, sign, expense);
    state
}

/// The source of movement `n`: `cents` hundredths of `unit` on 2026-11-05.
fn source(state: &mut DomainState, n: u32, cents: i128, unit: u32) -> SourceFacetBindingV1 {
    let mut binding = dated(state, n, 0, "2026-11-05", ObservationKind::Movement);
    binding.amount = Amount::new(cents, 2, id::<UnitId>(unit)).unwrap();
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records_mut().get_mut(&id(n + 1))
    else {
        panic!("parse product missing")
    };
    product.product.facets[0].amount = SourceValue::Known(binding.amount);
    binding
}

/// `state` after movement `n` of `cents` on account `on`, posted against
/// `counter`.
fn movement(state: &DomainState, n: u32, cents: i128, on: u32, counter: u32) -> DomainState {
    let mut state = state.clone();
    let unit = if on == EUR_CARD { EUR } else { 1 };
    let binding = source(&mut state, n, cents, unit);
    let mut request = posted(binding, n + 10, counter);
    at(&mut request, "2026-11-05");
    request.legs[0].leg.account_id = account(on);
    request.terms_mut().postings[0].account_id = account(on);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    admit(&state, &planned(&state, &plan)).unwrap()
}

/// A −80.00 USD purchase on the card; refunds of 30.00, 50.00, 40.00 and
/// 50.01 USD on the second card; a 25.00 EUR refund; a −20.00 USD purchase;
/// and a pending 10.00 USD movement on checking.
fn purchases() -> DomainState {
    let mut state = accounts();
    for (n, cents, on, counter) in [
        (PURCHASE, -8000, CARD, EXPENSE),
        (REFUND_30, 3000, CARD_2, EXPENSE),
        (REFUND_50, 5000, CARD_2, EXPENSE),
        (REFUND_40, 4000, CARD_2, EXPENSE),
        (REFUND_50_01, 5001, CARD_2, EXPENSE),
        (REFUND_EUR, 2500, EUR_CARD, EUR_EXPENSE),
        (PURCHASE_20, -2000, CARD, EXPENSE),
    ] {
        state = movement(&state, n, cents, on, counter);
    }
    let binding = source(&mut state, PENDING_10, 1000, 1);
    let request = pending(binding, PENDING_10 + 10);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    admit(&state, &planned(&state, &plan)).unwrap()
}

/// Revision `n` of a `Refund` family that links `refunds` to `purchase`: the
/// family's first revision, or the one after `prior`.
fn link(
    n: u32,
    purchase: u32,
    refunds: &[u32],
    prior: Option<&AssociationRevisionV1>,
) -> AssociationRequestV1 {
    let revision = match prior {
        Some(prior) => prior.revision.after(prior.id).unwrap(),
        None => RevisionV1::first(id(n)),
    };
    let legs = std::iter::once(purchase).chain(refunds.iter().copied());
    AssociationRequestV1 {
        revision: AssociationRevisionV1 {
            id: id(n),
            revision,
            kind: RelationshipKind::Refund,
            legs: legs.map(leg).collect(),
            allocations: vec![],
            captured_allocations: vec![],
            recognitions: vec![],
            residuals: vec![],
            superseded_adoptions: vec![],
            survivor: None,
            retired_recognitions: vec![],
            interpretation: interpretation(),
            governing_policy: governing(),
        },
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    }
}

/// Each of `refunds` linked to `purchase`.
fn links(purchase: u32, refunds: &[u32]) -> BTreeMap<LegId, LegId> {
    refunds.iter().map(|r| (leg(*r), leg(purchase))).collect()
}

/// The plan of `request`, which holds the revision alone and changes no
/// accounting.
fn ready(state: &DomainState, request: &AssociationRequestV1) -> DecisionPlan {
    let plan = IdentityEngine::associate(state, request).unwrap();
    let revision = AuthoritativeRecordV1::AssociationRevision(request.revision.clone());
    assert_eq!(plan.records, vec![revision]);
    assert!(plan.invalidations.is_empty());
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    plan
}

/// The native index's recognitions and reversals.
fn native(state: &DomainState) -> impl PartialEq + std::fmt::Debug {
    let index = state.accounting().unwrap();
    (index.recognitions.clone(), index.reversed.clone())
}

/// `purchases()` with the purchase linked to the 30.00 and 50.00 refunds.
fn linked() -> (DomainState, AssociationRevisionV1) {
    let state = purchases();
    let request = link(9100, PURCHASE, &[REFUND_30, REFUND_50], None);
    let plan = ready(&state, &request);
    let linked = admit(&state, &planned(&state, &plan)).unwrap();
    (linked, request.revision)
}

#[test]
fn cur_020_10_refund_link() {
    let before = purchases();
    assert!(refunds::linked(&before).is_empty());
    let (state, first) = linked();
    let expected = links(PURCHASE, &[REFUND_30, REFUND_50]);
    assert_eq!(refunds::linked(&state), expected);
    // The link moves no money: the native index is unchanged.
    assert_eq!(native(&state), native(&before));
    // A second revision swaps the 50.00 refund for the 40.00 one.
    let request = link(9101, PURCHASE, &[REFUND_30, REFUND_40], Some(&first));
    let plan = ready(&state, &request);
    let revised = admit(&state, &planned(&state, &plan)).unwrap();
    let expected = links(PURCHASE, &[REFUND_30, REFUND_40]);
    assert_eq!(refunds::linked(&revised), expected);
    assert_eq!(native(&revised), native(&before));
}

#[test]
fn cur_020_10_refund_link_refusals() {
    let state = purchases();
    let new = |purchase, refunds: &[u32]| {
        IdentityEngine::associate(&state, &link(9100, purchase, refunds, None))
    };
    // The refunds total 80.01.
    refuses(new(PURCHASE, &[REFUND_30, REFUND_50_01]), "revision.legs");
    // The purchase is an inflow.
    refuses(new(REFUND_30, &[REFUND_50]), "revision.legs");
    // A refund is in EUR.
    refuses(new(PURCHASE, &[REFUND_EUR]), "revision.legs");
    // A leg is listed twice.
    refuses(new(PURCHASE, &[REFUND_30, REFUND_30]), "revision.legs");
    // No refund is listed.
    refuses(new(PURCHASE, &[]), "revision.legs");
    // The pending movement's leg is not live.
    refuses(new(PURCHASE, &[PENDING_10]), "revision.legs");
    let mut request = link(9100, PURCHASE, &[REFUND_30], None);
    let AuthoritativeRecordV1::Recognition(refund) =
        &state.records()[&RecordId::from(recognition(REFUND_30 + 13))]
    else {
        panic!("the refund's recognition is retained")
    };
    request.recognitions = vec![refund.clone()];
    let refused = IdentityEngine::associate(&state, &request);
    refuses(refused, "recognitions");

    let (state, first) = linked();
    let other = |purchase, refunds: &[u32]| {
        IdentityEngine::associate(&state, &link(9200, purchase, refunds, None))
    };
    // A refund is already in another current family.
    refuses(other(PURCHASE_20, &[REFUND_30]), "revision.legs");
    // The purchase is already the purchase of another family.
    refuses(other(PURCHASE, &[REFUND_40]), "revision.legs");
    // The purchase is a refund in another family.
    refuses(other(REFUND_50, &[REFUND_40]), "revision.legs");
    // A second revision keeps the family's kind.
    let mut transfer = link(9101, PURCHASE, &[REFUND_30, REFUND_40], Some(&first));
    transfer.revision.kind = RelationshipKind::Transfer;
    let refused = IdentityEngine::associate(&state, &transfer);
    refuses(refused, "revision.kind");
}

/// A leg correction, revision `n`, that moves the purchase to 2026-11-06
/// with a new adoption from `n + 100`.
fn moved_purchase(state: &DomainState, n: u32) -> DecisionPlan {
    let binding = binding_of(state, PURCHASE);
    corrected_purchase(state, n, binding, "2026-11-06")
}

/// A leg correction, revision `n`, that replaces the purchase with a new
/// adoption from `n + 100` of `binding` on `day`.
fn corrected_purchase(
    state: &DomainState,
    n: u32,
    binding: SourceFacetBindingV1,
    day: &str,
) -> DecisionPlan {
    let mut adoption = posted(binding, n + 100, EXPENSE);
    adoption.legs[0].leg.account_id = account(CARD);
    adoption.terms_mut().postings[0].account_id = account(CARD);
    at(&mut adoption, day);
    let request = CorrectionV1 {
        active_recognition: recognition(PURCHASE + 13),
        replacement: vec![recognized(&adoption)],
        remapping: vec![],
        reason: "Correct the purchase".into(),
    };
    match CorrectionEngine::replace_legs(state, id(n), &request, &adoption) {
        Ok(CorrectionPreviewV1::Ready(plan)) => *plan,
        other => panic!("expected a ready plan: {other:?}"),
    }
}

#[test]
fn cur_020_10_correction_ignores_refund_link() {
    let (state, _) = linked();
    let plan = moved_purchase(&state, 9300);
    let corrected = admit(&state, &planned(&state, &plan)).unwrap();
    // The family names the retired purchase leg, so it links nothing.
    assert!(refunds::linked(&corrected).is_empty());
    assert_eq!(
        dated_postings(&corrected, CARD),
        vec![
            ("2026-11-05".to_string(), usd(-2000)),
            ("2026-11-06".to_string(), usd(-8000)),
        ]
    );
}

#[test]
fn cur_020_10_refund_link_replays() {
    // Admission replays each commit, which plans it again from the prior
    // state, and runs the recognition and association audits.
    let start = purchases();
    let first = link(9100, PURCHASE, &[REFUND_30, REFUND_50], None);
    let linked = admit(&start, &planned(&start, &ready(&start, &first))).unwrap();
    let second = link(
        9101,
        PURCHASE,
        &[REFUND_30, REFUND_40],
        Some(&first.revision),
    );
    let revised = admit(&linked, &planned(&linked, &ready(&linked, &second))).unwrap();
    let plan = moved_purchase(&revised, 9300);
    let corrected = admit(&revised, &planned(&revised, &plan)).unwrap();
    IdentityEngine::audit(&corrected).unwrap();
    AuditTrail::verified(&corrected).unwrap();
    // A link that breaks a rule does not replay.
    let over = link(9100, PURCHASE, &[REFUND_30, REFUND_50_01], None);
    let record = AuthoritativeRecordV1::AssociationRevision(over.revision);
    refused(&start, vec![record], "revision.legs");
}

#[test]
fn cur_020_refund_relinks_after_purchase_retires() {
    let (state, _) = linked();
    // A second purchase of 30.00 USD that the 30.00 refund would cover.
    let state = movement(&state, PURCHASE_30, -3000, CARD, EXPENSE);
    // While the first family's purchase is live, the 30.00 refund cannot
    // join a second family, and the refusal names the refund leg.
    let second = link(9200, PURCHASE_30, &[REFUND_30], None);
    let refused = refuses(IdentityEngine::associate(&state, &second), "revision.legs");
    assert_eq!(refused.affected_scope, vec![RecordId::from(leg(REFUND_30))]);
    // A correction retires the purchase leg and adopts a replacement.
    let plan = moved_purchase(&state, 9300);
    let replacement = plan
        .records
        .iter()
        .find_map(|record| match record {
            AuthoritativeRecordV1::FinancialLeg(leg) => Some(leg.id),
            _ => None,
        })
        .expect("the correction adopts a replacement leg");
    let corrected = admit(&state, &planned(&state, &plan)).unwrap();
    // The first family links nothing, so a new family links the same refund
    // to the replacement purchase leg.
    let mut request = link(9500, PURCHASE, &[REFUND_30], None);
    request.revision.legs[0] = replacement;
    let plan = ready(&corrected, &request);
    let relinked = admit(&corrected, &planned(&corrected, &plan)).unwrap();
    let expected = BTreeMap::from([(leg(REFUND_30), replacement)]);
    assert_eq!(refunds::linked(&relinked), expected);
}

/// Checking, the fixture's account.
const CHECKING: u32 = 10;

/// The basis at `state`'s commit, on 2026-11-30 by effective date.
fn read_basis(state: &DomainState) -> ReadBasis {
    serde_json::from_value(json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": state.through(),
        "effective_scope": {"start": null, "end": "2026-11-30", "basis": "Effective"},
        "evaluation_instant": "2026-12-01T00:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

fn on_day(day: &str) -> Option<currents_types::time::Date> {
    let TemporalValue::Date { civil, .. } = fixture::date(day) else {
        unreachable!()
    };
    Some(civil)
}

/// `state` after committing `plan` with one owner decision of `kind`.
fn commit(state: &DomainState, plan: &DecisionPlan, kind: DecisionKind) -> DomainState {
    admit(state, &decided(state, plan, kind)).unwrap()
}

/// A request that sets `disposition` on `targets`.
fn request(targets: &[RecordId], disposition: ReviewDisposition) -> ReviewDispositionV1 {
    ReviewDispositionV1 {
        targets: targets.to_vec(),
        disposition,
        reason: "synthetic review".into(),
    }
}

/// `state` after committing review `n`, which sets `disposition` on
/// `targets`.
fn review(
    state: &DomainState,
    n: u32,
    targets: &[RecordId],
    disposition: ReviewDisposition,
) -> DomainState {
    let plan = ReviewEngine::set(state, id(n), &request(targets, disposition)).unwrap();
    commit(state, &plan, DecisionKind::Review)
}

/// The plan of review records with no accounting effect, as a commit that
/// holds several would read.
fn reviews(records: Vec<ReviewRecordV1>) -> DecisionPlan {
    DecisionPlan {
        records: records
            .into_iter()
            .map(AuthoritativeRecordV1::Review)
            .collect(),
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "synthetic reviews".into(),
        }),
    }
}

fn filter(targets: &[RecordId], dispositions: &[ReviewDisposition]) -> ReviewFilterV1 {
    ReviewFilterV1 {
        targets: targets.to_vec(),
        dispositions: dispositions.to_vec(),
        page_cursor: None,
    }
}

fn query(state: &DomainState, filter: &ReviewFilterV1) -> ReviewResponseV1 {
    ReviewEngine::query(state, &read_basis(state), filter).unwrap()
}

/// An item's ID: a record's review ID, or an unreviewed leg's ID.
fn item_id(item: &ReviewItemV1) -> RecordId {
    match item {
        ReviewItemV1::Recorded(review) => review.id.into(),
        ReviewItemV1::Unreviewed(activity) => activity.leg.into(),
    }
}

/// The review record an item lists.
fn recorded(item: &ReviewItemV1) -> &ReviewRecordV1 {
    let ReviewItemV1::Recorded(review) = item else {
        panic!("a recorded item: {item:?}")
    };
    review
}

/// The IDs of the items `filter` selects at `state`, on one page.
fn listed(state: &DomainState, filter: &ReviewFilterV1) -> Vec<RecordId> {
    let response = query(state, filter);
    assert_eq!(response.next_cursor, None);
    response.items.iter().map(item_id).collect()
}

/// A posted purchase of 96 on checking as leg L, recognized from observation 200,
/// and an Activity claim on checking over November, each in its own commit.
fn purchase() -> (DomainState, LegId, ClaimId) {
    let mut state = fixture::monetary_state();
    let binding = fixture::evidence(&mut state, 200, -96, None);
    let adoption = fixture::posted(binding, 300, EXPENSE);
    let leg = adoption.legs[0].leg.id;
    let plan = RecognitionEngine::adopt(&state, &adoption).unwrap();
    let state = commit(&state, &plan, DecisionKind::Recognition);
    let claim = ReconciliationRequestV1 {
        kind: ReconciliationKindV1::Activity,
        scope: AccountScope {
            accounts: vec![id::<AccountId>(CHECKING)],
            components: vec![],
        },
        cutoffs: DateScope {
            start: on_day("2026-11-01"),
            end: on_day("2026-11-30"),
            basis: DateBasis::Effective,
        },
        evidence: vec![id(200)],
        exclusions: vec![],
        basis: read_basis(&state),
    };
    let plan = ReconciliationEngine::record(&state, &claim).unwrap();
    let [AuthoritativeRecordV1::ReconciliationClaim(claim)] = plan.records.as_slice() else {
        panic!("one claim")
    };
    let claim = claim.id;
    (
        commit(&state, &plan, DecisionKind::Reconciliation),
        leg,
        claim,
    )
}

/// What a review must leave alone: the leg's recognitions, the native
/// index's recognitions, checking's position and the claim's status and
/// applicability.
fn financial(state: &DomainState, leg: LegId, claim: ClaimId) -> String {
    let scope = AccountScope {
        accounts: vec![id(CHECKING)],
        components: vec![],
    };
    let mut position = PositionEngine::query(state, &read_basis(state), &scope).unwrap();
    position.basis.through_commit = Default::default();
    format!(
        "{:?}",
        (
            state.records().listing(leg).collect::<Vec<_>>(),
            &state.accounting().unwrap().recognitions,
            position,
            ReconciliationEngine::lifecycle(state, claim).unwrap(),
            ReconciliationEngine::applicability(state, claim).unwrap(),
        )
    )
}

#[test]
fn cur_020_1_review_has_no_financial_effect() {
    let (state, leg, claim) = purchase();
    let before = financial(&state, leg, claim);

    // A `Reviewed` disposition plans one review record, no invalidations
    // and no accounting effect.
    let plan = ReviewEngine::set(&state, id(9000), &request(&[leg.into()], Reviewed)).unwrap();
    assert_eq!(
        plan.records,
        vec![AuthoritativeRecordV1::Review(ReviewRecordV1 {
            id: id(9000),
            targets: vec![leg.into()],
            disposition: Reviewed,
            reason: "synthetic review".into(),
        })]
    );
    assert!(plan.invalidations.is_empty());
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    assert!(batch.operations.is_empty());

    // Neither it nor a later `Flagged` record changes the recognition, the
    // position or the claim.
    let reviewed = commit(&state, &plan, DecisionKind::Review);
    assert_eq!(financial(&reviewed, leg, claim), before);
    let flagged = review(&reviewed, 9001, &[leg.into()], Flagged);
    assert_eq!(financial(&flagged, leg, claim), before);
}

#[test]
fn cur_020_6_governing_disposition() {
    let (state, leg, claim) = purchase();
    let (leg, claim): (RecordId, RecordId) = (leg.into(), claim.into());

    // A later record governs, and the earlier one governs nothing.
    let state = review(&state, 9000, &[leg], Reviewed);
    assert_eq!(listed(&state, &filter(&[], &[])), [id::<RecordId>(9000)]);
    let state = review(&state, 9001, &[leg], Flagged);
    assert_eq!(listed(&state, &filter(&[], &[])), [id::<RecordId>(9001)]);
    assert_eq!(listed(&state, &filter(&[leg], &[Reviewed])), []);
    assert_eq!(listed(&state, &filter(&[leg], &[Flagged])), [id(9001)]);
    // So does a later `Unreviewed` record.
    let state = review(&state, 9002, &[leg], Unreviewed);
    assert_eq!(listed(&state, &filter(&[leg], &[])), [id::<RecordId>(9002)]);
    assert_eq!(listed(&state, &filter(&[], &[Flagged])), []);

    // A record that governs one of its targets is listed whole, sorted by
    // the smallest target it governs, and only for a filter that one
    // passes. Record 9003 governs only the claim once 9004 names the leg.
    let state = review(&state, 9003, &[leg, claim], Flagged);
    let state = review(&state, 9004, &[leg], Reviewed);
    let both = query(&state, &filter(&[], &[]));
    let mut expected = [(leg, 9004), (claim, 9003)];
    expected.sort();
    let ids: Vec<RecordId> = both.items.iter().map(item_id).collect();
    assert_eq!(ids, expected.map(|(_, n)| id::<RecordId>(n)));
    let whole = both.items.iter().map(recorded).find(|r| r.id == id(9003));
    assert_eq!(whole.unwrap().targets, [leg, claim]);
    assert_eq!(listed(&state, &filter(&[leg], &[Flagged])), []);
    assert_eq!(listed(&state, &filter(&[claim], &[])), [id(9003)]);
    assert_eq!(listed(&state, &filter(&[leg], &[])), [id(9004)]);

    // The request checks name the field, and the target when there is one.
    let set = |targets: &[RecordId], reason: &str| {
        let mut request = request(targets, Reviewed);
        request.reason = reason.into();
        ReviewEngine::set(&state, id(9100), &request)
    };
    let twice = refuses(set(&[leg, claim, leg], "ok"), "targets");
    assert_eq!(twice.affected_scope, [leg]);
    let missing = refuses(set(&[leg, id(9999)], "ok"), "targets");
    assert_eq!(missing.affected_scope, [id::<RecordId>(9999)]);
    assert!(refuses(set(&[], "ok"), "targets").affected_scope.is_empty());
    let many: Vec<RecordId> = (0..1_001).map(|n| id(20_000 + n)).collect();
    assert!(
        refuses(set(&many, "ok"), "targets")
            .affected_scope
            .is_empty()
    );
    refuses(set(&[leg], &"r".repeat(1_025)), "reason");
    set(&[leg], &"r".repeat(1_024)).unwrap();

    // Domain replay refuses a commit whose review records name one target
    // twice, in two records or in one.
    let record = |n: u32, targets: Vec<RecordId>| ReviewRecordV1 {
        id: id(n),
        targets,
        disposition: Reviewed,
        reason: "synthetic".into(),
    };
    for plan in [
        reviews(vec![
            record(9200, vec![leg]),
            record(9201, vec![claim, leg]),
        ]),
        reviews(vec![record(9200, vec![leg, leg])]),
    ] {
        let commit = decided(&state, &plan, DecisionKind::Review);
        refused_commit(&state, &commit, "targets");
    }
    let mut copy = state.clone();
    let commit = decided(
        &state,
        &reviews(vec![record(9200, vec![leg]), record(9201, vec![leg])]),
        DecisionKind::Review,
    );
    let error = currents_domain::ReplayEngine::apply(&mut copy, &commit.commit).unwrap_err();
    assert_eq!(
        (error.class, error.affected_scope),
        (ErrorClass::InvalidReference, vec![leg])
    );
}

#[test]
fn cur_020_7_review_paging() {
    let (state, leg, _) = purchase();
    // 501 records in one commit, each governing one target. Their target
    // order differs from their ID order.
    let records = (0..501)
        .map(|n| ReviewRecordV1 {
            id: id(30_000 + n),
            targets: vec![id(20_000 + (n * 7) % 501)],
            disposition: Reviewed,
            reason: "synthetic".into(),
        })
        .collect();
    let state = commit(&state, &reviews(records), DecisionKind::Review);

    // Following the cursors at one basis lists each record once, sorted by
    // target, and the last page answers no cursor.
    let all = filter(&[], &[Reviewed]);
    let first = query(&state, &all);
    assert_eq!(first.items.len(), 500);
    let cursor = first.next_cursor.clone().expect("a second page");
    let mut next = all.clone();
    next.page_cursor = Some(cursor.clone());
    let second = query(&state, &next);
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.next_cursor, None);
    let targets: Vec<RecordId> = (first.items.iter().chain(&second.items))
        .map(|item| recorded(item).targets[0])
        .collect();
    let expected: Vec<RecordId> = (0..501).map(|n| id(20_000 + n)).collect();
    assert_eq!(targets, expected);

    // A cursor fails with another filter, at another basis commit, or when
    // it does not decode.
    let mut other = filter(&[], &[]);
    other.page_cursor = Some(cursor.clone());
    let basis = read_basis(&state);
    refuses(ReviewEngine::query(&state, &basis, &other), "page_cursor");
    let later = review(&state, 9000, &[leg.into()], Flagged);
    refuses(
        ReviewEngine::query(&later, &read_basis(&later), &next),
        "page_cursor",
    );
    for garbled in ["zz", "7b7d", &cursor[..cursor.len() - 1]] {
        let mut bad = all.clone();
        bad.page_cursor = Some(garbled.into());
        refuses(ReviewEngine::query(&state, &basis, &bad), "page_cursor");
    }
    // The basis must be the state's own commit.
    refuses(
        ReviewEngine::query(&later, &basis, &all),
        ErrorClass::StaleBasis,
    );

    // A page ends before its records' targets pass 1,000, and holds at
    // least one record.
    let wide = |n: u32| ReviewRecordV1 {
        id: id(40_000 + n),
        targets: (0..600).map(|t| id(50_000 + n * 1_000 + t)).collect(),
        disposition: Flagged,
        reason: "synthetic".into(),
    };
    let state = commit(
        &state,
        &reviews(vec![wide(0), wide(1)]),
        DecisionKind::Review,
    );
    let flagged = filter(&[], &[Flagged]);
    let first = query(&state, &flagged);
    assert_eq!(first.items, [ReviewItemV1::Recorded(wide(0))]);
    let mut next = flagged.clone();
    next.page_cursor = first.next_cursor;
    let second = query(&state, &next);
    let expected = vec![ReviewItemV1::Recorded(wide(1))];
    assert_eq!((second.items, second.next_cursor), (expected, None));

    // Each page of 500 records whose 1,024-byte reasons JSON must escape
    // stays under the 1 MiB message limit, and the pages list them all.
    let escaped = (0..500)
        .map(|n| ReviewRecordV1 {
            id: id(60_000 + n),
            targets: vec![id(70_000 + n)],
            disposition: Unreviewed,
            reason: "\"\u{1}".repeat(512),
        })
        .collect();
    let state = commit(&state, &reviews(escaped), DecisionKind::Review);
    let unreviewed = filter(&[], &[Unreviewed]);
    let mut page = query(&state, &unreviewed);
    let mut listed = 0;
    loop {
        assert!(serde_json::to_vec(&page).unwrap().len() < 1_048_576);
        listed += page
            .items
            .iter()
            .filter(|i| matches!(i, Recorded(_)))
            .count();
        let Some(cursor) = page.next_cursor else {
            break;
        };
        let mut next = unreviewed.clone();
        next.page_cursor = Some(cursor);
        page = query(&state, &next);
    }
    assert_eq!(listed, 500);
}

/// The unreviewed item of `leg` at `state`.
fn unreviewed(state: &DomainState, leg: LegId) -> ReviewItemV1 {
    let leg = state.records().find(leg).expect("the leg is retained");
    ReviewItemV1::Unreviewed(UnreviewedActivityV1 {
        leg: leg.id,
        account: leg.account_id,
        amount: leg.movement,
        effective: leg.effective.clone(),
        posting: leg.posting.clone(),
    })
}

/// The unreviewed item of a leg of `cents` on the card on 2026-11-05.
fn card_item(leg: LegId, cents: i128) -> ReviewItemV1 {
    ReviewItemV1::Unreviewed(UnreviewedActivityV1 {
        leg,
        account: account(CARD),
        amount: usd(cents),
        effective: date("2026-11-05"),
        posting: date("2026-11-05"),
    })
}

/// Every page `filter` selects at `state`, following the cursors.
fn pages(state: &DomainState, filter: &ReviewFilterV1) -> Vec<ReviewResponseV1> {
    let mut pages = vec![query(state, filter)];
    while let Some(cursor) = pages.last().and_then(|p| p.next_cursor.clone()) {
        let mut next = filter.clone();
        next.page_cursor = Some(cursor);
        pages.push(query(state, &next));
    }
    pages
}

#[test]
fn cur_020_8_unreviewed_activity() {
    let state = purchases();
    // Each live leg is unreviewed activity, in leg ID order. The pending
    // movement's leg has no recognition yet, so it is not listed.
    let mut live = [
        PURCHASE,
        REFUND_30,
        REFUND_50,
        REFUND_40,
        REFUND_50_01,
        REFUND_EUR,
        PURCHASE_20,
    ]
    .map(leg);
    live.sort();
    let expected: Vec<_> = live.iter().map(|l| unreviewed(&state, *l)).collect();
    assert_eq!(
        unreviewed(&state, leg(PURCHASE)),
        card_item(leg(PURCHASE), -8000)
    );
    let all = query(&state, &filter(&[], &[]));
    assert_eq!((&all.items, &all.next_cursor), (&expected, &None));
    assert!(!listed(&state, &filter(&[], &[])).contains(&leg(PENDING_10).into()));

    // A filter on `Reviewed` omits them, and one on `Unreviewed` or on a
    // leg selects them.
    assert_eq!(listed(&state, &filter(&[], &[Reviewed])), []);
    assert_eq!(query(&state, &filter(&[], &[Unreviewed])).items, expected);
    let purchase: RecordId = leg(PURCHASE).into();
    let item = card_item(leg(PURCHASE), -8000);
    let selected = query(&state, &filter(&[purchase], &[])).items;
    assert_eq!(selected, std::slice::from_ref(&item));

    // A record that names the purchase's event and recognition, and not
    // its leg, leaves the leg unreviewed.
    let event = state.records().find(leg(PURCHASE)).unwrap().event_id.into();
    let recognized: RecordId = recognition(PURCHASE + 13).into();
    let state = review(&state, 9000, &[event, recognized], Reviewed);
    assert_eq!(query(&state, &filter(&[purchase], &[])).items, [item]);
    assert_eq!(listed(&state, &filter(&[], &[Reviewed])), [id(9000)]);

    // Two records that each govern 600 targets beside the seven legs. A
    // page ends before its targets pass 1,000, so no page holds both
    // records. Following the cursors lists each item once, in target
    // order, and a page mixes records and legs.
    let wide = |n: u32| ReviewRecordV1 {
        id: id(40_000 + n),
        targets: (0..600).map(|t| id(50_000 + n * 1_000 + t)).collect(),
        disposition: Flagged,
        reason: "synthetic".into(),
    };
    let state = commit(
        &state,
        &reviews(vec![wide(0), wide(1)]),
        DecisionKind::Review,
    );
    let mut order: Vec<(RecordId, RecordId)> = live.map(|l| (l.into(), l.into())).to_vec();
    order.push((event.min(recognized), id(9000)));
    for record in [wide(0), wide(1)] {
        let smallest = record.targets.iter().min().copied().unwrap();
        order.push((smallest, record.id.into()));
    }
    order.sort();
    let pages = pages(&state, &filter(&[], &[]));
    assert!(pages.len() >= 2);
    let ids: Vec<RecordId> = pages.iter().flat_map(|p| &p.items).map(item_id).collect();
    assert_eq!(ids, order.iter().map(|(_, id)| *id).collect::<Vec<_>>());
    assert!(pages.iter().any(|page| {
        let records = page.items.iter().filter(|i| matches!(i, Recorded(_)));
        (1..page.items.len()).contains(&records.count())
    }));
}

#[test]
fn cur_020_1_revised_amount_reopens() {
    let state = purchases();
    let old: RecordId = leg(PURCHASE).into();
    let mut state = review(&state, 9000, &[old], Reviewed);
    // The provider revises the purchase from -80.00 to -75.00 USD.
    let revised = source(&mut state, 9600, -7500, 1);
    let prior = state
        .records()
        .find::<ObservationId>(id(PURCHASE))
        .unwrap()
        .revision;
    let Some(AuthoritativeRecordV1::ObservationVersion(version)) =
        state.records_mut().get_mut(&id(9600))
    else {
        panic!("revised version missing")
    };
    version.revision = prior.after(id(PURCHASE)).unwrap();

    // The leg correction commits although a review record names the leg.
    let plan = corrected_purchase(&state, 9300, revised, "2026-11-05");
    let corrected = admit(&state, &planned(&state, &plan)).unwrap();
    let new = plan
        .records
        .iter()
        .find_map(|record| match record {
            AuthoritativeRecordV1::FinancialLeg(leg) => Some(leg.id),
            _ => None,
        })
        .expect("the correction adopts a replacement leg");

    // The corrected leg is unreviewed activity, and the old record still
    // governs the retired leg as `Reviewed`, unchanged.
    let items = query(&corrected, &filter(&[new.into()], &[])).items;
    assert_eq!(items, [card_item(new, -7500)]);
    assert_eq!(listed(&corrected, &filter(&[old], &[Reviewed])), [id(9000)]);
    assert_eq!(corrected.records()[&id(9000)], state.records()[&id(9000)]);
    assert!(!listed(&corrected, &filter(&[], &[Unreviewed])).contains(&old));
}

#[test]
fn cur_020_8_replacement_ignores_reviews() {
    // A review record flags the old opening's leg, which a segment
    // replacement retires.
    let opening_leg: RecordId = id(701);
    let state = anchored();
    assert!(state.records().find(id::<LegId>(701)).is_some());
    let mut state = review(&state, 9000, &[opening_leg], Flagged);
    let request = replacement(&mut state, 3400, "2026-10-30", &[(-100, "2026-10-31")]);

    // The replacement commits, and the record still governs the retired
    // leg, unchanged.
    let plan = corrections::ready(&state, &request);
    let replaced = admit(&state, &planned(&state, &plan)).unwrap();
    let governing = listed(&replaced, &filter(&[opening_leg], &[]));
    assert_eq!(governing, [id(9000)]);
    assert_eq!(replaced.records()[&id(9000)], state.records()[&id(9000)]);
}
