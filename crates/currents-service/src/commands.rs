//! Trusted in-process planning/host seams. None is a client transport or SQL API.
use currents_domain::audit_trail::AuditTrail;
use currents_planning::calendar::CalendarEngine;
use currents_protocol::{
    ApprovalScopeV1, AuthorizationEnvelope, CommandBodyV1, PreviewV1, QueryResponseV1, QueryV1,
    RequestContext,
};
use currents_types::{
    accounting::{AccountingBatchV1, FrozenNativeOperationV1},
    errors::{EngineError, ErrorClass},
    ids::{
        AccountId, ClientId, CommandId, DatasetId, DecisionId, GrantId, InstanceId, LegId,
        ManifestId, SessionId,
    },
    planning::ForecastRequestV1,
    policy::PolicyReferenceV1,
    results::{DecisionPlan, DomainCommitV1, EffectsV1},
    state::DomainState,
    time::OffsetDateTime,
};
use std::collections::BTreeSet;

#[derive(Clone, serde::Serialize)]
pub struct CommandPlan {
    pub decision_plan: DecisionPlan,
    pub frozen_batch: AccountingBatchV1,
    pub effects: EffectsV1,
    pub warnings: Vec<ErrorClass>,
    pub approval_scope: ApprovalScopeV1,
    /// The leg lists the preview shows (C03 `PreviewV1`). The history
    /// stores none of them.
    pub skipped: Vec<LegId>,
    pub party_changes: Vec<LegId>,
    pub conflicts: Vec<LegId>,
    /// The legs a rule adoption returns to the owner, which the service
    /// reports in the owner's `rule_runs`. The history stores none of them.
    pub proposals: Vec<LegId>,
    pub decision_id: DecisionId,
    pub manifest_id: ManifestId,
    pub policy: Option<PolicyReferenceV1>,
}
impl CommandPlan {
    pub(crate) fn validate_scope(&self) -> Result<(), EngineError> {
        let covered = |account: &AccountId| {
            self.effects.accounts.contains(account)
                && self.approval_scope.accounts.contains(account)
        };
        if self
            .effects
            .accounts
            .iter()
            .any(|account| !covered(account))
            || self
                .frozen_batch
                .operations
                .iter()
                .any(|operation| match operation {
                    FrozenNativeOperationV1::Account(account) => !covered(&account.account_id),
                    FrozenNativeOperationV1::Entry(entry) => entry
                        .postings
                        .iter()
                        .any(|posting| !covered(&posting.original.account_id)),
                    FrozenNativeOperationV1::Policy(_)
                    | FrozenNativeOperationV1::Calendar(_)
                    | FrozenNativeOperationV1::Unit(_) => false,
                })
        {
            // The planner's plan must disclose every account it touches.
            return Err(crate::admission::error(ErrorClass::IntegrityFailure));
        }
        Ok(())
    }
}
/// Pure typed planning against the service's verified state, which is exact at
/// the service's current prefix, and the audit trail of that state.
/// Subsystem owners implement financial semantics; unsupported operations
/// must return UnsupportedVersion.
pub trait CommandPlanner: Send + Sync {
    /// `import` is the trusted capture a `PublishImport` command publishes.
    /// `calendar` is the calendar a `SetCommitment`'s snapshot names, or the
    /// one of the commitment a `SetOccurrenceMatch` names, which the service
    /// restores from the bytes its history retains.
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&crate::ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError>;
    /// Apply the authorized query's scope before constructing any result/count:
    /// under `ReadScope::Accounts`, answer as if the household held only those
    /// accounts. `state` is the state at the query's basis, which may be a
    /// commit before the head that `trail` describes.
    fn query(
        &self,
        query: &QueryV1,
        scope: &ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<QueryResponseV1, EngineError>;
    /// Answer a `RunForecast` of `request`, or the current run a
    /// `CompareForecast` compares, from `state`, the state at its basis.
    /// `calendars` holds the calendar of the last revision of each series
    /// generation in each named commitment's history up to its named version,
    /// which the service restores from the bytes its history retains.
    /// A planner without forecasts refuses them.
    fn forecast(
        &self,
        _request: &ForecastRequestV1,
        _state: &DomainState,
        _trail: &AuditTrail,
        _calendars: &[CalendarEngine],
    ) -> Result<QueryResponseV1, EngineError> {
        Err(EngineError::version())
    }
}
/// The accounts a session's queries read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadScope {
    Every,
    /// Only these accounts: every other account reads as outside the
    /// household.
    Accounts(BTreeSet<AccountId>),
}
#[derive(Clone)]
pub struct ApprovalChallenge {
    pub dataset_id: DatasetId,
    pub instance_id: InstanceId,
    pub client: ClientId,
    pub session: SessionId,
    pub grant_id: GrantId,
    pub command_id: CommandId,
    pub nonce: uuid::Uuid,
    pub issued_at: OffsetDateTime,
    pub preview: PreviewV1,
}
impl ApprovalChallenge {
    /// Whether `now` falls within the 300 seconds from the challenge's issue,
    /// the only time it can admit its command.
    pub fn current(&self, now: OffsetDateTime) -> bool {
        let elapsed = now
            .unix_timestamp_nanos()
            .checked_sub(self.issued_at.unix_timestamp_nanos());
        elapsed.is_some_and(|n| (0..300_000_000_000).contains(&n))
    }
}
/// Host-only scope evidence. Never return its unfiltered contents to a client.
pub enum ResultAccess<'a> {
    Committed(&'a DomainCommitV1),
    Admitted {
        actor: ClientId,
        grant_id: GrantId,
        preview: &'a PreviewV1,
    },
    Missing,
}
/// The trusted host owns authenticated session/capability/approval proof. The
/// service owns lookup ordering, fresh-clock sampling, binding and one-use state.
/// No implementation supplied here may claim signed-host production authority.
pub trait HostGrants: Send + Sync {
    /// Invalidate every session/capability for this owner before draining close.
    /// This is an in-memory operation, not credential or security configuration.
    fn revoke_sessions(&self, dataset: DatasetId, instance: InstanceId);
    /// Invalidate every session bound with the owner's agent grant, after a
    /// commit that changes the grant. Other sessions stay bound.
    fn revoke_agent_sessions(&self);
    fn authenticate(
        &self,
        ctx: &RequestContext,
        dataset: DatasetId,
        capability: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<(), EngineError>;
    fn authorize_command(
        &self,
        ctx: &RequestContext,
        body: &CommandBodyV1,
    ) -> Result<(), EngineError>;
    fn authorize_effects(
        &self,
        ctx: &RequestContext,
        preview: &PreviewV1,
    ) -> Result<(), EngineError>;
    /// Make this challenge available only to the authenticated approval helper.
    fn publish_challenge(&self, challenge: &ApprovalChallenge) -> Result<(), EngineError>;
    /// Read-only verification, safe to repeat at execution. The service, not
    /// this verifier, consumes the challenge exactly once during admission.
    fn verify_approval(
        &self,
        ctx: &RequestContext,
        auth: &AuthorizationEnvelope,
        challenge: &ApprovalChallenge,
        now: OffsetDateTime,
    ) -> Result<(), EngineError>;
    /// Require the original authorized scope or fresh owner authority, including
    /// all effect/record/account fields. Check before exposing digest conflicts.
    /// Missing/recovery status also requires an authorized lookup scope.
    fn authorize_result(
        &self,
        ctx: &RequestContext,
        access: ResultAccess<'_>,
    ) -> Result<(), EngineError>;
    fn authorize_query(&self, ctx: &RequestContext, query: &QueryV1) -> Result<(), EngineError>;
    /// The accounts the session's queries read. The service asks after
    /// `authorize_query` admits the query.
    fn read_scope(&self, ctx: &RequestContext) -> Result<ReadScope, EngineError>;
    /// Admit a `Directory` request on this session.
    fn authorize_directory(&self, ctx: &RequestContext) -> Result<(), EngineError>;
    /// Admit staging an evidence chunk on this session.
    fn authorize_staging(&self, ctx: &RequestContext) -> Result<(), EngineError>;
}
