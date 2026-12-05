//! CUR-021 security and position declarations, trades and holdings
//! snapshots, using synthetic identities and exact public interfaces.
use currents_accounting::AccountingAdapter;
use currents_domain::{
    associations::IdentityEngine,
    catalog::CatalogEngine,
    correction::{CorrectionEngine, CorrectionPreviewV1},
    evidence::{EvidenceEngine, ValidatedEvidenceBatchV1},
    investments::{
        InvestmentEngine, ValuationEngine,
        holdings::SnapshotUnmappedV1,
        quantity::{OpeningCohortV1, PositionHoldingsV1, PositionTransferV1},
    },
    position::PositionEngine,
    recognition::RecognitionEngine,
    reconciliation::ReconciliationEngine,
    segments::SegmentEngine,
};
use currents_types::reconciliation::{ClaimApplicabilityV1, InvalidationReasonV1};
use currents_types::segments::{
    MovementBackfillV1, ReemissionV1, SegmentBackfillV1, SegmentReplacementV1,
};
use currents_types::{
    accounting::{FrozenNativeOperationV1, FrozenPostingV1},
    amount::Amount,
    associations::{
        AssociationRequestV1, AssociationRevisionV1, FacetAllocationModeV1,
        QuantifiedFacetAllocationV1, RelationshipSourceRowV1,
    },
    errors::{EngineError, ErrorClass},
    evidence::{
        CaptureBatch, CoverageStatus, EvidenceAllocationV1, ObservationKind, RelationshipKind,
    },
    ids::{
        AccountId, CaptureId, ClaimId, DatasetId, Fraction, LegId, ObservationId, RecognitionId,
        RecordId, UnitId,
    },
    investments::{
        AccountValuationV1, CashInLieuRequestV1, CashValueV1, CorporateActionRequestTermsV1,
        CorporateActionRequestV1, HoldingAbsenceV1, HoldingValueV1, HoldingsSnapshotV1,
        ReinvestmentRequestV1, ReportedValueV1, SecurityDeclarationV1, SecurityMappingV1,
        SecuritySourceIdV1, SecurityV1, ShareV1, SplitAdjustmentRequestV1, SplitV1, TradeRequestV1,
        TradeSideV1, UnknownValueV1,
    },
    ledger::{
        CorrectionV1, DecisionKind, FinancialEventV1, FinancialLegV1, PostingV1, RecognitionKind,
        UnitKind,
    },
    measure::Quantity,
    planning::CivilDateV1,
    policy::PolicyReferenceV1,
    queries::{AccountScope, MissingInputV1},
    recognition::{
        AccountOriginV1, ActivityRequestV1, AdoptedLegV1, ControlRoleV1, SourceFacetBindingV1,
    },
    reconciliation::{
        ClaimReasonV1, QuantityMismatchV1, ReconciliationClaimV1, ReconciliationKindV1,
        ReconciliationRequestV1, ReconciliationStatus,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan},
    state::DomainState,
    time::{Date, DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use std::collections::BTreeMap;
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::refusal::{Refusal, refuses};
use admission::*;
#[path = "support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
#[path = "support/investments.rs"]
#[allow(dead_code)]
mod investments;
#[path = "support/security_transfers.rs"]
#[allow(dead_code)]
mod security_transfers;
#[path = "support/transfers.rs"]
#[allow(dead_code)]
mod transfer_fixtures;
use investments::*;
use security_transfers::security_family;

fn mapping(identifier: SecuritySourceIdV1) -> SecurityMappingV1 {
    SecurityMappingV1 {
        identifier,
        reason: "Owner confirmed the same instrument".into(),
    }
}

/// The current revision of security `identity`, revised as record `n`.
fn revision(state: &DomainState, identity: u32, n: u32) -> SecurityV1 {
    let mut next = InvestmentEngine::current(state, id(identity)).unwrap();
    next.revision = RevisionV1 {
        identity: next.revision.identity,
        version: next.revision.version + 1,
        prior: Some(next.id),
    };
    next.id = id(n);
    next
}

#[test]
fn cur_021_security_identity_requires_source_identifier() {
    let state = monetary_state();
    let plan = InvestmentEngine::declare_security(&state, &seca()).unwrap();
    let AccountingIntent::MetadataDeclaration(declared) = &plan.accounting else {
        panic!("a security declaration is metadata only")
    };
    assert!(declared.accounts.is_empty());
    let [unit] = declared.units.as_slice() else {
        panic!("one security unit")
    };
    assert_eq!(unit.kind, UnitKind::Security);
    assert_eq!(unit.exponent, 4);
    assert_eq!(unit.id, unit_id(SECA_UNIT));
    let [
        AuthoritativeRecordV1::UnitCatalog(catalog),
        AuthoritativeRecordV1::Security(security),
    ] = plan.records.as_slice()
    else {
        panic!("a unit catalog and a security record")
    };
    assert_eq!(catalog.units, vec![unit.clone()]);
    assert_eq!(security.unit_id, unit.id);
    assert_eq!(
        security.source_identifiers,
        vec![source_id(BROKER, "SYN-0001")]
    );
    assert!(plan.invalidations.is_empty());

    // A symbol alone is not identity.
    let mut symbol_only = seca();
    symbol_only.security.source_identifiers.clear();
    refuses(
        InvestmentEngine::declare_security(&state, &symbol_only),
        "source_identifiers",
    );
    // A security unit is a security unit.
    let mut currency = seca();
    currency.unit.kind = UnitKind::Currency;
    refuses(
        InvestmentEngine::declare_security(&state, &currency),
        "unit.kind",
    );

    // The same symbol with another identifier is another security.
    let mut state = with_seca();
    let plan = InvestmentEngine::declare_security(&state, &secb()).unwrap();
    let AccountingIntent::MetadataDeclaration(declared) = &plan.accounting else {
        panic!("metadata only")
    };
    assert_eq!(declared.units[0].id, unit_id(SECB_UNIT));
    assert_ne!(unit_id(SECB_UNIT), unit_id(SECA_UNIT));
    commit_metadata(&mut state, &plan);
    let second = InvestmentEngine::current(&state, id(SECB)).unwrap();
    assert_eq!(second.display_symbol.as_deref(), Some("SYNA"));
    assert_eq!(second.unit_id, unit_id(SECB_UNIT));

    // SYN-0001 already identifies SECA.
    let mut joined = revision(&state, SECB, SECB + 3);
    joined
        .local_mappings
        .push(mapping(source_id(BROKER, "SYN-0001")));
    refuses(
        InvestmentEngine::revise_security(&state, &joined),
        "source_identifiers",
    );
    let again = declaration(6020, "SCC", "SYN-0001", 4);
    refuses(
        InvestmentEngine::declare_security(&state, &again),
        "source_identifiers",
    );
}

#[test]
fn cur_021_local_mapping_joins_sources() {
    let mut state = with_seca();
    let alt = source_id(OTHER_SOURCE, "ALT-77");
    // The other source reports SYNA as its symbol, but a symbol is not identity.
    assert_eq!(InvestmentEngine::resolve(&state, &alt).unwrap(), None);
    assert_eq!(
        InvestmentEngine::resolve(&state, &source_id(OTHER_SOURCE, "SYNA")).unwrap(),
        None
    );

    let mut joined = revision(&state, SECA, SECA + 3);
    joined.local_mappings.push(mapping(alt.clone()));
    let plan = InvestmentEngine::revise_security(&state, &joined).unwrap();
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    assert_eq!(
        plan.records,
        vec![AuthoritativeRecordV1::Security(joined.clone())]
    );
    commit_metadata(&mut state, &plan);
    let found = InvestmentEngine::resolve(&state, &alt).unwrap().unwrap();
    assert_eq!(found, joined);
    assert_eq!(found.revision.identity, id(SECA));
    assert_eq!(found.unit_id, unit_id(SECA_UNIT));
    assert_eq!(
        InvestmentEngine::resolve(&state, &source_id(BROKER, "SYN-0001")).unwrap(),
        Some(joined)
    );

    // A revision keeps every identifier and mapping and extends the head.
    let mut dropped = revision(&state, SECA, SECA + 4);
    dropped.local_mappings.clear();
    refuses(
        InvestmentEngine::revise_security(&state, &dropped),
        "source_identifiers",
    );
    let mut fork = revision(&state, SECA, SECA + 4);
    fork.revision.prior = Some(id(SECA));
    refuses(InvestmentEngine::revise_security(&state, &fork), "revision");
    let mut moved = revision(&state, SECA, SECA + 4);
    moved.unit_id = unit_id(1);
    refuses(InvestmentEngine::revise_security(&state, &moved), "unit_id");
}

#[test]
fn cur_021_control_roles_follow_unit_kind() {
    let state = with_seca();
    let usd = unit_id(1);
    let seca_unit = unit_id(SECA_UNIT);
    for (n, role, unit) in [
        (6300, ControlRoleV1::QuantityControl, seca_unit),
        (6310, ControlRoleV1::InvestmentCarrying, usd),
        (6320, ControlRoleV1::DisposalClearing, usd),
        // Shares in transit between accounts clear in their own unit.
        (6340, ControlRoleV1::Clearing, seca_unit),
    ] {
        let plan = CatalogEngine::set(&state, &account(n, unit, control(role))).unwrap();
        let AccountingIntent::MetadataDeclaration(declared) = plan.accounting else {
            panic!("{role:?} declares metadata")
        };
        assert_eq!(declared.accounts[0].unit_id, unit);
    }
    let mut refused = vec![
        (ControlRoleV1::QuantityControl, usd),
        (ControlRoleV1::InvestmentCarrying, seca_unit),
        (ControlRoleV1::DisposalClearing, seca_unit),
    ];
    for role in [
        ControlRoleV1::OpeningEquity,
        ControlRoleV1::UnresolvedEquity,
        ControlRoleV1::IncomeFlow,
        ControlRoleV1::ExpenseFlow,
        ControlRoleV1::TaxPrepayment,
    ] {
        refused.push((role, seca_unit));
        // Each existing role keeps declaring in a currency.
        let plan = CatalogEngine::set(&state, &account(6330, usd, control(role)));
        assert!(plan.is_ok(), "{role:?} in USD");
    }
    for (role, unit) in refused {
        refuses(
            CatalogEngine::set(&state, &account(6330, unit, control(role))),
            "catalog.unit_id",
        );
    }
    // An external account may hold a security quantity.
    assert!(CatalogEngine::set(&state, &account(Q, seca_unit, AccountOriginV1::External)).is_ok());
}

#[test]
fn cur_021_position_links_security_accounts() {
    let mut state = world();
    let plan = InvestmentEngine::declare_security(&state, &secb()).unwrap();
    commit_metadata(&mut state, &plan);
    for request in [
        account(USD_HOLDING, unit_id(1), AccountOriginV1::External),
        account(QB, unit_id(SECB_UNIT), AccountOriginV1::External),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }

    let linked = position(6200, SECA, Q, K);
    let plan = InvestmentEngine::declare_position(&state, &linked).unwrap();
    assert_eq!(
        plan.records,
        vec![AuthoritativeRecordV1::Position(linked.clone())]
    );
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));

    // The quantity account is in USD, or holds another security.
    for bad in [
        position(6201, SECA, USD_HOLDING, K),
        position(6202, SECA, QB, K),
    ] {
        refuses(
            InvestmentEngine::declare_position(&state, &bad),
            "quantity_account",
        );
    }
    // The carrying account is not a carrying-amount control account.
    refuses(
        InvestmentEngine::declare_position(&state, &position(6203, SECA, Q, 10)),
        "carrying_account",
    );

    commit_metadata(&mut state, &plan);
    // Q already belongs to SECA's position.
    refuses(
        InvestmentEngine::declare_position(&state, &position(6204, SECA, Q, K)),
        "quantity_account",
    );
}

#[test]
fn cur_021_ordinary_adoption_refuses_security_postings() {
    let mut state = world();
    let binding = quantity_evidence(&mut state, 200, units(10, SECA_UNIT));
    let mut request = posted(binding.clone(), 300, 40);
    request.legs[0].leg.account_id = account_id(Q);
    let terms = request.terms_mut();
    terms.postings[0].account_id = account_id(Q);
    request.movement_mut().unresolved_account = Some(account_id(40));
    refuses(RecognitionEngine::adopt(&state, &request), "kind");
    // Nor against quantity control in the same unit.
    let mut controlled = request.clone();
    let terms = controlled.terms_mut();
    terms.postings[1].account_id = account_id(QUANTITY_CONTROL);
    controlled.movement_mut().unresolved_account = None;
    refuses(RecognitionEngine::adopt(&state, &controlled), "kind");
    // Nor as pending exposure.
    let mut exposure = pending(binding, 300);
    exposure.legs[0].leg.account_id = account_id(Q);
    refuses(RecognitionEngine::adopt(&state, &exposure), "kind");

    // An ordinary 96 USD purchase on B still adopts.
    let purchase = evidence(&mut state, 400, -96, None);
    let plan = RecognitionEngine::adopt(&state, &posted(purchase, 500, 30)).unwrap();
    assert!(matches!(&plan.accounting, AccountingIntent::Recognitions(r) if r.len() == 1));
}

#[test]
fn cur_021_replay_readmits_declarations() {
    let mut state = monetary_state();
    let replay = |state: &mut DomainState, plan: DecisionPlan| {
        *state = admitted(state, &plan);
    };
    let plan = InvestmentEngine::declare_security(&state, &seca()).unwrap();
    replay(&mut state, plan);
    let plan = InvestmentEngine::declare_security(&state, &secb()).unwrap();
    replay(&mut state, plan);
    let mut joined = revision(&state, SECA, SECA + 3);
    joined
        .local_mappings
        .push(mapping(source_id(OTHER_SOURCE, "ALT-77")));
    let plan = InvestmentEngine::revise_security(&state, &joined).unwrap();
    replay(&mut state, plan);
    for request in [
        account(Q, unit_id(SECA_UNIT), AccountOriginV1::External),
        account(K, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
        account(
            QUANTITY_CONTROL,
            unit_id(SECA_UNIT),
            control(ControlRoleV1::QuantityControl),
        ),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        replay(&mut state, plan);
    }
    let plan = InvestmentEngine::declare_position(&state, &position(6200, SECA, Q, K)).unwrap();
    replay(&mut state, plan);
    assert_eq!(
        InvestmentEngine::resolve(&state, &source_id(OTHER_SOURCE, "ALT-77")).unwrap(),
        Some(joined)
    );
    assert!(matches!(
        state.records().get(&id(6200)),
        Some(AuthoritativeRecordV1::Position(_))
    ));

    // A new security that names SECA's unit, declared by an earlier commit.
    let mut borrowed = declaration(6020, "SCC", "SYN-0003", 4);
    borrowed.security.unit_id = unit_id(SECA_UNIT);
    refused(
        &state,
        vec![AuthoritativeRecordV1::Security(borrowed.security.clone())],
        "unit_catalog",
    );
    // A unit catalog in the same commit that declares another unit.
    let own = declaration(6020, "SCC", "SYN-0003", 4);
    let plan = InvestmentEngine::declare_security(&state, &own).unwrap();
    let mut records = plan.records.clone();
    records[1] = AuthoritativeRecordV1::Security(borrowed.security);
    refused(&state, records, "unit_catalog");
    // A security unit with no security record.
    refused(
        &state,
        vec![plan.records[0].clone()],
        ErrorClass::UnsupportedVersion,
    );
    // A forged position whose quantity account is in USD.
    refused(
        &state,
        vec![AuthoritativeRecordV1::Position(position(6201, SECB, 10, K))],
        "quantity_account",
    );
    // The declaration itself still replays at this head.
    admitted(&state, &plan);
}

/// The buy of 10 SECA for 1,000 USD on 2026-11-03, as trade 8200.
fn buy_of(state: &DomainState, rows: &Rows) -> TradeRequestV1 {
    trade(
        state,
        8200,
        TradeSideV1::Buy,
        Some(&rows.cash["buy"]),
        Some(&rows.quantity["buy"]),
        0,
    )
}

/// A trade posting in a unit its account does not hold is a wrong request,
/// which the owner corrects, even when that unit is unknown.
#[test]
fn trade_posting_in_another_unit_is_corrected_input() {
    let (state, rows) = trading();
    let mut buy = buy_of(&state, &rows);
    buy.terms.postings[0].amount = in_unit(buy.terms.postings[0].amount, id::<UnitId>(9_999));
    let error = InvestmentEngine::recognize(&state, &buy).unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidReference);
}

