//! The authority the owner host grants the service's requests: each bound
//! session holds a capability that lists what it may send and expires
//! `CAPABILITY_LIFETIME` after its bind, and no approval passes. The
//! `AuthorizationEnvelope.capability` text grants nothing.
use currents_protocol::{
    AuthorizationEnvelope, CommandBodyV1, PreviewV1, QueryV1, RequestContext, TrustedClock,
};
use currents_service::{
    ApprovalChallenge, ClientId, DatasetId, EngineError, ErrorClass, GrantId, HostGrants,
    HostSessionV1, InstanceId, OffsetDateTime, ResultAccess, SafeNextAction, SessionId,
    SessionScopeV1,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// How long a capability lasts after its bind. A client whose capability
/// expired reconnects and gets a new session.
pub(crate) const CAPABILITY_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// What one bound session may send, and until when.
struct Capability {
    client: ClientId,
    dataset: DatasetId,
    instance: InstanceId,
    session: SessionId,
    grant: GrantId,
    scope: SessionScopeV1,
    expiry: OffsetDateTime,
    revoked: bool,
}

/// The sessions the host bound on one service.
pub(crate) struct SessionGrants {
    dataset: DatasetId,
    /// The service's clock, which sets each capability's expiry.
    clock: Arc<dyn TrustedClock + Send + Sync>,
    /// Each bound session's capability.
    sessions: Mutex<BTreeMap<SessionId, Capability>>,
    #[cfg(feature = "synthetic-test-fixtures")]
    synthetic: Option<Synthetic>,
}

/// A fault a test arms for one service's next matching call. Each failing
/// call answers `ResultUnknown` and frees the buffer it held.
#[cfg(feature = "synthetic-test-fixtures")]
#[derive(Clone, Copy)]
pub enum Fault {
    /// Storing the next response fails after the service answered.
    Allocation,
    /// The next copy fails.
    Copy,
    /// The next release fails.
    Release,
    /// The next `authenticate` panics.
    Authenticate,
}

/// The synthetic approver's published challenges and the armed faults.
#[cfg(feature = "synthetic-test-fixtures")]
#[derive(Default)]
struct Synthetic {
    /// The last challenge published for each command.
    challenges: Mutex<Vec<ApprovalChallenge>>,
    faults: [std::sync::atomic::AtomicBool; 4],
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
    /// Grants for `dataset`, on the service's `clock`, that refuse every
    /// approval.
    pub(crate) fn new(dataset: DatasetId, clock: Arc<dyn TrustedClock + Send + Sync>) -> Self {
        Self {
            dataset,
            clock,
            sessions: Mutex::new(BTreeMap::new()),
            #[cfg(feature = "synthetic-test-fixtures")]
            synthetic: None,
        }
    }

    /// Grants that accept an approval of a challenge the service published
    /// to the same session, whatever the approval's text, and that honor
    /// armed faults.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub(crate) fn with_synthetic_approver(
        dataset: DatasetId,
        clock: Arc<dyn TrustedClock + Send + Sync>,
    ) -> Self {
        Self {
            synthetic: Some(Synthetic::default()),
            ..Self::new(dataset, clock)
        }
    }

    /// Binds `session` on `instance` with a capability that expires
    /// `CAPABILITY_LIFETIME` after the clock's time now. Refuses a session
    /// ID bound before, even a revoked one, and an expiry past the clock's
    /// range.
    pub(crate) fn bind(&self, session: HostSessionV1, instance: InstanceId) -> bool {
        let now = self.clock.now();
        let lifetime = CAPABILITY_LIFETIME.try_into().ok();
        let Some(expiry) = lifetime.and_then(|lifetime| now.checked_add(lifetime)) else {
            return false;
        };
        let mut sessions = locked(&self.sessions);
        if sessions.contains_key(&session.session) {
            return false;
        }
        let capability = Capability {
            client: session.authenticated_client,
            dataset: self.dataset,
            instance,
            session: session.session,
            grant: session.grant_id,
            scope: session.scope,
            expiry,
            revoked: false,
        };
        sessions.insert(capability.session, capability);
        true
    }

    /// Revokes `session`.
    pub(crate) fn revoke(&self, session: SessionId) {
        if let Some(capability) = locked(&self.sessions).get_mut(&session) {
            capability.revoked = true;
        }
    }

    /// Admits `ctx` when its session holds an unrevoked capability that
    /// `admits` accepts.
    fn admits(
        &self,
        ctx: &RequestContext,
        admits: impl FnOnce(&Capability) -> bool,
    ) -> Result<(), EngineError> {
        match locked(&self.sessions).get(&ctx.session) {
            Some(capability) if !capability.revoked && admits(capability) => Ok(()),
            _ => unauthorized(),
        }
    }

    /// Arms `fault`. Answers false for grants without the synthetic approver.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub(crate) fn arm(&self, fault: Fault) -> bool {
        self.synthetic.as_ref().is_some_and(|synthetic| {
            synthetic.faults[fault as usize].store(true, std::sync::atomic::Ordering::SeqCst);
            true
        })
    }

    /// Whether `fault` was armed, which disarms it.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub(crate) fn tripped(&self, fault: Fault) -> bool {
        self.synthetic.as_ref().is_some_and(|synthetic| {
            synthetic.faults[fault as usize].swap(false, std::sync::atomic::Ordering::SeqCst)
        })
    }
}

