//! CUR-022 acquisition lots, FIFO basis previews and adopted disposal
//! bases, using synthetic identities, exact public interfaces and the
//! hand-computed oracle in `tests/oracles/investments/basis.json`.
use currents_accounting::AccountingAdapter;
use currents_domain::{
    catalog::CatalogEngine,
    correction::CorrectionEngine,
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
        numerator: value[0].as_i64().unwrap(),
        denominator: value[1].as_i64().unwrap(),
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
            carrying_cost: usd(&"50.00".into()),
            gross_gain: usd(&"65.00".into()),
            fees: usd(&"0".into()),
            net_result: usd(&"65.00".into()),
            remainder: RemainderV1::ZERO,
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

/// Adoption `n` of trade `sale`'s FIFO basis with gain account G, posting
/// each `(account, amount)` on `day`: recognition `n + 1`, lineage `n + 2`,
/// then the postings.
fn adoption(n: u32, sale: u32, day: &str, postings: &[(u32, Amount)]) -> DisposalBasisRequestV1 {
    let on = date(day);
    DisposalBasisRequestV1 {
        schema_version: 1,
        id: id(n),
        disposal: LegId(id(sale + 3).0),
        selection: LotSelectionV1::Fifo,
        gain_account: account_id(G),
        terms: RecognitionTermsV1 {
            recognition_id: RecognitionId(id(n + 1).0),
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
            date_policy: PolicyReferenceV1 {
                id: id(103),
                version: 1,
            },
            unresolved_account: None,
            opening: None,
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
    let Some(AuthoritativeRecordV1::DisposalBasis(basis)) = state.records.get(&id(n)) else {
        panic!("a disposal basis")
    };
    basis.clone()
}

/// The native balance of account `n`, or none when nothing posts to it.
fn balance_of(state: &DomainState, n: u32) -> Option<Amount> {
    balances(state).get(&account_id(n)).copied()
}

fn known_share(n: u32, quantity: Amount, cost: Amount, remainder: RemainderV1) -> LotShareV1 {
    LotShareV1 {
        lot: RecognitionId(id(n + 4).0),
        quantity,
        cost: SourceValue::Known(cost),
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
    let AccountingIntent::Recognition(recognition) = &plan.accounting else {
        panic!("one recognition")
    };
    let posted: Vec<(AccountId, Amount, TemporalValue)> = recognition
        .postings
        .iter()
        .map(|p| {
            (
                p.account_id,
                p.amount.normalized().unwrap(),
                p.effective.clone(),
            )
        })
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
            carrying_cost: usd(&f["carrying_cost"]),
            gross_gain: usd(&f["gross_gain"]),
            fees: usd(&f["fees"]),
            net_result: usd(&f["net_result"]),
        })
    );
    assert_eq!(
        basis.shares,
        [
            known_share(
                8200,
                shares(&"0.30".into()),
                usd(&"30.00".into()),
                RemainderV1::ZERO
            ),
            known_share(
                8220,
                shares(&"0.05".into()),
                usd(&"6.00".into()),
                RemainderV1::ZERO
            ),
        ]
    );
    assert_eq!(basis.recognition, RecognitionId(id(9001).0));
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
            known.carrying_cost = usd(&"35.00".into());
        }
    }
    rejected(&state, &candidate(&state, records, batch.clone()));
    // It refuses the recognition without its disposal basis.
    let bare = vec![plan.records[1].clone()];
    rejected(&state, &candidate(&state, bare, batch));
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
        AccountingAdapter::freeze(&AccountingIntent::Recognition(without_gain), &state).unwrap();
    rejected(&state, &candidate(&state, records, frozen));
    // And the exact records with the frozen entry of the changed
    // recognition.
    let records = plan.records.clone();
    let frozen = AccountingAdapter::freeze(
        &AccountingIntent::Recognition({
            let mut changed = recognition.clone();
            changed.postings.retain(|p| p.account_id != account_id(G));
            changed.postings[0].amount = usd(&"36.00".into());
            changed
        }),
        &state,
    )
    .unwrap();
    rejected(&state, &candidate(&state, records, frozen));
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
        a.checked_add(&b.checked_neg().unwrap())
            .unwrap()
            .normalized()
            .unwrap()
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
            carrying_cost: usd(&f["carrying_cost"]),
            gross_gain: usd(&f["gross_gain"]),
            fees: usd(&f["fees"]),
            net_result: usd(&f["net_result"]),
        })
    );
}

