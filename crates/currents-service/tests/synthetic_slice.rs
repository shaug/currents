//! Actual encrypted Service preview/submit qualification. All input is synthetic.
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod data;
use data::KindMut;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
use currents_accounting::AccountingAdapter;
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_domain::organization::OrganizationEngine;
use currents_domain::recognition::RecognitionEngine;
use currents_planning::calendar::CalendarEngine;
use currents_protocol::{
    AuthorizationEnvelope, CommandBodyV1, HistoryQueryV1, OperationV1, PreviewV1, QueryOutputV1,
    QueryResponseV1, QueryV1, RequestContext, canonical_bytes, command_digest,
};
use currents_service as service_api;
use currents_storage::{EncryptedStore, HistoryAppend};
use currents_types::{
    accounting::AccountingIndex,
    errors::{EngineError, ErrorClass, Health, SafeNextAction},
    evidence::{
        CaptureBatch, ImportContext, ImportFormat, ImportRowIds, ParserProfile, SourceIdentityV1,
    },
    ids::{AccountId, CommandId, CommitSeq, DatasetId, Digest, InstanceId, RecordId, UnitId},
    ledger::{AccountClass, DecisionKind, NormalSign, UnitDefinition, UnitKind},
    queries::{
        HistoryFilterV1, HistoryItemV1, HistoryListingV1, HistoryResponseV1, IncompleteBucketV1,
        MissingInputV1,
    },
    recognition::{AccountOriginV1, ControlRoleV1, InternalAccountV1, SourceFacetBindingV1},
    records::AuthoritativeRecordV1,
    results::{
        AccountingIntent, CommandResultV1, CommandState, EffectsV1, MetadataDeclarationV1,
        NativeHead,
    },
    state::DomainState,
    time::{OffsetDateTime, SourceValue},
};
use refusal::refuses;
use service_api::*;
use std::{path::Path, sync::Arc};
use support::Fixture;

struct ScopedHost(Arc<support::Host>);
impl HostGrants for ScopedHost {
    fn revoke_sessions(&self, d: DatasetId, i: InstanceId) {
        self.0.revoke_sessions(d, i);
    }
    fn revoke_agent_sessions(&self) {
        self.0.revoke_agent_sessions();
    }
    fn authenticate(
        &self,
        c: &RequestContext,
        d: DatasetId,
        a: Option<&str>,
        n: OffsetDateTime,
    ) -> Result<(), EngineError> {
        self.0.authenticate(c, d, a, n)
    }
    fn authorize_command(&self, c: &RequestContext, b: &CommandBodyV1) -> Result<(), EngineError> {
        self.0.authorize_command(c, b)
    }
    fn authorize_effects(&self, c: &RequestContext, p: &PreviewV1) -> Result<(), EngineError> {
        self.0.authorize_effects(c, p)
    }
    fn publish_challenge(&self, c: &ApprovalChallenge) -> Result<(), EngineError> {
        self.0.publish_challenge(c)
    }
    fn verify_approval(
        &self,
        c: &RequestContext,
        a: &AuthorizationEnvelope,
        h: &ApprovalChallenge,
        n: OffsetDateTime,
    ) -> Result<(), EngineError> {
        self.0.verify_approval(c, a, h, n)
    }
    fn authorize_result(&self, c: &RequestContext, a: ResultAccess<'_>) -> Result<(), EngineError> {
        self.0.authorize_result(c, a)
    }
    fn authorize_query(&self, c: &RequestContext, q: &QueryV1) -> Result<(), EngineError> {
        let mut guard = q.clone();
        if let QueryV1::QueryHistory(history) = &mut guard {
            history.filter.accounts.clear();
        }
        self.0.authorize_query(c, &guard)?;
        if !matches!(q, QueryV1::QueryHistory(history)
            if history.filter.accounts == vec![data::id::<AccountId>(10)])
        {
            return Err(EngineError {
                class: ErrorClass::Unauthorized,
                affected_scope: vec![],
                field: None,
                next_action: SafeNextAction::Authenticate,
                detail: None,
            });
        }
        Ok(())
    }
    fn read_scope(&self, c: &RequestContext) -> Result<ReadScope, EngineError> {
        self.0.read_scope(c)
    }
    fn authorize_staging(&self, c: &RequestContext) -> Result<(), EngineError> {
        self.0.authorize_staging(c)
    }
    fn authorize_directory(&self, c: &RequestContext) -> Result<(), EngineError> {
        self.0.authorize_directory(c)
    }
}

