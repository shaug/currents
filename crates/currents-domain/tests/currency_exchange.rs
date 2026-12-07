//! CUR-023 currency exchanges through exchange-control accounts, using
//! synthetic identities and exact public interfaces.
use currents_accounting::AccountingAdapter;
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_domain::{
    associations::IdentityEngine,
    catalog::CatalogEngine,
    correction::CorrectionEngine,
    evidence::{EvidenceEngine, ValidatedEvidenceBatchV1},
    fx::FxEngine,
    history::HistoryEngine,
    investments::{InvestmentEngine, ValuationEngine},
    policy::PolicyEngine,
    position::PositionEngine,
    recognition::RecognitionEngine,
    segments::SegmentEngine,
};
use currents_types::segments::{
    MovementBackfillV1, ReemissionV1, SegmentBackfillV1, SegmentReplacementV1,
};
use currents_types::{
    accounting::{AccountingBatchV1, FrozenNativeOperationV1},
    amount::Amount,
    associations::AssociationRevisionV1,
    errors::{EngineError, ErrorClass},
    evidence::{
        AddressedParseProductV1, BalanceFacetKindV1, BalanceKindV1, CaptureBatch,
        EvidenceAllocationV1, ImportContext, ImportRowIds, MovementFacetV1, ObservationKind,
        ObservationVersionV1, ParseProductV1, RatesProfile, RelationshipKind, SourceAliasV1,
        SourceIdentityV1,
    },
    fx::{
        FxBasisV1, FxExchangeV1, FxFeesV1, FxQuoteV1, FxRateV1, FxRatesV1, FxRequestV1,
        FxStatedQuoteV1, FxStatusV1, FxUnresolvedTermsV1, FxUnresolvedV1, FxValidatedV1,
    },
    ids::{
        AccountId, CommitSeq, ComponentId, Digest, Fraction, FxExchangeId, LegId, RecognitionId,
        RecordId, Seconds,
    },
    investments::{
        AccountValuationV1, CashValueV1, ComputedValueV1, ConvertedValueV1,
        CorporateActionRequestTermsV1, HoldingValueV1, HoldingsSnapshotV1, SecurityDeclarationV1,
        ShareV1, TradeSideV1, UnknownValueV1,
    },
    ledger::{
        AccountClass, CorrectionV1, FinancialLegV1, NormalSign, PostingV1, UnitCatalogV1,
        UnitDefinition, UnitKind,
    },
    measure::{Money, Quantity, Rate},
    planning::CivilDateV1,
    policy::{
        FreshnessSourceV1, FreshnessThresholdV1, OwnershipV1, PolicyChangeV1, PolicyReferenceV1,
        SetDatasetPolicyV1,
    },
    queries::{
        AccountScope, AggregateObstructionV1, AggregateV1, ConversionV1, ExplanationNodeKindV1,
        ExplanationRelationshipV1, ExplanationV1, FreshnessStatus, HistoryFilterV1,
        HistoryListingV1, HoldingQuantitySourceV1, HoldingValuationV1, MissingInputV1,
        OmissionReasonV1, PositionResponseV1,
    },
    recognition::{AccountOriginV1, ActivityRequestV1, ControlRoleV1, SourceFacetBindingV1},
    records::{AuthoritativeRecordV1, RevisionV1},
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
use admission::refusal::{Refusal, refuses};
#[path = "support/investments.rs"]
#[allow(dead_code)]
mod investments;
use admission::{admit, candidate, planned, rejected};
use investments::{
    K, P, Q, QUANTITY_CONTROL, SECA, SECA_UNIT, account, account_id, action_on, balances,
    commit_metadata, control, holding_binding, holdings_batch_in, holdings_batch_of, import, owner,
    quantity_of, quantity_opening, rebound, seca_split_on, snapshot_of, trade, traded, unit_id,
    units,
};
#[path = "support/fx.rs"]
#[allow(dead_code)]
mod fx;
use fx::*;
#[path = "support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
#[path = "support/security_transfers.rs"]
#[allow(dead_code)]
mod security_transfers;
#[path = "support/transfers.rs"]
#[allow(dead_code)]
mod transfer_fixtures;

/// The exchange of 100.00 USD on A for 90.00 EUR on E, as request 7300.
fn usd_for_eur(state: &DomainState, rows: &Rows) -> FxRequestV1 {
    exchange(state, 7300, &rows.usd["exchange"], &rows.eur["exchange"])
}

/// The one exchange record `plan` holds.
fn record(plan: &DecisionPlan) -> &FxExchangeV1 {
    let found: Vec<_> = plan
        .records
        .iter()
        .filter_map(|r| match r {
            AuthoritativeRecordV1::FxExchange(x) => Some(x),
            _ => None,
        })
        .collect();
    let [exchange] = found.as_slice() else {
        panic!("one exchange record")
    };
    exchange
}

/// The validated status of `exchange`.
fn validated(exchange: &FxExchangeV1) -> &FxValidatedV1 {
    let FxStatusV1::Validated(status) = &*exchange.status else {
        panic!("a validated exchange")
    };
    status
}

/// `request` planned, frozen and admitted after `state`.
fn exchanged(state: &DomainState, request: &FxRequestV1) -> DomainState {
    let plan = FxEngine::recognize(state, request).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

/// The engine refuses `request` with no plan, and `state` is unchanged.
fn refused(state: &DomainState, request: &FxRequestV1, refusal: impl Into<Refusal>) {
    let before = (
        state.through(),
        state.domain_digest(),
        state.records().clone(),
    );
    refuses(FxEngine::recognize(state, request), refusal);
    assert_eq!(
        (
            state.through(),
            state.domain_digest(),
            state.records().clone()
        ),
        before
    );
}

/// Each `(account, amount)`, by account.
fn amounts(entries: &[(u32, Amount)]) -> BTreeMap<AccountId, Amount> {
    entries
        .iter()
        .map(|(account, amount)| (account_id(*account), *amount))
        .collect()
}

/// The postings of the one entry in `batch`, by account.
fn entry_postings(batch: &AccountingBatchV1) -> BTreeMap<AccountId, Amount> {
    let [FrozenNativeOperationV1::Entry(entry)] = batch.operations.as_slice() else {
        panic!("one entry")
    };
    entry
        .postings
        .iter()
        .map(|p| (p.original.account_id, p.original.amount))
        .collect()
}

#[test]
fn cur_023_1_currencies_balance_separately() {
    let (state, rows) = exchanging();
    let plan = FxEngine::recognize(&state, &usd_for_eur(&state, &rows)).unwrap();
    let recognition = only_recognition(&plan);
    let expected = amounts(&[
        (A, usd_cents(-10000)),
        (XU, usd_cents(10000)),
        (E, eur_cents(9000)),
        (XE, eur_cents(-9000)),
    ]);
    let in_recognition: BTreeMap<_, _> = recognition
        .postings
        .iter()
        .map(|p| (p.account_id, p.amount))
        .collect();
    assert_eq!(in_recognition, expected);

    // The C05 freeze accepts one entry, and replay commits it.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    AccountingAdapter::validate_limits(&batch).unwrap();
    assert_eq!(entry_postings(&batch), expected);
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balances(&next), expected);

    // An entry that posts only E +100.00 EUR and A -100.00 USD balances
    // neither unit, and C05 refuses it.
    let mut mixed = batch.clone();
    let FrozenNativeOperationV1::Entry(entry) = &mut mixed.operations[0] else {
        panic!("an entry")
    };
    entry
        .postings
        .retain(|p| [account_id(A), account_id(E)].contains(&p.original.account_id));
    let on_e = entry
        .postings
        .iter_mut()
        .find(|p| p.original.account_id == account_id(E))
        .unwrap();
    on_e.original.amount = eur_cents(10000);
    on_e.native_coefficient = "10000".into();
    assert_eq!(
        entry_postings(&mixed),
        amounts(&[(A, usd_cents(-10000)), (E, eur_cents(10000))])
    );
    refuses(
        AccountingAdapter::validate_limits(&rebound(mixed)),
        ErrorClass::PrecisionOrOverflow,
    );
}

/// Component of account `n`.
fn component(n: u32) -> ComponentId {
    if n == A { id(11) } else { id(n + 1) }
}

const S1: u32 = 801;

fn s1() -> SourceIdentityV1 {
    SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: id(S1),
        device_id: None,
    }
}

/// Account `n`'s current catalog with the S1 alias `alias`, as revision
/// `revision`.
fn aliased(state: &mut DomainState, n: u32, alias: &str, revision: u32) {
    let current = CatalogEngine::current(state, component(n)).unwrap();
    let mut request = account(n, current.catalog.unit_id, current.origin.clone());
    request.revision_id = id(revision);
    request.prior_revision = Some(current.id);
    request.catalog = current.catalog;
    request.catalog.aliases = vec![SourceAliasV1 {
        source: s1(),
        original_id: alias.into(),
    }];
    let plan = CatalogEngine::set(state, &request).unwrap();
    apply(state, &plan);
}

/// A posted S1 balance of `value` for the account aliased `alias`, as of
/// 2026-11-10: observation `n`, its product `n + 1`, its facet `n + 2` and
/// its receipt `n + 3`.
fn reported(state: &mut DomainState, n: u32, alias: &str, value: Amount) {
    let as_of = date("2026-11-10");
    let facet = id(n + 2);
    let receipt = serde_json::from_value(json!({
        "id": id::<RecordId>(n + 3),
        "source": s1(),
        "adapter_version": "synthetic/1",
        "parser_version": "1",
        "requested_coverage": [],
        "reported_coverage": [],
        "received_time": "2026-11-11T00:00:00Z",
        "result": "Complete",
        "cursor": {"state": "Absent"},
        "contents": []
    }))
    .unwrap();
    let records = vec![
        AuthoritativeRecordV1::ImportReceipt(receipt),
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(n),
            revision: RevisionV1::first(id(n)),
            source: s1(),
            original_ids: vec![alias.into()],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: as_of.clone(),
            semantic_kind: ObservationKind::Balance,
            tombstone_of: None,
            content_digest: Digest([0; 32]),
        }),
        AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(n + 1),
            product: ParseProductV1 {
                source_version_id: id(n),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![MovementFacetV1 {
                    lineage_key: facet,
                    kind: ObservationKind::Balance,
                    amount: SourceValue::Known(value),
                    temporal: as_of,
                }],
            },
            balance_kinds: vec![BalanceFacetKindV1 {
                facet,
                kind: BalanceKindV1::Posted,
            }],
        }),
    ];
    let plan = DecisionPlan {
        records,
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "synthetic".into(),
        }),
    };
    apply(state, &plan);
    let through = state.through();
    state.first_commits_mut().insert(id(n + 3), through);
}

/// The USD aggregate over `accounts` on 2026-11-15: its known subtotal and
/// each omitted component with its reason.
fn aggregate(
    state: &DomainState,
    accounts: &[u32],
) -> (Amount, Vec<(ComponentId, OmissionReasonV1)>) {
    let basis: ReadBasis = serde_json::from_value(json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": state.through(),
        "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"},
        "evaluation_instant": "2026-11-27T00:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap();
    let scope = AccountScope {
        accounts: vec![],
        components: accounts.iter().map(|n| component(*n)).collect(),
    };
    let response = PositionEngine::query(state, &basis, &scope).unwrap();
    let AggregateV1::KnownSubtotal { known, omitted, .. } = response.aggregate else {
        panic!("a known subtotal, not {:?}", response.aggregate)
    };
    let mut omitted: Vec<_> = omitted
        .into_iter()
        .map(|o| (o.component, o.reason))
        .collect();
    omitted.sort();
    (known.amount(), omitted)
}

#[test]
fn cur_023_1_exchange_control_excluded_from_wealth() {
    let (state, rows) = exchanging();
    let mut state = exchanged(&state, &usd_for_eur(&state, &rows));
    aliased(&mut state, A, "A-1", 7600);
    aliased(&mut state, E, "E-1", 7601);
    reported(&mut state, 7610, "A-1", usd_cents(90000));
    reported(&mut state, 7620, "E-1", eur_cents(9000));
    let usd = usd_cents(90000);

    let (known, omitted) = aggregate(&state, &[A, E]);
    assert_eq!(known, usd);
    assert_eq!(omitted, vec![(component(E), OmissionReasonV1::MissingRate)]);

    let (known, omitted) = aggregate(&state, &[A, E, XU, XE]);
    assert_eq!(known, usd);
    let mut expected = vec![
        (component(E), OmissionReasonV1::MissingRate),
        (component(XU), OmissionReasonV1::UnsupportedClass),
        (component(XE), OmissionReasonV1::UnsupportedClass),
    ];
    expected.sort();
    assert_eq!(omitted, expected);
}

#[test]
fn cur_023_2_quote_direction() {
    let (state, rows) = exchanging();
    let request = usd_for_eur(&state, &rows);
    let plan = FxEngine::recognize(&state, &request).unwrap();
    let exchange = record(&plan);
    let status = validated(exchange);
    assert_eq!(status.quote, quote());
    assert_eq!(status.exact, money_in(eur_cents(9000)));
    assert_eq!(exchange.posted, money_in(eur_cents(9000)));
    assert_eq!(status.remainder, money_in(eur_cents(0)));
    assert_eq!(exchange.recognition, request.terms.recognition_id);
}

