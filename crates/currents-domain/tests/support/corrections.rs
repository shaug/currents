//! Synthetic fixtures shared by the segment replacement, reinterpretation and
//! correction tests. Account A (id 10) is anchored at 3,300 USD at the end of
//! 2026-11-01. Include it beside `support/recognition.rs` as `fixture` and
//! `support/admission.rs` as `admission`.
use super::admission::{admit, invalidating, planned};
use super::fixture::*;
use currents_accounting::AccountingAdapter;
use currents_domain::{
    catalog::CatalogEngine,
    recognition::RecognitionEngine,
    segments::{SegmentEngine, SegmentPreviewV1},
};
use currents_types::segments::{MovementBackfillV1, SegmentBackfillV1, SegmentReplacementV1};
use currents_types::{
    accounting::{FrozenEntryV1, NativeAccountMappingV1, RecognitionEntries},
    amount::Amount,
    associations::AssociationRevisionV1,
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    evidence::{BalanceFacetKindV1, BalanceKindV1, ObservationKind},
    ids::{AccountId, AdoptionId, CommitSeq, Digest, LegId, RecognitionId, RecordId, UnitId},
    ledger::{AccountClass, AccountingSegmentV1, NormalSign, RecognitionCorrectionRevisionV1},
    organization::OrganizationKindV1,
    policy::PolicyReferenceV1,
    recognition::{
        AccountOriginV1, ActivityRequestV1, ControlRoleV1, InternalAccountV1, OpeningBasisV1,
        SourceFacetBindingV1,
    },
    reconciliation::{ReconciliationClaimV1, ReconciliationStatus},
    records::AuthoritativeRecordV1,
    state::{DomainState, Records},
    time::{Date, DateBasis, DateScope, SourceValue, TemporalValue},
};
use std::collections::{BTreeMap, BTreeSet};
pub const OLD_SEGMENT: u32 = 707;
pub const EQUITY: u32 = 50;
pub const EXPENSE: u32 = 30;

pub fn account(n: u32) -> AccountId {
    id::<AccountId>(n)
}
pub fn recognition(n: u32) -> RecognitionId {
    id::<RecognitionId>(n)
}

pub type Snapshot = (
    CommitSeq,
    Digest,
    Records,
    RecognitionEntries,
    BTreeSet<RecognitionId>,
);
pub fn snapshot(state: &DomainState) -> Snapshot {
    let index = state.accounting().unwrap();
    (
        state.through(),
        state.domain_digest(),
        state.records().clone(),
        index.recognitions.clone(),
        index.reversed.clone(),
    )
}
/// Native balances: every frozen posting of every recognition still active.
pub fn balances(state: &DomainState) -> BTreeMap<AccountId, Amount> {
    let index = state.accounting().unwrap();
    let mut totals = BTreeMap::new();
    for (id, entries) in &index.recognitions {
        if index.reversed.contains(id) {
            continue;
        }
        for posting in entries.iter().flat_map(|e| &e.postings) {
            let total = totals
                .entry(posting.original.account_id)
                .or_insert(amount(0));
            *total = total
                .checked_add(&posting.original.amount, "amount")
                .unwrap();
        }
    }
    totals
}
/// The contract fixture record of `kind`.
pub fn fixture_record(kind: &str) -> AuthoritativeRecordV1 {
    let fixtures: Vec<AuthoritativeRecordV1> = serde_json::from_str(include_str!(
        "../../../../fixtures/contracts/v1/records.json"
    ))
    .unwrap();
    fixtures
        .into_iter()
        .find(|r| serde_json::to_value(r).unwrap()["kind"] == kind)
        .unwrap()
}
pub fn civil(day: &str) -> Date {
    let TemporalValue::Date { civil, .. } = date(day) else {
        panic!("civil date")
    };
    civil
}
/// Claim `n`, Proposed on account `on` from `start` through `end` by
/// effective date, with no explicit dependencies.
pub fn claim(n: u32, on: u32, start: &str, end: &str) -> ReconciliationClaimV1 {
    let AuthoritativeRecordV1::ReconciliationClaim(mut claim) =
        fixture_record("ReconciliationClaim")
    else {
        panic!("claim fixture")
    };
    claim.id = id(n);
    claim.scope = vec![account(on)];
    claim.cutoffs = DateScope {
        start: Some(civil(start)),
        end: Some(civil(end)),
        basis: DateBasis::Effective,
    };
    claim.status = ReconciliationStatus::Proposed;
    claim
}
/// Note `n` on `target`.
pub fn note(n: u32, target: LegId) -> AuthoritativeRecordV1 {
    let AuthoritativeRecordV1::Organization(mut note) = fixture_record("Organization") else {
        panic!("organization fixture")
    };
    note.id = id(n);
    note.revision.identity = note.id;
    note.kind = OrganizationKindV1::Note {
        targets: vec![target],
    };
    AuthoritativeRecordV1::Organization(note)
}
/// The state holding the fixed `claims`. Replay derives a committed claim
/// again from its request, and no request evaluates to these claims, so they
/// are placed in the state rather than committed.
pub fn holding(state: &DomainState, claims: Vec<AuthoritativeRecordV1>) -> DomainState {
    let mut state = state.clone();
    for record in claims {
        let AuthoritativeRecordV1::ReconciliationClaim(claim) = &record else {
            panic!("claims only")
        };
        state.records_mut().insert(claim.id.into(), record);
    }
    state
}
/// Commit `records` with no accounting effect, as their owners will.
pub fn recorded(state: &DomainState, records: Vec<AuthoritativeRecordV1>) -> DomainState {
    let reason = "Synthetic dependent records".into();
    let batch =
        AccountingAdapter::freeze(&AccountingIntent::NoEffect(NoEffectV1 { reason }), state)
            .unwrap();
    admit(state, &invalidating(state, records, &[], batch)).unwrap()
}

