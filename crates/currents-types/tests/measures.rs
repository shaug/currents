//! Amounts, money, quantity, price and rate, and the one rounding module.
use currents_types::rounding::{Apportioned, half_even, largest_remainder, truncate};
use currents_types::{
    amount::Amount,
    errors::{EngineError, ErrorClass},
    ids::{AccountId, UnitId},
    ledger::{UnitDefinition, UnitKind},
    loans::{LoanAmountV1, LoanFeeV1, LoanUnresolvedPortionV1},
    measure::{Money, Price, Quantity, Rate},
    planning::{PlanningAmountsV1, PlanningRangeV1},
    queries::AggregateV1,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::fmt::Debug;

fn unit(n: u128) -> UnitId {
    UnitId::new(uuid::Uuid::from_u128(n)).unwrap()
}

const USD: u128 = 1;
const EUR: u128 = 2;
const SECA: u128 = 3;
const SECB: u128 = 4;

/// The catalog's definition of unit `n`, of `kind`.
fn defined(n: u128, kind: UnitKind) -> UnitDefinition {
    UnitDefinition {
        id: unit(n),
        exponent: 4,
        native_code: "SYN".into(),
        kind,
    }
}

#[test]
fn a_measure_takes_only_an_amount_in_a_unit_of_its_kind() {
    let dollars = Amount::new(1234, 2, unit(USD)).unwrap();
    let shares = Amount::new(25, 1, unit(SECA)).unwrap();
    let usd = defined(USD, UnitKind::Currency);
    let seca = defined(SECA, UnitKind::Security);
    assert_eq!(Money::of(dollars, &usd, "cash").unwrap().amount(), dollars);
    assert_eq!(
        Quantity::of(shares, &seca, "shares").unwrap().amount(),
        shares
    );
    // A security's amount is not money, and a currency's is not a quantity.
    let (cash, held) = (EngineError::refused("cash"), EngineError::refused("shares"));
    assert_eq!(Money::of(shares, &seca, "cash").unwrap_err(), cash);
    assert_eq!(Quantity::of(dollars, &usd, "shares").unwrap_err(), held);
    let points = defined(SECA, UnitKind::Analytical);
    assert_eq!(Quantity::of(shares, &points, "shares").unwrap_err(), held);
    // The definition is of the amount's own unit.
    let eur = defined(EUR, UnitKind::Currency);
    assert_eq!(Money::of(dollars, &eur, "cash").unwrap_err(), cash);
}

#[test]
fn quantity_times_price_is_money_in_the_price_currency() {
    let shares = Quantity::new(25, 1, unit(SECA)).unwrap();
    let dollars = Money::new(1234, 2, unit(USD)).unwrap();
    let price = Price::of(dollars, &defined(SECA, UnitKind::Security), "price").unwrap();
    assert_eq!((price.per(), price.money()), (unit(SECA), dollars));
    let value: Money = shares.times(&price, "value").unwrap();
    assert_eq!(value, Money::new(3085, 2, unit(USD)).unwrap());
    // A price is for a security, and it values only that security's quantity.
    let eur = defined(EUR, UnitKind::Currency);
    assert_eq!(
        Price::of(dollars, &eur, "price"),
        Err(EngineError::refused("price"))
    );
    let other = Price::of(dollars, &defined(SECB, UnitKind::Security), "price").unwrap();
    assert_eq!(
        shares.times(&other, "value"),
        Err(EngineError::refused("value"))
    );
}

#[test]
fn money_converts_only_through_a_rate_from_its_currency() {
    let euros = Money::new(10_000, 2, unit(EUR)).unwrap();
    let rate = Rate {
        per: unit(EUR),
        price: Money::new(110, 2, unit(USD)).unwrap(),
    };
    let dollars = euros.convert(&rate, "amount").unwrap();
    assert_eq!(dollars, Money::new(110, 0, unit(USD)).unwrap());
    // Converting builds a new value; the euros stay euros.
    assert_eq!(euros.unit_id(), unit(EUR));
    // A rate from another currency converts nothing, and the refusal names
    // the caller's field.
    assert_eq!(
        dollars.convert(&rate, "fee.amount"),
        Err(EngineError::refused("fee.amount"))
    );
}

#[test]
fn money_rounds_half_to_even() {
    let round = |coefficient, scale| {
        Money::new(coefficient, scale, unit(USD))
            .unwrap()
            .round_half_even(2)
            .unwrap()
    };
    let cents = |coefficient| Money::new(coefficient, 2, unit(USD)).unwrap();
    assert_eq!(round(2345, 3), cents(234));
    assert_eq!(round(2355, 3), cents(236));
    assert_eq!(round(-2345, 3), cents(-234));
    assert_eq!(round(23451, 4), cents(235));
    assert_eq!(round(5, 1), cents(50));
}

#[test]
fn rounding_rules() {
    assert_eq!(half_even(5, 2).unwrap(), 2);
    assert_eq!(half_even(7, 2).unwrap(), 4);
    assert_eq!(half_even(-5, 2).unwrap(), -2);
    assert_eq!(half_even(-7, 2).unwrap(), -4);
    assert!(half_even(1, 0).is_err());
    // Truncation cuts toward zero and leaves a short amount alone.
    let usd = |coefficient, scale| Amount::new(coefficient, scale, unit(USD)).unwrap();
    assert_eq!(truncate(usd(12_345, 3), 2).unwrap(), usd(1234, 2));
    assert_eq!(truncate(usd(-12_345, 3), 2).unwrap(), usd(-1234, 2));
    assert_eq!(truncate(usd(-999, 3), 0).unwrap(), Amount::zero(unit(USD)));
    assert_eq!(truncate(usd(5, 1), 2).unwrap(), usd(5, 1));
    assert_eq!(
        largest_remainder(1, &[1, 1], "ratios").unwrap(),
        Apportioned {
            shares: vec![1, 0],
            remainder: 1
        }
    );
    assert_eq!(
        largest_remainder(1000, &[1, 1, 1], "ratios").unwrap(),
        Apportioned {
            shares: vec![334, 333, 333],
            remainder: 1
        }
    );
    // 2.5 and 7.5 tie on their fractions, so the earlier weight gets the unit.
    assert_eq!(
        largest_remainder(10, &[1, 3], "ratios").unwrap(),
        Apportioned {
            shares: vec![3, 7],
            remainder: 1
        }
    );
    // Each error names the caller's field, an overflow as well as a refusal.
    let zero = largest_remainder(1, &[0, 0], "ratios").unwrap_err();
    assert_eq!(
        (zero.class, zero.field.unwrap().as_str()),
        (ErrorClass::PrecisionOrOverflow, "ratios")
    );
    assert_eq!(
        largest_remainder(-1, &[1], "ratios"),
        Err(EngineError::refused("ratios"))
    );
}

#[test]
fn measures_serialize_as_amounts_and_a_rate_names_its_currency() {
    let amount = Amount::new(11, 1, unit(USD)).unwrap();
    let money = Money::new(11, 1, unit(USD)).unwrap();
    assert_eq!(
        serde_json::to_value(money).unwrap(),
        serde_json::to_value(amount).unwrap()
    );
    let rate = Rate {
        per: unit(EUR),
        price: money,
    };
    let wire = json!({"per": unit(EUR), "price": amount});
    assert_eq!(serde_json::to_value(&rate).unwrap(), wire);
    assert_eq!(serde_json::from_value::<Rate>(wire).unwrap(), rate);
}

/// `value` serializes as `wire` and reads back as itself.
fn round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: T, wire: Value) {
    assert_eq!(serde_json::to_value(&value).unwrap(), wire);
    assert_eq!(serde_json::from_value::<T>(wire).unwrap(), value);
}