#[test]
fn cur_023_2_reciprocal_quote_refused() {
    let (state, rows) = exchanging();
    // 1.111111 USD per EUR is the reciprocal direction for USD to EUR.
    let mut reciprocal = usd_for_eur(&state, &rows);
    rate(&mut reciprocal).quote.rate = Rate {
        per: unit_id(EUR),
        price: money_in(money(1_111_111, 6, 1)),
    };
    refused(&state, &reciprocal, "basis.quote.rate.per");
    // 0.9 EUR per USD with a destination of 111.11 EUR, the source divided
    // by the quote.
    let divided = exchange(&state, 7300, &rows.usd["exchange"], &rows.eur["reciprocal"]);
    assert_eq!(divided.destination.leg.movement, eur_cents(11111));
    refused(&state, &divided, "destination.leg.movement");
}

#[test]
fn cur_023_2_inconsistent_amount_refused() {
    let (state, rows) = exchanging();
    let mut request = exchange(
        &state,
        7300,
        &rows.usd["exchange"],
        &rows.eur["off-by-cent"],
    );
    assert_eq!(rate(&mut request).increment, money_in(eur_cents(1)));
    assert_eq!(request.destination.leg.movement, eur_cents(9001));
    refused(&state, &request, "destination.leg.movement");
}

#[test]
fn cur_023_2_quantization_within_increment() {
    let (state, rows) = exchanging();
    // 100.05 USD at 0.9 is exactly 90.045 EUR, which rounds half to even.
    let paid = &rows.usd["half-cent"];
    let ready = exchange(&state, 7300, paid, &rows.eur["half-cent"]);
    let plan = FxEngine::recognize(&state, &ready).unwrap();
    let exchange_record = record(&plan);
    assert_eq!(
        validated(exchange_record).exact,
        money_in(money(90_045, 3, EUR))
    );
    assert_eq!(exchange_record.posted, money_in(eur_cents(9004)));
    assert_eq!(
        validated(exchange_record).remainder,
        money_in(money(5, 3, EUR))
    );
    admit(&state, &planned(&state, &plan)).unwrap();
    refused(
        &state,
        &exchange(&state, 7300, paid, &rows.eur["half-cent-up"]),
        "destination.leg.movement",
    );

    // 100.00 USD at 0.9123 is 91.23 EUR; a 0.05 EUR increment gives 91.25.
    let mut nickel = exchange(&state, 7300, &rows.usd["nickel"], &rows.eur["nickel"]);
    rate(&mut nickel).quote.rate.price = money_in(money(9123, 4, EUR));
    rate(&mut nickel).increment = money_in(eur_cents(5));
    let plan = FxEngine::recognize(&state, &nickel).unwrap();
    let exchange_record = record(&plan);
    let status = validated(exchange_record);
    assert_eq!(status.exact, money_in(eur_cents(9123)));
    assert_eq!(exchange_record.posted, money_in(eur_cents(9125)));
    assert_eq!(status.remainder, money_in(eur_cents(-2)));
    assert_eq!(status.increment, money_in(eur_cents(5)));
    admit(&state, &planned(&state, &plan)).unwrap();

    // An increment finer than the cent is refused.
    let mut fine = usd_for_eur(&state, &rows);
    rate(&mut fine).increment = money_in(money(1, 3, EUR));
    refused(&state, &fine, ErrorClass::PrecisionOrOverflow);
}

/// An ordinary posted adoption of `binding` on A against expense account
/// 30, dated as its row, as adoption `n`.
fn ordinary(state: &DomainState, binding: &SourceFacetBindingV1, n: u32) -> ActivityRequestV1 {
    let mut request = posted(binding.clone(), n, 30);
    let day = investments::row_date(state, binding);
    request.legs[0].leg.effective = day.clone();
    request.legs[0].leg.posting = day.clone();
    let terms = request.terms_mut();
    terms.bookkeeping_date = day.clone();
    for posting in &mut terms.postings {
        posting.effective = day.clone();
        posting.posting = day.clone();
    }
    request
}

#[test]
fn cur_023_exchange_role_rules() {
    let (mut state, rows) = exchanging();
    // The catalog refuses an exchange-control account in a security or an
    // analytical unit, and takes one in each currency.
    let plan = InvestmentEngine::declare_security(&state, &investments::seca()).unwrap();
    commit_metadata(&mut state, &plan);
    let points = UnitDefinition {
        id: unit_id(7050),
        exponent: 0,
        native_code: "PTS".into(),
        kind: UnitKind::Analytical,
    };
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(7051),
            revision: RevisionV1::first(id(7051)),
            units: vec![points],
        }));
    let role = control(ControlRoleV1::ExchangeControl);
    for unit in [unit_id(investments::SECA_UNIT), unit_id(7050)] {
        let request = account(7040, unit, role.clone());
        refuses(CatalogEngine::set(&state, &request), "catalog.unit_id");
    }
    // It is an equity-class account.
    let mut asset = account(7040, unit_id(1), role.clone());
    asset.catalog.account_class = AccountClass::Asset;
    asset.catalog.normal_sign = NormalSign::Debit;
    refuses(CatalogEngine::set(&state, &asset), "catalog.account_class");
    assert!(CatalogEngine::set(&state, &account(7040, unit_id(1), role)).is_ok());

    // Activity adoption refuses a posting to XU, and takes the same row
    // against an expense account.
    let row = &rows.usd["refund"];
    let mut to_xu = ordinary(&state, row, 7500);
    to_xu.terms_mut().postings[1].account_id = account_id(XU);
    refuses(
        RecognitionEngine::adopt(&state, &to_xu),
        ErrorClass::UnsupportedVersion,
    );
    assert!(RecognitionEngine::adopt(&state, &ordinary(&state, row, 7500)).is_ok());

    // The exchange itself is ready.
    let request = usd_for_eur(&state, &rows);
    assert!(FxEngine::recognize(&state, &request).is_ok());

    // Two legs in one currency.
    let mut one_currency = exchange(&state, 7300, &rows.usd["exchange"], &rows.usd["refund"]);
    one_currency.destination.leg.account_id = account_id(A);
    refused(&state, &one_currency, "destination.leg.movement");
    // A positive source, or a negative destination.
    refused(
        &state,
        &exchange(&state, 7300, &rows.usd["refund"], &rows.eur["exchange"]),
        "source.leg.movement",
    );
    refused(
        &state,
        &exchange(&state, 7300, &rows.usd["exchange"], &rows.eur["refund"]),
        "destination.leg.movement",
    );
    // A leg on an internal account.
    let mut internal = request.clone();
    internal.source.leg.account_id = account_id(XU);
    refused(&state, &internal, "account_id");
    // An exchange-control account in the wrong currency, or an account that
    // is not exchange control.
    let mut swapped = request.clone();
    swapped.source_control = account_id(XE);
    swapped.destination_control = account_id(XU);
    refused(&state, &swapped, "source_control");
    let mut equity = request.clone();
    equity.source_control = account_id(50);
    equity.terms.postings[1].account_id = account_id(50);
    refused(&state, &equity, "source_control");

    // A fact another adoption already binds.
    let adoption =
        RecognitionEngine::adopt(&state, &ordinary(&state, &rows.usd["exchange"], 7500)).unwrap();
    let adopted = admit(&state, &planned(&state, &adoption)).unwrap();
    refused(&adopted, &usd_for_eur(&adopted, &rows), "sources");

    // An exchange ID that the event already uses: the event ID is checked
    // second, so the refusal names it.
    let mut reused = usd_for_eur(&state, &rows);
    reused.id = FxExchangeId::new(reused.event.id.uuid()).unwrap();
    let refusal = FxEngine::recognize(&state, &reused).unwrap_err();
    assert_eq!(refusal.field.as_ref().map(|f| f.as_str()), Some("event.id"));
    assert_eq!(
        refusal.affected_scope,
        vec![RecordId::from(reused.event.id)]
    );
    // A posting ID used twice: the shared entry check names the request's
    // own path to it.
    let mut twice = usd_for_eur(&state, &rows);
    let first = twice.terms.postings[0].id;
    twice.terms.postings[1].id = first;
    let refusal = FxEngine::recognize(&state, &twice).unwrap_err();
    assert_eq!(
        refusal.field.as_ref().map(|f| f.as_str()),
        Some("terms.postings")
    );

    // A leg at or before a supported opening's cutoff.
    let mut opened = state.clone();
    let opening = supported_opening(&mut opened);
    let plan = RecognitionEngine::adopt(&opened, &opening).unwrap();
    let opened = admit(&opened, &planned(&opened, &plan)).unwrap();
    assert!(FxEngine::recognize(&opened, &usd_for_eur(&opened, &rows)).is_ok());
    refused(
        &opened,
        &exchange(&opened, 7300, &rows.usd["early"], &rows.eur["early"]),
        ErrorClass::IncompleteBasis,
    );
}

/// The candidate commit of `plan` after `state`, with its exchange record
/// changed by `change`.
fn changed(
    state: &DomainState,
    plan: &DecisionPlan,
    change: &dyn Fn(&mut FxExchangeV1),
) -> admission::Candidate {
    let batch = AccountingAdapter::freeze(&plan.accounting, state).unwrap();
    let mut records = plan.records.clone();
    for r in &mut records {
        if let AuthoritativeRecordV1::FxExchange(x) = r {
            change(x);
        }
    }
    candidate(state, records, batch)
}

/// The validated status of `exchange`, to change.
fn validated_mut(exchange: &mut FxExchangeV1) -> &mut FxValidatedV1 {
    let FxStatusV1::Validated(status) = &mut *exchange.status else {
        panic!("a validated exchange")
    };
    status
}

#[test]
fn cur_023_replay_readmits_only_the_exact_exchange() {
    let (state, rows) = exchanging();
    let plan = FxEngine::recognize(&state, &usd_for_eur(&state, &rows)).unwrap();
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert!(next.records().contains_key(&id(7300)));

    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let changed = |change: &dyn Fn(&mut FxExchangeV1)| changed(&state, &plan, change);
    rejected(
        &state,
        &changed(&|x| validated_mut(x).quote.rate.price = money_in(money(91, 2, EUR))),
        "destination.leg.movement",
    );
    rejected(
        &state,
        &changed(&|x| validated_mut(x).exact = money_in(eur_cents(9001))),
        "records",
    );
    rejected(
        &state,
        &changed(&|x| validated_mut(x).remainder = money_in(eur_cents(1))),
        "records",
    );

    // A frozen entry that holds only one currency's postings.
    for unit in [unit_id(1), unit_id(EUR)] {
        let mut one_side = batch.clone();
        let FrozenNativeOperationV1::Entry(entry) = &mut one_side.operations[0] else {
            panic!("an entry")
        };
        entry.postings.retain(|p| p.unit.id == unit);
        rejected(
            &state,
            &candidate(&state, plan.records.clone(), rebound(one_side)),
            ErrorClass::InvalidReference,
        );
    }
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
fn cur_023_corrections_refuse_exchanges() {
    let (state, rows) = exchanging();
    let request = usd_for_eur(&state, &rows);
    let original = request.terms.recognition_id;
    let state = exchanged(&state, &request);
    let correction = reissued(&state, original, 7800);
    let policy = PolicyReferenceV1 {
        identity: id(104),
        version: 1,
    };
    let unsupported = |result: Result<_, EngineError>| {
        assert_eq!(result.err().unwrap().class, ErrorClass::UnsupportedVersion);
    };
    unsupported(CorrectionEngine::correct(&state, &correction).map(|_| ()));
    unsupported(CorrectionEngine::correct_durable(&state, id(7850), &correction).map(|_| ()));
    unsupported(
        CorrectionEngine::reinterpret(&state, id(7850), &correction, &policy, None).map(|_| ()),
    );
    let adoption = ordinary(&state, &rows.usd["refund"], 7700);
    unsupported(
        CorrectionEngine::replace_legs(&state, id(7850), &correction, &adoption).map(|_| ()),
    );

    // A segment replacement of A whose closure includes the exchange.
    let (mut state, rows) = exchanging();
    let opening = supported_opening(&mut state);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let state = exchanged(&state, &usd_for_eur(&state, &rows));
    let again = reissued(&state, original, 7800);
    let replacement = SegmentReplacementV1 {
        prior_segment: id(707),
        opening,
        approved_accounts: vec![account_id(A)],
        backfill: SegmentBackfillV1::Movements(MovementBackfillV1 {
            movements: vec![],
            transfers: vec![],
            reemissions: vec![ReemissionV1 {
                id: id(7860),
                original,
                replacement: again.replacement[0].clone(),
            }],
        }),
    };
    unsupported(SegmentEngine::replace(&state, &replacement).map(|_| ()));
}

/// The synthetic rates file: EUR to USD at 1.08, 1.10 and 1.12, and USD to
/// EUR at 0.9.
const RATES: &str = include_str!("../../../fixtures/fx/rates-2026-11.json");

/// `day` as a civil date.
fn civil(day: &str) -> Date {
    let TemporalValue::Date { civil, .. } = date(day) else {
        panic!("a date")
    };
    civil
}

/// `bytes` parsed by the rates profile, which names USD, EUR and `extra`,
/// as receipt `n` with rows from `n + 1` and the rates record `n + 90`.
fn rates_batch(
    bytes: &[u8],
    n: u32,
    extra: &[UnitDefinition],
) -> Result<CaptureBatch, EngineError> {
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(bytes).map_err(|_| EngineError::refused("contents"))?;
    let context = ImportContext {
        receipt_id: id(n),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-21T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-21T13:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..u32::try_from(rows.len()).unwrap())
            .map(|i| ImportRowIds {
                observation: id(n + 1 + 3 * i),
                product: id(n + 2 + 3 * i),
                facet: id(n + 3 + 3 * i),
            })
            .collect(),
    };
    let mut currencies = vec![investments::usd(), eur()];
    currencies.extend_from_slice(extra);
    let profile = RatesProfile {
        parser_version: "1".into(),
        currencies,
        rates: id(n + 90),
    };
    let input = BoundedEvidence::new("rates.json", bytes.to_vec(), context)?;
    FileParser::parse_rates(input, profile)
}

