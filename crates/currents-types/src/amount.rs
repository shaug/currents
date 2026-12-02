//! Exact bounded decimal arithmetic. No implicit rounding or unit conversion.
use crate::{errors::EngineError, ids::UnitId};
use num_bigint::BigInt;
use num_traits::{ToPrimitive, Zero};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
/// The exact decimal `coefficient × 10^-scale` in one unit, with the fewest
/// decimal places that hold it. The fields are private, so every amount
/// passes [`Amount::new`], and two amounts are equal exactly when their
/// values and units are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Amount {
    coefficient: i128,
    scale: u8,
    unit_id: UnitId,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    coefficient: String,
    scale: u8,
    unit_id: UnitId,
}
impl Amount {
    /// `coefficient × 10^-scale` in `unit_id`, without trailing zeros. A
    /// scale above 18 or the coefficient `i128::MIN` is refused.
    pub fn new(coefficient: i128, scale: u8, unit_id: UnitId) -> Result<Self, EngineError> {
        if scale > 18 || coefficient == i128::MIN {
            return Err(EngineError::precision());
        }
        let mut v = Self {
            coefficient,
            scale,
            unit_id,
        };
        while v.scale > 0 && v.coefficient % 10 == 0 {
            v.coefficient /= 10;
            v.scale = v.scale.checked_sub(1).ok_or_else(EngineError::precision)?;
        }
        Ok(v)
    }
    /// Zero in `unit_id`.
    pub const fn zero(unit_id: UnitId) -> Self {
        Self {
            coefficient: 0,
            scale: 0,
            unit_id,
        }
    }
    pub const fn coefficient(&self) -> i128 {
        self.coefficient
    }
    pub const fn scale(&self) -> u8 {
        self.scale
    }
    pub const fn unit_id(&self) -> UnitId {
        self.unit_id
    }
    /// The coefficient of this amount written with `scale` decimal places.
    /// A scale too small to hold the amount, or a coefficient past `i128`,
    /// is a precision error.
    pub fn coefficient_at(&self, scale: u8) -> Result<i128, EngineError> {
        let extra = scale
            .checked_sub(self.scale)
            .ok_or_else(EngineError::precision)?;
        10i128
            .checked_pow(extra.into())
            .and_then(|factor| self.coefficient.checked_mul(factor))
            .ok_or_else(EngineError::precision)
    }
    /// Refuses, with a precision error, an amount that `scale` decimal
    /// places cannot hold.
    pub fn check_scale(&self, scale: u8) -> Result<(), EngineError> {
        self.coefficient_at(scale).map(drop)
    }
    pub fn checked_neg(&self) -> Result<Self, EngineError> {
        Self::new(
            self.coefficient
                .checked_neg()
                .ok_or_else(EngineError::precision)?,
            self.scale,
            self.unit_id,
        )
    }
    /// The sum of two amounts in the same unit. Either error names `field`,
    /// the caller's path to the amounts it adds.
    pub fn checked_add(&self, other: &Self, field: &'static str) -> Result<Self, EngineError> {
        if self.unit_id != other.unit_id {
            return Err(EngineError::refused(field));
        }
        let scale = self.scale.max(other.scale);
        let sum = || {
            Self::new(
                self.coefficient_at(scale)?
                    .checked_add(other.coefficient_at(scale)?)
                    .ok_or_else(EngineError::precision)?,
                scale,
                self.unit_id,
            )
        };
        sum().map_err(|e| e.at(field))
    }
    /// Multiply by an exact bounded rational; a nonintegral result is rejected.
    /// At most three i128-sized factors and 10^18 are materialized, never arbitrary input integers.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "CUR-003: bounded BigInt arithmetic; reviewed in docs/lint-allowlist.json"
    )]
    pub fn checked_ratio(
        &self,
        numerator: i128,
        denominator: i128,
        scale: u8,
    ) -> Result<Self, EngineError> {
        if scale > 18 || numerator == i128::MIN || denominator == 0 || denominator == i128::MIN {
            return Err(EngineError::precision());
        }
        let n = BigInt::from(self.coefficient)
            * BigInt::from(numerator)
            * BigInt::from(10).pow(scale.into());
        let d = BigInt::from(denominator) * BigInt::from(10).pow(self.scale.into());
        if !(&n % &d).is_zero() {
            return Err(EngineError::precision());
        }
        Self::new(
            (n / d).to_i128().ok_or_else(EngineError::precision)?,
            scale,
            self.unit_id,
        )
    }
    /// `self` times `numerator / denominator`, exactly, or `None` when no
    /// scale up to 18 holds the product.
    pub fn exact_ratio(&self, numerator: i128, denominator: i128) -> Option<Self> {
        (0..=18).find_map(|scale| self.checked_ratio(numerator, denominator, scale).ok())
    }
    pub fn decimal_string(&self) -> Result<String, EngineError> {
        let neg = if self.coefficient < 0 { "-" } else { "" };
        let digits = self.coefficient.abs().to_string();
        if self.scale == 0 {
            return Ok(format!("{neg}{digits}"));
        }
        let padded = format!("{:0>width$}", digits, width = self.scale as usize + 1);
        let p = padded
            .len()
            .checked_sub(self.scale as usize)
            .ok_or_else(EngineError::precision)?;
        Ok(format!("{neg}{}.{}", &padded[..p], &padded[p..]))
    }
}
impl Serialize for Amount {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Wire {
            coefficient: self.coefficient.to_string(),
            scale: self.scale,
            unit_id: self.unit_id,
        }
        .serialize(s)
    }
}
impl<'de> Deserialize<'de> for Amount {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = Wire::deserialize(d)?;
        let digits = w.coefficient.strip_prefix('-').unwrap_or(&w.coefficient);
        if w.coefficient.len() > 40
            || digits.is_empty()
            || !digits.bytes().all(|b| b.is_ascii_digit())
            || (digits.len() > 1 && digits.starts_with('0'))
        {
            return Err(serde::de::Error::custom("invalid coefficient"));
        }
        let c = w
            .coefficient
            .parse()
            .map_err(|_| serde::de::Error::custom("coefficient overflow"))?;
        Self::new(c, w.scale, w.unit_id).map_err(serde::de::Error::custom)
    }
}
impl crate::schema::Schema for Amount {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"object","additionalProperties":false,"required":["coefficient","scale","unit_id"],"properties":{"coefficient":{"type":"string","pattern":"^-?(0|[1-9][0-9]{0,38})$","maxLength":40},"scale":{"type":"integer","minimum":0,"maximum":18},"unit_id":<UnitId as crate::schema::Schema>::schema()}})
    }
}
