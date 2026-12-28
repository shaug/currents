//! The service's retained-calendar source. A `SetCommitment` preview
//! restores its commitment's calendar here, and a `SetOccurrenceMatch`
//! preview restores the calendar of the revision that expands its match's
//! active key, from the timezone bytes the history retains, never from an
//! installed timezone database. A dataset's setup carries its household
//! zone's bytes from the engine's bundled database.
use super::Service;
use crate::admission::error;
use currents_planning::calendar::{CalendarEngine, MAX_TIMEZONE_BYTES};
use currents_types::{
    errors::{EngineError, ErrorClass},
    evidence::EvidenceContent,
    planning::ForecastCalendarDataV1,
    records::AuthoritativeRecordV1,
};

/// The bundled TZif bytes of the household calendar that each dataset
/// definition in `records` names, which the definition's commit carries.
pub(crate) fn household_tzif(records: &[AuthoritativeRecordV1]) -> Vec<EvidenceContent> {
    records
        .iter()
        .filter_map(|record| match record {
            AuthoritativeRecordV1::Dataset(d) => jiff_tzdb::get(&d.household_calendar.timezone)
                .map(|(_, tzif)| EvidenceContent {
                    digest: d.household_calendar.timezone_data.digest,
                    bytes: tzif.to_vec(),
                }),
            _ => None,
        })
        .collect()
}

impl Service {
    /// The calendar `data` names, restored from the timezone bytes the
    /// history retains through the service's current prefix. Without a
    /// verified prefix the lookup has no basis. A snapshot whose bytes the
    /// history does not retain is the caller's error, not damage. A snapshot
    /// that does not describe its bytes, such as one with another size,
    /// fails too.
    pub async fn retained_calendar(
        &self,
        data: &ForecastCalendarDataV1,
    ) -> Result<CalendarEngine, EngineError> {
        let through = self.basis()?.through;
        let store = self.inner.store.read().await;
        let history = store
            .as_ref()
            .ok_or_else(|| error(ErrorClass::Locked))?
            .history();
        if !history.retains(through, data.timezone_data.digest).await? {
            return Err(EngineError::refused("timezone_data"));
        }
        let bytes = crate::replay::retained(
            &history,
            through,
            &data.timezone_data,
            MAX_TIMEZONE_BYTES,
            "timezone_data",
        )
        .await?;
        CalendarEngine::from_saved(data, &bytes)
    }
}