/// The plan that publishes `bytes` after `state` as receipt `n`.
fn rates_plan(
    state: &DomainState,
    bytes: &[u8],
    n: u32,
    extra: &[UnitDefinition],
) -> Result<DecisionPlan, EngineError> {
    let batch = ValidatedEvidenceBatchV1::new(rates_batch(bytes, n, extra)?)?;
    EvidenceEngine::publish(state, &batch)
}

/// `bytes` published after `state` as receipt `n` and admitted by replay.
fn rated(state: &DomainState, bytes: &[u8], n: u32) -> DomainState {
    let plan = rates_plan(state, bytes, n, &[]).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

/// The one rates record `plan` holds.
fn rates_of(plan: &DecisionPlan) -> &FxRatesV1 {
    let found: Vec<_> = plan
        .records
        .iter()
        .filter_map(|r| match r {
            AuthoritativeRecordV1::FxRates(x) => Some(x),
            _ => None,
        })
        .collect();
    let [rates] = found.as_slice() else {
        panic!("one rates record")
    };
    rates
}

#[test]
fn cur_023_rates_publish_and_replay() {
    let state = world();
    let plan = rates_plan(&state, RATES.as_bytes(), 8000, &[]).unwrap();
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    let record = rates_of(&plan);
    assert_eq!((record.id, record.receipt), (id(8090), id(8000)));
    let listed: Vec<_> = record
        .rates
        .iter()
        .map(|r| {
            (
                r.rate.per,
                r.rate.price.amount(),
                r.observed.clone(),
                r.venue.as_str(),
                r.precision,
            )
        })
        .collect();
    let rate =
        |base: u32, rate: Amount, day: &str| (unit_id(base), rate, date(day), "synthetic-bank", 4);
    assert_eq!(
        listed,
        vec![
            rate(EUR, money(108, 2, 1), "2026-11-05"),
            rate(EUR, money(110, 2, 1), "2026-11-10"),
            rate(EUR, money(112, 2, 1), "2026-11-20"),
            rate(1, money(9, 1, EUR), "2026-11-10"),
        ]
    );

    // Replay readmits the commit.
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(next.through().0, state.through().0 + 1);
    assert_eq!(
        next.records().get(&id(8090)),
        Some(&AuthoritativeRecordV1::FxRates(record.clone()))
    );

    // Replay refuses a commit whose record changes a rate, a day or a venue.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let changed = |change: &dyn Fn(&mut FxRateV1)| {
        let mut records = plan.records.clone();
        for r in &mut records {
            if let AuthoritativeRecordV1::FxRates(x) = r {
                change(&mut x.rates[1]);
            }
        }
        candidate(&state, records, batch.clone())
    };
    rejected(
        &state,
        &changed(&|r| r.rate.price = money_in(money(111, 2, 1))),
        "rates.rate",
    );
    rejected(
        &state,
        &changed(&|r| r.observed = date("2026-11-11")),
        "rates.rate",
    );
    rejected(
        &state,
        &changed(&|r| r.venue = "other-bank".into()),
        "rates.rate",
    );
    // The same receipt cannot publish again.
    refuses(rates_plan(&next, RATES.as_bytes(), 8000, &[]), "receipt.id");
}

#[test]
fn cur_023_rate_rows_refused() {
    let mut state = world();
    let seca = investments::seca();
    let plan = InvestmentEngine::declare_security(&state, &seca).unwrap();
    commit_metadata(&mut state, &plan);
    let original: serde_json::Value = serde_json::from_str(RATES).unwrap();
    assert!(rates_plan(&state, RATES.as_bytes(), 8000, &[]).is_ok());
    // The rates file with `change` made is refused, with `extra` units in
    // the profile, and state is unchanged.
    let refused = |change: &dyn Fn(&mut serde_json::Value), extra: &[UnitDefinition]| {
        let mut rows = original.clone();
        change(&mut rows);
        let bytes = serde_json::to_vec(&rows).unwrap();
        let before = (
            state.through(),
            state.domain_digest(),
            state.records().clone(),
        );
        let error = rates_plan(&state, &bytes, 8000, extra).err().unwrap();
        assert_eq!(
            (
                state.through(),
                state.domain_digest(),
                state.records().clone()
            ),
            before
        );
        error.class
    };
    let invalid = ErrorClass::InvalidReference;

    // A base equal to its quote.
    assert_eq!(
        refused(&|rows| rows[0]["quote"] = "EUR".into(), &[]),
        invalid
    );
    // A code the profile does not name, and one it names that the dataset
    // has not declared.
    assert_eq!(
        refused(&|rows| rows[0]["base"] = "GBP".into(), &[]),
        invalid
    );
    let gbp = UnitDefinition {
        id: unit_id(7060),
        exponent: 2,
        native_code: "GBP".into(),
        kind: UnitKind::Currency,
    };
    refused(&|rows| rows[0]["base"] = "GBP".into(), &[gbp]);
    // A security unit, whether the profile states its kind or calls it a
    // currency.
    let code = seca.unit.native_code.clone();
    let to_security = |rows: &mut serde_json::Value| rows[3]["quote"] = code.clone().into();
    assert_eq!(
        refused(&to_security, std::slice::from_ref(&seca.unit)),
        invalid
    );
    let mislabeled = UnitDefinition {
        kind: UnitKind::Currency,
        ..seca.unit.clone()
    };
    refused(&to_security, &[mislabeled]);
    // A rate of zero.
    assert_eq!(refused(&|rows| rows[0]["rate"] = "0".into(), &[]), invalid);
    // A rate of 1.12345 at precision 4.
    assert_eq!(
        refused(&|rows| rows[2]["rate"] = "1.12345".into(), &[]),
        ErrorClass::PrecisionOrOverflow
    );
    // A precision beyond 18.
    assert_eq!(
        refused(&|rows| rows[0]["precision"] = 19.into(), &[]),
        invalid
    );
    // A second EUR to USD row for 2026-11-10.
    let twice = |rows: &mut serde_json::Value| {
        let mut row = rows[1].clone();
        row["rate"] = "1.11".into();
        rows.as_array_mut().unwrap().push(row);
    };
    assert_eq!(refused(&twice, &[]), invalid);
}

#[test]
fn cur_023_rate_lookup_rules() {
    let (state, rows) = exchanging();
    let state = exchanged(&state, &usd_for_eur(&state, &rows));
    let lookup = |state: &DomainState, base: u32, quote: u32, day: &str| {
        FxEngine::rate(state, unit_id(base), unit_id(quote), civil(day))
            .unwrap()
            .map(|r| r.rate.price.amount())
    };
    // The exchange quoted 0.9 EUR per USD, which is not a rate.
    assert_eq!(lookup(&state, 1, EUR, "2026-11-30"), None);

    let state = rated(&state, RATES.as_bytes(), 8000);
    assert_eq!(lookup(&state, EUR, 1, "2026-11-12"), Some(money(110, 2, 1)));
    assert_eq!(lookup(&state, EUR, 1, "2026-11-04"), None);
    // USD to EUR is never 1.08 inverted, before or after its EUR to USD
    // rate is observed.
    assert_eq!(lookup(&state, 1, EUR, "2026-11-04"), None);
    assert_eq!(lookup(&state, 1, EUR, "2026-11-07"), None);
    assert_eq!(lookup(&state, 1, EUR, "2026-11-10"), Some(money(9, 1, EUR)));

    // A later commit reports EUR to USD at 1.11 on 2026-11-10, under
    // lower record IDs; on one day the later commit wins.
    let later = serde_json::json!([{
        "base": "EUR", "quote": "USD", "rate": "1.11", "observed": "2026-11-10",
        "venue": "synthetic-bank", "precision": 4
    }]);
    let state = rated(&state, &serde_json::to_vec(&later).unwrap(), 7900);
    assert_eq!(lookup(&state, EUR, 1, "2026-11-12"), Some(money(111, 2, 1)));
    // A later day still wins over a later commit.
    assert_eq!(lookup(&state, EUR, 1, "2026-11-20"), Some(money(112, 2, 1)));
}

/// The postings of `plan`'s recognition by account, each account once.
fn posted_by_account(plan: &DecisionPlan) -> BTreeMap<AccountId, Amount> {
    let recognition = only_recognition(plan);
    let mut found = BTreeMap::new();
    for p in &recognition.postings {
        let fresh = found.insert(p.account_id, p.amount);
        assert!(fresh.is_none(), "one posting per account");
    }
    found
}

/// `request` is ready and posts exactly `cents` hundredths on each account,
/// in USD on A, XU and FU and in EUR elsewhere; the C05 freeze and replay
/// agree. Returns its plan.
fn ready(state: &DomainState, request: &FxRequestV1, cents: &[(u32, i128)]) -> DecisionPlan {
    let unit = |account| {
        if [A, XU, FU].contains(&account) {
            1
        } else {
            EUR
        }
    };
    let expected: Vec<_> = cents
        .iter()
        .map(|&(a, c)| (a, money(c, 2, unit(a))))
        .collect();
    let expected = amounts(&expected);
    let plan = FxEngine::recognize(state, request).unwrap();
    assert_eq!(posted_by_account(&plan), expected);
    let batch = AccountingAdapter::freeze(&plan.accounting, state).unwrap();
    AccountingAdapter::validate_limits(&batch).unwrap();
    assert_eq!(entry_postings(&batch), expected);
    let next = admit(state, &planned(state, &plan)).unwrap();
    assert_eq!(balances(&next), expected);
    plan
}

/// Request 7300 of the USD row `paid` for the EUR row `received`, with a
/// 2.00 USD source fee and a 1.00 EUR destination fee when `fees` asks.
fn with_fees(
    state: &DomainState,
    rows: &Rows,
    paid: &str,
    received: &str,
    fees: (bool, bool),
) -> FxRequestV1 {
    let (source, destination) = (
        fees.0.then(|| usd_cents(200)),
        fees.1.then(|| eur_cents(100)),
    );
    charged(
        state,
        7300,
        &rows.usd[paid],
        &rows.eur[received],
        source,
        destination,
    )
}

#[test]
fn cur_023_3_source_fee_charged_once() {
    let (state, rows) = exchanging();
    let request = with_fees(&state, &rows, "source-fee", "exchange", (true, false));
    let cents = [(A, -10200), (XU, 10000), (FU, 200), (E, 9000), (XE, -9000)];
    let plan = ready(&state, &request, &cents);
    let exchange = record(&plan);
    assert_eq!(exchange.fees, request.fees);
    assert_eq!(exchange.posted, money_in(eur_cents(9000)));
    let status = validated(exchange);
    assert_eq!(status.exact, money_in(eur_cents(9000)));
    assert_eq!(status.remainder, money_in(eur_cents(0)));
}

#[test]
fn cur_023_3_destination_fee_charged_once() {
    let (state, rows) = exchanging();
    let request = with_fees(&state, &rows, "exchange", "destination-fee", (false, true));
    let cents = [(A, -10000), (XU, 10000), (E, 8900), (FE, 100), (XE, -9000)];
    let plan = ready(&state, &request, &cents);
    let exchange = record(&plan);
    assert_eq!(exchange.fees, request.fees);
    assert_eq!(exchange.posted, money_in(eur_cents(9000)));
    assert_eq!(validated(exchange).exact, money_in(eur_cents(9000)));
}

#[test]
fn cur_023_3_both_fees() {
    let (state, rows) = exchanging();
    let request = with_fees(&state, &rows, "source-fee", "destination-fee", (true, true));
    let cents = [
        (A, -10200),
        (XU, 10000),
        (FU, 200),
        (E, 8900),
        (FE, 100),
        (XE, -9000),
    ];
    // `ready` also checks that each account, each fee's included, takes one
    // posting.
    let plan = ready(&state, &request, &cents);
    assert_eq!(record(&plan).fees, request.fees);
}

