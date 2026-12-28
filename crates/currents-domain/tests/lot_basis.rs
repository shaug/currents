//! CUR-022 acquisition lots, FIFO basis previews and adopted disposal
//! bases, using synthetic identities, exact public interfaces and the
//! hand-computed oracle in `tests/oracles/investments/basis.json`.
use currents_accounting::AccountingAdapter;
use currents_domain::{
    associations::IdentityEngine,
    catalog::CatalogEngine,
    correction::CorrectionEngine,
    investments::{BasisEngine, InvestmentEngine, ValuationEngine, quantity::OpeningCohortV1},
    position::PositionEngine,
    recognition::RecognitionEngine,
    segments::{SegmentEngine, SegmentPreviewV1},
};
use currents_types::segments::{MovementBackfillV1, SegmentBackfillV1, SegmentReplacementV1};
use currents_types::{
    accounting::FrozenNativeOperationV1,
    amount::Amount,
    associations::AssociationRequestV1,
    errors::{EngineError, ErrorClass, SafeNextAction},
    evidence::EvidenceAllocationV1,
    ids::{
        AccountId, CommitSeq, CorporateActionId, DisposalBasisId, Fraction, LegId, LotTransferId,
        RecognitionId, RecordId,
    },
    investments::{
        BasisResultV1, CashInLieuRequestV1, CorporateActionRequestTermsV1,
        CorporateActionRequestV1, DisposalBasisRequestV1, DisposalBasisV1, DisposalResultV1,
        DisposalV1, HoldingValueV1, KnownDisposalV1, KnownPartV1, LotSelectionV1, LotShareV1,
        LotTransferRequestV1, LotV1, PartialDisposalV1, ReinvestmentRequestV1, SelectedLotV1,
        SplitAdjustmentRequestV1, SplitCorrectionRequestV1, SplitCorrectionV1, SplitV1,
        TradeRequestV1, TradeSideV1, UnknownBasisV1, UnknownValueV1, UnrealizedGapV1, UnrealizedV1,
    },
    ledger::{
        AccountClass, AccountingSegmentV1, AuthorityKind, CorrectionV1, FinancialEventV1,
        FinancialLegV1, InterpretationV1, PostingV1, RecognitionCorrectionRemapV1,
        RecognitionCorrectionRevisionV1, RecognitionKind, RecognitionV1,
    },
    measure::Money,
    planning::CivilDateV1,
    policy::{DatePolicyReferenceV1, PolicyReferenceV1},
    queries::{AccountScope, MissingInputV1},
    recognition::{
        AccountOriginV1, ActivityRequestV1, AdoptedLegV1, CatalogRequestV1, ControlRoleV1,
        OpeningBasisV1, RecognitionTermsV1, SourceFacetBindingV1,
    },
    reconciliation::ReconciliationStatus,
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan},
    state::DomainState,
    time::{Date, DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use serde_json::Value;
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::refusal::{Refusal, refuses};
#[path = "support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
#[path = "support/investments.rs"]
#[allow(dead_code)]
mod investments;
#[path = "support/security_transfers.rs"]
mod security_transfers;
#[path = "support/transfers.rs"]
#[allow(dead_code)]
mod transfer_fixtures;
use TradeSideV1::{Buy, Sell};
use admission::*;
use investments::*;

/// The hand-computed expected values for `scenario`.
fn oracle(scenario: &str) -> Value {
    let all: Value = serde_json::from_str(include_str!(
        "../../../tests/oracles/investments/basis.json"
    ))
    .unwrap();
    all[scenario].clone()
}

/// The decimal string `value` in `unit`.
fn decimal(value: &Value, unit: u32) -> Amount {
    let text = value.as_str().unwrap();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let coefficient = format!("{whole}{fraction}").parse().unwrap();
    let scale = u8::try_from(fraction.len()).unwrap();
    Amount::new(coefficient, scale, unit_id(unit)).unwrap()
}

fn usd(value: &Value) -> Amount {
    decimal(value, 1)
}

fn shares(value: &Value) -> Amount {
    decimal(value, SECA_UNIT)
}

fn remainder(value: &Value) -> Fraction {
    Fraction::new(value[0].as_i64().unwrap(), value[1].as_i64().unwrap()).unwrap()
}

/// Each `(n, side, row)` committed in order after `state` as trade `n`,
/// with both sides of `row` and no fee.
fn trades(state: &DomainState, rows: &Rows, trades: &[(u32, TradeSideV1, &str)]) -> DomainState {
    let mut state = state.clone();
    for (n, side, row) in trades {
        let cash = Some(&rows.cash[*row]);
        let quantity = Some(&rows.quantity[*row]);
        state = traded(&state, &trade(&state, *n, *side, cash, quantity, 0));
    }
    state
}

/// The FIFO basis of trade `n`'s sale, named by its quantity leg.
fn fifo(state: &DomainState, n: u32) -> BasisResultV1 {
    BasisEngine::allocate(state, id::<LegId>(n + 3), LotSelectionV1::Fifo).unwrap()
}

fn unrealized_on(state: &DomainState, day: &str) -> UnrealizedV1 {
    BasisEngine::unrealized(state, id(P), unit_id(1), civil(day)).unwrap()
}

fn lots_on(state: &DomainState, day: &str) -> Vec<LotV1> {
    BasisEngine::lots(state, id(P), civil(day)).unwrap()
}

/// The lot of trade `n`, bought on `day`, with `cost`.
fn lot(
    n: u32,
    day: &str,
    (quantity, remaining): (Amount, Amount),
    (cost, remaining_cost): (SourceValue<Money>, SourceValue<Money>),
) -> LotV1 {
    LotV1 {
        recognition: id::<RecognitionId>(n + 4),
        acquired: SourceValue::Known(CivilDateV1(civil(day))),
        quantity: quantity_of(quantity),
        remaining: quantity_of(remaining),
        cost,
        remaining_cost,
    }
}

fn known(amount: Amount) -> SourceValue<Money> {
    SourceValue::Known(money_of(amount))
}

/// P after the two fractional buys and the sale of 0.35 SECA.
fn fractional() -> DomainState {
    let (state, rows) = basis_trading();
    trades(
        &state,
        &rows,
        &[
            (8200, Buy, "fifo-buy-1"),
            (8220, Buy, "fifo-buy-2"),
            (8240, Sell, "fifo-sale"),
        ],
    )
}

#[test]
fn cur_022_1_fractional_fifo_basis() {
    let state = fractional();
    let o = oracle("fractional_fifo");
    let result = fifo(&state, 8240);
    assert_eq!(
        result,
        BasisResultV1::Known {
            carrying_cost: money_of(usd(&o["carrying_cost"])),
            gross_gain: money_of(usd(&o["gross_gain"])),
            fees: money_of(usd(&o["fees"])),
            net_result: money_of(usd(&o["net_result"])),
            remainder: remainder(&o["remainder"]),
        }
    );
    let expected = [
        lot(
            8200,
            "2026-02-02",
            (shares(&"0.30".into()), shares(&o["lots"][0]["remaining"])),
            (
                known(usd(&"30.00".into())),
                known(usd(&o["lots"][0]["remaining_cost"])),
            ),
        ),
        lot(
            8220,
            "2026-02-09",
            (shares(&"0.20".into()), shares(&o["lots"][1]["remaining"])),
            (
                known(usd(&"24.00".into())),
                known(usd(&o["lots"][1]["remaining_cost"])),
            ),
        ),
    ];
    let lots = lots_on(&state, "2026-03-02");
    assert_eq!(lots, expected);
    // Consumed and remaining costs sum to what the buys paid.
    let BasisResultV1::Known { carrying_cost, .. } = result else {
        panic!("a known basis")
    };
    let mut total = carrying_cost;
    for lot in &lots {
        let SourceValue::Known(cost) = lot.remaining_cost else {
            panic!("a known cost")
        };
        total = total.checked_add(&cost, "amount").unwrap();
    }
    assert_eq!(total, money_of(usd(&o["original_cost"])));
    // The day before the sale nothing is consumed.
    let before = lots_on(&state, "2026-03-01");
    assert_eq!(before[1].remaining, quantity_of(shares(&"0.20".into())));

    // A partial lot rounds half to even and keeps the exact remainder; the
    // sale that empties it takes the exact rest.
    let (state, rows) = basis_trading();
    let state = trades(
        &state,
        &rows,
        &[
            (8300, Buy, "thirds-buy"),
            (8320, Sell, "thirds-sale-1"),
            (8340, Sell, "thirds-sale-2"),
        ],
    );
    let o = oracle("thirds");
    let cost_of = |n| match fifo(&state, n) {
        BasisResultV1::Known {
            carrying_cost,
            remainder,
            ..
        } => (carrying_cost, remainder),
        other => panic!("a known basis, not {other:?}"),
    };
    let (first, first_remainder) = cost_of(8320);
    let (second, second_remainder) = cost_of(8340);
    assert_eq!(
        (first, first_remainder),
        (
            money_of(usd(&o["first_cost"])),
            remainder(&o["first_remainder"])
        )
    );
    assert_eq!(
        (second, second_remainder),
        (
            money_of(usd(&o["second_cost"])),
            remainder(&o["second_remainder"])
        )
    );
    let between = lots_on(&state, "2026-07-02");
    assert_eq!(between[0].remaining_cost, known(usd(&o["remaining_cost"])));
    assert_eq!(
        first.checked_add(&second, "amount").unwrap(),
        money_of(usd(&o["original_cost"]))
    );
    assert_eq!(
        lots_on(&state, "2026-07-03")[0].remaining_cost,
        known(usd(&"0".into()))
    );
}

#[test]
fn cur_022_1_unrealized_needs_compatible_price() {
    let state = fractional();
    let unrealized = |state: &DomainState| {
        BasisEngine::unrealized(state, id(P), unit_id(1), civil("2026-03-02")).unwrap()
    };
    assert_eq!(
        unrealized(&state),
        UnrealizedV1::Unavailable {
            reason: UnrealizedGapV1::NoValue(UnknownValueV1::NoPrice)
        }
    );
    let (_, priced) = publish_snapshot(&state, "investments/basis/prices-2026-03-02.json", 7100);
    let o = oracle("unrealized");
    assert_eq!(
        unrealized(&priced),
        UnrealizedV1::Known {
            value: money_of(usd(&o["value"])),
            remaining_cost: money_of(usd(&o["remaining_cost"])),
            difference: money_of(usd(&o["difference"])),
        }
    );
    // Only the carrying currency compares with the lots' cost.
    refuses(
        BasisEngine::unrealized(&priced, id(P), unit_id(SECA_UNIT), civil("2026-03-02")),
        "currency",
    );
}

/// P after the quantity opening of 10 SECA at 2026-01-31 and the buy of 5
/// SECA for 600.00 on 2026-03-02, with the rows still to trade.
fn cohort() -> (DomainState, Rows) {
    let (state, rows) = opened();
    let state = trades(&state, &rows, &[(8200, Buy, "known-buy")]);
    (state, rows)
}

/// P opened with 10 SECA of unknown cost and date, cutoff 2026-01-31, and
/// no trades.
fn opened() -> (DomainState, Rows) {
    let (state, rows) = basis_trading();
    let (snapshot, state) =
        publish_snapshot(&state, "investments/basis/holdings-q-2026-01-31.json", 7000);
    let evidence = holding_binding(&state, &snapshot);
    let opening = quantity_opening(&evidence, 7500, "2026-01-31", Q);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    (admit(&state, &planned(&state, &plan)).unwrap(), rows)
}

#[test]
fn cur_022_2_unknown_cohort_blocks_fifo() {
    let (opened, rows) = cohort();
    let state = trades(&opened, &rows, &[(8240, Sell, "cohort-sale-3")]);
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::UnknownCost
        }
    );
    let lots = lots_on(&state, "2026-04-01");
    let opening = LotV1 {
        recognition: id::<RecognitionId>(7503),
        acquired: SourceValue::Unknown,
        quantity: quantity_of(balance(10, SECA_UNIT)),
        remaining: quantity_of(balance(7, SECA_UNIT)),
        cost: SourceValue::Unknown,
        remaining_cost: SourceValue::Unknown,
    };
    let buy = lot(
        8200,
        "2026-03-02",
        (balance(5, SECA_UNIT), balance(5, SECA_UNIT)),
        (known(balance(600, 1)), known(balance(600, 1))),
    );
    assert_eq!(lots, [opening, buy]);
    // The opening's remaining shares have no known cost, so there is no
    // unrealized difference even with a compatible price.
    let (_, priced) = publish_snapshot(&state, "investments/basis/prices-2026-03-02.json", 7100);
    assert_eq!(
        unrealized_on(&priced, "2026-04-01"),
        UnrealizedV1::Unavailable {
            reason: UnrealizedGapV1::UnknownCost
        }
    );

    let state = trades(&opened, &rows, &[(8240, Sell, "cohort-sale-12")]);
    let o = oracle("cohort_partial");
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Partial {
            known: KnownPartV1 {
                quantity: quantity_of(shares(&o["known_quantity"])),
                carrying_cost: money_of(usd(&o["known_cost"])),
                remainder: Fraction::ZERO,
            },
            unknown_quantity: quantity_of(shares(&o["unknown_quantity"])),
        }
    );
}

#[test]
fn cur_022_2_future_purchase_unavailable() {
    let (state, rows) = basis_trading();
    let state = trades(
        &state,
        &rows,
        &[(8240, Sell, "early-sale"), (8200, Buy, "known-buy")],
    );
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::NoLot
        }
    );
    let o = oracle("future_purchase");
    let buy = lot(
        8200,
        "2026-03-02",
        (balance(5, SECA_UNIT), shares(&o["remaining"])),
        (known(balance(600, 1)), known(usd(&o["remaining_cost"]))),
    );
    assert_eq!(lots_on(&state, "2026-03-02"), [buy]);
    // The uncovered sale leaves P short, so a later sale that the buy
    // could cover still has no known basis.
    let state = trades(&state, &rows, &[(8260, Sell, "cohort-sale-3")]);
    assert_eq!(
        fifo(&state, 8260),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::NoLot
        }
    );
    // The lots no longer account for the quantity P holds.
    let (_, priced) = publish_snapshot(&state, "investments/basis/prices-2026-03-02.json", 7100);
    assert_eq!(
        unrealized_on(&priced, "2026-04-01"),
        UnrealizedV1::Unavailable {
            reason: UnrealizedGapV1::UntracedQuantity
        }
    );
}

#[test]
fn cur_022_3_fee_and_unknown_cost_read() {
    let (base, rows) = basis_trading();
    let cash = |row: &str| Some(&rows.cash[row]);
    let quantity = |row: &str| Some(&rows.quantity[row]);
    let state = trades(&base, &rows, &[(8200, Buy, "plain-buy")]);
    let sale = trade(
        &state,
        8240,
        Sell,
        cash("fee-sale"),
        quantity("fee-sale"),
        5,
    );
    let state = traded(&state, &sale);
    let o = oracle("fees");
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Known {
            carrying_cost: money_of(usd(&o["carrying_cost"])),
            gross_gain: money_of(usd(&o["gross_gain"])),
            fees: money_of(usd(&o["fees"])),
            net_result: money_of(usd(&o["net_result"])),
            remainder: Fraction::ZERO,
        }
    );

    // A buy's fee is in its lot's cost once.
    let buy = trade(&base, 8200, Buy, cash("fee-buy"), quantity("fee-buy"), 2);
    let state = traded(&base, &buy);
    let cost = known(usd(&o["fee_buy_cost"]));
    assert_eq!(
        lots_on(&state, "2026-05-01"),
        [lot(
            8200,
            "2026-05-01",
            (balance(1, SECA_UNIT), balance(1, SECA_UNIT)),
            (cost.clone(), cost),
        )]
    );

    // A buy with a missing cash side gives a lot of unknown cost, and a sale
    // from it has no known basis.
    let buy = trade(&base, 8200, Buy, None, quantity("uncosted-buy"), 0);
    let state = traded(&base, &buy);
    let sale = trade(
        &state,
        8240,
        Sell,
        cash("uncosted-sale"),
        quantity("uncosted-sale"),
        0,
    );
    let state = traded(&state, &sale);
    assert_eq!(
        lots_on(&state, "2026-06-01"),
        [lot(
            8200,
            "2026-06-01",
            (balance(1, SECA_UNIT), balance(1, SECA_UNIT)),
            (SourceValue::Unknown, SourceValue::Unknown),
        )]
    );
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::UnknownCost
        }
    );

    // A sale whose cash side is missing has no known basis.
    let state = trades(&base, &rows, &[(8200, Buy, "plain-buy")]);
    let sale = trade(&state, 8240, Sell, None, quantity("fee-sale"), 0);
    let state = traded(&state, &sale);
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::MissingCash
        }
    );

    // A buy with a missing quantity side gives no lot, and a later sale has
    // no known basis.
    let buy = trade(&base, 8200, Buy, cash("plain-buy"), None, 0);
    let state = traded(&base, &buy);
    let state = trades(
        &state,
        &rows,
        &[(8220, Buy, "fee-buy"), (8240, Sell, "fee-sale")],
    );
    assert_eq!(lots_on(&state, "2026-05-01").len(), 1);
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::MissingQuantity
        }
    );

    // A 2-for-1 split before the sale doubles the lot's 1 share at the same
    // 100.00, so the sale of 1 for 115.00 with no fee takes half its cost.
    let state = trades(&base, &rows, &[(8200, Buy, "plain-buy")]);
    let plan =
        InvestmentEngine::act(&state, &seca_split_on(balance(1, SECA_UNIT), "2026-05-10")).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let state = trades(&state, &rows, &[(8240, Sell, "fee-sale")]);
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Known {
            carrying_cost: money_of(usd(&"50.00".into())),
            gross_gain: money_of(usd(&"65.00".into())),
            fees: money_of(usd(&"0".into())),
            net_result: money_of(usd(&"65.00".into())),
            remainder: Fraction::ZERO,
        }
    );

    // A recognition other than the trades and the opening that posts to Q
    // by the sale, as a security transfer will, leaves its basis unknown.
    let mut moved = trades(
        &base,
        &rows,
        &[(8200, Buy, "plain-buy"), (8240, Sell, "fee-sale")],
    );
    let index = moved.accounting_mut().unwrap();
    let mut entry = index.recognitions[&id::<RecognitionId>(8204)].clone();
    entry.recognition_id = id(8600);
    for (n, posting) in (8601..).zip(&mut entry.postings) {
        posting.original.id = id(n);
    }
    assert!(index.recognitions.record(entry));
    assert_eq!(
        fifo(&moved, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::Transfer
        }
    );
}