/// The domain planner, with a synthetic history query beside it.
struct Planner;
impl CommandPlanner for Planner {
    fn prepare(
        &self,
        body: &CommandBodyV1,
        state: &DomainState,
        trail: &currents_domain::audit_trail::AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        DomainPlanner.prepare(body, state, trail, import, calendar)
    }
    fn query(
        &self,
        query: &QueryV1,
        _: &currents_service::ReadScope,
        state: &DomainState,
        _: &currents_domain::audit_trail::AuditTrail,
    ) -> Result<QueryResponseV1, EngineError> {
        // Narrow synthetic current-history projection, not C09 position selection.
        let QueryV1::QueryHistory(HistoryQueryV1 { basis, filter }) = query else {
            return Err(EngineError::version());
        };
        if basis.through_commit != state.through()
            || basis.effective_scope.start.is_some()
            || basis.effective_scope.end.is_some()
            || basis.query_semantics_version != 1
            || basis.selection_policy_version != 1
            || basis.unit_catalog_version != 1
        {
            return Err(EngineError::version());
        }
        RecognitionEngine::audit(state)?;
        let resolver = OrganizationEngine::resolver(state);
        let mut items = Vec::new();
        for record in state.records().values() {
            if let AuthoritativeRecordV1::Recognition(recognition) = record {
                for leg_id in &recognition.leg_ids {
                    let Some(AuthoritativeRecordV1::FinancialLeg(leg)) =
                        state.records().get(&RecordId::from(*leg_id))
                    else {
                        return Err(EngineError::refused("leg_ids").naming(recognition.id));
                    };
                    if !filter.accounts.contains(&leg.account_id) {
                        continue;
                    }
                    items.push(HistoryItemV1 {
                        leg: leg.id,
                        account: leg.account_id,
                        amount: SourceValue::Known(leg.movement),
                        effective: leg.effective.clone(),
                        posting: leg.posting.clone(),
                        organization: vec![],
                        evidence: leg
                            .allocations
                            .iter()
                            .map(|a| a.observation.into())
                            .collect(),
                        values: OrganizationEngine::values(&resolver, leg.id)?,
                    });
                }
            }
        }
        Ok(QueryResponseV1 {
            processed_head: state.through(),
            basis: basis.clone(),
            health: vec![Health::SourcePartial],
            output: QueryOutputV1::History(HistoryResponseV1 {
                basis: basis.clone(),
                items,
                unknown_date_bucket: vec![],
                incomplete_buckets: vec![IncompleteBucketV1 {
                    accounts: filter.accounts.clone(),
                    scope: basis.effective_scope.clone(),
                    missing_inputs: vec![MissingInputV1::UnknownOpening],
                }],
                balances: vec![],
                manual_observations: vec![],
                ownership_effects: vec![],
                next_cursor: None,
            }),
        })
    }
}
async fn open(path: &Path) -> EncryptedStore {
    EncryptedStore::open(path, DatasetKey::new([0x10; 32]), CipherProfileV1)
        .await
        .unwrap()
}
async fn snapshot(store: &EncryptedStore, empty: NativeHead) -> DomainState {
    let tip = store.writer().audited_prefix().await.unwrap();
    let mut state = DomainState::new(AccountingIndex::empty(empty));
    for commit in store.history().read_prefix(tip.through).await.unwrap() {
        let mut bytes = vec![];
        for r in &commit.records {
            if let AuthoritativeRecordV1::FrozenAccountingManifest(m) = r {
                let mut stream = store
                    .history()
                    .stream_content(commit.seq, m.instructions.digest)
                    .await
                    .unwrap();
                while let Some(chunk) = stream.next().await.unwrap() {
                    bytes.extend(chunk);
                }
            }
        }
        let mut projection = state.clone();
        currents_domain::ReplayEngine::apply(&mut projection, &commit).unwrap();
        AccountingAdapter::advance_index(&mut state, &commit, &bytes).unwrap();
        projection.set_accounting(state.accounting().cloned().unwrap());
        RecognitionEngine::audit(&projection).unwrap();
        state = projection;
    }
    state
}
/// Reopens the service with the query-scoped host and checks its full replay
/// against an independent fold of the retained history.
async fn reopen(f: &mut Fixture, path: &Path, empty: NativeHead) -> DomainState {
    f.service.close().await.unwrap();
    let store = open(path).await;
    let state = snapshot(&store, empty).await;
    f.host.reconnect();
    f.service = Service::new(
        store,
        support::id::<DatasetId>(1000),
        support::id::<InstanceId>(999),
        ServiceProfile::Synthetic,
        Arc::new(ScopedHost(f.host.clone())),
        f.planner.clone(),
        f.clock.clone(),
    )
    .await
    .unwrap();
    support::recover_service(&f.service).await;
    let verified = f.service.verified_projection().unwrap();
    assert_eq!(verified.records(), state.records());
    assert_eq!(verified.domain_digest(), state.domain_digest());
    assert_eq!(verified.through(), state.through());
    assert_eq!(
        verified.accounting().unwrap().prefix,
        state.accounting().unwrap().prefix
    );
    assert_eq!(
        verified.accounting().unwrap().recognitions,
        state.accounting().unwrap().recognitions
    );
    verified
}
async fn submit(f: &mut Fixture, n: u128, operation: OperationV1) -> CommandResultV1 {
    let mut body = f.body(n);
    body.expected_head = f.prefix().await.through;
    body.operation = operation;
    let approval = f.approve(&body).await;
    f.service.submit(f.ctx(), body, approval).await.unwrap()
}
/// Publishes `capture` as command `n`.
async fn publish(f: &mut Fixture, n: u128, capture: CaptureBatch) -> CommandResultV1 {
    let evidence = ImportEvidence::new(capture).unwrap();
    let mut body = f.body(n);
    body.expected_head = f.prefix().await.through;
    body.operation = OperationV1::PublishImport(evidence.request());
    let approval = f.approve_import(&body, evidence).await;
    f.service.submit(f.ctx(), body, approval).await.unwrap()
}
async fn bootstrap(path: &Path) -> (Fixture, NativeHead) {
    let f = Fixture::at_path_with_planner(path.to_path_buf(), Arc::new(Planner)).await;
    let empty = f.prefix().await.native_head;
    f.service.close().await.unwrap();
    let store = open(path).await;
    let mut fixture = data::monetary_state();
    let mut records = Vec::new();
    let mut staged = Vec::new();
    for (_, r) in std::mem::take(fixture.records_mut()) {
        match r {
            AuthoritativeRecordV1::Dataset(mut d) => {
                d.id = support::id::<DatasetId>(1000);
                staged.push(support::stage_household_calendar(&store, &mut d, "Etc/UTC").await);
                records.push(AuthoritativeRecordV1::Dataset(d));
            }
            AuthoritativeRecordV1::DatasetPolicy(_)
            | AuthoritativeRecordV1::UnitCatalog(_)
            | AuthoritativeRecordV1::DateConversionPolicy(_) => records.push(r),
            _ => {}
        }
    }
    let units = records
        .iter()
        .filter_map(|r| match r {
            AuthoritativeRecordV1::UnitCatalog(c) => Some(c.units.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    let native_state = DomainState::new(AccountingIndex::empty(empty.clone()));
    let batch = AccountingAdapter::freeze(
        &AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
            accounts: vec![],
            units,
        }),
        &native_state,
    )
    .unwrap();
    staged.push(
        store
            .stage(&AccountingAdapter::instruction_bytes(&batch).unwrap())
            .await
            .unwrap(),
    );
    records.push(AuthoritativeRecordV1::FrozenAccountingManifest(
        AccountingAdapter::manifest(data::id(990), &batch).unwrap(),
    ));
    store
        .writer()
        .synthetic_append(
            HistoryAppend {
                prior_head: CommitSeq(0),
                records,
                decisions: vec![],
                staged,
                result: CommandResultV1 {
                    command_id: support::id::<CommandId>(100_001),
                    digest: Digest([13; 32]),
                    state: CommandState::Committed,
                    commit: None,
                    effects: EffectsV1 {
                        records: vec![],
                        accounts: vec![],
                        amounts: vec![],
                        invalidations: vec![],
                    },
                    health: vec![],
                    rule_runs: vec![],
                },
            },
            AccountingAdapter::prepare_closure(&batch).unwrap(),
            &currents_accounting::ClosureControl::default(),
        )
        .await
        .unwrap();
    store.close().await.unwrap();
    let mut f = f;
    // The reopened service replays genesis.
    reopen(&mut f, path, empty.clone()).await;
    (f, empty)
}

fn capture(n: u32) -> CaptureBatch {
    capture_version(n, "1")
}
fn capture_version(n: u32, version: &str) -> CaptureBatch {
    use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
    let context = ImportContext {
        receipt_id: data::id(n + if version == "1" { 2 } else { 20_000 }),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: data::id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: vec![ImportRowIds {
            observation: data::id(n),
            product: data::id(n + if version == "1" { 1 } else { 10_000 }),
            facet: data::id(900),
        }],
    };
    let bytes = match n {
        200 => include_bytes!("../../../fixtures/journeys/s1/authorization.csv").as_slice(),
        210 => include_bytes!("../../../fixtures/journeys/s1/posted.csv").as_slice(),
        220 => include_bytes!("../../../fixtures/journeys/s1/enrichment.csv").as_slice(),
        _ => panic!("unsupported synthetic stage"),
    }
    .to_vec();
    FileParser::parse(
        BoundedEvidence::new("pending.csv", bytes, context).unwrap(),
        ParserProfile {
            format: ImportFormat::SyntheticCsv,
            parser_version: version.into(),
            unit: UnitDefinition {
                id: data::id::<UnitId>(1),
                exponent: 2,
                native_code: "USD".into(),
                kind: UnitKind::Currency,
            },
        },
    )
    .unwrap()
}
#[tokio::test]
async fn cur_014_1_import_retains_real_parsed_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slice.db");
    let (mut f, _) = bootstrap(&path).await;
    let result = publish(&mut f, 120, capture(200)).await;
    assert_eq!(result.state, CommandState::Committed);
    f.assert_decided(support::id(120), DecisionKind::Interpretation, None);
    f.service.close().await.unwrap();
}