#[test]
fn cur_023_3_no_rounding_plug() {
    let (state, rows) = exchanging();
    // 102.00 USD less 2.00 converts to 90.00 EUR, and 89.01 plus 1.00 is
    // 90.01: one cent off, so it is not a validated exchange.
    let off = with_fees(&state, &rows, "source-fee", "fee-plug", (true, true));
    assert_eq!(off.destination.leg.movement, eur_cents(8901));
    refused(&state, &off, "destination.leg.movement");
    // No plug posting rescues it, on the fee account or the control account.
    for account in [FE, XE] {
        let mut plugged = off.clone();
        let postings = &mut plugged.terms.postings;
        let xe = postings
            .iter_mut()
            .find(|p| p.account_id == account_id(XE))
            .unwrap();
        xe.amount = eur_cents(-9000);
        let plug = PostingV1 {
            id: id(7312),
            account_id: account_id(account),
            amount: eur_cents(-1),
            ..xe.clone()
        };
        postings.push(plug);
        refused(&state, &plugged, "destination.leg.movement");
    }

    // A source-side fee in EUR.
    let destination_only = with_fees(&state, &rows, "exchange", "destination-fee", (false, true));
    let mut euro_source = destination_only.clone();
    euro_source.fees.source = euro_source.fees.destination.take();
    refused(&state, &euro_source, "fees");
    // A zero fee, and a fee at least as large as its row.
    let source_only = with_fees(&state, &rows, "source-fee", "exchange", (true, false));
    for cents in [0, 10200, 10300] {
        let mut wrong = source_only.clone();
        wrong.fees.source.as_mut().unwrap().amount = money_in(usd_cents(cents));
        refused(&state, &wrong, "fees");
    }
    for cents in [8900, 9000] {
        let mut large = destination_only.clone();
        large.fees.destination.as_mut().unwrap().amount = money_in(eur_cents(cents));
        refused(&state, &large, "fees");
    }
    // A fee account that is not an expense account, or is one in the other
    // currency.
    for account in [XU, A, FE] {
        let mut elsewhere = source_only.clone();
        elsewhere.fees.source.as_mut().unwrap().account = account_id(account);
        refused(&state, &elsewhere, "fees");
    }
}

/// The exchange of 100.00 USD for the `mismatch` row's 91.00 EUR, which
/// the owner submits as unresolved with `quote`.
fn mismatch(state: &DomainState, rows: &Rows, quote: Option<FxQuoteV1>) -> FxRequestV1 {
    let mut request = exchange(state, 7300, &rows.usd["exchange"], &rows.eur["mismatch"]);
    request.basis = FxBasisV1::Unresolved(FxUnresolvedTermsV1 {
        quote,
        explanation: "synthetic bank applied a spread it did not state".into(),
    });
    request
}

/// The unresolved status of `exchange`.
fn unresolved(exchange: &mut FxExchangeV1) -> &mut FxUnresolvedV1 {
    let FxStatusV1::Unresolved(status) = &mut *exchange.status else {
        panic!("an unresolved exchange")
    };
    status
}

#[test]
fn cur_023_2_mismatch_kept_unresolved() {
    let (state, rows) = exchanging();
    let cents = [(A, -10000), (XU, 10000), (E, 9100), (XE, -9100)];
    let request = mismatch(&state, &rows, Some(quote()));
    let mut exchange = record(&ready(&state, &request, &cents)).clone();
    let none = FxFeesV1 {
        source: None,
        destination: None,
    };
    assert_eq!(exchange.fees, none);
    assert_eq!(exchange.posted, money_in(eur_cents(9100)));
    // The record claims no validated rate.
    let wire = serde_json::to_value(&exchange).unwrap();
    for key in ["quote", "increment", "exact", "remainder"] {
        assert!(wire.get(key).is_none());
    }
    let status = unresolved(&mut exchange);
    let stated = FxStatedQuoteV1 {
        quote: quote(),
        implied: money_in(eur_cents(9000)),
        difference: money_in(eur_cents(100)),
    };
    assert_eq!(status.stated, Some(stated.clone()));
    assert_eq!(
        status.explanation,
        "synthetic bank applied a spread it did not state"
    );

    // Without a quote it commits too, and its difference is unknown.
    let plan = ready(&state, &mismatch(&state, &rows, None), &cents);
    assert_eq!(unresolved(&mut record(&plan).clone()).stated, None);

    // An unresolved exchange posts its fees as a validated one does.
    let mut with_fee = with_fees(&state, &rows, "source-fee", "mismatch", (true, false));
    with_fee.basis = request.basis.clone();
    let cents = [(A, -10200), (XU, 10000), (FU, 200), (E, 9100), (XE, -9100)];
    let mut exchange = record(&ready(&state, &with_fee, &cents)).clone();
    assert_eq!(exchange.fees, with_fee.fees);
    assert_eq!(unresolved(&mut exchange).stated, Some(stated));
}

#[test]
fn cur_023_unresolved_needs_owner_choice() {
    let (state, rows) = exchanging();
    // The same amounts without the unresolved mode.
    refused(
        &state,
        &exchange(&state, 7300, &rows.usd["exchange"], &rows.eur["mismatch"]),
        "destination.leg.movement",
    );
    // An unresolved request with a blank or overlong explanation, or with a
    // stated quote in the reciprocal direction.
    for explanation in [String::new(), "   ".into(), "x".repeat(257)] {
        let mut request = mismatch(&state, &rows, Some(quote()));
        let FxBasisV1::Unresolved(terms) = &mut request.basis else {
            panic!("unresolved")
        };
        terms.explanation = explanation;
        refused(&state, &request, "basis.explanation");
    }
    let mut reciprocal = quote();
    reciprocal.rate = Rate {
        per: unit_id(EUR),
        price: money_in(money(1_111_111, 6, 1)),
    };
    refused(
        &state,
        &mismatch(&state, &rows, Some(reciprocal)),
        "basis.quote.rate.per",
    );

    // Replay derives the status again and refuses a record whose status,
    // implied amount, difference or fees changed.
    let plan = FxEngine::recognize(&state, &mismatch(&state, &rows, Some(quote()))).unwrap();
    admit(&state, &planned(&state, &plan)).unwrap();
    let stated = |x: &mut FxExchangeV1| unresolved(x).stated.as_mut().unwrap().clone();
    let difference = |x: &mut FxExchangeV1| {
        unresolved(x).stated = Some(FxStatedQuoteV1 {
            difference: money_in(eur_cents(0)),
            ..stated(x)
        });
    };
    let implied = |x: &mut FxExchangeV1| {
        unresolved(x).stated = Some(FxStatedQuoteV1 {
            implied: money_in(eur_cents(9100)),
            ..stated(x)
        });
    };
    let validated_status = |x: &mut FxExchangeV1| {
        *x.status = FxStatusV1::Validated(FxValidatedV1 {
            quote: quote(),
            increment: money_in(eur_cents(1)),
            exact: money_in(eur_cents(9000)),
            remainder: money_in(eur_cents(-100)),
        });
    };
    for (change, field) in [
        (&difference as &dyn Fn(&mut FxExchangeV1), "records"),
        (&implied, "records"),
        (&validated_status, "destination.leg.movement"),
    ] {
        rejected(&state, &changed(&state, &plan, change), field);
    }

    let fees = with_fees(&state, &rows, "source-fee", "destination-fee", (true, true));
    let plan = FxEngine::recognize(&state, &fees).unwrap();
    admit(&state, &planned(&state, &plan)).unwrap();
    let dropped = |x: &mut FxExchangeV1| x.fees.destination = None;
    let smaller = |x: &mut FxExchangeV1| {
        x.fees.source.as_mut().unwrap().amount = money_in(usd_cents(100));
    };
    let swapped =
        |x: &mut FxExchangeV1| std::mem::swap(&mut x.fees.source, &mut x.fees.destination);
    for (change, field) in [
        (&dropped as &dyn Fn(&mut FxExchangeV1), "recognition"),
        (&smaller, "destination.leg.movement"),
        (&swapped, "fees"),
    ] {
        rejected(&state, &changed(&state, &plan, change), field);
    }
}

/// Income accounts that fund U in USD and V in EUR.
const IU: u32 = 7080;
const IE: u32 = 7090;
/// Cash account U is A, in USD, and V is E, in EUR.
const U: u32 = A;
const V: u32 = E;

/// SECA as the valuation tests declare it, with exponent 0.
fn seca() -> SecurityDeclarationV1 {
    investments::declaration(SECA, "SCA", "SYN-0001", 0)
}

/// The header and the `code` rows of `csv`.
fn in_unit(csv: &str, code: &str) -> String {
    let mut lines = csv.lines();
    let mut kept = vec![lines.next().unwrap()];
    kept.extend(lines.filter(|line| line.split(',').nth(2) == Some(code)));
    kept.join("\n") + "\n"
}