#[test]
fn cur_022_basis_read_writes_nothing() {
    let (_, state) = publish_snapshot(
        &fractional(),
        "investments/basis/prices-2026-03-02.json",
        7100,
    );
    let before = state.clone();
    let on = civil("2026-03-02");
    BasisEngine::lots(&state, id(P), on).unwrap();
    BasisEngine::allocate(&state, id::<LegId>(8243), LotSelectionV1::Fifo).unwrap();
    BasisEngine::unrealized(&state, id(P), unit_id(1), on).unwrap();
    assert_eq!(
        (state.through(), state.domain_digest(), state.records()),
        (before.through(), before.domain_digest(), before.records())
    );
    // Only a live sale's quantity leg names a disposal.
    let buy_leg = id::<LegId>(8203);
    refuses(
        BasisEngine::allocate(&state, buy_leg, LotSelectionV1::Fifo),
        "disposal",
    );
}

/// Adoption `n` of trade `sale`'s FIFO basis with gain account G, posting
/// each `(account, amount)` on `day`: recognition `n + 1`, lineage `n + 2`,
/// then the postings.
fn adoption(n: u32, sale: u32, day: &str, postings: &[(u32, Amount)]) -> DisposalBasisRequestV1 {
    let on = date(day);
    DisposalBasisRequestV1 {
        id: id(n),
        disposal: id::<LegId>(sale + 3),
        selection: LotSelectionV1::Fifo,
        gain_account: account_id(G),
        terms: RecognitionTermsV1 {
            recognition_id: id::<RecognitionId>(n + 1),
            lineage: id(n + 2),
            postings: (3..)
                .zip(postings)
                .map(|(k, (account, amount))| PostingV1 {
                    id: id(n + k),
                    account_id: account_id(*account),
                    amount: *amount,
                    effective: on.clone(),
                    posting: on.clone(),
                })
                .collect(),
            bookkeeping_date: on.clone(),
            date_policy: DatePolicyReferenceV1 {
                identity: id(103),
                version: 1,
            },
        },
    }
}

/// `request` planned, frozen and admitted after `state`.
fn adopted(state: &DomainState, request: &DisposalBasisRequestV1) -> DomainState {
    let plan = BasisEngine::adopt(state, request).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

/// The disposal basis record `n`.
fn basis_record(state: &DomainState, n: u32) -> DisposalBasisV1 {
    let Some(AuthoritativeRecordV1::DisposalBasis(basis)) = state.records().get(&id(n)) else {
        panic!("a disposal basis")
    };
    basis.clone()
}

/// The native balance of account `n`, or none when nothing posts to it.
fn balance_of(state: &DomainState, n: u32) -> Option<Amount> {
    balances(state).get(&account_id(n)).copied()
}

fn known_share(n: u32, quantity: Amount, cost: Amount, remainder: Fraction) -> LotShareV1 {
    LotShareV1 {
        lot: id::<RecognitionId>(n + 4),
        quantity: quantity_of(quantity),
        cost: SourceValue::Known(money_of(cost)),
        remainder,
    }
}

#[test]
fn cur_022_1_sale_posts_basis_and_gain() {
    let state = fractional();
    let o = oracle("fractional_adoption");
    let postings = [
        (DISPOSAL_CLEARING, usd(&o["disposal"])),
        (K, usd(&o["carrying"])),
        (G, usd(&o["gain"])),
    ];
    let request = adoption(9000, 8240, "2026-03-02", &postings);
    let plan = BasisEngine::adopt(&state, &request).unwrap();
    let recognition = only_recognition(&plan);
    let posted: Vec<(AccountId, Amount, TemporalValue)> = recognition
        .postings
        .iter()
        .map(|p| (p.account_id, p.amount, p.effective.clone()))
        .collect();
    let expected: Vec<(AccountId, Amount, TemporalValue)> = postings
        .iter()
        .map(|(n, amount)| (account_id(*n), *amount, date("2026-03-02")))
        .collect();
    assert_eq!(posted, expected);

    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balance_of(&next, K), Some(usd(&o["carrying_after"])));
    assert_eq!(balance_of(&next, DISPOSAL_CLEARING), Some(usd(&"0".into())));
    assert_eq!(balance_of(&next, G), Some(usd(&o["gain"])));
    let f = oracle("fractional_fifo");
    let basis = basis_record(&next, 9000);
    assert_eq!(
        basis.result,
        DisposalResultV1::Known(KnownDisposalV1 {
            carrying_cost: money_of(usd(&f["carrying_cost"])),
            gross_gain: money_of(usd(&f["gross_gain"])),
            fees: money_of(usd(&f["fees"])),
            net_result: money_of(usd(&f["net_result"])),
        })
    );
    assert_eq!(
        basis.shares,
        [
            known_share(
                8200,
                shares(&"0.30".into()),
                usd(&"30.00".into()),
                Fraction::ZERO
            ),
            known_share(
                8220,
                shares(&"0.05".into()),
                usd(&"6.00".into()),
                Fraction::ZERO
            ),
        ]
    );
    assert_eq!(basis.recognition, id::<RecognitionId>(9001));
    // The preview of the adopted sale reads its record, and the lots keep
    // the adopted cost.
    assert_eq!(fifo(&next, 8240), fifo(&state, 8240));
    assert_eq!(lots_on(&next, "2026-03-02"), lots_on(&state, "2026-03-02"));

    // Replay refuses a changed cost in the record.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let mut records = plan.records.clone();
    for record in &mut records {
        if let AuthoritativeRecordV1::DisposalBasis(b) = record
            && let DisposalResultV1::Known(known) = &mut b.result
        {
            known.carrying_cost = money_of(usd(&"35.00".into()));
        }
    }
    rejected(
        &state,
        &candidate(&state, records, batch.clone()),
        "records",
    );
    // It refuses the recognition without its disposal basis.
    let bare = vec![plan.records[1].clone()];
    rejected(
        &state,
        &candidate(&state, bare, batch),
        ErrorClass::UnsupportedVersion,
    );
    // It refuses a recognition without the gain posting, even balanced.
    let mut without_gain = recognition.clone();
    without_gain
        .postings
        .retain(|p| p.account_id != account_id(G));
    without_gain.postings[0].amount = usd(&"36.00".into());
    let records = vec![
        plan.records[0].clone(),
        AuthoritativeRecordV1::Recognition(without_gain.clone()),
    ];
    let frozen =
        AccountingAdapter::freeze(&AccountingIntent::Recognitions(vec![without_gain]), &state)
            .unwrap();
    rejected(
        &state,
        &candidate(&state, records, frozen),
        "terms.postings",
    );
    // And the exact records with the frozen entry of the changed
    // recognition.
    let records = plan.records.clone();
    let frozen = AccountingAdapter::freeze(
        &AccountingIntent::Recognitions(vec![{
            let mut changed = recognition.clone();
            changed.postings.retain(|p| p.account_id != account_id(G));
            changed.postings[0].amount = usd(&"36.00".into());
            changed
        }]),
        &state,
    )
    .unwrap();
    rejected(
        &state,
        &candidate(&state, records, frozen),
        ErrorClass::InvalidReference,
    );
}

#[test]
fn cur_022_3_gross_and_net_gain_once() {
    let (base, rows) = basis_trading();
    let state = trades(&base, &rows, &[(8200, Buy, "plain-buy")]);
    let sale = trade(
        &state,
        8240,
        Sell,
        Some(&rows.cash["fee-sale"]),
        Some(&rows.quantity["fee-sale"]),
        5,
    );
    let sold = traded(&state, &sale);
    let o = oracle("fees_adoption");
    let change = |after: &DomainState, before: &DomainState, n: u32| {
        let zero = usd(&"0".into());
        let a = balance_of(after, n).unwrap_or(zero);
        let b = balance_of(before, n).unwrap_or(zero);
        a.checked_add(&b.checked_neg().unwrap(), "amount").unwrap()
    };
    // The trade posts the cash received to B and the fee to E once.
    assert_eq!(change(&sold, &state, B), usd(&o["cash"]));
    assert_eq!(change(&sold, &state, FEE_EXPENSE), usd(&o["fee"]));

    let request = adoption(
        9000,
        8240,
        "2026-05-15",
        &[
            (DISPOSAL_CLEARING, usd(&o["disposal"])),
            (K, usd(&o["carrying"])),
            (G, usd(&o["gain"])),
        ],
    );
    let next = adopted(&sold, &request);
    assert_eq!(change(&next, &sold, DISPOSAL_CLEARING), usd(&o["disposal"]));
    assert_eq!(change(&next, &sold, K), usd(&o["carrying"]));
    assert_eq!(change(&next, &sold, G), usd(&o["gain"]));
    // E has no other posting, and B does not move.
    assert_eq!(change(&next, &sold, FEE_EXPENSE), usd(&"0".into()));
    assert_eq!(change(&next, &sold, B), usd(&"0".into()));
    let f = oracle("fees");
    assert_eq!(
        basis_record(&next, 9000).result,
        DisposalResultV1::Known(KnownDisposalV1 {
            carrying_cost: money_of(usd(&f["carrying_cost"])),
            gross_gain: money_of(usd(&f["gross_gain"])),
            fees: money_of(usd(&f["fees"])),
            net_result: money_of(usd(&f["net_result"])),
        })
    );
}

#[test]
fn cur_022_3_unknown_basis_posts_no_gain() {
    let (opened, rows) = cohort();
    let state = trades(&opened, &rows, &[(8240, Sell, "cohort-sale-3")]);
    let proceeds = balance_of(&state, DISPOSAL_CLEARING);
    let request = adoption(9000, 8240, "2026-04-01", &[]);
    refuses(BasisEngine::adopt(&state, &request), "disposal");
    let mut gain = request.clone();
    gain.terms.postings = adoption(
        9000,
        8240,
        "2026-04-01",
        &[
            (DISPOSAL_CLEARING, usd(&"390.00".into())),
            (G, usd(&"-390.00".into())),
        ],
    )
    .terms
    .postings;
    refuses(BasisEngine::adopt(&state, &gain), "disposal");
    // D keeps the proceeds.
    assert_eq!(proceeds, Some(usd(&"-390.00".into())));

    let state = trades(&opened, &rows, &[(8240, Sell, "cohort-sale-12")]);
    let o = oracle("cohort_adoption");
    let request = adoption(
        9000,
        8240,
        "2026-04-01",
        &[
            (DISPOSAL_CLEARING, usd(&o["disposal"])),
            (K, usd(&o["carrying"])),
        ],
    );
    let next = adopted(&state, &request);
    assert_eq!(balance_of(&next, G), None);
    assert_eq!(balance_of(&next, K), Some(usd(&o["carrying_after"])));
    let c = oracle("cohort_partial");
    assert_eq!(
        basis_record(&next, 9000).result,
        DisposalResultV1::Partial(PartialDisposalV1 {
            quantity: quantity_of(shares(&c["known_quantity"])),
            carrying_cost: money_of(usd(&c["known_cost"])),
            unknown_quantity: quantity_of(shares(&c["unknown_quantity"])),
        })
    );
    // A gain posting on a partial result is refused.
    let mut with_gain = request.clone();
    with_gain.terms.postings = adoption(
        9000,
        8240,
        "2026-04-01",
        &[
            (DISPOSAL_CLEARING, usd(&o["disposal"])),
            (K, usd(&"-200.00".into())),
            (G, usd(&"-40.00".into())),
        ],
    )
    .terms
    .postings;
    refuses(BasisEngine::adopt(&state, &with_gain), "terms.postings");
}

#[test]
fn cur_022_4_partial_cents_sum_to_cost() {
    let (state, rows) = basis_trading();
    let mut state = trades(
        &state,
        &rows,
        &[
            (8300, Buy, "triples-buy"),
            (8320, Sell, "triples-sale-1"),
            (8340, Sell, "triples-sale-2"),
            (8360, Sell, "triples-sale-3"),
        ],
    );
    let o = oracle("triples");
    let mut credits = usd(&"0".into());
    for (k, (sale, day)) in [
        (8320, "2026-08-04"),
        (8340, "2026-08-05"),
        (8360, "2026-08-06"),
    ]
    .into_iter()
    .enumerate()
    {
        let cost = usd(&o["costs"][k]);
        let gain = usd(&o["gains"][k]);
        let n = 9000 + 20 * u32::try_from(k).unwrap();
        let request = adoption(
            n,
            sale,
            day,
            &[
                (DISPOSAL_CLEARING, usd(&o["proceeds"])),
                (K, cost.checked_neg().unwrap()),
                (G, gain.checked_neg().unwrap()),
            ],
        );
        state = adopted(&state, &request);
        let basis = basis_record(&state, n);
        assert_eq!(
            basis.shares,
            [known_share(
                8300,
                shares(&"1".into()),
                cost,
                remainder(&o["remainders"][k])
            )]
        );
        credits = credits.checked_add(&cost, "amount").unwrap();
    }
    assert_eq!(credits, usd(&o["original_cost"]));
    assert_eq!(balance_of(&state, K), Some(usd(&"0".into())));
    assert_eq!(
        lots_on(&state, "2026-08-06")[0].remaining_cost,
        known(usd(&"0".into()))
    );
}

