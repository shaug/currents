//! Exact native scale. No floating point.
use currents_types::{amount::Amount, errors::EngineError, ledger::UnitDefinition};
pub fn native_amount(amount: &Amount, unit: &UnitDefinition) -> Result<i128, EngineError> {
    unit.validate()?;
    amount.validate()?;
    if amount.unit_id() != unit.id || (unit.native_code == "USD" && unit.exponent != 2) {
        return Err(EngineError::precision());
    }
    amount.checked_rescale(unit.exponent)?;
    Ok(amount.checked_rescale(18)?.coefficient())
}
pub fn checked_sum(values: &[i128]) -> Result<i128, EngineError> {
    values.iter().try_fold(0i128, |sum, v| {
        if *v == i128::MIN {
            return Err(EngineError::precision());
        }
        let n = sum.checked_add(*v).ok_or_else(EngineError::precision)?;
        if n == i128::MIN {
            Err(EngineError::precision())
        } else {
            Ok(n)
        }
    })
}