async fn import_stage(f: &mut Fixture, path: &Path, empty: &NativeHead, n: u32) {
    let evidence = ImportEvidence::new(capture(n)).unwrap();
    let before = f.prefix().await.native_head;
    let mut body = f.body(10_000 + u128::from(n));
    body.expected_head = f.prefix().await.through;
    body.operation = OperationV1::PublishImport(evidence.request());
    let mut wrong = body.clone();
    if let OperationV1::PublishImport(ref mut r) = wrong.operation {
        r.staged_batch_digest = Digest([99; 32]);
    }
    refuses(
        f.service
            .preview_import(f.ctx(), wrong, evidence.clone())
            .await
            .map(drop),
        "staged_batch_digest",
    );
    let approval = f.approve_import(&body, evidence).await;
    let result = f
        .service
        .submit(f.ctx(), body.clone(), approval)
        .await
        .unwrap();
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(
        f.prefix().await.native_head,
        before,
        "import must not recognize money"
    );
    let state = reopen(f, path, empty.clone()).await;
    assert!(state.records().contains_key(&data::id(n + 2)));
    // Retry old expected_head after reopen without another approval.
    assert_eq!(
        f.service.submit(f.ctx(), body, f.auth(None)).await.unwrap(),
        result
    );
}
async fn setup_accounts(f: &mut Fixture) {
    submit(f, 120, OperationV1::SetAccountCatalog(data::catalog())).await;
    let mut r = data::catalog();
    r.revision_id = data::id(32);
    r.catalog.component_id = data::id(31);
    r.catalog.account_id = data::id::<AccountId>(30);
    r.ownership.account_id = r.catalog.account_id;
    r.catalog.account_class = AccountClass::Expense;
    r.catalog.normal_sign = NormalSign::Debit;
    r.origin = AccountOriginV1::Internal(InternalAccountV1 {
        role: ControlRoleV1::ExpenseFlow,
        created_at: data::date("2026-01-01"),
    });
    submit(f, 130, OperationV1::SetAccountCatalog(r)).await;
}
fn binding(n: u32) -> SourceFacetBindingV1 {
    let c = capture(n);
    let facet = &c.products[0].product.facets[0];
    let SourceValue::Known(amount) = facet.amount else {
        panic!("synthetic amount")
    };
    SourceFacetBindingV1 {
        observation: c.observations[0].id,
        parse_product: c.products[0].id,
        facet: facet.lineage_key,
        amount,
    }
}
fn history_query(f: &Fixture, through: CommitSeq) -> QueryV1 {
    let basis = f.basis(through);
    QueryV1::QueryHistory(HistoryQueryV1 {
        filter: HistoryFilterV1 {
            listing: HistoryListingV1::Legs,
            accounts: vec![data::id::<AccountId>(10)],
            components: vec![],
            parties: vec![],
            categories: vec![],
            tags: vec![],
            dates: basis.effective_scope.clone(),
            page_cursor: None,
        },
        basis,
    })
}
#[tokio::test]
async fn cur_014_1_slice_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slice.db");
    let (mut f, empty) = bootstrap(&path).await;
    setup_accounts(&mut f).await;
    import_stage(&mut f, &path, &empty, 200).await;
    let before = f.prefix().await.native_head;
    submit(
        &mut f,
        300,
        OperationV1::AdoptActivity(data::pending(binding(200), 300)),
    )
    .await;
    assert_eq!(f.prefix().await.native_head, before);
    let state = f.state();
    assert_eq!(RecognitionEngine::pending(&state).unwrap().len(), 1);
    import_stage(&mut f, &path, &empty, 210).await;
    let mut posted = data::posted(binding(210), 400, 30);
    posted.movement_mut().prior_pending = Some(data::id(300));
    let mut body = f.body(400);
    body.expected_head = f.prefix().await.through;
    body.operation = OperationV1::AdoptActivity(posted);
    let approval = f.approve(&body).await;
    let result = f
        .service
        .submit(f.ctx(), body.clone(), approval)
        .await
        .unwrap();
    let state = f.state();
    assert!(RecognitionEngine::pending(&state).unwrap().is_empty());
    assert_eq!(
        f.service
            .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap(),
        result
    );
    assert_eq!(
        f.service
            .submit(f.ctx(), body.clone(), f.auth(None))
            .await
            .unwrap(),
        result
    );
    let q = history_query(&f, f.prefix().await.through);
    let answer = f.service.query(f.ctx(), q.clone()).await.unwrap();
    let QueryOutputV1::History(h) = answer.output else {
        panic!("history")
    };
    assert_eq!(h.items.len(), 1);
    assert_eq!(h.items[0].amount, SourceValue::Known(data::amount(-96)));
    assert!(!h.incomplete_buckets.is_empty());
    let mut unauthorized = q;
    if let QueryV1::QueryHistory(history) = &mut unauthorized {
        history.filter.accounts.push(data::id::<AccountId>(30));
    }
    refuses(
        f.service.query(f.ctx(), unauthorized).await.map(drop),
        ErrorClass::Unauthorized,
    );
    import_stage(&mut f, &path, &empty, 220).await;
    let state = f.state();
    assert_eq!(state.accounting().unwrap().recognitions.len(), 1);
    f.service.close().await.unwrap();
    let store = open(&path).await;
    let tip = store.writer().audited_prefix().await.unwrap();
    let commits = store.history().read_prefix(tip.through).await.unwrap();
    assert_eq!(
        commits
            .iter()
            .filter(|c| c.command_result.command_id == body.command_id)
            .count(),
        1
    );
    for n in [200, 210, 220] {
        let capture = capture(n);
        let commit=commits.iter().find(|c|c.records.iter().any(|r|matches!(r,AuthoritativeRecordV1::ImportReceipt(v) if v.id==capture.receipt.id))).unwrap();
        for content in capture.contents {
            let mut stream = store
                .history()
                .stream_content(commit.seq, content.digest)
                .await
                .unwrap();
            let mut bytes = vec![];
            while let Some(chunk) = stream.next().await.unwrap() {
                bytes.extend(chunk);
            }
            assert_eq!(bytes, content.bytes);
        }
    }
    let expected = store.history().replay_evidence().await.unwrap();
    let report =
        ReplayCoordinator::rebuild(store.history(), open(&dir.path().join("replayed.db")).await)
            .await
            .unwrap();
    assert!(expected.native_leaf_hash.is_some());
    assert!(expected.matches(&report));
    assert!(report.problems.is_empty());
    store.close().await.unwrap();
}
#[tokio::test]
async fn cur_014_3_synthetic_enforcement() {
    let f = Fixture::new().await;
    refuses(f.production().await.map(drop), ErrorClass::Unauthorized);
    f.service.close().await.unwrap();
}