#[test]
fn cur_022_adoption_order_and_refusals() {
    let (base, rows) = basis_trading();
    let state = trades(
        &base,
        &rows,
        &[
            (8300, Buy, "thirds-buy"),
            (8320, Sell, "thirds-sale-1"),
            (8340, Sell, "thirds-sale-2"),
        ],
    );
    let o = oracle("thirds");
    let first = adoption(
        9000,
        8320,
        "2026-07-02",
        &[
            (DISPOSAL_CLEARING, usd(&"4.00".into())),
            (K, usd(&o["first_cost"]).checked_neg().unwrap()),
            (G, usd(&"-0.67".into())),
        ],
    );
    let second_postings = [
        (DISPOSAL_CLEARING, usd(&"8.00".into())),
        (K, usd(&o["second_cost"]).checked_neg().unwrap()),
        (G, usd(&"-1.33".into())),
    ];
    let second = adoption(9020, 8340, "2026-07-03", &second_postings);
    // Both are ready in order; the later sale first is ready too.
    assert!(BasisEngine::adopt(&state, &first).is_ok());
    let later = adopted(&state, &second);
    // Once the later sale is adopted, the earlier one is refused.
    refuses(BasisEngine::adopt(&later, &first), "disposal");
    // A sale is adopted once.
    let again = adoption(9040, 8340, "2026-07-03", &second_postings);
    refuses(BasisEngine::adopt(&later, &again), "disposal");
    let after_first = adopted(&state, &first);
    refuses(BasisEngine::adopt(&after_first, &first), "disposal");
    assert!(BasisEngine::adopt(&after_first, &second).is_ok());

    // A gain account with another role.
    let mut expense = first.clone();
    expense.gain_account = account_id(FEE_EXPENSE);
    expense.terms.postings[2].account_id = account_id(FEE_EXPENSE);
    refuses(BasisEngine::adopt(&state, &expense), "gain_account");

    // A sale whose cash side is missing.
    let state = trades(&base, &rows, &[(8200, Buy, "plain-buy")]);
    let sale = trade(
        &state,
        8240,
        Sell,
        None,
        Some(&rows.quantity["fee-sale"]),
        0,
    );
    let state = traded(&state, &sale);
    let request = adoption(
        9000,
        8240,
        "2026-05-15",
        &[
            (DISPOSAL_CLEARING, usd(&"100.00".into())),
            (K, usd(&"-100.00".into())),
        ],
    );
    refuses(BasisEngine::adopt(&state, &request), "disposal");

    // The catalog refuses a realized-gain account in a security unit and
    // takes one in USD as an income account.
    let role = control(ControlRoleV1::RealizedGain);
    let seca = account(6170, unit_id(SECA_UNIT), role.clone());
    refuses(CatalogEngine::set(&base, &seca), "catalog.unit_id");
    let mut equity = account(6170, unit_id(1), role.clone());
    equity.catalog.account_class = AccountClass::Equity;
    refuses(CatalogEngine::set(&base, &equity), "catalog.account_class");
    assert!(CatalogEngine::set(&base, &account(6170, unit_id(1), role)).is_ok());

    // Activity adoption refuses a posting to G and takes the same row
    // against an expense account.
    let mut state = base;
    let purchase = evidence(&mut state, 400, -96, None);
    refuses(
        RecognitionEngine::adopt(&state, &posted(purchase.clone(), 500, G)),
        ErrorClass::UnsupportedVersion,
    );
    assert!(RecognitionEngine::adopt(&state, &posted(purchase, 500, FEE_EXPENSE)).is_ok());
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
fn cur_022_corrections_refuse_allocations() {
    let (_, rows) = basis_trading();
    let state = fractional();
    let o = oracle("fractional_adoption");
    let request = adoption(
        9000,
        8240,
        "2026-03-02",
        &[
            (DISPOSAL_CLEARING, usd(&o["disposal"])),
            (K, usd(&o["carrying"])),
            (G, usd(&o["gain"])),
        ],
    );
    let state = adopted(&state, &request);
    let correction = reissued(&state, request.terms.recognition_id, 9100);
    let policy = PolicyReferenceV1 {
        identity: id(104),
        version: 1,
    };
    let unsupported = |result: Result<(), EngineError>| {
        assert_eq!(result.err().unwrap().class, ErrorClass::UnsupportedVersion);
    };
    unsupported(CorrectionEngine::correct(&state, &correction).map(|_| ()));
    unsupported(CorrectionEngine::correct_durable(&state, id(9150), &correction).map(|_| ()));
    unsupported(
        CorrectionEngine::reinterpret(&state, id(9150), &correction, &policy, None).map(|_| ()),
    );
    let ordinary = posted(rows.cash["early-sale"].clone(), 9200, FEE_EXPENSE);
    unsupported(
        CorrectionEngine::replace_legs(&state, id(9150), &correction, &ordinary).map(|_| ()),
    );
}

/// The merger of SECA its source reports on `day`, as unsupported action
/// 8500 with the quantity import receipt as evidence.
fn merger_on(day: &str) -> CorporateActionRequestV1 {
    let terms = CorporateActionRequestTermsV1::Unsupported("merger".into());
    let mut request = action_on(8500, SECA, terms, day);
    request.interpretation = owner(vec![id(8100)]);
    request
}

#[test]
fn cur_022_unresolved_action_leaves_basis_unknown() {
    let (base, rows) = basis_trading();
    let bought = trades(
        &base,
        &rows,
        &[(8200, Buy, "fifo-buy-1"), (8220, Buy, "fifo-buy-2")],
    );
    let o = oracle("fractional_adoption");
    let request = adoption(
        9000,
        8240,
        "2026-03-02",
        &[
            (DISPOSAL_CLEARING, usd(&o["disposal"])),
            (K, usd(&o["carrying"])),
            (G, usd(&o["gain"])),
        ],
    );
    let sold_after = |day: &str| {
        let plan = InvestmentEngine::act(&bought, &merger_on(day)).unwrap();
        let state = admit(&bought, &planned(&bought, &plan)).unwrap();
        trades(&state, &rows, &[(8240, Sell, "fifo-sale")])
    };
    // A merger on or before the sale leaves its basis unknown, naming the
    // merger, and adoption is refused.
    for day in ["2026-02-20", "2026-03-02"] {
        let state = sold_after(day);
        assert_eq!(
            fifo(&state, 8240),
            BasisResultV1::Unknown {
                reason: UnknownBasisV1::UnresolvedAction(id(8500))
            }
        );
        refuses(BasisEngine::adopt(&state, &request), "disposal");
    }
    // A merger after the sale leaves it known.
    let state = sold_after("2026-03-03");
    assert!(matches!(fifo(&state, 8240), BasisResultV1::Known { .. }));
    assert!(BasisEngine::adopt(&state, &request).is_ok());
}

/// P with SECA at exponent 0 after the buys of 1 SECA for 10.00 on
/// 2026-02-02 and 2 SECA for 26.00 on 2026-02-09, with the split rows.
fn split_world() -> (DomainState, Rows) {
    let (state, rows) = basis_trading_of(
        &declaration(SECA, "SCA", "SYN-0001", 0),
        include_str!("../../../fixtures/investments/basis/split-cash-b.csv"),
        include_str!("../../../fixtures/investments/basis/split-quantity-q.csv"),
    );
    let state = trades(
        &state,
        &rows,
        &[(8200, Buy, "split-buy-1"), (8220, Buy, "split-buy-2")],
    );
    (state, rows)
}

/// The cash in lieu's cash leg, which names it as a disposal.
const CASH_IN_LIEU_LEG: u32 = 8511;

/// The 3-for-2 split of SECA on 2026-03-02 as action 8500: P rises from 3
/// to 4 in adjustment 8501, and its 0.5 share is paid as 7.00 of cash in
/// lieu from event 8510, leg 8511 and recognition 8512.
fn three_for_two(state: &DomainState, rows: &Rows) -> CorporateActionRequestV1 {
    let day = "2026-03-02";
    let mut request = seca_split_on(units(1, SECA_UNIT), day);
    request.split_mut().split = ratio(3, 2);
    let binding = &rows.cash["cash-in-lieu"];
    let interpretation = owner(vec![binding.observation.into()]);
    request.interpretation = interpretation.clone();
    let on = row_date(state, binding);
    let leg = FinancialLegV1 {
        id: id::<LegId>(CASH_IN_LIEU_LEG),
        event_id: id(8510),
        account_id: account_id(B),
        movement: binding.amount,
        allocations: vec![EvidenceAllocationV1 {
            observation: binding.observation,
            facet: binding.facet,
            amount: binding.amount,
        }],
        effective: on.clone(),
        posting: on,
    };
    request.split_mut().cash_in_lieu.push(CashInLieuRequestV1 {
        position: id(P),
        event: FinancialEventV1 {
            id: id(8510),
            legs: vec![leg.id],
        },
        cash: AdoptedLegV1 {
            leg,
            sources: vec![binding.clone()],
        },
        fraction: quantity_of(Amount::new(5, 1, unit_id(SECA_UNIT)).unwrap()),
        terms: action_terms_on(8512, (B, DISPOSAL_CLEARING), binding.amount, day),
    });
    request
}

/// `split_world()` after the 3-for-2 split.
fn split_once() -> (DomainState, Rows) {
    let (state, rows) = split_world();
    let plan = InvestmentEngine::act(&state, &three_for_two(&state, &rows)).unwrap();
    (admit(&state, &planned(&state, &plan)).unwrap(), rows)
}

/// The adoption of the cash in lieu's FIFO basis as record 9000.
fn cash_in_lieu_adoption() -> DisposalBasisRequestV1 {
    let o = &oracle("split")["cash_in_lieu"];
    let mut request = adoption(
        9000,
        0,
        "2026-03-02",
        &[
            (DISPOSAL_CLEARING, usd(&o["disposal"])),
            (K, usd(&o["carrying"])),
            (G, usd(&o["gain"])),
        ],
    );
    request.disposal = id::<LegId>(CASH_IN_LIEU_LEG);
    request
}

/// The two lots of the split world with the oracle's remaining quantities
/// and costs; each keeps what its buy acquired.
fn split_lots(remaining: &Value) -> [LotV1; 2] {
    let lot_of = |k: usize, n: u32, day: &str, quantity: i128, cost: &str| {
        lot(
            n,
            day,
            (
                balance(quantity, SECA_UNIT),
                shares(&remaining[k]["remaining"]),
            ),
            (
                known(usd(&cost.into())),
                known(usd(&remaining[k]["remaining_cost"])),
            ),
        )
    };
    [
        lot_of(0, 8200, "2026-02-02", 1, "10.00"),
        lot_of(1, 8220, "2026-02-09", 2, "26.00"),
    ]
}

#[test]
fn cur_022_split_keeps_aggregate_cost() {
    let (state, _) = split_once();
    let o = oracle("split");
    assert_eq!(lots_on(&state, "2026-03-01"), split_lots(&o["before"]));
    // The split multiplies each remaining quantity by 3/2 and keeps each
    // cost and acquisition date; the cash in lieu takes nothing until its
    // basis is adopted.
    let after = lots_on(&state, "2026-03-02");
    assert_eq!(after, split_lots(&o["after"]));
    let mut cost = money_of(usd(&"0".into()));
    for lot in &after {
        let SourceValue::Known(remaining) = lot.remaining_cost else {
            panic!("a known cost")
        };
        cost = cost.checked_add(&remaining, "amount").unwrap();
    }
    assert_eq!(Some(cost.amount()), balance_of(&state, K));
    assert_eq!(balance_of(&state, Q), Some(balance(4, SECA_UNIT)));
}

#[test]
fn cur_022_cash_in_lieu_allocates_fraction() {
    let (state, _) = split_once();
    let o = oracle("split");
    let c = &o["cash_in_lieu"];
    let leg = id::<LegId>(CASH_IN_LIEU_LEG);
    assert_eq!(
        BasisEngine::allocate(&state, leg, LotSelectionV1::Fifo).unwrap(),
        BasisResultV1::Known {
            carrying_cost: money_of(usd(&c["carrying_cost"])),
            gross_gain: money_of(usd(&c["gross_gain"])),
            fees: money_of(usd(&"0".into())),
            net_result: money_of(usd(&c["gross_gain"])),
            remainder: remainder(&c["remainder"]),
        }
    );
    // A cash in lieu is always FIFO.
    let first_lot = id::<RecognitionId>(8204);
    refuses(
        BasisEngine::allocate(&state, leg, explicit(&[(first_lot, 1)])),
        "selection",
    );
    let request = cash_in_lieu_adoption();
    let plan = BasisEngine::adopt(&state, &request).unwrap();
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    // D gives back the 7.00 the cash in lieu credited, K gives up the
    // fraction's cost and G takes the gain.
    assert_eq!(balance_of(&next, DISPOSAL_CLEARING), Some(usd(&"0".into())));
    assert_eq!(balance_of(&next, K), Some(usd(&"32.67".into())));
    assert_eq!(balance_of(&next, G), Some(usd(&c["gain"])));
    let basis = basis_record(&next, 9000);
    assert_eq!(basis.disposal, DisposalV1::CashInLieu(id(8510)));
    assert_eq!(
        basis.shares,
        [known_share(
            8200,
            shares(&c["fraction"]),
            usd(&c["carrying_cost"]),
            remainder(&c["remainder"]),
        )]
    );
    assert_eq!(lots_on(&next, "2026-03-02"), split_lots(&o["adopted"]));
    // The preview reads the adopted record, and the cash in lieu is
    // adopted once.
    assert_eq!(
        BasisEngine::allocate(&next, leg, LotSelectionV1::Fifo).unwrap(),
        BasisEngine::allocate(&state, leg, LotSelectionV1::Fifo).unwrap()
    );
    let mut again = request.clone();
    again.id = id(9100);
    refuses(BasisEngine::adopt(&next, &again), "disposal");
    // Replay refuses the recognition without its disposal basis.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    rejected(
        &state,
        &candidate(&state, vec![plan.records[1].clone()], batch),
        ErrorClass::UnsupportedVersion,
    );
}

#[test]
fn cur_022_sale_after_split_uses_new_quantities() {
    let (state, rows) = split_once();
    let s = &oracle("split")["sale"];
    let known = BasisResultV1::Known {
        carrying_cost: money_of(usd(&s["carrying_cost"])),
        gross_gain: money_of(usd(&s["gross_gain"])),
        fees: money_of(usd(&s["fees"])),
        net_result: money_of(usd(&s["net_result"])),
        remainder: remainder(&s["remainder"]),
    };
    // Before the cash in lieu's basis is adopted it still counts as FIFO
    // consumption, so the sale previews the same basis.
    let early = trades(&state, &rows, &[(8240, Sell, "split-sale")]);
    assert_eq!(fifo(&early, 8240), known);
    let adopted_first = adopted(&state, &cash_in_lieu_adoption());
    let sold = trades(&adopted_first, &rows, &[(8240, Sell, "split-sale")]);
    assert_eq!(fifo(&sold, 8240), known);
    let request = adoption(
        9020,
        8240,
        "2026-04-01",
        &[
            (DISPOSAL_CLEARING, usd(&"30.00".into())),
            (K, usd(&s["carrying_cost"]).checked_neg().unwrap()),
            (G, usd(&s["gross_gain"]).checked_neg().unwrap()),
        ],
    );
    let next = adopted(&sold, &request);
    assert_eq!(balance_of(&next, K), Some(usd(&"17.33".into())));
    // Once the later sale is adopted first, the cash in lieu is refused.
    let sale_first = adopted(&early, &request);
    refuses(
        BasisEngine::adopt(&sale_first, &cash_in_lieu_adoption()),
        "disposal",
    );
}

#[test]
fn cur_022_unknown_cash_in_lieu_still_consumes() {
    // The first buy's cash side is missing, so its lot has an unknown cost
    // and the cash in lieu that FIFO takes from it can never be adopted.
    let (state, rows) = basis_trading_of(
        &declaration(SECA, "SCA", "SYN-0001", 0),
        include_str!("../../../fixtures/investments/basis/split-cash-b.csv"),
        include_str!("../../../fixtures/investments/basis/split-quantity-q.csv"),
    );
    let uncosted = trade(
        &state,
        8200,
        Buy,
        None,
        Some(&rows.quantity["split-buy-1"]),
        0,
    );
    let state = traded(&state, &uncosted);
    let state = trades(&state, &rows, &[(8220, Buy, "split-buy-2")]);
    let plan = InvestmentEngine::act(&state, &three_for_two(&state, &rows)).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let leg = id::<LegId>(CASH_IN_LIEU_LEG);
    assert_eq!(
        BasisEngine::allocate(&state, leg, LotSelectionV1::Fifo).unwrap(),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::UnknownCost
        }
    );
    refuses(
        BasisEngine::adopt(&state, &cash_in_lieu_adoption()),
        "disposal",
    );
    // The later sale counts the cash in lieu's 0.5 as consumed, takes the
    // unknown lot's remaining 1 and one known share at 26.00 ÷ 3.
    let sold = trades(&state, &rows, &[(8240, Sell, "split-sale")]);
    let s = &oracle("split")["sale"];
    assert_eq!(
        fifo(&sold, 8240),
        BasisResultV1::Partial {
            known: KnownPartV1 {
                quantity: quantity_of(balance(1, SECA_UNIT)),
                carrying_cost: money_of(usd(&"8.67".into())),
                remainder: remainder(&s["remainder"]),
            },
            unknown_quantity: quantity_of(balance(1, SECA_UNIT)),
        }
    );
}

#[test]
fn cur_022_unsupported_action_keeps_basis_unknown() {
    let (state, rows) = split_once();
    let state = adopted(&state, &cash_in_lieu_adoption());
    let mut merger = merger_on("2026-03-15");
    merger.id = id(8600);
    let plan = InvestmentEngine::act(&state, &merger).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let state = trades(&state, &rows, &[(8240, Sell, "split-sale")]);
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::UnresolvedAction(id(8600))
        }
    );
}

#[test]
fn cur_022_inexact_split_leaves_basis_unknown() {
    // A 2-for-3 split leaves P's 3 shares as 2, but the first lot's 1 share
    // as 2/3, which has no decimal form.
    let (state, rows) = split_world();
    let mut request = seca_split_on(units(-1, SECA_UNIT), "2026-03-02");
    request.split_mut().split = ratio(2, 3);
    let plan = InvestmentEngine::act(&state, &request).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let state = trades(&state, &rows, &[(8240, Sell, "split-sale")]);
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::Split
        }
    );
    let refused = BasisEngine::lots(&state, id(P), civil("2026-04-01")).unwrap_err();
    assert_eq!(refused.class, ErrorClass::PrecisionOrOverflow);
    assert_eq!(lots_on(&state, "2026-03-01").len(), 2);
}

/// Position P2 holds SECA on quantity account 6180 with carrying account
/// 6190.
const P2: u32 = 6210;
const Q2: u32 = 6180;
const K2: u32 = 6190;