#[test]
fn cur_022_3_unknown_basis_posts_no_gain() {
    let (opened, rows) = cohort();
    let state = trades(&opened, &rows, &[(8240, Sell, "cohort-sale-3")]);
    let proceeds = balance_of(&state, DISPOSAL_CLEARING);
    let request = adoption(9000, 8240, "2026-04-01", &[]);
    assert!(BasisEngine::adopt(&state, &request).is_err());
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
    assert!(BasisEngine::adopt(&state, &gain).is_err());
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
            quantity: shares(&c["known_quantity"]),
            carrying_cost: usd(&c["known_cost"]),
            unknown_quantity: shares(&c["unknown_quantity"]),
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
    assert!(BasisEngine::adopt(&state, &with_gain).is_err());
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
        credits = credits.checked_add(&cost).unwrap().normalized().unwrap();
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
    assert!(BasisEngine::adopt(&later, &first).is_err());
    // A sale is adopted once.
    let again = adoption(9040, 8340, "2026-07-03", &second_postings);
    assert!(BasisEngine::adopt(&later, &again).is_err());
    let after_first = adopted(&state, &first);
    assert!(BasisEngine::adopt(&after_first, &first).is_err());
    assert!(BasisEngine::adopt(&after_first, &second).is_ok());

    // A gain account with another role.
    let mut expense = first.clone();
    expense.gain_account = account_id(FEE_EXPENSE);
    expense.terms.postings[2].account_id = account_id(FEE_EXPENSE);
    assert!(BasisEngine::adopt(&state, &expense).is_err());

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
    assert!(BasisEngine::adopt(&state, &request).is_err());

    // The catalog refuses a realized-gain account in a security unit and
    // takes one in USD as an income account.
    let role = control(ControlRoleV1::RealizedGain);
    let seca = account(6170, unit_id(SECA_UNIT), role.clone());
    assert!(CatalogEngine::set_complete(&base, &seca).is_err());
    let mut equity = account(6170, unit_id(1), role.clone());
    equity.catalog.account_class = AccountClass::Equity;
    assert!(CatalogEngine::set_complete(&base, &equity).is_err());
    assert!(CatalogEngine::set_complete(&base, &account(6170, unit_id(1), role)).is_ok());

    // Activity adoption refuses a posting to G and takes the same row
    // against an expense account.
    let mut state = base;
    let purchase = evidence(&mut state, 400, -96, None);
    assert!(RecognitionEngine::adopt(&state, &posted(purchase.clone(), 500, G)).is_err());
    assert!(RecognitionEngine::adopt(&state, &posted(purchase, 500, FEE_EXPENSE)).is_ok());
}

