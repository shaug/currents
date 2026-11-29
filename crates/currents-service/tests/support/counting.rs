//! A planner that counts plan preparations, for the tests that show a refusal
//! came before any. The test must name the financial service support module
//! `support_financial`.
use currents_types::{AccountingPrefixV1, EngineError};

/// Counts plan preparations, so a test can show a refusal came before any.
pub(super) struct Counting {
    pub(super) inner: super::support_financial::RelationshipPlanner,
    pub(super) prepared: std::sync::atomic::AtomicUsize,
}

impl currents_service::CommandPlanner for Counting {
    fn prepare(
        &self,
        body: &currents_protocol::CommandBodyV1,
        prefix: &AccountingPrefixV1,
    ) -> Result<currents_service::CommandPlan, EngineError> {
        self.prepared
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.prepare(body, prefix)
    }
    fn query(
        &self,
        query: &currents_protocol::QueryV1,
        prefix: &AccountingPrefixV1,
    ) -> Result<currents_protocol::QueryResponseV1, EngineError> {
        self.inner.query(query, prefix)
    }
}
