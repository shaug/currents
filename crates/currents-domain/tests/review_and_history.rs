//! CUR-020 review and history: review dispositions, the record that
//! governs each target, the paged review query and its leg filters, the
//! filtered and paged history register, owner refund links through the
//! public association route, replay and audits, and the spending, income
//! and cash-flow reports. CUR-037: the leg values that register and inbox
//! items hold. Each test builds its state in memory and opens no service.
use ReviewDisposition::{Flagged, Reviewed, Unreviewed};
use ReviewItemV1::Recorded;
use currents_accounting::AccountingAdapter;
use currents_domain::{
    associations::IdentityEngine,
    audit_trail::AuditTrail,
    catalog::CatalogEngine,
    correction::{CorrectionEngine, CorrectionPreviewV1},
    history::HistoryEngine,
    manual::ManualEngine,
    organization::{OrganizationEngine, ResolvedFieldV1},
    position::PositionEngine,
    recognition::RecognitionEngine,
    reconciliation::ReconciliationEngine,
    refunds,
    reports::ReportEngine,
    review::ReviewEngine,
    rules::RuleEvaluator,
};
use currents_types::{
    accounting::NativeAccountMappingV1,
    amount::Amount,
    associations::{AssociationRequestV1, AssociationRevisionV1},
    errors::ErrorClass,
    evidence::{
        BalanceKindV1, CoverageStatus, CoverageV1, ImportReceiptV1, ImportResult, ObservationKind,
        RelationshipKind, ReportedFieldV1, SourceAliasV1, SourceIdentityV1,
    },
    ids::{AccountId, ClaimId, ComponentId, Fraction, LegId, ObservationId, RecordId, UnitId},
    ledger::{
        AccountClass, AuthorityKind, CorrectionV1, DecisionKind, NormalSign, UnitCatalogV1,
        UnitDefinition, UnitKind,
    },
    manual::ManualPositionV1,
    organization::{
        CategoryPortionV1, LegValueRequestV1, LegValueV1, LegValuesV1, OrganizationAssignmentV1,
        OrganizationChangeV1, OrganizationFieldV1, OrganizationKindV1, OrganizationRecordV1,
        OrganizationTierV1, OrganizationValueV1, OverrideActionV1, ResolvedValueV1,
        RuleDefinitionV1, RuleScopeV1, ValueChangeV1,
    },
    planning::CivilDateV1,
    policy::PolicyReferenceV1,
    queries::{
        AccountScope, HistoryFilterV1, HistoryListingV1, HistoryResponseV1, IncompleteBucketV1,
        MissingInputV1, OwnershipEffectV1, PositionResponseV1, RefundDatingV1, ReportAmountBasisV1,
        ReportGroupV1, ReportGroupingV1, ReportKindV1, ReportMonthV1, ReportRequestV1,
        ReportResponseV1, ReportRowV1, ReviewFilterV1, ReviewItemV1, ReviewResponseV1,
        TrendSummaryV1, UnreviewedActivityV1,
    },
    recognition::{ControlRoleV1, SourceFacetBindingV1},
    reconciliation::{ReconciliationKindV1, ReconciliationRequestV1},
    records::{AuthoritativeRecordV1, ReviewDisposition, ReviewRecordV1, RevisionV1},
    requests::ReviewDispositionV1,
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
use admission::{admit, decided, planned, refusal::refuses, refused, refused_commit, unposted};
#[path = "support/corrections.rs"]
#[allow(dead_code)]
mod corrections;
use corrections::*;
#[path = "support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;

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
    source_on(state, n, cents, unit, "2026-11-05")
}

/// The source of movement `n`: `cents` hundredths of `unit` on `day`.
fn source_on(
    state: &mut DomainState,
    n: u32,
    cents: i128,
    unit: u32,
    day: &str,
) -> SourceFacetBindingV1 {
    let mut binding = dated(state, n, 0, day, ObservationKind::Movement);
    binding.amount = Amount::new(cents, 2, id::<UnitId>(unit)).unwrap();
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records_mut().get_mut(&id(n + 1))
    else {
        panic!("parse product missing")
    };
    product.product.facets[0].amount = SourceValue::Known(binding.amount);
    binding
}

/// `state` after movement `n` of `cents` on account `on` on 2026-11-05,
/// posted against `counter`.
fn movement(state: &DomainState, n: u32, cents: i128, on: u32, counter: u32) -> DomainState {
    described(state, n, cents, on, counter, "2026-11-05", None)
}

/// `state` after movement `n` of `cents` on account `on` on `day`, posted
/// against `counter`, whose source reports `description` when given.
fn described(
    state: &DomainState,
    n: u32,
    cents: i128,
    on: u32,
    counter: u32,
    day: &str,
    description: Option<SourceValue<String>>,
) -> DomainState {
    let mut state = state.clone();
    let unit = if on == EUR_CARD { EUR } else { 1 };
    let binding = source_on(&mut state, n, cents, unit, day);
    if let Some(value) = description {
        let Some(AuthoritativeRecordV1::ObservationVersion(observation)) =
            state.records_mut().get_mut(&id(n))
        else {
            panic!("observation missing")
        };
        observation.reported_fields.push(ReportedFieldV1 {
            name: "description".into(),
            value,
        });
    }
    let mut request = posted(binding, n + 10, counter);
    at(&mut request, day);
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
        new_counterparty: false,
        min_amount: None,
        suspected_duplicate: false,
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

// The history register's accounts beside `accounts()`: COVERED, whose
// catalog aliases the synthetic source.
const COVERED: u32 = 85;
// Party P, categories Groceries and Household, and tags Travel and Flights
// (under Travel).
const P: u32 = 610;
const GROCERIES: u32 = 611;
const HOUSEHOLD: u32 = 612;
const TRAVEL: u32 = 613;
const FLIGHTS: u32 = 614;
// The register's movements on CARD: a −100.00 USD split, a −50.00 USD
// tagged purchase and a −20.00 USD purchase from P, each on 2026-11-05.
const SPLIT: u32 = 6000;
const TAGGED: u32 = 6020;
const FROM_P: u32 = 6040;
// The first evidence number of the bulk movements on CARD_2, which step by
// 20.
const BULK: u32 = 100_000;

/// The synthetic source every fixture observation comes from.
fn synthetic() -> SourceIdentityV1 {
    SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: id(102),
        device_id: None,
    }
}

/// `accounts()` with COVERED, an asset account whose catalog aliases the
/// synthetic source.
fn registered() -> DomainState {
    let mut state = accounts();
    aliased(&mut state, COVERED, "covered", Fraction::ONE);
    state
}

/// Declare asset account `n`, owned at `share`, whose catalog aliases the
/// synthetic source's `original_id`.
fn aliased(state: &mut DomainState, n: u32, original_id: &str, share: Fraction) {
    let mut request = fixture::catalog();
    request.revision_id = id(n + 2);
    request.catalog.component_id = id(n + 1);
    request.catalog.account_id = account(n);
    request.ownership.account_id = account(n);
    request.ownership.share = share;
    request.catalog.aliases = vec![SourceAliasV1 {
        source: synthetic(),
        original_id: original_id.into(),
    }];
    let plan = CatalogEngine::set(state, &request).unwrap();
    fixture::apply(state, &plan);
    state.accounting_mut().unwrap().accounts.insert(
        account(n),
        NativeAccountMappingV1 {
            account_id: account(n),
            unit_id: id(1),
            account_class: AccountClass::Asset,
            path: format!("Currents:A{}", id::<RecordId>(n).uuid().simple()),
        },
    );
}

/// `state` after one commit that recognizes one event with a −1 USD leg on
/// CARD_2 for each `(n, effective)`, against the expense account. Leg `n`
/// is movement `n`'s, and an absent date is unknown. One recognition keeps
/// the commit cheap to admit.
fn bulk(state: &DomainState, movements: &[(u32, Option<String>)]) -> DomainState {
    bulk_on(state, CARD_2, -1, movements)
}

/// `bulk` with a leg of `value` whole USD on account `on` for each movement.
fn bulk_on(
    state: &DomainState,
    on: u32,
    value: i128,
    movements: &[(u32, Option<String>)],
) -> DomainState {
    let mut state = state.clone();
    let bindings: Vec<_> = movements
        .iter()
        .map(|(n, _)| {
            dated(
                &mut state,
                *n,
                value,
                "2026-11-05",
                ObservationKind::Movement,
            )
        })
        .collect();
    let first = movements[0].0;
    let mut request = posted(bindings[0].clone(), first + 10, EXPENSE);
    let template = request.legs[0].clone();
    request.legs.clear();
    for ((n, day), binding) in movements.iter().zip(bindings) {
        let mut adopted = template.clone();
        adopted.leg.id = leg(*n);
        adopted.leg.account_id = account(on);
        adopted.leg.movement = binding.amount;
        adopted.leg.allocations[0].observation = binding.observation;
        adopted.leg.allocations[0].amount = binding.amount;
        adopted.leg.effective = match day {
            Some(day) => fixture::date(day),
            None => {
                serde_json::from_value(json!({"kind":"Unknown","original_text":"later"})).unwrap()
            }
        };
        adopted.sources = vec![binding];
        request.legs.push(adopted);
    }
    request.event.legs = request.legs.iter().map(|l| l.leg.id).collect();
    let total = fixture::amount(value * i128::try_from(movements.len()).unwrap());
    let postings = &mut request.terms_mut().postings;
    postings[0].account_id = account(on);
    postings[0].amount = total;
    postings[1].amount = total.checked_neg().unwrap();
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    commit(&state, &plan, DecisionKind::Recognition)
}

/// `state` after committing the owner's organization `change`.
fn organized(state: &DomainState, change: OrganizationChangeV1) -> DomainState {
    let preview = OrganizationEngine::set(state, &change, AuthorityKind::Owner, None).unwrap();
    commit(state, &preview.plan, DecisionKind::Organization)
}

/// The owner's `value` for `field` on movement `n`'s leg.
fn valued(field: OrganizationFieldV1, n: u32, value: LegValueV1) -> LegValueRequestV1 {
    LegValueRequestV1 {
        field,
        legs: vec![leg(n)],
        change: ValueChangeV1::Set {
            value,
            action: OverrideActionV1::Replace,
        },
        adopts: None,
    }
}