#[test]
fn loan_portions_planning_amounts_and_aggregate_totals_hold_money_as_amounts() {
    let money = Money::new(11, 1, unit(USD)).unwrap();
    let amount = serde_json::to_value(money.amount()).unwrap();
    let account = AccountId::new(uuid::Uuid::from_u128(10)).unwrap();
    assert_eq!(LoanAmountV1::Known(money).known(), Some(money));
    round_trip(
        LoanAmountV1::Known(money),
        json!({"state": "Known", "value": amount}),
    );
    let portion = json!({"account": account, "amount": amount});
    round_trip(
        LoanFeeV1 {
            account,
            amount: money,
        },
        portion.clone(),
    );
    round_trip(
        LoanUnresolvedPortionV1 {
            account,
            amount: money,
        },
        portion,
    );
    round_trip(
        PlanningAmountsV1::Nominal(money),
        json!({"kind": "Nominal", "value": amount}),
    );
    let range = PlanningRangeV1 {
        low: money,
        base: money,
        high: money,
    };
    let bounds = json!({"low": amount, "base": amount, "high": amount});
    round_trip(
        PlanningAmountsV1::Range(range),
        json!({"kind": "Range", "value": bounds}),
    );
    round_trip(
        AggregateV1::Exact(money),
        json!({"kind": "Exact", "value": amount}),
    );
    let subtotal = json!({"known": amount, "omitted": [], "obstructions": []});
    round_trip(
        AggregateV1::KnownSubtotal {
            known: money,
            omitted: vec![],
            obstructions: vec![],
        },
        json!({"kind": "KnownSubtotal", "value": subtotal}),
    );
    round_trip(
        AggregateV1::Range {
            low: money,
            high: money,
        },
        json!({"kind": "Range", "value": {"low": amount, "high": amount}}),
    );
}

