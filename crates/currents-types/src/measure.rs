//! Amounts with one fixed meaning: money in a currency, a quantity of a
//! security, the price of one unit of a security and the rate of one
//! currency in another. Each wraps an [`Amount`] and serializes as one, so a
//! quantity passed where money belongs fails to compile. A quantity times a
//! price is money, and money converts to another currency only through a
//! rate. [`Amount`] itself stays the unit-generic ledger amount: an account
//! can hold a currency or a security.
//!
//! ```compile_fail
//! use currents_types::{Money, Quantity};
//! fn mix(cash: Money, shares: Quantity) -> Money {
//!     cash.checked_add(&shares).unwrap()
//! }
//! ```
use crate::schema::Schema;
use crate::walk::{Walk, Walker};
use crate::{amount::Amount, dto, errors::EngineError, ids::UnitId, rounding};
use num_bigint::BigInt;
use num_traits::{ToPrimitive, Zero};
use std::cmp::Ordering;

macro_rules! measure { ($(#[$doc:meta])* $name:ident) => {
    $(#[$doc])*
    #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(transparent)]
    pub struct $name(Amount);
    impl $name {
        pub fn new(coefficient: i128, scale: u8, unit_id: UnitId) -> Result<Self, EngineError> {
            Amount::new(coefficient, scale, unit_id).map(Self)
        }
        /// Zero in `unit_id`.
        pub const fn zero(unit_id: UnitId) -> Self {
            Self(Amount { coefficient: 0, scale: 0, unit_id })
        }
        /// The amount this value holds.
        pub const fn amount(&self) -> Amount {
            self.0
        }
        pub const fn unit_id(&self) -> UnitId {
            self.0.unit_id
        }
        /// -1, 0 or 1, as the value is negative, zero or positive.
        pub const fn signum(&self) -> i128 {
            self.0.coefficient.signum()
        }
        pub fn normalized(self) -> Result<Self, EngineError> {
            self.0.normalized().map(Self)
        }
        pub fn checked_rescale(&self, scale: u8) -> Result<Self, EngineError> {
            self.0.checked_rescale(scale).map(Self)
        }
        pub fn checked_neg(&self) -> Result<Self, EngineError> {
            self.0.checked_neg().map(Self)
        }
        /// The sum of two values in the same unit. An error names `field`,
        /// the caller's path to the values.
        pub fn checked_add(&self, other: &Self, field: &'static str) -> Result<Self, EngineError> {
            self.0.checked_add(&other.0, field).map(Self)
        }
        /// The difference of two values in the same unit. An error names
        /// `field`.
        pub fn checked_sub(&self, other: &Self, field: &'static str) -> Result<Self, EngineError> {
            let negated = other.0.checked_neg().map_err(|e| e.at(field))?;
            self.0.checked_add(&negated, field).map(Self)
        }
        /// How this value compares with `other`, in the same unit. An error
        /// names `field`.
        pub fn checked_cmp(&self, other: &Self, field: &'static str) -> Result<Ordering, EngineError> {
            Ok(self.checked_sub(other, field)?.signum().cmp(&0))
        }
        pub fn decimal_string(&self) -> Result<String, EngineError> {
            self.0.decimal_string()
        }
    }
    impl From<Amount> for $name {
        fn from(amount: Amount) -> Self {
            Self(amount)
        }
    }
    impl Schema for $name {
        fn schema() -> serde_json::Value {
            Amount::schema()
        }
    }
    impl Walk for $name {
        fn walk(&self, walker: &mut dyn Walker) {
            walker.amount(&self.0);
        }
    }
}; }

measure!(
    /// An amount of a currency.
    Money
);
measure!(
    /// An amount of a security, in the security's unit.
    Quantity
);
measure!(
    /// The price of one unit of a security, as money in a currency. What it
    /// prices is recorded beside it.
    Price
);

// The price of one unit of currency `per`, as money in another currency.
dto!(Rate {
    per: UnitId,
    price: Money
});

/// `a × b` in `unit_id`, exactly, at the smallest scale that holds it.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "Bounded BigInt product of two i128 coefficients; C05 exact rational arithmetic"
)]
fn product(a: &Amount, b: &Amount, unit_id: UnitId) -> Result<Amount, EngineError> {
    a.validate()?;
    b.validate()?;
    let ten = BigInt::from(10);
    let mut n = BigInt::from(a.coefficient) * BigInt::from(b.coefficient);
    let mut scale = u32::from(a.scale) + u32::from(b.scale);
    while scale > 0 && (&n % &ten).is_zero() {
        n /= &ten;
        scale -= 1;
    }
    Amount::new(
        n.to_i128().ok_or_else(EngineError::precision)?,
        u8::try_from(scale).map_err(|_| EngineError::precision())?,
        unit_id,
    )
}

impl Quantity {
    /// This quantity times `price`: exact money in the price's currency.
    pub fn times(&self, price: &Price) -> Result<Money, EngineError> {
        product(&self.0, &price.0, price.unit_id()).map(Money)
    }
}

impl Money {
    /// This money in the rate's currency, exactly: a new value, never this
    /// one relabelled. Money in any currency but the rate's `per` is
    /// refused. An error names `field`, the caller's path to the money.
    pub fn convert(&self, rate: &Rate, field: &'static str) -> Result<Self, EngineError> {
        if self.unit_id() != rate.per {
            return Err(EngineError::refused(field));
        }
        product(&self.0, &rate.price.0, rate.price.unit_id())
            .map(Self)
            .map_err(|e| e.at(field))
    }
    /// This money at scale `exponent`, rounded half to even.
    pub fn round_half_even(&self, exponent: u8) -> Result<Self, EngineError> {
        let Some(extra) = self.0.scale.checked_sub(exponent) else {
            return self.checked_rescale(exponent);
        };
        let divisor = 10i128
            .checked_pow(extra.into())
            .ok_or_else(EngineError::precision)?;
        Self::new(
            rounding::half_even(self.0.coefficient, divisor)?,
            exponent,
            self.unit_id(),
        )
    }
}
