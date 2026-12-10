//! The authority the owner host grants the service's requests: every bound,
//! unrevoked session holds the owner's full scope, and no approval passes.
use currents_protocol::{AuthorizationEnvelope, CommandBodyV1, PreviewV1, QueryV1, RequestContext};
use currents_service::{
    ApprovalChallenge, DatasetId, EngineError, ErrorClass, HostGrants, HostSessionV1, InstanceId,
    OffsetDateTime, ResultAccess, SafeNextAction, SessionId,
};
use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

/// The sessions the host bound on one service.
pub(crate) struct SessionGrants {
    dataset: DatasetId,
    /// Each bound session and whether it was revoked.
    sessions: Mutex<BTreeMap<SessionId, (HostSessionV1, bool)>>,
}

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

/// No code panics while it holds a lock, so a poisoned lock still guards a
/// whole map.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SessionGrants {
    /// Grants for `dataset` that refuse every approval.
    pub(crate) fn new(dataset: DatasetId) -> Self {
        Self {
            dataset,
            sessions: Mutex::new(BTreeMap::new()),
        }
    }

    /// Binds `session`. Refuses a session ID bound before, even a revoked one.
    pub(crate) fn bind(&self, session: HostSessionV1) -> bool {
        let mut sessions = locked(&self.sessions);
        if sessions.contains_key(&session.session) {
            return false;
        }
        sessions.insert(session.session, (session, false));
        true
    }

    /// Revokes `session`.
    pub(crate) fn revoke(&self, session: SessionId) {
        if let Some((_, revoked)) = locked(&self.sessions).get_mut(&session) {
            *revoked = true;
        }
    }
}

impl HostGrants for SessionGrants {
    fn revoke_sessions(&self, _: DatasetId, _: InstanceId) {
        for (_, revoked) in locked(&self.sessions).values_mut() {
            *revoked = true;
        }
    }
    /// Ignores the capability; #45 adds capabilities and expiry.
    fn authenticate(
        &self,
        ctx: &RequestContext,
        dataset: DatasetId,
        _: Option<&str>,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        match locked(&self.sessions).get(&ctx.session) {
            Some((bound, false))
                if bound.authenticated_client == ctx.authenticated_client
                    && bound.grant_id == ctx.grant_id
                    && dataset == self.dataset =>
            {
                Ok(())
            }
            _ => unauthorized(),
        }
    }
    fn authorize_command(&self, _: &RequestContext, _: &CommandBodyV1) -> Result<(), EngineError> {
        Ok(())
    }
    fn authorize_effects(&self, _: &RequestContext, _: &PreviewV1) -> Result<(), EngineError> {
        Ok(())
    }
    fn publish_challenge(&self, _: &ApprovalChallenge) -> Result<(), EngineError> {
        Ok(())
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
        Ok(())
    }
    fn authorize_query(&self, _: &RequestContext, _: &QueryV1) -> Result<(), EngineError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    /// The synthetic ID that ends in `n`.
    macro_rules! id {
        ($n:literal) => {
            from_value(json!(format!("00000000-0000-0000-0000-{:012}", $n))).unwrap()
        };
    }

    #[test]
    fn cur_034_production_refuses_approval() {
        let grants = SessionGrants::new(id!(1));
        let host = HostSessionV1 {
            authenticated_client: id!(2),
            session: id!(3),
            grant_id: id!(4),
        };
        assert!(grants.bind(host.clone()));
        let ctx = RequestContext {
            authenticated_client: host.authenticated_client,
            session: host.session,
            grant_id: host.grant_id,
            instance_id: id!(5),
        };
        let challenge = ApprovalChallenge {
            dataset_id: id!(1),
            instance_id: ctx.instance_id,
            client: ctx.authenticated_client,
            session: ctx.session,
            grant_id: ctx.grant_id,
            command_id: id!(6),
            nonce: Default::default(),
            issued_at: OffsetDateTime::UNIX_EPOCH,
            preview: from_value(json!({
                "approval_scope": {"accounts": [], "operation": "Interpretation"},
                "closure_digest": "00".repeat(32), "conflicts": [], "conflicts_count": "0",
                "digest": "00".repeat(32), "effects": {"accounts": [], "amounts": [],
                "invalidations": [], "records": []}, "expected_head": "0",
                "party_changes": [], "party_changes_count": "0", "skipped": [],
                "skipped_count": "0", "warnings": [],
            }))
            .unwrap(),
        };
        let auth: AuthorizationEnvelope = from_value(json!({
            "session": host.session, "capability": "", "approval": challenge.nonce.to_string(),
        }))
        .unwrap();
        grants.publish_challenge(&challenge).unwrap();
        grants
            .authenticate(&ctx, id!(1), None, OffsetDateTime::UNIX_EPOCH)
            .unwrap();
        let refused = grants
            .verify_approval(&ctx, &auth, &challenge, OffsetDateTime::UNIX_EPOCH)
            .unwrap_err();
        assert_eq!(refused.class, ErrorClass::Unauthorized);
    }
}
