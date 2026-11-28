//! CUR-022 acquisition lots and FIFO basis previews, using synthetic
//! identities, exact public interfaces and the hand-computed oracle in
//! `tests/oracles/investments/basis.json`.
use currents_domain::{
    investments::{
        BasisEngine, InvestmentEngine,
        basis::{
            BasisResultV1, KnownPartV1, LotSelectionV1, LotV1, RemainderV1, UnknownBasisV1,
            UnrealizedGapV1, UnrealizedV1,
        },
        valuation::UnknownValueV1,
    },
    recognition::RecognitionEngine,
};
use currents_types::*;
use serde_json::Value;
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/investments.rs"]
#[allow(dead_code)]
mod investments;
use TradeSideV1::{Buy, Sell};
use investments::*;

/// The hand-computed expected values for `scenario`.
fn oracle(scenario: &str) -> Value {
    let all: Value = serde_json::from_str(include_str!(
        "../../../tests/oracles/investments/basis.json"
    ))
    .unwrap();
    all[scenario].clone()
}

/// The decimal string `value` in `unit`, normalized.
fn decimal(value: &Value, unit: u32) -> Amount {
    let text = value.as_str().unwrap();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let coefficient = format!("{whole}{fraction}").parse().unwrap();
    let scale = u8::try_from(fraction.len()).unwrap();
    Amount::new(coefficient, scale, unit_id(unit))
        .unwrap()
        .normalized()
        .unwrap()
}

fn usd(value: &Value) -> Amount {
    decimal(value, 1)
}

fn shares(value: &Value) -> Amount {
    decimal(value, SECA_UNIT)
}

fn remainder(value: &Value) -> RemainderV1 {
    RemainderV1 {
        numerator: value[0].as_i64().unwrap().into(),
        denominator: value[1].as_i64().unwrap().into(),
    }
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
    BasisEngine::allocate(state, LegId(id(n + 3).0), LotSelectionV1::Fifo).unwrap()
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
    (cost, remaining_cost): (SourceValue<Amount>, SourceValue<Amount>),
) -> LotV1 {
    LotV1 {
        recognition: RecognitionId(id(n + 4).0),
        acquired: SourceValue::Known(civil(day)),
        quantity,
        remaining,
        cost,
        remaining_cost,
    }
}

fn known(amount: Amount) -> SourceValue<Amount> {
    SourceValue::Known(amount)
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
            carrying_cost: usd(&o["carrying_cost"]),
            gross_gain: usd(&o["gross_gain"]),
            fees: usd(&o["fees"]),
            net_result: usd(&o["net_result"]),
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
        total = total.checked_add(&cost).unwrap();
    }
    assert_eq!(total.normalized().unwrap(), usd(&o["original_cost"]));
    // The day before the sale nothing is consumed.
    let before = lots_on(&state, "2026-03-01");
    assert_eq!(before[1].remaining, shares(&"0.20".into()));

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
        (usd(&o["first_cost"]), remainder(&o["first_remainder"]))
    );
    assert_eq!(
        (second, second_remainder),
        (usd(&o["second_cost"]), remainder(&o["second_remainder"]))
    );
    let between = lots_on(&state, "2026-07-02");
    assert_eq!(between[0].remaining_cost, known(usd(&o["remaining_cost"])));
    assert_eq!(
        first.checked_add(&second).unwrap().normalized().unwrap(),
        usd(&o["original_cost"])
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
            value: usd(&o["value"]),
            remaining_cost: usd(&o["remaining_cost"]),
            difference: usd(&o["difference"]),
        }
    );
    // Only the carrying currency compares with the lots' cost.
    assert!(
        BasisEngine::unrealized(&priced, id(P), unit_id(SECA_UNIT), civil("2026-03-02")).is_err()
    );
}