/// Definition `n` of `kind` named `text`.
fn define(n: u32, kind: OrganizationKindV1, text: &str) -> OrganizationRecordV1 {
    OrganizationRecordV1 {
        id: id(n),
        revision: RevisionV1::first(id(n)),
        kind,
        text: text.into(),
    }
}

/// Import receipt `n` from the synthetic source, committed, reporting
/// coverage of `start` through `end` by effective date with `status`.
fn imported(
    state: &DomainState,
    n: u32,
    start: &str,
    end: &str,
    status: CoverageStatus,
) -> DomainState {
    let reported = vec![CoverageV1 {
        scope: DateScope {
            start: Some(civil(start)),
            end: Some(civil(end)),
            basis: DateBasis::Effective,
        },
        status,
    }];
    let receipt = ImportReceiptV1 {
        id: id(n),
        source: synthetic(),
        adapter_version: "synthetic-file/1".into(),
        parser_version: "1".into(),
        requested_coverage: reported.clone(),
        reported_coverage: reported,
        received_time: serde_json::from_value(json!("2026-12-01T00:00:00Z")).unwrap(),
        result: ImportResult::Complete,
        cursor: SourceValue::Absent,
        contents: vec![],
    };
    let plan = DecisionPlan {
        records: vec![AuthoritativeRecordV1::ImportReceipt(receipt)],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Import a statement".into(),
        }),
    };
    commit(state, &plan, DecisionKind::Interpretation)
}

/// A filter on `accounts` from `start` through `end` by effective date.
fn register(accounts: &[u32], start: Option<&str>, end: Option<&str>) -> HistoryFilterV1 {
    HistoryFilterV1 {
        accounts: accounts.iter().map(|n| account(*n)).collect(),
        ..listing(HistoryListingV1::Legs, &[], start, end)
    }
}

/// A `listing` filter on the components of `accounts` from `start` through
/// `end` by effective date.
fn listing(
    listing: HistoryListingV1,
    accounts: &[u32],
    start: Option<&str>,
    end: Option<&str>,
) -> HistoryFilterV1 {
    HistoryFilterV1 {
        listing,
        accounts: vec![],
        components: accounts.iter().map(|n| component(*n)).collect(),
        parties: vec![],
        categories: vec![],
        tags: vec![],
        dates: DateScope {
            start: start.map(civil),
            end: end.map(civil),
            basis: DateBasis::Effective,
        },
        page_cursor: None,
    }
}

fn history(state: &DomainState, filter: &HistoryFilterV1) -> HistoryResponseV1 {
    HistoryEngine::query(state, &read_basis(state), filter).unwrap()
}

/// Every page of `filter` at `state`, following the cursors.
fn history_pages(state: &DomainState, filter: &HistoryFilterV1) -> Vec<HistoryResponseV1> {
    let mut pages = vec![history(state, filter)];
    while let Some(cursor) = pages.last().unwrap().next_cursor.clone() {
        let mut next = filter.clone();
        next.page_cursor = Some(cursor);
        pages.push(history(state, &next));
    }
    pages
}

/// The values of a leg with no party, category or tags whose source
/// reports no description.
fn unknown_values() -> LegValuesV1 {
    LegValuesV1 {
        party: ResolvedValueV1::Unknown,
        category: ResolvedValueV1::Unknown,
        tags: ResolvedValueV1::Unknown,
        description: SourceValue::Missing,
    }
}

/// The unreviewed item of `leg` at `state`, which holds no organization
/// and no description.
fn unreviewed(state: &DomainState, leg: LegId) -> ReviewItemV1 {
    let leg = state.records().find(leg).expect("the leg is retained");
    ReviewItemV1::Unreviewed(Box::new(UnreviewedActivityV1 {
        leg: leg.id,
        account: leg.account_id,
        amount: leg.movement,
        effective: leg.effective.clone(),
        posting: leg.posting.clone(),
        values: unknown_values(),
    }))
}