/// `state` with position P2 declared, and the accounts of `others` too.
fn with_p2(state: &DomainState, others: &[CatalogRequestV1]) -> DomainState {
    let mut state = state.clone();
    for request in [
        account(Q2, unit_id(SECA_UNIT), AccountOriginV1::External),
        account(K2, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
    ]
    .iter()
    .chain(others)
    {
        let plan = CatalogEngine::set(&state, request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    let plan = InvestmentEngine::declare_position(&state, &position(P2, SECA, Q2, K2)).unwrap();
    commit_metadata(&mut state, &plan);
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    state
}

/// Trade `n` of `side` on P2 with both sides of `row` and no fee.
fn p2_trade(state: &DomainState, rows: &Rows, n: u32, side: TradeSideV1, row: &str) -> DomainState {
    let request = trade(
        state,
        n,
        side,
        Some(&rows.cash[row]),
        Some(&rows.quantity[row]),
        0,
    );
    traded(state, &on_p2(request))
}

/// `request`, a trade on P, made a trade on P2: its quantity moves Q2 and
/// its cost K2.
fn on_p2(mut request: TradeRequestV1) -> TradeRequestV1 {
    request.position = id(P2);
    if let Some(quantity) = &mut request.quantity {
        quantity.leg.account_id = account_id(Q2);
    }
    for posting in &mut request.terms.postings {
        if posting.account_id == account_id(Q) {
            posting.account_id = account_id(Q2);
        } else if posting.account_id == account_id(K) {
            posting.account_id = account_id(K2);
        }
    }
    request
}

/// `state` with position P2 declared and trade `n`, a buy of `row` on it.
fn other_position_buy(state: &DomainState, rows: &Rows, n: u32, row: &str) -> DomainState {
    p2_trade(&with_p2(state, &[]), rows, n, Buy, row)
}

/// The lot of trade `n`'s buy.
fn lot_of(n: u32) -> RecognitionId {
    id::<RecognitionId>(n + 4)
}

/// The opening cohort's lot in `cohort()`.
fn opening_lot() -> RecognitionId {
    id::<RecognitionId>(7503)
}

/// An explicit selection of each `(lot, quantity in whole SECA)`, with the
/// owner's attributed choice.
fn explicit(lots: &[(RecognitionId, i128)]) -> LotSelectionV1 {
    LotSelectionV1::Explicit {
        acquisitions: lots
            .iter()
            .map(|(lot, quantity)| SelectedLotV1 {
                lot: *lot,
                quantity: quantity_of(balance(*quantity, SECA_UNIT)),
            })
            .collect(),
        attributed_choice: InterpretationV1 {
            evidence: vec![id(8000)],
            reason: "Owner attributes the sale to the March purchase".into(),
            ..interpretation()
        },
    }
}

/// Adoption 9000 of the cohort sale 8240 under `selection`, posting D
/// +390.00, K −360.00 and G −30.00 on 2026-04-01.
fn explicit_adoption(selection: LotSelectionV1) -> DisposalBasisRequestV1 {
    let o = oracle("explicit_choice");
    let mut request = adoption(
        9000,
        8240,
        "2026-04-01",
        &[
            (DISPOSAL_CLEARING, usd(&o["disposal"])),
            (K, usd(&o["carrying"])),
            (G, usd(&o["gain"])),
        ],
    );
    request.selection = selection;
    request
}

/// The opening lot in `cohort()` with `remaining` SECA left.
fn opening_with(remaining: &Value) -> LotV1 {
    LotV1 {
        recognition: opening_lot(),
        acquired: SourceValue::Unknown,
        quantity: quantity_of(balance(10, SECA_UNIT)),
        remaining: quantity_of(shares(remaining)),
        cost: SourceValue::Unknown,
        remaining_cost: SourceValue::Unknown,
    }
}

/// The March lot in `cohort()` with what `o` says it has left.
fn march_lot(o: &Value) -> LotV1 {
    lot(
        8200,
        "2026-03-02",
        (balance(5, SECA_UNIT), shares(&o["lot_remaining"])),
        (known(balance(600, 1)), known(usd(&o["lot_remaining_cost"]))),
    )
}

#[test]
fn cur_022_2_explicit_choice_needs_support_and_preview() {
    let (opened, rows) = cohort();
    let state = trades(&opened, &rows, &[(8240, Sell, "cohort-sale-3")]);
    let o = oracle("explicit_choice");
    let selection = explicit(&[(lot_of(8200), 3)]);
    let disposal = id::<LegId>(8243);
    let known_basis = BasisResultV1::Known {
        carrying_cost: money_of(usd(&o["carrying_cost"])),
        gross_gain: money_of(usd(&o["gross_gain"])),
        fees: money_of(usd(&o["fees"])),
        net_result: money_of(usd(&o["net_result"])),
        remainder: Fraction::ZERO,
    };
    // The preview takes the March lot's cost, where FIFO takes the opening's
    // unknown cost first.
    assert_eq!(
        BasisEngine::allocate(&state, disposal, selection.clone()).unwrap(),
        known_basis
    );
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::UnknownCost
        }
    );

    let request = explicit_adoption(selection.clone());
    let plan = BasisEngine::adopt(&state, &request).unwrap();
    let recognition = only_recognition(&plan);
    let posted: Vec<(AccountId, Amount)> = recognition
        .postings
        .iter()
        .map(|p| (p.account_id, p.amount))
        .collect();
    assert_eq!(
        posted,
        [
            (account_id(DISPOSAL_CLEARING), usd(&o["disposal"])),
            (account_id(K), usd(&o["carrying"])),
            (account_id(G), usd(&o["gain"])),
        ]
    );
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    // The record keeps who chose and why, and the March lot's share.
    let basis = basis_record(&next, 9000);
    assert_eq!(basis.selection, selection);
    let encoded = serde_json::to_value(&basis.selection).unwrap();
    assert_eq!(encoded["kind"], "Explicit");
    assert_eq!(
        encoded["value"]["attributed_choice"]["reason"],
        "Owner attributes the sale to the March purchase"
    );
    let mut unknown_field = encoded;
    unknown_field["value"]["note"] = "synthetic".into();
    let error = serde_json::from_value::<LotSelectionV1>(unknown_field).unwrap_err();
    assert!(
        error.to_string().contains("unknown field `note`"),
        "{error}"
    );
    assert_eq!(
        basis.shares,
        [known_share(
            8200,
            balance(3, SECA_UNIT),
            usd(&o["carrying_cost"]),
            Fraction::ZERO
        )]
    );
    assert_eq!(
        BasisEngine::allocate(&next, disposal, selection).unwrap(),
        known_basis
    );
    assert_eq!(
        lots_on(&next, "2026-04-01"),
        [opening_with(&o["opening_remaining"]), march_lot(&o)]
    );

    // Replay derives the explicit allocation again, so the same records
    // with a FIFO selection are refused.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let mut records = plan.records.clone();
    if let AuthoritativeRecordV1::DisposalBasis(b) = &mut records[0] {
        b.selection = LotSelectionV1::Fifo;
    }
    rejected(&state, &candidate(&state, records, batch), "disposal");
}

#[test]
fn cur_022_2_explicit_choice_refusals() {
    let (opened, rows) = cohort();
    let state = trades(
        &opened,
        &rows,
        &[(8240, Sell, "cohort-sale-3"), (8260, Buy, "late-buy")],
    );
    let state = other_position_buy(&state, &rows, 8280, "other-buy");
    let disposal = id::<LegId>(8243);
    let refused = |selection: LotSelectionV1, field: &'static str| {
        refuses(
            BasisEngine::allocate(&state, disposal, selection.clone()),
            field,
        );
        refuses(
            BasisEngine::adopt(&state, &explicit_adoption(selection)),
            field,
        );
    };
    let supported = explicit(&[(lot_of(8200), 3)]);
    assert!(BasisEngine::adopt(&state, &explicit_adoption(supported.clone())).is_ok());

    // A choice with no attribution: no reason, or not the owner's.
    let LotSelectionV1::Explicit { acquisitions, .. } = supported.clone() else {
        panic!("an explicit selection")
    };
    for attributed_choice in [
        InterpretationV1 {
            reason: " ".into(),
            ..interpretation()
        },
        InterpretationV1 {
            authority: AuthorityKind::Source,
            ..interpretation()
        },
    ] {
        refused(
            LotSelectionV1::Explicit {
                acquisitions: acquisitions.clone(),
                attributed_choice,
            },
            "selection.attributed_choice",
        );
    }
    // A lot bought on 2026-04-15, after the sale.
    refused(explicit(&[(lot_of(8260), 3)]), "selection.acquisitions");
    // The opening, whose acquisition date is unknown.
    refused(explicit(&[(opening_lot(), 3)]), "selection.acquisitions");
    // 6 from the 5-SECA lot.
    refused(explicit(&[(lot_of(8200), 6)]), "selection.acquisitions");
    // A lot of another position.
    refused(explicit(&[(lot_of(8280), 3)]), "selection.acquisitions");
    // A total other than the sale's, and a lot named twice.
    refused(explicit(&[(lot_of(8200), 2)]), "selection.acquisitions");
    refused(
        explicit(&[(lot_of(8200), 1), (lot_of(8200), 2)]),
        "selection.acquisitions",
    );

    // Once the cohort sale takes 3 from the March lot, it has 2 left: a sale
    // of 4 on 2026-05-01 may take 2 from it and 2 from the April lot, but
    // not 3 from it.
    let adopted_state = adopted(&state, &explicit_adoption(supported));
    let later = trades(&adopted_state, &rows, &[(8300, Sell, "cohort-sale-4")]);
    let disposal = id::<LegId>(8303);
    let beyond = explicit(&[(lot_of(8200), 3), (lot_of(8260), 1)]);
    refuses(
        BasisEngine::allocate(&later, disposal, beyond),
        "selection.acquisitions",
    );
    let o = oracle("explicit_two_lots");
    let within = explicit(&[(lot_of(8200), 2), (lot_of(8260), 2)]);
    assert_eq!(
        BasisEngine::allocate(&later, disposal, within).unwrap(),
        BasisResultV1::Known {
            carrying_cost: money_of(usd(&o["carrying_cost"])),
            gross_gain: money_of(usd(&o["gross_gain"])),
            fees: money_of(usd(&"0".into())),
            net_result: money_of(usd(&o["gross_gain"])),
            remainder: Fraction::ZERO,
        }
    );
}

#[test]
fn cur_022_explicit_then_fifo() {
    let (opened, rows) = cohort();
    let state = trades(&opened, &rows, &[(8240, Sell, "cohort-sale-3")]);
    let selection = explicit(&[(lot_of(8200), 3)]);
    let state = adopted(&state, &explicit_adoption(selection));
    let state = trades(&state, &rows, &[(8300, Sell, "cohort-sale-4")]);
    // FIFO takes the 10 unknown opening shares first.
    assert_eq!(
        fifo(&state, 8300),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::UnknownCost
        }
    );
    let o = oracle("explicit_then_fifo");
    assert_eq!(
        lots_on(&state, "2026-05-01"),
        [opening_with(&o["opening_remaining"]), march_lot(&o)]
    );
}

/// The adoption of the 0.35 SECA sale's basis on 2026-03-02 as basis 9000.
fn fractional_adoption() -> DisposalBasisRequestV1 {
    let o = oracle("fractional_adoption");
    adoption(
        9000,
        8240,
        "2026-03-02",
        &[
            (DISPOSAL_CLEARING, usd(&o["disposal"])),
            (K, usd(&o["carrying"])),
            (G, usd(&o["gain"])),
        ],
    )
}

/// A source revision of the imported row `binding`, as observation `n` and
/// parse product `n + 1`, that reports `amount`.
fn revised(
    state: &mut DomainState,
    binding: &SourceFacetBindingV1,
    n: u32,
    amount: Amount,
) -> SourceFacetBindingV1 {
    let Some(AuthoritativeRecordV1::ObservationVersion(prior)) =
        state.records().get(&RecordId::from(binding.observation))
    else {
        panic!("an imported row")
    };
    let mut observation = prior.clone();
    observation.id = id(n);
    observation.revision = prior.revision.after(prior.id).unwrap();
    let Some(AuthoritativeRecordV1::AddressedParseProduct(product)) =
        state.records().get(&RecordId::from(binding.parse_product))
    else {
        panic!("its parse product")
    };
    let mut product = product.clone();
    product.id = id(n + 1);
    product.product.source_version_id = id(n);
    product.product.facets[0].amount = SourceValue::Known(amount);
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::ObservationVersion(observation));
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::AddressedParseProduct(product));
    SourceFacetBindingV1 {
        observation: id(n),
        parse_product: id(n + 1),
        facet: binding.facet,
        amount,
    }
}

/// Trade request `n` with both sides and no fee, its legs and postings
/// moved to `day` when one is given.
fn retrade(
    state: &DomainState,
    n: u32,
    side: TradeSideV1,
    (cash, quantity): (&SourceFacetBindingV1, &SourceFacetBindingV1),
    day: Option<&str>,
) -> TradeRequestV1 {
    let mut request = trade(state, n, side, Some(cash), Some(quantity), 0);
    if let Some(day) = day {
        let on = date(day);
        for adopted in [&mut request.cash, &mut request.quantity]
            .into_iter()
            .flatten()
        {
            adopted.leg.effective = on.clone();
            adopted.leg.posting = on.clone();
        }
        for posting in &mut request.terms.postings {
            posting.effective = on.clone();
            posting.posting = on.clone();
        }
        request.terms.bookkeeping_date = on;
    }
    request
}

/// The recognition `request` derives.
fn recognition_of(request: &TradeRequestV1) -> RecognitionV1 {
    let legs: Vec<&AdoptedLegV1> = [&request.cash, &request.quantity]
        .into_iter()
        .flatten()
        .collect();
    let days: Vec<Date> = request
        .terms
        .postings
        .iter()
        .map(|p| match &p.effective {
            TemporalValue::Date { civil, .. } => *civil,
            _ => panic!("a civil date"),
        })
        .collect();
    RecognitionV1 {
        id: request.terms.recognition_id,
        lineage: request.terms.lineage,
        postings: request.terms.postings.clone(),
        kind: RecognitionKind::Activity,
        evidence_allocations: legs
            .iter()
            .flat_map(|l| l.leg.allocations.clone())
            .collect(),
        leg_ids: legs.iter().map(|l| l.leg.id).collect(),
        scope: DateScope {
            start: days.iter().min().copied(),
            end: days.iter().max().copied(),
            basis: DateBasis::Effective,
        },
        bookkeeping_date: request.terms.bookkeeping_date.clone(),
        date_policy: request.terms.date_policy.clone(),
    }
}

/// The plan, under revision 8390, that replaces the trade whose recognition
/// is `retired` with `request`.
fn replace_trade(
    state: &DomainState,
    retired: RecognitionId,
    request: &TradeRequestV1,
) -> Result<DecisionPlan, EngineError> {
    let correction = CorrectionV1 {
        active_recognition: retired,
        replacement: vec![recognition_of(request)],
        remapping: vec![],
        reason: "Synthetic trade correction".into(),
    };
    CorrectionEngine::replace_trade(state, id(8390), &correction, request)
}

/// The recognition of trade `n`.
fn recognition(n: u32) -> RecognitionId {
    id::<RecognitionId>(n + 4)
}

/// The trade correction revision `plan` holds first.
fn trade_revision(plan: &DecisionPlan) -> &RecognitionCorrectionRevisionV1 {
    let Some(AuthoritativeRecordV1::RecognitionCorrectionRevision(revision)) = plan.records.first()
    else {
        panic!("the revision first")
    };
    revision
}

/// The disposal bases and lot transfers the trade correction in `plan`
/// retires.
fn retired_allocations(plan: &DecisionPlan) -> (&[DisposalBasisId], &[LotTransferId]) {
    let RecognitionCorrectionRemapV1::ReplacedTrade {
        retired_disposal_bases,
        retired_lot_transfers,
        ..
    } = &trade_revision(plan).remap_disposition
    else {
        panic!("a trade correction")
    };
    (retired_disposal_bases, retired_lot_transfers)
}

/// `state` holding balance claim 8950 on B through 2026-03-31. Replay
/// derives a committed claim again from its request, so the claim is placed
/// in the state.
fn claimed(state: &DomainState) -> DomainState {
    claimed_on(state, B, "2026-03-31")
}

/// `state` holding claim 8950 on `account` through `end`, as `claimed`
/// places it.
fn claimed_on(state: &DomainState, account: u32, end: &str) -> DomainState {
    let fixtures: Vec<AuthoritativeRecordV1> =
        serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json")).unwrap();
    let Some(AuthoritativeRecordV1::ReconciliationClaim(mut claim)) = fixtures
        .into_iter()
        .find(|r| matches!(r, AuthoritativeRecordV1::ReconciliationClaim(_)))
    else {
        panic!("a claim fixture")
    };
    claim.id = id(8950);
    claim.scope = vec![account_id(account)];
    claim.cutoffs = DateScope {
        start: None,
        end: Some(civil(end)),
        basis: DateBasis::Effective,
    };
    claim.status = ReconciliationStatus::Proposed;
    let mut state = state.clone();
    state
        .records_mut()
        .insert(AuthoritativeRecordV1::ReconciliationClaim(claim));
    state
}

fn known_basis(carrying_cost: &Value, gross_gain: &Value) -> BasisResultV1 {
    BasisResultV1::Known {
        carrying_cost: money_of(usd(carrying_cost)),
        gross_gain: money_of(usd(gross_gain)),
        fees: money_of(usd(&"0".into())),
        net_result: money_of(usd(gross_gain)),
        remainder: Fraction::ZERO,
    }
}

