//! A planner that notices when a plan or a query runs the full recognition
//! audit instead of reading the audit trail the service passes.
use currents_domain::audit_trail::AuditTrail;
use currents_planning::calendar::CalendarEngine;
use currents_protocol::{CommandBodyV1, QueryResponseV1, QueryV1};
use currents_service::{CommandPlan, CommandPlanner, DomainPlanner, ImportEvidence};
use currents_types::{
    errors::EngineError, planning::ForecastRequestV1, records::AuthoritativeRecordV1,
    state::DomainState,
};
use std::{collections::BTreeSet, sync::Mutex};

/// The domain planner, which also plans each sampled command or query again
/// over a copy of the state in which every adoption fails its audit. The
/// trail still describes the copy, so a route that reads the trail plans the
/// copy as it plans the state, and a route that runs the full audit fails.
/// When the copy fails where the state does not, `Traced` records the
/// sample's case key. It returns the real result unchanged.
#[derive(Default)]
pub(super) struct Traced {
    /// The case key of the sample in progress, `Kind@basis` or
    /// `Kind@basis/variant`. Plans outside a sample are not checked.
    case: Mutex<Option<String>>,
    /// The keys of the samples whose copies failed.
    recorded: Mutex<BTreeSet<String>>,
}

impl Traced {
    /// Checks the plans and queries that follow under `key`, or none.
    pub(super) fn sample(&self, key: Option<&str>) {
        *self.case.lock().unwrap() = key.map(String::from);
    }

    /// The keys of the samples that ran the full audit.
    pub(super) fn recorded(&self) -> BTreeSet<String> {
        self.recorded.lock().unwrap().clone()
    }

    /// The key of the sample in progress, after checking that it names
    /// `kind`, the `kind` tag of the operation or query being planned.
    fn key(&self, kind: &serde_json::Value) -> Option<String> {
        let key = self.case.lock().unwrap().clone()?;
        let named = key.split('@').next();
        assert_eq!(named, kind.as_str(), "case {key} plans a {kind}");
        Some(key)
    }

    /// Records `key` when the copy failed and the state did not fail the
    /// same way.
    fn check<T>(&self, key: String, real: &Result<T, EngineError>, copy: Result<T, EngineError>) {
        if let Err(error) = copy
            && real.as_ref().err() != Some(&error)
        {
            self.recorded.lock().unwrap().insert(key);
        }
    }
}

/// `state` with every adoption's reason cleared, so each adoption fails its
/// audit while the trail of `state` still describes it.
fn unauditable(state: &DomainState) -> DomainState {
    let mut forged = state.clone();
    for record in forged.records_mut().values_mut() {
        if let AuthoritativeRecordV1::ActivityAdoption(adoption) = record {
            adoption.interpretation.reason.clear();
        }
    }
    forged
}

/// Another copy of `calendar`, from the bundled zone it names.
fn restored(calendar: &CalendarEngine) -> CalendarEngine {
    let data = calendar.calendar_data();
    let (_, tzif) = jiff_tzdb::get(&data.timezone).unwrap();
    CalendarEngine::new(&data.timezone, &data.timezone_data_version, tzif).unwrap()
}

impl CommandPlanner for Traced {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        let kind = serde_json::to_value(&body.operation).unwrap()["kind"].clone();
        let Some(key) = self.key(&kind) else {
            return DomainPlanner.prepare(body, state, trail, import, calendar);
        };
        let copied = calendar.as_ref().map(restored);
        let real = DomainPlanner.prepare(body, state, trail, import, calendar);
        let copy = DomainPlanner.prepare(body, &unauditable(state), trail, import, copied);
        self.check(key, &real, copy);
        real
    }

    fn query(
        &self,
        query: &QueryV1,
        scope: &currents_service::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<QueryResponseV1, EngineError> {
        let kind = serde_json::to_value(query).unwrap()["kind"].clone();
        let Some(key) = self.key(&kind) else {
            return DomainPlanner.query(query, scope, state, trail);
        };
        let real = DomainPlanner.query(query, scope, state, trail);
        let copy = DomainPlanner.query(query, scope, &unauditable(state), trail);
        self.check(key, &real, copy);
        real
    }

    fn forecast(
        &self,
        request: &ForecastRequestV1,
        state: &DomainState,
        trail: &AuditTrail,
        calendars: &[CalendarEngine],
    ) -> Result<QueryResponseV1, EngineError> {
        // A forecast answers a `RunForecast` query, checks a saved run or
        // runs a saved run's request again for a comparison.
        let case = self.case.lock().unwrap().clone();
        let kind = (case.as_deref())
            .and_then(|key| key.split('@').next())
            .filter(|kind| ["SaveForecast", "CompareForecast"].contains(kind))
            .unwrap_or("RunForecast");
        let Some(key) = self.key(&kind.into()) else {
            return DomainPlanner.forecast(request, state, trail, calendars);
        };
        let real = DomainPlanner.forecast(request, state, trail, calendars);
        let copy = DomainPlanner.forecast(request, &unauditable(state), trail, calendars);
        self.check(key, &real, copy);
        real
    }
}
