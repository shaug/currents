//! Variable-spending rate suggestions from complete months (design section 9).
use currents_types::{
    amount::Amount,
    errors::EngineError,
    measure::Money,
    planning::{CivilDateV1, VariableAssumptionV1, VariableRateInputsV1},
    time::{Date, SourceValue},
};
use std::mem::swap;

/// Estimates one account's monthly spending rate in one category.
pub struct VariableRateEngine;
impl VariableRateEngine {
    /// The median of the totals of the three latest calendar months that end
    /// on or before `as_of`. Unless each of those months is complete, and
    /// some leg gives the estimate a unit, the estimate is `Missing`. Legs in
    /// more than one unit are refused on `legs`.
    pub fn suggest(inputs: &VariableRateInputsV1) -> Result<VariableAssumptionV1, EngineError> {
        let mut units = inputs.legs.iter().map(|l| l.amount.unit_id());
        let unit = units.next();
        if units.any(|u| Some(u) != unit) {
            return Err(EngineError::refused("legs"));
        }
        let months = months(inputs.as_of.0)?;
        let mut suggestion = VariableAssumptionV1 {
            account: inputs.account,
            category: inputs.category,
            months: months.map(CivilDateV1).to_vec(),
            totals: vec![],
            estimate: SourceValue::Missing,
            support: vec![],
            pending: vec![],
        };
        let complete = (months.iter()).all(|m| inputs.complete_months.contains(&CivilDateV1(*m)));
        let Some(unit) = unit.filter(|_| complete) else {
            return Ok(suggestion);
        };
        let mut totals = [Amount::zero(unit); 3];
        for (month, total) in months.iter().zip(&mut totals) {
            for leg in (inputs.legs.iter()).filter(|l| first_day(l.date.0) == *month) {
                *total = total.checked_add(&leg.amount, "legs")?;
                suggestion.support.push(leg.leg);
                if leg.pending {
                    suggestion.pending.push(leg.leg);
                }
            }
        }
        suggestion.totals = totals.to_vec();
        let median = median(totals)?;
        let estimate = Money::new(median.coefficient(), median.scale(), median.unit_id())?;
        suggestion.estimate = SourceValue::Known(estimate);
        Ok(suggestion)
    }
}

/// The first day of `date`'s month, which every month has.
fn first_day(date: Date) -> Date {
    date.replace_day(1).unwrap_or(date)
}

/// The first days of the three latest months that end on or before `as_of`,
/// oldest first.
fn months(as_of: Date) -> Result<[Date; 3], EngineError> {
    let earlier = |month: Date| {
        (month.previous_day())
            .map(first_day)
            .ok_or_else(|| EngineError::refused("as_of"))
    };
    let current = first_day(as_of);
    let ends_today = as_of.next_day().is_none_or(|next| next.day() == 1);
    let latest = if ends_today {
        current
    } else {
        earlier(current)?
    };
    let middle = earlier(latest)?;
    Ok([earlier(middle)?, middle, latest])
}

/// The middle one of three totals in one unit.
fn median(totals: [Amount; 3]) -> Result<Amount, EngineError> {
    let above = |a: &Amount, b: &Amount| -> Result<bool, EngineError> {
        Ok(a.checked_add(&b.checked_neg()?, "legs")?.coefficient() > 0)
    };
    let [mut low, mut middle, mut high] = totals;
    if above(&low, &middle)? {
        swap(&mut low, &mut middle);
    }
    if above(&middle, &high)? {
        swap(&mut middle, &mut high);
    }
    if above(&low, &middle)? {
        swap(&mut low, &mut middle);
    }
    Ok(middle)
}