#[test]
fn cur_022_4_cost_correction_reverses_gain() {
    let (_, rows) = basis_trading();
    let sold = adopted(&fractional(), &fractional_adoption());
    let mut state = claimed(&sold);
    let o = oracle("cost_correction");
    // A revised cash row reports the first buy at 33.00.
    let cash = revised(
        &mut state,
        &rows.cash["fifo-buy-1"],
        8700,
        usd(&o["revised_cash"]),
    );
    let request = retrade(
        &state,
        8400,
        Buy,
        (&cash, &rows.quantity["fifo-buy-1"]),
        None,
    );
    let plan = replace_trade(&state, recognition(8200), &request).unwrap();
    assert_eq!(
        trade_revision(&plan),
        &RecognitionCorrectionRevisionV1 {
            id: id(8390),
            prior_recognition: recognition(8200),
            replacement_recognition: Some(recognition(8400)),
            reason: "Synthetic trade correction".into(),
            remap_disposition: RecognitionCorrectionRemapV1::ReplacedTrade {
                retired_trade: id(8200),
                replacement_trade: id(8400),
                retired_disposal_bases: vec![id(9000)],
                retired_lot_transfers: vec![],
            },
        }
    );
    assert!(plan.invalidations.contains(&id(8950)));
    // One commit reverses the buy, adds its replacement and reverses the
    // allocation at its own date.
    let good = planned(&state, &plan);
    let entries: Vec<(RecognitionId, bool, String)> = good
        .batch
        .operations
        .iter()
        .map(|op| match op {
            FrozenNativeOperationV1::Entry(e) => {
                (e.recognition_id, e.reverses.is_some(), e.value_date.clone())
            }
            _ => panic!("entries only"),
        })
        .collect();
    assert_eq!(
        entries,
        [
            (recognition(8200), true, "2026-02-02".into()),
            (recognition(8400), false, "2026-02-02".into()),
            (id::<RecognitionId>(9001), true, "2026-03-02".into()),
        ]
    );
    let next = admit(&state, &good).unwrap();
    assert_eq!(
        balance_of(&next, DISPOSAL_CLEARING),
        Some(usd(&o["disposal_after"]))
    );
    assert_eq!(balance_of(&next, G), None);
    assert_eq!(balance_of(&next, K), Some(usd(&o["carrying_after"])));
    assert!(next.claim_invalidated(id(8950)));
    assert_eq!(
        fifo(&next, 8240),
        known_basis(&o["carrying_cost"], &o["gross_gain"])
    );
    // Replay through the commit before still shows the adopted basis.
    assert_eq!(
        fifo(&state, 8240),
        known_basis(&o["prior_carrying_cost"], &o["prior_gross_gain"])
    );
    // The sale may be adopted again from the fresh preview.
    let again = adoption(
        9050,
        8240,
        "2026-03-02",
        &[
            (DISPOSAL_CLEARING, usd(&"52.50".into())),
            (K, usd(&o["carrying_cost"]).checked_neg().unwrap()),
            (G, usd(&o["gross_gain"]).checked_neg().unwrap()),
        ],
    );
    let readopted = adopted(&next, &again);
    assert_eq!(
        balance_of(&readopted, G),
        Some(usd(&o["gross_gain"]).checked_neg().unwrap())
    );

    // Replay refuses the commit without the allocation's reversal, and a
    // revision that does not list it.
    let alone = AccountingAdapter::freeze(
        &AccountingIntent::Corrections(vec![match &plan.accounting {
            AccountingIntent::Corrections(all) => all[0].clone(),
            other => panic!("several corrections, not {other:?}"),
        }]),
        &state,
    )
    .unwrap();
    rejected(
        &state,
        &invalidating(&state, plan.records.clone(), &plan.invalidations, alone),
        ErrorClass::InvalidReference,
    );
    let mut records = plan.records.clone();
    let AuthoritativeRecordV1::RecognitionCorrectionRevision(forged) = &mut records[0] else {
        panic!("the revision first")
    };
    forged.remap_disposition = RecognitionCorrectionRemapV1::ReplacedTrade {
        retired_trade: id(8200),
        replacement_trade: id(8400),
        retired_disposal_bases: vec![],
        retired_lot_transfers: vec![],
    };
    let mut forged = plan.clone();
    forged.records = records;
    rejected(&state, &planned(&state, &forged), "records");
}

#[test]
fn cur_022_4_date_correction_reorders_fifo() {
    let (_, rows) = basis_trading();
    let state = adopted(&fractional(), &fractional_adoption());
    let o = oracle("date_correction");
    let moved = o["moved_to"].as_str().unwrap();
    let request = retrade(
        &state,
        8400,
        Buy,
        (&rows.cash["fifo-buy-2"], &rows.quantity["fifo-buy-2"]),
        Some(moved),
    );
    let plan = replace_trade(&state, recognition(8220), &request).unwrap();
    assert_eq!(retired_allocations(&plan), (&[id(9000)][..], &[][..]));
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(
        fifo(&next, 8240),
        known_basis(&o["carrying_cost"], &o["gross_gain"])
    );
    // The fresh preview takes the moved buy first: 0.20 at 24.00, then 0.15
    // of the first buy at 15.00.
    let again = adoption(
        9050,
        8240,
        "2026-03-02",
        &[
            (DISPOSAL_CLEARING, usd(&"52.50".into())),
            (K, usd(&o["carrying_cost"]).checked_neg().unwrap()),
            (G, usd(&o["gross_gain"]).checked_neg().unwrap()),
        ],
    );
    let readopted = adopted(&next, &again);
    let share = |k: usize, n: u32| {
        let [quantity, cost] = [0, 1].map(|i| o["shares"][k][i].clone());
        known_share(n, shares(&quantity), usd(&cost), Fraction::ZERO)
    };
    assert_eq!(
        basis_record(&readopted, 9050).shares,
        [share(0, 8400), share(1, 8200)]
    );
}

/// P after both fractional buys, the 0.35 SECA sale, the 0.10 SECA sale on
/// 2026-03-20 and the 0.20 SECA buy on 2026-04-01, with both sales adopted.
fn both_adopted(rows: &Rows) -> DomainState {
    let (base, _) = basis_trading();
    let state = trades(
        &base,
        rows,
        &[
            (8200, Buy, "fifo-buy-1"),
            (8220, Buy, "fifo-buy-2"),
            (8240, Sell, "fifo-sale"),
            (8260, Sell, "fifo-sale-2"),
            (8280, Buy, "fifo-buy-3"),
        ],
    );
    let o = oracle("quantity_correction");
    let second = adoption(
        9020,
        8260,
        "2026-03-20",
        &[
            (DISPOSAL_CLEARING, usd(&o["second_disposal"])),
            (K, usd(&o["second_carrying"])),
            (G, usd(&o["second_gain"])),
        ],
    );
    adopted(&adopted(&state, &fractional_adoption()), &second)
}

#[test]
fn cur_022_4_quantity_correction_reverses_later_allocations() {
    let (_, rows) = basis_trading();
    let both = both_adopted(&rows);
    let o = oracle("quantity_correction");
    assert_eq!(balance_of(&both, K), Some(usd(&o["carrying_before"])));
    assert_eq!(balance_of(&both, G), Some(usd(&o["gain_before"])));

    // A revised quantity row reports the 2026-02-09 buy as 0.25 SECA.
    let mut state = both.clone();
    let quantity = revised(
        &mut state,
        &rows.quantity["fifo-buy-2"],
        8700,
        shares(&o["revised_quantity"]),
    );
    let request = retrade(
        &state,
        8400,
        Buy,
        (&rows.cash["fifo-buy-2"], &quantity),
        None,
    );
    let plan = replace_trade(&state, recognition(8220), &request).unwrap();
    assert_eq!(
        retired_allocations(&plan),
        (&[id(9000), id(9020)][..], &[][..])
    );
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balance_of(&next, G), None);
    assert_eq!(balance_of(&next, K), Some(usd(&o["carrying_after"])));
    assert_eq!(
        balance_of(&next, DISPOSAL_CLEARING),
        Some(usd(&o["disposal_after"]))
    );
    assert_eq!(
        fifo(&next, 8240),
        known_basis(&o["first_carrying_cost"], &o["first_gross_gain"])
    );
    assert_eq!(
        fifo(&next, 8260),
        known_basis(&o["second_carrying_cost"], &o["second_gross_gain"])
    );

    // Correcting the buy on 2026-04-01, after both sales, reverses neither.
    let request = retrade(
        &both,
        8400,
        Buy,
        (&rows.cash["fifo-buy-3"], &rows.quantity["fifo-buy-3"]),
        Some("2026-04-03"),
    );
    let plan = replace_trade(&both, recognition(8280), &request).unwrap();
    assert_eq!(retired_allocations(&plan), (&[][..], &[][..]));
    assert!(matches!(&plan.accounting, AccountingIntent::Corrections(c) if c.len() == 1));
    let next = admit(&both, &planned(&both, &plan)).unwrap();
    assert_eq!(balance_of(&next, G), Some(usd(&o["gain_before"])));
    assert_eq!(balance_of(&next, K), Some(usd(&o["carrying_before"])));
    assert_eq!(fifo(&next, 8240), fifo(&both, 8240));
    assert_eq!(fifo(&next, 8260), fifo(&both, 8260));
}

/// Income account I for the reinvested dividend.
const INCOME: u32 = 6260;

/// P with the CUR-021 action rows imported and the 50 USD dividend
/// reinvested in 0.4 SECA as reinvestment 8400, whose buy is trade 8420.
fn reinvested() -> (DomainState, Rows) {
    let mut state = world();
    let income = account(INCOME, unit_id(1), control(ControlRoleV1::IncomeFlow));
    let plan = CatalogEngine::set(&state, &income).unwrap();
    commit_metadata(&mut state, &plan);
    let plan = InvestmentEngine::declare_position(&state, &position(P, SECA, Q, K)).unwrap();
    commit_metadata(&mut state, &plan);
    for mapping in state.accounting_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.uuid().simple());
    }
    let rows = Rows {
        cash: import(
            &mut state,
            include_str!("../../../fixtures/investments/quantity/actions-cash-b.csv"),
            investments::usd(),
            8000,
        ),
        quantity: import(
            &mut state,
            include_str!("../../../fixtures/investments/quantity/actions-quantity-q.csv"),
            seca().unit,
            8100,
        ),
    };
    let received = &rows.cash["dividend"];
    let mut dividend = posted(received.clone(), 8410, INCOME);
    let day = row_date(&state, received);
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
        &state,
        8420,
        Buy,
        Some(&rows.cash["reinvest"]),
        Some(&rows.quantity["reinvest"]),
        0,
    );
    let request = ReinvestmentRequestV1 {
        id: id(8400),
        dividend,
        purchase,
    };
    let plan = InvestmentEngine::reinvest(&state, &request).unwrap();
    (admit(&state, &planned(&state, &plan)).unwrap(), rows)
}

#[test]
fn cur_022_trade_correction_refusals() {
    let (_, rows) = basis_trading();
    let state = adopted(&fractional(), &fractional_adoption());
    let buy = (&rows.cash["fifo-buy-1"], &rows.quantity["fifo-buy-1"]);
    let version = ErrorClass::UnsupportedVersion;
    let refused = |state: &DomainState,
                   retired: RecognitionId,
                   request: &TradeRequestV1,
                   refusal: Refusal| {
        let before = (
            state.through(),
            state.domain_digest(),
            state.records().clone(),
        );
        refuses(replace_trade(state, retired, request), refusal);
        assert_eq!(
            (
                state.through(),
                state.domain_digest(),
                state.records().clone()
            ),
            before
        );
    };
    // A replacement that binds another fact: the cash row of another buy.
    let other = retrade(
        &state,
        8400,
        Buy,
        (&rows.cash["known-buy"], &rows.quantity["fifo-buy-1"]),
        None,
    );
    refused(&state, recognition(8200), &other, "replacement".into());
    // A replacement for another position.
    let mut elsewhere = retrade(&state, 8400, Buy, buy, Some("2026-02-03"));
    elsewhere.position = id(6210);
    refused(&state, recognition(8200), &elsewhere, "position".into());
    // A second correction of the retired trade.
    let first = retrade(&state, 8400, Buy, buy, Some("2026-02-03"));
    let plan = replace_trade(&state, recognition(8200), &first).unwrap();
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    let second = retrade(&next, 8600, Buy, buy, Some("2026-02-04"));
    refused(
        &next,
        recognition(8200),
        &second,
        "active_recognition".into(),
    );
    // The replacement is the live tip and may be corrected in turn.
    let tip = CorrectionV1 {
        active_recognition: recognition(8400),
        replacement: vec![recognition_of(&second)],
        remapping: vec![],
        reason: "Synthetic trade correction".into(),
    };
    let plan = CorrectionEngine::replace_trade(&next, id(8590), &tip, &second).unwrap();
    admit(&next, &planned(&next, &plan)).unwrap();

    // The buy of a reinvested dividend.
    let (state, rows) = reinvested();
    let again = retrade(
        &state,
        8440,
        Buy,
        (&rows.cash["reinvest"], &rows.quantity["reinvest"]),
        Some("2026-11-16"),
    );
    refused(&state, recognition(8420), &again, version.into());

    // A split adjustment.
    let state = fractional();
    let split = seca_split_on(shares(&"0.15".into()), "2026-04-01");
    let plan = InvestmentEngine::act(&state, &split).unwrap();
    let split = admit(&state, &planned(&state, &plan)).unwrap();
    let request = retrade(&split, 8400, Buy, buy, Some("2026-02-03"));
    refused(&split, id::<RecognitionId>(8501), &request, version.into());
    // A buy before the split, moved after it: the split already posted the
    // quantity it held.
    let later = retrade(&split, 8400, Buy, buy, Some("2026-04-02"));
    refused(&split, recognition(8200), &later, version.into());
    // That correction is unsupported until #220 corrects splits.
    assert_eq!(
        replace_trade(&split, recognition(8200), &later).unwrap_err(),
        EngineError::version()
    );
}

#[test]
fn cur_022_4_sale_correction_reverses_own_allocation() {
    let (_, rows) = basis_trading();
    let mut state = adopted(&fractional(), &fractional_adoption());
    let o = oracle("sale_correction");
    // A revised cash row reports the sale's proceeds as 56.00.
    let cash = revised(
        &mut state,
        &rows.cash["fifo-sale"],
        8700,
        usd(&o["revised_proceeds"]),
    );
    let request = retrade(
        &state,
        8400,
        Sell,
        (&cash, &rows.quantity["fifo-sale"]),
        None,
    );
    let plan = replace_trade(&state, recognition(8240), &request).unwrap();
    assert_eq!(retired_allocations(&plan), (&[id(9000)][..], &[][..]));
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balance_of(&next, G), None);
    assert_eq!(
        balance_of(&next, DISPOSAL_CLEARING),
        Some(usd(&o["revised_proceeds"]).checked_neg().unwrap())
    );
    // The replacement sale previews FIFO and is adopted again.
    assert_eq!(
        fifo(&next, 8400),
        known_basis(&o["carrying_cost"], &o["gross_gain"])
    );
    let again = adoption(
        9050,
        8400,
        "2026-03-02",
        &[
            (DISPOSAL_CLEARING, usd(&o["revised_proceeds"])),
            (K, usd(&o["carrying_cost"]).checked_neg().unwrap()),
            (G, usd(&o["gross_gain"]).checked_neg().unwrap()),
        ],
    );
    let readopted = adopted(&next, &again);
    assert_eq!(
        balance_of(&readopted, G),
        Some(usd(&o["gross_gain"]).checked_neg().unwrap())
    );
    assert_eq!(
        balance_of(&readopted, DISPOSAL_CLEARING),
        Some(usd(&"0".into()))
    );
}

#[test]
fn cur_022_4_correction_keeps_earlier_cash_in_lieu() {
    let (state, rows) = split_once();
    let s = &oracle("split")["sale"];
    let with_cash = adopted(&state, &cash_in_lieu_adoption());
    let sold = trades(&with_cash, &rows, &[(8240, Sell, "split-sale")]);
    let request = adoption(
        9020,
        8240,
        "2026-04-01",
        &[
            (DISPOSAL_CLEARING, usd(&"30.00".into())),
            (K, usd(&s["carrying_cost"]).checked_neg().unwrap()),
            (G, usd(&s["gross_gain"]).checked_neg().unwrap()),
        ],
    );
    let both = adopted(&sold, &request);
    // Moving the sale a day later reverses its own allocation only: the cash
    // in lieu on the split's day precedes both dates.
    let moved = retrade(
        &both,
        8400,
        Sell,
        (&rows.cash["split-sale"], &rows.quantity["split-sale"]),
        Some("2026-04-02"),
    );
    let plan = replace_trade(&both, recognition(8240), &moved).unwrap();
    assert_eq!(retired_allocations(&plan), (&[id(9020)][..], &[][..]));
    let next = admit(&both, &planned(&both, &plan)).unwrap();
    let reversed = &next.accounting().unwrap().reversed;
    assert!(!reversed.contains(&id::<RecognitionId>(9001)));
    assert!(reversed.contains(&id::<RecognitionId>(9021)));
    // The moved sale previews the same basis after the adopted cash in lieu.
    assert_eq!(fifo(&next, 8400), fifo(&sold, 8240));
}