pub fn anchored() -> DomainState {
    anchored_with(&[])
}
/// Account A anchored as above, its opening including the movement facts
/// `(evidence, amount, date)`.
pub fn anchored_with(included: &[(u32, i128, &str)]) -> DomainState {
    let mut state = monetary_state();
    let mut opening = supported_opening(&mut state);
    let facts = included
        .iter()
        .map(|&(n, value, day)| dated(&mut state, n, value, day, ObservationKind::Movement))
        .collect();
    opening.opening_mut().included_activity = facts;
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balances(&state)[&account(10)], amount(3300));
    state
}
pub fn dated(
    state: &mut DomainState,
    n: u32,
    value: i128,
    day: &str,
    kind: ObservationKind,
) -> SourceFacetBindingV1 {
    let binding = evidence(state, n, value, None);
    let Some(AuthoritativeRecordV1::ObservationVersion(observation)) =
        state.records_mut().get_mut(&id(n))
    else {
        panic!("observation missing")
    };
    observation.temporal = date(day);
    observation.semantic_kind = kind;
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records_mut().get_mut(&id(n + 1))
    else {
        panic!("parse product missing")
    };
    product.product.facets[0].temporal = date(day);
    product.product.facets[0].kind = kind;
    product.balance_kinds = if kind == ObservationKind::Balance {
        vec![BalanceFacetKindV1 {
            facet: binding.facet,
            kind: BalanceKindV1::Unknown,
        }]
    } else {
        vec![]
    };
    binding
}
pub fn at(request: &mut ActivityRequestV1, day: &str) {
    for leg in &mut request.legs {
        leg.leg.effective = date(day);
        leg.leg.posting = date(day);
    }
    let terms = request.terms_mut();
    terms.bookkeeping_date = date(day);
    for posting in &mut terms.postings {
        posting.effective = date(day);
        posting.posting = date(day);
    }
}
/// A replacement with fresh identities from `base`: the opening draft, its
/// successor segment (`base + 17`) and each backfill against the expense account.
pub fn replacement_from(
    state: &mut DomainState,
    base: u32,
    opening: i128,
    cutoff: &str,
    backfill: &[(i128, &str)],
) -> SegmentReplacementV1 {
    let balance = dated(state, base, opening, cutoff, ObservationKind::Balance);
    let mut draft = posted(balance.clone(), base + 10, EQUITY);
    at(&mut draft, cutoff);
    draft.set_opening(OpeningBasisV1 {
        segment_id: id(base + 17),
        component_id: id(11),
        amount: balance.amount,
        cutoff: date(cutoff),
        evidence: balance,
        included_activity: vec![],
    });
    let backfill: Vec<_> = backfill
        .iter()
        .zip(0u32..)
        .map(|(&(value, day), i)| {
            let n = base + 100 + 20 * i;
            let source = dated(state, n, value, day, ObservationKind::Movement);
            let mut movement = posted(source, n + 10, EXPENSE);
            at(&mut movement, day);
            movement
        })
        .collect();
    let mut approved_accounts = vec![account(10), account(EQUITY)];
    if !backfill.is_empty() {
        approved_accounts.push(account(EXPENSE));
    }
    SegmentReplacementV1 {
        prior_segment: id(OLD_SEGMENT),
        opening: draft,
        approved_accounts,
        backfill: SegmentBackfillV1::Movements(MovementBackfillV1 {
            movements: backfill,
            transfers: vec![],
            reemissions: vec![],
        }),
    }
}
pub fn replacement(
    state: &mut DomainState,
    opening: i128,
    cutoff: &str,
    backfill: &[(i128, &str)],
) -> SegmentReplacementV1 {
    replacement_from(state, 3000, opening, cutoff, backfill)
}
pub fn ready(state: &DomainState, request: &SegmentReplacementV1) -> DecisionPlan {
    match SegmentEngine::replace(state, request) {
        Ok(SegmentPreviewV1::Ready(plan)) => *plan,
        other => panic!("expected a ready plan: {other:?}"),
    }
}
pub fn on_account(entry: &FrozenEntryV1, n: u32) -> Amount {
    entry
        .postings
        .iter()
        .find(|p| p.original.account_id == account(n))
        .unwrap()
        .original
        .amount
}
pub fn successor(plan: &DecisionPlan) -> &AccountingSegmentV1 {
    let mut segments = plan.records.iter().filter_map(|r| match r {
        AuthoritativeRecordV1::AccountingSegment(s) => Some(s),
        _ => None,
    });
    let segment = segments.next().unwrap();
    assert!(segments.next().is_none());
    segment
}

