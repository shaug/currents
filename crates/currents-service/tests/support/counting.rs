//! A planner that counts plan preparations, for the tests that show a refusal
//! came before any.
use currents_domain::audit_trail::AuditTrail;
use currents_planning::calendar::CalendarEngine;
use currents_service::{CommandPlanner, DomainPlanner, ImportEvidence};
use currents_types::{errors::EngineError, state::DomainState};

/// The domain planner, counting its plan preparations, so a test can show a
/// refusal came before any.
#[derive(Default)]
pub(super) struct Counting {
    pub(super) prepared: std::sync::atomic::AtomicUsize,
}

impl CommandPlanner for Counting {
    fn prepare(
        &self,
        body: &currents_protocol::CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<currents_service::CommandPlan, EngineError> {
        self.prepared
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        DomainPlanner.prepare(body, state, trail, import, calendar)
    }
    fn query(
        &self,
        query: &currents_protocol::QueryV1,
        scope: &currents_service::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<currents_protocol::QueryResponseV1, EngineError> {
        DomainPlanner.query(query, scope, state, trail)
    }
}
