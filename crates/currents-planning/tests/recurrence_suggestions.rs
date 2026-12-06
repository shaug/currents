//! CUR-028 suggestions through `VariableRateEngine::suggest`, over the
//! synthetic inputs in `fixtures/planning/suggestions`.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_planning::variable::VariableRateEngine;
use currents_types::{
    amount::Amount,
    ids::{Id, LegId},
    measure::Money,
    planning::{CivilDateV1, VariableAssumptionV1, VariableRateInputsV1},
    time::SourceValue,
};
use refusal::refuses;

fn id<T: Id>(n: u32) -> T {
    T::new(format!("00000000-0000-0000-0000-{n:012}").parse().unwrap()).unwrap()
}
fn date(s: &str) -> CivilDateV1 {
    serde_json::from_value(serde_json::json!(s)).unwrap()
}
fn cents(n: i128) -> Amount {
    Amount::new(n, 2, id(1)).unwrap()
}
fn legs(ns: &[u32]) -> Vec<LegId> {
    ns.iter().map(|n| id(*n)).collect()
}
/// One account's spending in one category as of 2 April 2026: January totals
/// −300.00, February −310.00 in one pending leg, and March −400.00. A
/// December leg and a pending April leg sit outside the three months.
fn variable() -> VariableRateInputsV1 {
    serde_json::from_str(include_str!(
        "../../../fixtures/planning/suggestions/variable.json"
    ))
    .unwrap()
}
fn suggest(inputs: &VariableRateInputsV1) -> VariableAssumptionV1 {
    VariableRateEngine::suggest(inputs).unwrap()
}

#[test]
fn cur_028_3_insufficient() {
    let months = vec![date("2026-01-01"), date("2026-02-01"), date("2026-03-01")];
    // Three complete months give their median, with the months, their totals
    // and the legs in them. The pending February leg is disclosed; the
    // pending April leg supports nothing.
    let three = suggest(&variable());
    assert_eq!(
        three,
        VariableAssumptionV1 {
            account: id(10),
            category: Some(id(70)),
            months: months.clone(),
            totals: vec![cents(-30000), cents(-31000), cents(-40000)],
            estimate: SourceValue::Known(Money::new(-31000, 2, id(1)).unwrap()),
            support: legs(&[601, 602, 603, 604, 605]),
            pending: legs(&[603]),
        }
    );

    // With January not complete, two complete months give no estimate, not
    // zero, and still name the months examined.
    let mut two = variable();
    two.complete_months.retain(|m| *m != date("2026-01-01"));
    let missing = VariableAssumptionV1 {
        months,
        totals: vec![],
        estimate: SourceValue::Missing,
        support: vec![],
        pending: vec![],
        ..three
    };
    assert_eq!(suggest(&two), missing);

    // A middle month that is not complete also leaves the estimate missing.
    let mut gap = variable();
    gap.complete_months.retain(|m| *m != date("2026-02-01"));
    assert_eq!(suggest(&gap), missing);

    // A complete month with no legs totals zero: −300.00, 0.00 and −400.00
    // give −300.00.
    let mut empty = variable();
    empty.legs.retain(|l| l.date != date("2026-02-14"));
    let zero = suggest(&empty);
    assert_eq!(zero.totals, [cents(-30000), cents(0), cents(-40000)]);
    assert_eq!(
        zero.estimate,
        SourceValue::Known(Money::new(-30000, 2, id(1)).unwrap())
    );
    assert_eq!(zero.pending, []);

    // Legs in two units are refused on `legs`.
    let mut mixed = variable();
    mixed.legs[0].amount = Amount::new(-100, 0, id(2)).unwrap();
    refuses(VariableRateEngine::suggest(&mixed), "legs");
}
