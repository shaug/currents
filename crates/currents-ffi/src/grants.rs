//! The authority the owner host grants the service's requests. No session is
//! bound yet, so every request is refused.
use currents_protocol::{AuthorizationEnvelope, CommandBodyV1, PreviewV1, QueryV1, RequestContext};
use currents_service::{
    ApprovalChallenge, DatasetId, EngineError, ErrorClass, HostGrants, InstanceId, OffsetDateTime,
    ResultAccess, SafeNextAction,
};

/// The host's sessions. It holds none, so it refuses every request with
/// `Unauthorized`.
pub(crate) struct SessionGrants;

/// The refusal of a request no bound session authorizes.
fn unauthorized() -> Result<(), EngineError> {
    Err(EngineError {
        class: ErrorClass::Unauthorized,
        affected_scope: vec![],
        field: None,
        next_action: SafeNextAction::Authenticate,
        detail: None,
    })
}

impl HostGrants for SessionGrants {
    fn revoke_sessions(&self, _: DatasetId, _: InstanceId) {}
    fn authenticate(
        &self,
        _: &RequestContext,
        _: DatasetId,
        _: Option<&str>,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        unauthorized()
    }
    fn authorize_command(&self, _: &RequestContext, _: &CommandBodyV1) -> Result<(), EngineError> {
        unauthorized()
    }
    fn authorize_effects(&self, _: &RequestContext, _: &PreviewV1) -> Result<(), EngineError> {
        unauthorized()
    }
    fn publish_challenge(&self, _: &ApprovalChallenge) -> Result<(), EngineError> {
        unauthorized()
    }
    fn verify_approval(
        &self,
        _: &RequestContext,
        _: &AuthorizationEnvelope,
        _: &ApprovalChallenge,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        unauthorized()
    }
    fn authorize_result(&self, _: &RequestContext, _: ResultAccess<'_>) -> Result<(), EngineError> {
        unauthorized()
    }
    fn authorize_query(&self, _: &RequestContext, _: &QueryV1) -> Result<(), EngineError> {
        unauthorized()
    }
}