/// Clearing account T holds SECA in transit between Q and Q2.
const T: u32 = 6280;

/// `state` with position P2 declared for account Y and T committed.
fn with_destination(state: &DomainState) -> DomainState {
    let clearing = account(T, unit_id(SECA_UNIT), control(ControlRoleV1::Clearing));
    with_p2(state, &[clearing])
}

/// Account X's P bought 6 SECA for 600.00 on 2026-02-02 (trade 8200) and 4
/// for 480.00 on 2026-03-02 (trade 8220); account Y's P2 is empty.
fn transferring() -> (DomainState, Rows) {
    let (state, rows) = basis_trading();
    let state = with_destination(&state);
    let bought = trades(
        &state,
        &rows,
        &[(8200, Buy, "transfer-buy-1"), (8220, Buy, "transfer-buy-2")],
    );
    (bought, rows)
}

/// The transfer family from `base`, identity `base + 50`, that moves `quantity`
/// SECA out of Q on 2026-11-03 and into Q2 on 2026-11-05 through T, with
/// its capture 7701.
fn family(state: &mut DomainState, quantity: &str, base: u32) -> AssociationRequestV1 {
    let sent = format!("-{quantity}");
    let rows = security_transfers::movement_rows(&[
        ("send-x", "2026-11-03", &sent, "SCA"),
        ("receipt-y", "2026-11-05", quantity, "SCA"),
    ]);
    let capture = association_fixtures::retained_relationships(state, 7700, rows.clone());
    let legs = [(Q, 0, SECA_UNIT, T), (Q2, 1, SECA_UNIT, T)];
    security_transfers::security_family(capture, &rows, base, &legs)
}

/// `state` after family 7850, which moves `quantity` SECA, commits.
fn moved(state: &DomainState, quantity: &str) -> DomainState {
    let mut state = state.clone();
    let family = family(&mut state, quantity, 7800);
    let plan = IdentityEngine::associate(&state, &family).unwrap();
    admit(&state, &planned(&state, &plan)).unwrap()
}

/// Lot transfer request `n` for family 7850 into P2 under `selection`,
/// moving `cost` from K to K2 on 2026-11-03 when one is given.
fn lot_transfer(n: u32, selection: LotSelectionV1, cost: Option<Amount>) -> LotTransferRequestV1 {
    let on = date("2026-11-03");
    let posting = |k: u32, account: u32, amount: Amount| PostingV1 {
        id: id(n + k),
        account_id: account_id(account),
        amount,
        effective: on.clone(),
        posting: on.clone(),
    };
    LotTransferRequestV1 {
        id: id(n),
        family: id(7850),
        selection,
        destination: id(P2),
        terms: cost.map(|cost| RecognitionTermsV1 {
            recognition_id: id::<RecognitionId>(n + 1),
            lineage: id(n + 2),
            postings: vec![
                posting(3, K2, cost),
                posting(4, K, cost.checked_neg().unwrap()),
            ],
            bookkeeping_date: on.clone(),
            date_policy: DatePolicyReferenceV1 {
                identity: id(103),
                version: 1,
            },
        }),
    }
}

/// `state` after lot transfer `request` commits.
fn transferred(state: &DomainState, request: &LotTransferRequestV1) -> DomainState {
    let plan = BasisEngine::transfer(state, request).unwrap();
    admit(state, &planned(state, &plan)).unwrap()
}

/// The lots P2 holds on `day`.
fn p2_lots(state: &DomainState, day: &str) -> Vec<LotV1> {
    BasisEngine::lots(state, id(P2), civil(day)).unwrap()
}

/// The lots each `(trade, acquired, quantity, cost)` of `o` names, as P2
/// receives them whole.
fn received(o: &Value, trades: &[u32]) -> Vec<LotV1> {
    trades
        .iter()
        .zip(o.as_array().unwrap())
        .map(|(n, lot)| {
            let (quantity, cost) = (shares(&lot["quantity"]), known(usd(&lot["cost"])));
            let acquired = lot["acquired"].as_str().unwrap();
            self::lot(*n, acquired, (quantity, quantity), (cost.clone(), cost))
        })
        .collect()
}

/// What the carrying account of `position` holds on 2026-11-30.
fn carrying(state: &DomainState, position: u32) -> Amount {
    (InvestmentEngine::holdings(state, id(position), civil("2026-11-30"))
        .unwrap()
        .carrying)
        .amount()
}

#[test]
fn cur_022_transfer_keeps_acquisition_dates() {
    let (bought, _) = transferring();
    let state = moved(&bought, "10");
    let o = oracle("transfer");
    let cost = usd(&o["moved_cost"]);
    let request = lot_transfer(9100, LotSelectionV1::Fifo, Some(cost));
    let plan = BasisEngine::transfer(&state, &request).unwrap();
    let recognition = only_recognition(&plan);
    let posted: Vec<(AccountId, Amount, &TemporalValue)> = recognition
        .postings
        .iter()
        .map(|p| (p.account_id, p.amount, &p.effective))
        .collect();
    let departure = date("2026-11-03");
    assert_eq!(
        posted,
        [
            (account_id(K2), cost, &departure),
            (account_id(K), cost.checked_neg().unwrap(), &departure),
        ]
    );
    // The plan records the lot transfer and its recognition: no trade, gain
    // or disposal clearing.
    let [
        AuthoritativeRecordV1::LotTransfer(record),
        AuthoritativeRecordV1::Recognition(_),
    ] = plan.records.as_slice()
    else {
        panic!("the lot transfer and its recognition")
    };
    assert_eq!(
        record.shares,
        [
            known_share(
                8200,
                balance(6, SECA_UNIT),
                usd(&o["lots"][0]["cost"]),
                Fraction::ZERO
            ),
            known_share(
                8220,
                balance(4, SECA_UNIT),
                usd(&o["lots"][1]["cost"]),
                Fraction::ZERO
            ),
        ]
    );
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    let before = balances(&state);
    let changed: std::collections::BTreeSet<AccountId> = balances(&next)
        .into_iter()
        .filter(|(account, amount)| before.get(account) != Some(amount))
        .map(|(account, _)| account)
        .collect();
    assert_eq!(changed, [account_id(K), account_id(K2)].into());
    assert_eq!(carrying(&next, P), balance(0, 1));
    assert_eq!(carrying(&next, P2), cost);

    // Y holds the moved lots from the arrival, with their original
    // acquisition dates and costs; X's are empty from the departure.
    assert!(p2_lots(&next, "2026-11-04").is_empty());
    assert_eq!(
        p2_lots(&next, "2026-11-05"),
        received(&o["lots"], &[8200, 8220])
    );
    let emptied: Vec<Amount> = lots_on(&next, "2026-11-03")
        .iter()
        .map(|lot| lot.remaining.amount())
        .collect();
    assert_eq!(emptied, [balance(0, SECA_UNIT), balance(0, SECA_UNIT)]);

    // The family's lots move once, and replay derives the record again.
    let again = lot_transfer(9150, LotSelectionV1::Fifo, Some(cost));
    refuses(BasisEngine::transfer(&next, &again), "family");
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    let mut records = plan.records.clone();
    if let AuthoritativeRecordV1::LotTransfer(t) = &mut records[0] {
        t.shares.reverse();
    }
    rejected(&state, &candidate(&state, records, batch), "records");
}

#[test]
fn cur_022_transfer_partial_and_unknown_lots() {
    // X holds a 10-SECA opening of unknown cost and moves 5: the lot
    // transfer posts nothing, and Y's lot has unknown cost and date.
    let (opened, _) = opened();
    let state = moved(&with_destination(&opened), "5");
    let o = oracle("transfer_partial");
    let request = lot_transfer(9100, LotSelectionV1::Fifo, None);
    let plan = BasisEngine::transfer(&state, &request).unwrap();
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    assert!(matches!(
        plan.records.as_slice(),
        [AuthoritativeRecordV1::LotTransfer(t)] if t.recognition.is_none()
    ));
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(balances(&next), balances(&state));
    let half = shares(&o["opening_moved"]);
    assert_eq!(
        p2_lots(&next, "2026-11-05"),
        [LotV1 {
            quantity: quantity_of(half),
            remaining: quantity_of(half),
            ..opening_with(&o["opening_moved"])
        }]
    );
    assert_eq!(
        lots_on(&next, "2026-11-05"),
        [opening_with(&o["opening_moved"])]
    );
    // Terms that post a cost for lots of unknown cost have no plan.
    let posting = lot_transfer(9100, LotSelectionV1::Fifo, Some(usd(&"1.00".into())));
    refuses(BasisEngine::transfer(&state, &posting), "terms");

    // X holds both lots and moves 7 FIFO: Y receives 6 at 600.00 and 1 at
    // 120.00, and X keeps 3 of the March lot at 360.00.
    let (bought, _) = transferring();
    let state = moved(&bought, o["moved"].as_str().unwrap());
    let cost = usd(&o["moved_cost"]);
    // A request without the known cost's terms has no plan.
    refuses(
        BasisEngine::transfer(&state, &lot_transfer(9100, LotSelectionV1::Fifo, None)),
        "terms",
    );
    let next = transferred(
        &state,
        &lot_transfer(9100, LotSelectionV1::Fifo, Some(cost)),
    );
    assert_eq!(
        p2_lots(&next, "2026-11-05"),
        received(&o["lots"], &[8200, 8220])
    );
    let left = &lots_on(&next, "2026-11-05")[1];
    assert_eq!(
        (left.remaining, &left.remaining_cost),
        (
            quantity_of(shares(&o["source_remaining"])),
            &known(usd(&o["source_remaining_cost"]))
        )
    );
    assert_eq!(carrying(&next, P2), cost);
}

#[test]
fn cur_022_transfer_lots_not_before_arrival() {
    let (bought, rows) = transferring();
    let state = moved(&bought, "10");
    let o = oracle("transfer");
    let state = transferred(
        &state,
        &lot_transfer(9100, LotSelectionV1::Fifo, Some(usd(&o["moved_cost"]))),
    );
    // A sale on Y dated 2026-11-04, the day before the arrival.
    let state = p2_trade(&state, &rows, 8300, Sell, "y-early-sale");
    assert_eq!(
        fifo(&state, 8300),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::NoLot
        }
    );
    // Nor may an explicit selection name a moved lot before it arrives.
    let early = explicit(&[(lot_of(8200), 2)]);
    refuses(
        BasisEngine::allocate(&state, id::<LegId>(8303), early),
        "selection.acquisitions",
    );
}

#[test]
fn cur_022_trade_correction_reaches_transfer() {
    let (bought, rows) = transferring();
    let mut state = moved(&bought, "10");
    let o = oracle("transfer_correction");
    // Y sells 2 SECA on 2026-11-20. Until the lot transfer is adopted, the
    // shares that arrived have no lots, so the sale has no basis.
    state = p2_trade(&state, &rows, 8300, Sell, "y-sale");
    assert_eq!(
        fifo(&state, 8300),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::Transfer
        }
    );
    let moved_cost = usd(&oracle("transfer")["moved_cost"]);
    state = transferred(
        &state,
        &lot_transfer(9100, LotSelectionV1::Fifo, Some(moved_cost)),
    );
    let sale = known_basis(&o["sale_carrying_cost"], &o["sale_gross_gain"]);
    assert_eq!(fifo(&state, 8300), sale);
    let (proceeds, cost) = (usd(&o["sale_proceeds"]), usd(&o["sale_carrying_cost"]));
    let gain = usd(&o["sale_gross_gain"]);
    let basis = adoption(
        9200,
        8300,
        "2026-11-20",
        &[
            (DISPOSAL_CLEARING, proceeds),
            (K2, cost.checked_neg().unwrap()),
            (G, gain.checked_neg().unwrap()),
        ],
    );
    state = adopted(&state, &basis);

    // While the lot transfer is live, a remap of its family has no plan
    // (ruling G5 on #31).
    let mut remap = family(&mut state, "10", 7900);
    remap.revision.revision = RevisionV1 {
        identity: id(7850),
        version: 2,
        prior: Some(id(7850)),
    };
    remap.revision.retired_recognitions = [7810, 7811].map(id::<RecognitionId>).to_vec();
    refuses(
        IdentityEngine::associate(&state, &remap),
        ErrorClass::UnsupportedVersion,
    );

    // Correcting the 2026-02-02 buy's cost reverses the lot transfer and
    // Y's allocation in the same commit.
    let cash = revised(
        &mut state,
        &rows.cash["transfer-buy-1"],
        8700,
        usd(&o["revised_cash"]),
    );
    let request = retrade(
        &state,
        8400,
        Buy,
        (&cash, &rows.quantity["transfer-buy-1"]),
        None,
    );
    let plan = replace_trade(&state, recognition(8200), &request).unwrap();
    let reversed_basis = id::<RecognitionId>(9201);
    let reversed_move = id::<RecognitionId>(9101);
    assert_eq!(
        trade_revision(&plan).remap_disposition,
        RecognitionCorrectionRemapV1::ReplacedTrade {
            retired_trade: id(8200),
            replacement_trade: id(8400),
            retired_disposal_bases: vec![id(9200)],
            retired_lot_transfers: vec![id(9100)],
        }
    );
    assert!(plan.invalidations.contains(&id(9100)));
    let good = planned(&state, &plan);
    let entries: Vec<(RecognitionId, bool)> = good
        .batch
        .operations
        .iter()
        .map(|op| match op {
            FrozenNativeOperationV1::Entry(e) => (e.recognition_id, e.reverses.is_some()),
            _ => panic!("entries only"),
        })
        .collect();
    assert_eq!(
        entries,
        [
            (recognition(8200), true),
            (recognition(8400), false),
            (reversed_basis, true),
            (reversed_move, true),
        ]
    );
    let next = admit(&state, &good).unwrap();
    assert_eq!(carrying(&next, P), usd(&o["source_carrying_after"]));
    assert_eq!(carrying(&next, P2), balance(0, 1));
    assert_eq!(balance_of(&next, G), None);
    // The arrival has no lots again until the owner adopts a fresh lot
    // transfer, which moves the corrected cost.
    assert_eq!(
        fifo(&next, 8300),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::Transfer
        }
    );
    let after = usd(&o["moved_cost_after"]);
    let readopted = transferred(
        &next,
        &lot_transfer(9150, LotSelectionV1::Fifo, Some(after)),
    );
    assert_eq!(carrying(&readopted, P2), after);
    assert_eq!(
        fifo(&readopted, 8300),
        known_basis(&o["sale_carrying_cost_after"], &o["sale_gross_gain_after"])
    );

    // Replay refuses a revision that does not list the lot transfer.
    let mut forged = plan.clone();
    let AuthoritativeRecordV1::RecognitionCorrectionRevision(revision) = &mut forged.records[0]
    else {
        panic!("the revision first")
    };
    revision.remap_disposition = RecognitionCorrectionRemapV1::ReplacedTrade {
        retired_trade: id(8200),
        replacement_trade: id(8400),
        retired_disposal_bases: vec![id(9200)],
        retired_lot_transfers: vec![],
    };
    rejected(&state, &planned(&state, &forged), "records");
}

/// The split world after the 3-for-2 split, with the cash in lieu adopted
/// as 9000, the sale of 2 SECA on 2026-04-01 adopted as 9020 and holdings
/// claim 8950 on Q through 2026-04-30.
fn split_sold() -> DomainState {
    let (state, rows) = split_once();
    let s = &oracle("split")["sale"];
    let with_cash = adopted(&state, &cash_in_lieu_adoption());
    let sold = trades(&with_cash, &rows, &[(8240, Sell, "split-sale")]);
    let request = adoption(
        9020,
        8240,
        "2026-04-01",
        &[
            (DISPOSAL_CLEARING, usd(&"30.00".into())),
            (K, usd(&s["carrying_cost"]).checked_neg().unwrap()),
            (G, usd(&s["gross_gain"]).checked_neg().unwrap()),
        ],
    );
    claimed_on(&adopted(&sold, &request), Q, "2026-04-30")
}

/// The 2-for-1 split of SECA effective `day` as action 8700, raising P
/// from 3 to 6 in adjustment 8701.
fn two_for_one(day: &str) -> CorporateActionRequestV1 {
    let mut request = action_on(8700, SECA, split(2, 1), day);
    request
        .split_mut()
        .adjustments
        .push(SplitAdjustmentRequestV1 {
            position: id(P),
            terms: action_terms_on(8701, (Q, QUANTITY_CONTROL), balance(3, SECA_UNIT), day),
        });
    request
}

/// The plan, under correction 8790, that corrects action `action` to
/// `corrected`.
fn correct_split(
    state: &DomainState,
    action: u32,
    corrected: CorporateActionRequestV1,
) -> Result<DecisionPlan, EngineError> {
    InvestmentEngine::correct_split(
        state,
        &SplitCorrectionRequestV1 {
            id: id(8790),
            action: id(action),
            corrected,
            reason: "Synthetic split correction".into(),
        },
    )
}

/// `split_sold()` after correcting the split to 2-for-1, with the commit
/// before it and the plan.
fn split_corrected() -> (DomainState, DomainState, DecisionPlan) {
    let state = split_sold();
    let plan = correct_split(&state, 8500, two_for_one("2026-03-02")).unwrap();
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    (state, next, plan)
}

