//! Amounts with one fixed meaning: money in a currency, a quantity of a
//! security, the price of one unit of a security and the rate of one
//! currency in another. Money and a quantity each wrap an [`Amount`] and
//! serialize as one, so a quantity passed where money belongs fails to
//! compile. [`Money::of`] and [`Quantity::of`] check an amount's unit
//! against the catalog's definition and refuse a unit of another kind.
//! `new`, `zero` and deserialization take a bare unit ID and check no kind,
//! since they have no catalog. A price names its security's unit, and a
//! quantity times a price for its own unit is money. Money converts to
//! another currency only through a rate. [`Amount`] itself stays the
//! unit-generic ledger amount: an account can hold a currency or a security.
//!
//! ```compile_fail,E0308
//! use currents_types::measure::{Money, Quantity};
//! fn mix(cash: Money, shares: Quantity) -> Money {
//!     cash.checked_add(&shares, "cash").unwrap()
//! }
//! ```
use crate::ledger::{UnitDefinition, UnitKind};
use crate::schema::Schema;
use crate::walk::{Walk, Walker};
use crate::{amount::Amount, dto, errors::EngineError, ids::UnitId, rounding};
use num_bigint::BigInt;
use num_traits::{ToPrimitive, Zero};
use std::cmp::Ordering;

macro_rules! measure { ($(#[$doc:meta])* $name:ident, $kind:expr) => {
    $(#[$doc])*
    #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(transparent)]
    pub struct $name(Amount);
    impl $name {
        pub fn new(coefficient: i128, scale: u8, unit_id: UnitId) -> Result<Self, EngineError> {
            Amount::new(coefficient, scale, unit_id).map(Self)
        }
        /// `amount` as this measure. `unit` is the catalog's definition of
        /// the amount's unit; a definition of another unit, or a unit of
        /// another kind, is refused, naming `field`.
        pub fn of(
            amount: Amount,
            unit: &UnitDefinition,
            field: &'static str,
        ) -> Result<Self, EngineError> {
            if unit.id != amount.unit_id() || unit.kind != $kind {
                return Err(EngineError::refused(field));
            }
            Ok(Self(amount))
        }
        /// Zero in `unit_id`.
        pub const fn zero(unit_id: UnitId) -> Self {
            Self(Amount::zero(unit_id))
        }
        /// The amount this value holds.
        pub const fn amount(&self) -> Amount {
            self.0
        }
        pub const fn unit_id(&self) -> UnitId {
            self.0.unit_id()
        }
        /// -1, 0 or 1, as the value is negative, zero or positive.
        pub const fn signum(&self) -> i128 {
            self.0.coefficient().signum()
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
    Money,
    UnitKind::Currency
);
measure!(
    /// An amount of a security, in the security's unit.
    Quantity,
    UnitKind::Security
);

/// The price of one unit of a security, as money in a currency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Price {
    per: UnitId,
    money: Money,
}

impl Price {
    /// `money` as the price of one unit of `security`, the catalog's
    /// definition of a security unit. A unit of another kind is refused,
    /// naming `field`.
    pub fn of(
        money: Money,
        security: &UnitDefinition,
        field: &'static str,
    ) -> Result<Self, EngineError> {
        if security.kind != UnitKind::Security {
            return Err(EngineError::refused(field));
        }
        Ok(Self {
            per: security.id,
            money,
        })
    }
    /// The unit of the priced security.
    pub const fn per(&self) -> UnitId {
        self.per
    }
    /// The price as money in a currency.
    pub const fn money(&self) -> Money {
        self.money
    }
}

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
    let ten = BigInt::from(10);
    let mut n = BigInt::from(a.coefficient()) * BigInt::from(b.coefficient());
    let mut scale = u32::from(a.scale()) + u32::from(b.scale());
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
    /// This quantity times `price`: exact money in the price's currency. A
    /// price for any unit but this quantity's is refused. An error names
    /// `field`, the caller's path to the price.
    pub fn times(&self, price: &Price, field: &'static str) -> Result<Money, EngineError> {
        if self.unit_id() != price.per {
            return Err(EngineError::refused(field));
        }
        product(&self.0, &price.money.0, price.money.unit_id())
            .map(Money)
            .map_err(|e| e.at(field))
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
    /// This money with at most `exponent` decimal places, rounded half to
    /// even.
    pub fn round_half_even(&self, exponent: u8) -> Result<Self, EngineError> {
        let Some(extra) = self.0.scale().checked_sub(exponent) else {
            return Ok(*self);
        };
        let divisor = 10i128
            .checked_pow(extra.into())
            .ok_or_else(EngineError::precision)?;
        Self::new(
            rounding::half_even(self.0.coefficient(), divisor)?,
            exponent,
            self.unit_id(),
        )
    }
}
