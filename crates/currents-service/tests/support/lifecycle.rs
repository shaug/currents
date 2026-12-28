use super::service_api::*;
use currents_accounting::{AccountingAdapter, ClosureControl, test_fixtures};
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_planning::calendar::CalendarEngine;
use currents_protocol::{
    ApprovalScopeV1, AuthorizationEnvelope, CommandBodyV1, OperationV1, PreviewV1, ProtocolVersion,
    QueryOutputV1, QueryResponseV1, QueryV1, RequestContext, ReviewQueryV1, TrustedClock,
};
use currents_storage::{EncryptedStore, StagedBatchHandle};
use currents_types::{
    accounting::AccountingPrefixV1,
    errors::{EngineError, ErrorClass, Health, SafeNextAction},
    ids::{
        AccountId, ClientId, CommandId, CommitSeq, DatasetId, DecisionId, Digest, GrantId, Id,
        InstanceId, RecordId, ReviewId, SessionId,
    },
    ledger::DecisionKind,
    policy::{DatasetDefinitionV1, DatasetPolicyV1, PolicyReferenceV1, SetDatasetPolicyV1},
    queries::{ReviewFilterV1, ReviewItemV1, ReviewResponseV1},
    records::{
        AuthoritativeRecordV1, DecisionEnvelopeV1, ReviewDisposition, ReviewRecordV1, RevisionV1,
    },
    results::{
        AccountingIntent, CommandResultV1, CommandState, DecisionPlan, EffectsV1,
        MetadataDeclarationV1, NoEffectV1,
    },
    state::DomainState,
    time::{DateBasis, DateScope, OffsetDateTime, ReadBasis},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    },
};
use tokio::sync::Notify;
#[path = "../../../currents-storage/tests/support/closure.rs"]
#[allow(dead_code)]
mod closure;
pub fn id<T: Id>(n: u128) -> T {
    T::new(uuid::Uuid::from_u128(n)).unwrap()
}
fn unauthorized() -> EngineError {
    EngineError {
        class: ErrorClass::Unauthorized,
        affected_scope: vec![],
        field: None,
        next_action: SafeNextAction::Authenticate,
        detail: None,
    }
}
pub struct Clock(AtomicI64);
impl Clock {
    pub fn advance(&self, n: i64) {
        self.0.fetch_add(n, Ordering::SeqCst);
    }
}
impl TrustedClock for Clock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(self.0.load(Ordering::SeqCst)).unwrap()
    }
}
pub struct Host {
    pub revoked: AtomicBool,
    /// Wakes waiters when the service revokes sessions.
    pub revocation: Notify,
    pub unrelated: AtomicBool,
    /// Queries may name any record, not only record 700.
    pub every_record: AtomicBool,
    /// Queries may name any account, not only none.
    pub every_account: AtomicBool,
    /// Every client that holds the grant reads its results, as two clients
    /// of one owner do. Otherwise only the client that submitted does.
    pub shared_grant: AtomicBool,
    /// The app's session, as the native journeys record it: it sends an
    /// empty capability, and the authorization helper approved each
    /// challenge, so the approval `helper` admits it.
    pub helper: AtomicBool,
    /// The accounts the fixture's session reads.
    pub read_scope: Mutex<ReadScope>,
    /// Runs once, the next time the service asks to show a missing result.
    pub on_missing: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    session: AtomicU64,
    /// The instance the fixture's contexts name.
    instance: Mutex<InstanceId>,
    challenges: Mutex<BTreeMap<CommandId, ApprovalChallenge>>,
    /// The command whose approval check panics on its second call, which
    /// its task makes, and the calls made for it so far.
    panicking: Mutex<Option<(CommandId, u32)>>,
}
impl Host {
    fn new() -> Self {
        Self {
            revoked: AtomicBool::new(false),
            revocation: Notify::new(),
            unrelated: AtomicBool::new(false),
            every_record: AtomicBool::new(false),
            every_account: AtomicBool::new(false),
            shared_grant: AtomicBool::new(false),
            helper: AtomicBool::new(false),
            read_scope: Mutex::new(ReadScope::Every),
            on_missing: Mutex::new(None),
            session: AtomicU64::new(1),
            instance: Mutex::new(id(999)),
            challenges: Mutex::new(BTreeMap::new()),
            panicking: Mutex::new(None),
        }
    }
    /// Makes the approval check panic when `command`'s task runs it, after
    /// admission ran it once.
    pub fn panic_at_execution(&self, command: CommandId) {
        *self.panicking.lock().unwrap() = Some((command, 0));
    }
    pub fn corrupt_approval_effects(&self, command: CommandId) {
        self.challenges
            .lock()
            .unwrap()
            .get_mut(&command)
            .unwrap()
            .preview
            .effects
            .records
            .push(id(701));
    }
    pub fn reconnect(&self) {
        self.revoked.store(false, Ordering::SeqCst);
        self.session.fetch_add(1, Ordering::SeqCst);
    }
    fn ctx(&self) -> RequestContext {
        RequestContext {
            authenticated_client: id(800),
            session: id::<SessionId>(u128::from(self.session.load(Ordering::SeqCst)) + 800),
            grant_id: id::<GrantId>(900),
            instance_id: *self.instance.lock().unwrap(),
        }
    }
}
impl HostGrants for Host {
    fn revoke_sessions(&self, _: DatasetId, _: InstanceId) {
        self.revoked.store(true, Ordering::SeqCst);
        self.revocation.notify_waiters();
    }
    fn revoke_agent_sessions(&self) {}
    fn authenticate(
        &self,
        ctx: &RequestContext,
        dataset: DatasetId,
        capability: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<(), EngineError> {
        if self.revoked.load(Ordering::SeqCst)
            || ctx.session != self.ctx().session
            || dataset != id::<DatasetId>(1000)
            || now.unix_timestamp() >= 1_800_003_600
            || capability.is_some_and(|v| {
                v != format!(
                    "synthetic-capability-{}",
                    self.session.load(Ordering::SeqCst)
                ) && !(v.is_empty() && self.helper.load(Ordering::SeqCst))
            })
        {
            return Err(unauthorized());
        }
        Ok(())
    }
    fn authorize_command(&self, _: &RequestContext, _: &CommandBodyV1) -> Result<(), EngineError> {
        if self.unrelated.load(Ordering::SeqCst) {
            Err(unauthorized())
        } else {
            Ok(())
        }
    }
    fn authorize_effects(&self, _: &RequestContext, _: &PreviewV1) -> Result<(), EngineError> {
        if self.unrelated.load(Ordering::SeqCst) {
            Err(unauthorized())
        } else {
            Ok(())
        }
    }
    fn publish_challenge(&self, c: &ApprovalChallenge) -> Result<(), EngineError> {
        self.challenges
            .lock()
            .unwrap()
            .insert(c.command_id, c.clone());
        Ok(())
    }
    fn verify_approval(
        &self,
        ctx: &RequestContext,
        auth: &AuthorizationEnvelope,
        c: &ApprovalChallenge,
        _: OffsetDateTime,
    ) -> Result<(), EngineError> {
        let calls = match &mut *self.panicking.lock().unwrap() {
            Some((command, calls)) if *command == c.command_id => {
                *calls += 1;
                *calls
            }
            _ => 0,
        };
        if calls == 2 {
            panic!("synthetic panic in the command's task");
        }
        let saved = self.challenges.lock().unwrap();
        let Some(s) = saved.get(&c.command_id) else {
            return Err(unauthorized());
        };
        let helper =
            self.helper.load(Ordering::SeqCst) && auth.approval.as_deref() == Some("helper");
        if (!helper && auth.approval.as_deref() != Some(c.nonce.to_string().as_str()))
            || c.session != ctx.session
            || s.nonce != c.nonce
            || s.preview != c.preview
        {
            return Err(unauthorized());
        }
        Ok(())
    }
    fn authorize_result(
        &self,
        ctx: &RequestContext,
        access: ResultAccess<'_>,
    ) -> Result<(), EngineError> {
        if matches!(access, ResultAccess::Missing) {
            let hook = self.on_missing.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        if self.unrelated.load(Ordering::SeqCst) {
            return Err(unauthorized());
        }
        let shared = self.shared_grant.load(Ordering::SeqCst);
        let holder = |actor: ClientId| shared || actor == ctx.authenticated_client;
        match access {
            ResultAccess::Committed(c)
                if !c
                    .decisions
                    .iter()
                    .any(|d| holder(d.actor) && d.grant_id == Some(ctx.grant_id)) =>
            {
                Err(unauthorized())
            }
            ResultAccess::Admitted {
                actor, grant_id, ..
            } if !holder(actor) || grant_id != ctx.grant_id => Err(unauthorized()),
            _ => Ok(()),
        }
    }
    /// The grant covers record 700 and no account, unless `every_record` or
    /// `every_account` widens it.
    fn authorize_query(&self, _: &RequestContext, query: &QueryV1) -> Result<(), EngineError> {
        let (records, accounts): (Vec<RecordId>, &[AccountId]) = match query {
            QueryV1::QueryPosition(position) => (
                position
                    .scope
                    .components
                    .iter()
                    .map(|&c| c.into())
                    .collect(),
                &position.scope.accounts,
            ),
            QueryV1::Explain(explain) => (vec![explain.component.into()], &[]),
            QueryV1::QueryReview(review) => (review.filter.targets.clone(), &[]),
            QueryV1::QueryHistory(history) => (vec![], &history.filter.accounts),
            QueryV1::QueryReport(report) => (vec![], &report.request.accounts),
            QueryV1::QuerySuggestions(query) => (vec![], std::slice::from_ref(&query.account)),
            QueryV1::RunForecast(_) => (vec![], &[]),
            QueryV1::CompareForecast(compare) => (vec![compare.run.into()], &[]),
            QueryV1::QueryClaim(read) => (vec![read.claim.into()], &[]),
            QueryV1::QueryValuation(q) | QueryV1::QueryAllocation(q) => (vec![], &q.accounts),
            QueryV1::QueryAccountHistory(q) => (vec![], &q.accounts),
            QueryV1::QueryPositionHistory(q) => (vec![q.position.into()], &[]),
            QueryV1::QueryLots(q) => (vec![q.position.into()], &[]),
            QueryV1::QueryUnrealized(q) => (vec![q.position.into()], &[]),
            QueryV1::QueryUnadopted(_) => (vec![], &[]),
            QueryV1::QueryDataset(_) => (vec![], &[]),
            QueryV1::QueryPlanning(_) => (vec![], &[]),
            QueryV1::QueryImportFormats(_) => (vec![], &[]),
            QueryV1::QueryCatalog(_) => (vec![], &[]),
            QueryV1::QueryClaims(q) => (vec![], &q.accounts),
            QueryV1::QueryRules(_) => (vec![], &[]),
        };
        if self.unrelated.load(Ordering::SeqCst)
            || (!self.every_account.load(Ordering::SeqCst) && !accounts.is_empty())
            || (!self.every_record.load(Ordering::SeqCst) && records.iter().any(|v| *v != id(700)))
        {
            return Err(unauthorized());
        }
        Ok(())
    }
    fn read_scope(&self, _: &RequestContext) -> Result<ReadScope, EngineError> {
        Ok(self.read_scope.lock().unwrap().clone())
    }
    fn authorize_staging(&self, _: &RequestContext) -> Result<(), EngineError> {
        Ok(())
    }
    /// The grant reads the directory unless it is unrelated.
    fn authorize_directory(&self, _: &RequestContext) -> Result<(), EngineError> {
        if self.unrelated.load(Ordering::SeqCst) {
            return Err(unauthorized());
        }
        Ok(())
    }
}
pub struct Planner;
impl CommandPlanner for Planner {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        _: &currents_domain::audit_trail::AuditTrail,
        _: Option<&ImportEvidence>,
        _: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        if let OperationV1::SetReviewDisposition(request) = &body.operation {
            if state.through() == CommitSeq(0) {
                return Err(EngineError::refused("targets"));
            }
            let accounting = AccountingIntent::NoEffect(NoEffectV1 {
                reason: "synthetic review".into(),
            });
            let record = id(body.command_id.uuid().as_u128() + 100_000);
            return Ok(CommandPlan {
                frozen_batch: AccountingAdapter::freeze(&accounting, state)?,
                decision_plan: DecisionPlan {
                    records: vec![AuthoritativeRecordV1::Review(ReviewRecordV1 {
                        id: record,
                        targets: request.targets.clone(),
                        disposition: request.disposition,
                        reason: request.reason.clone(),
                    })],
                    invalidations: vec![],
                    accounting,
                },
                effects: EffectsV1 {
                    records: vec![record.into()],
                    accounts: vec![],
                    amounts: vec![],
                    invalidations: vec![],
                },
                warnings: vec![],
                approval_scope: ApprovalScopeV1 {
                    accounts: vec![],
                    operation: DecisionKind::Review,
                },
                skipped: vec![],
                party_changes: vec![],
                conflicts: vec![],
                proposals: vec![],
                decision_id: DecisionId::new(body.command_id.uuid()).unwrap(),
                manifest_id: id(body.command_id.uuid().as_u128() + 200_000),
                policy: None,
            });
        }
        if !matches!(body.operation, OperationV1::SetDatasetPolicy(_))
            || state.through() != CommitSeq(0)
        {
            return Err(EngineError::version());
        }
        let (frozen_batch, mut records) = closure::metadata(state);
        records.push(AuthoritativeRecordV1::DatasetPolicy(DatasetPolicyV1 {
            id: id(700),
            revision: RevisionV1::first(id(700)),
        }));
        let accounting = AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
            accounts: records
                .iter()
                .filter_map(|r| {
                    if let AuthoritativeRecordV1::AccountComponent(v) = r {
                        Some(v.clone())
                    } else {
                        None
                    }
                })
                .collect(),
            units: records
                .iter()
                .filter_map(|r| {
                    if let AuthoritativeRecordV1::UnitCatalog(v) = r {
                        Some(v.units.clone())
                    } else {
                        None
                    }
                })
                .flatten()
                .collect(),
        });
        assert_eq!(
            AccountingAdapter::freeze(&accounting, state).unwrap(),
            frozen_batch
        );
        Ok(CommandPlan {
            decision_plan: DecisionPlan {
                records,
                invalidations: vec![id(700)],
                accounting,
            },
            frozen_batch,
            effects: EffectsV1 {
                records: vec![id(700)],
                accounts: vec![closure::id::<AccountId>(2), closure::id::<AccountId>(3)],
                amounts: vec![],
                invalidations: vec![id(700)],
            },
            warnings: vec![],
            approval_scope: ApprovalScopeV1 {
                accounts: vec![closure::id::<AccountId>(2), closure::id::<AccountId>(3)],
                operation: DecisionKind::Catalog,
            },
            skipped: vec![],
            party_changes: vec![],
            conflicts: vec![],
            proposals: vec![],
            decision_id: DecisionId::new(body.command_id.uuid()).unwrap(),
            manifest_id: id(600),
            policy: None,
        })
    }
    fn query(
        &self,
        query: &QueryV1,
        _: &ReadScope,
        state: &DomainState,
        _: &currents_domain::audit_trail::AuditTrail,
    ) -> Result<QueryResponseV1, EngineError> {
        let QueryV1::QueryReview(review) = query else {
            return Err(EngineError::version());
        };
        Ok(QueryResponseV1 {
            processed_head: state.through(),
            basis: review.basis.clone(),
            health: vec![Health::Healthy],
            output: QueryOutputV1::Review(ReviewResponseV1 {
                items: [
                    (id::<ReviewId>(700), "allowed"),
                    (id(701), "EXCLUDED-REVIEW-CANARY"),
                ]
                .into_iter()
                .filter(|(record, _)| review.filter.targets.contains(&(*record).into()))
                .map(|(record, reason)| {
                    ReviewItemV1::Recorded(ReviewRecordV1 {
                        id: record,
                        targets: vec![record.into()],
                        disposition: ReviewDisposition::Reviewed,
                        reason: reason.into(),
                    })
                })
                .collect(),
                next_cursor: None,
            }),
        })
    }
}
pub struct Fixture {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    pub service: Service,
    pub host: Arc<Host>,
    pub clock: Arc<Clock>,
    /// The planner of every service the fixture opens.
    pub planner: Arc<dyn CommandPlanner>,
}
impl Fixture {
    pub async fn new() -> Self {
        Self::with_planner(Arc::new(Planner)).await
    }
    pub async fn with_planner(planner: Arc<dyn CommandPlanner>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic.db");
        Self::at_path_with_dir(path, dir, true, planner).await
    }
    pub async fn at_path(path: std::path::PathBuf) -> Self {
        Self::at_path_with_planner(path, Arc::new(Planner)).await
    }
    pub async fn at_path_with_planner(
        path: std::path::PathBuf,
        planner: Arc<dyn CommandPlanner>,
    ) -> Self {
        Self::at_path_with_dir(path, tempfile::tempdir().unwrap(), true, planner).await
    }
    pub async fn unrecovered(path: std::path::PathBuf) -> Self {
        Self::at_path_with_dir(path, tempfile::tempdir().unwrap(), false, Arc::new(Planner)).await
    }
    async fn at_path_with_dir(
        path: std::path::PathBuf,
        dir: tempfile::TempDir,
        recover: bool,
        planner: Arc<dyn CommandPlanner>,
    ) -> Self {
        let host = Arc::new(Host::new());
        let clock = Arc::new(Clock(AtomicI64::new(1_800_000_000)));
        let service = Self::open(
            &path,
            host.clone(),
            clock.clone(),
            planner.clone(),
            ServiceProfile::Synthetic,
        )
        .await
        .unwrap();
        if recover {
            recover_service(&service).await;
        }
        Self {
            _dir: dir,
            path,
            service,
            host,
            clock,
            planner,
        }
    }
    async fn open(
        path: &std::path::Path,
        host: Arc<Host>,
        clock: Arc<Clock>,
        planner: Arc<dyn CommandPlanner>,
        profile: ServiceProfile,
    ) -> Result<Service, EngineError> {
        let store =
            EncryptedStore::open(path, DatasetKey::new([0x10; 32]), CipherProfileV1).await?;
        Service::new(
            store,
            id::<DatasetId>(1000),
            id::<InstanceId>(999),
            profile,
            host,
            planner,
            clock,
        )
        .await
    }
    /// Opens a new service on the same file with the fixture's planner. Like
    /// a fresh process, it needs a full replay before commands.
    pub async fn reopen(&self) -> Service {
        self.host.reconnect();
        Self::open(
            &self.path,
            self.host.clone(),
            self.clock.clone(),
            self.planner.clone(),
            ServiceProfile::Synthetic,
        )
        .await
        .unwrap()
    }
    /// A new service over `store` with instance `instance`, which the
    /// fixture's contexts name from now on. Like a fresh process, it needs a
    /// full replay before commands.
    pub async fn with_store(&self, store: EncryptedStore, instance: InstanceId) -> Service {
        *self.host.instance.lock().unwrap() = instance;
        self.host.reconnect();
        Service::new(
            store,
            id::<DatasetId>(1000),
            instance,
            ServiceProfile::Synthetic,
            self.host.clone(),
            self.planner.clone(),
            self.clock.clone(),
        )
        .await
        .unwrap()
    }
    /// Opens a new service on the same file, as `reopen` does, and launches
    /// it from its stored snapshot or by full replay into a host-supplied
    /// encrypted shadow. Returns the service and the snapshot's `through`,
    /// or `None` after full replay. A store that fails to open or launch
    /// returns that error.
    pub async fn launch(&self) -> Result<(Service, Option<CommitSeq>), EngineError> {
        self.host.reconnect();
        let service = Self::open(
            &self.path,
            self.host.clone(),
            self.clock.clone(),
            self.planner.clone(),
            ServiceProfile::Synthetic,
        )
        .await?;
        let dir = tempfile::tempdir().unwrap();
        let destination = EncryptedStore::open(
            &dir.path().join("replay.db"),
            DatasetKey::new([0x55; 32]),
            CipherProfileV1,
        )
        .await
        .unwrap();
        match service.launch(destination).await {
            Ok(through) => Ok((service, through)),
            Err(e) => {
                service.close().await.unwrap();
                Err(e)
            }
        }
    }
    pub async fn production(&self) -> Result<Service, EngineError> {
        let d = tempfile::tempdir().unwrap();
        Self::open(
            &d.path().join("production-refused.db"),
            self.host.clone(),
            self.clock.clone(),
            Arc::new(Planner),
            ServiceProfile::Production,
        )
        .await
    }
    pub fn ctx(&self) -> RequestContext {
        self.host.ctx()
    }
    /// The service's verified state at its current prefix.
    pub fn state(&self) -> DomainState {
        self.service.verified_projection().unwrap()
    }
    /// Checks that `command`'s last preview and the one decision it
    /// committed both state `kind`, and that the decision names `policy`,
    /// which its JSON form holds as `null` when it is `None`.
    pub fn assert_decided(
        &self,
        command: CommandId,
        kind: DecisionKind,
        policy: Option<PolicyReferenceV1>,
    ) {
        let preview = self.host.challenges.lock().unwrap()[&command]
            .preview
            .clone();
        assert_eq!(preview.approval_scope.operation, kind);
        let state = self.state();
        let mut written = state
            .records()
            .of::<DecisionEnvelopeV1>()
            .filter(|decision| decision.command_id == command);
        let decision = written.next().expect("a decision");
        assert_eq!(written.next(), None);
        assert_eq!((decision.decision_type, &decision.policy), (kind, &policy));
        let json = serde_json::to_value(decision).unwrap();
        assert_eq!(json.get("policy"), Some(&serde_json::json!(policy)));
    }
    pub fn body(&self, n: u128) -> CommandBodyV1 {
        CommandBodyV1 {
            protocol_version: ProtocolVersion,
            dataset_id: id::<DatasetId>(1000),
            command_id: id::<CommandId>(n),
            expected_head: CommitSeq(0),
            operation: OperationV1::SetDatasetPolicy(SetDatasetPolicyV1 {
                policy_id: id(700),
                prior_version: None,
                effective_scope: DateScope {
                    start: None,
                    end: None,
                    basis: DateBasis::Effective,
                },
                ownership_perimeter: None,
                source_priority: None,
                freshness_thresholds: None,
                reporting_currency: None,
            }),
        }
    }
    pub fn auth(&self, approval: Option<String>) -> AuthorizationEnvelope {
        AuthorizationEnvelope {
            session: self.ctx().session,
            capability: format!(
                "synthetic-capability-{}",
                self.host.session.load(Ordering::SeqCst)
            ),
            approval,
        }
    }
    pub async fn approve(&self, b: &CommandBodyV1) -> AuthorizationEnvelope {
        self.service.preview(self.ctx(), b.clone()).await.unwrap();
        self.approval(b)
    }
    /// Previews the import of `evidence` that `b` names and approves it.
    pub async fn approve_import(
        &self,
        b: &CommandBodyV1,
        evidence: ImportEvidence,
    ) -> AuthorizationEnvelope {
        self.service
            .preview_import(self.ctx(), b.clone(), evidence)
            .await
            .unwrap();
        self.approval(b)
    }
    /// The approval of the challenge `b`'s last preview published.
    pub fn approval(&self, b: &CommandBodyV1) -> AuthorizationEnvelope {
        let c = self
            .host
            .challenges
            .lock()
            .unwrap()
            .get(&b.command_id)
            .unwrap()
            .clone();
        self.auth(Some(c.nonce.to_string()))
    }
    pub async fn spawn(
        &self,
        b: &CommandBodyV1,
    ) -> tokio::task::JoinHandle<Result<CommandResultV1, EngineError>> {
        let a = self.approve(b).await;
        self.spawn_approved(b, a)
    }
    /// Submits `b` with the approval `a` in a task. A preview waits for a
    /// commit in progress, so a test that holds a commit approves its next
    /// command first.
    pub fn spawn_approved(
        &self,
        b: &CommandBodyV1,
        a: AuthorizationEnvelope,
    ) -> tokio::task::JoinHandle<Result<CommandResultV1, EngineError>> {
        let s = self.service.clone();
        let c = self.ctx();
        let b = b.clone();
        tokio::spawn(async move { s.submit(c, b, a).await })
    }
    /// A review query for record 700 at the empty history.
    pub fn query(&self) -> QueryV1 {
        self.review_query(CommitSeq(0), vec![id(700)])
    }
    /// A review query for `targets` at commit `through`.
    pub fn review_query(&self, through: CommitSeq, targets: Vec<RecordId>) -> QueryV1 {
        QueryV1::QueryReview(ReviewQueryV1 {
            basis: self.basis(through),
            filter: ReviewFilterV1 {
                targets,
                dispositions: vec![],
                new_counterparty: false,
                min_amount: None,
                suspected_duplicate: false,
                page_cursor: None,
            },
        })
    }
    /// The current basis through commit `through`, with no date bounds.
    pub fn basis(&self, through: CommitSeq) -> ReadBasis {
        ReadBasis {
            dataset_id: id::<DatasetId>(1000),
            through_commit: through,
            effective_scope: DateScope {
                start: None,
                end: None,
                basis: DateBasis::Effective,
            },
            evaluation_instant: self.clock.now(),
            query_semantics_version: 1,
            selection_policy_version: 1,
            unit_catalog_version: 1,
        }
    }
    pub async fn prefix(&self) -> AccountingPrefixV1 {
        let store = EncryptedStore::open(&self.path, DatasetKey::new([0x10; 32]), CipherProfileV1)
            .await
            .unwrap();
        let result = store.writer().audited_prefix().await.unwrap();
        store.close().await.unwrap();
        result
    }
    /// Checks that history holds `n` commits, the last with `result`. History
    /// stores no health, so every other field of `result` must match.
    pub async fn assert_durable(&self, n: u64, result: &CommandResultV1) {
        let store = EncryptedStore::open(&self.path, DatasetKey::new([0x10; 32]), CipherProfileV1)
            .await
            .unwrap();
        let commits = store.history().read_prefix(CommitSeq(n)).await.unwrap();
        assert_eq!(commits.len(), n as usize);
        for commit in &commits {
            assert_eq!(
                currents_protocol::commit_digest(commit).unwrap(),
                commit.digest
            );
        }
        let stored = &commits.last().unwrap().command_result;
        assert!(stored.health.is_empty());
        let answered = CommandResultV1 {
            health: vec![],
            rule_runs: vec![],
            ..result.clone()
        };
        assert_eq!(stored, &answered);
        let bytes = serde_json::to_string(&commits).unwrap();
        assert!(!bytes.contains("synthetic-capability"));
        assert!(!bytes.contains("approval"));
        assert_eq!(commits[0].decisions[0].actor, id(800));
        assert_eq!(
            commits[0].command_result.effects.invalidations,
            vec![id(700)]
        );
        assert!(
            commits[0]
                .records
                .iter()
                .any(|r| matches!(r, AuthoritativeRecordV1::FrozenAccountingManifest(_)))
        );
        store.close().await.unwrap();
    }
}
/// Waits until `condition` holds, checking it again each time `signal` wakes.
pub async fn wait_for(signal: &Notify, condition: impl Fn() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let woken = signal.notified();
            let mut woken = std::pin::pin!(woken);
            woken.as_mut().enable();
            if condition() {
                return;
            }
            woken.await;
        }
    })
    .await
    .expect("expected lifecycle point not reached");
}
/// Waits until the writer reaches the control's pause point.
pub async fn wait_paused(control: &ClosureControl) {
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        test_fixtures::wait_paused(control),
    )
    .await
    .expect("the writer did not reach its pause point");
}
/// Waits until the service has admitted the command, checking after each admission.
pub async fn wait_pending(s: &Service, c: RequestContext, id: CommandId, digest: Digest) {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let admitted = s.admitted().notified();
            let mut admitted = std::pin::pin!(admitted);
            admitted.as_mut().enable();
            let c = RequestContext {
                authenticated_client: c.authenticated_client,
                session: c.session,
                grant_id: c.grant_id,
                instance_id: c.instance_id,
            };
            if s.command_result(c, id, digest).await.unwrap().state == CommandState::Pending {
                return;
            }
            admitted.await;
        }
    })
    .await
    .expect("admission not observed");
}

/// Gives `dataset` the calendar data of `zone`'s bundled TZif bytes and
/// stages those bytes in `store`, which the definition's commit carries.
pub async fn stage_household_calendar(
    store: &EncryptedStore,
    dataset: &mut DatasetDefinitionV1,
    zone: &str,
) -> StagedBatchHandle {
    let (zone, tzif) = jiff_tzdb::get(zone).unwrap();
    dataset.household_calendar = CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif)
        .unwrap()
        .calendar_data();
    store.stage(tzif).await.unwrap()
}

/// C06 requires a real host-supplied encrypted shadow, never a status-only audit.
pub async fn recover_service(service: &Service) {
    let dir = tempfile::tempdir().unwrap();
    let destination = EncryptedStore::open(
        &dir.path().join("replay.db"),
        DatasetKey::new([0x55; 32]),
        CipherProfileV1,
    )
    .await
    .unwrap();
    service.recover_into(destination).await.unwrap();
}