/// `world()` with U at 1,000.00 USD, V at the EUR row `v` of
/// `fixtures/fx/valuation-cash.csv`, and position P holding 10 SECA on Q
/// on quantity basis 1, from a buy on 2026-11-03.
fn valuing(v: &str) -> DomainState {
    let mut state = world();
    let plan = InvestmentEngine::declare_security(&state, &seca()).unwrap();
    commit_metadata(&mut state, &plan);
    let seca_unit = unit_id(SECA_UNIT);
    for request in [
        account(Q, seca_unit, AccountOriginV1::External),
        account(K, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
        account(
            QUANTITY_CONTROL,
            seca_unit,
            control(ControlRoleV1::QuantityControl),
        ),
        account(IU, unit_id(1), control(ControlRoleV1::IncomeFlow)),
        account(IE, unit_id(EUR), control(ControlRoleV1::IncomeFlow)),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    let plan =
        InvestmentEngine::declare_position(&state, &investments::position(P, SECA, Q, K)).unwrap();
    commit_metadata(&mut state, &plan);
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let cash = include_str!("../../../fixtures/fx/valuation-cash.csv");
    let usd_rows = import(&mut state, &in_unit(cash, "USD"), investments::usd(), 9000);
    let eur_rows = import(&mut state, &in_unit(cash, "EUR"), eur(), 9050);
    let quantity = include_str!("../../../fixtures/investments/quantity/quantity-q.csv");
    let quantity = import(&mut state, quantity, seca().unit, 9100);

    let deposit = posted(usd_rows["cash-u"].clone(), 9200, IU);
    let plan = RecognitionEngine::adopt(&state, &deposit).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let mut deposit = posted(eur_rows[v].clone(), 9300, IE);
    deposit.legs[0].leg.account_id = account_id(V);
    deposit.terms_mut().postings[0].account_id = account_id(V);
    let plan = RecognitionEngine::adopt(&state, &deposit).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let buy = trade(
        &state,
        9400,
        TradeSideV1::Buy,
        None,
        Some(&quantity["buy"]),
        0,
    );
    traded(&state, &buy)
}

/// The synthetic price file `name` under `fixtures/fx`, a snapshot of Q in
/// `currency` captured as receipt `n`, published after `state` and
/// admitted. Its price is observation `n + 1`.
fn priced(state: &DomainState, name: &str, currency: UnitDefinition, n: u32) -> DomainState {
    let securities = [(SECA, "SYN-0001", seca().unit)];
    let batch = holdings_batch_in(&format!("fx/{name}"), n, n, currency, &securities);
    let batch = ValidatedEvidenceBatchV1::new(batch).unwrap();
    let plan = EvidenceEngine::publish(state, &batch).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

/// EUR to USD at 1.10, observed 2026-11-29.
const VALUATION_RATE: &str = include_str!("../../../fixtures/fx/valuation-rate.json");
/// The EUR price of SECA, 20.00 EUR observed 2026-11-28, published as
/// receipt 9500.
const EUR_PRICE: u32 = 9501;
/// The rate's observation when published as receipt 9800.
const RATE: u32 = 9801;

/// `accounts` valued in USD on 2026-11-30.
fn valued(state: &DomainState, accounts: &[u32]) -> AccountValuationV1 {
    let accounts: Vec<AccountId> = accounts.iter().map(|n| account_id(*n)).collect();
    ValuationEngine::value(state, &accounts, unit_id(1), civil("2026-11-30")).unwrap()
}

/// The converted value `value` with remainder `remainder`, both in USD,
/// at the rate observed as `rate` on 2026-11-29.
fn converted(value: Amount, remainder: Amount, rate: u32) -> Option<ConvertedValueV1> {
    Some(ConvertedValueV1 {
        value: money_in(value),
        remainder: money_in(remainder),
        rate: id(rate),
        observed: CivilDateV1(civil("2026-11-29")),
    })
}

/// Cash account `account` holding `balance` with `converted`.
fn cash(account: u32, balance: Amount, converted: Option<ConvertedValueV1>) -> CashValueV1 {
    CashValueV1 {
        account: account_id(account),
        balance: money_in(balance),
        converted,
    }
}

#[test]
fn cur_023_valuation_converts_other_currency_cash() {
    let state = rated(&valuing("cash-v"), VALUATION_RATE.as_bytes(), 9800);
    let valuation = valued(&state, &[U, V]);
    let ten = usd_cents(11_000);
    assert_eq!(
        valuation.cash,
        vec![
            cash(U, usd_cents(100_000), None),
            cash(V, eur_cents(10_000), converted(ten, usd_cents(0), RATE)),
        ]
    );
    assert_eq!(valuation.known, money_in(usd_cents(111_000)));
    assert!(valuation.unconverted.is_empty());

    // 100.01 EUR at 1.1234 is 112.351234 USD, rounded half to even to
    // 112.35 with remainder 0.001234.
    let mut rows: serde_json::Value = serde_json::from_str(VALUATION_RATE).unwrap();
    rows[0]["rate"] = "1.1234".into();
    let bytes = serde_json::to_vec(&rows).unwrap();
    let state = rated(&valuing("cash-v-odd"), &bytes, 9800);
    let valuation = valued(&state, &[U, V]);
    let rounded = converted(usd_cents(11_235), money(1234, 6, 1), RATE);
    assert_eq!(valuation.cash[1], cash(V, eur_cents(10_001), rounded));
    assert_eq!(valuation.known, money_in(usd_cents(111_235)));

    // An internal account is still refused.
    for internal in [XU, K] {
        let accounts = [account_id(U), account_id(internal)];
        let on = civil("2026-11-30");
        refuses(
            ValuationEngine::value(&state, &accounts, unit_id(1), on),
            "accounts",
        );
    }
}

#[test]
fn cur_023_valuation_missing_rate_leaves_cash_unknown() {
    // With no EUR to USD rate on or before the day, V has no converted
    // value and is listed apart; `known` is U alone.
    let unrated = valuing("cash-v");
    // A USD to EUR rate is never inverted, and a later EUR to USD rate is
    // not yet observed.
    let other = json!([
        {"base": "USD", "quote": "EUR", "rate": "0.9", "observed": "2026-11-29",
         "venue": "synthetic-bank", "precision": 4},
        {"base": "EUR", "quote": "USD", "rate": "1.10", "observed": "2026-12-01",
         "venue": "synthetic-bank", "precision": 4}
    ]);
    let reversed = rated(&unrated, &serde_json::to_vec(&other).unwrap(), 9800);
    for state in [&unrated, &reversed] {
        let valuation = valued(state, &[U, V]);
        assert_eq!(
            valuation.cash,
            vec![
                cash(U, usd_cents(100_000), None),
                cash(V, eur_cents(10_000), None),
            ]
        );
        assert_eq!(valuation.unconverted, vec![account_id(V)]);
        assert!(valuation.unknown.is_empty());
        assert_eq!(valuation.known, money_in(usd_cents(100_000)));
    }
}

/// `n` whole SECA.
fn whole(n: i128) -> Amount {
    Amount::new(n, 0, unit_id(SECA_UNIT)).unwrap()
}

/// P's value in `valuation`.
fn seca_value(valuation: &AccountValuationV1) -> HoldingValueV1 {
    let [p] = valuation.positions.as_slice() else {
        panic!("one position")
    };
    assert_eq!(
        (p.position, p.quantity.amount(), p.basis),
        (id(P), whole(10), 1)
    );
    p.value.clone()
}

/// SECA valued at 200.00 EUR from the EUR price, converted to 220.00 USD.
fn from_eur_price() -> HoldingValueV1 {
    HoldingValueV1::Computed(Box::new(ComputedValueV1 {
        value: money_in(eur_cents(20_000)),
        remainder: money_in(eur_cents(0)),
        price: id(EUR_PRICE),
        observed: CivilDateV1(civil("2026-11-28")),
        converted: converted(usd_cents(22_000), usd_cents(0), RATE),
    }))
}

#[test]
fn cur_023_valuation_converts_price_in_other_currency() {
    let state = rated(&valuing("cash-v"), VALUATION_RATE.as_bytes(), 9800);
    let state = priced(&state, "prices-eur-2026-11-28.json", eur(), 9500);
    let valuation = valued(&state, &[Q]);
    // 10 SECA at 20.00 EUR is 200.00 EUR, which converts to 220.00 USD.
    assert_eq!(seca_value(&valuation), from_eur_price());
    assert_eq!(valuation.known, money_in(usd_cents(22_000)));
    assert!(valuation.unknown.is_empty());
}

#[test]
fn cur_023_valuation_price_without_rate_is_unknown() {
    let state = priced(
        &valuing("cash-v"),
        "prices-eur-2026-11-28.json",
        eur(),
        9500,
    );
    let valuation = valued(&state, &[Q]);
    let missing = UnknownValueV1::MissingRate {
        price: id(EUR_PRICE),
    };
    assert_eq!(seca_value(&valuation), HoldingValueV1::Unknown(missing));
    assert_eq!(valuation.unknown, vec![id(P)]);
    assert_eq!(valuation.known, money_in(usd_cents(0)));
}

#[test]
fn cur_023_valuation_price_choice() {
    let state = rated(&valuing("cash-v"), VALUATION_RATE.as_bytes(), 9800);
    let usd = investments::usd();
    // 22.00 USD on 2026-11-20, then 20.00 EUR on 2026-11-28: the later EUR
    // price values SECA.
    let earlier = priced(&state, "prices-usd-2026-11-20.json", usd.clone(), 9600);
    let later = priced(&earlier, "prices-eur-2026-11-28.json", eur(), 9500);
    assert_eq!(seca_value(&valued(&later, &[Q])), from_eur_price());

    // 21.00 USD and 20.00 EUR both on 2026-11-28: the USD price values
    // SECA, though the EUR price's receipt commits later.
    let usd_day = priced(&state, "prices-usd-2026-11-28.json", usd, 9700);
    let both = priced(&usd_day, "prices-eur-2026-11-28.json", eur(), 9500);
    let usd_price = HoldingValueV1::Computed(Box::new(ComputedValueV1 {
        value: money_in(usd_cents(21_000)),
        remainder: money_in(usd_cents(0)),
        price: id(9701),
        observed: CivilDateV1(civil("2026-11-28")),
        converted: None,
    }));
    let valuation = valued(&both, &[Q]);
    assert_eq!(seca_value(&valuation), usd_price);
    assert_eq!(valuation.known, money_in(usd_cents(21_000)));
}

#[test]
fn cur_023_allocation_uses_converted_values() {
    let state = rated(&valuing("cash-v"), VALUATION_RATE.as_bytes(), 9800);
    let state = priced(&state, "prices-eur-2026-11-28.json", eur(), 9500);
    let valuation = valued(&state, &[U, V, Q]);
    // 1,000.00 USD on U, 110.00 USD from V and 220.00 USD from SECA.
    assert_eq!(valuation.known, money_in(usd_cents(133_000)));
    let allocation = ValuationEngine::allocation(&valuation).unwrap();
    // 220 of 1,330 is 16.54 percent, in hundredths of a percent.
    let share = ShareV1 {
        security: id(SECA),
        value: money_in(usd_cents(22_000)),
        share: Fraction::new(1654, 10_000).unwrap(),
    };
    assert_eq!(allocation.shares, vec![share]);
    assert!(allocation.unknown.is_empty());
}

/// Balances in hundredths by journal account and unit code.
type Ledger = BTreeMap<String, BTreeMap<String, i128>>;

const ORACLE: &str = include_str!("../../../tests/oracles/fx/expected.json");
const LEDGER_JOURNAL: &str = include_str!("../../../tests/oracles/fx/exchange.ledger");
const BEANCOUNT_JOURNAL: &str = include_str!("../../../tests/oracles/fx/exchange.beancount");

/// The journal account and unit code of each CUR-023 account, as
/// `tests/oracles/fx/README.md` maps them.
const JOURNAL_ACCOUNTS: [(u32, &str, &str); 6] = [
    (A, "Assets:Cash:A", "USD"),
    (E, "Assets:Cash:E", "EUR"),
    (XU, "Equity:ExchangeControl:XU", "USD"),
    (XE, "Equity:ExchangeControl:XE", "EUR"),
    (FU, "Expenses:Fees:FU", "USD"),
    (FE, "Expenses:Fees:FE", "EUR"),
];

/// The hundredths in `text`, a decimal with exactly two decimals.
fn hundredths(text: &str) -> Result<i128, String> {
    let (whole, fraction) = text
        .split_once('.')
        .ok_or_else(|| format!("no decimals in {text}"))?;
    if fraction.len() != 2 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("not two decimals: {text}"));
    }
    format!("{whole}{fraction}")
        .parse()
        .map_err(|_| format!("not a decimal: {text}"))
}

/// `balances` as expected.json states them: each account's hundredths per
/// unit code.
fn oracle_balances(balances: &serde_json::Value) -> Ledger {
    let mut found = Ledger::new();
    for (account, units) in balances.as_object().unwrap() {
        for (unit, value) in units.as_object().unwrap() {
            let cents = hundredths(value.as_str().unwrap()).unwrap();
            found
                .entry(account.clone())
                .or_default()
                .insert(unit.clone(), cents);
        }
    }
    found
}

/// One journal transaction: the case its header names, and each posting's
/// account, unit code and hundredths.
struct JournalTransaction {
    case: String,
    postings: Vec<(String, String, i128)>,
}

/// The transactions of `text`, a journal in the oracle fixtures' own
/// format: comment lines starting with `;`, Beancount `open` lines, a
/// header `DATE * NAME` per transaction and indented postings of exactly an
/// account, an amount and a unit. Any other line is an error, so a posting
/// with a price, a cost or an elided amount is refused rather than read.
fn journal(text: &str) -> Result<Vec<JournalTransaction>, String> {
    let mut transactions: Vec<JournalTransaction> = vec![];
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        let words: Vec<_> = trimmed.split_whitespace().collect();
        if line.starts_with(char::is_whitespace) {
            if trimmed.contains('@') {
                return Err(format!("a priced posting: {trimmed}"));
            }
            let [account, amount, unit] = words.as_slice() else {
                return Err(format!("not account, amount and unit: {trimmed}"));
            };
            let transaction = transactions
                .last_mut()
                .ok_or_else(|| format!("a posting before any header: {trimmed}"))?;
            let posting = (account.to_string(), unit.to_string(), hundredths(amount)?);
            transaction.postings.push(posting);
            continue;
        }
        let date = words[0];
        if date.len() != 10 || !date.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(format!("not a dated line: {trimmed}"));
        }
        match words.get(1) {
            Some(&"open") if words.len() == 4 => {}
            Some(&"*") if words.len() == 3 => transactions.push(JournalTransaction {
                case: words[2].trim_matches('"').to_string(),
                postings: vec![],
            }),
            _ => return Err(format!("not an open or a transaction: {trimmed}")),
        }
    }
    Ok(transactions)
}

/// Each posting of `postings` added to `into`.
fn add_postings(into: &mut Ledger, postings: &[(String, String, i128)]) {
    for (account, unit, cents) in postings {
        let total = into
            .entry(account.clone())
            .or_default()
            .entry(unit.clone())
            .or_default();
        *total += cents;
    }
}

/// The balances each case of `text` produces, and those of the whole
/// journal.
fn journal_balances(text: &str) -> Result<(BTreeMap<String, Ledger>, Ledger), String> {
    let mut cases = BTreeMap::new();
    let mut whole = Ledger::new();
    for transaction in journal(text)? {
        let case: &mut Ledger = cases.entry(transaction.case).or_default();
        add_postings(case, &transaction.postings);
        add_postings(&mut whole, &transaction.postings);
    }
    Ok((cases, whole))
}

/// `balances` by journal account and unit code, in hundredths.
fn in_journal_terms(balances: &BTreeMap<AccountId, Amount>) -> Ledger {
    let mut found = Ledger::new();
    for (account, amount) in balances {
        let (_, name, unit) = JOURNAL_ACCOUNTS
            .iter()
            .find(|(n, _, _)| account_id(*n) == *account)
            .expect("a journal account");
        let expected_unit = if *unit == "USD" { 1 } else { EUR };
        assert_eq!(amount.unit_id(), unit_id(expected_unit));
        let cents = amount.coefficient_at(2).unwrap();
        found
            .entry((*name).to_string())
            .or_default()
            .insert((*unit).to_string(), cents);
    }
    found
}

/// The engine request for each oracle case.
fn oracle_requests(state: &DomainState, rows: &Rows) -> BTreeMap<&'static str, FxRequestV1> {
    BTreeMap::from([
        ("validated", usd_for_eur(state, rows)),
        (
            "half-cent",
            exchange(state, 7300, &rows.usd["half-cent"], &rows.eur["half-cent"]),
        ),
        (
            "source-fee",
            with_fees(state, rows, "source-fee", "exchange", (true, false)),
        ),
        (
            "destination-fee",
            with_fees(state, rows, "exchange", "destination-fee", (false, true)),
        ),
        ("unresolved", mismatch(state, rows, Some(quote()))),
    ])
}