#[test]
fn cur_022_4_split_correction_reverses_gain() {
    let (state, next, plan) = split_corrected();
    let o = oracle("split_correction");
    let retired = |n: u32| id::<RecognitionId>(n);
    assert_eq!(
        plan.records[0],
        AuthoritativeRecordV1::SplitCorrection(SplitCorrectionV1 {
            id: id(8790),
            retired_action: id(8500),
            replacement_action: id(8700),
            retired_recognitions: vec![retired(8501), retired(8512)],
            retired_disposal_bases: vec![id(9000), id(9020)],
            retired_lot_transfers: vec![],
            reason: "Synthetic split correction".into(),
        })
    );
    assert!(plan.invalidations.contains(&id(8950)));
    // One commit reverses the old adjustment, the cash in lieu and both
    // allocations at their own dates, and posts the new adjustment.
    let good = planned(&state, &plan);
    let entries: Vec<(RecognitionId, bool, String)> = good
        .batch
        .operations
        .iter()
        .map(|op| match op {
            FrozenNativeOperationV1::Entry(e) => {
                (e.recognition_id, e.reverses.is_some(), e.value_date.clone())
            }
            _ => panic!("entries only"),
        })
        .collect();
    assert_eq!(
        entries,
        [
            (retired(8501), true, "2026-03-02".into()),
            (retired(8701), false, "2026-03-02".into()),
            (retired(8512), true, "2026-03-02".into()),
            (retired(9001), true, "2026-03-02".into()),
            (retired(9021), true, "2026-04-01".into()),
        ]
    );
    let Some(AuthoritativeRecordV1::Recognition(adjustment)) = next.records().get(&id(8701)) else {
        panic!("the new adjustment")
    };
    assert_eq!(adjustment.postings[0].amount, shares(&o["adjustment"]));
    assert_eq!(balance_of(&next, Q), Some(shares(&o["held_after_sale"])));
    assert_eq!(balance_of(&next, K), Some(usd(&o["carrying_after"])));
    assert_eq!(
        balance_of(&next, DISPOSAL_CLEARING),
        Some(usd(&o["disposal_after"]))
    );
    assert_eq!(balance_of(&next, G), None);
    assert!(next.claim_invalidated(id(8950)));
    // The lots double on the split's day and keep their costs.
    let lots = &o["lots"];
    let lot_of = |k: usize, n: u32, day: &str, quantity: i128, cost: &str| {
        lot(
            n,
            day,
            (balance(quantity, SECA_UNIT), shares(&lots[k]["remaining"])),
            (
                known(usd(&cost.into())),
                known(usd(&lots[k]["remaining_cost"])),
            ),
        )
    };
    assert_eq!(
        lots_on(&next, "2026-03-02"),
        [
            lot_of(0, 8200, "2026-02-02", 1, "10.00"),
            lot_of(1, 8220, "2026-02-09", 2, "26.00"),
        ]
    );
    let held = |state: &DomainState| {
        InvestmentEngine::holdings(state, id(P), civil("2026-03-02"))
            .unwrap()
            .quantity
    };
    assert_eq!(held(&next), quantity_of(shares(&o["quantity_after"])));
    // Replay through the commit before still shows the 3-for-2 quantities.
    assert_eq!(held(&state), quantity_of(shares(&o["quantity_before"])));
    assert_eq!(
        lots_on(&state, "2026-03-02"),
        split_lots(&oracle("split")["adopted"])
    );
    // The sale previews FIFO again and may be adopted again.
    assert_eq!(
        fifo(&next, 8240),
        known_basis(&o["carrying_cost"], &o["gross_gain"])
    );
    let again = adoption(
        9050,
        8240,
        "2026-04-01",
        &[
            (DISPOSAL_CLEARING, usd(&"30.00".into())),
            (K, usd(&o["carrying_cost"]).checked_neg().unwrap()),
            (G, usd(&o["gross_gain"]).checked_neg().unwrap()),
        ],
    );
    let readopted = adopted(&next, &again);
    assert_eq!(
        balance_of(&readopted, G),
        Some(usd(&o["gross_gain"]).checked_neg().unwrap())
    );

    // Replay refuses the commit without the sale's reversal, and a
    // correction record that does not list it.
    let AccountingIntent::Corrections(all) = &plan.accounting else {
        panic!("several corrections")
    };
    let short = AccountingAdapter::freeze(
        &AccountingIntent::Corrections(all[..all.len() - 1].to_vec()),
        &state,
    )
    .unwrap();
    rejected(
        &state,
        &invalidating(&state, plan.records.clone(), &plan.invalidations, short),
        ErrorClass::InvalidReference,
    );
    let mut forged = plan.clone();
    let AuthoritativeRecordV1::SplitCorrection(record) = &mut forged.records[0] else {
        panic!("the correction first")
    };
    record.retired_disposal_bases.pop();
    rejected(&state, &planned(&state, &forged), "records");
}

#[test]
fn cur_022_split_correction_refusals() {
    let state = split_sold();
    let version = ErrorClass::UnsupportedVersion;
    let refused = |state: &DomainState,
                   action: u32,
                   corrected: CorporateActionRequestV1,
                   refusal: Refusal| {
        let before = (
            state.through(),
            state.domain_digest(),
            state.records().clone(),
        );
        let error = refuses(correct_split(state, action, corrected), refusal);
        assert_eq!(
            (
                state.through(),
                state.domain_digest(),
                state.records().clone()
            ),
            before
        );
        error
    };
    // A corrected day after the 2026-04-01 sale, or on it: the old split
    // preceded the sale's quantity.
    refused(&state, 8500, two_for_one("2026-04-15"), "effective".into());
    refused(&state, 8500, two_for_one("2026-04-01"), "effective".into());
    // A corrected day before the second buy, which the old split followed.
    refused(&state, 8500, two_for_one("2026-02-05"), "effective".into());
    // A state whose accounting index lags it.
    let mut lagging = state.clone();
    lagging.accounting_mut().unwrap().prefix.through = CommitSeq(state.through().0 - 1);
    let error = correct_split(&lagging, 8500, two_for_one("2026-03-02")).unwrap_err();
    assert_eq!(error.class, ErrorClass::IncompleteBasis);
    // A new adjustment that reuses the correction's ID 8790.
    let mut reused = two_for_one("2026-03-02");
    reused.split_mut().adjustments[0].terms = action_terms_on(
        8790,
        (Q, QUANTITY_CONTROL),
        balance(3, SECA_UNIT),
        "2026-03-02",
    );
    refused(&state, 8500, reused, "terms.recognition_id".into());
    // A new adjustment whose recognition reuses the retired action's ID 8500.
    let mut reused = two_for_one("2026-03-02");
    reused.split_mut().adjustments[0].terms.recognition_id = id::<RecognitionId>(8500);
    refused(&state, 8500, reused, "terms.recognition_id".into());
    // A new adjustment whose lineage reuses the correction's ID 8790.
    let mut reused = two_for_one("2026-03-02");
    reused.split_mut().adjustments[0].terms.lineage = id(8790);
    refused(&state, 8500, reused, "terms.lineage".into());
    // A split that a later split follows: P's 2 shares split 2-for-1 again
    // on 2026-05-01 from basis 2 to basis 3.
    let mut later = action_on(8600, SECA, split(2, 1), "2026-05-01");
    later.split_mut().split = SplitV1 {
        ratio: Fraction::new(2, 1).unwrap(),
        prior_basis: 2,
        resulting_basis: 3,
    };
    later
        .split_mut()
        .adjustments
        .push(SplitAdjustmentRequestV1 {
            position: id(P),
            terms: action_terms_on(
                8601,
                (Q, QUANTITY_CONTROL),
                balance(2, SECA_UNIT),
                "2026-05-01",
            ),
        });
    let plan = InvestmentEngine::act(&state, &later).unwrap();
    let twice = admit(&state, &planned(&state, &plan)).unwrap();
    refused(&twice, 8500, two_for_one("2026-03-02"), version.into());
    // An unsupported action.
    let mut merger = merger_on("2026-03-15");
    merger.id = id(8600);
    let plan = InvestmentEngine::act(&state, &merger).unwrap();
    let merged = admit(&state, &planned(&state, &plan)).unwrap();
    let error = refused(&merged, 8600, two_for_one("2026-03-20"), "action".into());
    assert_eq!(
        error.affected_scope,
        vec![RecordId::from(id::<CorporateActionId>(8600))]
    );
    assert_eq!(
        (error.class, error.next_action),
        (ErrorClass::InvalidReference, SafeNextAction::CorrectInput)
    );
    // A second correction of the retired split; the replacement is the
    // live tip and may be corrected in turn.
    let (_, next, _) = split_corrected();
    let mut again = two_for_one("2026-03-03");
    again.id = id(8800);
    again.split_mut().adjustments[0].terms = action_terms_on(
        8801,
        (Q, QUANTITY_CONTROL),
        balance(3, SECA_UNIT),
        "2026-03-03",
    );
    refused(&next, 8500, again.clone(), "action".into());
    let tip = InvestmentEngine::correct_split(
        &next,
        &SplitCorrectionRequestV1 {
            id: id(8890),
            action: id(8700),
            corrected: again,
            reason: "Synthetic split correction".into(),
        },
    )
    .unwrap();
    admit(&next, &planned(&next, &tip)).unwrap();

    // A split that pays cash in lieu may be corrected twice: each
    // correction binds the same cash row again.
    let (state, rows) = split_once();
    let correct = |state: &DomainState, n: u32, action: u32, numerator: i64, change: i128| {
        let request = SplitCorrectionRequestV1 {
            id: id(n + 90),
            action: id(action),
            corrected: paying(state, &rows, n, numerator, change),
            reason: "Synthetic split correction".into(),
        };
        let plan = InvestmentEngine::correct_split(state, &request).unwrap();
        admit(state, &planned(state, &plan)).unwrap()
    };
    // 3 × 5/2 = 7.5 and 3 × 7/2 = 10.5 each leave 0.5 for the cash row.
    let once = correct(&state, 8700, 8500, 5, 4);
    let twice = correct(&once, 8800, 8700, 7, 7);
    assert_eq!(balance_of(&twice, Q), Some(balance(10, SECA_UNIT)));
}

/// The split of SECA on 2026-03-02 by `numerator` for 2 as action `n`: P
/// rises by `change` in adjustment `n + 1`, and its 0.5 share is paid from
/// the cash row of `three_for_two` by event `n + 10`, leg `n + 11` and
/// recognition `n + 12`.
fn paying(
    state: &DomainState,
    rows: &Rows,
    n: u32,
    numerator: i64,
    change: i128,
) -> CorporateActionRequestV1 {
    let day = "2026-03-02";
    let mut request = three_for_two(state, rows);
    request.id = id(n);
    request.split_mut().split = ratio(numerator, 2);
    request.split_mut().adjustments[0].terms = action_terms_on(
        n + 1,
        (Q, QUANTITY_CONTROL),
        balance(change, SECA_UNIT),
        day,
    );
    let paid = &mut request.split_mut().cash_in_lieu[0];
    let leg = id::<LegId>(n + 11);
    paid.event.id = id(n + 10);
    paid.event.legs = vec![leg];
    paid.cash.leg.id = leg;
    paid.cash.leg.event_id = id(n + 10);
    let amount = paid.cash.leg.movement;
    paid.terms = action_terms_on(n + 12, (B, DISPOSAL_CLEARING), amount, day);
    request
}

#[test]
fn cur_022_split_correction_keeps_basis_number() {
    let (_, next, _) = split_corrected();
    let o = oracle("split_correction");
    let holdings = InvestmentEngine::holdings(&next, id(P), civil("2026-04-30")).unwrap();
    assert_eq!(holdings.basis, 2);
    let (_, priced) = publish_snapshot(&next, "investments/basis/prices-2026-04-30.json", 7100);
    let valued =
        ValuationEngine::value(&priced, &[account_id(Q)], unit_id(1), civil("2026-04-30")).unwrap();
    let [position] = valued.positions.as_slice() else {
        panic!("one position")
    };
    assert_eq!(position.basis, 2);
    let HoldingValueV1::Computed(computed) = &position.value else {
        panic!("a basis-2 price values P")
    };
    assert_eq!(computed.value, money_of(usd(&o["value"])));
    assert_eq!(computed.observed, CivilDateV1(civil("2026-04-30")));
}

#[test]
fn cur_022_split_correction_reaches_transfer() {
    // P's 10 SECA split 2-for-1 on 2026-06-01, and the family then moves 10
    // of the 20 to P2. FIFO takes 10 of the first lot's 12 at 600.00 × 10 ÷
    // 12 = 500.00.
    let (bought, _) = transferring();
    let doubled = seca_split_on(units(10, SECA_UNIT), "2026-06-01");
    let plan = InvestmentEngine::act(&bought, &doubled).unwrap();
    let state = admit(&bought, &planned(&bought, &plan)).unwrap();
    let moved_cost = usd(&"500.00".into());
    let state = transferred(
        &moved(&state, "10"),
        &lot_transfer(9100, LotSelectionV1::Fifo, Some(moved_cost)),
    );
    assert_eq!(carrying(&state, P2), moved_cost);
    // Correcting the split to 3-for-2 the same day reverses the lot
    // transfer, which departs after it, and invalidates it.
    let mut three_for_two = action_on(8700, SECA, split(3, 2), "2026-06-01");
    three_for_two
        .split_mut()
        .adjustments
        .push(SplitAdjustmentRequestV1 {
            position: id(P),
            terms: action_terms_on(
                8701,
                (Q, QUANTITY_CONTROL),
                units(5, SECA_UNIT),
                "2026-06-01",
            ),
        });
    let plan = correct_split(&state, 8500, three_for_two).unwrap();
    let AuthoritativeRecordV1::SplitCorrection(record) = &plan.records[0] else {
        panic!("the correction first")
    };
    assert!(record.retired_disposal_bases.is_empty());
    assert_eq!(record.retired_lot_transfers, [id::<LotTransferId>(9100)]);
    assert!(plan.invalidations.contains(&id(9100)));
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(carrying(&next, P2), balance(0, 1));
    assert_eq!(carrying(&next, P), usd(&oracle("transfer")["moved_cost"]));
    assert_eq!(balance_of(&next, Q), Some(balance(5, SECA_UNIT)));
}

#[test]
fn cur_022_corrections_list_unpriced_transfer() {
    // X holds a 10-SECA opening of unknown cost and buys 5 SECA for 600.00
    // on 2026-03-02 (trade 8200). The family then moves 5 SECA, which FIFO
    // takes from the opening, so the lot transfer posts nothing.
    let (opened, rows) = opened();
    let bought = trades(
        &with_destination(&opened),
        &rows,
        &[(8200, Buy, "known-buy")],
    );
    let unpriced = lot_transfer(9100, LotSelectionV1::Fifo, None);
    let mut state = transferred(&moved(&bought, "5"), &unpriced);
    // Correcting the buy reverses the lot transfer. The revision lists it,
    // and the commit reverses only the trade, the one recognition.
    let cash = revised(
        &mut state,
        &rows.cash["known-buy"],
        8700,
        usd(&"-660.00".into()),
    );
    let request = retrade(
        &state,
        8400,
        Buy,
        (&cash, &rows.quantity["known-buy"]),
        None,
    );
    let plan = replace_trade(&state, recognition(8200), &request).unwrap();
    assert_eq!(
        retired_allocations(&plan),
        (&[][..], &[id::<LotTransferId>(9100)][..])
    );
    assert!(plan.invalidations.contains(&id(9100)));
    let good = planned(&state, &plan);
    assert_eq!(
        frozen_entries(&good),
        [(recognition(8200), true), (recognition(8400), false)]
    );
    admit(&state, &good).unwrap();
    // Replay refuses a revision that does not list the lot transfer.
    let mut forged = plan.clone();
    let AuthoritativeRecordV1::RecognitionCorrectionRevision(revision) = &mut forged.records[0]
    else {
        panic!("the revision first")
    };
    revision.remap_disposition = RecognitionCorrectionRemapV1::ReplacedTrade {
        retired_trade: id(8200),
        replacement_trade: id(8400),
        retired_disposal_bases: vec![],
        retired_lot_transfers: vec![],
    };
    rejected(&state, &planned(&state, &forged), "records");

    // The opening splits 2-for-1 on 2026-06-01 and the family moves 10 of
    // the 20. Correcting the split to 3-for-2 lists the lot transfer too.
    let doubled = seca_split_on(units(10, SECA_UNIT), "2026-06-01");
    let opened = with_destination(&opened);
    let plan = InvestmentEngine::act(&opened, &doubled).unwrap();
    let after_split = admit(&opened, &planned(&opened, &plan)).unwrap();
    let state = transferred(&moved(&after_split, "10"), &unpriced);
    let mut three_for_two = action_on(8700, SECA, split(3, 2), "2026-06-01");
    three_for_two
        .split_mut()
        .adjustments
        .push(SplitAdjustmentRequestV1 {
            position: id(P),
            terms: action_terms_on(
                8701,
                (Q, QUANTITY_CONTROL),
                units(5, SECA_UNIT),
                "2026-06-01",
            ),
        });
    let plan = correct_split(&state, 8500, three_for_two).unwrap();
    let AuthoritativeRecordV1::SplitCorrection(record) = &plan.records[0] else {
        panic!("the correction first")
    };
    assert!(record.retired_disposal_bases.is_empty());
    assert_eq!(record.retired_lot_transfers, [id::<LotTransferId>(9100)]);
    assert!(plan.invalidations.contains(&id(9100)));
    admit(&state, &planned(&state, &plan)).unwrap();
}

