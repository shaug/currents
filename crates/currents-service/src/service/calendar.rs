//! The service's retained-calendar source. Planning routes, forecasts and
//! replay restore a calendar from the timezone bytes the history retains,
//! never from an installed timezone database.
use super::Service;
use crate::admission::error;
use currents_planning::calendar::{CalendarEngine, MAX_TIMEZONE_BYTES};
use currents_storage::HistoryReader;
use currents_types::{
    errors::{EngineError, ErrorClass},
    ids::CommitSeq,
    planning::ForecastCalendarDataV1,
};

impl Service {
    /// The calendar `data` names, restored from the timezone bytes the
    /// history retains through the service's current prefix. A snapshot
    /// whose bytes the history does not retain is the caller's error, not
    /// damage. A snapshot that does not describe its bytes, such as one with
    /// another size or holidays the bytes do not rebuild, fails too.
    pub async fn retained_calendar(
        &self,
        data: &ForecastCalendarDataV1,
    ) -> Result<CalendarEngine, EngineError> {
        let through = self.prefix()?.through;
        let store = self.inner.store.read().await;
        let history = store
            .as_ref()
            .ok_or_else(|| error(ErrorClass::Locked))?
            .history();
        if !history.retains(through, data.timezone_data.digest).await? {
            return Err(EngineError::refused("timezone_data"));
        }
        restore(&history, through, data).await
    }
}

/// The calendar `data` names, restored from the timezone bytes `source`
/// retains through `through`.
pub(crate) async fn restore(
    source: &HistoryReader,
    through: CommitSeq,
    data: &ForecastCalendarDataV1,
) -> Result<CalendarEngine, EngineError> {
    let bytes = crate::replay::retained(
        source,
        through,
        &data.timezone_data,
        MAX_TIMEZONE_BYTES,
        "timezone_data",
    )
    .await?;
    CalendarEngine::from_saved(data, &bytes)
}