/// Each account whose balance differs between `before` and `after`, with
/// its change.
fn changes(before: &DomainState, after: &DomainState) -> BTreeMap<AccountId, Amount> {
    let (before, after) = (balances(before), balances(after));
    let mut changed = BTreeMap::new();
    for account in before.keys().chain(after.keys()) {
        let unit = before
            .get(account)
            .or(after.get(account))
            .unwrap()
            .unit_id();
        let zero = Amount::zero(unit);
        let old = before.get(account).copied().unwrap_or(zero);
        let new = after.get(account).copied().unwrap_or(zero);
        let delta = new
            .checked_add(&old.checked_neg().unwrap(), "amount")
            .unwrap();
        if delta.coefficient() != 0 {
            changed.insert(*account, delta);
        }
    }
    changed
}

/// Each `(account, whole units, unit)` as an expected change.
fn expect(entries: &[(u32, i128, u32)]) -> BTreeMap<AccountId, Amount> {
    entries
        .iter()
        .map(|(account, value, unit)| (account_id(*account), balance(*value, *unit)))
        .collect()
}

/// A correction that issues `original` again as recognition `n`, with
/// postings from `n + 1`.
fn reissued(state: &DomainState, original: RecognitionId, n: u32) -> CorrectionV1 {
    let Some(AuthoritativeRecordV1::Recognition(recognition)) =
        state.records().get(&RecordId::from(original))
    else {
        panic!("a recognition")
    };
    let mut again = recognition.clone();
    again.id = id::<RecognitionId>(n);
    for (k, posting) in again.postings.iter_mut().enumerate() {
        posting.id = id(n + 1 + u32::try_from(k).unwrap());
    }
    CorrectionV1 {
        active_recognition: original,
        replacement: vec![again],
        remapping: vec![],
        reason: "Synthetic identity correction".into(),
    }
}

#[test]
fn cur_021_1_buy_commits_cash_and_quantity() {
    let (state, rows) = trading();
    let buy = buy_of(&state, &rows);
    let plan = InvestmentEngine::recognize(&state, &buy).unwrap();
    let trades: Vec<_> = plan
        .records
        .iter()
        .filter_map(|r| match r {
            AuthoritativeRecordV1::Trade(t) => Some(t),
            _ => None,
        })
        .collect();
    let [record] = trades.as_slice() else {
        panic!("one trade record")
    };
    assert_eq!(record.position, id(P));
    assert_eq!(record.recognition, buy.terms.recognition_id);
    assert!(record.cash.is_some());
    assert!(record.quantity.is_some());

    // One native batch whose one entry balances each unit on its own.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let [FrozenNativeOperationV1::Entry(entry)] = batch.operations.as_slice() else {
        panic!("one entry")
    };
    let posted: BTreeMap<_, _> = entry
        .postings
        .iter()
        .map(|p| (p.original.account_id, p.original.amount))
        .collect();
    assert_eq!(
        posted,
        expect(&[
            (B, -1000, 1),
            (K, 1000, 1),
            (Q, 10, SECA_UNIT),
            (QUANTITY_CONTROL, -10, SECA_UNIT),
        ])
    );
    for unit in [unit_id(1), unit_id(SECA_UNIT)] {
        let total = entry
            .postings
            .iter()
            .filter(|p| p.unit.id == unit)
            .try_fold(Amount::zero(unit), |sum, p| {
                sum.checked_add(&p.original.amount, "amount")
            })
            .unwrap();
        assert_eq!(total.coefficient(), 0);
    }

    // Replay accepts the commit.
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(changes(&state, &next), posted);
    let holdings = InvestmentEngine::holdings(&next, id(P), civil("2026-11-30")).unwrap();
    assert_eq!(holdings.quantity, quantity_of(balance(10, SECA_UNIT)));
    assert_eq!(holdings.carrying, money_of(balance(1000, 1)));
    assert!(holdings.missing_quantity.is_empty() && holdings.missing_cash.is_empty());

    // Replay refuses frozen operations that hold only one side's postings.
    for unit in [unit_id(1), unit_id(SECA_UNIT)] {
        let mut one_side = batch.clone();
        let FrozenNativeOperationV1::Entry(entry) = &mut one_side.operations[0] else {
            panic!("an entry")
        };
        entry.postings.retain(|p| p.unit.id == unit);
        let c = candidate(&state, plan.records.clone(), rebound(one_side));
        rejected(&state, &c, ErrorClass::InvalidReference);
    }
}

#[test]
fn cur_021_1_sale_holds_proceeds_in_disposal_clearing() {
    let (state, rows) = trading();
    let bought = traded(&state, &buy_of(&state, &rows));
    let sale = trade(
        &bought,
        8300,
        TradeSideV1::Sell,
        Some(&rows.cash["sale"]),
        Some(&rows.quantity["sale"]),
        3,
    );
    let sold = traded(&bought, &sale);
    // Gross proceeds go to disposal clearing and the fee to expense once.
    // No income or gain account changes, and K keeps the buy's 1,000.
    assert_eq!(
        changes(&bought, &sold),
        expect(&[
            (B, 517, 1),
            (FEE_EXPENSE, 3, 1),
            (DISPOSAL_CLEARING, -520, 1),
            (Q, -4, SECA_UNIT),
            (QUANTITY_CONTROL, 4, SECA_UNIT),
        ])
    );
    assert_eq!(balances(&sold)[&account_id(K)], balance(1000, 1));
    let holdings = InvestmentEngine::holdings(&sold, id(P), civil("2026-11-30")).unwrap();
    assert_eq!(holdings.quantity, quantity_of(balance(6, SECA_UNIT)));
    assert_eq!(holdings.carrying, money_of(balance(1000, 1)));
    // Through the day before the sale, only the buy counts.
    let holdings = InvestmentEngine::holdings(&sold, id(P), civil("2026-11-09")).unwrap();
    assert_eq!(holdings.quantity, quantity_of(balance(10, SECA_UNIT)));
}

#[test]
fn cur_021_1_buy_fee_capitalized_once() {
    let (state, rows) = trading();
    let buy = trade(
        &state,
        8200,
        TradeSideV1::Buy,
        Some(&rows.cash["buy-with-fee"]),
        Some(&rows.quantity["buy-with-fee"]),
        5,
    );
    let next = traded(&state, &buy);
    assert_eq!(
        changes(&state, &next),
        expect(&[
            (B, -1005, 1),
            (K, 1005, 1),
            (Q, 10, SECA_UNIT),
            (QUANTITY_CONTROL, -10, SECA_UNIT),
        ])
    );
    // A buy's fee is not also an expense.
    let mut expensed = buy.clone();
    expensed.terms.postings[1].amount = amount(1000);
    expensed.terms.postings.push(PostingV1 {
        id: id(8290),
        account_id: account_id(FEE_EXPENSE),
        amount: amount(5),
        effective: date("2026-11-03"),
        posting: date("2026-11-03"),
    });
    refuses(
        InvestmentEngine::recognize(&state, &expensed),
        "terms.postings",
    );
}

#[test]
fn cur_021_1_missing_side_stays_explicit() {
    let (state, rows) = trading();
    let through = civil("2026-11-30");

    let cash = &rows.cash["buy"];
    let cash_only = trade(&state, 8200, TradeSideV1::Buy, Some(cash), None, 0);
    assert_eq!(cash_only.quantity, None);
    let next = traded(&state, &cash_only);
    assert_eq!(
        changes(&state, &next),
        expect(&[(B, -1000, 1), (K, 1000, 1)])
    );
    let holdings = InvestmentEngine::holdings(&next, id(P), through).unwrap();
    assert_eq!(holdings.missing_quantity, vec![id(8200)]);
    assert!(holdings.missing_cash.is_empty());
    assert_eq!(holdings.quantity, quantity_of(balance(0, SECA_UNIT)));
    assert_eq!(holdings.carrying, money_of(balance(1000, 1)));

    let quantity = &rows.quantity["buy"];
    let quantity_only = trade(&state, 8200, TradeSideV1::Buy, None, Some(quantity), 0);
    assert_eq!(quantity_only.cash, None);
    let next = traded(&state, &quantity_only);
    assert_eq!(
        changes(&state, &next),
        expect(&[(Q, 10, SECA_UNIT), (QUANTITY_CONTROL, -10, SECA_UNIT)])
    );
    let holdings = InvestmentEngine::holdings(&next, id(P), through).unwrap();
    assert_eq!(holdings.missing_cash, vec![id(8200)]);
    assert!(holdings.missing_quantity.is_empty());
    assert_eq!(holdings.quantity, quantity_of(balance(10, SECA_UNIT)));
    assert_eq!(holdings.carrying, money_of(balance(0, 1)));

    let neither = trade(&state, 8200, TradeSideV1::Buy, None, None, 0);
    refuses(InvestmentEngine::recognize(&state, &neither), "cash");
}

#[test]
fn cur_021_1_no_sum_of_dollars_and_shares() {
    let (state, rows) = trading();
    let buy = buy_of(&state, &rows);
    assert!(InvestmentEngine::recognize(&state, &buy).is_ok());
    let refused = |request: TradeRequestV1, refusal: Refusal| {
        refuses(InvestmentEngine::recognize(&state, &request), refusal);
    };
    // The postings are B, K, Q and quantity control. Here USD sums to
    // -1,000 and SECA to +1,000, and neither unit balances on its own.
    let mut mixed = buy.clone();
    let postings = &mut mixed.terms.postings;
    postings[2].amount = units(1000, SECA_UNIT);
    postings.remove(3);
    postings.remove(1);
    refused(mixed, "terms.postings".into());
    // A SECA posting on K.
    let mut on_carrying = buy.clone();
    on_carrying.terms.postings[1].amount = units(10, SECA_UNIT);
    refused(on_carrying, "terms.postings.amount".into());
    // A USD posting on Q.
    let mut on_quantity = buy.clone();
    on_quantity.terms.postings[2].amount = amount(10);
    refused(on_quantity, "terms.postings.amount".into());
    // 0.00001 SECA exceeds exponent 4, and the engine never rounds it.
    let mut fine = buy.clone();
    let tiny = Amount::new(1, 5, unit_id(SECA_UNIT)).unwrap();
    let Some(leg) = &mut fine.quantity else {
        panic!("a quantity leg")
    };
    leg.leg.movement = tiny;
    leg.leg.allocations[0].amount = tiny;
    leg.sources[0].amount = tiny;
    fine.terms.postings[2].amount = tiny;
    fine.terms.postings[3].amount = tiny.checked_neg().unwrap();
    refused(fine, ErrorClass::PrecisionOrOverflow.into());
}

#[test]
fn cur_021_corrections_refuse_trades() {
    let (state, rows) = trading();
    let buy = buy_of(&state, &rows);
    let mut state = traded(&state, &buy);
    let original = buy.terms.recognition_id;
    let request = reissued(&state, original, 8800);
    let policy = PolicyReferenceV1 {
        identity: id(104),
        version: 1,
    };
    refuses(
        CorrectionEngine::correct(&state, &request),
        ErrorClass::UnsupportedVersion,
    );
    refuses(
        CorrectionEngine::correct_durable(&state, id(8850), &request),
        ErrorClass::UnsupportedVersion,
    );
    refuses(
        CorrectionEngine::reinterpret(&state, id(8850), &request, &policy, None),
        ErrorClass::UnsupportedVersion,
    );
    let adoption = posted(rows.cash["sale"].clone(), 8700, 30);
    refuses(
        CorrectionEngine::replace_legs(&state, id(8850), &request, &adoption),
        ErrorClass::UnsupportedVersion,
    );

    // A correction of an ordinary 96 USD purchase on B still has a plan.
    let purchase = evidence(&mut state, 400, -96, None);
    let plan = RecognitionEngine::adopt(&state, &posted(purchase, 500, 30)).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let ordinary = reissued(&state, id::<RecognitionId>(503), 8900);
    assert!(CorrectionEngine::correct(&state, &ordinary).is_ok());

    // A segment replacement of B whose closure includes the buy.
    let (mut state, rows) = trading();
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let state = traded(&state, &buy_of(&state, &rows));
    let again = reissued(&state, original, 8800);
    let replacement = SegmentReplacementV1 {
        prior_segment: id(707),
        opening,
        approved_accounts: vec![account_id(B)],
        backfill: SegmentBackfillV1::Movements(MovementBackfillV1 {
            movements: vec![],
            transfers: vec![],
            reemissions: vec![ReemissionV1 {
                id: id(8960),
                original,
                replacement: again.replacement[0].clone(),
            }],
        }),
    };
    refuses(
        SegmentEngine::replace(&state, &replacement),
        ErrorClass::UnsupportedVersion,
    );
}

/// Quantity account QY of brokerage account Y, in SECA.
const QY: u32 = 6160;
/// Carrying accounts of positions PB and PY, in USD.
const KB: u32 = 6170;
const KY: u32 = 6180;
/// Quantity control in SECB.
const QB_CONTROL: u32 = 6190;
/// Position PB holds SECB on QB in X; position PY holds SECA on QY in Y.
const PB: u32 = 6210;
const PY: u32 = 6220;

/// A buy of `binding`'s quantity on `position` with no cash side, as trade
/// `n`, posting `account` against `control`.
fn quantity_buy(
    state: &DomainState,
    n: u32,
    position: u32,
    (account, control): (u32, u32),
    binding: &SourceFacetBindingV1,
) -> TradeRequestV1 {
    let mut request = trade(state, n, TradeSideV1::Buy, None, Some(binding), 0);
    request.position = id(position);
    let Some(leg) = &mut request.quantity else {
        panic!("a quantity side")
    };
    leg.leg.account_id = account_id(account);
    request.terms.postings[0].account_id = account_id(account);
    request.terms.postings[1].account_id = account_id(control);
    request
}

