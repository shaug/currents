//! One serialized writer; dropping a submit future never drops admitted work.
use crate::{
    ArchiveCoordinator, ArchiveReport, ImportEvidence, SnapshotV1,
    admission::*,
    commands::*,
    verified_prefix::{Basis, Verified, refused},
};
use currents_domain::{
    agent_access::AgentAccessEngine,
    audit_trail::AuditTrail,
    directory::DirectoryEngine,
    paging::{Listing, Pager},
    rules::RuleEvaluator,
};
use currents_planning::{calendar::CalendarEngine, forecast::ForecastEngine};
use currents_protocol::{
    AuthorizationEnvelope, CanonicalLimits, CommandBodyV1, MAX_MESSAGE_BYTES, MaintenanceRequestV1,
    MaintenanceResponseV1, OperationV1, PREVIEW_SAMPLE_LEGS, PreviewV1, ProposeOrganizationV1,
    ProtocolVersion, QueryOutputV1, QueryResponseV1, QueryV1, RebuildReportV1, RequestContext,
    TrustedClock, canonical_bytes, command_digest, encode_answer, encode_answer_with_limits,
};
use currents_storage::{
    ArchiveLimits, CommitControl, CommitFailure, EncryptedStore, PreparedCommit, RecoveryKey,
    ScratchDirectory, Writer,
};
use currents_types::{
    accounting::AccountingPrefixV1,
    errors::{EngineError, ErrorClass, Health},
    evidence::EvidenceContent,
    ids::{
        AccountId, ClientId, CommandId, CommitSeq, Count, DatasetId, Digest, ForecastRunId,
        GrantId, InstanceId, LegId, RuleId, SessionId,
    },
    ledger::AuthorityKind,
    organization::{RuleAdoptionRequestV1, RuleScopeV1},
    planning::{ForecastRequestV1, ForecastRunV1, OccurrenceStatusV1},
    queries::{DirectoryRequestV1, DirectoryV1},
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1},
    results::{CommandResultV1, CommandState, DomainCommitV1, NativeHead, RuleRunV1},
    state::DomainState,
    time::{OffsetDateTime, QUERY_SEMANTICS_VERSION, RecordedInstant, SELECTION_POLICY_VERSION},
};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    ops::{Deref, DerefMut},
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::{Mutex as AsyncMutex, RwLock, RwLockWriteGuard, oneshot};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ServiceProfile {
    Synthetic,
    Production,
}
struct Meta {
    prefix: Option<AccountingPrefixV1>,
    /// The number of records and decisions in the commits through `prefix`.
    records: u64,
    closing: bool,
    poisoned: bool,
    recovering: bool,
    replay_health: Health,
}
impl Meta {
    /// The service's health. An unknown commit outcome withholds the prefix
    /// until the service is closed, reopened and recovered.
    fn health(&self) -> Health {
        if self.poisoned {
            Health::ReopenRequired
        } else {
            self.replay_health
        }
    }
}
struct Inner {
    dataset: DatasetId,
    instance: InstanceId,
    host: Arc<dyn HostGrants>,
    planner: Arc<dyn CommandPlanner>,
    clock: Arc<dyn TrustedClock + Send + Sync>,
    store: RwLock<Option<EncryptedStore>>,
    serial: AsyncMutex<()>,
    meta: Mutex<Meta>,
    /// The verified projection at `Meta::prefix` with its audit trail. It
    /// is behind the prefix while a step a busy store interrupted is
    /// unfinished, and absent under a prefix after a refused commit dropped
    /// it. Only the holder of `serial` writes it, through
    /// `Service::write_projection`; take it before `meta`.
    projection: RwLock<Option<Verified>>,
    previews: Mutex<BTreeMap<(SessionId, CommandId), PreviewEntry>>,
    /// The import files clients stage, which C03 staging owns.
    staged: AsyncMutex<crate::staging::Files>,
    admissions: AsyncMutex<BTreeMap<CommandId, Admission>>,
    /// The task of every admitted command not yet awaited. `submit` adds
    /// one with no await after admitting its command.
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    recovery: crate::replay::RecoveryControl,
    #[cfg(feature = "synthetic-test-fixtures")]
    controls: Mutex<BTreeMap<CommandId, Arc<CommitControl>>>,
    /// Synthetic tests only: wakes waiters each time a command is admitted.
    #[cfg(feature = "synthetic-test-fixtures")]
    admitted: tokio::sync::Notify,
}
#[derive(Clone)]
pub struct Service {
    inner: Arc<Inner>,
}
struct Job {
    ctx: RequestContext,
    body: CommandBodyV1,
    auth: AuthorizationEnvelope,
    preview: PreviewEntry,
    control: Arc<CommitControl>,
}
/// The bounds on a previewed plan and its import descriptor.
const CLOSURE_LIMITS: CanonicalLimits = CanonicalLimits {
    max_bytes: 65 * 1_048_576,
    max_collection_items: 65_536,
};
/// The previewed plan and its import evidence, as the closure digest binds them.
#[derive(serde::Serialize)]
struct PlanClosure<'a> {
    #[serde(flatten)]
    plan: &'a CommandPlan,
    #[serde(skip_serializing_if = "Option::is_none")]
    import: Option<&'a ImportEvidence>,
}
/// Refuses a command only the service sends: a rule adoption.
fn internal(body: &CommandBodyV1) -> Result<(), EngineError> {
    if matches!(body.operation, OperationV1::AdoptRuleValues(_)) {
        return Err(error(ErrorClass::Unauthorized));
    }
    Ok(())
}
/// Whether `body` records an organization proposal, which sets no value and
/// so commits without an approval.
fn proposes(body: &CommandBodyV1) -> bool {
    matches!(body.operation, OperationV1::ProposeOrganization(_))
}
/// Refuses what a proposal names that a session reading `scope` cannot read
/// with the refusal a missing entry gets, naming the ID sent: a leg the state
/// lacks or that sits outside `scope`, and under an account scope, an input
/// whose readable leg does not allocate its observation, and a context entry
/// other than an organization record on readable legs or a rule version for
/// the dataset or a readable account.
fn readable(
    state: &DomainState,
    scope: &ReadScope,
    request: &ProposeOrganizationV1,
) -> Result<(), EngineError> {
    let records = state.records();
    let visible = |account: AccountId| match scope {
        ReadScope::Every => true,
        ReadScope::Accounts(accounts) => accounts.contains(&account),
    };
    let leg_visible = |leg: LegId| records.find(leg).is_some_and(|l| visible(l.account_id));
    if let Some(leg) = request.legs.iter().find(|leg| !leg_visible(**leg)) {
        return Err(EngineError::refused("legs").naming(*leg));
    }
    if *scope == ReadScope::Every {
        return Ok(());
    }
    for input in &request.inputs {
        let backed = records.find(input.leg).is_some_and(|leg| {
            visible(leg.account_id)
                && (leg.allocations.iter()).any(|a| a.observation == input.observation)
        });
        if !backed {
            return Err(EngineError::refused("inputs").naming(input.observation));
        }
    }
    for id in &request.context {
        let readable = match records.get(id) {
            Some(AuthoritativeRecordV1::Organization(o)) => {
                o.kind.targets().iter().all(|leg| leg_visible(*leg))
            }
            Some(AuthoritativeRecordV1::RuleDefinition(rule)) => match rule.scope {
                RuleScopeV1::Dataset => true,
                RuleScopeV1::Account(account) => visible(account),
            },
            _ => false,
        };
        if !readable {
            return Err(EngineError::refused("context").naming(*id));
        }
    }
    Ok(())
}
/// Refuses with `Unauthorized` when `scope` lacks one of `accounts`.
fn covers(scope: &ReadScope, accounts: &[AccountId]) -> Result<(), EngineError> {
    match scope {
        ReadScope::Accounts(visible) if !accounts.iter().all(|a| visible.contains(a)) => {
            Err(error(ErrorClass::Unauthorized))
        }
        _ => Ok(()),
    }
}
/// Who decides a commit, and under which authority.
struct Decided {
    command_id: CommandId,
    digest: Digest,
    actor: ClientId,
    authority: AuthorityKind,
    grant_id: Option<GrantId>,
    recorded: OffsetDateTime,
}
/// Checks that `plan` holds to `prefix`, the prefix it was made at, and
/// leaves the decision and manifest to the service.
fn held(plan: &CommandPlan, prefix: &AccountingPrefixV1) -> Result<(), EngineError> {
    if plan.frozen_batch.preconditions != *prefix
        || plan.decision_plan.invalidations != plan.effects.invalidations
        || plan.decision_plan.records.iter().any(|r| {
            matches!(
                r,
                AuthoritativeRecordV1::Decision(_)
                    | AuthoritativeRecordV1::FrozenAccountingManifest(_)
            )
        })
    {
        return Err(error(ErrorClass::IntegrityFailure));
    }
    Ok(())
}
/// The first `PREVIEW_SAMPLE_LEGS` of `legs`, which the plan holds in leg
/// ID order, and how many legs it holds.
fn sample(legs: &[LegId]) -> (Vec<LegId>, Count) {
    let shown = &legs[..legs.len().min(PREVIEW_SAMPLE_LEGS)];
    (shown.to_vec(), Count(legs.len() as u64))
}
/// `answer` from the state at `basis` and its trail. An earlier basis reads
/// the state as it was at that commit, with the pending adoptions the trail
/// gives for it. After a correction revision the trail gives none, and the
/// engines run their full audits.
fn at_basis<T>(
    verified: &Verified,
    basis: CommitSeq,
    answer: impl FnOnce(&DomainState, &AuditTrail) -> Result<T, EngineError>,
) -> Result<T, EngineError> {
    if basis == verified.state.through() {
        return answer(&verified.state, &verified.trail);
    }
    let earlier = (verified.state.at(basis)).ok_or_else(|| error(ErrorClass::IntegrityFailure))?;
    match verified.trail.at(&verified.state, &earlier) {
        Some(trail) => answer(&earlier, &trail),
        None => answer(&earlier, &verified.trail),
    }
}
/// Whether a session that reads only some accounts may send `query`: the
/// position, history, review and report engines read by account.
fn account_scoped(query: &QueryV1) -> bool {
    matches!(
        query,
        QueryV1::QueryPosition(_)
            | QueryV1::QueryHistory(_)
            | QueryV1::QueryReview(_)
            | QueryV1::QueryReport(_)
    )
}
/// The forecast run `state` saves under `run`, refused on `run` when it
/// saves none.
fn saved_run(state: &DomainState, run: ForecastRunId) -> Result<ForecastRunV1, EngineError> {
    match state.records().get(&run.into()) {
        Some(AuthoritativeRecordV1::ForecastRun(saved)) => Ok(saved.clone()),
        _ => Err(EngineError::refused("run").naming(run)),
    }
}
/// The command ID of `rule`'s commit in the rule run after owner command
/// `owner`: an RFC 9562 version 8 UUID from the SHA-256 of a tag and the
/// two IDs.
fn rule_command(owner: CommandId, rule: RuleId) -> Result<CommandId, EngineError> {
    let mut hash = Sha256::new();
    hash.update(b"currents/rule-command/v1\0");
    hash.update(owner.uuid().as_bytes());
    hash.update(rule.uuid().as_bytes());
    let digest: [u8; 32] = hash.finalize().into();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    CommandId::new(uuid::Builder::from_custom_bytes(bytes).into_uuid())
        .ok_or_else(|| EngineError::refused("command_id"))
}
/// What a recovery publishes: the verified prefix, the number of records
/// and decisions in the commits through it, and the projection there, with
/// the answer it returns.
struct Recovered<T> {
    answer: T,
    prefix: AccountingPrefixV1,
    records: u64,
    verified: Verified,
}
impl<T> Recovered<T> {
    /// The same recovery, returning `answer`.
    fn answering<U>(self, answer: U) -> Recovered<U> {
        Recovered {
            answer,
            prefix: self.prefix,
            records: self.records,
            verified: self.verified,
        }
    }
}
impl Service {
    /// Trusted owner construction, never a transport entrypoint. The current
    /// unsigned implementation accepts synthetic profiles only. Rejected stores
    /// are explicitly closed; construction does not certify recovery complete.
    pub async fn new(
        store: EncryptedStore,
        dataset: DatasetId,
        instance: InstanceId,
        profile: ServiceProfile,
        host: Arc<dyn HostGrants>,
        planner: Arc<dyn CommandPlanner>,
        clock: Arc<dyn TrustedClock + Send + Sync>,
    ) -> Result<Self, EngineError> {
        if profile != ServiceProfile::Synthetic {
            store.close().await?;
            return Err(error(ErrorClass::Unauthorized));
        }
        Ok(Self {
            inner: Arc::new(Inner {
                dataset,
                instance,
                host,
                planner,
                clock,
                store: RwLock::new(Some(store)),
                serial: AsyncMutex::new(()),
                meta: Mutex::new(Meta {
                    prefix: None,
                    records: 0,
                    closing: false,
                    poisoned: false,
                    recovering: false,
                    replay_health: Health::RecoveryInProgress,
                }),
                projection: RwLock::new(None),
                previews: Mutex::new(BTreeMap::new()),
                staged: AsyncMutex::default(),
                admissions: AsyncMutex::new(BTreeMap::new()),
                tasks: Mutex::new(vec![]),
                recovery: crate::replay::RecoveryControl::default(),
                #[cfg(feature = "synthetic-test-fixtures")]
                controls: Mutex::new(BTreeMap::new()),
                #[cfg(feature = "synthetic-test-fixtures")]
                admitted: tokio::sync::Notify::new(),
            }),
        })
    }
    fn prefix(&self) -> Result<AccountingPrefixV1, EngineError> {
        let meta = self
            .inner
            .meta
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?;
        if meta.closing {
            return Err(error(ErrorClass::Locked));
        }
        if meta.replay_health == Health::IntegrityFailed {
            return Err(error(ErrorClass::IntegrityFailure));
        }
        meta.prefix
            .clone()
            .ok_or_else(|| error(ErrorClass::ResultUnknown))
    }
    /// The prefix a preview or calendar lookup reads at. Without a verified
    /// prefix, as during recovery, the read has no basis; no command exists
    /// whose result could be unknown.
    fn basis(&self) -> Result<AccountingPrefixV1, EngineError> {
        self.prefix().map_err(|e| match e.class {
            ErrorClass::ResultUnknown => error(ErrorClass::IncompleteBasis),
            _ => e,
        })
    }
    /// The verified head, which an export's basis names. Without a verified
    /// prefix, as during recovery, it answers `IncompleteBasis`.
    pub fn head(&self) -> Result<CommitSeq, EngineError> {
        Ok(self.basis()?.through)
    }
    pub(crate) fn authenticate(
        &self,
        ctx: &RequestContext,
        capability: Option<&str>,
    ) -> Result<OffsetDateTime, EngineError> {
        if self
            .inner
            .meta
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?
            .closing
        {
            return Err(error(ErrorClass::Locked));
        }
        if ctx.instance_id != self.inner.instance {
            return Err(error(ErrorClass::Unauthorized));
        }
        let now = self.inner.clock.now();
        self.inner
            .host
            .authenticate(ctx, self.inner.dataset, capability, now)?;
        Ok(now)
    }
    /// The host whose grants authorize this service's requests.
    pub(crate) fn host(&self) -> &dyn HostGrants {
        self.inner.host.as_ref()
    }
    /// The dataset this service holds.
    pub(crate) fn dataset(&self) -> DatasetId {
        self.inner.dataset
    }
    pub(crate) fn staged_files(&self) -> &AsyncMutex<crate::staging::Files> {
        &self.inner.staged
    }
    /// The open store, or none once the service closes.
    pub(crate) async fn store(&self) -> tokio::sync::RwLockReadGuard<'_, Option<EncryptedStore>> {
        self.inner.store.read().await
    }
    pub fn replay_health(&self) -> Result<Health, EngineError> {
        self.inner
            .meta
            .lock()
            .map(|m| m.health())
            .map_err(|_| error(ErrorClass::IntegrityFailure))
    }
    /// Verify a complete shadow before activating its exact current prefix.
    /// The host retains the source file; no active-generation or key switch occurs.
    /// Status, command cancel and close stay available while it runs; a
    /// canceled recovery returns `Canceled` and publishes no prefix. A refused
    /// recovery, and one a busy store stops, leave the prefix and health as
    /// they were. The recovery runs in a task the service owns, so dropping
    /// this future does not leave it half done.
    pub async fn recover_into(
        &self,
        destination: EncryptedStore,
    ) -> Result<currents_storage::ReplayReport, EngineError> {
        let service = self.clone();
        tokio::spawn(async move { service.recover(destination).await })
            .await
            .map_err(|_| error(ErrorClass::ResultUnknown))?
    }
    async fn recover(
        &self,
        destination: EncryptedStore,
    ) -> Result<currents_storage::ReplayReport, EngineError> {
        let _writer = self.inner.serial.lock().await;
        let (empty, prior) = match self.begin_recovery(&destination).await {
            Ok(begun) => begun,
            Err(refusal) => {
                let _ = destination.close().await;
                return Err(refusal);
            }
        };
        let result = async {
            let store = self.inner.store.read().await;
            let source = store.as_ref().ok_or_else(|| error(ErrorClass::Locked))?;
            self.replay(source, &destination, empty).await
        }
        .await;
        self.finish_recovery(destination, prior, result).await
    }
    /// Launches the service: seeds its verified projection from the stored
    /// snapshot and verifies only the commits after it, or runs full replay
    /// into `destination`, an empty encrypted shadow, as `recover_into` does,
    /// when the store holds no usable snapshot. A launch from the snapshot
    /// closes `destination` unused and returns the snapshot's `through`; a
    /// full replay returns `None`. A commit after the snapshot that fails
    /// its checks fails the launch with `IntegrityFailure` and never falls
    /// back. Cancel, close and failures behave as for `recover_into`.
    pub async fn launch(
        &self,
        destination: EncryptedStore,
    ) -> Result<Option<CommitSeq>, EngineError> {
        let service = self.clone();
        tokio::spawn(async move { service.launch_inner(destination).await })
            .await
            .map_err(|_| error(ErrorClass::ResultUnknown))?
    }
    async fn launch_inner(
        &self,
        destination: EncryptedStore,
    ) -> Result<Option<CommitSeq>, EngineError> {
        let _writer = self.inner.serial.lock().await;
        let (empty, prior) = match self.begin_recovery(&destination).await {
            Ok(begun) => begun,
            Err(refusal) => {
                let _ = destination.close().await;
                return Err(refusal);
            }
        };
        let result = async {
            let store = self.inner.store.read().await;
            let source = store.as_ref().ok_or_else(|| error(ErrorClass::Locked))?;
            match self.seed(source.writer()).await? {
                Some(seeded) => Ok(seeded),
                None => Ok(self
                    .replay(source, &destination, empty)
                    .await?
                    .answering(None)),
            }
        }
        .await;
        self.finish_recovery(destination, prior, result).await
    }
    /// The projection seeded from the stored snapshot and moved over every
    /// commit after it to the stored tip, or `None` when the store holds no
    /// usable snapshot. The tip is compared with the native head without a
    /// pass over the history. A failed check of a commit after the snapshot
    /// is an `IntegrityFailure`; a busy store stays busy.
    async fn seed(
        &self,
        writer: &Writer,
    ) -> Result<Option<Recovered<Option<CommitSeq>>>, EngineError> {
        let tip = writer.tip_prefix().await?;
        let Some(mut verified) =
            crate::snapshot::SnapshotManager::select(writer, self.inner.dataset, tip.through)
                .await?
        else {
            return Ok(None);
        };
        let through = verified.state.through();
        crate::verified_prefix::advance(writer, &mut verified, &tip)
            .await
            .map_err(refused)?;
        Ok(Some(Recovered {
            answer: Some(through),
            records: writer.records_after(CommitSeq(0)).await?,
            prefix: tip,
            verified,
        }))
    }
    /// Full replay of `source` into `destination`, which `empty` names
    /// empty. The replay reads the source history once. One closing pass
    /// then proves the source still holds exactly the replayed commits and
    /// yields the prefix to publish.
    async fn replay(
        &self,
        source: &EncryptedStore,
        destination: &EncryptedStore,
        empty: NativeHead,
    ) -> Result<Recovered<currents_storage::ReplayReport>, EngineError> {
        let replayed = crate::ReplayCoordinator::rebuild_inner(
            &source.history(),
            destination,
            empty,
            &self.inner.recovery,
        )
        .await?;
        let (prefix, closing) = source.writer().audited_evidence().await?;
        let (report, verified) = replayed.close(closing)?;
        if report.through != prefix.through || report.native_head != prefix.native_head {
            return Err(error(ErrorClass::IntegrityFailure));
        }
        Ok(Recovered {
            answer: report,
            records: source.writer().records_after(CommitSeq(0)).await?,
            prefix,
            verified,
        })
    }
    /// Closes `destination`, then publishes the recovered prefix, record
    /// count and projection with `Healthy` replay health and returns the
    /// recovery's answer. A cancel that reached the recovery returns
    /// `Canceled`. A busy store puts back `prior`, the prefix, projection
    /// and health the recovery withheld; any other failure withholds the
    /// prefix and sets the health it calls for.
    async fn finish_recovery<T>(
        &self,
        destination: EncryptedStore,
        prior: (Option<AccountingPrefixV1>, Option<Verified>, Health),
        result: Result<Recovered<T>, EngineError>,
    ) -> Result<T, EngineError> {
        let closed = destination.close().await;
        let result = result.and_then(|value| closed.map(|()| value));
        let mut projection = self.write_projection().await;
        let mut meta = self
            .inner
            .meta
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?;
        meta.recovering = false;
        // Every cancel that reached this recovery set the flag under this lock,
        // so a cancel after the last checkpoint still wins.
        let result = result.and_then(|value| self.inner.recovery.check().map(|()| value));
        match result {
            Ok(recovered) => {
                meta.prefix = Some(recovered.prefix);
                meta.records = recovered.records;
                *projection = Some(recovered.verified);
                // This is local replay health only, never source freshness/coverage.
                meta.replay_health = Health::Healthy;
                Ok(recovered.answer)
            }
            // A busy store checked nothing, and the writer lock kept the
            // source as it was.
            Err(busy) if busy == EngineError::unavailable() => {
                (meta.prefix, *projection, meta.replay_health) = prior;
                Err(busy)
            }
            Err(error) => {
                meta.prefix = None;
                *projection = None;
                meta.replay_health = match error.class {
                    ErrorClass::UnsupportedVersion => Health::MigrationRequired,
                    // A canceled replay proved nothing about the source.
                    ErrorClass::Canceled => Health::RecoveryInProgress,
                    _ => Health::IntegrityFailed,
                };
                Err(error)
            }
        }
    }
    /// Refuses a recovery that cannot run before it changes anything, then
    /// withholds the prefix. Returns the destination's empty native head and
    /// the prefix, projection and health it withheld.
    async fn begin_recovery(
        &self,
        destination: &EncryptedStore,
    ) -> Result<
        (
            NativeHead,
            (Option<AccountingPrefixV1>, Option<Verified>, Health),
        ),
        EngineError,
    > {
        let empty = crate::replay::empty_destination(destination).await?;
        // Admission is held only to prove nothing is in flight. Once the
        // prefix is cleared, submit refuses new work on its own. A finished
        // admission has nothing in flight.
        let admissions = self.inner.admissions.lock().await;
        if admissions.values().any(|entry| entry.finished.is_none()) {
            return Err(error(ErrorClass::ResultUnknown));
        }
        let mut projection = self.write_projection().await;
        let mut meta = self
            .inner
            .meta
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?;
        if meta.closing || meta.poisoned {
            return Err(error(ErrorClass::ResultUnknown));
        }
        let prior = (meta.prefix.take(), projection.take(), meta.replay_health);
        meta.replay_health = Health::RecoveryInProgress;
        meta.recovering = true;
        self.inner.recovery.reset();
        Ok((empty, prior))
    }
    /// The snapshot hash of the projection at the head, or `None` when the
    /// service holds none there. A closing service is `Locked`. The caller
    /// holds the writer lock.
    async fn head_state_hash(&self) -> Result<Option<Digest>, EngineError> {
        if (self.inner.meta.lock())
            .map_err(|_| error(ErrorClass::IntegrityFailure))?
            .closing
        {
            return Err(error(ErrorClass::Locked));
        }
        let projection = self.inner.projection.read().await;
        let Ok(verified) = self.current(&projection) else {
            return Ok(None);
        };
        let snapshot = SnapshotV1::of(self.inner.dataset, &verified.state, &verified.trail)?;
        Ok(Some(snapshot.state_hash))
    }
    /// Asks a running `recover_into` to stop at its next checkpoint, at most
    /// one replayed commit or full-history check away. A recovery this reaches
    /// returns `Canceled` even if replay had finished. Returns false when no
    /// recovery is running.
    pub fn cancel_recovery(&self) -> Result<bool, EngineError> {
        let meta = self
            .inner
            .meta
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?;
        if meta.recovering {
            self.inner.recovery.cancel();
        }
        Ok(meta.recovering)
    }
    /// The projection's write guard. A panic that unwinds through its holder
    /// drops the projection before the lock is released.
    async fn write_projection(&self) -> ProjectionWrite<'_> {
        ProjectionWrite(self.inner.projection.write().await)
    }
    /// Withholds the prefix and drops the projection after an unknown commit
    /// outcome, until the service is closed, reopened and recovered.
    async fn poison(&self) -> Result<(), EngineError> {
        let mut projection = self.write_projection().await;
        let mut meta = self
            .inner
            .meta
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?;
        meta.prefix = None;
        *projection = None;
        meta.poisoned = true;
        Ok(())
    }
    /// Returns only an exact-current verified projection. A later append makes
    /// this snapshot unavailable until replay catches up; it never reads stale.
    /// It copies the whole state, so only tests and the benchmark call it.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub fn verified_projection(&self) -> Result<DomainState, EngineError> {
        // A commit or step in progress holds the projection, which is not
        // current yet.
        let projection = self
            .inner
            .projection
            .try_read()
            .map_err(|_| error(ErrorClass::IncompleteBasis))?;
        Ok(self.current(&projection)?.state.clone())
    }
    /// The calendar of each series generation the commitment revisions
    /// `request` names expand, restored before planning as `SetCommitment`
    /// restores its own.
    async fn forecast_calendars(
        &self,
        request: &ForecastRequestV1,
    ) -> Result<Vec<CalendarEngine>, EngineError> {
        let wanted = self
            .with_verified_projection(|v| crate::forecast_inputs::calendars(&v.state, request))
            .await?;
        let mut calendars = vec![];
        for data in &wanted {
            calendars.push(self.retained_calendar(data).await?);
        }
        Ok(calendars)
    }
    /// Runs `read` on the exact-current verified projection and its trail,
    /// without copying them, after any commit or step in progress.
    pub(crate) async fn with_verified_projection<T>(
        &self,
        read: impl FnOnce(&Verified) -> T,
    ) -> Result<T, EngineError> {
        let projection = self.inner.projection.read().await;
        Ok(read(self.current(&projection)?))
    }
    /// `projection` when it is exact at the current prefix.
    fn current<'a>(&self, projection: &'a Option<Verified>) -> Result<&'a Verified, EngineError> {
        let meta = self
            .inner
            .meta
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?;
        let prefix = meta
            .prefix
            .as_ref()
            .ok_or_else(|| error(ErrorClass::IncompleteBasis))?;
        let verified = projection
            .as_ref()
            .ok_or_else(|| error(ErrorClass::IncompleteBasis))?;
        if meta.closing
            || verified.state.through() != prefix.through
            || verified.state.domain_digest() != prefix.domain_digest
        {
            return Err(error(ErrorClass::IncompleteBasis));
        }
        Ok(verified)
    }
    /// Moves the projection and its trail in place over the commits through
    /// `next`, which history already holds, and makes `next` the prefix.
    /// Without a projection, it rebuilds one from the history's start.
    /// Callers hold the writer lock. A busy store checked nothing, so the
    /// projection stays behind `next` until `finish_step` repeats the step.
    /// Any other failure is a failed check: no write is accepted until a
    /// complete replay succeeds.
    async fn step(&self, writer: &Writer, next: AccountingPrefixV1) -> Result<(), EngineError> {
        let mut projection = self.write_projection().await;
        let advanced = async {
            let verified = match projection.take() {
                Some(verified) => verified,
                None => crate::verified_prefix::genesis(writer, &next).await?,
            };
            let verified = projection.insert(verified);
            if verified.state.through() == next.through {
                return Ok(());
            }
            crate::verified_prefix::advance(writer, verified, &next).await
        }
        .await;
        let mut meta = self
            .inner
            .meta
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?;
        match advanced {
            Ok(()) => {
                meta.prefix = Some(next);
                Ok(())
            }
            Err(busy) if busy == EngineError::unavailable() => {
                meta.prefix = Some(next);
                Err(busy)
            }
            Err(_) => {
                meta.prefix = None;
                *projection = None;
                meta.replay_health = Health::IntegrityFailed;
                Err(error(ErrorClass::IntegrityFailure))
            }
        }
    }
    /// The prefix the projection must reach: while a step that a busy store
    /// interrupted is unfinished, or after a refused commit dropped it.
    async fn behind(&self) -> Result<Option<AccountingPrefixV1>, EngineError> {
        let projection = self.inner.projection.read().await;
        let meta = self
            .inner
            .meta
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?;
        Ok(match (&meta.prefix, projection.as_ref()) {
            (Some(prefix), Some(verified)) if verified.state.through() == prefix.through => None,
            (Some(prefix), _) => Some(prefix.clone()),
            (None, _) => None,
        })
    }
    /// Finishes a step that a busy store interrupted, or rebuilds a dropped
    /// projection. Callers hold the writer lock.
    async fn finish_step(&self, writer: &Writer) -> Result<(), EngineError> {
        if let Some(next) = self.behind().await? {
            self.step(writer, next).await?;
        }
        Ok(())
    }
    /// Finishes an interrupted step or a rebuild for a caller that does not
    /// hold the writer lock. A current projection takes no lock.
    async fn catch_up(&self) -> Result<(), EngineError> {
        if self.behind().await?.is_none() {
            return Ok(());
        }
        let _writer = self.inner.serial.lock().await;
        let store = self.inner.store.read().await;
        let writer = store
            .as_ref()
            .ok_or_else(|| error(ErrorClass::Locked))?
            .writer();
        self.finish_step(writer).await
    }
    pub async fn preview(
        &self,
        ctx: RequestContext,
        body: CommandBodyV1,
    ) -> Result<PreviewV1, EngineError> {
        self.preview_with(ctx, body, None).await
    }
    /// Previews a `PublishImport` of `evidence`, a capture the trusted host
    /// holds. Every other command uses `preview`.
    pub async fn preview_import(
        &self,
        ctx: RequestContext,
        body: CommandBodyV1,
        evidence: ImportEvidence,
    ) -> Result<PreviewV1, EngineError> {
        self.preview_with(ctx, body, Some(evidence)).await
    }
    async fn preview_with(
        &self,
        ctx: RequestContext,
        body: CommandBodyV1,
        import: Option<ImportEvidence>,
    ) -> Result<PreviewV1, EngineError> {
        let now = self.authenticate(&ctx, None)?;
        internal(&body)?;
        self.inner.host.authorize_command(&ctx, &body)?;
        if body.dataset_id != self.inner.dataset {
            return Err(error(ErrorClass::Unauthorized));
        }
        let digest = command_digest(&body)?;
        // A proposal names only legs the session can read.
        let proposal = match &body.operation {
            OperationV1::ProposeOrganization(request) => {
                Some((request, self.inner.host.read_scope(&ctx)?))
            }
            _ => None,
        };
        self.catch_up().await?;
        let prefix = self.basis()?;
        if body.expected_head != prefix.through {
            return Err(error(ErrorClass::StaleBasis));
        }
        let import = match (&body.operation, import) {
            (OperationV1::PublishImport(request), None) => match &request.staged {
                Some(staged) => Some(self.staged_evidence(request, staged, now).await?),
                None => None,
            },
            (_, import) => import,
        };
        let calendar = match &body.operation {
            OperationV1::SetCommitment(commitment) => {
                Some(self.retained_calendar(&commitment.calendar_data).await?)
            }
            // A match's occurrence expands with the calendar of the revision
            // that expands its active key.
            OperationV1::SetOccurrenceMatch(m) => {
                let data = self
                    .with_verified_projection(|v| {
                        crate::replay::match_calendar(&v.state, m).cloned()
                    })
                    .await?
                    .ok_or_else(|| EngineError::refused("occurrence"))?;
                Some(self.retained_calendar(&data).await?)
            }
            _ => None,
        };
        let calendars = match &body.operation {
            OperationV1::SaveForecast(run) => self.forecast_calendars(&run.request).await?,
            _ => vec![],
        };
        let plan = self
            .with_verified_projection(|verified| {
                // A commit may have moved the projection while this waited.
                if verified.state.through() != prefix.through {
                    return Err(error(ErrorClass::StaleBasis));
                }
                if let Some((request, scope)) = &proposal {
                    readable(&verified.state, scope, request)?;
                }
                let plan = self.plan(&body, verified, import.as_ref(), calendar)?;
                // A saved run must be the run the planner answers over the
                // inputs it gathers at the run's basis, which the plan
                // checked the state holds.
                if let OperationV1::SaveForecast(run) = &body.operation {
                    let request = &run.request;
                    let answer = at_basis(verified, request.basis.through_commit, |s, t| {
                        self.inner.planner.forecast(request, s, t, &calendars)
                    })?;
                    let QueryOutputV1::Forecast(gathered) = answer.output else {
                        return Err(error(ErrorClass::IntegrityFailure));
                    };
                    crate::forecast_inputs::check_saved(run, &gathered)?;
                }
                Ok(plan)
            })
            .await??;
        held(&plan, &prefix)?;
        let bytes = encode_answer_with_limits(
            &PlanClosure {
                plan: &plan,
                import: import.as_ref(),
            },
            CLOSURE_LIMITS,
        )?;
        let retained_bytes = bytes
            .len()
            .saturating_add(import.as_ref().map_or(0, |e| e.retained_bytes()));
        let (skipped, skipped_count) = sample(&plan.skipped);
        let (party_changes, party_changes_count) = sample(&plan.party_changes);
        let (conflicts, conflicts_count) = sample(&plan.conflicts);
        let preview = PreviewV1 {
            digest,
            expected_head: body.expected_head,
            effects: plan.effects.clone(),
            warnings: plan.warnings.clone(),
            approval_scope: plan.approval_scope.clone(),
            skipped,
            skipped_count,
            party_changes,
            party_changes_count,
            conflicts,
            conflicts_count,
            closure_digest: Digest(Sha256::digest(bytes).into()),
        };
        // The response itself still obeys C03's ordinary message limit.
        encode_answer(&preview)?;
        self.inner.host.authorize_effects(&ctx, &preview)?;
        let challenge = ApprovalChallenge {
            dataset_id: body.dataset_id,
            instance_id: ctx.instance_id,
            client: ctx.authenticated_client,
            session: ctx.session,
            grant_id: ctx.grant_id,
            command_id: body.command_id,
            nonce: uuid::Uuid::new_v4(),
            issued_at: now,
            preview: preview.clone(),
        };
        let mut previews = self
            .inner
            .previews
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?;
        previews.retain(|_, entry| fresh(&entry.challenge, now).is_ok());
        if previews.len() >= MAX_PREVIEWS
            || previews
                .values()
                .fold(retained_bytes, |n, entry| n.saturating_add(entry.bytes))
                > MAX_RETAINED_BYTES
        {
            return Err(EngineError::unavailable());
        }
        self.inner.host.publish_challenge(&challenge)?;
        previews.insert(
            (ctx.session, body.command_id),
            PreviewEntry {
                challenge,
                plan,
                import,
                bytes: retained_bytes,
            },
        );
        Ok(preview)
    }
    /// The planner's plan for `body` at the verified state. Only a
    /// `PublishImport` comes with evidence, and only the evidence it names.
    fn plan(
        &self,
        body: &CommandBodyV1,
        verified: &Verified,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        match (&body.operation, import) {
            (OperationV1::PublishImport(request), Some(evidence)) => evidence.check(request)?,
            (OperationV1::PublishImport(_), None) => {
                return Err(EngineError::refused("staged_batch_digest"));
            }
            (_, Some(_)) => return Err(EngineError::refused("operation")),
            (_, None) => {}
        }
        let plan =
            self.inner
                .planner
                .prepare(body, &verified.state, &verified.trail, import, calendar)?;
        plan.validate_scope()?;
        Ok(plan)
    }
    pub async fn submit(
        &self,
        ctx: RequestContext,
        body: CommandBodyV1,
        auth: AuthorizationEnvelope,
    ) -> Result<CommandResultV1, EngineError> {
        self.authenticate(&ctx, Some(&auth.capability))?;
        if auth
            .capability
            .len()
            .saturating_add(auth.approval.as_ref().map_or(0, String::len))
            > MAX_MESSAGE_BYTES
        {
            return Err(EngineError::refused("authorization"));
        }
        if auth.session != ctx.session || body.dataset_id != self.inner.dataset {
            return Err(error(ErrorClass::Unauthorized));
        }
        internal(&body)?;
        self.inner.host.authorize_command(&ctx, &body)?;
        let digest = command_digest(&body)?;
        let request_bytes = canonical_bytes(&body)?
            .len()
            .saturating_add(auth.capability.len())
            .saturating_add(auth.approval.as_ref().map_or(0, String::len));
        self.reap_finished().await?;
        let mut admissions = self.inner.admissions.lock().await;
        // An identical retry reads history, then the admission ledger, in
        // every health state. Only a new command needs the prefix.
        let store = self.inner.store.read().await;
        if let Some(commit) = store
            .as_ref()
            .ok_or_else(|| error(ErrorClass::Locked))?
            .writer()
            .command_record(body.command_id)
            .await?
        {
            self.authenticate(&ctx, Some(&auth.capability))?;
            self.authorize_commit(&ctx, &commit)?;
            if commit.command_result.digest != digest {
                return Err(EngineError::refused("command_id"));
            }
            return self.reported(commit.command_result);
        }
        drop(store);
        let now = self.authenticate(&ctx, Some(&auth.capability))?;
        self.inner.host.authorize_command(&ctx, &body)?;
        if let Some(entry) = admissions.get(&body.command_id) {
            self.inner.host.authorize_result(&ctx, entry.access())?;
            if entry.digest != digest {
                return Err(EngineError::refused("command_id"));
            }
            return self.reported(entry.status(body.command_id));
        }
        let prefix = self.prefix()?;
        if body.expected_head != prefix.through {
            return Err(error(ErrorClass::StaleBasis));
        }
        if auth.approval.is_none() && !proposes(&body) {
            return Err(error(ErrorClass::Unauthorized));
        }
        let (preview, dropped) = {
            let mut previews = self
                .inner
                .previews
                .lock()
                .map_err(|_| error(ErrorClass::IntegrityFailure))?;
            let key = (ctx.session, body.command_id);
            // The service holds no preview, or dropped an expired one.
            let entry = previews
                .get(&key)
                .ok_or_else(|| error(ErrorClass::StaleBasis))?;
            let c = &entry.challenge;
            let dropped = room(&admissions, entry.bytes.saturating_add(request_bytes))?;
            if c.preview.digest != digest
                || c.preview.expected_head != body.expected_head
                || c.client != ctx.authenticated_client
                || c.grant_id != ctx.grant_id
                || c.instance_id != ctx.instance_id
                || c.dataset_id != body.dataset_id
            {
                return Err(error(ErrorClass::Unauthorized));
            }
            fresh(c, now)?;
            self.inner.host.authorize_effects(&ctx, &c.preview)?;
            self.admit(&ctx, &body, &auth, c, now)?;
            let preview = previews
                .remove(&key)
                .ok_or_else(|| error(ErrorClass::Unauthorized))?;
            (preview, dropped)
        };
        #[cfg(feature = "synthetic-test-fixtures")]
        let control = self
            .inner
            .controls
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?
            .remove(&body.command_id)
            .unwrap_or_else(|| Arc::new(CommitControl::default()));
        #[cfg(not(feature = "synthetic-test-fixtures"))]
        let control = Arc::new(CommitControl::default());
        for id in dropped {
            admissions.remove(&id);
        }
        admissions.insert(
            body.command_id,
            Admission {
                digest,
                actor: ctx.authenticated_client,
                grant_id: ctx.grant_id,
                preview: preview.challenge.preview.clone(),
                control: control.clone(),
                phase: Phase::Queued,
                result: None,
                retained_bytes: preview.bytes.saturating_add(request_bytes),
                finished: None,
            },
        );
        let id = body.command_id;
        let (tx, rx) = oneshot::channel();
        let service = self.clone();
        let job = Job {
            ctx,
            body,
            auth,
            preview,
            control,
        };
        let task = tokio::spawn(async move {
            let _writer = service.inner.serial.lock().await;
            // A panic in the command's work leaves its outcome unknown. The
            // service never aborts this inner task, so every join error is
            // a panic.
            let run = tokio::spawn({
                let service = service.clone();
                async move { service.execute(job).await }
            });
            let result = match run.await {
                Ok(result) => result,
                Err(_) => service
                    .poison()
                    .await
                    .map(|()| status(id, digest, CommandState::ResultUnknown)),
            };
            let mut admissions = service.inner.admissions.lock().await;
            if result
                .as_ref()
                .is_ok_and(|r| r.state == CommandState::Committed)
            {
                // Durable history now owns identity, scope and retry results.
                admissions.remove(&id);
            }
            let finished = next_finished(&admissions);
            if let Some(entry) = admissions.get_mut(&id) {
                entry.phase = if result
                    .as_ref()
                    .is_ok_and(|r| r.state == CommandState::ResultUnknown)
                {
                    Phase::Unknown
                } else {
                    Phase::Settled
                };
                entry.finished = (entry.phase == Phase::Settled).then_some(finished);
                entry.result = result.as_ref().ok().cloned();
                entry.retained_bytes =
                    canonical_bytes(&entry.preview).map_or(MAX_MESSAGE_BYTES, |b| b.len());
            }
            let _ = tx.send(result);
        });
        // No await separates the admission from tracking its task, so a
        // dropped caller cannot leave the task untracked.
        self.inner
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(task);
        drop(admissions);
        #[cfg(feature = "synthetic-test-fixtures")]
        self.inner.admitted.notify_waiters();
        match rx.await {
            Ok(result) => self.reported(result?),
            Err(_) => self.reported(status(id, digest, CommandState::ResultUnknown)),
        }
    }
    /// Runs an admitted command. The caller holds the writer lock.
    async fn execute(&self, job: Job) -> Result<CommandResultV1, EngineError> {
        let digest = job.preview.challenge.preview.digest;
        {
            let mut admissions = self.inner.admissions.lock().await;
            let entry = admissions
                .get_mut(&job.body.command_id)
                .ok_or_else(|| error(ErrorClass::IntegrityFailure))?;
            if entry.phase == Phase::Settled {
                return Ok(entry.status(job.body.command_id));
            }
            entry.phase = Phase::Running;
        }
        let now = self.authenticate(&job.ctx, Some(&job.auth.capability))?;
        self.inner.host.authorize_command(&job.ctx, &job.body)?;
        fresh(&job.preview.challenge, now)?;
        self.inner
            .host
            .authorize_effects(&job.ctx, &job.preview.challenge.preview)?;
        self.admit(&job.ctx, &job.body, &job.auth, &job.preview.challenge, now)?;
        let prefix = self.prefix()?;
        if job.body.expected_head != prefix.through {
            return Err(error(ErrorClass::StaleBasis));
        }
        let plan = job.preview.plan;
        // The new legs of the owner's commit, in ID order, start the rule run.
        let mut legs: Vec<LegId> = plan
            .decision_plan
            .records
            .iter()
            .filter_map(|record| match record {
                AuthoritativeRecordV1::FinancialLeg(leg) => Some(leg.id),
                _ => None,
            })
            .collect();
        legs.sort();
        // An import carries the content its records name, and a dataset's
        // setup carries its household zone's bundled TZif bytes.
        let evidence = match job.preview.import {
            Some(import) => import.contents(&plan.decision_plan.records),
            None => calendar::household_tzif(&plan.decision_plan.records),
        };
        let decided = Decided {
            command_id: job.body.command_id,
            digest,
            actor: job.ctx.authenticated_client,
            authority: AuthorityKind::Owner,
            grant_id: Some(job.ctx.grant_id),
            recorded: now,
        };
        let mut result = self
            .commit(prefix, plan, evidence, decided, job.control)
            .await?;
        if result.state == CommandState::Committed && !legs.is_empty() {
            result.rule_runs = self
                .run_rules(job.body.command_id, job.ctx.authenticated_client, &legs)
                .await;
        }
        Ok(result)
    }
    /// Commits `plan` at `prefix` under the decision `decided` describes.
    /// The caller holds the writer lock. A refused commit leaves history as
    /// it was, and an unknown outcome poisons the service and answers
    /// `ResultUnknown`.
    async fn commit(
        &self,
        prefix: AccountingPrefixV1,
        plan: CommandPlan,
        evidence: Vec<EvidenceContent>,
        decided: Decided,
        control: Arc<CommitControl>,
    ) -> Result<CommandResultV1, EngineError> {
        let result = CommandResultV1 {
            command_id: decided.command_id,
            digest: decided.digest,
            state: CommandState::Committed,
            commit: None,
            effects: plan.effects,
            // History stores no health and no rule runs; each answer
            // reports them.
            health: vec![],
            rule_runs: vec![],
        };
        let decision = DecisionEnvelopeV1 {
            id: plan.decision_id,
            commit: CommitSeq(
                prefix
                    .through
                    .0
                    .checked_add(1)
                    .ok_or_else(EngineError::precision)?,
            ),
            item_position: u32::try_from(
                plan.decision_plan
                    .records
                    .len()
                    .checked_add(1)
                    .ok_or_else(EngineError::precision)?,
            )
            .map_err(|_| EngineError::precision())?,
            decision_type: plan.approval_scope.operation,
            schema_version: 1,
            actor: decided.actor,
            authority: decided.authority,
            grant_id: decided.grant_id,
            command_id: decided.command_id,
            command_digest: decided.digest,
            references: vec![],
            recorded_time: RecordedInstant(decided.recorded),
            adopted_result: result.effects.records.clone(),
            policy: plan.policy,
            corrections: vec![],
            supersedes: vec![],
        };
        // A command that changes the agent grant revokes the sessions bound
        // with the old one whatever its outcome; the bridge reconnects.
        let regrants = (plan.decision_plan.records.iter())
            .any(|record| matches!(record, AuthoritativeRecordV1::AgentAccess(_)));
        let store = self.inner.store.read().await;
        let writer = store
            .as_ref()
            .ok_or_else(|| error(ErrorClass::Locked))?
            .writer();
        self.finish_step(writer).await?;
        // The writer freezes the plan again at the projection of `prefix`,
        // and replay's checks move the projection over the commit before
        // COMMIT, so previews wait for the outcome.
        let mut projection = self.write_projection().await;
        self.current(&projection)?;
        let verified = projection
            .as_mut()
            .ok_or_else(|| error(ErrorClass::IncompleteBasis))?;
        let retained = crate::replay::Retained::read(
            &writer.retained_history(),
            prefix.through,
            &evidence,
            &plan.decision_plan.records,
            &verified.state,
        )
        .await
        .map_err(refused)?;
        let mut basis = Basis {
            verified,
            retained,
            checked: false,
        };
        let outcome = writer
            .commit(
                &mut basis,
                PreparedCommit {
                    evidence,
                    decision_plan: plan.decision_plan,
                    frozen_batch: plan.frozen_batch,
                    prior_head: prefix.through,
                    result,
                    decisions: vec![decision],
                    manifest_id: plan.manifest_id,
                    control,
                },
            )
            .await;
        let checked = basis.checked;
        // The projection stays locked until this returns, so no bind reads
        // the new grant before the revocation.
        if regrants {
            self.inner.host.revoke_agent_sessions();
        }
        // The tip a snapshot of the projection would end at, when this
        // commit takes the record count to or past a multiple of `EVERY`.
        let (answer, snapshot) = {
            let mut meta = self
                .inner
                .meta
                .lock()
                .map_err(|_| error(ErrorClass::IntegrityFailure))?;
            match outcome {
                Ok(receipt) => {
                    // The projection already stands at this commit, so the
                    // next command or query needs no replay.
                    meta.prefix = Some(AccountingPrefixV1 {
                        through: receipt.commit,
                        domain_digest: receipt.domain_digest,
                        native_head: receipt.native_head,
                    });
                    let before = meta.records;
                    meta.records = before.saturating_add(receipt.records);
                    let snapshot = (crate::snapshot::crosses(before, meta.records)
                        && meta.health() == Health::Healthy)
                        .then_some(receipt.commit);
                    (Ok(receipt.result), snapshot)
                }
                Err(CommitFailure::DefinitelyRolledBack(e)) => {
                    // A check that ran may have moved the projection. History
                    // holds nothing new, so the prefix and health stay, and the
                    // next preview, command or query rebuilds the projection.
                    if checked {
                        *projection = None;
                    }
                    (Err(e), None)
                }
                Err(CommitFailure::OutcomeUnknown(_)) => {
                    meta.prefix = None;
                    *projection = None;
                    meta.poisoned = true;
                    let unknown = status(
                        decided.command_id,
                        decided.digest,
                        CommandState::ResultUnknown,
                    );
                    (Ok(unknown), None)
                }
            }
        };
        if let Some(verified) = projection
            .as_ref()
            .filter(|verified| snapshot == Some(verified.state.through()))
        {
            crate::snapshot::store(writer, self.inner.dataset, verified).await;
        }
        answer
    }
    /// Runs each rule with a current version, in rule ID order, on `legs`,
    /// the new legs of owner command `owner`, which `actor` submitted. Each
    /// rule commits its adoption against the state after the previous one.
    /// The run stops at the first rule that fails. The caller holds the
    /// writer lock.
    async fn run_rules(&self, owner: CommandId, actor: ClientId, legs: &[LegId]) -> Vec<RuleRunV1> {
        let rules = self
            .with_verified_projection(|verified| RuleEvaluator::rules(&verified.state))
            .await;
        let mut runs = Vec::new();
        for rule in rules.unwrap_or_default() {
            let mut run = RuleRunV1 {
                rule,
                command_id: None,
                commit: None,
                adopted: vec![],
                proposals: vec![],
                error: None,
            };
            if let Err(e) = self.run_rule(owner, actor, legs, &mut run).await {
                run.error = Some(e.class);
            }
            let stop = run.error.is_some();
            runs.push(run);
            if stop {
                break;
            }
        }
        runs
    }
    /// Plans `run`'s rule on `legs` and commits a plan that adopts any
    /// value, under the rule's standing grants and `actor`'s name.
    async fn run_rule(
        &self,
        owner: CommandId,
        actor: ClientId,
        legs: &[LegId],
        run: &mut RuleRunV1,
    ) -> Result<(), EngineError> {
        let prefix = self.prefix()?;
        let body = CommandBodyV1 {
            protocol_version: ProtocolVersion,
            dataset_id: self.inner.dataset,
            command_id: rule_command(owner, run.rule)?,
            expected_head: prefix.through,
            operation: OperationV1::AdoptRuleValues(RuleAdoptionRequestV1 {
                rule: run.rule,
                legs: legs.to_vec(),
            }),
        };
        let digest = command_digest(&body)?;
        let plan = self
            .with_verified_projection(|verified| self.plan(&body, verified, None, None))
            .await??;
        held(&plan, &prefix)?;
        run.proposals = plan.proposals.clone();
        if plan.decision_plan.records.is_empty() {
            return Ok(());
        }
        let mut adopted: Vec<LegId> = plan
            .decision_plan
            .records
            .iter()
            .filter_map(|record| match record {
                AuthoritativeRecordV1::OrganizationAssignment(a) => Some(&a.legs),
                _ => None,
            })
            .flatten()
            .copied()
            .collect();
        adopted.sort();
        let decided = Decided {
            command_id: body.command_id,
            digest,
            actor,
            authority: AuthorityKind::StandingRule,
            grant_id: None,
            recorded: self.inner.clock.now(),
        };
        let control = Arc::new(CommitControl::default());
        let result = self.commit(prefix, plan, vec![], decided, control).await?;
        if result.state != CommandState::Committed {
            return Err(error(ErrorClass::ResultUnknown));
        }
        run.command_id = Some(body.command_id);
        run.commit = result.commit;
        run.adopted = adopted;
        Ok(())
    }
    pub async fn command_result(
        &self,
        ctx: RequestContext,
        id: CommandId,
        digest: Digest,
    ) -> Result<CommandResultV1, EngineError> {
        self.authenticate(&ctx, None)?;
        let admissions = self.inner.admissions.lock().await;
        self.authenticate(&ctx, None)?;
        // Read once, before the lookup: a recovery that publishes after this
        // read must not turn a missed row into absence.
        let audited = self.prefix().is_ok();
        if let Some(commit) = self.committed(&ctx, id).await? {
            if commit.command_result.digest != digest {
                return Err(EngineError::refused("digest"));
            }
            return self.reported(commit.command_result);
        }
        if let Some(entry) = admissions.get(&id) {
            self.inner.host.authorize_result(&ctx, entry.access())?;
            if entry.digest != digest {
                return Err(EngineError::refused("digest"));
            }
            return self.reported(entry.status(id));
        }
        self.missing(&ctx, id, digest, audited)
    }
    /// Cancels `id` when it has not committed. A command the service never
    /// saw answers `digest`, the digest the caller named.
    pub async fn cancel(
        &self,
        ctx: RequestContext,
        id: CommandId,
        digest: Digest,
    ) -> Result<CommandResultV1, EngineError> {
        self.authenticate(&ctx, None)?;
        let mut admissions = self.inner.admissions.lock().await;
        self.authenticate(&ctx, None)?;
        // Read once, as `command_result` does.
        let audited = self.prefix().is_ok();
        if let Some(commit) = self.committed(&ctx, id).await? {
            return self.reported(commit.command_result);
        }
        if let Some(entry) = admissions.get_mut(&id) {
            self.inner.host.authorize_result(&ctx, entry.access())?;
            if entry.phase == Phase::Queued {
                entry.phase = Phase::Settled;
            }
            entry.control.request_cancel();
            return self.reported(entry.status(id));
        }
        self.missing(&ctx, id, digest, audited)
    }
    /// The durable commit of `id`, digest-checked by storage, once the
    /// caller may see it. History answers in every health state.
    async fn committed(
        &self,
        ctx: &RequestContext,
        id: CommandId,
    ) -> Result<Option<DomainCommitV1>, EngineError> {
        let commit = self
            .inner
            .store
            .read()
            .await
            .as_ref()
            .ok_or_else(|| error(ErrorClass::Locked))?
            .writer()
            .command_record(id)
            .await?;
        self.authenticate(ctx, None)?;
        if let Some(commit) = &commit {
            self.authorize_commit(ctx, commit)?;
        }
        Ok(commit)
    }
    /// Admits `ctx` to `commit`'s result. A committed organization proposal
    /// also needs a read scope that covers every account its legs are on.
    fn authorize_commit(
        &self,
        ctx: &RequestContext,
        commit: &DomainCommitV1,
    ) -> Result<(), EngineError> {
        self.inner
            .host
            .authorize_result(ctx, ResultAccess::Committed(commit))?;
        let proposal = (commit.records.iter())
            .any(|record| matches!(record, AuthoritativeRecordV1::OrganizationProposal(_)));
        if proposal {
            let scope = self.inner.host.read_scope(ctx)?;
            covers(&scope, &commit.command_result.effects.accounts)?;
        }
        Ok(())
    }
    /// Admits the challenge `c` for `body`: with the host's record of its
    /// approval, or, for an organization proposal, which needs none, with a
    /// read scope that still covers every account its preview names.
    fn admit(
        &self,
        ctx: &RequestContext,
        body: &CommandBodyV1,
        auth: &AuthorizationEnvelope,
        c: &ApprovalChallenge,
        now: OffsetDateTime,
    ) -> Result<(), EngineError> {
        if proposes(body) {
            let scope = self.inner.host.read_scope(ctx)?;
            return covers(&scope, &c.preview.effects.accounts);
        }
        self.inner.host.verify_approval(ctx, auth, c, now)
    }
    /// The status of a command that neither history nor admission holds.
    /// Only a prefix audited before the lookup makes it absent.
    fn missing(
        &self,
        ctx: &RequestContext,
        id: CommandId,
        digest: Digest,
        audited: bool,
    ) -> Result<CommandResultV1, EngineError> {
        self.inner
            .host
            .authorize_result(ctx, ResultAccess::Missing)?;
        self.reported(status(
            id,
            digest,
            if audited {
                CommandState::DefinitelyNotCommitted
            } else {
                CommandState::ResultUnknown
            },
        ))
    }
    /// `result` with the service's health now.
    fn reported(&self, mut result: CommandResultV1) -> Result<CommandResultV1, EngineError> {
        result.health = vec![self.replay_health()?];
        Ok(result)
    }
    pub async fn query(
        &self,
        ctx: RequestContext,
        query: QueryV1,
    ) -> Result<QueryResponseV1, EngineError> {
        self.authenticate(&ctx, None)?;
        self.inner.host.authorize_query(&ctx, &query)?;
        canonical_bytes(&query)?;
        if query.basis().dataset_id != self.inner.dataset {
            return Err(error(ErrorClass::Unauthorized));
        }
        let _writer = self.inner.serial.lock().await;
        self.authenticate(&ctx, None)?;
        self.inner.host.authorize_query(&ctx, &query)?;
        let scope = self.inner.host.read_scope(&ctx)?;
        if scope != ReadScope::Every && !account_scoped(&query) {
            return Err(error(ErrorClass::Unauthorized));
        }
        // A forecast restores calendars, which have no basis without a
        // verified prefix.
        let prefix = match &query {
            QueryV1::RunForecast(_) | QueryV1::CompareForecast(_) => self.basis()?,
            _ => self.prefix()?,
        };
        let basis = query.basis().through_commit;
        // A basis past the head names a commit the service has not processed.
        if basis.0 > prefix.through.0 {
            return Err(error(ErrorClass::StaleBasis));
        }
        // A detached planner head label cannot activate an unverified shadow.
        {
            let store = self.inner.store.read().await;
            let writer = store
                .as_ref()
                .ok_or_else(|| error(ErrorClass::Locked))?
                .writer();
            self.finish_step(writer).await?;
        }
        // A comparison runs the saved run's request again at the query's
        // basis. A run saved at the basis is saved at the head.
        let request = match &query {
            QueryV1::RunForecast(request) => Some(request.clone()),
            QueryV1::CompareForecast(compare) => {
                let saved =
                    (self.with_verified_projection(|v| saved_run(&v.state, compare.run))).await??;
                Some(ForecastRequestV1 {
                    basis: compare.basis.clone(),
                    ..saved.request
                })
            }
            _ => None,
        };
        let calendars = match &request {
            Some(request) => self.forecast_calendars(request).await?,
            None => vec![],
        };
        let answer = |state: &DomainState, trail: &AuditTrail| {
            let planner = &self.inner.planner;
            let Some(request) = &request else {
                return planner.query(&query, &scope, state, trail);
            };
            let saved = match &query {
                QueryV1::CompareForecast(compare) => Some(saved_run(state, compare.run)?),
                _ => None,
            };
            let mut response = planner.forecast(request, state, trail, &calendars)?;
            if let Some(saved) = saved {
                let QueryOutputV1::Forecast(current) = &response.output else {
                    return Err(error(ErrorClass::IntegrityFailure));
                };
                let mut comparison = ForecastEngine::compare(&saved, current)?;
                // The request names the saved revisions, so a later revision
                // that skips or retires an occurrence leaves its consumption
                // in the run. Such an occurrence is not active. A remapped
                // occurrence keeps its status, because its consumption
                // follows the remap.
                let active = crate::replay::active_keys(state);
                for row in &mut comparison.occurrences {
                    if active(&row.occurrence)?.is_none() {
                        row.status = OccurrenceStatusV1::NotActive;
                    }
                }
                response.output = QueryOutputV1::ForecastComparison(comparison);
            }
            Ok(response)
        };
        let mut response = self
            .with_verified_projection(|verified| at_basis(verified, basis, answer))
            .await??;
        if response.processed_head != basis || response.basis != *query.basis() {
            return Err(error(ErrorClass::IntegrityFailure));
        }
        // The service's health, never the planner's claim.
        response.health = vec![self.replay_health()?];
        // The response names the head it was answered at, so an earlier
        // basis marks the answer as historical.
        response.processed_head = prefix.through;
        encode_answer(&response)?;
        Ok(response)
    }
    /// The scope the owner's current agent grant names at the verified
    /// head, which a session bound with `Agent` holds.
    pub async fn agent_scope(&self) -> Result<crate::SessionScopeV1, EngineError> {
        self.catch_up().await?;
        let grant = |verified: &Verified| AgentAccessEngine::current(&verified.state).cloned();
        let grant = self.with_verified_projection(grant).await?;
        Ok(crate::SessionScopeV1::agent(grant.as_ref()))
    }
    /// Answers a `Directory` (C03) from the state at the head, or at the
    /// commit `page_cursor` records, so a commit between pages moves no
    /// page. A cursor that does not decode, that another listing issued or
    /// whose commit is past the head is refused on `page_cursor`.
    pub async fn directory(
        &self,
        ctx: RequestContext,
        request: DirectoryRequestV1,
    ) -> Result<DirectoryV1, EngineError> {
        self.authenticate(&ctx, None)?;
        self.inner.host.authorize_directory(&ctx)?;
        let scope = self.inner.host.read_scope(&ctx)?;
        let visible = match &scope {
            ReadScope::Every => None,
            ReadScope::Accounts(accounts) => Some(accounts),
        };
        let cursor = request.page_cursor.as_deref();
        let commit = cursor
            .map(|cursor| Pager::basis_of(Listing::Directory, cursor))
            .transpose()?;
        self.catch_up().await?;
        self.basis()?;
        let read = |verified: &Verified| {
            let head = verified.state.through();
            let through = commit.unwrap_or(head);
            if through.0 > head.0 {
                return Err(EngineError::refused("page_cursor"));
            }
            at_basis(verified, through, |state, _| {
                let (entries, next_cursor) = DirectoryEngine::page(state, cursor, visible)?;
                Ok(DirectoryV1 {
                    dataset_id: self.inner.dataset,
                    processed_head: head,
                    through_commit: through,
                    query_semantics_version: QUERY_SEMANTICS_VERSION,
                    selection_policy_version: SELECTION_POLICY_VERSION,
                    unit_catalog_version: DirectoryEngine::unit_catalog_version(state),
                    health: vec![],
                    entries,
                    next_cursor,
                })
            })
        };
        let mut directory = self.with_verified_projection(read).await??;
        directory.health = vec![self.replay_health()?];
        encode_answer(&directory)?;
        Ok(directory)
    }
    /// Answers one C13 host maintenance request. `Export` writes a full
    /// archive at the head its basis names, and `Verify` replays an archive
    /// file; both need the host's recovery key and answer `Locked` without
    /// one. `Rebuild` compares the projection with full replay and never
    /// reads the key. Migration answers `UnsupportedVersion`. Any refusal
    /// answers `Error`.
    pub async fn maintain(
        &self,
        ctx: RequestContext,
        request: MaintenanceRequestV1,
        key: Option<&RecoveryKey>,
    ) -> MaintenanceResponseV1 {
        if let Err(refusal) = self.authenticate(&ctx, None) {
            return MaintenanceResponseV1::Error(refusal);
        }
        let answer = match (request, key) {
            (MaintenanceRequestV1::Rebuild(rebuild), _) => self
                .rebuild(rebuild.dataset_id)
                .await
                .map(MaintenanceResponseV1::Rebuilt),
            (MaintenanceRequestV1::Migrate(_), _) => Err(EngineError::version()),
            (request, Some(key)) => self
                .archive(&ctx, request, key)
                .await
                .map(|report| MaintenanceResponseV1::Archive(report.into())),
            (_, None) => Err(error(ErrorClass::Locked)),
        };
        answer.unwrap_or_else(MaintenanceResponseV1::Error)
    }
    async fn archive(
        &self,
        ctx: &RequestContext,
        request: MaintenanceRequestV1,
        key: &RecoveryKey,
    ) -> Result<ArchiveReport, EngineError> {
        match request {
            MaintenanceRequestV1::Export(export) => {
                if export.basis.dataset_id != self.inner.dataset {
                    return Err(error(ErrorClass::Unauthorized));
                }
                // The writer lock keeps the head where the basis names it.
                let _writer = self.inner.serial.lock().await;
                self.authenticate(ctx, None)?;
                if export.basis.through_commit != self.prefix()?.through {
                    return Err(error(ErrorClass::StaleBasis));
                }
                let store = self.inner.store.read().await;
                let store = store.as_ref().ok_or_else(|| error(ErrorClass::Locked))?;
                ArchiveCoordinator::export_full(
                    &store.history(),
                    Path::new(export.destination.as_str()),
                    key,
                    ArchiveLimits::default(),
                )
                .await
            }
            MaintenanceRequestV1::Verify(verify) => {
                let verified =
                    ArchiveCoordinator::verify_full(Path::new(verify.archive.as_str()), key)
                        .await?;
                let report = verified.report().clone();
                verified.close().await;
                Ok(report)
            }
            _ => Err(EngineError::version()),
        }
    }
    /// Replays the whole history into a scratch store under the writer lock,
    /// so commands and queries wait while it runs, and withholds the prefix
    /// as `recover_into` does. It installs the replayed projection whether
    /// or not it matches the one it replaced, and on a mismatch stores a
    /// snapshot of the replayed one in place of the stored snapshot. Damaged
    /// history fails as recovery fails. The rebuild runs in a task the
    /// service owns, so dropping this future does not leave it half done.
    async fn rebuild(&self, dataset_id: DatasetId) -> Result<RebuildReportV1, EngineError> {
        if dataset_id != self.inner.dataset {
            return Err(error(ErrorClass::Unauthorized));
        }
        let scratch = ScratchDirectory::create()?;
        let destination = scratch.store("rebuild.db").await?;
        let service = self.clone();
        tokio::spawn(async move {
            let rebuilt = service.compare(destination).await;
            drop(scratch);
            rebuilt
        })
        .await
        .map_err(|_| error(ErrorClass::ResultUnknown))?
    }
    async fn compare(&self, destination: EncryptedStore) -> Result<RebuildReportV1, EngineError> {
        let _writer = self.inner.serial.lock().await;
        let begun = match self.head_state_hash().await {
            Ok(hash) => (self.begin_recovery(&destination).await).map(|begun| (hash, begun)),
            Err(refusal) => Err(refusal),
        };
        let (prior_state_hash, (empty, prior)) = match begun {
            Ok(begun) => begun,
            Err(refusal) => {
                let _ = destination.close().await;
                return Err(refusal);
            }
        };
        let dataset_id = self.inner.dataset;
        let result = async {
            let store = self.inner.store.read().await;
            let source = store.as_ref().ok_or_else(|| error(ErrorClass::Locked))?;
            let recovered = self.replay(source, &destination, empty).await?;
            let replayed = &recovered.verified;
            let state_hash =
                SnapshotV1::of(dataset_id, &replayed.state, &replayed.trail)?.state_hash;
            if prior_state_hash.is_some_and(|prior| prior != state_hash) {
                crate::snapshot::store(source.writer(), dataset_id, replayed).await;
            }
            let report = RebuildReportV1 {
                dataset_id,
                through: recovered.answer.through,
                journal_hash: recovered.answer.posting_hash,
                domain_hash: recovered.answer.domain_hash,
                state_hash,
                prior_state_hash,
            };
            Ok(recovered.answering(report))
        }
        .await;
        self.finish_recovery(destination, prior, result).await
    }
    /// Await admitted operations, not just the lifetime of their callers.
    /// A finished task that failed leaves its command's outcome unknown.
    async fn reap_finished(&self) -> Result<(), EngineError> {
        let finished: Vec<_> = self
            .inner
            .tasks
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?
            .extract_if(.., |task| task.is_finished())
            .collect();
        let mut failed = false;
        for task in finished {
            failed |= task.await.is_err();
        }
        if failed {
            self.poison().await?;
            return Err(error(ErrorClass::ResultUnknown));
        }
        Ok(())
    }
    /// Awaits every admitted command's task, then reports the first failure.
    pub async fn drain(&self) -> Result<(), EngineError> {
        let tasks = {
            let _admissions = self.inner.admissions.lock().await;
            std::mem::take(
                &mut *self
                    .inner
                    .tasks
                    .lock()
                    .map_err(|_| error(ErrorClass::IntegrityFailure))?,
            )
        };
        let mut outcome = Ok(());
        for task in tasks {
            if task.await.is_err() && outcome.is_ok() {
                outcome = Err(error(ErrorClass::ResultUnknown));
            }
        }
        outcome
    }
    /// The first half of `close`: marks the service closing, revokes its
    /// sessions, cancels a running replay and asks each admitted command to
    /// cancel, then returns without waiting for any of them. A replay that
    /// starts after it answers `Locked`. A lock calls it from another thread
    /// while a call may still run, and a second call does nothing new.
    pub async fn begin_lock(&self) -> Result<(), EngineError> {
        let mut admissions = self.inner.admissions.lock().await;
        {
            let mut meta = self
                .inner
                .meta
                .lock()
                .map_err(|_| error(ErrorClass::IntegrityFailure))?;
            meta.closing = true;
            // A lock does not wait out a long replay; it stops it.
            if meta.recovering {
                self.inner.recovery.cancel();
            }
        }
        self.inner
            .host
            .revoke_sessions(self.inner.dataset, self.inner.instance);
        for entry in admissions.values_mut() {
            if entry.phase == Phase::Queued {
                entry.phase = Phase::Settled;
            }
            entry.control.request_cancel();
        }
        Ok(())
    }
    /// Run `begin_lock`, then resolve the writer boundary, store a replay
    /// snapshot when enough records follow the stored one, and await
    /// encrypted connection shutdown. This never undoes a commit.
    pub async fn close(&self) -> Result<(), EngineError> {
        self.begin_lock().await?;
        self.inner
            .previews
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?
            .clear();
        // A partial file goes with the service; the next open sweeps the
        // completed one.
        *self.inner.staged.lock().await = Default::default();
        self.drain().await?;
        let _writer = self.inner.serial.lock().await;
        if let Some(store) = self.inner.store.write().await.take() {
            self.snapshot_on_close(store.writer()).await;
            store.close().await?;
        }
        Ok(())
    }
    /// Stores a snapshot of the verified projection at the store's tip when
    /// at least `CLOSE_TAIL` records follow the stored snapshot, or the start
    /// of the history when the store holds none. A service without a
    /// verified projection at its tip stores none. The caller holds the
    /// writer lock.
    async fn snapshot_on_close(&self, writer: &Writer) {
        let tip = match self.inner.meta.lock() {
            Ok(meta) if meta.health() == Health::Healthy => meta.prefix.as_ref().map(|p| p.through),
            _ => None,
        };
        let projection = self.inner.projection.read().await;
        let Some(verified) = projection
            .as_ref()
            .filter(|verified| Some(verified.state.through()) == tip)
        else {
            return;
        };
        let tail = match writer.snapshot_through().await {
            Ok(through) => writer.records_after(through.unwrap_or(CommitSeq(0))).await,
            Err(e) => Err(e),
        };
        if tail.is_ok_and(|tail| tail >= crate::snapshot::CLOSE_TAIL) {
            crate::snapshot::store(writer, self.inner.dataset, verified).await;
        }
    }
    /// Synthetic tests only: the exact-current verified projection and its
    /// audit trail, as a replay snapshot would hold them.
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub fn verified_projection_and_trail(
        &self,
    ) -> Result<(DomainState, currents_domain::audit_trail::AuditTrail), EngineError> {
        let projection = self
            .inner
            .projection
            .try_read()
            .map_err(|_| error(ErrorClass::IncompleteBasis))?;
        let verified = self.current(&projection)?;
        Ok((verified.state.clone(), verified.trail.clone()))
    }
    /// Synthetic tests only: the stored replay snapshot's `through`, or
    /// `None` when the store holds none.
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub async fn snapshot_through(&self) -> Result<Option<CommitSeq>, EngineError> {
        self.inner
            .store
            .read()
            .await
            .as_ref()
            .ok_or_else(|| error(ErrorClass::Locked))?
            .writer()
            .snapshot_through()
            .await
    }
    /// Synthetic tests only: stores a snapshot of the exact-current verified
    /// projection now, as a commit that reaches a multiple of 10,000 records
    /// does, so launch tests need no long history.
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub async fn store_snapshot(&self) -> Result<(), EngineError> {
        let _writer = self.inner.serial.lock().await;
        let store = self.inner.store.read().await;
        let writer = store
            .as_ref()
            .ok_or_else(|| error(ErrorClass::Locked))?
            .writer();
        let projection = self.inner.projection.read().await;
        crate::snapshot::store(writer, self.inner.dataset, self.current(&projection)?).await;
        Ok(())
    }
    /// Synthetic tests only: while held, a running recovery waits at each
    /// checkpoint until stepped, released or canceled.
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub fn hold_recovery(&self, hold: bool) {
        self.inner.recovery.set_hold(hold);
    }
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub fn step_recovery(&self) {
        self.inner.recovery.step();
    }
    /// Checkpoints the held recovery has waited at since the hold began.
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub fn recovery_held(&self) -> usize {
        self.inner.recovery.held()
    }
    /// Wakes its waiters each time a command is admitted.
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub fn admitted(&self) -> &tokio::sync::Notify {
        &self.inner.admitted
    }
    #[cfg(feature = "synthetic-test-fixtures")]
    #[doc(hidden)]
    pub fn set_test_control(
        &self,
        id: CommandId,
        control: Arc<CommitControl>,
    ) -> Result<(), EngineError> {
        self.inner
            .controls
            .lock()
            .map_err(|_| error(ErrorClass::IntegrityFailure))?
            .insert(id, control);
        Ok(())
    }
}

/// The projection's write guard. Dropped while a panic unwinds, it drops
/// the projection, so the next reader rebuilds it from history, as after a
/// refused commit.
struct ProjectionWrite<'a>(RwLockWriteGuard<'a, Option<Verified>>);
impl Deref for ProjectionWrite<'_> {
    type Target = Option<Verified>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for ProjectionWrite<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Drop for ProjectionWrite<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            *self.0 = None;
        }
    }
}

pub(crate) mod calendar;

#[cfg(test)]
mod admission_tests;
#[cfg(test)]
mod lookup_tests;
#[cfg(test)]
mod rebuild_tests;
#[cfg(test)]
mod recovery_tests;