/// P after the quantity opening of 10 SECA at 2026-01-31 and the buy of 5
/// SECA for 600.00 on 2026-03-02, with the rows still to trade.
fn cohort() -> (DomainState, Rows) {
    let (state, rows) = basis_trading();
    let (snapshot, state) =
        publish_snapshot(&state, "investments/basis/holdings-q-2026-01-31.json", 7000);
    let evidence = holding_binding(&state, &snapshot);
    let opening = quantity_opening(&evidence, 7500, "2026-01-31", Q);
    let plan = RecognitionEngine::adopt(&state, &opening).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let state = trades(&state, &rows, &[(8200, Buy, "known-buy")]);
    (state, rows)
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
        recognition: RecognitionId(id(7503).0),
        acquired: SourceValue::Unknown,
        quantity: balance(10, SECA_UNIT),
        remaining: balance(7, SECA_UNIT),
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
                quantity: shares(&o["known_quantity"]),
                carrying_cost: usd(&o["known_cost"]),
                remainder: RemainderV1::ZERO,
            },
            unknown_quantity: shares(&o["unknown_quantity"]),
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
            carrying_cost: usd(&o["carrying_cost"]),
            gross_gain: usd(&o["gross_gain"]),
            fees: usd(&o["fees"]),
            net_result: usd(&o["net_result"]),
            remainder: RemainderV1::ZERO,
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

    // A split on or before the sale leaves its basis unknown.
    let state = trades(&base, &rows, &[(8200, Buy, "plain-buy")]);
    let plan =
        InvestmentEngine::act(&state, &seca_split("2026-05-10", balance(1, SECA_UNIT))).unwrap();
    let state = admit(&state, &planned(&state, &plan)).unwrap();
    let state = trades(&state, &rows, &[(8240, Sell, "fee-sale")]);
    assert_eq!(
        fifo(&state, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::Split
        }
    );

    // A recognition other than the trades and the opening that posts to Q
    // by the sale, as a security transfer will, leaves its basis unknown.
    let mut moved = trades(
        &base,
        &rows,
        &[(8200, Buy, "plain-buy"), (8240, Sell, "fee-sale")],
    );
    let index = moved.accounting.as_mut().unwrap();
    let entries = index.recognitions[&RecognitionId(id(8204).0)].clone();
    index
        .recognitions
        .insert(RecognitionId(id(8600).0), entries);
    assert_eq!(
        fifo(&moved, 8240),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::Transfer
        }
    );
}

/// The 2-for-1 split of SECA effective `day` as action 8500, raising P by
/// `change` in adjustment recognition 8501.
fn seca_split(day: &str, change: Amount) -> CorporateActionRequestV1 {
    let on = date(day);
    let posting = |n: u32, account: u32, amount: Amount| PostingV1 {
        id: id(n),
        account_id: account_id(account),
        amount,
        effective: on.clone(),
        posting: on.clone(),
    };
    let terms = RecognitionTermsV1 {
        recognition_id: RecognitionId(id(8501).0),
        lineage: id(8502),
        postings: vec![
            posting(8503, Q, change),
            posting(8504, QUANTITY_CONTROL, change.checked_neg().unwrap()),
        ],
        bookkeeping_date: on.clone(),
        date_policy: PolicyReferenceV1 {
            id: id(103),
            version: 1,
        },
        unresolved_account: None,
        opening: None,
    };
    CorporateActionRequestV1 {
        schema_version: 1,
        id: id(8500),
        security: id(SECA),
        effective: on.clone(),
        terms: CorporateActionTermsV1::Split(SplitV1 {
            numerator: 2,
            denominator: 1,
            prior_basis: 1,
            resulting_basis: 2,
        }),
        adjustments: vec![SplitAdjustmentRequestV1 {
            position: id(P),
            terms,
        }],
        cash_in_lieu: vec![],
        interpretation: InterpretationV1 {
            evidence: vec![],
            reason: "Owner confirmed the split terms".into(),
            ..interpretation()
        },
    }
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
    BasisEngine::allocate(&state, LegId(id(8243).0), LotSelectionV1::Fifo).unwrap();
    BasisEngine::unrealized(&state, id(P), unit_id(1), on).unwrap();
    assert_eq!(
        (state.through, state.domain_digest, &state.records),
        (before.through, before.domain_digest, &before.records)
    );
    // Only a live sale's quantity leg names a disposal.
    let buy_leg = LegId(id(8203).0);
    assert!(BasisEngine::allocate(&state, buy_leg, LotSelectionV1::Fifo).is_err());
}