// Cross-account closures. Account C (id 60) is external, account 80 is the
// clearing account and account 70 is a second external account. A sent 1,000
// USD to C on 2026-10-31; C's receipt on 2026-11-02 is recognized in transfer
// family 1650 with clearing open, because association admission refuses A's
// leg at or before A's cutoff.
pub const C: u32 = 60;
pub const CLEARING: u32 = 80;
pub fn declare(state: &mut DomainState, n: u32, role: Option<ControlRoleV1>) {
    declare_as(state, n, AccountClass::Asset, NormalSign::Debit, role);
}
/// Declare account `n` of `class`, internal with `role` when there is one.
pub fn declare_as(
    state: &mut DomainState,
    n: u32,
    class: AccountClass,
    sign: NormalSign,
    role: Option<ControlRoleV1>,
) {
    let mut request = catalog();
    request.revision_id = id(n + 2);
    request.catalog.component_id = id(n + 1);
    request.catalog.account_id = account(n);
    request.catalog.account_class = class;
    request.catalog.normal_sign = sign;
    request.ownership.account_id = account(n);
    if let Some(role) = role {
        request.origin = AccountOriginV1::Internal(InternalAccountV1 {
            role,
            created_at: date("2026-01-01"),
        });
    }
    let plan = CatalogEngine::set(state, &request).unwrap();
    apply(state, &plan);
    state.accounting_mut().unwrap().accounts.insert(
        account(n),
        NativeAccountMappingV1 {
            account_id: account(n),
            unit_id: id::<UnitId>(1),
            account_class: class,
            path: format!("Currents:A{}", id::<RecordId>(n).uuid().simple()),
        },
    );
}
/// Native postings on account `n` by value date, from active recognitions.
pub fn dated_postings(state: &DomainState, n: u32) -> Vec<(String, Amount)> {
    let index = state.accounting().unwrap();
    let mut postings: Vec<_> = index
        .recognitions
        .iter()
        .filter(|(id, _)| !index.reversed.contains(id))
        .flat_map(|(_, entries)| entries)
        .flat_map(|e| {
            e.postings
                .iter()
                .filter(|p| p.original.account_id == account(n))
                .map(|p| (e.value_date.clone(), p.original.amount))
        })
        .collect();
    postings.sort_by(|a, b| a.0.cmp(&b.0));
    postings
}
pub fn revision(plan: &DecisionPlan) -> &AssociationRevisionV1 {
    let mut revisions = plan.records.iter().filter_map(|r| match r {
        AuthoritativeRecordV1::AssociationRevision(v) => Some(v),
        _ => None,
    });
    let revision = revisions.next().unwrap();
    assert!(revisions.next().is_none());
    revision
}