/// Brokerage account X holds SECA 6 on P and SECB 3 on PB; brokerage
/// account Y holds SECA 2 on PY. Trades recognize every quantity.
fn held() -> DomainState {
    let (mut state, rows) = trading();
    let plan = InvestmentEngine::declare_security(&state, &secb()).unwrap();
    commit_metadata(&mut state, &plan);
    for request in [
        account(QB, unit_id(SECB_UNIT), AccountOriginV1::External),
        account(
            QB_CONTROL,
            unit_id(SECB_UNIT),
            control(ControlRoleV1::QuantityControl),
        ),
        account(KB, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
        account(QY, unit_id(SECA_UNIT), AccountOriginV1::External),
        account(KY, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    for p in [position(PB, SECB, QB, KB), position(PY, SECA, QY, KY)] {
        let plan = InvestmentEngine::declare_position(&state, &p).unwrap();
        commit_metadata(&mut state, &plan);
    }
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let header = "original_id,amount,unit,effective,description\n";
    let b = format!("{header}buy-b,3,SCB,2026-11-04,synthetic buy of 3 SECB\n");
    let b = import(&mut state, &b, secb().unit, 8400);
    let y = format!("{header}buy-y,2,SCA,2026-11-05,synthetic buy of 2 SECA in Y\n");
    let y = import(&mut state, &y, seca().unit, 8500);
    let state = traded(&state, &buy_of(&state, &rows));
    let sale = trade(
        &state,
        8300,
        TradeSideV1::Sell,
        Some(&rows.cash["sale"]),
        Some(&rows.quantity["sale"]),
        3,
    );
    let state = traded(&state, &sale);
    let buy_b = quantity_buy(&state, 8600, PB, (QB, QB_CONTROL), &b["buy-b"]);
    let state = traded(&state, &buy_b);
    let buy_y = quantity_buy(&state, 8700, PY, (QY, QUANTITY_CONTROL), &y["buy-y"]);
    traded(&state, &buy_y)
}

/// `name` from the synthetic holdings fixtures, captured as receipt `n`
/// with its rows from `n + 1` and snapshot `n + 90`. The host names SECA,
/// SECB and SECC by their source identifiers.
fn snapshot_batch(name: &str, n: u32) -> CaptureBatch {
    receipted_batch(name, n, n)
}

/// `snapshot_batch(name, n)` captured under receipt `receipt` instead.
fn receipted_batch(name: &str, n: u32, receipt: u32) -> CaptureBatch {
    let securities = [
        (SECA, "SYN-0001", seca().unit),
        (SECB, "SYN-0002", secb().unit),
        (SECC, "SYN-0004", secc().unit),
    ];
    holdings_batch(
        &format!("investments/quantity/{name}"),
        n,
        receipt,
        &securities,
    )
}

/// The plan that publishes `name` after `state` as receipt `n`.
fn snapshot_plan(state: &DomainState, name: &str, n: u32) -> DecisionPlan {
    let batch = ValidatedEvidenceBatchV1::new(snapshot_batch(name, n)).unwrap();
    EvidenceEngine::publish(state, &batch).unwrap()
}

/// `name` published after `state` and admitted by replay, with no
/// accounting effect.
fn published(state: &DomainState, name: &str, n: u32) -> (HoldingsSnapshotV1, DomainState) {
    let plan = snapshot_plan(state, name, n);
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    let next = admit(state, &planned(state, &plan)).unwrap();
    assert!(changes(state, &next).is_empty());
    (snapshot_of(&plan).clone(), next)
}

fn holdings_of(state: &DomainState, position: u32, day: &str) -> PositionHoldingsV1 {
    InvestmentEngine::holdings(state, id(position), civil(day)).unwrap()
}

#[test]
fn cur_021_3_incomplete_snapshot_keeps_missing_security() {
    let state = held();
    let (snapshot, next) = published(&state, "holdings-x-partial.json", 7000);
    assert_eq!(snapshot.completeness, CoverageStatus::Partial);
    assert!(snapshot.absences.is_empty());
    let b = holdings_of(&next, PB, "2026-11-30");
    assert_eq!(b.quantity, quantity_of(balance(3, SECB_UNIT)));
    assert_eq!((b.snapshot, b.absence), (None, None));
    let a = holdings_of(&next, P, "2026-11-30");
    assert_eq!(a.quantity, quantity_of(balance(6, SECA_UNIT)));
    let listed = a.snapshot.unwrap();
    assert_eq!(listed.snapshot, id(7090));
    assert_eq!(listed.quantity, quantity_of(units(6, SECA_UNIT)));
    assert_eq!(
        listed.market_value,
        Some(money_of(Amount::new(60000, 2, unit_id(1)).unwrap()))
    );
}

#[test]
fn cur_021_3_complete_snapshot_records_absence_assertion() {
    let state = held();
    let (first, next) = published(&state, "holdings-x-complete-2026-11-30.json", 7000);
    let v1 = HoldingAbsenceV1 {
        position: id(PB),
        security: id(SECB),
        version: 1,
        prior: None,
    };
    assert_eq!(first.absences, vec![v1]);
    assert_eq!(first.scope, vec![account_id(Q), account_id(QB)]);
    assert_eq!(
        first.market_value,
        Some(money_of(Amount::new(60000, 2, unit_id(1)).unwrap()))
    );
    let b = holdings_of(&next, PB, "2026-11-30");
    assert_eq!(b.quantity, quantity_of(balance(3, SECB_UNIT)));
    assert_eq!(b.snapshot, None);
    assert_eq!(b.absence.unwrap().snapshot, first.id);
    // A later complete snapshot that again omits SECB adds version 2.
    let (second, last) = published(&next, "holdings-x-complete-2026-12-31.json", 7100);
    let v2 = HoldingAbsenceV1 {
        position: id(PB),
        security: id(SECB),
        version: 2,
        prior: Some(first.id),
    };
    assert_eq!(second.absences, vec![v2]);
    let b = holdings_of(&last, PB, "2026-12-31");
    assert_eq!(b.quantity, quantity_of(balance(3, SECB_UNIT)));
    assert_eq!(b.absence.unwrap().version, 2);
    // Through the earlier day, version 1 is the current assertion.
    assert_eq!(
        holdings_of(&last, PB, "2026-11-30")
            .absence
            .unwrap()
            .version,
        1
    );
    // SECA is listed, so it has no absence.
    let a = holdings_of(&last, P, "2026-12-31");
    assert_eq!(a.quantity, quantity_of(balance(6, SECA_UNIT)));
    assert_eq!(a.snapshot.unwrap().snapshot, second.id);
    assert_eq!(a.absence, None);
}

#[test]
fn cur_021_3_absence_follows_scope() {
    let state = held();
    let (snapshot, next) = published(&state, "holdings-y-complete.json", 7000);
    assert_eq!(snapshot.completeness, CoverageStatus::Complete);
    assert!(snapshot.absences.is_empty());
    assert_eq!(holdings_of(&next, PB, "2026-11-30").absence, None);
    // Only Y's position reads the snapshot.
    let y = holdings_of(&next, PY, "2026-11-30");
    assert_eq!(y.quantity, quantity_of(balance(2, SECA_UNIT)));
    assert_eq!(
        y.snapshot.unwrap().quantity,
        quantity_of(units(2, SECA_UNIT))
    );
    assert_eq!(holdings_of(&next, P, "2026-11-30").snapshot, None);
}

#[test]
fn cur_021_snapshot_keeps_unmapped_positions() {
    let state = held();
    let (snapshot, next) = published(&state, "holdings-x-unmapped.json", 7000);
    let [listed, unmapped] = snapshot.holdings.as_slice() else {
        panic!("two listed positions")
    };
    assert_eq!(listed.security, Some(id(SECA)));
    // SYN-9999 names no security, though its symbol is SECA's.
    assert_eq!((unmapped.security, unmapped.quantity), (None, None));
    // The unmapped position is retained as holding evidence.
    let Some(AuthoritativeRecordV1::ObservationVersion(observation)) =
        next.records().get(&RecordId::from(unmapped.observation))
    else {
        panic!("a retained observation")
    };
    assert_eq!(observation.semantic_kind, ObservationKind::Holding);
    assert!(observation.sanitized_representation.contains("SYN-9999"));
    // It does not count toward SECA.
    let a = holdings_of(&next, P, "2026-11-30");
    assert_eq!(
        a.snapshot.unwrap().quantity,
        quantity_of(units(6, SECA_UNIT))
    );
    assert_eq!(a.quantity, quantity_of(balance(6, SECA_UNIT)));
}

#[test]
fn cur_021_3_unmapped_position_withholds_absences() {
    let state = held();
    let name = "holdings-x-complete-unmapped.json";
    let (snapshot, next) = published(&state, name, 7000);
    assert_eq!(snapshot.completeness, CoverageStatus::Complete);
    let [listed, unmapped] = snapshot.holdings.as_slice() else {
        panic!("two listed positions")
    };
    assert_eq!(listed.security, Some(id(SECA)));
    assert_eq!(unmapped.security, None);
    // SYN-9999 could be SECB, so the snapshot asserts no absence for PB.
    assert!(snapshot.absences.is_empty());
    let b = holdings_of(&next, PB, "2026-11-30");
    assert_eq!(b.quantity, quantity_of(balance(3, SECB_UNIT)));
    assert_eq!((b.snapshot, b.absence), (None, None));
    // The read shows the unmapped position instead.
    let shown = SnapshotUnmappedV1 {
        snapshot: snapshot.id,
        as_of: civil("2026-11-30"),
        observations: vec![unmapped.observation],
    };
    assert_eq!(b.unmapped, Some(shown));

    // Replay refuses a commit whose snapshot asserts that absence.
    let plan = snapshot_plan(&state, name, 7000);
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let mut forged = plan.records.clone();
    let Some(AuthoritativeRecordV1::HoldingsSnapshot(draft)) = forged.last_mut() else {
        panic!("a snapshot record")
    };
    draft.absences.push(HoldingAbsenceV1 {
        position: id(PB),
        security: id(SECB),
        version: 1,
        prior: None,
    });
    rejected(&state, &candidate(&state, forged, batch), "records");

    // A later complete snapshot with no unmapped position records the
    // absence as usual.
    let (later, last) = published(&next, "holdings-x-complete-2026-12-31.json", 7100);
    let v1 = HoldingAbsenceV1 {
        position: id(PB),
        security: id(SECB),
        version: 1,
        prior: None,
    };
    assert_eq!(later.absences, vec![v1]);
    let b = holdings_of(&last, PB, "2026-12-31");
    assert_eq!(b.absence.unwrap().snapshot, later.id);
    assert_eq!(b.unmapped, None);
}

#[test]
fn cur_021_3_absence_versions_follow_publication_order() {
    let state = held();
    let (december, next) = published(&state, "holdings-x-complete-2026-12-31.json", 7000);
    // The November statement is imported late.
    let (november, last) = published(&next, "holdings-x-complete-2026-11-30.json", 7100);
    let v1 = HoldingAbsenceV1 {
        position: id(PB),
        security: id(SECB),
        version: 1,
        prior: None,
    };
    assert_eq!(december.absences, vec![v1]);
    // The version counts publications, so November's is version 2.
    let v2 = HoldingAbsenceV1 {
        position: id(PB),
        security: id(SECB),
        version: 2,
        prior: Some(december.id),
    };
    assert_eq!(november.absences, vec![v2]);
    // The current absence has the latest as-of date.
    let current = holdings_of(&last, PB, "2026-12-31").absence.unwrap();
    assert_eq!(
        (current.snapshot, current.as_of, current.version),
        (december.id, civil("2026-12-31"), 1)
    );
    let current = holdings_of(&last, PB, "2026-11-30").absence.unwrap();
    assert_eq!(
        (current.snapshot, current.as_of, current.version),
        (november.id, civil("2026-11-30"), 2)
    );
}

#[test]
fn cur_021_snapshot_replay() {
    let state = held();
    let mut next = state.clone();
    for (name, n) in [
        ("holdings-x-partial.json", 7000),
        ("holdings-x-complete-2026-11-30.json", 7100),
        ("holdings-y-complete.json", 7200),
        ("holdings-x-unmapped.json", 7300),
    ] {
        next = published(&next, name, n).1;
    }
    assert_eq!(next.through().0, state.through().0 + 4);

    // A commit whose absence names SECA, which the snapshot lists.
    let plan = snapshot_plan(&next, "holdings-x-complete-2026-12-31.json", 7400);
    let batch = AccountingAdapter::freeze(&plan.accounting, &next).unwrap();
    let mut forged = plan.records.clone();
    let Some(AuthoritativeRecordV1::HoldingsSnapshot(snapshot)) = forged.last_mut() else {
        panic!("a snapshot record")
    };
    snapshot.absences.push(HoldingAbsenceV1 {
        position: id(P),
        security: id(SECA),
        version: 1,
        prior: None,
    });
    rejected(&next, &candidate(&next, forged, batch.clone()), "records");
    // The commit as planned still replays at that head.
    admit(&next, &candidate(&next, plan.records, batch)).unwrap();
    // A snapshot under an already published receipt has no plan.
    let name = "holdings-x-complete-2026-12-31.json";
    let reused = ValidatedEvidenceBatchV1::new(receipted_batch(name, 7400, 7000)).unwrap();
    refuses(EvidenceEngine::publish(&next, &reused), "receipt.id");
}

/// Security SECW, with quantity exponent 0.
const SECW: u32 = 6030;
const SECW_UNIT: u32 = 6031;
/// Quantity account QW in SECW, carrying account KW in USD and quantity
/// control in SECW.
const QW: u32 = 6230;
const KW: u32 = 6240;
const QW_CONTROL: u32 = 6250;
/// Dividend income account I, in USD.
const INCOME: u32 = 6260;
/// Position PW holds SECW on QW in brokerage account X.
const PW: u32 = 6270;

/// The synthetic action rows by original ID: USD rows on B, SECA rows on Q
/// and SECW rows on QW.
struct ActionRows {
    cash: BTreeMap<String, SourceFacetBindingV1>,
    quantity: BTreeMap<String, SourceFacetBindingV1>,
    secw: BTreeMap<String, SourceFacetBindingV1>,
}

fn secw() -> SecurityDeclarationV1 {
    declaration(SECW, "SCW", "SYN-0003", 0)
}

/// `amount` as a quantity of SECW.
fn secw_quantity(amount: Amount) -> Quantity {
    Quantity::of(amount, &secw().unit, "quantity").unwrap()
}

/// Position P holds 6 SECA with carrying amount 600 USD, from trade 8200.
/// Position PW holds 5 SECW, from trade 8300, with no cash side. Income
/// account I is a dividend income account.
fn acting() -> (DomainState, ActionRows) {
    acting_from(world())
}

/// `acting()` built on `state`, a `world()` with any earlier commits.
fn acting_from(mut state: DomainState) -> (DomainState, ActionRows) {
    let plan = InvestmentEngine::declare_security(&state, &secw()).unwrap();
    commit_metadata(&mut state, &plan);
    for request in [
        account(QW, unit_id(SECW_UNIT), AccountOriginV1::External),
        account(KW, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
        account(
            QW_CONTROL,
            unit_id(SECW_UNIT),
            control(ControlRoleV1::QuantityControl),
        ),
        account(INCOME, unit_id(1), control(ControlRoleV1::IncomeFlow)),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    for p in [position(P, SECA, Q, K), position(PW, SECW, QW, KW)] {
        let plan = InvestmentEngine::declare_position(&state, &p).unwrap();
        commit_metadata(&mut state, &plan);
    }
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let fixture = |name: &str| {
        let path = format!(
            "{}/../../fixtures/investments/quantity/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(path).unwrap()
    };
    let rows = ActionRows {
        cash: import(&mut state, &fixture("actions-cash-b.csv"), usd(), 8000),
        quantity: import(
            &mut state,
            &fixture("actions-quantity-q.csv"),
            seca().unit,
            8100,
        ),
        secw: import(
            &mut state,
            &fixture("actions-quantity-qw.csv"),
            secw().unit,
            8150,
        ),
    };
    let buy = trade(
        &state,
        8200,
        TradeSideV1::Buy,
        Some(&rows.cash["buy-p"]),
        Some(&rows.quantity["buy-p"]),
        0,
    );
    let state = traded(&state, &buy);
    let buy_w = quantity_buy(&state, 8300, PW, (QW, QW_CONTROL), &rows.secw["buy-w"]);
    (traded(&state, &buy_w), rows)
}

/// `plan` frozen and admitted after `state`.
fn committed(state: &DomainState, plan: &DecisionPlan) -> DomainState {
    admit(state, &planned(state, plan)).unwrap()
}

/// `n` tenths of a SECA share.
fn tenths(n: i128) -> Amount {
    Amount::new(n, 1, unit_id(SECA_UNIT)).unwrap()
}

/// The 50 USD dividend reinvested in 0.4 SECA, as reinvestment 8400: the
/// dividend's adoption from 8410 against I and the buy from 8420.
fn reinvestment(state: &DomainState, rows: &ActionRows) -> ReinvestmentRequestV1 {
    let received = &rows.cash["dividend"];
    let mut dividend = posted(received.clone(), 8410, INCOME);
    let day = row_date(state, received);
    let leg = &mut dividend.legs[0].leg;
    leg.effective = day.clone();
    leg.posting = day.clone();
    let terms = dividend.terms_mut();
    terms.bookkeeping_date = day.clone();
    for posting in &mut terms.postings {
        posting.effective = day.clone();
        posting.posting = day.clone();
    }
    let purchase = trade(
        state,
        8420,
        TradeSideV1::Buy,
        Some(&rows.cash["reinvest"]),
        Some(&rows.quantity["reinvest"]),
        0,
    );
    ReinvestmentRequestV1 {
        id: id(8400),
        dividend,
        purchase,
    }
}

/// The 3-for-2 split of SECW as action 8600: PW rises by 2 and its 0.5
/// share is paid as 30 USD of cash in lieu, from event 8610.
fn secw_split(state: &DomainState, rows: &ActionRows) -> CorporateActionRequestV1 {
    let binding = &rows.cash["cash-in-lieu"];
    let interpretation = owner(vec![binding.observation.into()]);
    let mut request = action(8600, SECW, split(3, 2));
    request.interpretation = interpretation.clone();
    request
        .split_mut()
        .adjustments
        .push(SplitAdjustmentRequestV1 {
            position: id(PW),
            terms: action_terms(8601, (QW, QW_CONTROL), units(2, SECW_UNIT)),
        });
    let day = row_date(state, binding);
    let leg = FinancialLegV1 {
        id: id::<LegId>(8611),
        event_id: id(8610),
        account_id: account_id(B),
        movement: binding.amount,
        allocations: vec![EvidenceAllocationV1 {
            observation: binding.observation,
            facet: binding.facet,
            amount: binding.amount,
        }],
        effective: day.clone(),
        posting: day.clone(),
    };
    let mut terms = action_terms(8612, (B, DISPOSAL_CLEARING), binding.amount);
    for posting in &mut terms.postings {
        posting.effective = day.clone();
        posting.posting = day.clone();
    }
    request.split_mut().cash_in_lieu.push(CashInLieuRequestV1 {
        position: id(PW),
        event: FinancialEventV1 {
            id: id(8610),
            legs: vec![leg.id],
        },
        cash: AdoptedLegV1 {
            leg,
            sources: vec![binding.clone()],
        },
        fraction: secw_quantity(Amount::new(5, 1, unit_id(SECW_UNIT)).unwrap()),
        terms,
    });
    request
}

/// The merger of SECA its source reports, as unsupported action 8700.
fn merger(rows: &ActionRows) -> CorporateActionRequestV1 {
    let terms = CorporateActionRequestTermsV1::Unsupported("merger".into());
    let mut request = action(8700, SECA, terms);
    request.effective = date("2026-11-25");
    request.interpretation = owner(vec![rows.quantity["merger"].observation.into()]);
    request
}

/// The postings of each recognition `plan` holds, by account.
fn entries(plan: &DecisionPlan) -> Vec<BTreeMap<AccountId, Amount>> {
    let AccountingIntent::Recognitions(recognitions) = &plan.accounting else {
        panic!("recognitions")
    };
    recognitions
        .iter()
        .map(|r| {
            r.postings
                .iter()
                .map(|p| (p.account_id, p.amount))
                .collect()
        })
        .collect()
}

#[test]
fn cur_021_2_reinvested_dividend_is_one_pair() {
    let (state, rows) = acting();
    let request = reinvestment(&state, &rows);
    let plan = InvestmentEngine::reinvest(&state, &request).unwrap();
    // One plan with two linked recognitions: the dividend, then the buy.
    let income = expect(&[(B, 50, 1), (INCOME, -50, 1)]);
    let mut buy = expect(&[(B, -50, 1), (K, 50, 1)]);
    buy.insert(account_id(Q), tenths(4));
    buy.insert(account_id(QUANTITY_CONTROL), tenths(-4));
    assert_eq!(entries(&plan), vec![income, buy]);
    let Some(AuthoritativeRecordV1::Reinvestment(link)) = plan.records.last() else {
        panic!("a reinvestment link")
    };
    assert_eq!(
        (link.adoption, link.trade),
        (request.dividend.adoption_id, request.purchase.id)
    );

    // B's balance does not change: the dividend's cash buys the shares.
    let next = committed(&state, &plan);
    let mut changed = expect(&[(INCOME, -50, 1), (K, 50, 1)]);
    changed.insert(account_id(Q), tenths(4));
    changed.insert(account_id(QUANTITY_CONTROL), tenths(-4));
    assert_eq!(changes(&state, &next), changed);
    let holdings = holdings_of(&next, P, "2026-11-30");
    assert_eq!(holdings.quantity, quantity_of(tenths(64)));
    assert_eq!(holdings.carrying, money_of(balance(650, 1)));

    // The pair owns the dividend row, so it is not separate income again.
    let again = posted(rows.cash["dividend"].clone(), 8800, INCOME);
    assert!(RecognitionEngine::adopt(&state, &again).is_ok());
    refuses(
        RecognitionEngine::adopt(&next, &again),
        "legs.sources.facet",
    );
    // A buy that pays other than the dividend is not its reinvestment.
    let mut other = request.clone();
    other.purchase = trade(
        &state,
        8420,
        TradeSideV1::Buy,
        Some(&rows.cash["buy-p"]),
        Some(&rows.quantity["reinvest"]),
        0,
    );
    refuses(InvestmentEngine::reinvest(&state, &other), "sources");
}

/// `adoption` with every leg, posting and bookkeeping date on `day`.
fn on_day(adoption: &mut ActivityRequestV1, day: &str) {
    for item in &mut adoption.legs {
        item.leg.effective = date(day);
        item.leg.posting = date(day);
    }
    let terms = adoption.terms_mut();
    terms.bookkeeping_date = date(day);
    for posting in &mut terms.postings {
        posting.effective = date(day);
        posting.posting = date(day);
    }
}

#[test]
fn cur_021_reinvested_dividend_corrections_refused() {
    let (state, rows) = acting();
    let request = reinvestment(&state, &rows);
    let dividend = request.dividend.terms().unwrap().recognition_id;
    // The same 50 USD dividend on B, adopted alone and reinvested.
    let alone = RecognitionEngine::adopt(&state, &request.dividend).unwrap();
    let ordinary = committed(&state, &alone);
    let pair = InvestmentEngine::reinvest(&state, &request).unwrap();
    let reinvested = committed(&state, &pair);

    // Each correction path: new identities, fee expense instead of income,
    // and new legs dated 2026-11-16 instead of 2026-11-15.
    let identity = reissued(&ordinary, dividend, 8800);
    let mut expense = identity.clone();
    expense.replacement[0].postings[1].account_id = account_id(FEE_EXPENSE);
    let mut adoption = posted(rows.cash["dividend"].clone(), 8500, INCOME);
    on_day(&mut adoption, "2026-11-16");
    let later = CorrectionV1 {
        active_recognition: dividend,
        replacement: vec![recognized(&adoption)],
        remapping: vec![],
        reason: "Synthetic leg correction".into(),
    };
    let policy = PolicyReferenceV1 {
        identity: id(104),
        version: 1,
    };
    // correct, correct_durable, reinterpret and replace_legs, in that order.
    let paths = |state: &DomainState| {
        vec![
            CorrectionEngine::correct(state, &identity).map(|_| ()),
            CorrectionEngine::correct_durable(state, id(8850), &identity).map(|_| ()),
            CorrectionEngine::reinterpret(state, id(8850), &expense, &policy, None).map(|_| ()),
            CorrectionEngine::replace_legs(state, id(8850), &later, &adoption)
                .map(|preview| assert!(matches!(preview, CorrectionPreviewV1::Ready(_)))),
        ]
    };
    // The ordinary dividend keeps each correction plan.
    assert_eq!(paths(&ordinary), vec![Ok(()); 4]);
    // The reinvested dividend's income half is refused with no plan.
    assert_eq!(paths(&reinvested), vec![Err(EngineError::version()); 4]);

    // A segment replacement of B whose closure re-emits the dividend.
    // B opens on 2026-11-01 before any activity posts to it.
    let mut state = world();
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    let (state, rows) = acting_from(committed(&state, &plan));
    let plan = InvestmentEngine::reinvest(&state, &reinvestment(&state, &rows)).unwrap();
    let state = committed(&state, &plan);
    let again = reissued(&state, dividend, 8800);
    let replacement = SegmentReplacementV1 {
        prior_segment: id(707),
        opening,
        approved_accounts: vec![account_id(B)],
        backfill: SegmentBackfillV1::Movements(MovementBackfillV1 {
            movements: vec![],
            transfers: vec![],
            reemissions: vec![ReemissionV1 {
                id: id(8960),
                original: dividend,
                replacement: again.replacement[0].clone(),
            }],
        }),
    };
    assert_eq!(
        SegmentEngine::replace(&state, &replacement),
        Err(EngineError::version())
    );
}

/// The duplicate merge 8950 of the legs `adoptions` adopt, which keeps the
/// leg of `adoptions[survivor]`.
fn merge(adoptions: &[&ActivityRequestV1], survivor: usize) -> AssociationRequestV1 {
    let leg = |a: &ActivityRequestV1| a.event.legs[0];
    let recognition = |a: &ActivityRequestV1| a.terms().unwrap().recognition_id;
    let kept = adoptions[survivor];
    let redundant: Vec<_> = adoptions
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != survivor)
        .map(|(_, a)| *a)
        .collect();
    let revision = AssociationRevisionV1 {
        id: id(8950),
        revision: RevisionV1::first(id(8950)),
        kind: RelationshipKind::Duplicate,
        legs: adoptions.iter().map(|a| leg(a)).collect(),
        allocations: adoptions
            .iter()
            .map(|a| QuantifiedFacetAllocationV1 {
                source: a.legs[0].sources[0].clone(),
                leg: leg(kept),
                allocated: kept.legs[0].leg.movement,
                mode: FacetAllocationModeV1::Corroborating,
            })
            .collect(),
        captured_allocations: vec![],
        recognitions: vec![recognition(kept)],
        residuals: vec![],
        superseded_adoptions: redundant.iter().map(|a| a.adoption_id).collect(),
        survivor: Some(leg(kept)),
        retired_recognitions: redundant.iter().map(|a| recognition(a)).collect(),
        interpretation: interpretation(),
        governing_policy: kept.governing_policy.clone(),
    };
    AssociationRequestV1 {
        revision,
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    }
}

#[test]
fn cur_021_duplicate_merge_refuses_reinvested_dividend() {
    let (mut state, rows) = acting();
    // A second statement reports the same 50 USD dividend on B.
    let copy = import(
        &mut state,
        "original_id,amount,unit,effective,description\n\
         dividend,50.00,USD,2026-11-15,synthetic SECA dividend\n",
        usd(),
        8900,
    );
    let mut copy = posted(copy["dividend"].clone(), 8910, INCOME);
    on_day(&mut copy, "2026-11-15");
    let request = reinvestment(&state, &rows);
    let dividend = &request.dividend;
    let adopted = |state: &DomainState, plan: DecisionPlan| {
        let state = committed(state, &plan);
        committed(&state, &RecognitionEngine::adopt(&state, &copy).unwrap())
    };
    // The same dividend on B, adopted alone and reinvested, then its copy.
    let ordinary = adopted(&state, RecognitionEngine::adopt(&state, dividend).unwrap());
    let reinvested = adopted(
        &state,
        InvestmentEngine::reinvest(&state, &request).unwrap(),
    );

    // A merge that retires the dividend into its copy plans for the
    // ordinary dividend, and is refused with no plan for its income half.
    let retiring = merge(&[dividend, &copy], 1);
    let plan = IdentityEngine::associate(&ordinary, &retiring).unwrap();
    let AccountingIntent::Corrections(retired) = &plan.accounting else {
        panic!("corrections")
    };
    assert_eq!(
        retired
            .iter()
            .map(|c| c.active_recognition)
            .collect::<Vec<_>>(),
        vec![dividend.terms().unwrap().recognition_id]
    );
    assert_eq!(
        IdentityEngine::associate(&reinvested, &retiring),
        Err(EngineError::version())
    );
    // The copy may still merge into the reinvested dividend, which stays live.
    let keeping = merge(&[dividend, &copy], 0);
    assert!(IdentityEngine::associate(&reinvested, &keeping).is_ok());
}

#[test]
fn cur_021_family_remap_refuses_reinvested_dividend() {
    let (mut state, rows) = acting();
    // TU clears USD, and B sends 50 USD out on 2026-11-16.
    let plan = CatalogEngine::set(
        &state,
        &account(TU, unit_id(1), control(ControlRoleV1::Clearing)),
    )
    .unwrap();
    commit_metadata(&mut state, &plan);
    let mapping = state
        .accounting_mut()
        .unwrap()
        .accounts
        .get_mut(&account_id(TU))
        .unwrap();
    mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    let (capture, moved) = moves(&mut state, 9000, &[("send-b", "2026-11-16", "-50", "USD")]);
    // A second statement reports the same 50 USD dividend on B.
    let copy = import(
        &mut state,
        "original_id,amount,unit,effective,description\n\
         dividend,50.00,USD,2026-11-15,synthetic SECA dividend\n",
        usd(),
        8900,
    );
    let mut copy = posted(copy["dividend"].clone(), 8910, INCOME);
    on_day(&mut copy, "2026-11-15");
    let request = reinvestment(&state, &rows);
    let dividend = &request.dividend;
    let recognition = dividend.terms().unwrap().recognition_id;
    // The dividend, adopted alone or reinvested, then its copy merged into
    // it as duplicate family 8950, which holds the dividend's recognition.
    let merged = |state: &DomainState, plan: DecisionPlan| {
        let state = committed(state, &plan);
        let state = committed(&state, &RecognitionEngine::adopt(&state, &copy).unwrap());
        let keeping = merge(&[dividend, &copy], 0);
        committed(
            &state,
            &IdentityEngine::associate(&state, &keeping).unwrap(),
        )
    };
    let ordinary = merged(&state, RecognitionEngine::adopt(&state, dividend).unwrap());
    let reinvested = merged(
        &state,
        InvestmentEngine::reinvest(&state, &request).unwrap(),
    );

    // The send as a new transfer family has a plan.
    let family = security_family(capture, &moved, 9100, &[(B, 0, 1, TU)]);
    assert!(IdentityEngine::associate(&reinvested, &family).is_ok());
    // The same send as a remap of family 8950 would retire the dividend's
    // recognition. A family keeps its relationship kind, so a transfer or
    // payroll revision of a duplicate family is refused with no plan,
    // whether or not the dividend is reinvested.
    let mut remap = family.clone();
    remap.revision.revision = RevisionV1 {
        identity: id(8950),
        version: 2,
        prior: Some(id(8950)),
    };
    remap.revision.retired_recognitions = vec![recognition];
    let mut payroll = remap.clone();
    payroll.revision.kind = RelationshipKind::Payroll;
    // The refusal names the revision whose kind differs from its family's.
    let kept = EngineError {
        class: ErrorClass::AllocationConflict,
        ..EngineError::refused("revision.kind").naming(remap.revision.id)
    };
    for state in [&ordinary, &reinvested] {
        assert_eq!(IdentityEngine::associate(state, &remap), Err(kept.clone()));
        assert_eq!(
            IdentityEngine::associate(state, &payroll),
            Err(kept.clone())
        );
    }
    // A transfer family's own remap still plans beside the reinvested
    // dividend: its revision retires the send's recognition and sends again.
    let after = associated(&reinvested, &family);
    let mut again = security_family(capture, &moved, 9200, &[(B, 0, 1, TU)]);
    again.revision.revision = RevisionV1 {
        identity: family.revision.id,
        version: 2,
        prior: Some(family.revision.id),
    };
    again.revision.retired_recognitions = family.revision.recognitions.clone();
    assert!(IdentityEngine::associate(&after, &again).is_ok());
}

#[test]
fn cur_021_2_split_keeps_carrying_amount() {
    let (state, rows) = acting();
    let request = seca_split(units(6, SECA_UNIT));
    let plan = InvestmentEngine::act(&state, &request).unwrap();
    let Some(AuthoritativeRecordV1::CorporateAction(record)) = plan.records.last() else {
        panic!("a corporate action record")
    };
    assert_eq!(record.split_of().split, ratio(2, 1));
    assert_eq!(record.split_of().adjustments.len(), 1);
    // The split posts Q +6 against quantity control and nothing in USD.
    let next = committed(&state, &plan);
    assert_eq!(
        changes(&state, &next),
        expect(&[(Q, 6, SECA_UNIT), (QUANTITY_CONTROL, -6, SECA_UNIT)])
    );
    assert_eq!(balances(&next)[&account_id(K)], balance(600, 1));
    let before = holdings_of(&next, P, "2026-11-19");
    assert_eq!(
        (before.quantity, before.basis),
        (quantity_of(balance(6, SECA_UNIT)), 1)
    );
    let after = holdings_of(&next, P, "2026-11-20");
    assert_eq!(
        (after.quantity, after.basis),
        (quantity_of(balance(12, SECA_UNIT)), 2)
    );
    assert_eq!(after.carrying, money_of(balance(600, 1)));

    // The split posts the exact ratio and names the security's bases.
    let wrong = seca_split(units(5, SECA_UNIT));
    refuses(InvestmentEngine::act(&state, &wrong), "terms.postings");
    let mut skipped = request.clone();
    skipped.split_mut().split = SplitV1 {
        ratio: Fraction::new(2, 1).unwrap(),
        prior_basis: 2,
        resulting_basis: 3,
    };
    refuses(InvestmentEngine::act(&state, &skipped), "terms");
    // A quantity dated before the split is refused once the split commits.
    let late = quantity_buy(
        &state,
        8900,
        P,
        (Q, QUANTITY_CONTROL),
        &rows.quantity["late"],
    );
    assert!(InvestmentEngine::recognize(&state, &late).is_ok());
    refuses(InvestmentEngine::recognize(&next, &late), "effective");
    // A split dated before a quantity already recognized is refused.
    let mut early = request.clone();
    early.effective = date("2026-11-09");
    for posting in &mut early.split_mut().adjustments[0].terms.postings {
        posting.effective = date("2026-11-09");
        posting.posting = date("2026-11-09");
    }
    early.split_mut().adjustments[0].terms.bookkeeping_date = date("2026-11-09");
    assert!(InvestmentEngine::act(&state, &early).is_ok());
    let later = traded(&state, &late);
    refuses(InvestmentEngine::act(&later, &early), "effective");
}

#[test]
fn cur_021_2_fractional_cash_in_lieu_is_distinct() {
    let (state, rows) = acting();
    let request = secw_split(&state, &rows);
    let plan = InvestmentEngine::act(&state, &request).unwrap();
    // The cash in lieu is its own recognition, after the quantity change.
    assert_eq!(
        entries(&plan),
        vec![
            expect(&[(QW, 2, SECW_UNIT), (QW_CONTROL, -2, SECW_UNIT)]),
            expect(&[(B, 30, 1), (DISPOSAL_CLEARING, -30, 1)]),
        ]
    );
    let Some(AuthoritativeRecordV1::CorporateAction(record)) = plan.records.last() else {
        panic!("a corporate action record")
    };
    let [paid] = record.split_of().cash_in_lieu.as_slice() else {
        panic!("one cash in lieu")
    };
    assert_eq!(
        paid.fraction,
        secw_quantity(Amount::new(5, 1, unit_id(SECW_UNIT)).unwrap())
    );
    let next = committed(&state, &plan);
    let holdings = holdings_of(&next, PW, "2026-11-20");
    assert_eq!(
        (holdings.quantity, holdings.basis),
        (secw_quantity(balance(7, SECW_UNIT)), 2)
    );
    assert_eq!(
        changes(&state, &next),
        expect(&[
            (QW, 2, SECW_UNIT),
            (QW_CONTROL, -2, SECW_UNIT),
            (B, 30, 1),
            (DISPOSAL_CLEARING, -30, 1),
        ])
    );

    // The same split without its cash in lieu has no plan.
    let mut bare = request.clone();
    bare.split_mut().cash_in_lieu.clear();
    refuses(InvestmentEngine::act(&state, &bare), "terms.cash_in_lieu");
    // Nor does a split entry that holds the 30 USD itself, with or without
    // the separate event.
    let mut holding = bare.clone();
    let cash = request.split_of().cash_in_lieu[0].terms.postings.clone();
    holding.split_mut().adjustments[0]
        .terms
        .postings
        .extend(cash.clone());
    refuses(InvestmentEngine::act(&state, &holding), "terms.postings");
    let mut twice = request.clone();
    for (k, mut posting) in (8690..).zip(cash) {
        posting.id = id(k);
        twice.split_mut().adjustments[0]
            .terms
            .postings
            .push(posting);
    }
    refuses(InvestmentEngine::act(&state, &twice), "terms.postings");
    // Nor cash in lieu of another fraction.
    let mut fraction = request.clone();
    fraction.split_mut().cash_in_lieu[0].fraction =
        secw_quantity(Amount::new(25, 2, unit_id(SECW_UNIT)).unwrap());
    refuses(
        InvestmentEngine::act(&state, &fraction),
        "terms.cash_in_lieu",
    );
}

#[test]
fn cur_021_unsupported_corporate_action_stays_unresolved() {
    let (state, rows) = acting();
    let request = merger(&rows);
    let plan = InvestmentEngine::act(&state, &request).unwrap();
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    let next = committed(&state, &plan);
    assert!(changes(&state, &next).is_empty());
    // The merger row is retained evidence, and P reports the action.
    let row = rows.quantity["merger"].observation;
    assert!(matches!(
        next.records().get(&RecordId::from(row)),
        Some(AuthoritativeRecordV1::ObservationVersion(_))
    ));
    let holdings = holdings_of(&next, P, "2026-11-30");
    assert_eq!(holdings.unresolved, vec![id(8700)]);
    assert_eq!(
        (holdings.quantity, holdings.basis),
        (quantity_of(balance(6, SECA_UNIT)), 1)
    );
    assert!(holdings_of(&next, P, "2026-11-24").unresolved.is_empty());
    assert!(holdings_of(&next, PW, "2026-11-30").unresolved.is_empty());

    // A split needs a positive numerator, even with the change its ratio
    // would give.
    for (numerator, denominator, change) in [(0, 1, -6), (-2, 1, -18)] {
        let mut bad = seca_split(units(change, SECA_UNIT));
        bad.split_mut().split = ratio(numerator, denominator);
        refuses(InvestmentEngine::act(&state, &bad), "terms");
    }
}

#[test]
fn cur_021_actions_replay() {
    let (state, rows) = acting();
    let plan = InvestmentEngine::reinvest(&state, &reinvestment(&state, &rows)).unwrap();
    let reinvested = committed(&state, &plan);
    // P holds 6.4 SECA after the reinvestment, so the split adds 6.4.
    let split_plan = InvestmentEngine::act(&reinvested, &seca_split(tenths(64))).unwrap();
    let mut next = committed(&reinvested, &split_plan);
    let plan = InvestmentEngine::act(&next, &secw_split(&next, &rows)).unwrap();
    next = committed(&next, &plan);
    let plan = InvestmentEngine::act(&next, &merger(&rows)).unwrap();
    next = committed(&next, &plan);
    assert_eq!(next.through().0, state.through().0 + 4);
    assert_eq!(
        holdings_of(&next, P, "2026-11-30").quantity,
        quantity_of(tenths(128))
    );
    assert_eq!(
        holdings_of(&next, PW, "2026-11-30").quantity,
        secw_quantity(balance(7, SECW_UNIT))
    );

    // Frozen operations whose split entry also posts the carrying amount.
    let AccountingIntent::Recognitions(original) = &split_plan.accounting else {
        panic!("recognitions")
    };
    let mut forged = original.clone();
    for (n, account, value) in [(8590, K, 1), (8591, DISPOSAL_CLEARING, -1)] {
        forged[0].postings.push(PostingV1 {
            id: id(n),
            account_id: account_id(account),
            amount: amount(value),
            effective: date("2026-11-20"),
            posting: date("2026-11-20"),
        });
    }
    let head = &reinvested;
    let intent = AccountingIntent::Recognitions(forged.clone());
    let batch = AccountingAdapter::freeze(&intent, head).unwrap();
    let records = split_plan.records.clone();
    rejected(
        head,
        &candidate(head, records, batch.clone()),
        ErrorClass::InvalidReference,
    );
    // Nor do records that agree with those operations.
    let records = split_plan
        .records
        .iter()
        .map(|r| match r {
            AuthoritativeRecordV1::Recognition(_) => {
                AuthoritativeRecordV1::Recognition(forged[0].clone())
            }
            other => other.clone(),
        })
        .collect();
    rejected(head, &candidate(head, records, batch), "terms.postings");
    // A split adjustment with no corporate action has no owner.
    let alone = vec![AuthoritativeRecordV1::Recognition(original[0].clone())];
    let batch = AccountingAdapter::freeze(&split_plan.accounting, head).unwrap();
    rejected(
        head,
        &candidate(head, alone, batch),
        ErrorClass::UnsupportedVersion,
    );
}

const SECC: u32 = 6040;
const SECC_UNIT: u32 = 6041;
/// SECC's quantity account, quantity control, carrying account and position.
const QC: u32 = 6400;
const QC_CONTROL: u32 = 6410;
const KC: u32 = 6420;
const PC: u32 = 6430;

fn secc() -> SecurityDeclarationV1 {
    declaration(SECC, "SCC", "SYN-0004", 4)
}

fn usd_amount(coefficient: i128, scale: u8) -> Amount {
    Amount::new(coefficient, scale, unit_id(1)).unwrap()
}

/// `accounts` valued in USD on `day`.
fn valued(state: &DomainState, accounts: &[u32], day: &str) -> AccountValuationV1 {
    let accounts: Vec<AccountId> = accounts.iter().map(|n| account_id(*n)).collect();
    ValuationEngine::value(state, &accounts, unit_id(1), civil(day)).unwrap()
}

/// Every amount `valuation` reports.
fn figures(valuation: &AccountValuationV1) -> Vec<Amount> {
    let mut found = vec![valuation.known];
    found.extend(valuation.cash.iter().map(|c| c.balance));
    found.extend(valuation.source_total.iter().map(|t| t.value));
    for position in &valuation.positions {
        found.extend(position.reported.iter().map(|r| r.value));
        if let HoldingValueV1::Computed(computed) = &position.value {
            found.extend([computed.value, computed.remainder]);
        }
    }
    found.into_iter().map(|m| m.amount()).collect()
}

/// Brokerage account X: cash account B and P's quantity account Q.
const X: [u32; 2] = [B, Q];

/// B holds 840 USD: a 1,440 USD deposit on 2026-11-01 less P's 600 USD
/// buy. SECA splits 2-for-1 effective 2026-11-20, so P holds 12 SECA on
/// basis 2.
fn split_x() -> DomainState {
    let (state, rows) = acting();
    let deposit = posted(rows.cash["deposit"].clone(), 8030, INCOME);
    let state = committed(&state, &RecognitionEngine::adopt(&state, &deposit).unwrap());
    let split = InvestmentEngine::act(&state, &seca_split(units(6, SECA_UNIT))).unwrap();
    committed(&state, &split)
}

#[test]
fn cur_021_4_pre_split_price_rejected() {
    let (_, state) = published(&split_x(), "prices-2026-11-19.json", 7000);
    let pre_split = HoldingValueV1::Unknown(UnknownValueV1::BasisMismatch {
        price: id(7001),
        price_basis: 1,
        position_basis: 2,
    });
    let after = valued(&state, &X, "2026-11-21");
    let [p] = after.positions.as_slice() else {
        panic!("one position in X")
    };
    assert_eq!(
        (p.quantity, p.basis),
        (quantity_of(balance(12, SECA_UNIT)), 2)
    );
    assert_eq!((&p.value, &p.reported), (&pre_split, &None));
    assert_eq!(after.unknown, vec![id(P)]);
    assert_eq!(after.known, money_of(balance(840, 1)));
    assert!(!figures(&after).contains(&balance(1332, 1)));
    // Before the split the same price is on P's basis: 6 at 111 is 666.
    let before = valued(&state, &X, "2026-11-19");
    let HoldingValueV1::Computed(computed) = &before.positions[0].value else {
        panic!("a computed value on basis 1")
    };
    assert_eq!(computed.value, money_of(usd_amount(66600, 2)));

    // The source's 666 USD for SECA shows as an assertion; no value is computed.
    let (snapshot, state) = published(&state, "holdings-x-2026-11-21.json", 7100);
    let after = valued(&state, &X, "2026-11-21");
    let p = &after.positions[0];
    assert_eq!(p.value, pre_split);
    let reported = ReportedValueV1 {
        snapshot: snapshot.id,
        as_of: CivilDateV1(civil("2026-11-21")),
        value: money_of(usd_amount(66600, 2)),
    };
    assert_eq!(p.reported, Some(reported));
    assert_eq!(after.known, money_of(balance(840, 1)));
    assert!(!figures(&after).contains(&balance(1332, 1)));
}

/// P holds 0.4 SECA from a quantity-only buy on 2026-11-15.
fn fractional() -> DomainState {
    let (mut state, _) = trading();
    let csv = "original_id,amount,unit,effective,description\n\
               fraction,0.4,SCA,2026-11-15,synthetic buy of 0.4 SECA\n";
    let rows = import(&mut state, csv, seca().unit, 8500);
    let buy = quantity_buy(&state, 8600, P, (Q, QUANTITY_CONTROL), &rows["fraction"]);
    traded(&state, &buy)
}

#[test]
fn cur_021_4_compatible_price_values_holding() {
    let (_, state) = published(&split_x(), "prices-2026-11-19.json", 7000);
    let (_, state) = published(&state, "prices-2026-11-21.json", 7200);
    let after = valued(&state, &[Q], "2026-11-21");
    let HoldingValueV1::Computed(computed) = &after.positions[0].value else {
        panic!("the post-split price values P")
    };
    assert_eq!(computed.value, money_of(usd_amount(66600, 2)));
    assert_eq!(computed.remainder, money_of(usd_amount(0, 0)));
    assert_eq!(
        (computed.price, computed.observed),
        (id(7201), CivilDateV1(civil("2026-11-21")))
    );

    // 0.4 SECA at 55.555 USD is 22.222, rounded half to even to 22.22.
    let (_, state) = published(&fractional(), "prices-fractional.json", 7300);
    let after = valued(&state, &[Q], "2026-11-21");
    assert_eq!(after.positions[0].quantity, quantity_of(tenths(4)));
    let HoldingValueV1::Computed(computed) = &after.positions[0].value else {
        panic!("a computed value")
    };
    assert_eq!(computed.value, money_of(usd_amount(2222, 2)));
    assert_eq!(computed.remainder, money_of(usd_amount(2, 3)));
}

#[test]
fn cur_021_4_source_total_never_double_counts() {
    let (snapshot, state) = published(&split_x(), "holdings-x-2026-11-21.json", 7100);
    let total = Some(ReportedValueV1 {
        snapshot: snapshot.id,
        as_of: CivilDateV1(civil("2026-11-21")),
        value: money_of(usd_amount(150_600, 2)),
    });
    let cash = vec![CashValueV1 {
        account: account_id(B),
        balance: money_of(balance(840, 1)),
        converted: None,
    }];
    let doubled = [balance(3012, 1), balance(2346, 1)];
    // SECA has no price: the known subtotal is the cash alone.
    let unpriced = valued(&state, &X, "2026-11-21");
    assert_eq!(unpriced.cash, cash);
    assert_eq!(unpriced.known, money_of(balance(840, 1)));
    assert_eq!(unpriced.unknown, vec![id(P)]);
    assert_eq!(unpriced.source_total, total);
    // With the post-split price: cash 840, SECA 666 and 1,506 known.
    let (_, state) = published(&state, "prices-2026-11-21.json", 7200);
    let priced = valued(&state, &X, "2026-11-21");
    assert_eq!(priced.cash, cash);
    let HoldingValueV1::Computed(seca) = &priced.positions[0].value else {
        panic!("SECA is valued")
    };
    assert_eq!(seca.value, money_of(usd_amount(66600, 2)));
    assert_eq!(priced.known, money_of(balance(1506, 1)));
    assert!(priced.unknown.is_empty());
    assert_eq!(priced.source_total, total);
    for valuation in [&unpriced, &priced] {
        let figures = figures(valuation);
        assert!(doubled.iter().all(|d| !figures.contains(d)), "{figures:?}");
    }
    // X's total is not the total of another scope.
    assert_eq!(valued(&state, &[Q], "2026-11-21").source_total, None);
}

/// `held()` with SECC declared and position PC holding 4 SECC.
fn held_with_secc() -> DomainState {
    let mut state = held();
    let plan = InvestmentEngine::declare_security(&state, &secc()).unwrap();
    commit_metadata(&mut state, &plan);
    for request in [
        account(QC, unit_id(SECC_UNIT), AccountOriginV1::External),
        account(
            QC_CONTROL,
            unit_id(SECC_UNIT),
            control(ControlRoleV1::QuantityControl),
        ),
        account(KC, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    let plan = InvestmentEngine::declare_position(&state, &position(PC, SECC, QC, KC)).unwrap();
    commit_metadata(&mut state, &plan);
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let csv = "original_id,amount,unit,effective,description\n\
               buy-c,4,SCC,2026-11-06,synthetic buy of 4 SECC\n";
    let rows = import(&mut state, csv, secc().unit, 8800);
    let buy = quantity_buy(&state, 8900, PC, (QC, QC_CONTROL), &rows["buy-c"]);
    traded(&state, &buy)
}

#[test]
fn cur_021_allocation_by_known_value() {
    let (_, state) = published(&held_with_secc(), "prices-2026-11-30.json", 7200);
    let valuation = valued(&state, &[Q, QB, QC], "2026-11-30");
    assert_eq!(valuation.known, money_of(balance(1000, 1)));
    let allocation = ValuationEngine::allocation(&valuation).unwrap();
    let share = |security: u32, value: i128, share: i64| ShareV1 {
        security: id(security),
        value: money_of(usd_amount(value, 2)),
        share: Fraction::new(share, 10_000).unwrap(),
    };
    // In hundredths of a percent: SECA 60 percent and SECC 40 percent.
    assert_eq!(
        allocation.shares,
        vec![share(SECA, 60_000, 6000), share(SECC, 40_000, 4000)]
    );
    // The share is in lowest terms on the wire.
    assert_eq!(
        serde_json::to_value(allocation.shares[0].share).unwrap(),
        serde_json::json!({"numerator":"3","denominator":"5"})
    );
    assert_eq!(allocation.unknown, vec![id(SECB)]);
}

#[test]
fn cur_021_source_value_history() {
    // Published out of date order, then a price that values SECA.
    let (late, state) = published(&held(), "holdings-x-complete-2026-11-30.json", 7000);
    let (early, state) = published(&state, "holdings-x-2026-09-30.json", 7100);
    let (middle, state) = published(&state, "holdings-x-2026-10-31.json", 7200);
    let (_, state) = published(&state, "prices-2026-11-19.json", 7300);
    let expected: Vec<ReportedValueV1> = [
        (&early, "2026-09-30", 54_000),
        (&middle, "2026-10-31", 57_000),
        (&late, "2026-11-30", 60_000),
    ]
    .into_iter()
    .map(|(snapshot, day, value)| ReportedValueV1 {
        snapshot: snapshot.id,
        as_of: CivilDateV1(civil(day)),
        value: money_of(usd_amount(value, 2)),
    })
    .collect();
    let x = [account_id(Q), account_id(QB)];
    assert_eq!(
        ValuationEngine::account_history(&state, &x).unwrap(),
        expected
    );
    // Each snapshot lists SECA at its total.
    assert_eq!(
        ValuationEngine::position_history(&state, id(P)).unwrap(),
        expected
    );
    // The price values P's 6 SECA at 666 USD; neither history holds it.
    let valuation = valued(&state, &[Q], "2026-11-30");
    let HoldingValueV1::Computed(computed) = &valuation.positions[0].value else {
        panic!("a computed value")
    };
    assert_eq!(computed.value, money_of(usd_amount(66600, 2)));
    assert!(expected.iter().all(|r| r.value != computed.value));
}

/// Brokerage account Y: position PY holds SECA on QY, which has no
/// activity.
fn opening_world() -> DomainState {
    let (mut state, _) = trading();
    for request in [
        account(QY, unit_id(SECA_UNIT), AccountOriginV1::External),
        account(KY, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    let plan = InvestmentEngine::declare_position(&state, &position(PY, SECA, QY, KY)).unwrap();
    commit_metadata(&mut state, &plan);
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    state
}

/// `opening_world()` after the complete 2026-10-31 snapshot of Y, which
/// lists SECA 25, with the binding of that holding.
fn y_snapshot() -> (DomainState, SourceFacetBindingV1) {
    let (snapshot, state) = published(
        &opening_world(),
        "holdings-y-complete-2026-10-31.json",
        7000,
    );
    let binding = holding_binding(&state, &snapshot);
    (state, binding)
}

/// `request` adopted, frozen and admitted after `state`.
fn adopted(state: &DomainState, request: &ActivityRequestV1) -> DomainState {
    let plan = RecognitionEngine::adopt(state, request).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

/// SECA movement rows on QY by original ID, imported as receipt `n`.
fn qy_rows(
    state: &mut DomainState,
    rows: &[(&str, i128, &str)],
    n: u32,
) -> BTreeMap<String, SourceFacetBindingV1> {
    let mut csv = String::from("original_id,amount,unit,effective,description\n");
    for (name, value, day) in rows {
        csv.push_str(&format!("{name},{value},SCA,{day},synthetic SECA on QY\n"));
    }
    import(state, &csv, seca().unit, n)
}

#[test]
fn cur_021_quantity_opening_from_holdings() {
    let (state, evidence) = y_snapshot();
    assert_eq!(evidence.amount, balance(25, SECA_UNIT));
    let plan =
        RecognitionEngine::adopt(&state, &quantity_opening(&evidence, 7500, "2026-10-31", QY))
            .unwrap();
    let opening = only_recognition(&plan);
    assert_eq!(opening.kind, RecognitionKind::Opening);
    let posted: BTreeMap<_, _> = opening
        .postings
        .iter()
        .map(|p| (p.account_id, p.amount))
        .collect();
    assert_eq!(
        posted,
        expect(&[(QY, 25, SECA_UNIT), (QUANTITY_CONTROL, -25, SECA_UNIT)])
    );
    // No posting is in USD.
    assert!(
        opening
            .postings
            .iter()
            .all(|p| p.amount.unit_id() == unit_id(SECA_UNIT))
    );

    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(changes(&state, &next), posted);
    let read = holdings_of(&next, PY, "2026-10-31");
    assert_eq!(read.quantity, quantity_of(balance(25, SECA_UNIT)));
    assert_eq!(read.carrying, money_of(balance(0, 1)));
    let cohort = OpeningCohortV1 {
        recognition: opening.id,
        cutoff: civil("2026-10-31"),
        quantity: quantity_of(balance(25, SECA_UNIT)),
        cost: SourceValue::Unknown,
        acquired: SourceValue::Unknown,
    };
    assert_eq!(read.opening, Some(cohort));
    // The day before the cutoff has no opening.
    let before = holdings_of(&next, PY, "2026-10-30");
    assert_eq!(
        (before.quantity, before.opening),
        (quantity_of(balance(0, SECA_UNIT)), None)
    );
    // The opening is not a purchase.
    let trades = next
        .records()
        .values()
        .filter(|r| matches!(r, AuthoritativeRecordV1::Trade(_)));
    assert_eq!(trades.count(), 0);
}

#[test]
fn cur_021_quantity_opening_boundary() {
    let (mut state, evidence) = y_snapshot();
    let rows = qy_rows(
        &mut state,
        &[("on-cutoff", 5, "2026-10-31"), ("after", 5, "2026-11-01")],
        7600,
    );
    let buy = |state: &DomainState, n: u32, row: &str| {
        quantity_buy(state, n, PY, (QY, QUANTITY_CONTROL), &rows[row])
    };
    // With no opening, a buy on the cutoff has a plan.
    assert!(InvestmentEngine::recognize(&state, &buy(&state, 7700, "on-cutoff")).is_ok());

    let state = adopted(&state, &quantity_opening(&evidence, 7500, "2026-10-31", QY));
    refuses(
        InvestmentEngine::recognize(&state, &buy(&state, 7700, "on-cutoff")),
        ErrorClass::IncompleteBasis,
    );
    let state = traded(&state, &buy(&state, 7720, "after"));
    let read = holdings_of(&state, PY, "2026-11-30");
    assert_eq!(read.quantity, quantity_of(balance(30, SECA_UNIT)));
    assert_eq!(
        read.opening.unwrap().quantity,
        quantity_of(balance(25, SECA_UNIT))
    );
}

#[test]
fn cur_021_quantity_opening_refusals() {
    let (state, evidence) = y_snapshot();
    let (later, mut state) = published(&state, "holdings-y-complete.json", 7100);
    let second = holding_binding(&state, &later);
    let rows = qy_rows(&mut state, &[("row", 25, "2026-10-31")], 7600);
    let adopt = |state: &DomainState, evidence: &SourceFacetBindingV1, n: u32, day: &str| {
        RecognitionEngine::adopt(state, &quantity_opening(evidence, n, day, QY))
    };

    // An opening of 24 bound to the 25 position.
    let mut short = evidence.clone();
    short.amount = units(24, SECA_UNIT);
    refuses(adopt(&state, &short, 7500, "2026-10-31"), "amount");
    // An opening bound to a SECA movement row.
    refuses(
        adopt(&state, &rows["row"], 7500, "2026-10-31"),
        "legs.sources.facet",
    );
    // An opening dated before a split of SECA.
    let plan = InvestmentEngine::act(&state, &action(7800, SECA, split(2, 1))).unwrap();
    let after_split = admit(&state, &planned(&state, &plan)).unwrap();
    refuses(
        adopt(&after_split, &evidence, 7500, "2026-10-31"),
        "effective",
    );

    // Before QY opens, either snapshot's holding opens it.
    assert!(adopt(&state, &second, 7520, "2026-11-30").is_ok());
    let state = adopted(&state, &quantity_opening(&evidence, 7500, "2026-10-31", QY));
    // A second opening of QY, from either holding.
    refuses(
        adopt(&state, &second, 7520, "2026-11-30"),
        ErrorClass::IncompleteBasis,
    );
    refuses(
        adopt(&state, &evidence, 7540, "2026-10-31"),
        ErrorClass::IncompleteBasis,
    );
    assert_eq!(
        holdings_of(&state, PY, "2026-11-30").quantity,
        quantity_of(balance(25, SECA_UNIT))
    );
    // A split after the opening doubles it, and the history still audits.
    let mut request = action(7800, SECA, split(2, 1));
    request
        .split_mut()
        .adjustments
        .push(SplitAdjustmentRequestV1 {
            position: id(PY),
            terms: action_terms(7810, (QY, QUANTITY_CONTROL), units(25, SECA_UNIT)),
        });
    let plan = InvestmentEngine::act(&state, &request).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(
        holdings_of(&state, PY, "2026-11-30").quantity,
        quantity_of(balance(50, SECA_UNIT))
    );
    // The opening anchors no position balance for QY, whose split moved
    // the quantity with no leg; the holdings read reports it instead.
    let basis: ReadBasis = serde_json::from_value(serde_json::json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": state.through(),
        "effective_scope": {"start":null,"end":"2026-11-30","basis":"Effective"},
        "evaluation_instant": "2026-12-01T00:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap();
    let scope = AccountScope {
        accounts: vec![account_id(QY)],
        components: vec![],
    };
    let position = PositionEngine::query(&state, &basis, &scope).unwrap();
    assert!(position.anchored_balance.is_empty());
    assert!(
        position
            .missing_inputs
            .contains(&MissingInputV1::UnknownOpening)
    );
}

#[test]
fn cur_021_quantity_segment_replacement_refused() {
    let (state, evidence) = y_snapshot();
    let (earlier, mut state) = published(&state, "holdings-y-complete-2026-10-15.json", 7100);
    let earlier = holding_binding(&state, &earlier);
    let rows = qy_rows(&mut state, &[("backfill", 5, "2026-10-20")], 7600);
    let state = adopted(&state, &quantity_opening(&evidence, 7500, "2026-10-31", QY));
    let mut backfill = quantity_opening(&rows["backfill"], 7540, "2026-10-20", QY);
    backfill.set_movement();
    let replacement = SegmentReplacementV1 {
        prior_segment: id(7507),
        opening: quantity_opening(&earlier, 7520, "2026-10-15", QY),
        approved_accounts: vec![account_id(QY), account_id(QUANTITY_CONTROL)],
        backfill: SegmentBackfillV1::Movements(MovementBackfillV1 {
            movements: vec![backfill],
            transfers: vec![],
            reemissions: vec![],
        }),
    };
    // An activity draft cannot backfill a quantity account; only trades do.
    refuses(SegmentEngine::replace(&state, &replacement), "backfill");
    assert_eq!(
        holdings_of(&state, PY, "2026-10-31").quantity,
        quantity_of(balance(25, SECA_UNIT))
    );
}

#[test]
fn cur_021_quantity_opening_replay() {
    let (state, evidence) = y_snapshot();
    let plan =
        RecognitionEngine::adopt(&state, &quantity_opening(&evidence, 7500, "2026-10-31", QY))
            .unwrap();
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    // Frozen operations that add a balanced USD pair to the opening entry.
    let mut forged = batch.clone();
    let FrozenNativeOperationV1::Entry(entry) = &mut forged.operations[0] else {
        panic!("an entry")
    };
    let path = |account: u32| {
        state.accounting().unwrap().accounts[&account_id(account)]
            .path
            .clone()
    };
    for (n, account, value) in [(7590, KY, 1), (7591, 50, -1)] {
        entry.postings.push(FrozenPostingV1 {
            original: PostingV1 {
                id: id(n),
                account_id: account_id(account),
                amount: amount(value),
                effective: date("2026-10-31"),
                posting: date("2026-10-31"),
            },
            native_coefficient: amount(value).coefficient_at(18).unwrap().to_string(),
            path: path(account),
            unit: usd(),
        });
    }
    rejected(
        &state,
        &candidate(&state, plan.records.clone(), rebound(forged)),
        ErrorClass::InvalidReference,
    );
    // The commit as planned replays.
    let next = admit(&state, &candidate(&state, plan.records, batch)).unwrap();
    assert_eq!(
        holdings_of(&next, PY, "2026-10-31").quantity,
        quantity_of(balance(25, SECA_UNIT))
    );
}

/// Transfer clearing accounts in SECA, SECB and USD.
const T: u32 = 6500;
const TB: u32 = 6510;
const TU: u32 = 6520;
/// An external SECA account that is no position's quantity account.
const QN: u32 = 6530;

/// Brokerage account X holds 10 SECA on P (quantity account Q, carrying
/// amount 1,000 USD in K), bought on 2026-11-03. Brokerage account Y has
/// the empty SECA position PY on QY. T clears SECA, TB SECB and TU USD; QB
/// is an external SECB account.
fn transferring() -> DomainState {
    let (mut state, rows) = trading();
    let plan = InvestmentEngine::declare_security(&state, &secb()).unwrap();
    commit_metadata(&mut state, &plan);
    for request in [
        account(QY, unit_id(SECA_UNIT), AccountOriginV1::External),
        account(KY, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
        account(QB, unit_id(SECB_UNIT), AccountOriginV1::External),
        account(T, unit_id(SECA_UNIT), control(ControlRoleV1::Clearing)),
        account(TB, unit_id(SECB_UNIT), control(ControlRoleV1::Clearing)),
        account(TU, unit_id(1), control(ControlRoleV1::Clearing)),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    let plan = InvestmentEngine::declare_position(&state, &position(PY, SECA, QY, KY)).unwrap();
    commit_metadata(&mut state, &plan);
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    traded(&state, &buy_of(&state, &rows))
}

/// Retained transfer rows `(record, date, amount, unit)` as capture
/// `n + 1`, each with one movement facet.
fn moves(
    state: &mut DomainState,
    n: u32,
    rows: &[(&str, &str, &str, &str)],
) -> (CaptureId, Vec<RelationshipSourceRowV1>) {
    let rows = security_transfers::movement_rows(rows);
    let capture = association_fixtures::retained_relationships(state, n, rows.clone());
    (capture, rows)
}

/// What live recognitions post to `account`, in `unit`, on or before `day`.
fn balance_through(state: &DomainState, account: u32, day: &str, unit: u32) -> Amount {
    let index = state.accounting().unwrap();
    let mut total = Amount::zero(unit_id(unit));
    for (id, entries) in &index.recognitions {
        if index.reversed.contains(id) {
            continue;
        }
        for posting in entries.iter().flat_map(|e| &e.postings) {
            let posting = &posting.original;
            let TemporalValue::Date { civil: on, .. } = posting.effective else {
                panic!("a civil date")
            };
            if posting.account_id == account_id(account) && on <= civil(day) {
                total = total.checked_add(&posting.amount, "amount").unwrap();
            }
        }
    }
    total
}

fn trades(state: &DomainState) -> usize {
    state
        .records()
        .values()
        .filter(|r| matches!(r, AuthoritativeRecordV1::Trade(_)))
        .count()
}

/// `family` planned and committed after `state`.
fn associated(state: &DomainState, family: &AssociationRequestV1) -> DomainState {
    let plan = IdentityEngine::associate(state, family).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

/// 10 SECA leave Q on 2026-11-03 and arrive in QY as each `(date, amount)`.
fn ten_shares(state: &mut DomainState, arrivals: &[(&str, &str)]) -> AssociationRequestV1 {
    let names: Vec<String> = (0..arrivals.len())
        .map(|i| format!("receipt-y-{i}"))
        .collect();
    let mut rows = vec![("send-x", "2026-11-03", "-10", "SCA")];
    for (name, (day, value)) in names.iter().zip(arrivals) {
        rows.push((name.as_str(), day, value, "SCA"));
    }
    let (capture, rows) = moves(state, 7000, &rows);
    let mut legs = vec![(Q, 0, SECA_UNIT, T)];
    legs.extend((1..rows.len()).map(|row| (QY, row, SECA_UNIT, T)));
    security_family(capture, &rows, 7100, &legs)
}

#[test]
fn cur_021_transfer_keeps_security_identity() {
    let mut state = transferring();
    let family = ten_shares(&mut state, &[("2026-11-05", "10")]);
    let after = associated(&state, &family);

    // Quantity moves through T in SECA. No USD account and no quantity
    // control changes, and no trade is recorded.
    assert_eq!(
        changes(&state, &after),
        expect(&[(Q, -10, SECA_UNIT), (QY, 10, SECA_UNIT)])
    );
    assert_eq!(trades(&after), trades(&state));
    let AuthoritativeRecordV1::Recognition(departure) = &after.records()[&id(7110)] else {
        panic!("the departure's recognition")
    };
    let [from, to] = departure.postings.as_slice() else {
        panic!("two postings")
    };
    assert_eq!(
        (from.account_id, from.amount, &from.effective),
        (account_id(Q), units(-10, SECA_UNIT), &date("2026-11-03"))
    );
    assert_eq!(
        (to.account_id, to.amount),
        (account_id(T), units(10, SECA_UNIT))
    );
    for (day, q, t, qy) in [
        ("2026-11-02", 0, 0, 0),
        ("2026-11-03", 0, 10, 0),
        ("2026-11-04", 0, 10, 0),
        ("2026-11-05", 0, 0, 10),
    ] {
        // The buy of 10 on 2026-11-03 offsets the departure that day.
        for (account, value) in [(Q, q), (T, t), (QY, qy)] {
            assert_eq!(
                balance_through(&after, account, day, SECA_UNIT),
                balance(value, SECA_UNIT),
                "{account} on {day}"
            );
        }
    }

    // The carrying amount stays in K, and Y holds 10 SECA of unknown cost.
    let x = holdings_of(&after, P, "2026-11-05");
    assert_eq!(x.quantity, quantity_of(balance(0, SECA_UNIT)));
    assert_eq!(x.carrying, money_of(balance(1000, 1)));
    let y = holdings_of(&after, PY, "2026-11-05");
    assert_eq!(
        (y.quantity, y.carrying),
        (quantity_of(balance(10, SECA_UNIT)), money_of(balance(0, 1)))
    );
    let moved = |recognition: u32, day: &str, value: i128| PositionTransferV1 {
        family: id(7150),
        recognition: id::<RecognitionId>(recognition),
        effective: civil(day),
        quantity: quantity_of(balance(value, SECA_UNIT)),
        cost: SourceValue::Unknown,
    };
    assert_eq!(y.transfers, vec![moved(7111, "2026-11-05", 10)]);
    assert_eq!(x.transfers, vec![moved(7110, "2026-11-03", -10)]);
    // Before the arrival, Y holds nothing and lists no transfer.
    let early = holdings_of(&after, PY, "2026-11-04");
    assert_eq!(early.quantity, quantity_of(balance(0, SECA_UNIT)));
    assert!(early.transfers.is_empty());

    // A split dated while the shares are in transit has no plan: the
    // arrival posts QY after it, so it cannot restate them.
    let mut transit = action(8520, SECA, split(2, 1));
    transit.effective = date("2026-11-04");
    refuses(InvestmentEngine::act(&after, &transit), "effective");
    // The same split after the arrival doubles Y's 10 shares.
    let mut arrived = action(8520, SECA, split(2, 1));
    arrived
        .split_mut()
        .adjustments
        .push(SplitAdjustmentRequestV1 {
            position: id(PY),
            terms: action_terms(8521, (QY, QUANTITY_CONTROL), units(10, SECA_UNIT)),
        });
    assert!(InvestmentEngine::act(&after, &arrived).is_ok());

    // As with a trade's quantity, a transfer dated before the security's
    // latest split has no plan once the split commits.
    let plan = InvestmentEngine::act(&state, &seca_split(units(10, SECA_UNIT))).unwrap();
    let split = committed(&state, &plan);
    refuses(IdentityEngine::associate(&split, &family), "effective");

    // A revision of the committed family would reverse quantity postings a
    // later split may already have restated, so it has no plan, as a
    // correction of a trade has none.
    let mut after = after;
    let rows = [
        ("send-x", "2026-11-03", "-10", "SCA"),
        ("receipt-y-0", "2026-11-05", "10", "SCA"),
    ];
    let (capture, rows) = moves(&mut after, 7000, &rows);
    let legs = [(Q, 0, SECA_UNIT, T), (QY, 1, SECA_UNIT, T)];
    let mut revision = security_family(capture, &rows, 7200, &legs);
    revision.revision.revision = RevisionV1 {
        identity: id(7150),
        version: 2,
        prior: Some(id(7150)),
    };
    revision.revision.retired_recognitions = family.revision.recognitions.clone();
    refuses(
        IdentityEngine::associate(&after, &revision),
        ErrorClass::UnsupportedVersion,
    );
}

#[test]
fn cur_021_transfer_partial_arrivals() {
    let mut state = transferring();
    let family = ten_shares(&mut state, &[("2026-11-05", "6"), ("2026-11-07", "4")]);
    let after = associated(&state, &family);
    for (day, t, qy) in [
        ("2026-11-04", 10, 0),
        ("2026-11-05", 4, 6),
        ("2026-11-06", 4, 6),
        ("2026-11-07", 0, 10),
    ] {
        assert_eq!(
            balance_through(&after, T, day, SECA_UNIT),
            balance(t, SECA_UNIT),
            "{day}"
        );
        assert_eq!(
            holdings_of(&after, PY, day).quantity,
            quantity_of(balance(qy, SECA_UNIT)),
            "{day}"
        );
    }
    let arrivals: Vec<(Date, Amount)> = holdings_of(&after, PY, "2026-11-07")
        .transfers
        .iter()
        .map(|t| (t.effective, t.quantity.amount()))
        .collect();
    assert_eq!(
        arrivals,
        vec![
            (civil("2026-11-05"), balance(6, SECA_UNIT)),
            (civil("2026-11-07"), balance(4, SECA_UNIT)),
        ]
    );
}

#[test]
fn cur_021_transfer_refuses_mixed_units() {
    let mut state = transferring();
    let plan = CatalogEngine::set(
        &state,
        &account(QN, unit_id(SECA_UNIT), AccountOriginV1::External),
    )
    .unwrap();
    commit_metadata(&mut state, &plan);
    let mapping = state
        .accounting_mut()
        .unwrap()
        .accounts
        .get_mut(&account_id(QN))
        .unwrap();
    mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    let (capture, rows) = moves(
        &mut state,
        7000,
        &[
            ("send-x", "2026-11-03", "-10", "SCA"),
            ("receipt-y", "2026-11-05", "10", "SCA"),
            ("receipt-b", "2026-11-05", "10", "SCB"),
            ("receipt-usd", "2026-11-05", "10", "USD"),
        ],
    );
    // The one-unit family has a plan.
    let seca = security_family(
        capture,
        &rows,
        7100,
        &[(Q, 0, SECA_UNIT, T), (QY, 1, SECA_UNIT, T)],
    );
    assert!(IdentityEngine::associate(&state, &seca).is_ok());
    // A family must deliver every share it sends: a departure alone would
    // leave 10 SECA in T, where a split would not restate them.
    let departure = security_family(capture, &rows, 7100, &[(Q, 0, SECA_UNIT, T)]);
    refuses(
        IdentityEngine::associate(&state, &departure),
        "legs.movement",
    );
    // Each leg moves a position's quantity account, so shares never arrive
    // in a SECA account that a split does not adjust.
    let stray = security_family(
        capture,
        &rows,
        7100,
        &[(Q, 0, SECA_UNIT, T), (QN, 1, SECA_UNIT, T)],
    );
    refuses(
        IdentityEngine::associate(&state, &stray),
        "quantity_account",
    );
    // A SECA leg with a SECB leg, each against clearing in its own unit.
    let secb = security_family(
        capture,
        &rows,
        7100,
        &[(Q, 0, SECA_UNIT, T), (QB, 2, SECB_UNIT, TB)],
    );
    refuses(IdentityEngine::associate(&state, &secb), "legs.movement");
    // A SECA leg with a USD leg.
    let usd = security_family(capture, &rows, 7100, &[(Q, 0, SECA_UNIT, T), (B, 3, 1, TU)]);
    refuses(IdentityEngine::associate(&state, &usd), "legs.movement");
}

#[test]
fn cur_021_transfer_owns_arrival_row() {
    let mut state = transferring();
    // Y's statement reports the +10 SECA arrival on QY.
    let csv = "original_id,amount,unit,effective,description\n\
               arrive-y,10,SCA,2026-11-05,synthetic transfer of 10 SECA in\n";
    let arrival = import(&mut state, csv, seca().unit, 8800)
        .remove("arrive-y")
        .unwrap();
    let buy = quantity_buy(&state, 8900, PY, (QY, QUANTITY_CONTROL), &arrival);
    // Before the transfer, a buy may bind the row.
    assert!(InvestmentEngine::recognize(&state, &buy).is_ok());

    // The family matches the row to its arrival leg.
    let mut family = ten_shares(&mut state, &[("2026-11-05", "10")]);
    family.revision.allocations = vec![QuantifiedFacetAllocationV1 {
        source: arrival.clone(),
        leg: family.legs[1].id,
        allocated: arrival.amount,
        mode: FacetAllocationModeV1::Corroborating,
    }];
    // Once a buy binds the row, a family that matches it would post the
    // same shares twice, so it has no plan.
    let bought = traded(&state, &buy);
    refuses(
        IdentityEngine::associate(&bought, &family),
        "revision.allocations",
    );
    let after = associated(&state, &family);
    assert_eq!(
        holdings_of(&after, PY, "2026-11-05").quantity,
        quantity_of(balance(10, SECA_UNIT))
    );
    // The family owns the row, so the buy has no plan.
    refuses(InvestmentEngine::recognize(&after, &buy), "sources");
}

// Holdings claims compare what a source reports a position's quantity
// account held with the journal quantity there at the claim's boundary. In
// `holding_y()`, QY opens with 25 SECA on 2026-10-31 and PY buys 5 more on
// 2026-11-05, so PY holds 30 SECA from then. SECB is declared and held by
// no position.

fn holding_y() -> DomainState {
    let (mut state, evidence) = y_snapshot();
    let plan = InvestmentEngine::declare_security(&state, &secb()).unwrap();
    commit_metadata(&mut state, &plan);
    let mut state = adopted(&state, &quantity_opening(&evidence, 7500, "2026-10-31", QY));
    let rows = qy_rows(&mut state, &[("buy-y", 5, "2026-11-05")], 8400);
    let buy = quantity_buy(&state, 8500, PY, (QY, QUANTITY_CONTROL), &rows["buy-y"]);
    traded(&state, &buy)
}

/// A partial `SyntheticHoldings` file as of `as_of` whose scope is
/// `account` and that lists each `(identifier, quantity)` of `positions`.
fn holdings_on(account: u32, as_of: &str, positions: &[(&str, &str)]) -> Vec<u8> {
    let positions: Vec<_> = positions
        .iter()
        .map(|(identifier, quantity)| {
            serde_json::json!({"source": BROKER, "identifier": identifier, "quantity": quantity})
        })
        .collect();
    serde_json::to_vec(&serde_json::json!({
        "as_of": as_of,
        "scope": [account_id(account)],
        "completeness": "Partial",
        "positions": positions,
        "prices": []
    }))
    .unwrap()
}

/// `bytes` published after `state` as receipt `n`, with the observation of
/// each holding it lists. The host names SECA and SECB.
fn reported(state: &DomainState, bytes: Vec<u8>, n: u32) -> (DomainState, Vec<ObservationId>) {
    let securities = [
        (SECA, "SYN-0001", seca().unit),
        (SECB, "SYN-0002", secb().unit),
    ];
    let batch = holdings_batch_of(bytes, n, n, usd(), &securities);
    let batch = ValidatedEvidenceBatchV1::new(batch).unwrap();
    let plan = EvidenceEngine::publish(state, &batch).unwrap();
    let observations = snapshot_of(&plan)
        .holdings
        .iter()
        .map(|h| h.observation)
        .collect();
    (committed(state, &plan), observations)
}

/// A Holdings request at `state` on `account`, with boundary `end`, naming
/// `evidence`.
fn holdings_request(
    state: &DomainState,
    account: u32,
    end: &str,
    evidence: Vec<ObservationId>,
) -> ReconciliationRequestV1 {
    ReconciliationRequestV1 {
        kind: ReconciliationKindV1::Holdings,
        scope: AccountScope {
            accounts: vec![account_id(account)],
            components: vec![],
        },
        cutoffs: DateScope {
            start: None,
            end: Some(civil(end)),
            basis: DateBasis::Effective,
        },
        evidence: evidence.into_iter().map(RecordId::from).collect(),
        exclusions: vec![],
        basis: serde_json::from_value(serde_json::json!({
            "dataset_id": id::<DatasetId>(100),
            "through_commit": state.through(),
            "effective_scope": {"start": null, "end": null, "basis": "Effective"},
            "evaluation_instant": "2026-12-01T00:00:00Z",
            "query_semantics_version": 1,
            "selection_policy_version": 1,
            "unit_catalog_version": 1
        }))
        .unwrap(),
    }
}

/// The claim `request` records after `state`, committed with its owner's
/// `Reconciliation` decision and admitted by replay.
fn claimed(
    state: &DomainState,
    request: &ReconciliationRequestV1,
) -> (ReconciliationClaimV1, DomainState) {
    let plan = ReconciliationEngine::record(state, request).unwrap();
    let [AuthoritativeRecordV1::ReconciliationClaim(claim)] = plan.records.as_slice() else {
        panic!("one claim")
    };
    let c = decided(state, &plan, DecisionKind::Reconciliation);
    (claim.clone(), admit(state, &c).unwrap())
}

fn applicability(state: &DomainState, claim: ClaimId) -> ClaimApplicabilityV1 {
    ReconciliationEngine::applicability(state, claim).unwrap()
}

#[test]
fn cur_021_holdings_claim_supported() {
    let bytes = holdings_on(QY, "2026-11-30", &[("SYN-0001", "30")]);
    let (state, evidence) = reported(&holding_y(), bytes, 7100);
    let request = holdings_request(&state, QY, "2026-11-30", evidence.clone());
    let (claim, state) = claimed(&state, &request);
    assert_eq!(claim.status, ReconciliationStatus::Proposed);
    assert!(claim.reasons.is_empty());
    assert!(claim.differences.is_empty());
    assert_eq!(claim.unit, unit_id(SECA_UNIT));
    assert_eq!(
        claim.matched_allocations,
        vec![EvidenceAllocationV1 {
            observation: evidence[0],
            facet: id(7103),
            amount: units(30, SECA_UNIT),
        }]
    );
    // It names the opening's and the buy's recognitions, which it read.
    let opening = holdings_of(&state, PY, "2026-11-30").opening.unwrap();
    let mut read = vec![RecordId::from(opening.recognition), id(8504)];
    read.sort();
    assert_eq!(claim.accounting_dependencies, read);
    assert_eq!(
        applicability(&state, claim.id),
        ClaimApplicabilityV1::Current
    );

    // A later buy by the boundary changes the journal quantity.
    let mut bought = state.clone();
    let rows = qy_rows(&mut bought, &[("more", 2, "2026-11-20")], 8800);
    let buy = quantity_buy(&bought, 8900, PY, (QY, QUANTITY_CONTROL), &rows["more"]);
    let bought = traded(&bought, &buy);
    assert_eq!(
        applicability(&bought, claim.id),
        ClaimApplicabilityV1::Invalidated(vec![InvalidationReasonV1::ScopeActivity])
    );

    // A buy by then whose quantity is missing leaves the journal quantity
    // unknown, so nothing is compared.
    let mut unknown = state.clone();
    let csv = "original_id,amount,unit,effective,description\n\
               cash-only,-200.00,USD,2026-11-20,synthetic buy of SECA\n";
    let rows = import(&mut unknown, csv, usd(), 8800);
    let mut cash_only = trade(
        &unknown,
        8900,
        TradeSideV1::Buy,
        Some(&rows["cash-only"]),
        None,
        0,
    );
    cash_only.position = id(PY);
    cash_only.terms.postings[1].account_id = account_id(KY);
    let unknown = traded(&unknown, &cash_only);
    assert_eq!(
        applicability(&unknown, claim.id),
        ClaimApplicabilityV1::Invalidated(vec![InvalidationReasonV1::ScopeActivity])
    );
    let request = holdings_request(&unknown, QY, "2026-11-30", evidence.clone());
    let (partial, _) = claimed(&unknown, &request);
    assert_eq!(partial.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(
        partial.reasons,
        vec![ClaimReasonV1::JournalQuantityUnavailable]
    );
    assert!(partial.differences.is_empty());
    assert!(partial.matched_allocations.is_empty());

    // So does an unsupported corporate action in effect by then.
    let mut merged = state.clone();
    let rows = qy_rows(&mut merged, &[("merger", -30, "2026-11-25")], 8800);
    let mut merger = action_on(
        8950,
        SECA,
        CorporateActionRequestTermsV1::Unsupported("merger".into()),
        "2026-11-25",
    );
    merger.interpretation = owner(vec![rows["merger"].observation.into()]);
    let merged = committed(&merged, &InvestmentEngine::act(&merged, &merger).unwrap());
    assert_eq!(
        applicability(&merged, claim.id),
        ClaimApplicabilityV1::Invalidated(vec![InvalidationReasonV1::ScopeActivity])
    );
    let request = holdings_request(&merged, QY, "2026-11-30", evidence);
    let (partial, _) = claimed(&merged, &request);
    assert_eq!(
        partial.reasons,
        vec![ClaimReasonV1::JournalQuantityUnavailable]
    );
    assert!(partial.accounting_dependencies.contains(&id(8950)));
}

#[test]
fn cur_021_holdings_claim_quantity_mismatch() {
    let bytes = holdings_on(QY, "2026-11-30", &[("SYN-0001", "12")]);
    let (state, evidence) = reported(&holding_y(), bytes, 7100);
    let request = holdings_request(&state, QY, "2026-11-30", evidence.clone());
    let (claim, _) = claimed(&state, &request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(
        claim.reasons,
        vec![ClaimReasonV1::QuantityMismatch(QuantityMismatchV1 {
            source: quantity_of(units(12, SECA_UNIT)),
            journal: quantity_of(units(30, SECA_UNIT)),
        })]
    );
    assert_eq!(claim.differences, vec![units(-18, SECA_UNIT)]);
    assert!(claim.matched_allocations.is_empty());

    // A source as of another day compares no quantity.
    let request = holdings_request(&state, QY, "2026-12-01", evidence.clone());
    let claim = ReconciliationEngine::evaluate(&state, &request).unwrap();
    assert_eq!(claim.reasons, vec![ClaimReasonV1::IncompatibleBoundary]);
    assert!(claim.differences.is_empty());

    // Before the opening's cutoff the journal holds no quantity to compare.
    let bytes = holdings_on(QY, "2026-10-30", &[("SYN-0001", "25")]);
    let (state, earlier) = reported(&state, bytes, 7200);
    let request = holdings_request(&state, QY, "2026-10-30", earlier);
    let claim = ReconciliationEngine::evaluate(&state, &request).unwrap();
    assert_eq!(claim.reasons, vec![ClaimReasonV1::UnknownOpening]);
    assert!(claim.differences.is_empty());

    // The claim reads the quantity account of one position, by effective
    // date.
    let request = holdings_request(&state, B, "2026-11-30", evidence.clone());
    let error = ReconciliationEngine::evaluate(&state, &request).unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidReference);
    let mut request = holdings_request(&state, QY, "2026-11-30", evidence);
    request.cutoffs.basis = DateBasis::Posting;
    let error = ReconciliationEngine::evaluate(&state, &request).unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidReference);
}

#[test]
fn cur_021_holdings_claim_security_without_journal_quantity() {
    // The source lists SECB on QY, whose position holds SECA. SECB compares
    // with zero; the partial source asserts nothing about SECA.
    let bytes = holdings_on(QY, "2026-11-30", &[("SYN-0002", "3")]);
    let (state, evidence) = reported(&holding_y(), bytes, 7100);
    let request = holdings_request(&state, QY, "2026-11-30", evidence);
    let (claim, state) = claimed(&state, &request);
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(
        claim.reasons,
        vec![ClaimReasonV1::QuantityMismatch(QuantityMismatchV1 {
            source: quantity_of(units(3, SECB_UNIT)),
            journal: quantity_of(units(0, SECB_UNIT)),
        })]
    );
    assert_eq!(claim.differences, vec![units(3, SECB_UNIT)]);

    // A holding as of another day is not compared.
    let bytes = holdings_on(QY, "2026-12-01", &[("SYN-0002", "3")]);
    let (state, evidence) = reported(&state, bytes, 7200);
    let request = holdings_request(&state, QY, "2026-11-30", evidence);
    let claim = ReconciliationEngine::evaluate(&state, &request).unwrap();
    assert_eq!(claim.status, ReconciliationStatus::PartiallySupported);
    assert_eq!(claim.reasons, vec![ClaimReasonV1::IncompatibleBoundary]);
    assert!(claim.differences.is_empty());
    assert!(claim.matched_allocations.is_empty());

    // A holding whose identifier names no security has no known quantity,
    // and a movement is not a holding.
    let bytes = holdings_on(QY, "2026-11-30", &[("SYN-0009", "3")]);
    let (mut state, unmapped) = reported(&state, bytes, 7300);
    let request = holdings_request(&state, QY, "2026-11-30", unmapped);
    let error = ReconciliationEngine::evaluate(&state, &request).unwrap_err();
    assert_eq!(error.class, ErrorClass::IncompleteBasis);
    let rows = qy_rows(&mut state, &[("moved", 1, "2026-11-30")], 8800);
    let request = holdings_request(&state, QY, "2026-11-30", vec![rows["moved"].observation]);
    let error = ReconciliationEngine::evaluate(&state, &request).unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidReference);
}
