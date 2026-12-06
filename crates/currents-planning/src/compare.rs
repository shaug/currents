//! The C12 comparison of a saved forecast with what happened since: each
//! account's saved prediction beside its actual balance, and the status of
//! each predicted occurrence. It reads no state or clock and writes nothing.
use crate::forecast::ForecastEngine;
use currents_types::{
    errors::EngineError,
    planning::{
        BalanceComparisonV1, ForecastComparisonV1, ForecastRunV1, OccurrenceComparisonV1,
        OccurrenceStatusV1, PlannedLegConsumptionV1,
    },
    time::SourceValue,
};

impl ForecastEngine {
    /// Compares `saved`, a saved run, with `current`, a run of the same
    /// request at a later basis. The saved run's outputs give the
    /// predictions, and the current run's inputs give the actual balances and
    /// each occurrence's status, so a later correction gives a new comparison
    /// and never changes the prediction.
    pub fn compare(
        saved: &ForecastRunV1,
        current: &ForecastRunV1,
    ) -> Result<ForecastComparisonV1, EngineError> {
        let mut request = current.request.clone();
        request.basis = saved.request.basis.clone();
        if request != saved.request {
            return Err(EngineError::refused("current.request"));
        }
        let positions = &current.expanded_inputs.starting_positions;
        let mut balances = vec![];
        for output in &saved.outputs {
            for position in positions {
                let predicted = (output.daily_balances.iter())
                    .find(|b| b.account == position.account && b.date == position.as_of)
                    .map_or(SourceValue::Absent, |b| b.amount.clone());
                balances.push(BalanceComparisonV1 {
                    variant: output.variant,
                    account: position.account,
                    date: position.as_of,
                    predicted,
                    actual: position.amount.clone(),
                });
            }
        }
        let consumptions = &current.expanded_inputs.consumptions;
        let occurrences = (saved.expanded_inputs.consumptions.iter())
            .map(|s| {
                let now = consumptions
                    .iter()
                    .find(|c| c.occurrence == s.occurrence && c.planned_leg == s.planned_leg);
                OccurrenceComparisonV1 {
                    occurrence: s.occurrence.clone(),
                    planned_leg: s.planned_leg,
                    expected: s.expected,
                    status: now.map_or(OccurrenceStatusV1::NotActive, status),
                }
            })
            .collect();
        Ok(ForecastComparisonV1 {
            run: saved.id,
            balances,
            occurrences,
        })
    }
}

/// The status a current consumption gives its occurrence. A residual never
/// passes zero, so one that differs from the expected amount is partly met.
fn status(c: &PlannedLegConsumptionV1) -> OccurrenceStatusV1 {
    if c.variance.coefficient() != 0 {
        OccurrenceStatusV1::Exceeded
    } else if c.residual.coefficient() == 0 {
        OccurrenceStatusV1::Met
    } else if c.overdue {
        OccurrenceStatusV1::Overdue
    } else if c.residual != c.expected {
        OccurrenceStatusV1::PartlyMet
    } else {
        OccurrenceStatusV1::Open
    }
}
