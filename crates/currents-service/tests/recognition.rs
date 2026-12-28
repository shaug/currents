//! Actual encrypted Service preview/submit qualification. All input is synthetic.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use refusal::{Refusal, refuses};
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod data;
use data::{KindMut, TermsMut};
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
use currents_accounting::AccountingAdapter;
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_domain::{
    audit_trail::AuditTrail, catalog::CatalogEngine, position::PositionEngine,
    recognition::RecognitionEngine,
};
use currents_planning::calendar::CalendarEngine;
use currents_protocol::OperationV1;
use currents_service as service_api;
use currents_storage::{EncryptedStore, HistoryAppend};
use currents_types::{
    accounting::{AccountingIndex, BookkeepingFallbackV1, DateConversionPolicyV1},
    amount::Amount,
    errors::{EngineError, ErrorClass},
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, ContentReferenceV1, EvidenceAllocationV1,
        ImportReceiptV1, ImportResult, ObservationKind, ObservationVersionV1, SourceAliasV1,
        SourceIdentityV1,
    },
    ids::{
        AccountId, CommandId, CommitSeq, Count, DatasetId, DatasetPolicyId, Digest, Fraction,
        InstanceId, RecognitionId, UnitId,
    },
    ledger::{AccountClass, DecisionKind, NormalSign},
    policy::{DatasetPolicyV1, DatePolicyReferenceV1, PolicyReferenceV1},
    recognition::{
        AccountOriginV1, ActivityRequestV1, CatalogRequestV1, ControlRoleV1, InternalAccountV1,
        OpeningBasisV1, PendingExpiryV1, SourceFacetBindingV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{
        AccountingIntent, CommandResultV1, CommandState, EffectsV1, MetadataDeclarationV1,
        NativeHead,
    },
    state::DomainState,
    time::{SourceValue, TemporalValue},
};
use service_api::*;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use support::Fixture;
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
/// Reopens the service and checks its full replay against an independent fold
/// of the retained history.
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
        f.host.clone(),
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
fn evidence_bytes(n: u32) -> String {
    match n {
        200 => include_str!("../../../fixtures/journeys/s1/authorization.json").into(),
        210 => include_str!("../../../fixtures/journeys/s1/posted.json").into(),
        220 => include_str!("../../../fixtures/journeys/s1/enrichment.json").into(),
        _ => format!("synthetic observation {n}"),
    }
}
// Trusted synthetic history bootstrap, not a claim to exercise an external provider adapter.
fn synthetic_receipt(n: u32, observation: &ObservationVersionV1) -> AuthoritativeRecordV1 {
    AuthoritativeRecordV1::ImportReceipt(ImportReceiptV1 {
        id: data::id(n + 2),
        source: observation.source.clone(),
        adapter_version: "cur013-synthetic-history/1".into(),
        parser_version: "1".into(),
        requested_coverage: vec![],
        reported_coverage: vec![],
        received_time: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
        result: ImportResult::Complete,
        cursor: SourceValue::Absent,
        contents: vec![ContentReferenceV1 {
            digest: observation.content_digest,
            byte_count: Count(observation.sanitized_representation.len() as u64),
            media_type: "text/plain".into(),
        }],
    })
}
async fn bootstrap(path: &Path) -> (Fixture, NativeHead) {
    bootstrap_with(path, Arc::new(DomainPlanner)).await
}
async fn bootstrap_with(path: &Path, planner: Arc<dyn CommandPlanner>) -> (Fixture, NativeHead) {
    bootstrap_adding(path, planner, vec![]).await
}
/// Bootstraps the synthetic history with `added` records in its genesis.
async fn bootstrap_adding(
    path: &Path,
    planner: Arc<dyn CommandPlanner>,
    added: Vec<AuthoritativeRecordV1>,
) -> (Fixture, NativeHead) {
    let f = Fixture::at_path_with_planner(path.to_path_buf(), planner).await;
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
    records.extend(added);
    for (n, value, prior) in [
        (200, -80, None),
        (210, -96, Some(data::id(200))),
        (230, -96, None),
        (250, 3300, None),
        (260, 3300, None),
    ] {
        data::evidence(&mut fixture, n, value, prior);
        let content = store.stage(evidence_bytes(n).as_bytes()).await.unwrap();
        let Some(AuthoritativeRecordV1::ObservationVersion(o)) =
            fixture.records_mut().get_mut(&data::id(n))
        else {
            panic!()
        };
        o.content_digest = content.digest();
        o.sanitized_representation = evidence_bytes(n);
        if n == 260 {
            o.semantic_kind = ObservationKind::Balance;
        }
        records.push(synthetic_receipt(n, o));
        if n == 260 {
            let Some(AuthoritativeRecordV1::AddressedParseProduct(p)) =
                fixture.records_mut().get_mut(&data::id(n + 1))
            else {
                panic!()
            };
            p.product.facets[0].kind = ObservationKind::Balance;
            p.balance_kinds = vec![BalanceFacetKindV1 {
                facet: p.product.facets[0].lineage_key,
                kind: BalanceKindV1::Unknown,
            }];
        }
        staged.push(content);
        records.push(fixture.records()[&data::id(n)].clone());
        records.push(fixture.records()[&data::id(n + 1)].clone());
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
#[tokio::test]
async fn cur_013_catalog_commands_service() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.db");
    let (mut f, _) = bootstrap(&path).await;
    let before = f.prefix().await;
    let mut premature = f.body(100);
    premature.expected_head = before.through;
    premature.operation = OperationV1::AdoptActivity(data::posted(binding(210, -96), 400, 30));
    refuses(
        f.service.preview(f.ctx(), premature).await,
        ErrorClass::IncompleteBasis,
    );
    assert_eq!(f.prefix().await, before);
    let request = data::catalog();
    let result = submit(&mut f, 101, OperationV1::SetAccountCatalog(request.clone())).await;
    assert_eq!(result.state, CommandState::Committed);
    f.assert_decided(support::id(101), DecisionKind::Catalog, None);
    let declared = f.prefix().await;
    assert_ne!(before.native_head, declared.native_head);
    let state = f.state();
    let mapping = state.accounting().unwrap().accounts[&request.catalog.account_id].clone();
    assert!(state.accounting().unwrap().recognitions.is_empty());
    let mut update = request;
    update.prior_revision = Some(update.revision_id);
    update.revision_id = data::id(13);
    update.catalog.display_name = "Explicit renamed checking".into();
    submit(&mut f, 102, OperationV1::SetAccountCatalog(update)).await;
    assert_eq!(f.prefix().await.native_head, declared.native_head);
    let state = f.state();
    assert_eq!(
        state.accounting().unwrap().accounts[&mapping.account_id],
        mapping
    );
    assert_eq!(
        CatalogEngine::current(&state, data::id(11))
            .unwrap()
            .catalog
            .display_name,
        "Explicit renamed checking"
    );
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn catalog_authority_and_ownership_negatives_leave_exact_prefix_unchanged() {
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog-negatives.db");
    let (mut f, _) = bootstrap(&path).await;
    let before = f.prefix().await;
    let valid = data::catalog();
    let mut body = f.body(110);
    body.expected_head = before.through;
    body.operation = OperationV1::SetAccountCatalog(valid.clone());
    f.host.revoked.store(true, Ordering::SeqCst);
    assert_eq!(
        f.service
            .preview(f.ctx(), body.clone())
            .await
            .unwrap_err()
            .class,
        ErrorClass::Unauthorized
    );
    f.host.revoked.store(false, Ordering::SeqCst);
    for (numerator, denominator, account, field) in [
        (-1, 1, 10, "ownership"),
        (2, 1, 10, "ownership"),
        (1, 1, 99, "ownership.account_id"),
    ] {
        let mut invalid = valid.clone();
        invalid.ownership.share = Fraction::new(numerator, denominator).unwrap();
        invalid.ownership.account_id = data::id::<AccountId>(account);
        body.operation = OperationV1::SetAccountCatalog(invalid);
        refuses(f.service.preview(f.ctx(), body.clone()).await, field);
        assert_eq!(f.prefix().await, before);
    }
    let mut wire = serde_json::to_value(&valid).unwrap();
    wire.as_object_mut().unwrap().remove("ownership");
    let missing = serde_json::from_value::<CatalogRequestV1>(wire).unwrap_err();
    assert!(
        missing.to_string().contains("missing field `ownership`"),
        "{missing}"
    );
    assert_eq!(f.prefix().await, before);
    submit(&mut f, 111, OperationV1::SetAccountCatalog(valid.clone())).await;
    let accepted = f.prefix().await;
    let mut change = valid;
    change.revision_id = data::id(13);
    change.prior_revision = Some(data::id(12));
    change.ownership.share = Fraction::new(1, 2).unwrap();
    body.expected_head = accepted.through;
    body.operation = OperationV1::SetAccountCatalog(change);
    refuses(f.service.preview(f.ctx(), body).await, "ownership");
    assert_eq!(f.prefix().await, accepted);
    f.service.close().await.unwrap();
}

async fn declare_activity_accounts(f: &mut Fixture) {
    submit(f, 120, OperationV1::SetAccountCatalog(data::catalog())).await;
    for (n, role, class, sign) in [
        (
            30,
            ControlRoleV1::ExpenseFlow,
            AccountClass::Expense,
            NormalSign::Debit,
        ),
        (
            40,
            ControlRoleV1::UnresolvedEquity,
            AccountClass::Equity,
            NormalSign::Credit,
        ),
        (
            50,
            ControlRoleV1::OpeningEquity,
            AccountClass::Equity,
            NormalSign::Credit,
        ),
    ] {
        let mut request = data::catalog();
        request.revision_id = data::id(n + 2);
        request.catalog.component_id = data::id(n + 1);
        request.catalog.account_id = data::id::<AccountId>(n);
        request.ownership.account_id = request.catalog.account_id;
        request.catalog.account_class = class;
        request.catalog.normal_sign = sign;
        request.origin = AccountOriginV1::Internal(InternalAccountV1 {
            role,
            created_at: data::date("2026-01-01"),
        });
        submit(
            f,
            u128::from(n) + 1000,
            OperationV1::SetAccountCatalog(request),
        )
        .await;
    }
}
fn binding(n: u32, value: i128) -> SourceFacetBindingV1 {
    SourceFacetBindingV1 {
        observation: data::id(n),
        parse_product: data::id(n + 1),
        facet: data::id(900),
        amount: data::amount(value),
    }
}
#[tokio::test]
async fn cur_013_1_service_pending_posted_reopen_and_no_double_money() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recognition.db");
    let (mut f, empty) = bootstrap(&path).await;
    declare_activity_accounts(&mut f).await;
    let before = f.prefix().await;
    let original = f.state();
    let original_receipts: Vec<_> = [202, 212]
        .into_iter()
        .map(|n| {
            let record = original
                .records()
                .get(&data::id(n))
                .expect("S1 must retain actual import receipts");
            assert!(matches!(record, AuthoritativeRecordV1::ImportReceipt(_)));
            (data::id(n), record.clone())
        })
        .collect();
    let pending = data::pending(binding(200, -80), 300);
    submit(&mut f, 201, OperationV1::AdoptActivity(pending)).await;
    assert_eq!(f.prefix().await.native_head, before.native_head);
    let state = f.state();
    assert_eq!(RecognitionEngine::pending(&state).unwrap().len(), 1);
    assert!(state.accounting().unwrap().recognitions.is_empty());
    let mut posted = data::posted(binding(210, -96), 400, 30);
    posted.movement_mut().prior_pending = Some(data::id(300));
    let mut preview_body = f.body(202);
    preview_body.expected_head = f.prefix().await.through;
    preview_body.operation = OperationV1::AdoptActivity(posted.clone());
    let preview = f.service.preview(f.ctx(), preview_body).await.unwrap();
    assert!(preview.effects.amounts.contains(&data::amount(-96)));
    assert!(preview.effects.amounts.contains(&data::amount(96)));
    submit(&mut f, 202, OperationV1::AdoptActivity(posted.clone())).await;
    let accepted = f.prefix().await;
    assert_ne!(accepted.native_head, before.native_head);
    let state = f.state();
    assert!(RecognitionEngine::pending(&state).unwrap().is_empty());
    let entries = &state.accounting().unwrap().recognitions;
    assert_eq!(entries.len(), 1);
    let entry = &entries[&data::id::<RecognitionId>(403)];
    assert_eq!(entry.postings.len(), 2);
    assert_eq!(entry.postings[0].original.amount, data::amount(-96));
    for record in [200, 201, 210, 211, 300, 301, 302] {
        assert!(state.records().contains_key(&data::id(record)));
    }
    append_later_enrichment(&mut f, &path, empty.clone()).await;
    let after_enrichment = f.prefix().await;
    assert_eq!(after_enrichment.native_head, accepted.native_head);
    let accepted = after_enrichment;
    for (request, field) in [
        (posted, "adoption_id"),
        (
            data::posted(binding(210, -96), 500, 30),
            "legs.sources.facet",
        ),
        (
            data::posted(binding(220, -96), 600, 30),
            "legs.sources.facet",
        ),
    ] {
        let mut body = f.body(203);
        body.expected_head = accepted.through;
        body.operation = OperationV1::AdoptActivity(request);
        refuses(f.service.preview(f.ctx(), body).await, field);
        assert_eq!(f.prefix().await, accepted);
    }
    // All authority and original source content survive a second encrypted reopen.
    let reopened = reopen(&mut f, &path, empty).await;
    assert!(RecognitionEngine::pending(&reopened).unwrap().is_empty());
    assert_eq!(reopened.accounting().unwrap().recognitions.len(), 1);
    for (id, receipt) in original_receipts {
        assert_eq!(reopened.records().get(&id), Some(&receipt));
    }
    assert!(matches!(
        reopened.records().get(&data::id(222)),
        Some(AuthoritativeRecordV1::ImportReceipt(_))
    ));
    for record in [200, 201, 210, 211, 220, 221] {
        assert!(reopened.records().contains_key(&data::id(record)));
    }
    f.service.close().await.unwrap();
}

/// The domain planner, checking that each trail the service passes is the
/// one a full audit of the same state records.
#[derive(Default)]
struct Audited {
    prepared: AtomicUsize,
}
impl CommandPlanner for Audited {
    fn prepare(
        &self,
        body: &currents_protocol::CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        assert_eq!(Some(trail), AuditTrail::verified(state).ok().as_ref());
        self.prepared.fetch_add(1, Ordering::SeqCst);
        DomainPlanner.prepare(body, state, trail, import, calendar)
    }
    fn query(
        &self,
        query: &currents_protocol::QueryV1,
        scope: &currents_service::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<currents_protocol::QueryResponseV1, EngineError> {
        assert_eq!(Some(trail), AuditTrail::verified(state).ok().as_ref());
        DomainPlanner.query(query, scope, state, trail)
    }
}

/// The service extends its audit trail over each of its own commits: a
/// hold, the purchase that settles it, and a second hold the owner expires.
#[tokio::test]
async fn the_service_keeps_the_trail_a_full_audit_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trail.db");
    let audited = Arc::new(Audited::default());
    let (mut f, _) = bootstrap_with(&path, audited.clone()).await;
    declare_activity_accounts(&mut f).await;
    let planned = audited.prepared.load(Ordering::SeqCst);
    submit(
        &mut f,
        201,
        OperationV1::AdoptActivity(data::pending(binding(200, -80), 300)),
    )
    .await;
    let mut posted = data::posted(binding(210, -96), 400, 30);
    posted.movement_mut().prior_pending = Some(data::id(300));
    submit(&mut f, 202, OperationV1::AdoptActivity(posted)).await;
    let hold = data::pending(binding(230, -96), 500);
    submit(&mut f, 203, OperationV1::AdoptActivity(hold.clone())).await;
    assert_eq!(RecognitionEngine::pending(&f.state()).unwrap().len(), 1);
    let expiry = PendingExpiryV1 {
        id: data::id(600),
        pending_adoption: hold.adoption_id,
        interpretation: data::interpretation(),
        governing_policy: hold.governing_policy.clone(),
    };
    let result = submit(&mut f, 204, OperationV1::ExpirePending(expiry)).await;
    assert_eq!(result.state, CommandState::Committed);
    assert!(RecognitionEngine::pending(&f.state()).unwrap().is_empty());
    let policy = Some(hold.governing_policy);
    f.assert_decided(support::id(203), DecisionKind::Recognition, policy.clone());
    f.assert_decided(support::id(204), DecisionKind::Interpretation, policy);
    assert_eq!(audited.prepared.load(Ordering::SeqCst), planned + 4);
}

/// An adoption and an expiry record the policy their requests name, though
/// the dataset holds a policy whose ID sorts before it.
#[tokio::test]
async fn decisions_record_the_policy_their_requests_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("named-policy.db");
    let named = PolicyReferenceV1 {
        identity: data::id(9204),
        version: 1,
    };
    assert!(named.identity > data::id(104));
    let second = AuthoritativeRecordV1::DatasetPolicy(DatasetPolicyV1 {
        id: named.identity,
        revision: RevisionV1 {
            identity: named.identity,
            version: 1,
            prior: None,
        },
    });
    let (mut f, _) = bootstrap_adding(&path, Arc::new(DomainPlanner), vec![second]).await;
    declare_activity_accounts(&mut f).await;
    let mut hold = data::pending(binding(230, -96), 500);
    hold.governing_policy = named.clone();
    let adopted = submit(&mut f, 701, OperationV1::AdoptActivity(hold.clone())).await;
    assert_eq!(adopted.state, CommandState::Committed);
    let expiry = PendingExpiryV1 {
        id: data::id(600),
        pending_adoption: hold.adoption_id,
        interpretation: data::interpretation(),
        governing_policy: named.clone(),
    };
    let expired = submit(&mut f, 702, OperationV1::ExpirePending(expiry)).await;
    assert_eq!(expired.state, CommandState::Committed);
    f.assert_decided(
        support::id(701),
        DecisionKind::Recognition,
        Some(named.clone()),
    );
    f.assert_decided(support::id(702), DecisionKind::Interpretation, Some(named));
    f.service.close().await.unwrap();
}