async fn ready_post(path: &Path) -> (Fixture, NativeHead, CommandBodyV1) {
    let (mut f, empty) = bootstrap(path).await;
    setup_accounts(&mut f).await;
    import_stage(&mut f, path, &empty, 200).await;
    submit(
        &mut f,
        300,
        OperationV1::AdoptActivity(data::pending(binding(200), 300)),
    )
    .await;
    import_stage(&mut f, path, &empty, 210).await;
    let mut posted = data::posted(binding(210), 400, 30);
    posted.movement_mut().prior_pending = Some(data::id(300));
    let mut body = f.body(400);
    body.expected_head = f.prefix().await.through;
    body.operation = OperationV1::AdoptActivity(posted);
    (f, empty, body)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_014_2_slice_fault() {
    use currents_accounting::test_fixtures::{self, ClosureFault};
    if let Some(path) = std::env::var_os("CUR014_CRASH_PATH") {
        let path = std::path::PathBuf::from(path);
        let empty: NativeHead =
            serde_json::from_slice(&std::fs::read(path.with_extension("empty")).unwrap()).unwrap();
        let body: CommandBodyV1 =
            serde_json::from_slice(&std::fs::read(path.with_extension("body")).unwrap()).unwrap();
        let mut f = Fixture::at_path_with_planner(path.clone(), Arc::new(Planner)).await;
        reopen(&mut f, &path, empty).await;
        if std::env::var("CUR014_CRASH_PHASE").unwrap() == "before" {
            let control = Arc::new(test_fixtures::fault_control(
                ClosureFault::PauseBeforeCommit,
            ));
            f.service
                .set_test_control(body.command_id, control.clone())
                .unwrap();
            let _task = f.spawn(&body).await;
            support::wait_paused(&control).await;
            assert!(control.completed_operations() > 0);
            assert!(!control.commit_submitted());
        } else {
            let approval = f.approve(&body).await;
            let result = f.service.submit(f.ctx(), body, approval).await.unwrap();
            assert_eq!(result.state, CommandState::Committed);
        }
        std::fs::write(path.with_extension("boundary"), b"reached").unwrap();
        std::future::pending::<()>().await;
        return;
    }
    for phase in ["before", "after"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crash.db");
        let (mut f, empty, body) = ready_post(&path).await;
        let before = f.prefix().await;
        f.service.close().await.unwrap();
        std::fs::write(
            path.with_extension("empty"),
            serde_json::to_vec(&empty).unwrap(),
        )
        .unwrap();
        std::fs::write(path.with_extension("body"), canonical_bytes(&body).unwrap()).unwrap();
        let log = std::fs::File::create(dir.path().join("child.log")).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "cur_014_2_slice_fault", "--nocapture"])
            .env("CUR014_CRASH_PATH", &path)
            .env("CUR014_CRASH_PHASE", phase)
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let reached = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            while !path.with_extension("boundary").exists() {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "crash child exited before boundary: {}",
                    std::fs::read_to_string(dir.path().join("child.log")).unwrap()
                );
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        if reached.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "crash boundary timeout: {}",
                std::fs::read_to_string(dir.path().join("child.log")).unwrap()
            );
        }
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        // The child committed to the file, so only a reopen sees its result.
        let state = reopen(&mut f, &path, empty.clone()).await;
        let status = f
            .service
            .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap();
        assert_eq!(
            status.state,
            if phase == "before" {
                CommandState::DefinitelyNotCommitted
            } else {
                CommandState::Committed
            }
        );
        assert_eq!(
            state.accounting().unwrap().recognitions.len(),
            usize::from(phase == "after")
        );
        if phase == "before" {
            assert_eq!(f.prefix().await, before);
        }
        let auth = if phase == "before" {
            f.approve(&body).await
        } else {
            f.auth(None)
        };
        let result = f.service.submit(f.ctx(), body.clone(), auth).await.unwrap();
        assert_eq!(result.state, CommandState::Committed);
        let q = history_query(&f, f.prefix().await.through);
        let QueryOutputV1::History(h) = f.service.query(f.ctx(), q).await.unwrap().output else {
            panic!("history")
        };
        assert_eq!(h.items.len(), 1);
        assert_eq!(h.items[0].amount, SourceValue::Known(data::amount(-96)));
        assert_eq!(
            f.service.submit(f.ctx(), body, f.auth(None)).await.unwrap(),
            result
        );
        f.service.close().await.unwrap();
    }
    // Lost caller/acknowledgment is distinct from a killed process.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lost.db");
    let (mut f, empty, body) = ready_post(&path).await;
    let control = Arc::new(test_fixtures::fault_control(
        ClosureFault::LostCommitAcknowledgment,
    ));
    f.service
        .set_test_control(body.command_id, control.clone())
        .unwrap();
    let caller = f.spawn(&body).await;
    support::wait_paused(&control).await;
    caller.abort();
    test_fixtures::release_control(&control);
    f.service.drain().await.unwrap();
    reopen(&mut f, &path, empty).await;
    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.auth(None))
        .await
        .unwrap();
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(
        f.service
            .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap(),
        result
    );
    let mut changed = body;
    changed.expected_head.0 += 1;
    refuses(
        f.service
            .submit(f.ctx(), changed, f.auth(None))
            .await
            .map(drop),
        "command_id",
    );
    f.service.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cur_014_2_import_rejection_and_cancel() {
    use currents_accounting::test_fixtures::{self, ClosureFault};
    let first = capture(200);
    let second = capture_version(200, "2");
    assert_eq!(first.contents[0].digest, second.contents[0].digest);
    assert_ne!(
        ImportEvidence::new(first.clone())
            .unwrap()
            .request()
            .staged_batch_digest,
        ImportEvidence::new(second)
            .unwrap()
            .request()
            .staged_batch_digest,
        "raw file digest is not batch identity"
    );
    let mut bad = first.clone();
    bad.contents[0].bytes.push(0);
    refuses(ImportEvidence::new(bad).map(drop), "contents");
    let mut missing = first.clone();
    missing.contents.pop();
    refuses(ImportEvidence::new(missing).map(drop), "contents");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("canceled.db");
    let (mut f, empty) = bootstrap(&path).await;
    let evidence = ImportEvidence::new(first.clone()).unwrap();
    let mut unrelated = f.body(500);
    unrelated.expected_head = f.prefix().await.through;
    unrelated.operation = OperationV1::SetAccountCatalog(data::catalog());
    refuses(
        f.service
            .preview_import(f.ctx(), unrelated, evidence.clone())
            .await
            .map(drop),
        "operation",
    );
    let mut body = f.body(501);
    body.expected_head = f.prefix().await.through;
    body.operation = OperationV1::PublishImport(evidence.request());
    for kind in 0..3 {
        let mut wrong = body.clone();
        let OperationV1::PublishImport(ref mut r) = wrong.operation else {
            unreachable!()
        };
        match kind {
            0 => r.staged_batch_digest = first.contents[0].digest,
            1 => r.receipt = data::id(9999),
            _ => r.checkpoint = SourceValue::Known("foreign".into()),
        };
        refuses(
            f.service
                .preview_import(f.ctx(), wrong, evidence.clone())
                .await
                .map(drop),
            ["staged_batch_digest", "receipt", "checkpoint"][kind],
        );
    }
    let before = f.prefix().await;
    let control = Arc::new(test_fixtures::fault_control(
        ClosureFault::PauseBeforeCommit,
    ));
    f.service
        .set_test_control(body.command_id, control.clone())
        .unwrap();
    let approval = f.approve_import(&body, evidence.clone()).await;
    let task = tokio::spawn({
        let (service, ctx, body) = (f.service.clone(), f.ctx(), body.clone());
        async move { service.submit(ctx, body, approval).await }
    });
    // Cancel only once the command waits before COMMIT. A cancel that reaches
    // it while it is still queued settles it as DefinitelyNotCommitted. The
    // import posts no native operations, so completed_operations() stays 0
    // and cannot show that the command started.
    support::wait_paused(&control).await;
    assert_eq!(
        f.service
            .cancel(f.ctx(), body.command_id, command_digest(&body).unwrap())
            .await
            .unwrap()
            .state,
        CommandState::Pending
    );
    test_fixtures::release_control(&control);
    assert_eq!(task.await.unwrap().unwrap_err().class, ErrorClass::Canceled);
    assert_eq!(f.prefix().await, before);
    // This service keeps the canceled outcome; a reopened one may run it again.
    let state = reopen(&mut f, &path, empty).await;
    assert!(!state.records().contains_key(&first.receipt.id.into()));
    let approval = f.approve_import(&body, evidence).await;
    assert_eq!(
        f.service
            .submit(f.ctx(), body.clone(), approval)
            .await
            .unwrap()
            .state,
        CommandState::Committed
    );
    assert_eq!(
        f.service
            .submit(f.ctx(), body, f.auth(None))
            .await
            .unwrap()
            .state,
        CommandState::Committed
    );
    publish(&mut f, 502, capture_version(200, "2")).await;
    let state = f.state();
    assert!(state.records().contains_key(&data::id(202)));
    assert!(state.records().contains_key(&data::id(20_200)));
    assert!(state.records().contains_key(&data::id(10_200)));
    f.service.close().await.unwrap();
}