/// A correction that issues `original` again as recognition `n`, with
/// postings from `n + 1`.
fn reissued(state: &DomainState, original: RecognitionId, n: u32) -> CorrectionV1 {
    let Some(AuthoritativeRecordV1::Recognition(recognition)) =
        state.records.get(&RecordId(original.0))
    else {
        panic!("a recognition")
    };
    let mut again = recognition.clone();
    again.id = RecognitionId(id(n).0);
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
        id: id(104),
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
    let terms = CorporateActionTermsV1::Unsupported("merger".into());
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
        assert!(BasisEngine::adopt(&state, &request).is_err());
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
    request.terms = split(3, 2);
    let binding = &rows.cash["cash-in-lieu"];
    let interpretation = owner(vec![binding.observation]);
    request.interpretation = interpretation.clone();
    let on = row_date(state, binding);
    let leg = FinancialLegV1 {
        id: LegId(id(CASH_IN_LIEU_LEG).0),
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
        relationships: vec![],
        unresolved_residual: SourceValue::Absent,
        interpretation: SourceValue::Known(interpretation.clone()),
    };
    request.cash_in_lieu.push(CashInLieuRequestV1 {
        position: id(P),
        event: FinancialEventV1 {
            id: id(8510),
            legs: vec![leg.id],
            relationships: vec![],
            interpretation: SourceValue::Known(interpretation),
        },
        cash: AdoptedLegV1 {
            leg,
            sources: vec![binding.clone()],
        },
        fraction: Amount::new(5, 1, unit_id(SECA_UNIT)).unwrap(),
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
    request.disposal = LegId(id(CASH_IN_LIEU_LEG).0);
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
    let mut cost = usd(&"0".into());
    for lot in &after {
        let SourceValue::Known(remaining) = lot.remaining_cost else {
            panic!("a known cost")
        };
        cost = cost.checked_add(&remaining).unwrap().normalized().unwrap();
    }
    assert_eq!(Some(cost), balance_of(&state, K));
    assert_eq!(balance_of(&state, Q), Some(balance(4, SECA_UNIT)));
}

#[test]
fn cur_022_cash_in_lieu_allocates_fraction() {
    let (state, _) = split_once();
    let o = oracle("split");
    let c = &o["cash_in_lieu"];
    let leg = LegId(id(CASH_IN_LIEU_LEG).0);
    assert_eq!(
        BasisEngine::allocate(&state, leg, LotSelectionV1::Fifo).unwrap(),
        BasisResultV1::Known {
            carrying_cost: usd(&c["carrying_cost"]),
            gross_gain: usd(&c["gross_gain"]),
            fees: usd(&"0".into()),
            net_result: usd(&c["gross_gain"]),
            remainder: remainder(&c["remainder"]),
        }
    );
    // A cash in lieu is always FIFO.
    let first_lot = RecognitionId(id(8204).0);
    assert!(BasisEngine::allocate(&state, leg, explicit(&[(first_lot, 1)])).is_err());
    let request = cash_in_lieu_adoption();
    let plan = BasisEngine::adopt(&state, &request).unwrap();
    let next = admit(&state, &planned(&state, &plan)).unwrap();
    // D gives back the 7.00 the cash in lieu credited, K gives up the
    // fraction's cost and G takes the gain.
    assert_eq!(balance_of(&next, DISPOSAL_CLEARING), Some(usd(&"0".into())));
    assert_eq!(balance_of(&next, K), Some(usd(&"32.67".into())));
    assert_eq!(balance_of(&next, G), Some(usd(&c["gain"])));
    let basis = basis_record(&next, 9000);
    assert_eq!(basis.trade, id(8510));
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
    assert!(BasisEngine::adopt(&next, &again).is_err());
    // Replay refuses the recognition without its disposal basis.
    let batch = AccountingAdapter::freeze(&plan.accounting, &state).unwrap();
    rejected(
        &state,
        &candidate(&state, vec![plan.records[1].clone()], batch),
    );
}

#[test]
fn cur_022_sale_after_split_uses_new_quantities() {
    let (state, rows) = split_once();
    let s = &oracle("split")["sale"];
    let known = BasisResultV1::Known {
        carrying_cost: usd(&s["carrying_cost"]),
        gross_gain: usd(&s["gross_gain"]),
        fees: usd(&s["fees"]),
        net_result: usd(&s["net_result"]),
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
    assert!(BasisEngine::adopt(&sale_first, &cash_in_lieu_adoption()).is_err());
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
    let leg = LegId(id(CASH_IN_LIEU_LEG).0);
    assert_eq!(
        BasisEngine::allocate(&state, leg, LotSelectionV1::Fifo).unwrap(),
        BasisResultV1::Unknown {
            reason: UnknownBasisV1::UnknownCost
        }
    );
    assert!(BasisEngine::adopt(&state, &cash_in_lieu_adoption()).is_err());
    // The later sale counts the cash in lieu's 0.5 as consumed, takes the
    // unknown lot's remaining 1 and one known share at 26.00 ÷ 3.
    let sold = trades(&state, &rows, &[(8240, Sell, "split-sale")]);
    let s = &oracle("split")["sale"];
    assert_eq!(
        fifo(&sold, 8240),
        BasisResultV1::Partial {
            known: KnownPartV1 {
                quantity: balance(1, SECA_UNIT),
                carrying_cost: usd(&"8.67".into()),
                remainder: remainder(&s["remainder"]),
            },
            unknown_quantity: balance(1, SECA_UNIT),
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
    request.terms = split(2, 3);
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

/// `state` with position P2 declared and trade `n`, a buy of `row` on it.
fn other_position_buy(state: &DomainState, rows: &Rows, n: u32, row: &str) -> DomainState {
    let mut state = state.clone();
    for request in [
        account(Q2, unit_id(SECA_UNIT), AccountOriginV1::External),
        account(K2, unit_id(1), control(ControlRoleV1::InvestmentCarrying)),
    ] {
        let plan = CatalogEngine::set_complete(&state, &request).unwrap();
        commit_metadata(&mut state, &plan);
    }
    let plan = InvestmentEngine::declare_position(&state, &position(P2, SECA, Q2, K2)).unwrap();
    commit_metadata(&mut state, &plan);
    for mapping in state.accounting.as_mut().unwrap().accounts.values_mut() {
        mapping.path = format!("Currents:A{}", mapping.account_id.0.simple());
    }
    let mut request = trade(
        &state,
        n,
        Buy,
        Some(&rows.cash[row]),
        Some(&rows.quantity[row]),
        0,
    );
    request.position = id(P2);
    if let SourceValue::Known(quantity) = &mut request.quantity {
        quantity.leg.account_id = account_id(Q2);
    }
    for posting in &mut request.terms.postings {
        if posting.account_id == account_id(Q) {
            posting.account_id = account_id(Q2);
        } else if posting.account_id == account_id(K) {
            posting.account_id = account_id(K2);
        }
    }
    traded(&state, &request)
}

/// The lot of trade `n`'s buy.
fn lot_of(n: u32) -> RecognitionId {
    RecognitionId(id(n + 4).0)
}

/// The opening cohort's lot in `cohort()`.
fn opening_lot() -> RecognitionId {
    RecognitionId(id(7503).0)
}

/// An explicit selection of each `(lot, quantity in whole SECA)`, with the
/// owner's attributed choice.
fn explicit(lots: &[(RecognitionId, i128)]) -> LotSelectionV1 {
    LotSelectionV1::Explicit {
        acquisitions: lots
            .iter()
            .map(|(lot, quantity)| SelectedLotV1 {
                lot: *lot,
                quantity: balance(*quantity, SECA_UNIT),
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
        quantity: balance(10, SECA_UNIT),
        remaining: shares(remaining),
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
    let disposal = LegId(id(8243).0);
    let known_basis = BasisResultV1::Known {
        carrying_cost: usd(&o["carrying_cost"]),
        gross_gain: usd(&o["gross_gain"]),
        fees: usd(&o["fees"]),
        net_result: usd(&o["net_result"]),
        remainder: RemainderV1::ZERO,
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
    let AccountingIntent::Recognition(recognition) = &plan.accounting else {
        panic!("one recognition")
    };
    let posted: Vec<(AccountId, Amount)> = recognition
        .postings
        .iter()
        .map(|p| (p.account_id, p.amount.normalized().unwrap()))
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
    assert!(serde_json::from_value::<LotSelectionV1>(unknown_field).is_err());
    assert_eq!(
        basis.shares,
        [known_share(
            8200,
            balance(3, SECA_UNIT),
            usd(&o["carrying_cost"]),
            RemainderV1::ZERO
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
    rejected(&state, &candidate(&state, records, batch));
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
    let disposal = LegId(id(8243).0);
    let refused = |selection: LotSelectionV1| {
        assert!(BasisEngine::allocate(&state, disposal, selection.clone()).is_err());
        assert!(BasisEngine::adopt(&state, &explicit_adoption(selection)).is_err());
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
        refused(LotSelectionV1::Explicit {
            acquisitions: acquisitions.clone(),
            attributed_choice,
        });
    }
    // A lot bought on 2026-04-15, after the sale.
    refused(explicit(&[(lot_of(8260), 3)]));
    // The opening, whose acquisition date is unknown.
    refused(explicit(&[(opening_lot(), 3)]));
    // 6 from the 5-SECA lot.
    refused(explicit(&[(lot_of(8200), 6)]));
    // A lot of another position.
    refused(explicit(&[(lot_of(8280), 3)]));
    // A total other than the sale's, and a lot named twice.
    refused(explicit(&[(lot_of(8200), 2)]));
    refused(explicit(&[(lot_of(8200), 1), (lot_of(8200), 2)]));

    // Once the cohort sale takes 3 from the March lot, it has 2 left: a sale
    // of 4 on 2026-05-01 may take 2 from it and 2 from the April lot, but
    // not 3 from it.
    let adopted_state = adopted(&state, &explicit_adoption(supported));
    let later = trades(&adopted_state, &rows, &[(8300, Sell, "cohort-sale-4")]);
    let disposal = LegId(id(8303).0);
    let beyond = explicit(&[(lot_of(8200), 3), (lot_of(8260), 1)]);
    assert!(BasisEngine::allocate(&later, disposal, beyond).is_err());
    let o = oracle("explicit_two_lots");
    let within = explicit(&[(lot_of(8200), 2), (lot_of(8260), 2)]);
    assert_eq!(
        BasisEngine::allocate(&later, disposal, within).unwrap(),
        BasisResultV1::Known {
            carrying_cost: usd(&o["carrying_cost"]),
            gross_gain: usd(&o["gross_gain"]),
            fees: usd(&"0".into()),
            net_result: usd(&o["gross_gain"]),
            remainder: RemainderV1::ZERO,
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