/// The domain planner, checking that each query's trail gives the pending
/// adoptions of the state it answers at, so no answer audits an adoption.
struct Traced;
impl CommandPlanner for Traced {
    fn prepare(
        &self,
        body: &currents_protocol::CommandBodyV1,
        state: &DomainState,
        trail: &AuditTrail,
        import: Option<&ImportEvidence>,
        calendar: Option<CalendarEngine>,
    ) -> Result<CommandPlan, EngineError> {
        DomainPlanner.prepare(body, state, trail, import, calendar)
    }
    fn query(
        &self,
        query: &currents_protocol::QueryV1,
        scope: &currents_service::ReadScope,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<currents_protocol::QueryResponseV1, EngineError> {
        // A copy whose adoptions all fail their audits.
        let mut forged = state.clone();
        for record in forged.records_mut().values_mut() {
            if let AuthoritativeRecordV1::ActivityAdoption(adoption) = record {
                adoption.interpretation.reason.clear();
            }
        }
        let ids = |adoptions: Vec<currents_types::recognition::ActivityAdoptionV1>| {
            adoptions.iter().map(|a| a.id).collect::<Vec<_>>()
        };
        assert_eq!(
            ids(RecognitionEngine::pending_traced(&forged, Some(trail)).unwrap()),
            ids(RecognitionEngine::pending(state).unwrap())
        );
        DomainPlanner.query(query, scope, state, trail)
    }
}

/// A position query and an explanation at an earlier commit read pending
/// adoptions from the trail and answer as the engines do on the state at
/// that commit.
#[tokio::test]
async fn an_earlier_basis_reads_pending_adoptions_from_the_trail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("earlier.db");
    let (mut f, _) = bootstrap_with(&path, Arc::new(Traced)).await;
    declare_activity_accounts(&mut f).await;
    f.host.every_record.store(true, Ordering::SeqCst);
    let hold = data::pending(binding(200, -80), 300);
    let held = submit(&mut f, 201, OperationV1::AdoptActivity(hold)).await;
    let mut posted = data::posted(binding(210, -96), 400, 30);
    posted.movement_mut().prior_pending = Some(data::id(300));
    let settled = submit(&mut f, 202, OperationV1::AdoptActivity(posted)).await;
    let (h, head) = (held.commit.unwrap(), settled.commit.unwrap());
    assert_eq!(head.0, h.0 + 1);
    let state = f.state();
    // The hold's leg is on checking, component 11.
    let component = data::id(11);
    for (through, pending) in [(h, 1), (head, 0)] {
        let earlier = state.at(through).unwrap();
        let basis: currents_types::time::ReadBasis = serde_json::from_value(serde_json::json!({
            "dataset_id": support::id::<DatasetId>(1000),
            "through_commit": through,
            "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"},
            "evaluation_instant": "2026-11-15T12:00:00Z",
            "query_semantics_version": 1,
            "selection_policy_version": 1,
            "unit_catalog_version": 1
        }))
        .unwrap();
        let scope = currents_types::queries::AccountScope {
            accounts: vec![],
            components: vec![component],
        };
        let expected = PositionEngine::query(&earlier, &basis, &scope).unwrap();
        assert_eq!(expected.pending.len(), pending);
        let query = currents_protocol::QueryV1::QueryPosition(currents_protocol::PositionQueryV1 {
            basis: basis.clone(),
            scope,
        });
        let response = f.service.query(f.ctx(), query).await.unwrap();
        assert_eq!(response.processed_head, head);
        assert_eq!(
            response.output,
            currents_protocol::QueryOutputV1::Position(expected)
        );
        let query = currents_protocol::QueryV1::Explain(currents_protocol::ExplainQueryV1 {
            basis: basis.clone(),
            component,
        });
        let response = f.service.query(f.ctx(), query).await.unwrap();
        assert_eq!(
            response.output,
            currents_protocol::QueryOutputV1::Explanation(
                PositionEngine::explain(&earlier, &basis, component).unwrap()
            )
        );
    }
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_013_2_service_corroboration_is_one_entry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corroboration.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_activity_accounts(&mut f).await;
    let mut request = data::posted(binding(210, -96), 400, 30);
    let corroboration = binding(230, -96);
    request.legs[0].sources.push(corroboration.clone());
    request.legs[0].leg.allocations.push(EvidenceAllocationV1 {
        observation: corroboration.observation,
        facet: corroboration.facet,
        amount: corroboration.amount,
    });
    submit(&mut f, 301, OperationV1::AdoptActivity(request.clone())).await;
    let state = f.state();
    assert_eq!(state.accounting().unwrap().recognitions.len(), 1);
    let entry = &state.accounting().unwrap().recognitions[&data::id::<RecognitionId>(403)];
    assert_eq!(entry.postings[0].original.amount, data::amount(-96));
    let before = f.prefix().await;
    let mut same_leg = data::posted(binding(210, -96), 500, 30);
    same_leg.legs[0].leg.id = request.legs[0].leg.id;
    same_leg.event.legs = request.event.legs;
    for (request, field) in [
        (same_leg, "adoption_id"),
        (data::posted(corroboration, 600, 30), "legs.sources.facet"),
    ] {
        let mut body = f.body(302);
        body.expected_head = before.through;
        body.operation = OperationV1::AdoptActivity(request);
        refuses(f.service.preview(f.ctx(), body).await, field);
        assert_eq!(f.prefix().await, before);
    }
    f.service.close().await.unwrap();
}
#[tokio::test]
async fn cur_013_3_service_unknown_and_supported_openings_are_distinct() {
    for supported in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opening.db");
        let (mut f, _) = bootstrap(&path).await;
        declare_activity_accounts(&mut f).await;
        let mut request = data::posted(
            binding(if supported { 260 } else { 250 }, 3300),
            700,
            if supported { 50 } else { 40 },
        );
        if supported {
            request.set_opening(OpeningBasisV1 {
                segment_id: data::id(707),
                component_id: data::id(11),
                amount: data::amount(3300),
                cutoff: data::date("2026-11-01"),
                evidence: binding(260, 3300),
                included_activity: vec![binding(210, -96)],
            });
        } else {
            request.movement_mut().unresolved_account = Some(data::id::<AccountId>(40));
        }
        submit(&mut f, 401, OperationV1::AdoptActivity(request)).await;
        let state = f.state();
        let entries = &state.accounting().unwrap().recognitions;
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[&data::id::<RecognitionId>(703)].postings[0]
                .original
                .amount,
            data::amount(3300)
        );
        let Some(AuthoritativeRecordV1::AccountComponent(component)) =
            state.records().get(&data::id(11))
        else {
            panic!()
        };
        assert_eq!(component.opening_boundary, SourceValue::Unknown);
        assert_eq!(
            state
                .records()
                .values()
                .any(|r| matches!(r, AuthoritativeRecordV1::AccountingSegment(_))),
            supported
        );
        assert!(RecognitionEngine::audit(&state).is_ok());
        if supported {
            let before = f.prefix().await;
            let mut body = f.body(402);
            body.expected_head = before.through;
            body.operation = OperationV1::AdoptActivity(data::posted(binding(210, -96), 800, 30));
            refuses(
                f.service.preview(f.ctx(), body).await,
                ErrorClass::IncompleteBasis,
            );
            assert_eq!(f.prefix().await, before);
        }
        f.service.close().await.unwrap();
    }
}
#[tokio::test]
async fn cur_013_4_service_invalid_money_never_changes_domain_or_native_head() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid-money.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_activity_accounts(&mut f).await;
    let before = f.prefix().await;
    let valid = data::posted(binding(210, -96), 400, 30);
    let mut invalid: Vec<(ActivityRequestV1, Refusal)> = Vec::new();
    let mut r = valid.clone();
    r.terms_mut().postings.pop();
    invalid.push((r, "status.terms.postings".into()));
    let mut r = valid.clone();
    r.terms_mut().postings.clear();
    invalid.push((r, "status.terms.postings".into()));
    let mut r = valid.clone();
    r.terms_mut().postings[1].amount = data::amount(95);
    invalid.push((r, "status.terms.postings".into()));
    let mut r = valid.clone();
    r.terms_mut().postings[0].amount = Amount::new(-96001, 3, data::id::<UnitId>(1)).unwrap();
    invalid.push((r, ErrorClass::PrecisionOrOverflow.into()));
    let mut r = valid.clone();
    let posting = &mut r.terms_mut().postings[0];
    posting.amount = data::in_unit(posting.amount, data::id::<UnitId>(999));
    invalid.push((r, ErrorClass::IncompleteBasis.into()));
    let mut r = valid.clone();
    r.terms_mut().bookkeeping_date = TemporalValue::Unknown {
        original_text: "absent".into(),
    };
    invalid.push((r, ErrorClass::IncompleteBasis.into()));
    let mut r = valid.clone();
    r.terms_mut().date_policy = DatePolicyReferenceV1 {
        identity: data::id(104),
        version: 1,
    };
    invalid.push((r, ErrorClass::IncompleteBasis.into()));
    let mut r = data::posted(binding(260, 3300), 700, 50);
    r.set_movement();
    invalid.push((r, "legs.sources.facet".into()));
    for (request, refusal) in invalid {
        let mut body = f.body(501);
        body.expected_head = before.through;
        body.operation = OperationV1::AdoptActivity(request);
        refuses(f.service.preview(f.ctx(), body.clone()).await, refusal);
        refuses(
            f.service.submit(f.ctx(), body, f.auth(None)).await,
            ErrorClass::Unauthorized,
        );
        assert_eq!(f.prefix().await, before);
    }
    // Positive control: the accepted shape still executes after every rejected request.
    submit(&mut f, 502, OperationV1::AdoptActivity(valid)).await;
    let state = f.state();
    assert_eq!(state.accounting().unwrap().recognitions.len(), 1);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn persisted_catalog_and_adoption_references_reject_wrong_kind_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reference-closure.db");
    let (mut f, empty) = bootstrap(&path).await;
    declare_activity_accounts(&mut f).await;
    let before = f.prefix().await;
    f.service.close().await.unwrap();
    let store = open(&path).await;
    let state = snapshot(&store, empty).await;
    let Some(AuthoritativeRecordV1::AccountCatalogRevision(mut revision)) =
        state.records().get(&data::id(32)).cloned()
    else {
        panic!()
    };
    revision.id = data::id(33);
    revision.revision = revision.revision.after(data::id(12)).unwrap(); // another component's revision
    let mut groups = vec![vec![AuthoritativeRecordV1::AccountCatalogRevision(
        revision,
    )]];
    let request = data::pending(binding(230, -96), 500);
    let plan = RecognitionEngine::adopt(&state, &request).unwrap();
    let mut records = plan.records;
    for record in &mut records {
        if let AuthoritativeRecordV1::ActivityAdoption(a) = record {
            a.governing_policy.identity = data::id(103);
        }
    }
    groups.push(records);
    for (i, records) in groups.into_iter().enumerate() {
        let result = store
            .writer()
            .synthetic_append_records(HistoryAppend {
                prior_head: before.through,
                records,
                decisions: vec![],
                staged: vec![],
                result: CommandResultV1 {
                    command_id: support::id::<CommandId>(7000 + i as u128),
                    digest: Digest([77; 32]),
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
            })
            .await;
        refuses(rolled_back(result), ErrorClass::InvalidReference);
        assert_eq!(store.writer().audited_prefix().await.unwrap(), before);
    }
    store.close().await.unwrap();
}

