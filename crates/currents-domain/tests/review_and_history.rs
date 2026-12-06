//! CUR-020 review and history: owner refund links, through the public
//! association route, replay and audits. Each test builds its state in
//! memory and opens no service.
use currents_domain::{
    associations::IdentityEngine,
    audit_trail::AuditTrail,
    correction::{CorrectionEngine, CorrectionPreviewV1},
    recognition::RecognitionEngine,
    refunds,
};
use currents_types::{
    accounting::NativeAccountMappingV1,
    amount::Amount,
    associations::{AssociationRequestV1, AssociationRevisionV1},
    evidence::{ObservationKind, RelationshipKind},
    ids::{LegId, RecordId, UnitId},
    ledger::{AccountClass, CorrectionV1, NormalSign, UnitCatalogV1, UnitDefinition, UnitKind},
    recognition::{ControlRoleV1, SourceFacetBindingV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan},
    state::DomainState,
    time::SourceValue,
};
use std::collections::BTreeMap;
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::{admit, planned, refusal::refuses, refused};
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
    let mut adoption = posted(binding_of(state, PURCHASE), n + 100, EXPENSE);
    adoption.legs[0].leg.account_id = account(CARD);
    adoption.terms_mut().postings[0].account_id = account(CARD);
    at(&mut adoption, "2026-11-06");
    let request = CorrectionV1 {
        active_recognition: recognition(PURCHASE + 13),
        replacement: vec![recognized(&adoption)],
        remapping: vec![],
        reason: "Correct the purchase's date".into(),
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
