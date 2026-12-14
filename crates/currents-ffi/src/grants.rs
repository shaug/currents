//! The authority the owner host grants the service's requests: each bound
//! session holds a capability that lists what it may send and expires
//! `CAPABILITY_LIFETIME` after its bind, and a command passes approval only
//! when a session that may approve approved the challenge the service
//! published for it. The `AuthorizationEnvelope`'s `capability` and
//! `approval` texts grant nothing.
use currents_protocol::{
    AuthorizationEnvelope, CommandBodyV1, PreviewV1, QueryV1, RequestContext, TrustedClock,
};
use currents_service::{
    AccountsV1, ApprovalChallenge, ApprovalLookupV1, ApprovalV1, ClientId, CommandId, DatasetId,
    EngineError, ErrorClass, GrantId, HostGrants, HostScopeV1, HostSessionV1, InstanceId,
    OffsetDateTime, PendingApprovalV1, ReadScope, ResultAccess, SafeNextAction, SessionId,
    SessionScopeV1,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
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
    /// Whether the bind gave the session the owner's agent grant.
    agent: bool,
    expiry: OffsetDateTime,
    revoked: bool,
}

impl Capability {
    /// Whether this capability, unrevoked, admits `ctx` on `dataset` at `now`.
    fn holds(&self, ctx: &RequestContext, dataset: DatasetId, now: OffsetDateTime) -> bool {
        !self.revoked
            && self.client == ctx.authenticated_client
            && self.grant == ctx.grant_id
            && self.dataset == dataset
            && self.instance == ctx.instance_id
            && now < self.expiry
    }
}

/// A challenge the service published, and whether a session that may
/// approve approved it.
struct Published {
    challenge: ApprovalChallenge,
    approved: bool,
}