async fn append_later_enrichment(f: &mut Fixture, path: &Path, empty: NativeHead) {
    f.service.close().await.unwrap();
    let store = open(path).await;
    let before = store.writer().audited_prefix().await.unwrap();
    let mut input = DomainState::default();
    data::evidence(&mut input, 220, -96, None);
    let staged = store.stage(evidence_bytes(220).as_bytes()).await.unwrap();
    let Some(AuthoritativeRecordV1::ObservationVersion(o)) =
        input.records_mut().get_mut(&data::id(220))
    else {
        panic!()
    };
    // 220 revises 210, the stored second version of 200.
    o.revision = RevisionV1 {
        identity: data::id(200),
        version: 3,
        prior: Some(data::id(210)),
    };
    o.content_digest = staged.digest();
    o.sanitized_representation = evidence_bytes(220);
    let receipt = synthetic_receipt(220, o);
    input.records_mut().insert(receipt);
    store
        .writer()
        .synthetic_append_records(HistoryAppend {
            prior_head: before.through,
            records: input.records().values().cloned().collect(),
            decisions: vec![],
            staged: vec![staged],
            result: CommandResultV1 {
                command_id: support::id::<CommandId>(9000),
                digest: Digest([19; 32]),
                state: CommandState::Committed,
                commit: None,
                effects: EffectsV1 {
                    records: vec![data::id(220), data::id(221)],
                    accounts: vec![],
                    amounts: vec![],
                    invalidations: vec![],
                },
                health: vec![],
                rule_runs: vec![],
            },
        })
        .await
        .unwrap();
    assert_eq!(
        store.writer().audited_prefix().await.unwrap().native_head,
        before.native_head
    );
    store.close().await.unwrap();
    reopen(f, path, empty).await;
}