#[test]
fn cur_023_oracle_fixtures_match_engine() {
    let oracle: serde_json::Value = serde_json::from_str(ORACLE).unwrap();
    let expected: BTreeMap<String, Ledger> = oracle["cases"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(case, balances)| (case.clone(), oracle_balances(balances)))
        .collect();
    let after_journal = oracle_balances(&oracle["after_journal"]);

    // The engine plans, freezes and admits each case with expected.json's
    // balances.
    let (state, rows) = exchanging();
    let requests = oracle_requests(&state, &rows);
    assert_eq!(
        requests
            .keys()
            .map(|k| (*k).to_string())
            .collect::<Vec<_>>(),
        expected.keys().cloned().collect::<Vec<_>>()
    );
    for (case, request) in &requests {
        let plan = FxEngine::recognize(&state, request).unwrap();
        let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
        AccountingAdapter::validate_limits(&batch).unwrap();
        let next = admit(&state, &planned(&state, &plan)).unwrap();
        assert_eq!(entry_postings(&batch), balances(&next), "{case}");
        assert_eq!(
            in_journal_terms(&balances(&next)),
            expected[*case],
            "{case}"
        );
    }

    // Both journals' postings sum to the same balances, case by case and
    // over the whole journal.
    for text in [LEDGER_JOURNAL, BEANCOUNT_JOURNAL] {
        let (cases, whole) = journal_balances(text).unwrap();
        assert_eq!(cases, expected);
        assert_eq!(whole, after_journal);

        // One changed amount no longer matches.
        let changed = text.replacen("-100.05 USD", "-100.06 USD", 1);
        assert_ne!(changed, text);
        let (cases, whole) = journal_balances(&changed).unwrap();
        assert_ne!(cases, expected);
        assert_ne!(whole, after_journal);

        // The journals need no price.
        assert!(!text.contains('@'));
        let transactions = journal(text).unwrap();
        assert_eq!(transactions.len(), 5);
        for transaction in &transactions {
            let mut sums: BTreeMap<&str, i128> = BTreeMap::new();
            for (_, unit, cents) in &transaction.postings {
                *sums.entry(unit.as_str()).or_default() += cents;
            }
            // Each exchange posts in both currencies, each summing to zero.
            let units: Vec<_> = sums.keys().copied().collect();
            assert_eq!(units, ["EUR", "USD"], "{}", transaction.case);
            assert!(sums.values().all(|s| *s == 0), "{}", transaction.case);
        }

        // The reader refuses a price, at either spelling, and a posting
        // whose amount a tool would infer.
        let line = "Assets:Cash:E                         90.00 EUR";
        assert!(text.contains(line));
        for (altered, refusal) in [
            (format!("{line} @ 1.111111 USD"), "a priced posting"),
            (format!("{line} @@ 100.00 USD"), "a priced posting"),
            ("Assets:Cash:E".to_string(), "not account, amount and unit"),
        ] {
            let Err(error) = journal(&text.replacen(line, &altered, 1)) else {
                panic!("accepted {altered}")
            };
            assert!(error.starts_with(refusal), "{error}");
        }
    }
}

// The household of the conversion tests: in USD on 2026-11-30, evaluated at
// 2026-11-30T12:00Z. Checking A reports 1,000.00 USD, savings S 250.00 USD
// and EU, account E, a EUR balance, each as of 2026-11-10 from S1. Rates come
// from connection 102, whose threshold, when set, is 7 days. A threshold must
// name a connection the state knows, so a test adopts it after the first
// rates receipt.

/// Savings account S, in USD.
const S: u32 = 7040;
/// Card C, a liability in EUR.
const C: u32 = 7080;
/// The rates connection.
const RATES_CONNECTION: u32 = 102;
const WEEK: u64 = 7 * 24 * 60 * 60;

/// Declare external account `n` of `class` in `unit` with the S1 alias
/// `alias`.
fn declared(state: &mut DomainState, n: u32, unit: u32, class: AccountClass, alias: &str) {
    let mut request = account(n, unit_id(unit), AccountOriginV1::External);
    request.catalog.account_class = class;
    if class == AccountClass::Liability {
        request.catalog.normal_sign = NormalSign::Credit;
    }
    request.catalog.aliases = vec![SourceAliasV1 {
        source: s1(),
        original_id: alias.into(),
    }];
    let plan = CatalogEngine::set(state, &request).unwrap();
    commit_metadata(state, &plan);
}

/// `state` with checking A at 1,000.00 USD, savings S at 250.00 USD and EU
/// at `eu` reported.
fn household(mut state: DomainState, eu: Amount) -> DomainState {
    aliased(&mut state, A, "A-1", 7700);
    aliased(&mut state, E, "E-1", 7701);
    declared(&mut state, S, 1, AccountClass::Asset, "S-1");
    reported(&mut state, 7710, "A-1", usd_cents(100_000));
    reported(&mut state, 7720, "S-1", usd_cents(25_000));
    reported(&mut state, 7730, "E-1", eu);
    state
}

/// A rates file of one row per `(base, quote, rate, observed, precision)`
/// from `synthetic-bank`.
fn rates_file(rows: &[(&str, &str, &str, &str, u8)]) -> Vec<u8> {
    let rows: Vec<_> = rows
        .iter()
        .map(|(base, quote, rate, observed, precision)| {
            json!({
                "base": base, "quote": quote, "rate": rate, "observed": observed,
                "venue": "synthetic-bank", "precision": precision
            })
        })
        .collect();
    serde_json::to_vec(&rows).unwrap()
}

/// `state` with one EUR to USD rate of `rate` observed on `day` published as
/// receipt `n`, whose one row is observation `n + 1`.
fn eur_rate(state: &DomainState, rate: &str, day: &str, n: u32) -> DomainState {
    rated(state, &rates_file(&[("EUR", "USD", rate, day, 4)]), n)
}

/// A policy change to `value` at `state`'s commit.
fn change<T>(state: &DomainState, value: SourceValue<T>) -> Option<PolicyChangeV1<T>> {
    let basis = serde_json::from_value(json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": state.through(),
        "effective_scope": {"start": null, "end": null, "basis": "Effective"},
        "evaluation_instant": "2026-11-27T00:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap();
    Some(PolicyChangeV1 { value, basis })
}

/// Commit policy family 104's first revision, effective from 2026-11-01,
/// with `set` applied to a request that changes nothing.
fn adopt(state: &mut DomainState, set: impl FnOnce(&DomainState, &mut SetDatasetPolicyV1)) {
    let mut request = SetDatasetPolicyV1 {
        policy_id: id(104),
        prior_version: None,
        effective_scope: serde_json::from_value(
            json!({"start": "2026-11-01", "end": null, "basis": "Effective"}),
        )
        .unwrap(),
        ownership_perimeter: None,
        source_priority: None,
        freshness_thresholds: None,
        reporting_currency: None,
    };
    set(state, &mut request);
    let plan = PolicyEngine::set(state, &request).unwrap();
    apply(state, &plan);
}

/// Adopt a 7-day threshold for the rates connection, which a published
/// rates receipt names.
fn weekly(state: &mut DomainState) {
    adopt(state, |state, r| {
        r.freshness_thresholds = change(
            state,
            SourceValue::Known(vec![FreshnessThresholdV1 {
                source: FreshnessSourceV1::Connection(id(RATES_CONNECTION)),
                seconds: Seconds(WEEK),
            }]),
        );
    });
}

/// The read basis at `through` for 2026-11-30, evaluated at
/// 2026-11-30T12:00Z.
fn on_30th(through: CommitSeq) -> ReadBasis {
    on(through, "2026-11-30")
}

/// The read basis at `through` for `day`, evaluated at 2026-11-30T12:00Z.
fn on(through: CommitSeq, day: &str) -> ReadBasis {
    serde_json::from_value(json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": through,
        "effective_scope": {"start": null, "end": day, "basis": "Effective"},
        "evaluation_instant": "2026-11-30T12:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

/// The position of `accounts` at `state`'s commit on 2026-11-30.
fn position(state: &DomainState, accounts: &[u32]) -> PositionResponseV1 {
    position_on(state, accounts, "2026-11-30")
}

/// The position of `accounts` at `state`'s commit on `day`.
fn position_on(state: &DomainState, accounts: &[u32], day: &str) -> PositionResponseV1 {
    let scope = AccountScope {
        accounts: vec![],
        components: accounts.iter().map(|n| component(*n)).collect(),
    };
    PositionEngine::query(state, &on(state.through(), day), &scope).unwrap()
}

const HOUSEHOLD: &[u32] = &[A, S, E];

/// An omitted component, its reason and its amount in its own unit.
type Omission = (ComponentId, OmissionReasonV1, SourceValue<Amount>);

/// The known subtotal and each omission.
fn omissions(aggregate: &AggregateV1) -> (Amount, Vec<Omission>) {
    let AggregateV1::KnownSubtotal {
        known,
        omitted,
        obstructions,
    } = aggregate
    else {
        panic!("a known subtotal, not {aggregate:?}")
    };
    let mut reasons: Vec<AggregateObstructionV1> =
        omitted.iter().map(|o| o.reason.into()).collect();
    reasons.dedup();
    assert_eq!(obstructions, &reasons);
    (
        known.amount(),
        omitted
            .iter()
            .map(|o| (o.component, o.reason, o.amount.clone()))
            .collect(),
    )
}

fn exact(aggregate: &AggregateV1) -> Amount {
    let AggregateV1::Exact(total) = aggregate else {
        panic!("an exact total, not {aggregate:?}")
    };
    total.amount()
}

/// EU's conversion of `eu` with the EUR to USD rate `rate` of receipt `n`
/// observed on `day`.
fn conversion(
    eu: Amount,
    n: u32,
    rate: Amount,
    day: &str,
    status: FreshnessStatus,
    threshold: u64,
    converted: Option<Amount>,
) -> ConversionV1 {
    ConversionV1 {
        component: component(E),
        amount: money_in(eu),
        observation: id(n + 1),
        rate: Rate {
            per: eu.unit_id(),
            price: money_in(rate),
        },
        observed: date(day),
        status,
        threshold_seconds: Seconds(threshold),
        converted: converted.map(money_in),
    }
}

#[test]
fn cur_023_4_fresh_rate_converts() {
    let state = household(world(), eur_cents(10_000));
    let mut state = eur_rate(&state, "1.10", "2026-11-29", 8000);
    weekly(&mut state);
    let response = position(&state, HOUSEHOLD);
    assert_eq!(exact(&response.aggregate), usd_cents(136_000));
    assert_eq!(
        response.conversions,
        vec![conversion(
            eur_cents(10_000),
            8000,
            money(110, 2, 1),
            "2026-11-29",
            FreshnessStatus::Fresh,
            WEEK,
            Some(usd_cents(11_000)),
        )]
    );
}

#[test]
fn cur_023_4_missing_rate_stays_unconverted() {
    let state = household(world(), eur_cents(10_000));
    // Only the reverse pair has a rate, and it is never inverted.
    let usd_to_eur = rates_file(&[("USD", "EUR", "0.9", "2026-11-29", 4)]);
    let mut state = rated(&state, &usd_to_eur, 8000);
    weekly(&mut state);
    let response = position(&state, HOUSEHOLD);
    assert_eq!(
        omissions(&response.aggregate),
        (
            usd_cents(125_000),
            vec![(
                component(E),
                OmissionReasonV1::MissingRate,
                SourceValue::Known(eur_cents(10_000))
            )]
        )
    );
    assert!(response.conversions.is_empty());
}

#[test]
fn cur_023_4_stale_rate_labeled_unconverted() {
    let eu = eur_cents(10_000);
    let rated_on_1st = |state: &DomainState| eur_rate(state, "1.10", "2026-11-01", 8000);
    let unassessed = rated_on_1st(&household(world(), eu));
    let mut stale = unassessed.clone();
    weekly(&mut stale);

    let response = position(&stale, HOUSEHOLD);
    assert_eq!(
        omissions(&response.aggregate),
        (
            usd_cents(125_000),
            vec![(
                component(E),
                OmissionReasonV1::StaleRate,
                SourceValue::Known(eu)
            )]
        )
    );
    let rate = money(110, 2, 1);
    let day = "2026-11-01";
    assert_eq!(
        response.conversions,
        vec![conversion(
            eu,
            8000,
            rate,
            day,
            FreshnessStatus::Stale,
            WEEK,
            None
        )]
    );

    // With no threshold set, the same rate converts.
    let response = position(&unassessed, HOUSEHOLD);
    assert_eq!(exact(&response.aggregate), usd_cents(136_000));
    assert_eq!(
        response.conversions,
        vec![conversion(
            eu,
            8000,
            rate,
            day,
            FreshnessStatus::NotAssessed,
            0,
            Some(usd_cents(11_000))
        )]
    );

    // An unknown threshold setting leaves the rate's freshness unknown, so
    // it does not convert either.
    let mut state = household(world(), eu);
    adopt(&mut state, |state, r| {
        r.freshness_thresholds = change(state, SourceValue::Unknown);
    });
    let unknown = eur_rate(&state, "1.10", "2026-11-29", 8000);
    let response = position(&unknown, HOUSEHOLD);
    assert_eq!(
        omissions(&response.aggregate).1[0].1,
        OmissionReasonV1::StaleRate
    );
    assert_eq!(response.conversions[0].status, FreshnessStatus::Unknown);
    assert_eq!(response.conversions[0].converted, None);
}

#[test]
fn cur_023_4_future_rate_cannot_answer_old_basis() {
    let state = household(world(), eur_cents(10_000));
    let missing = |response: &PositionResponseV1| {
        let (known, omitted) = omissions(&response.aggregate);
        assert_eq!(known, usd_cents(125_000));
        assert_eq!(omitted.len(), 1);
        assert_eq!(
            (omitted[0].0, omitted[0].1),
            (component(E), OmissionReasonV1::MissingRate)
        );
        assert!(response.conversions.is_empty());
    };
    // A rate observed after the requested date never answers it.
    let mut before = eur_rate(&state, "1.12", "2026-12-05", 8000);
    weekly(&mut before);
    missing(&position(&before, HOUSEHOLD));

    // The 2026-11-29 rate converts at the commit that publishes it.
    let after = eur_rate(&before, "1.10", "2026-11-29", 8100);
    assert_eq!(
        exact(&position(&after, HOUSEHOLD).aggregate),
        usd_cents(136_000)
    );
    // The commit before it, replayed and queried at its own commit, has no
    // rate for 2026-11-30, and the later state refuses that basis.
    missing(&position(&before, HOUSEHOLD));
    let scope = AccountScope {
        accounts: vec![],
        components: HOUSEHOLD.iter().map(|n| component(*n)).collect(),
    };
    let refused = PositionEngine::query(&after, &on_30th(before.through()), &scope).unwrap_err();
    assert_eq!(refused.class, ErrorClass::StaleBasis);
}

#[test]
fn cur_023_exchange_quote_never_converts() {
    let (state, rows) = exchanging();
    let state = exchanged(&state, &usd_for_eur(&state, &rows));
    let response = position(&household(state, eur_cents(10_000)), HOUSEHOLD);
    let (known, omitted) = omissions(&response.aggregate);
    assert_eq!(known, usd_cents(125_000));
    assert_eq!(
        omitted,
        vec![(
            component(E),
            OmissionReasonV1::MissingRate,
            SourceValue::Known(eur_cents(10_000))
        )]
    );
    assert!(response.conversions.is_empty());
}

#[test]
fn cur_023_converted_share_is_exact() {
    let eu = eur_cents(10_001);
    let mut state = household(world(), eu);
    adopt(&mut state, |state, r| {
        let share = |n: u32, denominator: i64| OwnershipV1 {
            account_id: account_id(n),
            share: Fraction::new(1, denominator).unwrap(),
        };
        let perimeter = vec![share(A, 1), share(S, 1), share(E, 2)];
        r.ownership_perimeter = change(state, SourceValue::Known(perimeter));
    });
    let converts = eur_rate(&state, "1.10", "2026-11-29", 8000);
    let response = position(&converts, HOUSEHOLD);
    // 100.01 EUR at 1.10 is 110.011 USD, and half of it is 55.0055 USD.
    assert_eq!(exact(&response.aggregate), money(13_050_055, 4, 1));
    assert_eq!(
        response.conversions[0].converted,
        Some(money_in(money(110_011, 3, 1)))
    );

    // 100.01 EUR at 1.100000000000000001 needs a scale of 20.
    let file = rates_file(&[("EUR", "USD", "1.100000000000000001", "2026-11-29", 18)]);
    let response = position(&rated(&state, &file, 8000), HOUSEHOLD);
    assert_eq!(
        omissions(&response.aggregate),
        (
            usd_cents(125_000),
            vec![(
                component(E),
                OmissionReasonV1::InexactConversion,
                SourceValue::Known(eu)
            )]
        )
    );
    assert_eq!(response.conversions[0].status, FreshnessStatus::NotAssessed);
    assert_eq!(response.conversions[0].converted, None);
}

#[test]
fn cur_023_liability_in_other_currency_subtracts() {
    let mut state = household(world(), eur_cents(10_000));
    declared(&mut state, C, EUR, AccountClass::Liability, "C-1");
    reported(&mut state, 7740, "C-1", eur_cents(5_000));
    let mut state = eur_rate(&state, "1.10", "2026-11-29", 8000);
    weekly(&mut state);
    let response = position(&state, &[A, S, C]);
    // 1,250.00 USD less the 55.00 USD the card owes.
    assert_eq!(exact(&response.aggregate), usd_cents(119_500));
    let [card] = response.conversions.as_slice() else {
        panic!("one conversion")
    };
    assert_eq!(
        (card.component, card.amount, card.converted),
        (
            component(C),
            money_in(money(50, 0, EUR)),
            Some(money_in(money(55, 0, 1)))
        )
    );
}

#[test]
fn cur_023_transfer_in_other_currency_stays_unknown() {
    let state = household(world(), eur_cents(10_000));
    let mut state = eur_rate(&state, "1.10", "2026-11-29", 8000);
    // EU, which converts, sends 100.00 EUR on 2026-11-12, and checking A
    // receives 108.00 USD. S1 reports A's receipt as row 7753 on
    // 2026-11-10, so A's balance that day holds it. EU's balance does not
    // show whether it holds its leg.
    let leg = |n: u32, account: u32, movement: Amount, allocations| {
        AuthoritativeRecordV1::FinancialLeg(FinancialLegV1 {
            id: id::<LegId>(n),
            event_id: id(7759),
            account_id: account_id(account),
            movement,
            allocations,
            effective: date("2026-11-12"),
            posting: date("2026-11-12"),
        })
    };
    let row = vec![
        AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
            id: id(7753),
            revision: RevisionV1::first(id(7753)),
            source: s1(),
            original_ids: vec!["row:7753".into()],
            sanitized_representation: "synthetic".into(),
            reported_fields: vec![],
            temporal: date("2026-11-10"),
            semantic_kind: ObservationKind::Movement,
            tombstone_of: None,
            content_digest: Digest([0; 32]),
        }),
        AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(7754),
            product: ParseProductV1 {
                source_version_id: id(7753),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![MovementFacetV1 {
                    lineage_key: id(7755),
                    kind: ObservationKind::Movement,
                    amount: SourceValue::Known(usd_cents(10_800)),
                    temporal: date("2026-11-10"),
                }],
            },
            balance_kinds: vec![],
        }),
    ];
    let line = EvidenceAllocationV1 {
        observation: id(7753),
        facet: id(7755),
        amount: usd_cents(10_800),
    };
    let transfer = AssociationRevisionV1 {
        id: id(7752),
        revision: RevisionV1::first(id(7752)),
        kind: RelationshipKind::Transfer,
        legs: vec![id::<LegId>(7750), id::<LegId>(7751)],
        allocations: vec![],
        captured_allocations: vec![],
        recognitions: vec![],
        residuals: vec![],
        superseded_adoptions: vec![],
        survivor: None,
        retired_recognitions: vec![],
        interpretation: interpretation(),
        governing_policy: PolicyReferenceV1 {
            identity: id(104),
            version: 1,
        },
    };
    let plan = DecisionPlan {
        records: [
            row,
            vec![
                leg(7750, E, eur_cents(-10_000), vec![]),
                leg(7751, A, usd_cents(10_800), vec![line]),
                AuthoritativeRecordV1::AssociationRevision(transfer),
            ],
        ]
        .concat(),
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "synthetic".into(),
        }),
    };
    apply(&mut state, &plan);
    // The EUR leg's counted amount is EU's converted balance, not the USD
    // receipt, so the transfer's adjustment is unknown (ruling G8 on #32).
    let response = position(&state, &[A, E]);
    let AggregateV1::Indeterminate { obstructions, .. } = &response.aggregate else {
        panic!("indeterminate, not {:?}", response.aggregate)
    };
    assert_eq!(
        obstructions,
        &vec![AggregateObstructionV1::TransferMembership]
    );
    assert_eq!(response.conversions.len(), 1);

    // With EU owned one half, the transfer crosses the household boundary.
    // A's balance holds it and EU's may not, so the funds are not known to
    // be in flight: EU counts the pair and the position does not list it.
    adopt(&mut state, |state, r| {
        let share = |n: u32, denominator: i64| OwnershipV1 {
            account_id: account_id(n),
            share: Fraction::new(1, denominator).unwrap(),
        };
        let perimeter = vec![share(A, 1), share(S, 1), share(E, 2)];
        r.ownership_perimeter = change(state, SourceValue::Known(perimeter));
    });
    let response = position(&state, &[A, E]);
    assert!(response.ownership_effects.is_empty());
    let counts: Vec<_> = response
        .unlisted
        .iter()
        .map(|u| (u.component, u.ownership_effects))
        .collect();
    assert_eq!(counts, vec![(component(A), 0), (component(E), 1)]);

    // The history listing returns the pair, and what the household gained
    // or lost is unknown for the same reason.
    let filter = HistoryFilterV1 {
        listing: HistoryListingV1::OwnershipEffects,
        accounts: vec![],
        components: vec![component(A), component(E)],
        parties: vec![],
        categories: vec![],
        tags: vec![],
        dates: DateScope {
            start: None,
            end: Some(civil("2026-11-30")),
            basis: DateBasis::Effective,
        },
        page_cursor: None,
    };
    let basis = on(state.through(), "2026-11-30");
    let [effect] = HistoryEngine::query(&state, &basis, &filter)
        .unwrap()
        .ownership_effects
        .try_into()
        .unwrap();
    assert_eq!(
        (effect.sending, effect.receiving, effect.household_change),
        (component(E), component(A), SourceValue::Unknown)
    );
}