/// The movement binding that `dated` made for evidence `n`.
pub fn binding_of(state: &DomainState, n: u32) -> SourceFacetBindingV1 {
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records().get(&id(n + 1))
    else {
        panic!("parse product missing")
    };
    let SourceValue::Known(amount) = product.product.facets[0].amount else {
        panic!("amount missing")
    };
    SourceFacetBindingV1 {
        observation: id(n),
        parse_product: id(n + 1),
        facet: product.product.facets[0].lineage_key,
        amount,
    }
}
// Dependent records. On account A, claim K1 covers 2026-10-01 to 2026-10-31
// and K2 covers 2026-11-05 to 2026-11-30. On C, K3 covers November. Note N1
// targets the transfer's leg on C; note N2 targets A's old opening leg.
pub const K1: u32 = 4001;
pub const K2: u32 = 4002;
pub const K3: u32 = 4003;
pub fn claims() -> Vec<AuthoritativeRecordV1> {
    [
        claim(K1, 10, "2026-10-01", "2026-10-31"),
        claim(K2, 10, "2026-11-05", "2026-11-30"),
        claim(K3, C, "2026-11-01", "2026-11-30"),
    ]
    .into_iter()
    .map(AuthoritativeRecordV1::ReconciliationClaim)
    .collect()
}

/// Account A without an anchor, so activity may sit in October.
pub fn unanchored() -> DomainState {
    monetary_state()
}
/// A standalone -25 USD purchase on A on `day`, recognition `n + 13`.
pub fn purchase(state: &DomainState, n: u32, day: &str) -> DomainState {
    let mut state = state.clone();
    let source = dated(&mut state, n, -25, day, ObservationKind::Movement);
    let mut request = posted(source, n + 10, EXPENSE);
    at(&mut request, day);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    admit(&state, &planned(&state, &plan)).unwrap()
}
pub const WAGES: u32 = 45;
pub const EXPENSE_B: u32 = 35;
pub const CARD: u32 = 90;
pub const CARD_PURCHASE: u32 = 8050;

pub fn governing() -> PolicyReferenceV1 {
    PolicyReferenceV1 {
        identity: id(104),
        version: 1,
    }
}
/// Unanchored checking (A) with wages income, a second expense account (B),
/// an external card account and a clearing account.
pub fn reinterpretable() -> DomainState {
    let mut state = unanchored();
    let income = Some(ControlRoleV1::IncomeFlow);
    declare_as(
        &mut state,
        WAGES,
        AccountClass::Income,
        NormalSign::Credit,
        income,
    );
    let expense = Some(ControlRoleV1::ExpenseFlow);
    declare_as(
        &mut state,
        EXPENSE_B,
        AccountClass::Expense,
        NormalSign::Debit,
        expense,
    );
    declare_as(
        &mut state,
        CARD,
        AccountClass::Liability,
        NormalSign::Credit,
        None,
    );
    declare(&mut state, CLEARING, Some(ControlRoleV1::Clearing));
    state
}
/// A 96 USD card purchase on 2026-11-03, adopted to expense account A.
/// Its recognition is `CARD_PURCHASE + 13`.
pub fn card_purchase() -> DomainState {
    let (state, source) = card_source();
    bought(&state, source, None)
}
pub fn card_source() -> (DomainState, SourceFacetBindingV1) {
    let mut state = reinterpretable();
    let source = dated(
        &mut state,
        CARD_PURCHASE,
        -96,
        "2026-11-03",
        ObservationKind::Movement,
    );
    (state, source)
}
/// The card purchase of `source`, consuming `prior_pending` when given.
pub fn bought(
    state: &DomainState,
    source: SourceFacetBindingV1,
    prior_pending: Option<AdoptionId>,
) -> DomainState {
    let mut request = posted(source, CARD_PURCHASE + 10, EXPENSE);
    at(&mut request, "2026-11-03");
    request.legs[0].leg.account_id = account(CARD);
    request.terms_mut().postings[0].account_id = account(CARD);
    request.movement_mut().prior_pending = prior_pending;
    let plan = RecognitionEngine::adopt(state, &request).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}
pub fn reinterpret(
    state: &DomainState,
    revision: u32,
    request: &currents_types::ledger::CorrectionV1,
    unresolved: Option<u32>,
) -> Result<DecisionPlan, EngineError> {
    currents_domain::correction::CorrectionEngine::reinterpret(
        state,
        id(revision),
        request,
        &governing(),
        unresolved.map(account),
    )
}
pub fn correction_revision(plan: &DecisionPlan) -> &RecognitionCorrectionRevisionV1 {
    let Some(AuthoritativeRecordV1::RecognitionCorrectionRevision(revision)) = plan.records.first()
    else {
        panic!("the plan starts with its revision")
    };
    revision
}
/// The native balance of account `n`, zero when nothing posts to it.
pub fn balance(state: &DomainState, n: u32) -> Amount {
    balances(state)
        .get(&account(n))
        .copied()
        .unwrap_or(amount(0))
}