/// `state` after the complete snapshot of Q as of 2025-12-31, which lists
/// SECA 4, publishes as 7200, and opening 7520 of Q bound to it with
/// cutoff 2025-12-31.
fn earlier(state: &DomainState) -> (DomainState, ActivityRequestV1) {
    let (snapshot, state) =
        publish_snapshot(state, "investments/basis/holdings-q-2025-12-31.json", 7200);
    let evidence = holding_binding(&state, &snapshot);
    let opening = quantity_opening(&evidence, 7520, "2025-12-31", Q);
    (state, opening)
}

/// Trade 8640, the buy of 6 SECA for 540.00 on 2026-01-15.
fn backfill_buy(state: &DomainState, rows: &Rows) -> TradeRequestV1 {
    let (cash, quantity) = (&rows.cash["backfill-buy"], &rows.quantity["backfill-buy"]);
    trade(state, 8640, Buy, Some(cash), Some(quantity), 0)
}

/// The replacement of Q's segment 7507 by `opening` and `trades`, touching
/// exactly the `approved` accounts.
fn backfill(
    opening: &ActivityRequestV1,
    trades: Vec<TradeRequestV1>,
    approved: &[u32],
) -> SegmentReplacementV1 {
    SegmentReplacementV1 {
        prior_segment: id(7507),
        opening: opening.clone(),
        approved_accounts: approved.iter().map(|n| account_id(*n)).collect(),
        backfill: SegmentBackfillV1::Trades(trades),
    }
}

/// The ready plan of `request`.
fn replaced(state: &DomainState, request: &SegmentReplacementV1) -> DecisionPlan {
    match SegmentEngine::replace(state, request).unwrap() {
        SegmentPreviewV1::Ready(plan) => *plan,
        other => panic!("a ready plan, not {other:?}"),
    }
}

/// Each frozen entry of `c`, as its recognition and whether it reverses.
fn frozen_entries(c: &Candidate) -> Vec<(RecognitionId, bool)> {
    c.batch
        .operations
        .iter()
        .map(|op| match op {
            FrozenNativeOperationV1::Entry(e) => (e.recognition_id, e.reverses.is_some()),
            _ => panic!("entries only"),
        })
        .collect()
}

/// The successor segment `plan` holds last.
fn successor(plan: &DecisionPlan) -> &AccountingSegmentV1 {
    let Some(AuthoritativeRecordV1::AccountingSegment(segment)) = plan.records.last() else {
        panic!("the successor segment last")
    };
    segment
}

/// The opening recognitions of `cohort()` and of opening 7520.
const OLD_OPENING: u32 = 7503;
const NEW_OPENING: u32 = 7523;

fn recognition_id(n: u32) -> RecognitionId {
    id::<RecognitionId>(n)
}

/// `cohort()` with the 2025-12-31 snapshot published, and the ready plan
/// that replaces Q's opening by 4 SECA at 2025-12-31 and the backfilled
/// buy.
fn rebuilt() -> (DomainState, DecisionPlan) {
    let (state, rows) = cohort();
    let (state, opening) = earlier(&state);
    let buy = backfill_buy(&state, &rows);
    let request = backfill(&opening, vec![buy], &[Q, QUANTITY_CONTROL, B, K]);
    let plan = replaced(&state, &request);
    (state, plan)
}

#[test]
fn cur_022_backfill_rebuilds_cohorts() {
    let (state, plan) = rebuilt();
    let o = oracle("backfill");
    let good = planned(&state, &plan);
    assert_eq!(
        frozen_entries(&good),
        [
            (recognition_id(OLD_OPENING), true),
            (recognition_id(NEW_OPENING), false),
            (recognition(8640), false),
        ]
    );
    let next = admit(&state, &good).unwrap();
    let holdings = InvestmentEngine::holdings(&next, id(P), civil("2026-04-01")).unwrap();
    assert_eq!(holdings.quantity, quantity_of(shares(&o["quantity"])));
    assert_eq!(
        holdings.opening,
        Some(OpeningCohortV1 {
            recognition: recognition_id(NEW_OPENING),
            cutoff: civil("2025-12-31"),
            quantity: quantity_of(shares(&o["opening"])),
            cost: SourceValue::Unknown,
            acquired: SourceValue::Unknown,
        })
    );
    let opening = LotV1 {
        recognition: recognition_id(NEW_OPENING),
        acquired: SourceValue::Unknown,
        quantity: quantity_of(shares(&o["opening"])),
        remaining: quantity_of(shares(&o["opening"])),
        cost: SourceValue::Unknown,
        remaining_cost: SourceValue::Unknown,
    };
    let mut expected = vec![opening];
    expected.extend(received(&o["lots"], &[8640, 8200]));
    assert_eq!(lots_on(&next, "2026-04-01"), expected);
    assert_eq!(balance_of(&next, K), Some(usd(&o["carrying"])));
    // Q's segment still anchors no journal balance.
    let basis: ReadBasis = serde_json::from_value(serde_json::json!({
        "dataset_id": id::<RecordId>(100),
        "through_commit": next.through(),
        "effective_scope": {"start":null,"end":"2026-04-01","basis":"Effective"},
        "evaluation_instant": "2026-12-01T00:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap();
    let scope = AccountScope {
        accounts: vec![account_id(Q)],
        components: vec![],
    };
    let position = PositionEngine::query(&next, &basis, &scope).unwrap();
    assert!(position.anchored_balance.is_empty());
    assert!(
        position
            .missing_inputs
            .contains(&MissingInputV1::UnknownOpening)
    );
}

#[test]
fn cur_022_backfill_residual() {
    let (state, _) = cohort();
    let (state, opening) = earlier(&state);
    let o = oracle("backfill");
    let request = backfill(&opening, vec![], &[Q, QUANTITY_CONTROL]);
    assert_eq!(
        SegmentEngine::replace(&state, &request).unwrap(),
        SegmentPreviewV1::UnresolvedResidual(shares(&o["residual"]))
    );
    let holdings = InvestmentEngine::holdings(&state, id(P), civil("2026-04-01")).unwrap();
    assert_eq!(holdings.quantity, quantity_of(shares(&o["quantity"])));
}

/// `cohort()` after the sale of 12 SECA on 2026-04-01 (trade 8240) and the
/// adoption of its partial basis as 9000, with the 2025-12-31 snapshot
/// published, and the ready plan of the backfill that reaches that basis.
fn rebased() -> (DomainState, DecisionPlan) {
    let (state, rows) = cohort();
    let state = trades(&state, &rows, &[(8240, Sell, "cohort-sale-12")]);
    let o = oracle("cohort_adoption");
    let request = adoption(
        9000,
        8240,
        "2026-04-01",
        &[
            (DISPOSAL_CLEARING, usd(&o["disposal"])),
            (K, usd(&o["carrying"])),
        ],
    );
    let state = adopted(&state, &request);
    let (state, opening) = earlier(&state);
    let buy = backfill_buy(&state, &rows);
    let approved = [Q, QUANTITY_CONTROL, B, K, DISPOSAL_CLEARING];
    let plan = replaced(&state, &backfill(&opening, vec![buy], &approved));
    (state, plan)
}

#[test]
fn cur_022_backfill_reverses_dependent_basis() {
    let (state, plan) = rebased();
    let o = oracle("backfill");
    let reversed = recognition_id(9001);
    assert_eq!(
        successor(&plan).replacement_closure,
        [recognition_id(OLD_OPENING), reversed]
    );
    assert!(plan.invalidations.contains(&id(9001)));
    let good = planned(&state, &plan);
    assert_eq!(
        frozen_entries(&good),
        [
            (recognition_id(OLD_OPENING), true),
            (recognition_id(NEW_OPENING), false),
            (recognition(8640), false),
            (reversed, true),
        ]
    );
    let before = basis_record(&state, 9000);
    let next = admit(&state, &good).unwrap();
    assert_eq!(basis_record(&next, 9000), before);
    let (known, cost) = (&o["sale_known_quantity"], usd(&o["sale_known_cost"]));
    assert_eq!(
        fifo(&next, 8240),
        BasisResultV1::Partial {
            known: KnownPartV1 {
                quantity: quantity_of(shares(known)),
                carrying_cost: money_of(cost),
                remainder: Fraction::ZERO,
            },
            unknown_quantity: quantity_of(shares(&o["sale_unknown_quantity"])),
        }
    );
    // The owner adopts the fresh preview, which moves the known cost out of
    // K.
    let fresh = adoption(
        9060,
        8240,
        "2026-04-01",
        &[(DISPOSAL_CLEARING, cost), (K, cost.checked_neg().unwrap())],
    );
    let readopted = adopted(&next, &fresh);
    let left = usd(&o["carrying"])
        .checked_add(&cost.checked_neg().unwrap(), "amount")
        .unwrap();
    assert_eq!(balance_of(&readopted, K), Some(left));
}

#[test]
fn cur_022_backfill_reaches_transfer() {
    let (state, rows) = cohort();
    let o = oracle("backfill");
    // P moves the 5 SECA of the March buy to P2, which sells 2 of them on
    // 2026-11-20 and adopts that sale's basis.
    let state = moved(&with_destination(&state), o["moved"].as_str().unwrap());
    let selection = explicit(&[(lot_of(8200), 5)]);
    let moved_cost = usd(&o["moved_cost"]);
    let state = transferred(&state, &lot_transfer(9100, selection, Some(moved_cost)));
    let state = p2_trade(&state, &rows, 8300, Sell, "y-sale");
    let (proceeds, cost) = (usd(&o["y_sale_proceeds"]), usd(&o["y_sale_carrying_cost"]));
    let gain = usd(&o["y_sale_gross_gain"]);
    let basis = adoption(
        9200,
        8300,
        "2026-11-20",
        &[
            (DISPOSAL_CLEARING, proceeds),
            (K2, cost.checked_neg().unwrap()),
            (G, gain.checked_neg().unwrap()),
        ],
    );
    let state = adopted(&state, &basis);
    let (state, opening) = earlier(&state);
    let buy = backfill_buy(&state, &rows);
    let approved = [Q, QUANTITY_CONTROL, B, K, DISPOSAL_CLEARING, K2, G];
    let plan = replaced(&state, &backfill(&opening, vec![buy], &approved));
    let (reversed_basis, reversed_move) = (recognition_id(9201), recognition_id(9101));
    assert_eq!(
        successor(&plan).replacement_closure,
        [recognition_id(OLD_OPENING), reversed_basis, reversed_move]
    );
    assert!(plan.invalidations.contains(&id(9100)));
    assert!(plan.invalidations.contains(&id(9101)));
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    assert_eq!(carrying(&next, P2), balance(0, 1));
    assert_eq!(balance_of(&next, G), None);
    assert_eq!(
        fifo(&next, 8300),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::Transfer
        }
    );
}

#[test]
fn cur_022_backfill_refusals() {
    let (state, rows) = cohort();
    let (state, opening) = earlier(&state);
    let approved = [Q, QUANTITY_CONTROL, B, K];
    let request = backfill(&opening, vec![backfill_buy(&state, &rows)], &approved);
    assert!(matches!(
        SegmentEngine::replace(&state, &request),
        Ok(SegmentPreviewV1::Ready(_))
    ));
    let refused = |request: &SegmentReplacementV1| {
        refuses(SegmentEngine::replace(&state, request), "backfill");
    };
    // A quantity leg after the old cutoff.
    let (cash, quantity) = (&rows.cash["late-buy"], &rows.quantity["late-buy"]);
    let late = trade(&state, 8640, Buy, Some(cash), Some(quantity), 0);
    refused(&backfill(&opening, vec![late], &approved));
    // A trade of another position.
    let elsewhere = with_p2(&state, &[]);
    let other = on_p2(backfill_buy(&elsewhere, &rows));
    let other = backfill(&opening, vec![other], &[Q, QUANTITY_CONTROL, B, Q2, K2]);
    refuses(SegmentEngine::replace(&elsewhere, &other), "backfill");
    // A trade with a missing quantity side.
    let cash_only = trade(&state, 8640, Buy, Some(&rows.cash["backfill-buy"]), None, 0);
    refused(&backfill(&opening, vec![cash_only], &approved));
    // A quantity replacement that backfills movements.
    let mut drafts = request.clone();
    drafts.backfill = SegmentBackfillV1::Movements(MovementBackfillV1 {
        movements: vec![opening.clone()],
        transfers: vec![],
        reemissions: vec![],
    });
    refused(&drafts);

    // A cash replacement that backfills trades. With movements, a same-date
    // opening of B from a second balance observation is ready.
    let (mut cash_world, cash_rows) = basis_trading();
    let first = supported_opening(&mut cash_world);
    let balance = balance_evidence(&mut cash_world, 270, 3300);
    let plan = RecognitionEngine::adopt(&cash_world, &first).unwrap();
    let cash_world = admit(&cash_world, &planned(&cash_world, &plan)).unwrap();
    let basis = first.opening().unwrap().clone();
    let mut again = posted(balance.clone(), 720, 50);
    again.set_opening(OpeningBasisV1 {
        segment_id: id(727),
        evidence: balance,
        ..basis
    });
    let mut cash_request = backfill(&again, vec![], &[B, 50]);
    cash_request.prior_segment = id(707);
    cash_request.backfill = SegmentBackfillV1::Movements(MovementBackfillV1 {
        movements: vec![],
        transfers: vec![],
        reemissions: vec![],
    });
    let preview = SegmentEngine::replace(&cash_world, &cash_request);
    assert!(
        matches!(preview, Ok(SegmentPreviewV1::Ready(_))),
        "{preview:?}"
    );
    cash_request.backfill = SegmentBackfillV1::Trades(vec![backfill_buy(&cash_world, &cash_rows)]);
    // A cash account's backfill is movements, so the refusal names the backfill.
    let refused = SegmentEngine::replace(&cash_world, &cash_request).unwrap_err();
    assert_eq!(refused.field.as_ref().map(|f| f.as_str()), Some("backfill"));

    // A new cutoff before a live split of SECA. Before the split, the same
    // opening alone reports its residual.
    let (opened, _) = opened();
    let (unsplit, alone) = earlier(&opened);
    let lone = backfill(&alone, vec![], &[Q, QUANTITY_CONTROL]);
    assert!(matches!(
        SegmentEngine::replace(&unsplit, &lone),
        Ok(SegmentPreviewV1::UnresolvedResidual(_))
    ));
    let split = seca_split_on(units(10, SECA_UNIT), "2026-02-01");
    let plan = InvestmentEngine::act(&unsplit, &split).unwrap();
    let split = admit(&unsplit, &planned(&unsplit, &plan)).unwrap();
    refuses(SegmentEngine::replace(&split, &lone), "effective");
}

#[test]
fn cur_022_backfill_replay() {
    // Replay and the accounting adapter accept both committed replacements.
    let (state, plan) = rebuilt();
    admit(&state, &planned(&state, &plan)).unwrap();
    let (based, rebase) = rebased();
    admit(&based, &planned(&based, &rebase)).unwrap();

    // A batch that drops the basis reversal is refused.
    let AccountingIntent::Corrections(corrections) = &rebase.accounting else {
        panic!("two corrections")
    };
    let [retire, _] = corrections.as_slice() else {
        panic!("the retirement and the basis reversal")
    };
    let dropped = AccountingIntent::Corrections(vec![retire.clone()]);
    let batch = AccountingAdapter::freeze(&dropped, &based).unwrap();
    rejected(
        &based,
        &invalidating(
            &based,
            rebase.records.clone(),
            &rebase.invalidations,
            batch.clone(),
        ),
        ErrorClass::InvalidReference,
    );
    // So is a commit whose closure and invalidations drop it too.
    let mut forged = rebase.clone();
    let Some(AuthoritativeRecordV1::AccountingSegment(segment)) = forged.records.last_mut() else {
        panic!("the successor last")
    };
    segment.replacement_closure.pop();
    forged.invalidations.retain(|n| *n != id(9001));
    rejected(
        &based,
        &invalidating(&based, forged.records.clone(), &forged.invalidations, batch),
        "records",
    );

    // A batch that emits the buy before the new opening is refused.
    let AccountingIntent::Corrections(corrections) = &plan.accounting else {
        panic!("one correction")
    };
    let [retire] = corrections.as_slice() else {
        panic!("one correction")
    };
    let mut swapped = retire.clone();
    swapped.replacement.reverse();
    let batch =
        AccountingAdapter::freeze(&AccountingIntent::Corrections(vec![swapped]), &state).unwrap();
    rejected(
        &state,
        &invalidating(&state, plan.records.clone(), &plan.invalidations, batch),
        ErrorClass::InvalidReference,
    );
}