#[test]
fn cur_023_explanation_names_the_rate() {
    let state = household(world(), eur_cents(10_000));
    let explain = |state: &DomainState| {
        PositionEngine::explain(state, &on_30th(state.through()), component(E)).unwrap()
    };
    let converts = |explanation: &ExplanationV1, rate: RecordId| {
        explanation.edges.iter().any(|e| {
            (e.from, e.to, e.relationship)
                == (
                    rate,
                    RecordId::from(component(E)),
                    ExplanationRelationshipV1::Converts,
                )
        })
    };
    let mut fresh = eur_rate(&state, "1.10", "2026-11-29", 8000);
    weekly(&mut fresh);
    let explanation = explain(&fresh);
    let node = explanation.nodes.iter().find(|n| n.id == id(8001)).unwrap();
    assert_eq!(node.kind, ExplanationNodeKindV1::Evidence);
    assert_eq!(node.summary, "rate observed 2026-11-29");
    assert!(converts(&explanation, id(8001)));

    // A stale rate is named, but it converts nothing.
    let mut stale = eur_rate(&state, "1.10", "2026-11-01", 8000);
    weekly(&mut stale);
    let explanation = explain(&stale);
    assert!(explanation.nodes.iter().any(|n| n.id == id(8001)));
    assert!(!converts(&explanation, id(8001)));

    // Without a rate, the explanation is as before.
    let before = explain(&state);
    assert!(
        before
            .edges
            .iter()
            .all(|e| e.relationship != ExplanationRelationshipV1::Converts)
    );
}

// Holdings in the household (#213). Position P's quantity account Q opens
// at 10 SECA from the 2026-10-31 snapshot. The 2026-11-29 snapshot lists
// SECA with a market value of 260.00 USD and prices it at 25.00 USD on
// basis 1. Checking A and savings S hold 1,250.00 USD.

/// The 2026-11-29 snapshot of Q.
const LATEST: &str = include_str!("../../../fixtures/fx/holdings-q-2026-11-29.json");
/// Its SECA price, published as receipt 7550.
const SECA_PRICE: u32 = 7554;
const HOLDINGS: &[u32] = &[A, S, Q];

/// The `SyntheticHoldings` file `bytes` of Q in USD, published after
/// `state` as receipt `n` and admitted, with its snapshot.
fn snapshot(state: &DomainState, bytes: Vec<u8>, n: u32) -> (HoldingsSnapshotV1, DomainState) {
    let securities = [(SECA, "SYN-0001", seca().unit)];
    let batch = holdings_batch_of(bytes, n, n, investments::usd(), &securities);
    let batch = ValidatedEvidenceBatchV1::new(batch).unwrap();
    let plan = EvidenceEngine::publish(state, &batch).unwrap();
    let next = admit(state, &planned(state, &plan)).unwrap();
    (snapshot_of(&plan).clone(), next)
}