#[test]
fn equal_values_are_equal_amounts() {
    let usd = |coefficient, scale| Amount::new(coefficient, scale, unit(USD)).unwrap();
    assert_eq!(usd(12300, 4), usd(123, 2));
    assert_eq!(usd(0, 18), Amount::zero(unit(USD)));
    let decoded: Amount =
        serde_json::from_value(json!({"coefficient": "100", "scale": 2, "unit_id": unit(USD)}))
            .unwrap();
    assert_eq!(decoded, usd(1, 0));
    // Every operation's result is canonical too: 1.5 + 0.5 is 2, at scale 0.
    let sum = usd(15, 1).checked_add(&usd(5, 1), "amount").unwrap();
    assert_eq!(sum, usd(2, 0));
    assert_eq!(sum.scale(), 0);
    assert_eq!(usd(-50, 2).checked_neg().unwrap(), usd(5, 1));
    assert_eq!(usd(25, 1).checked_ratio(2, 1, 2).unwrap(), usd(5, 0));
    // The same value in another unit is another amount.
    assert_ne!(usd(1, 0), Amount::new(1, 0, unit(EUR)).unwrap());
}

#[test]
fn an_amount_reads_its_coefficient_at_any_scale_that_holds_it() {
    let usd = |coefficient, scale| Amount::new(coefficient, scale, unit(USD)).unwrap();
    let price = usd(12_300, 4);
    assert_eq!((price.coefficient(), price.scale()), (123, 2));
    assert_eq!(price.coefficient_at(2).unwrap(), 123);
    assert_eq!(price.coefficient_at(18).unwrap(), 123 * 10i128.pow(16));
    assert!(price.check_scale(2).is_ok());
    // One place cannot hold 1.23, and i128 cannot hold i128::MAX tenths.
    let precision = Err(EngineError::precision());
    assert_eq!(price.coefficient_at(1), precision);
    assert_eq!(price.check_scale(1), Err(EngineError::precision()));
    assert!(usd(i128::MAX, 0).check_scale(1).is_err());
}