impl HostGrants for SessionGrants {
    fn revoke_sessions(&self, _: DatasetId, _: InstanceId) {
        for capability in locked(&self.sessions).values_mut() {
            capability.revoked = true;
        }
    }
    /// Reads the capability bound to the session, never the request's
    /// capability text, and admits it until `now` reaches its expiry.
    fn authenticate(
        &self,
        ctx: &RequestContext,
        dataset: DatasetId,
        _: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<(), EngineError> {
        #[cfg(feature = "synthetic-test-fixtures")]
        if self.tripped(Fault::Authenticate) {
            panic!("synthetic panic in authenticate");
        }
        self.admits(ctx, |capability| {
            capability.client == ctx.authenticated_client
                && capability.grant == ctx.grant_id
                && capability.dataset == dataset
                && capability.instance == ctx.instance_id
                && now < capability.expiry
        })
    }
    fn authorize_command(
        &self,
        ctx: &RequestContext,
        body: &CommandBodyV1,
    ) -> Result<(), EngineError> {
        self.admits(ctx, |capability| {
            capability.scope.operations.lists(body.operation.kind())
        })
    }
    fn authorize_effects(&self, _: &RequestContext, _: &PreviewV1) -> Result<(), EngineError> {
        Ok(())
    }
    fn publish_challenge(&self, challenge: &ApprovalChallenge) -> Result<(), EngineError> {
        #[cfg(feature = "synthetic-test-fixtures")]
        if let Some(synthetic) = &self.synthetic {
            let mut challenges = locked(&synthetic.challenges);
            challenges.retain(|published| published.command_id != challenge.command_id);
            challenges.push(challenge.clone());
        }
        let _ = challenge;
        Ok(())
    }
    fn verify_approval(
        &self,
        ctx: &RequestContext,
        _: &AuthorizationEnvelope,
        challenge: &ApprovalChallenge,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        #[cfg(feature = "synthetic-test-fixtures")]
        if let Some(synthetic) = &self.synthetic
            && locked(&synthetic.challenges).iter().any(|published| {
                published.command_id == challenge.command_id
                    && published.session == ctx.session
                    && published.nonce == challenge.nonce
            })
        {
            return Ok(());
        }
        let _ = (ctx, challenge);
        unauthorized()
    }
    /// A result goes only to the client that submitted the command, and a
    /// command the service holds no record of only to a session that may
    /// send commands.
    fn authorize_result(
        &self,
        ctx: &RequestContext,
        access: ResultAccess<'_>,
    ) -> Result<(), EngineError> {
        self.admits(ctx, |capability| match access {
            ResultAccess::Committed(commit) => {
                (commit.decisions.iter()).any(|decision| decision.actor == capability.client)
            }
            ResultAccess::Admitted { actor, .. } => actor == capability.client,
            ResultAccess::Missing => capability.scope.operations.lists_any(),
        })
    }
    fn authorize_query(&self, ctx: &RequestContext, _: &QueryV1) -> Result<(), EngineError> {
        self.admits(ctx, |capability| capability.scope.reads)
    }
    fn authorize_staging(&self, ctx: &RequestContext) -> Result<(), EngineError> {
        self.admits(ctx, |capability| {
            capability.scope.operations.lists("PublishImport")
        })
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
        let grants = SessionGrants::new(id!(1), Arc::new(currents_service::SystemClock));
        let host: HostSessionV1 = from_value(json!({
            "authenticated_client": "00000000-0000-0000-0000-000000000002",
            "session": "00000000-0000-0000-0000-000000000003",
            "grant_id": "00000000-0000-0000-0000-000000000004",
            "scope": {"reads": true, "operations": "Every"},
        }))
        .unwrap();
        let ctx = RequestContext {
            authenticated_client: host.authenticated_client,
            session: host.session,
            grant_id: host.grant_id,
            instance_id: id!(5),
        };
        assert!(grants.bind(host, ctx.instance_id));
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
            "session": ctx.session, "capability": "", "approval": challenge.nonce.to_string(),
        }))
        .unwrap();
        grants.publish_challenge(&challenge).unwrap();
        grants
            .authenticate(&ctx, id!(1), None, OffsetDateTime::now_utc())
            .unwrap();
        let refused = grants
            .verify_approval(&ctx, &auth, &challenge, OffsetDateTime::UNIX_EPOCH)
            .unwrap_err();
        assert_eq!(refused.class, ErrorClass::Unauthorized);
    }
}