/// The household with SECA, Q, K, quantity control and position P
/// declared, and the 2026-10-31 snapshot of Q published as receipt 7400.
/// When `open` asks, Q opens from it as opening 7500.
fn holding_world(open: bool) -> DomainState {
    let mut state = household(world(), eur_cents(10_000));
    let plan = InvestmentEngine::declare_security(&state, &seca()).unwrap();
    commit_metadata(&mut state, &plan);
    let seca_unit = unit_id(SECA_UNIT);
    for request in [
        account(Q, seca_unit, AccountOriginV1::External),
        account(K, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
        account(
            QUANTITY_CONTROL,
            seca_unit,
            control(ControlRoleV1::QuantityControl),
        ),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    let plan =
        InvestmentEngine::declare_position(&state, &investments::position(P, SECA, Q, K)).unwrap();
    commit_metadata(&mut state, &plan);
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let opening = include_str!("../../../fixtures/fx/holdings-q-2026-10-31.json");
    let (opened, state) = snapshot(&state, opening.into(), 7400);
    if !open {
        return state;
    }
    let evidence = holding_binding(&state, &opened);
    let request = quantity_opening(&evidence, 7500, "2026-10-31", Q);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    admit(&state, &planned(&state, &plan)).unwrap()
}

/// `holding_world(open)` with `latest`, a 2026-11-29 snapshot of Q,
/// published as receipt 7550.
fn holding(open: bool, latest: &serde_json::Value) -> DomainState {
    let bytes = serde_json::to_vec(latest).unwrap();
    snapshot(&holding_world(open), bytes, 7550).1
}

/// The 2026-11-29 snapshot of Q.
fn latest() -> serde_json::Value {
    serde_json::from_str(LATEST).unwrap()
}

/// The 2026-11-29 snapshot of Q without its price.
fn unpriced() -> serde_json::Value {
    let mut snapshot = latest();
    snapshot["prices"] = serde_json::json!([]);
    snapshot
}

/// Q's valuation of `quantity` SECA from its opening, priced by `price`
/// at `value` with no remainder, beside `reported` USD cents.
fn q_valued(
    quantity: i128,
    price: Option<u32>,
    value: Option<Amount>,
    reported: i128,
) -> HoldingValuationV1 {
    HoldingValuationV1 {
        component: component(Q),
        position: id(P),
        quantity: quantity_of(whole(quantity)),
        source: HoldingQuantitySourceV1::Recognized,
        price: price.map(id),
        value: value.map(money_in),
        remainder: value.map(|v| Money::zero(v.unit_id())),
        reported: Some(money_in(usd_cents(reported))),
    }
}

/// The aggregate in `response` is a known subtotal of 1,250.00 USD that
/// omits only Q, for `reason`, with `amount`.
fn q_omitted(response: &PositionResponseV1, reason: OmissionReasonV1, amount: SourceValue<Amount>) {
    assert_eq!(
        omissions(&response.aggregate),
        (usd_cents(125_000), vec![(component(Q), reason, amount)])
    );
}

#[test]
fn cur_023_holdings_valued_in_aggregate() {
    let response = position(&holding(true, &latest()), HOLDINGS);
    // 1,000.00 and 250.00 USD of cash, and 10 SECA at 25.00 USD.
    assert_eq!(exact(&response.aggregate), usd_cents(150_000));
    let priced = Some(usd_cents(25_000));
    assert_eq!(
        response.valuations,
        vec![q_valued(10, Some(SECA_PRICE), priced, 26_000)]
    );
    assert!(response.conversions.is_empty());
    // The position query still has no anchored balance for Q.
    assert!(response.anchored_balance.is_empty());
    assert!(
        response
            .missing_inputs
            .contains(&MissingInputV1::UnknownOpening)
    );
}

#[test]
fn cur_023_holdings_without_opening_stay_unknown() {
    let response = position(&holding(false, &latest()), HOLDINGS);
    q_omitted(
        &response,
        OmissionReasonV1::UnknownOpening,
        SourceValue::Unknown,
    );
    assert!(response.valuations.is_empty());
}

#[test]
fn cur_023_holdings_without_price_missing_value() {
    let response = position(&holding(true, &unpriced()), HOLDINGS);
    q_omitted(
        &response,
        OmissionReasonV1::MissingValue,
        SourceValue::Known(whole(10)),
    );
    assert_eq!(response.valuations, vec![q_valued(10, None, None, 26_000)]);
}

#[test]
fn cur_023_holdings_price_basis_mismatch() {
    let state = holding(true, &latest());
    let split = seca_split_on(units(10, SECA_UNIT), "2026-11-15");
    let plan = InvestmentEngine::act(&state, &split).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    // Q holds 20 SECA on basis 2, and the only price is on basis 1.
    let response = position(&state, HOLDINGS);
    q_omitted(
        &response,
        OmissionReasonV1::PriceBasisMismatch,
        SourceValue::Known(whole(20)),
    );
    assert_eq!(
        response.valuations,
        vec![q_valued(20, Some(SECA_PRICE), None, 26_000)]
    );
}

#[test]
fn cur_023_holdings_unknown_quantity() {
    let state = holding(true, &latest());
    // A buy on 2026-11-05 whose quantity side is missing.
    let mut bought = state.clone();
    let csv = "original_id,amount,unit,effective,description\n\
               buy,-250.00,USD,2026-11-05,synthetic buy of SECA on A\n";
    let rows = import(&mut bought, csv, investments::usd(), 8800);
    let buy = trade(&bought, 8900, TradeSideV1::Buy, Some(&rows["buy"]), None, 0);
    let bought = traded(&bought, &buy);
    // An unsupported corporate action on SECA effective 2026-11-25.
    let mut merger = action_on(
        8700,
        SECA,
        CorporateActionRequestTermsV1::Unsupported("merger".into()),
        "2026-11-25",
    );
    merger.interpretation = owner(vec![id(7551)]);
    let plan = InvestmentEngine::act(&state, &merger).unwrap();
    let merged = admit(&state, &planned(&state, &plan)).unwrap();
    for state in [&bought, &merged] {
        let response = position(state, HOLDINGS);
        q_omitted(
            &response,
            OmissionReasonV1::UnknownQuantity,
            SourceValue::Unknown,
        );
        assert!(response.valuations.is_empty());
    }
}

#[test]
fn cur_023_holdings_priced_in_other_currency() {
    let state = holding(true, &unpriced());
    let state = priced(&state, "prices-eur-2026-11-28.json", eur(), 9500);
    let conversion = |day: &str, status, converted| ConversionV1 {
        component: component(Q),
        amount: money_in(eur_cents(20_000)),
        observation: id(8001),
        rate: Rate {
            per: unit_id(EUR),
            price: money_in(money(110, 2, 1)),
        },
        observed: date(day),
        status,
        threshold_seconds: Seconds(WEEK),
        converted,
    };
    // 10 SECA at 20.00 EUR is 200.00 EUR, and 220.00 USD at 1.10.
    let mut fresh = eur_rate(&state, "1.10", "2026-11-29", 8000);
    weekly(&mut fresh);
    let response = position(&fresh, HOLDINGS);
    assert_eq!(exact(&response.aggregate), usd_cents(147_000));
    let priced = Some(eur_cents(20_000));
    assert_eq!(
        response.valuations,
        vec![q_valued(10, Some(EUR_PRICE), priced, 26_000)]
    );
    let converted = Some(usd_cents(22_000));
    assert_eq!(
        response.conversions,
        vec![conversion(
            "2026-11-29",
            FreshnessStatus::Fresh,
            converted.map(money_in)
        )]
    );

    // A rate older than the 7-day threshold converts nothing.
    let mut stale = eur_rate(&state, "1.10", "2026-11-01", 8000);
    weekly(&mut stale);
    let response = position(&stale, HOLDINGS);
    q_omitted(
        &response,
        OmissionReasonV1::StaleRate,
        SourceValue::Known(whole(10)),
    );
    assert_eq!(
        response.conversions,
        vec![conversion("2026-11-01", FreshnessStatus::Stale, None)]
    );
}

#[test]
fn cur_023_reported_market_value_not_counted() {
    let mut changed = latest();
    changed["positions"][0]["market_value"] = "300.00".into();
    let response = position(&holding(true, &changed), HOLDINGS);
    assert_eq!(exact(&response.aggregate), usd_cents(150_000));
    let priced = Some(usd_cents(25_000));
    assert_eq!(
        response.valuations,
        vec![q_valued(10, Some(SECA_PRICE), priced, 30_000)]
    );
}

/// Brokerage total T, a USD asset over cash part BC and holdings part Q.
const T: u32 = 7420;
/// Brokerage cash BC, a USD asset that reports 100.00 USD.
const BC: u32 = 7430;

/// The valued household with T declared over BC and Q. T reports `total`
/// USD cents when given.
fn brokerage(total: Option<i128>) -> DomainState {
    let mut state = holding(true, &latest());
    declared(&mut state, BC, 1, AccountClass::Asset, "BC-1");
    let mut request = account(T, unit_id(1), AccountOriginV1::External);
    request.overlaps = vec![component(BC), component(Q)];
    request.catalog.aliases = vec![SourceAliasV1 {
        source: s1(),
        original_id: "T-1".into(),
    }];
    let plan = CatalogEngine::set(&state, &request).unwrap();
    commit_metadata(&mut state, &plan);
    reported(&mut state, 7740, "BC-1", usd_cents(10_000));
    if let Some(cents) = total {
        reported(&mut state, 7750, "T-1", usd_cents(cents));
    }
    state
}

#[test]
fn cur_023_brokerage_parts_count_once() {
    let scope = [A, S, T, BC, Q];
    // T has no balance, so BC's 100.00 and Q's 250.00 USD count in its
    // place.
    let response = position(&brokerage(None), &scope);
    assert_eq!(exact(&response.aggregate), usd_cents(160_000));
    // Selected at 355.00 USD, T counts and its parts add nothing.
    let response = position(&brokerage(Some(35_500)), &scope);
    assert_eq!(exact(&response.aggregate), usd_cents(160_500));
}

// A securities transfer between two holdings counted at their recognized
// quantities (#249). Position P2 holds SECA on Q2, which opens at 5 SECA
// from a 2026-10-31 snapshot. SECA has a 25.00 USD price on basis 1
// observed 2026-11-01. A transfer family moves 4 SECA from Q, sent
// 2026-11-10, to Q2, arriving 2026-11-12, through clearing account QT.

/// Quantity account Q2 of position P2, in SECA.
const Q2: u32 = 6300;
/// Carrying account K2 of position P2, in USD.
const K2: u32 = 6310;
/// Transfer clearing account QT, in SECA.
const QT: u32 = 6320;
const P2: u32 = 6330;

/// A `SyntheticHoldings` file of account `scope` as of `as_of` listing
/// `quantity` SECA, or no position when `None`, and `price` USD for SECA
/// observed that day, or no price when `None`.
fn holdings_file(scope: u32, as_of: &str, quantity: Option<&str>, price: Option<&str>) -> Vec<u8> {
    let positions: Vec<_> = quantity
        .map(|q| {
            json!({"source": "synthetic-broker", "identifier": "SYN-0001",
                "symbol": "SYNA", "quantity": q, "market_value": null})
        })
        .into_iter()
        .collect();
    let prices: Vec<_> = price
        .map(|p| {
            json!({"source": "synthetic-broker", "identifier": "SYN-0001",
                "venue": "synthetic-exchange", "price": p, "currency": "USD",
                "observed": as_of, "precision": 2, "basis": 1})
        })
        .into_iter()
        .collect();
    serde_json::to_vec(&json!({
        "as_of": as_of,
        "scope": [id::<AccountId>(scope)],
        "completeness": "Partial",
        "market_value": null,
        "positions": positions,
        "prices": prices,
    }))
    .unwrap()
}

/// `holding_world(true)` with P2 on Q2 opened at 5 SECA, QT, the
/// 2026-11-01 price, and the 4 SECA family from Q to Q2 committed.
fn transferred() -> DomainState {
    let mut state = holding_world(true);
    let seca_unit = unit_id(SECA_UNIT);
    for request in [
        account(Q2, seca_unit, AccountOriginV1::External),
        account(K2, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
        account(QT, seca_unit, control(ControlRoleV1::Clearing)),
    ] {
        let plan = CatalogEngine::set(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    let plan = InvestmentEngine::declare_position(&state, &investments::position(P2, SECA, Q2, K2))
        .unwrap();
    commit_metadata(&mut state, &plan);
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let five = holdings_file(Q2, "2026-10-31", Some("5"), None);
    let (opened, state) = snapshot(&state, five, 9100);
    let evidence = holding_binding(&state, &opened);
    let request = quantity_opening(&evidence, 9200, "2026-10-31", Q2);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let price = holdings_file(Q, "2026-11-01", None, Some("25.00"));
    let (_, mut state) = snapshot(&state, price, 9300);
    let rows = security_transfers::movement_rows(&[
        ("send-q", "2026-11-10", "-4", "SCA"),
        ("receive-q2", "2026-11-12", "4", "SCA"),
    ]);
    let capture = association_fixtures::retained_relationships(&mut state, 9400, rows.clone());
    let legs = [(Q, 0, SECA_UNIT, QT), (Q2, 1, SECA_UNIT, QT)];
    let family = security_transfers::security_family(capture, &rows, 9600, &legs);
    let plan = IdentityEngine::associate(&state, &family).unwrap();
    admit(&state, &planned(&state, &plan)).unwrap()
}

/// Each holding valuation in `response`: its component, its quantity in
/// whole SECA and where that quantity comes from.
fn quantities(
    response: &PositionResponseV1,
) -> Vec<(ComponentId, Quantity, HoldingQuantitySourceV1)> {
    response
        .valuations
        .iter()
        .map(|v| (v.component, v.quantity, v.source))
        .collect()
}

/// Q at `q` and Q2 at `q2` SECA, both from their recognized quantities.
fn recognized(q: i128, q2: i128) -> Vec<(ComponentId, Quantity, HoldingQuantitySourceV1)> {
    [(Q, q), (Q2, q2)]
        .into_iter()
        .map(|(account, n)| {
            let source = HoldingQuantitySourceV1::Recognized;
            (component(account), quantity_of(whole(n)), source)
        })
        .collect()
}

#[test]
fn cur_023_completed_security_transfer_counts_once() {
    let response = position_on(&transferred(), &[Q, Q2], "2026-11-30");
    assert_eq!(exact(&response.aggregate), usd_cents(37_500));
    assert_eq!(quantities(&response), recognized(6, 9));
}

#[test]
fn cur_023_security_transfer_before_sending_counts_once() {
    let response = position_on(&transferred(), &[Q, Q2], "2026-11-05");
    assert_eq!(exact(&response.aggregate), usd_cents(37_500));
    assert_eq!(quantities(&response), recognized(10, 5));
}

#[test]
fn cur_023_security_transfer_in_flight_is_indeterminate() {
    let response = position_on(&transferred(), &[Q, Q2], "2026-11-11");
    let AggregateV1::Indeterminate { obstructions, .. } = &response.aggregate else {
        panic!("an indeterminate total, not {:?}", response.aggregate)
    };
    assert_eq!(
        obstructions,
        &vec![AggregateObstructionV1::TransferMembership]
    );
}