/// The sessions the host bound on one service.
pub(crate) struct SessionGrants {
    dataset: DatasetId,
    /// The service's clock, which sets each capability's expiry.
    clock: Arc<dyn TrustedClock + Send + Sync>,
    /// Each bound session's capability.
    sessions: Mutex<BTreeMap<SessionId, Capability>>,
    /// The last challenge published for each session and command.
    challenges: Mutex<BTreeMap<(SessionId, CommandId), Published>>,
    /// How many commits changed the agent grant. It changes only under the
    /// sessions lock, where a bind checks that it did not change while the
    /// bind read the grant.
    grant_changes: AtomicU64,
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

/// The armed faults of grants with the synthetic approver.
#[cfg(feature = "synthetic-test-fixtures")]
#[derive(Default)]
struct Synthetic {
    faults: [std::sync::atomic::AtomicBool; 4],
}

/// The refusal of a request no bound session authorizes.
fn unauthorized<T>() -> Result<T, EngineError> {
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
    /// Grants for `dataset`, on the service's `clock`, that admit only
    /// approvals a session that may approve recorded.
    pub(crate) fn new(dataset: DatasetId, clock: Arc<dyn TrustedClock + Send + Sync>) -> Self {
        Self {
            dataset,
            clock,
            sessions: Mutex::new(BTreeMap::new()),
            challenges: Mutex::new(BTreeMap::new()),
            grant_changes: AtomicU64::new(0),
            #[cfg(feature = "synthetic-test-fixtures")]
            synthetic: None,
        }
    }

    /// Grants that also accept the approval text `synthetic` for a challenge
    /// the service published to the same session, and that honor armed
    /// faults.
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
    /// `CAPABILITY_LIFETIME` after the clock's time now. A session bound with
    /// `Agent` holds the scope `agent` reads from the owner's current grant,
    /// read again when a grant change raced the read. Refuses a session ID
    /// bound before, even a revoked one, a failed read and an expiry past the
    /// clock's range.
    pub(crate) fn bind(
        &self,
        session: HostSessionV1,
        instance: InstanceId,
        agent: impl Fn() -> Option<SessionScopeV1>,
    ) -> bool {
        let now = self.clock.now();
        let lifetime = CAPABILITY_LIFETIME.try_into().ok();
        let Some(expiry) = lifetime.and_then(|lifetime| now.checked_add(lifetime)) else {
            return false;
        };
        loop {
            let seen = self.grant_changes.load(Ordering::SeqCst);
            let (scope, agent) = match &session.scope {
                HostScopeV1::Stated(scope) => (scope.clone(), false),
                HostScopeV1::Agent => match agent() {
                    Some(scope) => (scope, true),
                    None => return false,
                },
            };
            let mut sessions = locked(&self.sessions);
            if agent && self.grant_changes.load(Ordering::SeqCst) != seen {
                continue;
            }
            if sessions.contains_key(&session.session) {
                return false;
            }
            let capability = Capability {
                client: session.authenticated_client,
                dataset: self.dataset,
                instance,
                session: session.session,
                grant: session.grant_id,
                scope,
                agent,
                expiry,
                revoked: false,
            };
            sessions.insert(capability.session, capability);
            return true;
        }
    }

    /// Revokes `session`.
    pub(crate) fn revoke(&self, session: SessionId) {
        if let Some(capability) = locked(&self.sessions).get_mut(&session) {
            capability.revoked = true;
        }
    }

    /// The clock's time now.
    pub(crate) fn now(&self) -> OffsetDateTime {
        self.clock.now()
    }

    /// The challenge `lookup` names, when `helper`'s session may approve at
    /// `now` and the challenge is current and not yet approved.
    pub(crate) fn pending(
        &self,
        helper: &RequestContext,
        lookup: &ApprovalLookupV1,
        now: OffsetDateTime,
    ) -> Option<PendingApprovalV1> {
        self.approver(helper, now).ok()?;
        let challenges = locked(&self.challenges);
        let published = challenges.get(&(lookup.session, lookup.command_id))?;
        let challenge = &published.challenge;
        (!published.approved && challenge.current(now)).then(|| PendingApprovalV1 {
            dataset_id: challenge.dataset_id,
            instance_id: challenge.instance_id,
            session: challenge.session,
            command_id: challenge.command_id,
            nonce: challenge.nonce,
            issued_at: challenge.issued_at,
            preview: challenge.preview.clone(),
        })
    }

    /// Records `helper`'s approval of the challenge `approval` names, when
    /// `helper`'s session may approve at `now`, and the challenge is current,
    /// not yet approved, and has the approval's nonce and preview digest.
    /// The approval outlives `helper`'s session.
    pub(crate) fn approve(
        &self,
        helper: &RequestContext,
        approval: &ApprovalV1,
        now: OffsetDateTime,
    ) -> bool {
        if self.approver(helper, now).is_err() {
            return false;
        }
        let mut challenges = locked(&self.challenges);
        match challenges.get_mut(&(approval.session, approval.command_id)) {
            Some(published)
                if !published.approved
                    && published.challenge.current(now)
                    && published.challenge.nonce == approval.nonce
                    && published.challenge.preview.digest == approval.digest =>
            {
                published.approved = true;
                true
            }
            _ => false,
        }
    }

    /// Admits `helper` when its capability holds at `now` and its scope
    /// may approve.
    fn approver(&self, helper: &RequestContext, now: OffsetDateTime) -> Result<(), EngineError> {
        self.admits(helper, |capability| {
            capability.holds(helper, self.dataset, now) && capability.scope.approves
        })
    }

    /// Whether `auth` carries the synthetic approver's text, which only
    /// grants with the synthetic approver accept.
    fn synthetic_approval(&self, auth: &AuthorizationEnvelope) -> bool {
        #[cfg(feature = "synthetic-test-fixtures")]
        if self.synthetic.is_some() {
            return auth.approval.as_deref() == Some("synthetic");
        }
        let _ = auth;
        false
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
    /// Revokes every session and drops every challenge and approval.
    fn revoke_sessions(&self, _: DatasetId, _: InstanceId) {
        for capability in locked(&self.sessions).values_mut() {
            capability.revoked = true;
        }
        locked(&self.challenges).clear();
    }
    /// Revokes every session bound with the agent grant.
    fn revoke_agent_sessions(&self) {
        let mut sessions = locked(&self.sessions);
        self.grant_changes.fetch_add(1, Ordering::SeqCst);
        for capability in sessions.values_mut().filter(|capability| capability.agent) {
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
        self.admits(ctx, |capability| capability.holds(ctx, dataset, now))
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
    /// Keeps `challenge` for its session and command in place of an
    /// earlier one and its approval, and drops every challenge 300 seconds
    /// old or older.
    fn publish_challenge(&self, challenge: &ApprovalChallenge) -> Result<(), EngineError> {
        let mut challenges = locked(&self.challenges);
        challenges.retain(|_, published| published.challenge.current(challenge.issued_at));
        challenges.insert(
            (challenge.session, challenge.command_id),
            Published {
                challenge: challenge.clone(),
                approved: false,
            },
        );
        Ok(())
    }
    /// Admits only the challenge published for `ctx`'s session and the
    /// command, with `ctx`'s instance, once a session that may approve
    /// approved it. The synthetic approver also admits it for the approval
    /// text `synthetic`.
    fn verify_approval(
        &self,
        ctx: &RequestContext,
        auth: &AuthorizationEnvelope,
        challenge: &ApprovalChallenge,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        let challenges = locked(&self.challenges);
        match challenges.get(&(ctx.session, challenge.command_id)) {
            Some(published)
                if published.challenge.nonce == challenge.nonce
                    && challenge.session == ctx.session
                    && published.challenge.instance_id == ctx.instance_id
                    && challenge.instance_id == ctx.instance_id
                    && (published.approved || self.synthetic_approval(auth)) =>
            {
                Ok(())
            }
            _ => unauthorized(),
        }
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
    /// The accounts the session's capability names, or none when it does
    /// not read.
    fn read_scope(&self, ctx: &RequestContext) -> Result<ReadScope, EngineError> {
        match locked(&self.sessions).get(&ctx.session) {
            Some(capability) if !capability.revoked => Ok(match &capability.scope.accounts {
                _ if !capability.scope.reads => ReadScope::Accounts(Default::default()),
                AccountsV1::Every => ReadScope::Every,
                AccountsV1::Only(accounts) => {
                    ReadScope::Accounts(accounts.iter().copied().collect())
                }
            }),
            _ => unauthorized(),
        }
    }
    fn authorize_directory(&self, ctx: &RequestContext) -> Result<(), EngineError> {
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
    use crate::refusal::refuses;
    use serde_json::{from_value, json};

    /// The synthetic ID that ends in `n`.
    fn uuid(n: u64) -> String {
        format!("00000000-0000-0000-0000-{n:012}")
    }
    macro_rules! id {
        ($n:expr) => {
            from_value(json!(uuid($n))).unwrap()
        };
    }

    /// Grants without the synthetic approver, with client 2's session 3
    /// bound with `scope`, and that session's context.
    fn grants(scope: serde_json::Value) -> (SessionGrants, RequestContext) {
        let grants = SessionGrants::new(id!(1), Arc::new(currents_service::SystemClock));
        let ctx = bind(&grants, 2, 3, scope);
        (grants, ctx)
    }

    /// Binds client `client`'s session `session` with `scope` on `grants`,
    /// and answers its context.
    fn bind(
        grants: &SessionGrants,
        client: u64,
        session: u64,
        scope: serde_json::Value,
    ) -> RequestContext {
        let host: HostSessionV1 = from_value(json!({
            "authenticated_client": uuid(client), "session": uuid(session), "grant_id": uuid(4),
            "scope": scope,
        }))
        .unwrap();
        let ctx = RequestContext {
            authenticated_client: host.authenticated_client,
            session: host.session,
            grant_id: host.grant_id,
            instance_id: id!(5),
        };
        assert!(grants.bind(host, ctx.instance_id, || None));
        ctx
    }

    /// The challenge for `ctx`'s command 6, issued now.
    fn challenge(ctx: &RequestContext) -> ApprovalChallenge {
        ApprovalChallenge {
            dataset_id: id!(1),
            instance_id: ctx.instance_id,
            client: ctx.authenticated_client,
            session: ctx.session,
            grant_id: ctx.grant_id,
            command_id: id!(6),
            nonce: Default::default(),
            issued_at: OffsetDateTime::now_utc(),
            preview: from_value(json!({
                "approval_scope": {"accounts": [], "operation": "Interpretation"},
                "closure_digest": "00".repeat(32), "conflicts": [], "conflicts_count": "0",
                "digest": "00".repeat(32), "effects": {"accounts": [], "amounts": [],
                "invalidations": [], "records": []}, "expected_head": "0",
                "party_changes": [], "party_changes_count": "0", "skipped": [],
                "skipped_count": "0", "warnings": [],
            }))
            .unwrap(),
        }
    }

    /// An authorization on `ctx`'s session with approval text `approval`.
    fn auth(ctx: &RequestContext, approval: &str) -> AuthorizationEnvelope {
        from_value(json!({"session": ctx.session, "capability": "", "approval": approval})).unwrap()
    }

    #[test]
    fn cur_034_production_refuses_approval() {
        let (grants, ctx) = grants(
            json!({"reads": true, "accounts": "Every", "operations": "Every", "approves": false}),
        );
        let challenge = challenge(&ctx);
        grants.publish_challenge(&challenge).unwrap();
        grants
            .authenticate(&ctx, id!(1), None, OffsetDateTime::now_utc())
            .unwrap();
        let auth = auth(&ctx, &challenge.nonce.to_string());
        let verified = grants.verify_approval(&ctx, &auth, &challenge, OffsetDateTime::UNIX_EPOCH);
        refuses(verified, ErrorClass::Unauthorized);
    }

    #[test]
    fn cur_036_production_needs_helper() {
        let (grants, ctx) = grants(
            json!({"reads": true, "accounts": "Every", "operations": "Every", "approves": false}),
        );
        let helper = bind(
            &grants,
            7,
            8,
            json!({
                "reads": false, "accounts": "Every", "operations": {"Only": []}, "approves": true,
            }),
        );
        let challenge = challenge(&ctx);
        grants.publish_challenge(&challenge).unwrap();
        let now = OffsetDateTime::now_utc();
        let synthetic = auth(&ctx, "synthetic");
        refuses(
            grants.verify_approval(&ctx, &synthetic, &challenge, now),
            ErrorClass::Unauthorized,
        );

        let approval = ApprovalV1 {
            session: ctx.session,
            command_id: challenge.command_id,
            nonce: challenge.nonce,
            digest: challenge.preview.digest,
        };
        assert!(grants.approve(&helper, &approval, now));
        grants
            .verify_approval(&ctx, &synthetic, &challenge, now)
            .unwrap();
    }
}