#[tokio::test]
async fn historical_adoption_keeps_exact_policy_versions_after_later_policy_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("policy-history.db");
    let (mut f, empty) = bootstrap(&path).await;
    declare_activity_accounts(&mut f).await;
    submit(
        &mut f,
        601,
        OperationV1::AdoptActivity(data::posted(binding(210, -96), 400, 30)),
    )
    .await;
    f.service.close().await.unwrap();
    let store = open(&path).await;
    let state = snapshot(&store, empty.clone()).await;
    assert!(RecognitionEngine::audit(&state).is_ok());
    let prefix = store.writer().audited_prefix().await.unwrap();
    let Some(AuthoritativeRecordV1::DatasetPolicy(mut policy)) =
        state.records().get(&data::id(104)).cloned()
    else {
        panic!()
    };
    let Some(AuthoritativeRecordV1::DateConversionPolicy(first)) =
        state.records().get(&data::id(103)).cloned()
    else {
        panic!()
    };
    policy.id = data::id(9104);
    policy.revision = RevisionV1 {
        identity: data::id(104),
        version: 2,
        prior: Some(data::id(104)),
    };
    let date = DateConversionPolicyV1 {
        id: data::id(9103),
        revision: RevisionV1 {
            identity: first.id,
            version: 2,
            prior: Some(first.id),
        },
        bookkeeping: BookkeepingFallbackV1::Explicit,
        ..first.clone()
    };
    // Exercise existing immutable policy-version history, not a new policy-editing command.
    store
        .writer()
        .synthetic_append_records(HistoryAppend {
            prior_head: prefix.through,
            records: vec![
                AuthoritativeRecordV1::DatasetPolicy(policy),
                AuthoritativeRecordV1::DateConversionPolicy(date.clone()),
            ],
            decisions: vec![],
            staged: vec![],
            result: CommandResultV1 {
                command_id: support::id::<CommandId>(9100),
                digest: Digest([23; 32]),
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
        })
        .await
        .unwrap();
    assert_eq!(
        store.writer().audited_prefix().await.unwrap().native_head,
        prefix.native_head
    );
    store.close().await.unwrap();
    let store = open(&path).await;
    let mut state = snapshot(&store, empty).await;
    let policy: DatasetPolicyId = data::id(104);
    let versions: Vec<_> = state
        .records()
        .revisions(policy)
        .map(|p| (p.revision.version, p.id))
        .collect();
    assert_eq!(versions, [(1, data::id(104)), (2, data::id(9104))]);
    assert_eq!(
        state.accounting().unwrap().recognitions[&data::id::<RecognitionId>(403)].date_policy,
        first
    );
    // The reopened state holds both date-policy revisions; the state at the
    // earlier prefix holds only the first.
    assert_eq!(
        state.records().revisions(first.id).collect::<Vec<_>>(),
        [&first, &date]
    );
    let earlier = state.at(prefix.through).unwrap();
    assert_eq!(
        earlier.records().revisions(first.id).collect::<Vec<_>>(),
        [&first]
    );
    assert!(RecognitionEngine::audit(&state).is_ok());
    let Some(AuthoritativeRecordV1::ActivityAdoption(a)) =
        state.records_mut().get_mut(&data::id(400))
    else {
        panic!()
    };
    a.governing_policy.version = 3;
    refuses(
        RecognitionEngine::audit(&state),
        ErrorClass::IncompleteBasis,
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn coherent_catalog_corruption_cannot_activate_replay_projection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid-replay.db");
    let (mut f, empty) = bootstrap(&path).await;
    declare_activity_accounts(&mut f).await;
    f.service.close().await.unwrap();
    let store = open(&path).await;
    let before = store.writer().audited_prefix().await.unwrap();
    let state = snapshot(&store, empty).await;
    let mut revision = CatalogEngine::current(&state, data::id(11)).unwrap();
    revision.revision = revision.revision.after(revision.id).unwrap();
    revision.id = data::id(13);
    revision.origin = AccountOriginV1::Internal(InternalAccountV1 {
        role: ControlRoleV1::ExpenseFlow,
        created_at: data::date("2026-01-01"),
    });
    // Ordinary typed storage preserves a coherent hash chain and references;
    // economic role/identity rejection belongs to the delivered C08 replay owner.
    store
        .writer()
        .synthetic_append_records(HistoryAppend {
            prior_head: before.through,
            records: vec![AuthoritativeRecordV1::AccountCatalogRevision(revision)],
            decisions: vec![],
            staged: vec![],
            result: CommandResultV1 {
                command_id: support::id::<CommandId>(99000),
                digest: Digest([29; 32]),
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
        })
        .await
        .unwrap();
    assert_eq!(
        store.writer().audited_prefix().await.unwrap().native_head,
        before.native_head
    );
    store.close().await.unwrap();
    f.service = f.reopen().await;
    let destination = open(&dir.path().join("rejected-shadow.db")).await;
    refuses(
        f.service.recover_into(destination).await,
        "catalog.account_class",
    );
    refuses(f.service.verified_projection(), ErrorClass::IncompleteBasis);
    f.service.close().await.unwrap();
}

fn anchor_opening_request() -> ActivityRequestV1 {
    let mut request = data::posted(binding(260, 3300), 700, 50);
    request.set_opening(OpeningBasisV1 {
        segment_id: data::id(707),
        component_id: data::id(11),
        amount: data::amount(3300),
        cutoff: data::date("2026-11-01"),
        evidence: binding(260, 3300),
        included_activity: vec![binding(210, -96)],
    });
    request
}

async fn reject_anchor_dates(
    f: &mut Fixture,
    request: ActivityRequestV1,
    n: u128,
    refusal: impl Into<Refusal>,
) {
    let before = f.prefix().await;
    let mut body = f.body(n);
    body.expected_head = before.through;
    body.operation = OperationV1::AdoptActivity(request);
    // Mismatched native posting dates must not receive an approvable preview
    refuses(f.service.preview(f.ctx(), body.clone()).await, refusal);
    refuses(
        f.service.submit(f.ctx(), body, f.auth(None)).await,
        ErrorClass::Unauthorized,
    );
    assert_eq!(f.prefix().await, before);
}

#[tokio::test]
async fn anchor_posting_date_service_opening_rejects_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("anchor-opening-dates.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_activity_accounts(&mut f).await;
    let before = f.prefix().await;
    for (i, day) in ["2026-10-31", "2026-11-02"].into_iter().enumerate() {
        let mut bad = anchor_opening_request();
        for p in &mut bad.terms_mut().postings {
            p.effective = data::date(day);
        }
        reject_anchor_dates(&mut f, bad, 410 + i as u128, "status.terms.postings").await;
    }
    assert_eq!(f.prefix().await, before);
    submit(
        &mut f,
        420,
        OperationV1::AdoptActivity(anchor_opening_request()),
    )
    .await;
    let accepted = f.prefix().await;
    let state = f.state();
    assert_eq!(f.prefix().await, accepted);
    assert_eq!(state.accounting().unwrap().recognitions.len(), 1);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn anchor_posting_date_service_activity_rejects_before_or_at_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("anchor-activity-dates.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_activity_accounts(&mut f).await;
    submit(
        &mut f,
        430,
        OperationV1::AdoptActivity(anchor_opening_request()),
    )
    .await;
    let before = f.prefix().await;
    let mut valid = data::posted(binding(230, -96), 800, 30);
    valid.legs[0].leg.effective = data::date("2026-11-02");
    for p in &mut valid.terms_mut().postings {
        p.effective = data::date("2026-11-02");
    }
    for (i, day) in ["2026-10-31", "2026-11-01"].into_iter().enumerate() {
        let mut bad = valid.clone();
        for p in &mut bad.terms_mut().postings {
            p.effective = data::date(day);
        }
        reject_anchor_dates(&mut f, bad, 440 + i as u128, ErrorClass::IncompleteBasis).await;
    }
    assert_eq!(f.prefix().await, before);
    submit(&mut f, 450, OperationV1::AdoptActivity(valid)).await;
    let accepted = f.prefix().await;
    let state = f.state();
    assert_eq!(f.prefix().await, accepted);
    assert_eq!(state.accounting().unwrap().recognitions.len(), 2);
    f.service.close().await.unwrap();
}

#[derive(Clone, Copy)]
enum CatalogBatchCase {
    SiblingFork,
    AliasCollision,
    Independent,
}

async fn catalog_batch_recovery(case: CatalogBatchCase) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog-batch.db");
    let (mut f, empty) = bootstrap(&path).await;
    declare_activity_accounts(&mut f).await;
    // There are catalog declarations but no activity/adoption records.
    f.service.close().await.unwrap();
    let store = open(&path).await;
    let before = store.writer().audited_prefix().await.unwrap();
    let state = snapshot(&store, empty).await;
    assert!(
        !state
            .records()
            .values()
            .any(|r| matches!(r, AuthoritativeRecordV1::ActivityAdoption(_)))
    );
    let mut first = CatalogEngine::current(&state, data::id(11)).unwrap();
    first.revision = first.revision.after(first.id).unwrap();
    first.id = data::id(98001);
    first.catalog.display_name = "first update".into();
    let mut second = if matches!(case, CatalogBatchCase::SiblingFork) {
        first.clone()
    } else {
        let mut r = CatalogEngine::current(&state, data::id(31)).unwrap();
        r.revision = r.revision.after(r.id).unwrap();
        r
    };
    second.id = data::id(98002);
    second.catalog.display_name = "second update".into();
    if matches!(case, CatalogBatchCase::AliasCollision) {
        first.catalog.aliases.push(SourceAliasV1 {
            source: SourceIdentityV1 {
                source: "synthetic".into(),
                connection_id: data::id(102),
                device_id: None,
            },
            original_id: "new-shared-alias".into(),
        });
        second.catalog.aliases.push(SourceAliasV1 {
            source: SourceIdentityV1 {
                source: "synthetic".into(),
                connection_id: data::id(102),
                device_id: None,
            },
            original_id: "new-shared-alias".into(),
        });
    }
    // Each update is valid on the exact prior prefix. Only their combination
    // violates catalog uniqueness; hashes, references and native state are valid.
    for revision in [&first, &second] {
        let Some(AuthoritativeRecordV1::AccountComponent(root)) =
            state.records().get(&revision.component_id.into())
        else {
            panic!()
        };
        CatalogEngine::set(
            &state,
            &CatalogRequestV1 {
                revision_id: revision.id,
                prior_revision: revision.revision.prior,
                catalog: revision.catalog.clone(),
                ownership: root.ownership.clone(),
                origin: revision.origin.clone(),
                overlaps: vec![],
            },
        )
        .unwrap();
    }
    let appended = store
        .writer()
        .synthetic_append_records(HistoryAppend {
            prior_head: before.through,
            records: vec![
                AuthoritativeRecordV1::AccountCatalogRevision(first.clone()),
                AuthoritativeRecordV1::AccountCatalogRevision(second.clone()),
            ],
            decisions: vec![],
            staged: vec![],
            result: CommandResultV1 {
                command_id: support::id::<CommandId>(98000),
                digest: Digest([31; 32]),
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
        })
        .await;
    // Storage defines each version of a catalog chain once, so a fork never
    // commits.
    if matches!(case, CatalogBatchCase::SiblingFork) {
        refuses(rolled_back(appended), ErrorClass::IntegrityFailure);
        assert_eq!(store.writer().audited_prefix().await.unwrap(), before);
        store.close().await.unwrap();
        return;
    }
    appended.unwrap();
    let tip = store.writer().audited_prefix().await.unwrap();
    assert_eq!(tip.native_head, before.native_head);
    assert!(store.history().read_prefix(tip.through).await.is_ok());
    store.close().await.unwrap();
    f.service = f.reopen().await;
    let destination = open(&dir.path().join("shadow.db")).await;
    let result = f.service.recover_into(destination).await;
    if matches!(case, CatalogBatchCase::Independent) {
        result.unwrap();
        let projection = f.service.verified_projection().unwrap();
        assert_eq!(
            CatalogEngine::current(&projection, first.component_id).unwrap(),
            first
        );
        assert_eq!(
            CatalogEngine::current(&projection, second.component_id).unwrap(),
            second
        );
    } else {
        // A combined invalid catalog must not activate recovery
        refuses(result, "catalog.aliases");
        refuses(f.service.verified_projection(), ErrorClass::IncompleteBasis);
    }
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn catalog_batch_sibling_fork_cannot_activate_recovery() {
    catalog_batch_recovery(CatalogBatchCase::SiblingFork).await;
}
#[tokio::test]
async fn catalog_batch_alias_collision_cannot_activate_recovery() {
    catalog_batch_recovery(CatalogBatchCase::AliasCollision).await;
}
#[tokio::test]
async fn catalog_batch_independent_revisions_recover() {
    catalog_batch_recovery(CatalogBatchCase::Independent).await;
}

/// The refusal of a commit that definitely rolled back.
fn rolled_back<T>(result: Result<T, currents_storage::CommitFailure>) -> Result<T, EngineError> {
    result.map_err(|failure| match failure {
        currents_storage::CommitFailure::DefinitelyRolledBack(error) => error,
        unknown => panic!("expected a rollback: {unknown:?}"),
    })
}
