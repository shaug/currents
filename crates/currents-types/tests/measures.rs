//! Money, quantity, price and rate, and the one rounding module.
use currents_types::rounding::{Apportioned, half_even, largest_remainder};
use currents_types::{
    amount::Amount,
    errors::{EngineError, ErrorClass},
    ids::UnitId,
    measure::{Money, Price, Quantity, Rate},
};
use serde_json::json;

fn unit(n: u128) -> UnitId {
    UnitId::new(uuid::Uuid::from_u128(n)).unwrap()
}

const USD: u128 = 1;
const EUR: u128 = 2;
const SECA: u128 = 3;

#[test]
fn quantity_times_price_is_money_in_the_price_currency() {
    let shares = Quantity::new(25, 1, unit(SECA)).unwrap();
    let price = Price::new(1234, 2, unit(USD)).unwrap();
    let value: Money = shares.times(&price).unwrap();
    assert_eq!(value, Money::new(3085, 2, unit(USD)).unwrap());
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
    let money = Money::from(amount);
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
