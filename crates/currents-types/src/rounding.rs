//! The rounding rules. Every rounding in Currents uses one of these, and
//! nothing else rounds.
use crate::{amount::Amount, errors::EngineError};
use num_bigint::BigInt;
use num_traits::{Signed, ToPrimitive, Zero};

/// `numerator / denominator` rounded to the nearest integer, with an exact
/// half rounding to the even neighbour. `denominator` is positive.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "Bounded BigInt intermediates; C05 exact rational arithmetic"
)]
pub fn half_even(numerator: i128, denominator: i128) -> Result<i128, EngineError> {
    if denominator <= 0 {
        return Err(EngineError::precision());
    }
    let n = BigInt::from(numerator);
    let d = BigInt::from(denominator);
    let quotient = &n / &d;
    let twice = (&n % &d).abs() * 2;
    let odd = !(&quotient % 2u8).is_zero();
    let rounded = if twice > d || (twice == d && odd) {
        quotient + n.signum()
    } else {
        quotient
    };
    rounded.to_i128().ok_or_else(EngineError::precision)
}

/// `amount` with at most `exponent` decimal places, cut toward zero.
pub fn truncate(amount: Amount, exponent: u8) -> Result<Amount, EngineError> {
    let Some(extra) = amount.scale().checked_sub(exponent) else {
        return Ok(amount);
    };
    let kept = 10i128
        .checked_pow(extra.into())
        .and_then(|divisor| amount.coefficient().checked_div(divisor))
        .ok_or_else(EngineError::precision)?;
    Amount::new(kept, exponent, amount.unit_id())
}

/// `total` divided among `weights` in proportion, in whole units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apportioned {
    /// One share per weight, in the weights' order. The shares sum to the
    /// total.
    pub shares: Vec<i128>,
    /// The units left after each share took the whole part of its exact
    /// portion. They went one at a time to the largest fractional parts.
    pub remainder: i128,
}

/// The largest-remainder division of `total` among `weights`. Each share
/// first takes the whole part of `total × weight ÷ Σweights`; the units left
/// go one at a time to the largest fractional parts, and a tie goes to the
/// earlier weight. `total` and every weight are nonnegative, and some weight
/// is positive. An error names `field`, the caller's path to the total and
/// weights.
pub fn largest_remainder(
    total: i128,
    weights: &[i128],
    field: &'static str,
) -> Result<Apportioned, EngineError> {
    if total < 0 || weights.iter().any(|w| *w < 0) {
        return Err(EngineError::refused(field));
    }
    apportion(total, weights).map_err(|e| e.at(field))
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "Bounded nonnegative BigInt products and sums; C05 exact allocation"
)]
fn apportion(total: i128, weights: &[i128]) -> Result<Apportioned, EngineError> {
    if weights.len() > 20_000 {
        return Err(EngineError::precision());
    }
    let sum: BigInt = weights.iter().map(|w| BigInt::from(*w)).sum();
    if sum.is_zero() {
        return Err(EngineError::precision());
    }
    let mut shares = Vec::with_capacity(weights.len());
    let mut fractions = Vec::with_capacity(weights.len());
    for (i, weight) in weights.iter().enumerate() {
        let exact = BigInt::from(total) * weight;
        shares.push(
            (&exact / &sum)
                .to_i128()
                .ok_or_else(EngineError::precision)?,
        );
        fractions.push((exact % &sum, i));
    }
    let whole = shares
        .iter()
        .try_fold(0i128, |sum, share| sum.checked_add(*share))
        .ok_or_else(EngineError::precision)?;
    let remainder = total
        .checked_sub(whole)
        .ok_or_else(EngineError::precision)?;
    fractions.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let left = usize::try_from(remainder).map_err(|_| EngineError::precision())?;
    for (_, i) in fractions.into_iter().take(left) {
        if let Some(share) = shares.get_mut(i) {
            *share = share.checked_add(1).ok_or_else(EngineError::precision)?;
        }
    }
    Ok(Apportioned { shares, remainder })
}