/// The unreviewed item of a leg of `cents` on the card on 2026-11-05.
fn card_item(leg: LegId, cents: i128) -> ReviewItemV1 {
    ReviewItemV1::Unreviewed(Box::new(UnreviewedActivityV1 {
        leg,
        account: account(CARD),
        amount: usd(cents),
        effective: date("2026-11-05"),
        posting: date("2026-11-05"),
        values: unknown_values(),
    }))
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

/// The legs and amounts a page lists, dated legs first.
fn listed_legs(page: &HistoryResponseV1) -> Vec<(LegId, SourceValue<Amount>)> {
    (page.items.iter().chain(&page.unknown_date_bucket))
        .map(|item| (item.leg, item.amount.clone()))
        .collect()
}

#[test]
fn cur_020_4_scoped_history() {
    // 1,201 dated movements on CARD_2 in three commits: 499 in October and
    // 702 in November, with dates out of leg ID order.
    let day = |i: u32| match i {
        0..499 => format!("2026-10-{:02}", 1 + (i * 7) % 31),
        _ => format!("2026-11-{:02}", 1 + (i * 11) % 30),
    };
    let mut state = registered();
    for chunk in (0..1_201u32).collect::<Vec<_>>().chunks(401) {
        let movements: Vec<_> = chunk
            .iter()
            .map(|&i| (BULK + i * 20, Some(day(i))))
            .collect();
        state = bulk(&state, &movements);
    }

    // Three pages of 500, 500 and 201 at the query's basis list each leg
    // once, by date and then leg ID.
    let all = register(&[CARD_2], None, None);
    let before = history_pages(&state, &all);
    let sizes: Vec<usize> = before.iter().map(|p| p.items.len()).collect();
    assert_eq!(sizes, [500, 500, 201]);
    assert!(before.iter().all(|p| p.basis == read_basis(&state)));
    let keys: Vec<(String, LegId)> = (before.iter().flat_map(|p| &p.items))
        .map(|item| (format!("{:?}", item.effective), item.leg))
        .collect();
    let mut expected: Vec<(String, LegId)> = (0..1_201u32)
        .map(|i| (format!("{:?}", fixture::date(&day(i))), leg(BULK + i * 20)))
        .collect();
    expected.sort();
    assert_eq!(keys, expected);
    assert!(before.iter().all(|p| p.unknown_date_bucket.is_empty()));

    // A commit after the first page, which adds an earlier leg and two legs
    // with unknown dates, moves no later page at that basis. The later state
    // refuses the first basis and its cursor.
    let at_first = state.clone();
    let later = bulk(
        &state,
        &[
            (BULK + 30_000, Some("2026-09-01".into())),
            (BULK + 30_020, None),
            (BULK + 30_040, None),
        ],
    );
    assert_eq!(history_pages(&at_first, &all), before);
    let mut second = all.clone();
    second.page_cursor = before[0].next_cursor.clone();
    refuses(
        HistoryEngine::query(&later, &read_basis(&at_first), &second),
        ErrorClass::StaleBasis,
    );
    refuses(
        HistoryEngine::query(&later, &read_basis(&later), &second),
        "page_cursor",
    );

    // Legs with no effective date pass every other filter and follow the
    // dated legs in the unknown-date bucket: 499 October legs and 2
    // unknown-date legs fill one page and spill one bucket leg onto the
    // next.
    let state = later;
    let october = register(&[CARD_2], Some("2026-10-01"), Some("2026-10-31"));
    let october_pages = history_pages(&state, &october);
    let shape: Vec<(usize, usize)> = october_pages
        .iter()
        .map(|p| (p.items.len(), p.unknown_date_bucket.len()))
        .collect();
    assert_eq!(shape, [(499, 1), (0, 1)]);
    let bucket: Vec<LegId> = (october_pages.iter().flat_map(|p| &p.unknown_date_bucket))
        .map(|item| item.leg)
        .collect();
    assert_eq!(bucket, [leg(BULK + 30_020), leg(BULK + 30_040)]);

    // A −100.00 USD leg split −60.00 to Groceries and −40.00 to Household,
    // a −50.00 USD leg tagged Travel and its child Flights, and a −20.00 USD
    // leg from P, all on CARD.
    let mut state = organized(
        &state,
        OrganizationChangeV1 {
            records: vec![
                define(P, OrganizationKindV1::Party, "Corner Market"),
                define(
                    GROCERIES,
                    OrganizationKindV1::Category { parent: None },
                    "Groceries",
                ),
                define(
                    HOUSEHOLD,
                    OrganizationKindV1::Category { parent: None },
                    "Household",
                ),
                define(TRAVEL, OrganizationKindV1::Tag { parent: None }, "Travel"),
                define(
                    FLIGHTS,
                    OrganizationKindV1::Tag {
                        parent: Some(id(TRAVEL)),
                    },
                    "Flights",
                ),
            ],
            values: vec![],
        },
    );
    for (n, cents) in [(SPLIT, -10_000), (TAGGED, -5_000), (FROM_P, -2_000)] {
        state = movement(&state, n, cents, CARD, EXPENSE);
    }
    let portion = |category: u32, cents: i128| CategoryPortionV1 {
        category: id(category),
        amount: usd(cents),
    };
    let state = organized(
        &state,
        OrganizationChangeV1 {
            records: vec![],
            values: vec![
                valued(
                    OrganizationFieldV1::Category,
                    SPLIT,
                    LegValueV1::Amounts(vec![
                        portion(GROCERIES, -6_000),
                        portion(HOUSEHOLD, -4_000),
                    ]),
                ),
                valued(
                    OrganizationFieldV1::Tag,
                    TAGGED,
                    LegValueV1::Tags(vec![id(TRAVEL), id(FLIGHTS)]),
                ),
                valued(
                    OrganizationFieldV1::Party,
                    FROM_P,
                    LegValueV1::Definition(id(P)),
                ),
            ],
        },
    );
    let known = |cents: i128| SourceValue::Known(usd(cents));
    let card = register(&[CARD], None, None);
    let filtered = |change: &dyn Fn(&mut HistoryFilterV1)| {
        let mut filter = card.clone();
        change(&mut filter);
        let page = history(&state, &filter);
        assert_eq!(page.next_cursor, None);
        listed_legs(&page)
    };
    // A split lists the exact sum of its portions under the named
    // categories, and its whole amount under no category filter.
    assert_eq!(
        filtered(&|f| f.categories = vec![id(GROCERIES)]),
        [(leg(SPLIT), known(-6_000))]
    );
    assert_eq!(
        filtered(&|f| f.categories = vec![id(GROCERIES), id(HOUSEHOLD)]),
        [(leg(SPLIT), known(-10_000))]
    );
    let everything = filtered(&|_| {});
    assert!(everything.contains(&(leg(SPLIT), known(-10_000))));
    assert_eq!(everything.len(), 3);
    // A leg tagged with a tag and its child is listed once, whole.
    assert_eq!(
        filtered(&|f| f.tags = vec![id(TRAVEL)]),
        [(leg(TAGGED), known(-5_000))]
    );
    assert_eq!(
        filtered(&|f| f.parties = vec![id(P)]),
        [(leg(FROM_P), known(-2_000))]
    );
    // An item names the records behind its organization and the observation
    // its allocation names.
    let tagged = history(&state, &card)
        .items
        .into_iter()
        .find(|item| item.leg == leg(TAGGED))
        .unwrap();
    let assignment: Vec<RecordId> = state
        .records()
        .of::<OrganizationAssignmentV1>()
        .filter(|a| a.legs == [leg(TAGGED)])
        .map(|a| a.id.into())
        .collect();
    assert_eq!(tagged.organization, assignment);
    assert_eq!(tagged.evidence, [id::<RecordId>(TAGGED)]);

    // A December receipt reports COVERED complete. Its empty December has
    // no items and no incomplete bucket; CARD's December, which no receipt
    // covers, and a range with no end each answer one bucket.
    let state = imported(
        &state,
        8000,
        "2026-12-01",
        "2026-12-31",
        CoverageStatus::Complete,
    );
    let december = |accounts: &[u32], end: Option<&str>| {
        history(&state, &register(accounts, Some("2026-12-01"), end))
    };
    let covered = december(&[COVERED], Some("2026-12-31"));
    assert!(covered.items.is_empty() && covered.unknown_date_bucket.is_empty());
    assert_eq!(covered.incomplete_buckets, []);
    let bucket = |n: u32, end: Option<&str>| IncompleteBucketV1 {
        accounts: vec![account(n)],
        scope: register(&[], Some("2026-12-01"), end).dates,
        missing_inputs: vec![MissingInputV1::IncompleteCoverage],
    };
    let uncovered = december(&[CARD], Some("2026-12-31"));
    assert!(uncovered.items.is_empty());
    assert_eq!(
        uncovered.incomplete_buckets,
        [bucket(CARD, Some("2026-12-31"))]
    );
    assert_eq!(
        december(&[COVERED], None).incomplete_buckets,
        [bucket(COVERED, None)]
    );
    // A later partial receipt from the same source contradicts the
    // coverage.
    let state = imported(
        &state,
        8010,
        "2026-12-15",
        "2026-12-20",
        CoverageStatus::Partial,
    );
    let contradicted = history(
        &state,
        &register(&[COVERED], Some("2026-12-01"), Some("2026-12-31")),
    );
    assert_eq!(
        contradicted.incomplete_buckets,
        [bucket(COVERED, Some("2026-12-31"))]
    );

    // A filter ID that names nothing of its kind is refused naming the
    // field and the ID.
    let mut unknown = card.clone();
    unknown.parties = vec![id(9_999)];
    let refused = refuses(
        HistoryEngine::query(&state, &read_basis(&state), &unknown),
        "parties",
    );
    assert_eq!(refused.affected_scope, [id::<RecordId>(9_999)]);
    let mut category_as_party = card.clone();
    category_as_party.parties = vec![id(GROCERIES)];
    refuses(
        HistoryEngine::query(&state, &read_basis(&state), &category_as_party),
        "parties",
    );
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

// The report movements: a −80.00 USD purchase on 2026-03-10 and its 30.00
// USD refund on 2026-04-02, both in Groceries, and P's −10.00 USD and
// −5.00 EUR purchases on 2026-11-05.
const MARCH_PURCHASE: u32 = 7100;
const APRIL_REFUND: u32 = 7120;
const P_USD: u32 = 7140;
const P_EUR: u32 = 7160;
// Leg NO_CATEGORY on CARD, and legs RULE_CONFLICT and UNDATED on CARD_2, where
// two equal-priority rules set different categories.
const NO_CATEGORY: u32 = 7200;
const RULE_CONFLICT: u32 = 7220;
const UNDATED: u32 = 7240;
const GROCERY_RULE: u32 = 7300;
const HOUSEHOLD_RULE: u32 = 7310;
// The paging report's 501 parties, from 400,000.
const PARTIES: u32 = 400_000;
// The trend paging report's 50 categories, from 500,000, and the trends'
// Fuel category.
const CATEGORIES: u32 = 500_000;
const FUEL: u32 = 615;

/// A report of `kind` over `accounts` from `start` through `end` by
/// effective date.
fn report_of(kind: ReportKindV1, accounts: &[u32], start: &str, end: &str) -> ReportRequestV1 {
    ReportRequestV1 {
        kind,
        accounts: accounts.iter().map(|n| account(*n)).collect(),
        dates: register(&[], Some(start), Some(end)).dates,
        refunds: RefundDatingV1::ActualDate,
        page_cursor: None,
    }
}

fn report(state: &DomainState, request: &ReportRequestV1) -> ReportResponseV1 {
    ReportEngine::query(state, &read_basis(state), request).unwrap()
}

/// A row of `group` over `legs` legs with `outflow` and `inflow`.
fn row(group: ReportGroupV1, outflow: Amount, inflow: Amount, legs: u32) -> ReportRowV1 {
    ReportRowV1 {
        group,
        month: None,
        outflow,
        inflow,
        net: outflow.checked_add(&inflow, "net").unwrap(),
        legs,
    }
}

/// The S2 transfer reshaped: 500.00 USD leaves checking (account 10) for
/// savings (account 60), and a separate 2.00 USD fee leg leaves checking,
/// admitted.
fn reshaped_transfer() -> DomainState {
    let (mut state, mut request) = association_fixtures::transfer_request();
    let Some(AuthoritativeRecordV1::RelationshipCapture(capture)) =
        state.records_mut().get_mut(&id(1501))
    else {
        panic!("relationship capture missing")
    };
    let mut rows = serde_json::to_value(&capture.rows).unwrap();
    rows.as_array_mut().unwrap().remove(2);
    for (row, value) in rows
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(["-500", "500", "-2"])
    {
        row["facets"][0]["amount"] = json!(value);
    }
    capture.rows = serde_json::from_value(rows).unwrap();
    request.legs.remove(2);
    request.recognitions.remove(2);
    request.revision.captured_allocations.remove(2);
    for (i, value) in [-500, 500, -2].into_iter().enumerate() {
        let movement = fixture::amount(value);
        request.legs[i].movement = movement;
        request.recognitions[i].postings[0].amount = movement;
        request.recognitions[i].postings[1].amount = movement.checked_neg().unwrap();
        request.revision.captured_allocations[i].allocated = movement;
    }
    request.events[0].legs = request.legs.iter().map(|l| l.id).collect();
    request.revision.legs = request.events[0].legs.clone();
    request.revision.recognitions = request.recognitions.iter().map(|r| r.id).collect();
    let plan = IdentityEngine::associate(&state, &request).unwrap();
    admit(&state, &planned(&state, &plan)).unwrap()
}

#[test]
fn cur_020_2_report_semantics() {
    // Cash flow counts the 500.00 transfer on both accounts, and checking's
    // row also holds the 2.00 fee. Neither spending report holds the
    // transfer's moving legs; both hold the fee, which names no party or
    // category.
    let state = reshaped_transfer();
    let november = |kind| {
        report(
            &state,
            &report_of(kind, &[10, 60], "2026-11-01", "2026-11-30"),
        )
    };
    let zero = fixture::amount(0);
    let cash = november(ReportKindV1::CashFlowByAccount);
    assert_eq!(
        cash.rows,
        [
            row(ReportGroupV1::Account(account(10)), usd(-50_200), zero, 2),
            row(ReportGroupV1::Account(account(60)), zero, usd(50_000), 1),
        ]
    );
    let fee = row(ReportGroupV1::Unknown, usd(-200), zero, 1);
    for kind in [
        ReportKindV1::SpendingByParty,
        ReportKindV1::SpendingByCategory,
    ] {
        assert_eq!(november(kind).rows, std::slice::from_ref(&fee));
    }
    assert_eq!(cash.disclosure.accounts, [account(10), account(60)]);

    // The refund counts in April's Groceries row at its own date, and the
    // March purchase it refunds stays in March.
    let mut state = organized(
        &accounts(),
        OrganizationChangeV1 {
            records: vec![
                define(P, OrganizationKindV1::Party, "Corner Market"),
                define(
                    GROCERIES,
                    OrganizationKindV1::Category { parent: None },
                    "Groceries",
                ),
            ],
            values: vec![],
        },
    );
    for (n, cents, on, counter, day) in [
        (MARCH_PURCHASE, -8000, CARD, EXPENSE, "2026-03-10"),
        (APRIL_REFUND, 3000, CARD, EXPENSE, "2026-04-02"),
        (P_USD, -1000, CARD, EXPENSE, "2026-11-05"),
        (P_EUR, -500, EUR_CARD, EUR_EXPENSE, "2026-11-05"),
    ] {
        state = described(&state, n, cents, on, counter, day, None);
    }
    let request = link(9100, MARCH_PURCHASE, &[APRIL_REFUND], None);
    let plan = ready(&state, &request);
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let category = |n| {
        valued(
            OrganizationFieldV1::Category,
            n,
            LegValueV1::Definition(id(GROCERIES)),
        )
    };
    let party = |n| valued(OrganizationFieldV1::Party, n, LegValueV1::Definition(id(P)));
    let state = organized(
        &state,
        OrganizationChangeV1 {
            records: vec![],
            values: vec![
                category(MARCH_PURCHASE),
                category(APRIL_REFUND),
                party(P_USD),
                party(P_EUR),
            ],
        },
    );
    let groceries = ReportGroupV1::Category(id(GROCERIES));
    let by_category = |start, end| {
        report(
            &state,
            &report_of(ReportKindV1::SpendingByCategory, &[CARD], start, end),
        )
        .rows
    };
    assert_eq!(
        by_category("2026-04-01", "2026-04-30"),
        [row(groceries.clone(), zero, usd(3000), 1)]
    );
    assert_eq!(
        by_category("2026-03-01", "2026-03-31"),
        [row(groceries, usd(-8000), zero, 1)]
    );

    // P's legs in two currencies give two rows, one per unit, with no
    // conversion.
    let by_party = report(
        &state,
        &report_of(
            ReportKindV1::SpendingByParty,
            &[CARD, EUR_CARD],
            "2026-11-01",
            "2026-11-30",
        ),
    );
    let eur = |cents| Amount::new(cents, 2, id::<UnitId>(EUR)).unwrap();
    assert_eq!(
        by_party.rows,
        [
            row(ReportGroupV1::Party(id(P)), usd(-1000), zero, 1),
            row(
                ReportGroupV1::Party(id(P)),
                eur(-500),
                Amount::zero(id(EUR)),
                1
            ),
        ]
    );
    assert_eq!(
        by_party.disclosure.amounts,
        ReportAmountBasisV1::WholeLegPerUnit
    );
    assert_eq!(by_party.disclosure.date_basis, DateBasis::Effective);
}

#[test]
fn cur_020_3_unknown_buckets() {
    // NO_CATEGORY has no category. RULE_CONFLICT and UNDATED are on CARD_2,
    // where two equal-priority rules set Groceries and Household, and
    // UNDATED has no effective date.
    let mut state = organized(
        &registered(),
        OrganizationChangeV1 {
            records: vec![
                define(
                    GROCERIES,
                    OrganizationKindV1::Category { parent: None },
                    "Groceries",
                ),
                define(
                    HOUSEHOLD,
                    OrganizationKindV1::Category { parent: None },
                    "Household",
                ),
            ],
            values: vec![],
        },
    );
    for (n, value) in [(GROCERY_RULE, GROCERIES), (HOUSEHOLD_RULE, HOUSEHOLD)] {
        let rule = RuleDefinitionV1 {
            id: id(n),
            revision: RevisionV1::first(id(n)),
            scope: RuleScopeV1::Account(account(CARD_2)),
            priority: 5,
            predicate: vec![],
            field: OrganizationFieldV1::Category,
            adopted_value: id(value),
        };
        let preview = RuleEvaluator::propose(&state, &rule).unwrap();
        state = commit(&state, &preview.plan, DecisionKind::Organization);
    }
    let state = movement(&state, NO_CATEGORY, -700, CARD, EXPENSE);
    let state = bulk(
        &state,
        &[(RULE_CONFLICT, Some("2026-11-05".into())), (UNDATED, None)],
    );
    let state = imported(
        &state,
        8000,
        "2026-11-01",
        "2026-11-30",
        CoverageStatus::Complete,
    );
    let request = report_of(
        ReportKindV1::SpendingByCategory,
        &[CARD, CARD_2, COVERED],
        "2026-11-01",
        "2026-11-30",
    );
    let page = report(&state, &request);
    let zero = fixture::amount(0);
    assert_eq!(
        page.rows,
        [
            row(ReportGroupV1::Unresolved, usd(-100), zero, 1),
            row(ReportGroupV1::Unknown, usd(-700), zero, 1),
        ]
    );
    assert_eq!(
        page.unknown_date,
        [row(ReportGroupV1::Unresolved, usd(-100), zero, 1)]
    );
    assert_eq!(page.next_cursor, None);

    // CARD and CARD_2, which no receipt covers, each list a bucket; COVERED,
    // which a complete November receipt covers, lists none. The paging test
    // shows that a later page lists no bucket.
    let bucket = |n: u32| IncompleteBucketV1 {
        accounts: vec![account(n)],
        scope: request.dates.clone(),
        missing_inputs: vec![MissingInputV1::IncompleteCoverage],
    };
    assert_eq!(page.incomplete_buckets, [bucket(CARD), bucket(CARD_2)]);

    // A range without both bounds and an account the catalog does not name
    // are refused.
    let mut open = request.clone();
    open.dates.end = None;
    refuses(
        ReportEngine::query(&state, &read_basis(&state), &open),
        "dates",
    );
    let mut unknown = request;
    unknown.accounts = vec![id(9_999)];
    refuses(
        ReportEngine::query(&state, &read_basis(&state), &unknown),
        "accounts",
    );
}

#[test]
fn cur_020_12_report_paging() {
    // 501 dated −1.00 USD legs on CARD_2, each from its own party, and two
    // unknown-date legs: one from the first party and one with no party.
    let legs: Vec<u32> = (0..503).map(|i| BULK + i * 20).collect();
    let movements: Vec<_> = legs
        .iter()
        .enumerate()
        .map(|(i, &n)| (n, (i < 501).then(|| "2026-11-05".to_owned())))
        .collect();
    let state = bulk(&registered(), &movements);
    let party = |i: u32| PARTIES + i;
    let state = organized(
        &state,
        OrganizationChangeV1 {
            records: (0..501)
                .map(|i| define(party(i), OrganizationKindV1::Party, &format!("Party {i}")))
                .collect(),
            values: (0..502u32)
                .map(|i| {
                    let p = if i < 501 { party(i) } else { party(0) };
                    valued(
                        OrganizationFieldV1::Party,
                        legs[i as usize],
                        LegValueV1::Definition(id(p)),
                    )
                })
                .collect(),
        },
    );
    let request = report_of(
        ReportKindV1::SpendingByParty,
        &[CARD_2],
        "2026-11-01",
        "2026-11-30",
    );
    let first = report(&state, &request);
    assert_eq!((first.rows.len(), first.unknown_date.len()), (500, 0));
    let mut next = request.clone();
    next.page_cursor = first.next_cursor.clone();
    let second = report(&state, &next);
    assert_eq!((second.rows.len(), second.unknown_date.len()), (1, 2));
    assert_eq!(second.next_cursor, None);
    let zero = fixture::amount(0);
    assert_eq!(
        second.unknown_date,
        [
            row(ReportGroupV1::Party(id(party(0))), usd(-100), zero, 1),
            row(ReportGroupV1::Unknown, usd(-100), zero, 1),
        ]
    );

    // Each party's row appears once, in party ID order.
    let groups: Vec<ReportGroupV1> = (first.rows.iter().chain(&second.rows))
        .map(|r| r.group.clone())
        .collect();
    let parties: Vec<ReportGroupV1> = (0..501)
        .map(|i| ReportGroupV1::Party(id(party(i))))
        .collect();
    assert_eq!(groups, parties);

    // Every page repeats the disclosure, and only the first lists CARD_2's
    // incomplete coverage.
    assert_eq!(first.disclosure, second.disclosure);
    assert_eq!(
        first.incomplete_buckets,
        [IncompleteBucketV1 {
            accounts: vec![account(CARD_2)],
            scope: request.dates.clone(),
            missing_inputs: vec![MissingInputV1::IncompleteCoverage],
        }]
    );
    assert_eq!(second.incomplete_buckets, []);

    // The first page's cursor fails with another range.
    let mut other = next;
    other.dates.end = Some(civil("2026-11-29"));
    refuses(
        ReportEngine::query(&state, &read_basis(&state), &other),
        "page_cursor",
    );
}

// A −100.00 USD purchase on 2026-05-05, split −60.00 to Groceries and
// −40.00 to Household, and its 30.00 USD refund on 2026-05-20.
const SPLIT_PURCHASE: u32 = 7400;
const SPLIT_REFUND: u32 = 7420;

/// A trend by `grouping` over COVERED from `start` through `end`.
fn trend(grouping: ReportGroupingV1, start: &str, end: &str) -> ReportRequestV1 {
    report_of(ReportKindV1::MonthlyTrend(grouping), &[COVERED], start, end)
}

/// `row` in the month that starts on `month`.
fn monthly(row: ReportRowV1, month: &str) -> ReportRowV1 {
    ReportRowV1 {
        month: Some(CivilDateV1(civil(month))),
        ..row
    }
}

/// The summary of `group` in USD over `months` complete months.
fn summary(
    group: ReportGroupV1,
    months: u32,
    median: Option<i128>,
    mean: Option<i128>,
) -> TrendSummaryV1 {
    TrendSummaryV1 {
        group,
        unit: id(1),
        complete_months: months,
        median_net: median.map(usd),
        mean_net: mean.map(usd),
    }
}

/// The months that start on each of `months`, complete as each says.
fn months(months: &[(&str, bool)]) -> Vec<ReportMonthV1> {
    (months.iter())
        .map(|(month, complete)| ReportMonthV1 {
            month: CivilDateV1(civil(month)),
            complete: *complete,
        })
        .collect()
}

#[test]
fn cur_020_2_restated_refunds() {
    // The March purchase and its April refund, both in Groceries, and the
    // May split purchase and its refund, each linked to its purchase.
    let mut state = organized(
        &accounts(),
        OrganizationChangeV1 {
            records: vec![
                define(
                    GROCERIES,
                    OrganizationKindV1::Category { parent: None },
                    "Groceries",
                ),
                define(
                    HOUSEHOLD,
                    OrganizationKindV1::Category { parent: None },
                    "Household",
                ),
            ],
            values: vec![],
        },
    );
    for (n, cents, day) in [
        (MARCH_PURCHASE, -8000, "2026-03-10"),
        (APRIL_REFUND, 3000, "2026-04-02"),
        (SPLIT_PURCHASE, -10_000, "2026-05-05"),
        (SPLIT_REFUND, 3000, "2026-05-20"),
    ] {
        state = described(&state, n, cents, CARD, EXPENSE, day, None);
    }
    for (family, purchase, refund) in [
        (9100, MARCH_PURCHASE, APRIL_REFUND),
        (9110, SPLIT_PURCHASE, SPLIT_REFUND),
    ] {
        let plan = ready(&state, &link(family, purchase, &[refund], None));
        state = admit(&state, &planned(&state, &plan)).unwrap();
    }
    let category = |n| {
        valued(
            OrganizationFieldV1::Category,
            n,
            LegValueV1::Definition(id(GROCERIES)),
        )
    };
    let portion = |category: u32, cents: i128| CategoryPortionV1 {
        category: id(category),
        amount: usd(cents),
    };
    let split = valued(
        OrganizationFieldV1::Category,
        SPLIT_PURCHASE,
        LegValueV1::Amounts(vec![portion(GROCERIES, -6000), portion(HOUSEHOLD, -4000)]),
    );
    let state = organized(
        &state,
        OrganizationChangeV1 {
            records: vec![],
            values: vec![category(MARCH_PURCHASE), category(APRIL_REFUND), split],
        },
    );
    let by_category = |refunds, start, end| {
        let mut request = report_of(ReportKindV1::SpendingByCategory, &[CARD], start, end);
        request.refunds = refunds;
        report(&state, &request)
    };
    let (actual, restated) = (RefundDatingV1::ActualDate, RefundDatingV1::Restated);
    let groceries = ReportGroupV1::Category(id(GROCERIES));
    let household = ReportGroupV1::Category(id(HOUSEHOLD));
    let zero = fixture::amount(0);

    // Reported for April, the refund counts at its own date, and restated
    // it leaves for March, where it nets Groceries to −50.00.
    let april = by_category(actual, "2026-04-01", "2026-04-30");
    assert_eq!(april.rows, [row(groceries.clone(), zero, usd(3000), 1)]);
    assert_eq!(april.disclosure.refunds, actual);
    let april = by_category(restated, "2026-04-01", "2026-04-30");
    assert_eq!(april.rows, []);
    assert_eq!(april.disclosure.refunds, restated);
    let march = by_category(restated, "2026-03-01", "2026-03-31");
    assert_eq!(
        march.rows,
        [row(groceries.clone(), usd(-8000), usd(3000), 2)]
    );
    assert_eq!(march.rows[0].net, usd(-5000));
    assert_eq!(march.months, []);
    assert_eq!(march.summaries, []);

    // Restated, the 30.00 refund of the 60/40 split purchase divides 18.00
    // and 12.00 between its categories.
    let may = by_category(restated, "2026-05-01", "2026-05-31");
    assert_eq!(
        may.rows,
        [
            row(groceries, usd(-6000), usd(1800), 2),
            row(household, usd(-4000), usd(1200), 2),
        ]
    );

    // Cash flow and account trends cannot restate refunds.
    for kind in [
        ReportKindV1::CashFlowByAccount,
        ReportKindV1::MonthlyTrend(ReportGroupingV1::Account),
    ] {
        let mut request = report_of(kind, &[CARD], "2026-03-01", "2026-03-31");
        request.refunds = restated;
        refuses(
            ReportEngine::query(&state, &read_basis(&state), &request),
            "refunds",
        );
    }
}

#[test]
fn cur_020_3_incomplete_average() {
    // On COVERED, Groceries nets −100.00, −300.00, −50.00 and −200.00 in
    // January through April. Household has −90.00 in January only, and
    // Fuel −100.00 in January and −100.01 in February. Receipts cover
    // January, February and April, and leave March out.
    let mut state = organized(
        &registered(),
        OrganizationChangeV1 {
            records: [
                (GROCERIES, "Groceries"),
                (HOUSEHOLD, "Household"),
                (FUEL, "Fuel"),
            ]
            .into_iter()
            .map(|(n, text)| define(n, OrganizationKindV1::Category { parent: None }, text))
            .collect(),
            values: vec![],
        },
    );
    let legs = [
        (7500, -10_000, "2026-01-15", GROCERIES),
        (7520, -30_000, "2026-02-15", GROCERIES),
        (7540, -5_000, "2026-03-15", GROCERIES),
        (7560, -20_000, "2026-04-15", GROCERIES),
        (7580, -9_000, "2026-01-20", HOUSEHOLD),
        (7600, -10_000, "2026-01-25", FUEL),
        (7620, -10_001, "2026-02-25", FUEL),
    ];
    for (n, cents, day, _) in legs {
        state = described(&state, n, cents, COVERED, EXPENSE, day, None);
    }
    let values = (legs.iter())
        .map(|(n, _, _, category)| {
            let value = LegValueV1::Definition(id(*category));
            valued(OrganizationFieldV1::Category, *n, value)
        })
        .collect();
    let state = organized(
        &state,
        OrganizationChangeV1 {
            records: vec![],
            values,
        },
    );
    let state = imported(
        &state,
        9700,
        "2026-01-01",
        "2026-02-28",
        CoverageStatus::Complete,
    );
    let state = imported(
        &state,
        9710,
        "2026-04-01",
        "2026-04-30",
        CoverageStatus::Complete,
    );
    let category = ReportGroupingV1::Category;
    let groceries = ReportGroupV1::Category(id(GROCERIES));
    let household = ReportGroupV1::Category(id(HOUSEHOLD));
    let fuel = ReportGroupV1::Category(id(FUEL));
    let zero = fixture::amount(0);

    // Only March is incomplete, and its Groceries row is still listed, but
    // the median and mean read only the three complete months. Household's
    // February and April count as zero.
    let page = report(&state, &trend(category, "2026-01-01", "2026-04-30"));
    assert_eq!(
        page.months,
        months(&[
            ("2026-01-01", true),
            ("2026-02-01", true),
            ("2026-03-01", false),
            ("2026-04-01", true),
        ])
    );
    let grocery_rows: Vec<ReportRowV1> = (page.rows.iter())
        .filter(|r| r.group == groceries)
        .cloned()
        .collect();
    assert_eq!(
        grocery_rows,
        [
            monthly(row(groceries.clone(), usd(-10_000), zero, 1), "2026-01-01"),
            monthly(row(groceries.clone(), usd(-30_000), zero, 1), "2026-02-01"),
            monthly(row(groceries.clone(), usd(-5_000), zero, 1), "2026-03-01"),
            monthly(row(groceries.clone(), usd(-20_000), zero, 1), "2026-04-01"),
        ]
    );
    assert_eq!(
        page.summaries,
        [
            summary(groceries.clone(), 3, Some(-20_000), Some(-20_000)),
            summary(household, 3, Some(0), Some(-3_000)),
            summary(fuel.clone(), 3, Some(-10_000), Some(-6_667)),
        ]
    );
    assert_eq!(
        page.incomplete_buckets,
        [IncompleteBucketV1 {
            accounts: vec![account(COVERED)],
            scope: register(&[], Some("2026-03-01"), Some("2026-03-31")).dates,
            missing_inputs: vec![MissingInputV1::IncompleteCoverage],
        }]
    );

    // Fuel's −100.00 and −100.01 average to −100.00, half to even.
    let page = report(&state, &trend(category, "2026-01-01", "2026-02-28"));
    let fuel_summary = page.summaries.iter().find(|s| s.group == fuel);
    assert_eq!(
        fuel_summary,
        Some(&summary(fuel, 2, Some(-10_000), Some(-10_000)))
    );

    // With no complete month there is no median and no mean.
    let page = report(&state, &trend(category, "2026-03-01", "2026-03-31"));
    assert_eq!(page.summaries, [summary(groceries, 0, None, None)]);
}

#[test]
fn cur_020_3_trend_buckets() {
    // On COVERED, a −20.00 January leg and a −10.00 leg with no effective
    // date, neither with a category. Receipts cover January and February.
    let state = described(
        &registered(),
        7500,
        -2_000,
        COVERED,
        EXPENSE,
        "2026-01-15",
        None,
    );
    let state = bulk_on(&state, COVERED, -10, &[(7520, None)]);
    let state = imported(
        &state,
        9700,
        "2026-01-01",
        "2026-02-28",
        CoverageStatus::Complete,
    );
    let zero = fixture::amount(0);

    // The undated leg counts in `unknown_date` with no month, and only
    // dated rows enter the median and mean.
    let page = report(
        &state,
        &trend(ReportGroupingV1::Category, "2026-01-01", "2026-02-28"),
    );
    let unknown = ReportGroupV1::Unknown;
    assert_eq!(
        page.rows,
        [monthly(
            row(unknown.clone(), usd(-2_000), zero, 1),
            "2026-01-01"
        )]
    );
    assert_eq!(
        page.unknown_date,
        [row(unknown.clone(), usd(-1_000), zero, 1)]
    );
    assert_eq!(
        page.summaries,
        [summary(unknown.clone(), 2, Some(-1_000), Some(-1_000))]
    );
    assert_eq!(page.incomplete_buckets, []);

    // An account trend groups the same legs by their account.
    let page = report(
        &state,
        &trend(ReportGroupingV1::Account, "2026-01-01", "2026-02-28"),
    );
    let covered = ReportGroupV1::Account(account(COVERED));
    assert_eq!(
        page.rows,
        [monthly(
            row(covered.clone(), usd(-2_000), zero, 1),
            "2026-01-01"
        )]
    );
    assert_eq!(
        page.unknown_date,
        [row(covered.clone(), usd(-1_000), zero, 1)]
    );
    assert_eq!(
        page.summaries,
        [summary(covered, 2, Some(-1_000), Some(-1_000))]
    );

    // A trend's range must start on a month's first day and end on a
    // month's last day.
    for (start, end) in [("2026-01-02", "2026-02-28"), ("2026-01-01", "2026-02-27")] {
        let request = trend(ReportGroupingV1::Category, start, end);
        refuses(
            ReportEngine::query(&state, &read_basis(&state), &request),
            "dates",
        );
    }
}

#[test]
fn cur_020_12_trend_paging() {
    // On COVERED, 50 categories each with a −1.00 USD leg on the 15th of
    // every month of 2026, which a receipt covers.
    let category = |c: u32| CATEGORIES + c;
    let movement = |c: u32, m: u32| BULK + (c * 12 + m) * 20;
    let movements: Vec<_> = (0..50)
        .flat_map(|c| (0..12).map(move |m| (movement(c, m), Some(format!("2026-{:02}-15", m + 1)))))
        .collect();
    let state = bulk_on(&registered(), COVERED, -1, &movements);
    let state = organized(
        &state,
        OrganizationChangeV1 {
            records: (0..50)
                .map(|c| {
                    let kind = OrganizationKindV1::Category { parent: None };
                    define(category(c), kind, &format!("Category {c}"))
                })
                .collect(),
            values: (0..50)
                .flat_map(|c| (0..12).map(move |m| (c, m)))
                .map(|(c, m)| {
                    let value = LegValueV1::Definition(id(category(c)));
                    valued(OrganizationFieldV1::Category, movement(c, m), value)
                })
                .collect(),
        },
    );
    let state = imported(
        &state,
        9700,
        "2026-01-01",
        "2026-12-31",
        CoverageStatus::Complete,
    );
    let request = trend(ReportGroupingV1::Category, "2026-01-01", "2026-12-31");
    let first = report(&state, &request);
    assert_eq!(first.rows.len(), 500);
    assert_eq!(first.months.len(), 12);
    assert!(first.months.iter().all(|m| m.complete));
    assert!(first.next_cursor.is_some());
    let mut next = request;
    next.page_cursor = first.next_cursor.clone();
    let second = report(&state, &next);
    assert_eq!(
        (
            second.rows.len(),
            second.unknown_date.len(),
            second.summaries.len()
        ),
        (100, 0, 50)
    );
    assert_eq!(second.months, []);
    assert_eq!(second.next_cursor, None);
    assert_eq!(first.disclosure, second.disclosure);

    // Rows run by month, then category, and each category's summary
    // follows them all.
    let keys: Vec<_> = (first.rows.iter().chain(&second.rows))
        .map(|r| (r.month, r.group.clone()))
        .collect();
    let expected: Vec<_> = (0..12)
        .flat_map(|m| {
            (0..50).map(move |c| {
                let month = CivilDateV1(civil(&format!("2026-{:02}-01", m + 1)));
                (Some(month), ReportGroupV1::Category(id(category(c))))
            })
        })
        .collect();
    assert_eq!(keys, expected);
    let one = summary(
        ReportGroupV1::Category(id(category(0))),
        12,
        Some(-100),
        Some(-100),
    );
    assert_eq!(second.summaries[0], one);
}

// Asset accounts the evidence listings read: SAVINGS with many balances, a
// half-owned HALF, and HOUSE, which holds manual observations.
const SAVINGS: u32 = 20;
const HALF: u32 = 25;
const HOUSE: u32 = 55;
// The first balance observation on SAVINGS; they step by 2.
const BALANCES: u32 = 200_000;
// A transfer from SAVINGS to HALF: its movements, its two balances and its
// association.
const SEND: u32 = 8100;
const RECEIVE: u32 = 8200;
const SENT_BALANCE: u32 = 8300;
const RECEIVED_BALANCE: u32 = 8400;
const SAVINGS_TO_HALF: u32 = 8500;

fn component(n: u32) -> ComponentId {
    id(n + 1)
}

/// A temporal value that is not a civil date: an instant, or unknown.
fn not_civil(instant: bool) -> TemporalValue {
    serde_json::from_value(if instant {
        json!({"kind": "Instant", "utc": "2026-06-01T12:00:00Z", "original_offset": null,
            "original_zone": null, "precision": "Second", "original_text": "June 1"})
    } else {
        json!({"kind": "Unknown", "original_text": "sometime"})
    })
    .unwrap()
}

/// Posted balance observation `n` of `value` USD as of `as_of`, which the
/// synthetic source reports under `original_id`.
fn balance(state: &mut DomainState, n: u32, original_id: &str, value: i128, as_of: TemporalValue) {
    dated(state, n, value, "2026-11-01", ObservationKind::Balance);
    let records = state.records_mut();
    let Some(AuthoritativeRecordV1::ObservationVersion(observation)) = records.get_mut(&id(n))
    else {
        panic!("observation missing")
    };
    observation.original_ids = vec![original_id.into()];
    observation.temporal = as_of.clone();
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) = records.get_mut(&id(n + 1))
    else {
        panic!("parse product missing")
    };
    product.product.facets[0].temporal = as_of;
    product.balance_kinds[0].kind = BalanceKindV1::Posted;
}

/// The position of `accounts` on 2026-11-30.
fn position(state: &DomainState, accounts: &[u32]) -> PositionResponseV1 {
    let scope = AccountScope {
        accounts: vec![],
        components: accounts.iter().map(|n| component(*n)).collect(),
    };
    PositionEngine::query(state, &read_basis(state), &scope).unwrap()
}

/// `page`'s length in its listing's list, after checking that every other
/// list is empty.
fn only(page: &HistoryResponseV1, listing: HistoryListingV1) -> usize {
    let lengths = [
        (
            HistoryListingV1::Legs,
            page.items.len() + page.unknown_date_bucket.len(),
        ),
        (HistoryListingV1::Balances, page.balances.len()),
        (
            HistoryListingV1::ManualObservations,
            page.manual_observations.len(),
        ),
        (
            HistoryListingV1::OwnershipEffects,
            page.ownership_effects.len(),
        ),
    ];
    for (other, length) in lengths.iter().filter(|(l, _)| *l != listing) {
        assert_eq!(*length, 0, "{other:?} is not empty");
    }
    assert!(page.incomplete_buckets.is_empty());
    lengths.iter().find(|(l, _)| *l == listing).unwrap().1
}

/// SAVINGS with balances `0..count`: the first two as of an unknown date
/// and an instant, the last as of 2026-11-28, and the others on days in
/// January through October out of ID order.
fn savings(count: u32) -> DomainState {
    let mut state = accounts();
    aliased(&mut state, SAVINGS, "savings", Fraction::ONE);
    for i in 0..count {
        let as_of = match i {
            0 | 1 => not_civil(i == 1),
            _ if i == count - 1 => fixture::date("2026-11-28"),
            _ => {
                let julian =
                    civil("2026-01-01").to_julian_day() + i32::try_from(i * 7 % 300).unwrap();
                fixture::date(&Date::from_julian_day(julian).unwrap().to_string())
            }
        };
        balance(
            &mut state,
            BALANCES + 2 * i,
            "savings",
            i128::from(i),
            as_of,
        );
    }
    state
}

// The filter tests' parties and aliases. Party P's sources report "P CO".
// Both P and Q have an alias "SHARED", so a source that reports it has
// conflicting parties.
const PARTY_P: u32 = 8800;
const PARTY_Q: u32 = 8810;
const P_ALIAS: u32 = 8820;
const P_SHARED: u32 = 8830;
const Q_SHARED: u32 = 8840;

// The filter tests' movements, each its own event.
const P_DAY_1: u32 = 10_100;
const P_DAY_5: u32 = 10_200;
const P_DAY_9: u32 = 10_300;
const NO_PARTY: u32 = 10_400;
const CONFLICTED: u32 = 10_500;
const OUT_150: u32 = 10_600;
const IN_100: u32 = 10_700;
const OUT_99_99: u32 = 10_800;
const EUR_500: u32 = 10_900;
const TWIN_A: u32 = 11_000;
const TWIN_B: u32 = 11_100;

/// The first version of organization record `n`.
fn defined(n: u32, kind: OrganizationKindV1, text: &str) -> OrganizationRecordV1 {
    OrganizationRecordV1 {
        id: id(n),
        revision: RevisionV1::first(id(n)),
        kind,
        text: text.into(),
    }
}

/// `state` after the owner defines P, Q and their aliases.
fn parties(state: &DomainState) -> DomainState {
    let alias =
        |n, party: u32, text| defined(n, OrganizationKindV1::Alias { party: id(party) }, text);
    let change = OrganizationChangeV1 {
        records: vec![
            defined(PARTY_P, OrganizationKindV1::Party, "P Company"),
            defined(PARTY_Q, OrganizationKindV1::Party, "Q Company"),
            alias(P_ALIAS, PARTY_P, "P CO"),
            alias(P_SHARED, PARTY_P, "SHARED"),
            alias(Q_SHARED, PARTY_Q, "SHARED"),
        ],
        values: vec![],
    };
    let preview = OrganizationEngine::set(state, &change, AuthorityKind::Owner, None).unwrap();
    admit(state, &unposted(state, preview.plan.records)).unwrap()
}

/// The filter tests' inbox, all in USD on the card unless noted:
/// - P's legs of -20.00 on 2026-11-02, -21.00 on the second card on
///   2026-11-06 and -22.00 on 2026-11-10;
/// - a -23.00 leg with no party on 2026-11-02, and a -24.00 leg whose
///   parties conflict, P among them, on 2026-11-01;
/// - legs of -150.00, 100.00 and -99.99, and 500.00 EUR, on 2026-11-05;
/// - two -42.10 legs on 2026-11-20 and 2026-11-23.
fn inbox() -> DomainState {
    let mut state = parties(&accounts());
    for (n, cents, on, day, description) in [
        (P_DAY_1, -2000, CARD, "2026-11-02", Some("P CO")),
        (P_DAY_5, -2100, CARD_2, "2026-11-06", Some("P CO")),
        (P_DAY_9, -2200, CARD, "2026-11-10", Some("P CO")),
        (NO_PARTY, -2300, CARD, "2026-11-02", None),
        (CONFLICTED, -2400, CARD, "2026-11-01", Some("SHARED")),
        (OUT_150, -15_000, CARD, "2026-11-05", None),
        (IN_100, 10_000, CARD, "2026-11-05", None),
        (OUT_99_99, -9999, CARD, "2026-11-05", None),
        (EUR_500, 50_000, EUR_CARD, "2026-11-05", None),
        (TWIN_A, -4210, CARD, "2026-11-20", None),
        (TWIN_B, -4210, CARD, "2026-11-23", None),
    ] {
        let counter = if on == EUR_CARD { EUR_EXPENSE } else { EXPENSE };
        let description = description.map(|text| SourceValue::Known(text.into()));
        state = described(&state, n, cents, on, counter, day, description);
    }
    state
}

#[test]
fn cur_020_4_balances_listing() {
    let state = savings(2_000);

    // The position lists the latest balance and counts the other 1,999.
    let response = position(&state, &[SAVINGS]);
    let latest: ObservationId = id(BALANCES + 2 * 1_999);
    assert_eq!(
        response.assertions.iter().map(|a| a.id).collect::<Vec<_>>(),
        [latest]
    );
    assert_eq!(response.unlisted[0].assertions, 1_999);

    // The listing pages through all 2,000 in four pages of 500: dated
    // balances by date and then ID, and the two with unknown as-of dates
    // last, though their IDs are the smallest.
    let filter = listing(HistoryListingV1::Balances, &[SAVINGS], None, None);
    let pages = history_pages(&state, &filter);
    let sizes: Vec<usize> = pages
        .iter()
        .map(|p| only(p, HistoryListingV1::Balances))
        .collect();
    assert_eq!(sizes, [500; 4]);
    let listed: Vec<ObservationId> = pages
        .iter()
        .flat_map(|p| p.balances.iter().map(|b| b.id))
        .collect();
    let mut expected: Vec<(Option<Date>, ObservationId)> = (2..2_000)
        .map(|i| {
            let observation = state.records().find(id::<ObservationId>(BALANCES + 2 * i));
            let TemporalValue::Date { civil, .. } = observation.unwrap().temporal else {
                unreachable!()
            };
            (Some(civil), id(BALANCES + 2 * i))
        })
        .collect();
    expected.sort();
    expected.extend([0, 1].map(|i| (None, id(BALANCES + 2 * i))));
    assert_eq!(listed, expected.iter().map(|(_, o)| *o).collect::<Vec<_>>());

    // The cursors are stable: the same query pages the same way.
    assert_eq!(history_pages(&state, &filter), pages);
}

/// Record the owner's observation `n` of HOUSE's `value` USD as of `day`,
/// replacing `prior` when given.
fn observed(
    state: &DomainState,
    n: u32,
    value: i128,
    day: &str,
    prior: Option<u32>,
) -> DomainState {
    let request = ManualPositionV1 {
        id: id(n),
        prior_observation: prior.map(id),
        component: component(HOUSE),
        amount: usd(value),
        as_of: fixture::date(day),
        method: "appraisal".into(),
        evidence: vec![],
        ownership_share: SourceValue::Known(Fraction::ONE),
    };
    let plan = ManualEngine::observe(state, &request).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

#[test]
fn cur_020_4_manual_observations_listing() {
    let mut state = accounts();
    declare(&mut state, HOUSE, None);
    for (n, value, day, prior) in [
        (9100, 30_000_000, "2026-11-20", None),
        (9110, 29_000_000, "2026-11-02", None),
        (9120, 29_500_000, "2026-11-10", None),
        (9130, 29_600_000, "2026-11-12", Some(9120)),
        (9140, 31_000_000, "2026-12-15", None),
        (9150, 28_000_000, "2026-10-01", None),
    ] {
        state = observed(&state, n, value, day, prior);
    }

    // November's current observations come in date order. The revised one
    // and those dated outside November are left out.
    let filter = listing(
        HistoryListingV1::ManualObservations,
        &[HOUSE],
        Some("2026-11-01"),
        Some("2026-11-30"),
    );
    let page = history(&state, &filter);
    assert_eq!(only(&page, HistoryListingV1::ManualObservations), 3);
    assert_eq!(
        page.manual_observations
            .iter()
            .map(|o| (o.id, o.as_of.clone()))
            .collect::<Vec<_>>(),
        [
            (9110, "2026-11-02"),
            (9130, "2026-11-12"),
            (9100, "2026-11-20")
        ]
        .map(|(n, day)| (id(n), fixture::date(day)))
    );
    assert_eq!(page.next_cursor, None);
}

/// Transfer association `n` from leg `sent` to leg `received`.
fn transfer(n: u32, sent: LegId, received: LegId) -> AuthoritativeRecordV1 {
    AuthoritativeRecordV1::AssociationRevision(AssociationRevisionV1 {
        id: id(n),
        revision: RevisionV1::first(id(n)),
        kind: RelationshipKind::Transfer,
        legs: vec![sent, received],
        allocations: vec![],
        captured_allocations: vec![],
        recognitions: vec![],
        residuals: vec![usd(0)],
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

#[test]
fn cur_020_4_ownership_effects_listing() {
    // 1,000.00 moves on 2026-11-05 from SAVINGS, owned whole, to HALF,
    // owned half. Each account's balance as of that day holds it.
    let mut state = accounts();
    aliased(&mut state, SAVINGS, "savings", Fraction::ONE);
    aliased(&mut state, HALF, "half", Fraction::new(1, 2).unwrap());
    state = movement(&state, SEND, -100_000, SAVINGS, EXPENSE);
    state = movement(&state, RECEIVE, 100_000, HALF, EXPENSE);
    let day = || fixture::date("2026-11-05");
    balance(&mut state, SENT_BALANCE, "savings", 9_000, day());
    balance(&mut state, RECEIVED_BALANCE, "half", 5_000, day());
    let association = transfer(SAVINGS_TO_HALF, leg(SEND), leg(RECEIVE));
    state.records_mut().insert(association);

    // Both legs' memberships are included, so the position counts the pair
    // under SAVINGS and does not list it.
    let response = position(&state, &[SAVINGS, HALF]);
    assert!(response.ownership_effects.is_empty());
    assert_eq!(response.unlisted[0].ownership_effects, 1);

    // The listing lists it on 2026-11-30, whether the filter names either
    // component or none.
    let pair = OwnershipEffectV1 {
        association: id(SAVINGS_TO_HALF),
        sending: component(SAVINGS),
        receiving: component(HALF),
        amount: usd(100_000),
        sending_share: Fraction::ONE,
        receiving_share: Fraction::new(1, 2).unwrap(),
        household_change: SourceValue::Known(usd(-50_000)),
    };
    for named in [&[][..], &[SAVINGS], &[HALF]] {
        let filter = listing(
            HistoryListingV1::OwnershipEffects,
            named,
            None,
            Some("2026-11-30"),
        );
        let page = history(&state, &filter);
        assert_eq!(only(&page, HistoryListingV1::OwnershipEffects), 1);
        assert_eq!(page.ownership_effects, std::slice::from_ref(&pair));
    }
    // A component on neither side names no pair.
    let filter = listing(
        HistoryListingV1::OwnershipEffects,
        &[CARD],
        None,
        Some("2026-11-30"),
    );
    assert!(history(&state, &filter).ownership_effects.is_empty());
}

#[test]
fn cur_020_4_ownership_effects_listing_keeps_unknown_pairs() {
    // 1,000.00 moves on 2026-11-05 from SAVINGS, owned whole, to HALF,
    // owned half. SAVINGS's balance that day holds it. HALF's balance is
    // dated the day before, and no receipt reports HALF's coverage, so its
    // leg is unknown.
    let mut state = accounts();
    aliased(&mut state, SAVINGS, "savings", Fraction::ONE);
    aliased(&mut state, HALF, "half", Fraction::new(1, 2).unwrap());
    state = movement(&state, SEND, -100_000, SAVINGS, EXPENSE);
    state = movement(&state, RECEIVE, 100_000, HALF, EXPENSE);
    balance(
        &mut state,
        SENT_BALANCE,
        "savings",
        9_000,
        fixture::date("2026-11-05"),
    );
    balance(
        &mut state,
        RECEIVED_BALANCE,
        "half",
        4_000,
        fixture::date("2026-11-04"),
    );
    let association = transfer(SAVINGS_TO_HALF, leg(SEND), leg(RECEIVE));
    state.records_mut().insert(association);

    // The funds are not in flight, so the position counts the pair under
    // SAVINGS and does not list it.
    let response = position(&state, &[SAVINGS, HALF]);
    assert!(response.ownership_effects.is_empty());
    assert_eq!(response.unlisted[0].component, component(SAVINGS));
    assert_eq!(response.unlisted[0].ownership_effects, 1);

    // The listing still returns the pair, whether the filter names either
    // component or none.
    let pair = OwnershipEffectV1 {
        association: id(SAVINGS_TO_HALF),
        sending: component(SAVINGS),
        receiving: component(HALF),
        amount: usd(100_000),
        sending_share: Fraction::ONE,
        receiving_share: Fraction::new(1, 2).unwrap(),
        household_change: SourceValue::Known(usd(-50_000)),
    };
    for named in [&[][..], &[SAVINGS], &[HALF]] {
        let filter = listing(
            HistoryListingV1::OwnershipEffects,
            named,
            None,
            Some("2026-11-30"),
        );
        let page = history(&state, &filter);
        assert_eq!(only(&page, HistoryListingV1::OwnershipEffects), 1);
        assert_eq!(page.ownership_effects, std::slice::from_ref(&pair));
    }
}

#[test]
fn cur_020_4_listing_refusals() {
    let state = savings(501);
    let query =
        |filter: &HistoryFilterV1| HistoryEngine::query(&state, &read_basis(&state), filter);

    // A Balances cursor belongs to the Balances listing.
    let balances = listing(
        HistoryListingV1::Balances,
        &[SAVINGS],
        None,
        Some("2026-11-30"),
    );
    let cursor = history(&state, &balances).next_cursor;
    assert!(cursor.is_some());
    let mut effects = balances.clone();
    effects.listing = HistoryListingV1::OwnershipEffects;
    effects.page_cursor = cursor;
    refuses(query(&effects), "page_cursor");

    // Ownership effects need the last day of `dates`.
    let open = listing(HistoryListingV1::OwnershipEffects, &[SAVINGS], None, None);
    refuses(query(&open), "dates");

    // A component ID that names no component is refused with the ID.
    let mut unknown = balances.clone();
    unknown.components = vec![id(9_999)];
    let refused = refuses(query(&unknown), "components");
    assert_eq!(refused.affected_scope, [id::<RecordId>(9_999)]);

    // Each listing refuses the filter fields it does not read.
    let mut accounts = balances.clone();
    accounts.accounts = vec![account(SAVINGS)];
    refuses(query(&accounts), "accounts");
    let mut legs = balances;
    legs.listing = HistoryListingV1::Legs;
    refuses(query(&legs), "components");
}

/// The legs of the movements `ns`, as targets in ID order.
fn legs(ns: &[u32]) -> Vec<RecordId> {
    let mut legs: Vec<RecordId> = ns.iter().map(|n| leg(*n).into()).collect();
    legs.sort();
    legs
}

/// A filter on `dispositions` that sets the leg tests `set` sets.
fn tested(
    dispositions: &[ReviewDisposition],
    set: impl FnOnce(&mut ReviewFilterV1),
) -> ReviewFilterV1 {
    let mut filter = filter(&[], dispositions);
    set(&mut filter);
    filter
}

/// The leg test that keeps legs of at least 100.00 USD.
fn at_least_100(filter: &mut ReviewFilterV1) {
    filter.min_amount = Some(usd(10_000));
}

fn new_counterparty(filter: &mut ReviewFilterV1) {
    filter.new_counterparty = true;
}

fn suspected_duplicate(filter: &mut ReviewFilterV1) {
    filter.suspected_duplicate = true;
}

#[test]
fn cur_020_9_new_counterparty() {
    let state = inbox();
    let party = |n: u32| {
        let resolver = OrganizationEngine::resolver(&state);
        OrganizationEngine::resolve(&resolver, leg(n), OrganizationFieldV1::Party).unwrap()
    };
    assert_eq!(party(NO_PARTY), ResolvedFieldV1::Unknown);
    assert!(matches!(
        party(CONFLICTED),
        ResolvedFieldV1::Conflict { .. }
    ));
    // P's day-1 leg is its first. The conflicting leg is earlier and names
    // P among its parties, but it counts for no party.
    let new = tested(&[], new_counterparty);
    assert_eq!(listed(&state, &new), legs(&[P_DAY_1]));
}

#[test]
fn cur_020_9_amount_threshold() {
    let state = inbox();
    assert_eq!(
        listed(&state, &tested(&[], at_least_100)),
        legs(&[OUT_150, IN_100])
    );
    for min in [usd(0), usd(-100)] {
        let filter = tested(&[], |f| f.min_amount = Some(min));
        let basis = read_basis(&state);
        refuses(ReviewEngine::query(&state, &basis, &filter), "min_amount");
    }
}

#[test]
fn cur_020_9_suspected_duplicate() {
    let duplicate = tested(&[], suspected_duplicate);
    // A -42.10 leg on the card on 2026-11-20, and a second leg in another
    // event.
    let pair = |cents, on, day| {
        let state = described(
            &accounts(),
            TWIN_A,
            -4210,
            CARD,
            EXPENSE,
            "2026-11-20",
            None,
        );
        let state = described(&state, TWIN_B, cents, on, EXPENSE, day, None);
        listed(&state, &duplicate)
    };
    assert_eq!(pair(-4210, CARD, "2026-11-23"), legs(&[TWIN_A, TWIN_B]));
    assert_eq!(pair(-4210, CARD, "2026-11-24"), []);
    assert_eq!(pair(-4210, CARD_2, "2026-11-20"), []);
    assert_eq!(pair(-4211, CARD, "2026-11-20"), []);
}

#[test]
fn cur_020_9_filters_combine() {
    let state = inbox();
    // Record 9000 governs a leg at the threshold and one below it, and
    // record 9001 governs only a leg below it. Record 9002 governs one of
    // the two duplicates.
    let state = review(&state, 9000, &legs(&[OUT_150, OUT_99_99]), Flagged);
    let state = review(&state, 9001, &legs(&[NO_PARTY]), Reviewed);
    let state = review(&state, 9002, &legs(&[TWIN_A]), Reviewed);

    // A record passes when one leg it governs passes, and sorts by its
    // smallest target.
    let in_order = |mut items: Vec<(RecordId, RecordId)>| {
        items.sort();
        items.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
    };
    let record = |n: u32, smallest: u32| (leg(smallest).into(), id::<RecordId>(n));
    let unreviewed = |n: u32| (leg(n).into(), leg(n).into());
    let smaller = if leg(OUT_150) < leg(OUT_99_99) {
        OUT_150
    } else {
        OUT_99_99
    };
    let large = listed(&state, &tested(&[], at_least_100));
    assert_eq!(
        large,
        in_order(vec![record(9000, smaller), unreviewed(IN_100)])
    );
    let twins = listed(&state, &tested(&[], suspected_duplicate));
    assert_eq!(
        twins,
        in_order(vec![record(9002, TWIN_A), unreviewed(TWIN_B)])
    );

    // With `dispositions: [Unreviewed]`, each filter lists only the
    // unreviewed legs that pass it.
    let only_unreviewed =
        |set: fn(&mut ReviewFilterV1)| listed(&state, &tested(&[Unreviewed], set));
    assert_eq!(only_unreviewed(new_counterparty), legs(&[P_DAY_1]));
    assert_eq!(only_unreviewed(at_least_100), legs(&[IN_100]));
    assert_eq!(only_unreviewed(suspected_duplicate), legs(&[TWIN_B]));
}

// CUR-037 leg values: one leg of each kind, all on CARD.
const OWNED: u32 = 11_000;
const NAMED: u32 = 11_100;
const DISPUTED: u32 = 11_200;
const DIVIDED: u32 = 11_300;
const LABELED: u32 = 11_400;
const BLANK: u32 = 11_500;

#[test]
fn cur_037_leg_values() {
    // P and Q, whose aliases match the descriptions P CO and SHARED, the
    // categories Groceries and Household, and the tags Travel and Flights.
    let state = organized(
        &parties(&accounts()),
        OrganizationChangeV1 {
            records: vec![
                define(
                    GROCERIES,
                    OrganizationKindV1::Category { parent: None },
                    "Groceries",
                ),
                define(
                    HOUSEHOLD,
                    OrganizationKindV1::Category { parent: None },
                    "Household",
                ),
                define(TRAVEL, OrganizationKindV1::Tag { parent: None }, "Travel"),
                define(
                    FLIGHTS,
                    OrganizationKindV1::Tag {
                        parent: Some(id(TRAVEL)),
                    },
                    "Flights",
                ),
            ],
            values: vec![],
        },
    );
    // Six live legs and no review record. BLANK's source reports its
    // description as null; OWNED's, DIVIDED's and LABELED's report none.
    let mut state = state;
    let text = |text: &str| Some(SourceValue::Known(text.to_string()));
    for (n, cents, description) in [
        (OWNED, -1_000, None),
        (NAMED, -2_000, text("P CO")),
        (DISPUTED, -3_000, text("SHARED")),
        (DIVIDED, -10_000, None),
        (LABELED, -5_000, None),
        (BLANK, -700, Some(SourceValue::Null)),
    ] {
        state = described(&state, n, cents, CARD, EXPENSE, "2026-11-05", description);
    }
    // The owner names OWNED's party, splits DIVIDED −60.00 to Groceries and
    // −40.00 to Household, and tags LABELED with Travel and Flights.
    let portion = |category: u32, cents: i128| CategoryPortionV1 {
        category: id(category),
        amount: usd(cents),
    };
    let mut portions = vec![portion(GROCERIES, -6_000), portion(HOUSEHOLD, -4_000)];
    portions.sort_by_key(|p| p.category);
    let mut tags = vec![id(TRAVEL), id(FLIGHTS)];
    tags.sort();
    let state = organized(
        &state,
        OrganizationChangeV1 {
            records: vec![],
            values: vec![
                valued(
                    OrganizationFieldV1::Party,
                    OWNED,
                    LegValueV1::Definition(id(PARTY_P)),
                ),
                valued(
                    OrganizationFieldV1::Category,
                    DIVIDED,
                    LegValueV1::Amounts(portions.clone()),
                ),
                valued(
                    OrganizationFieldV1::Tag,
                    LABELED,
                    LegValueV1::Tags(tags.clone()),
                ),
            ],
        },
    );

    // The register and the inbox list the six legs with equal values.
    let card = register(&[CARD], None, None);
    let page = history(&state, &card);
    assert_eq!(page.next_cursor, None);
    let registered: BTreeMap<LegId, LegValuesV1> = (page.items.iter())
        .chain(&page.unknown_date_bucket)
        .map(|item| (item.leg, item.values.clone()))
        .collect();
    let inbox = query(&state, &filter(&[], &[]));
    assert_eq!(inbox.next_cursor, None);
    let unreviewed: BTreeMap<LegId, LegValuesV1> = (inbox.items.iter())
        .map(|item| match item {
            ReviewItemV1::Unreviewed(activity) => (activity.leg, activity.values.clone()),
            Recorded(record) => panic!("no review record is listed: {record:?}"),
        })
        .collect();
    assert_eq!(registered, unreviewed);
    let mut six = [OWNED, NAMED, DISPUTED, DIVIDED, LABELED, BLANK].map(leg);
    six.sort();
    assert_eq!(registered.keys().copied().collect::<Vec<_>>(), six);

    // Each leg's values, as the engine's precedence resolves them.
    use OrganizationTierV1::{Owner, Provider};
    let party_p = |tier| ResolvedValueV1::Known {
        tier,
        value: OrganizationValueV1::Reference(id(PARTY_P)),
    };
    let values = |n: u32| registered[&leg(n)].clone();
    assert_eq!(
        values(OWNED),
        LegValuesV1 {
            party: party_p(Owner),
            ..unknown_values()
        }
    );
    assert_eq!(
        values(NAMED),
        LegValuesV1 {
            party: party_p(Provider),
            description: SourceValue::Known("P CO".into()),
            ..unknown_values()
        }
    );
    assert_eq!(
        values(DISPUTED),
        LegValuesV1 {
            party: ResolvedValueV1::Conflict { tier: Provider },
            description: SourceValue::Known("SHARED".into()),
            ..unknown_values()
        }
    );
    let split = LegValuesV1 {
        category: ResolvedValueV1::Split {
            tier: Owner,
            portions,
        },
        ..unknown_values()
    };
    assert_eq!(values(DIVIDED), split);
    assert_eq!(
        values(LABELED),
        LegValuesV1 {
            tags: ResolvedValueV1::Tags { tier: Owner, tags },
            ..unknown_values()
        }
    );
    assert_eq!(
        values(BLANK),
        LegValuesV1 {
            description: SourceValue::Null,
            ..unknown_values()
        }
    );

    // Under a Groceries filter, DIVIDED lists its Groceries portion, and
    // its values still list both portions.
    let mut groceries = card.clone();
    groceries.categories = vec![id(GROCERIES)];
    let filtered = history(&state, &groceries);
    let listed: Vec<_> = (filtered.items.iter())
        .map(|item| (item.leg, item.amount.clone(), item.values.clone()))
        .collect();
    let portion = SourceValue::Known(usd(-6_000));
    assert_eq!(listed, [(leg(DIVIDED), portion, split)]);
}
