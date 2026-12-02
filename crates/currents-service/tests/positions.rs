//! CUR-018 position queries, explanations and dataset policy commands through
//! the encrypted service.
use currents_domain::position::PositionEngine;
use currents_protocol::{
    CommandBodyV1, ExplainQueryV1, OperationV1, PositionQueryV1, QueryOutputV1, QueryV1,
};
use currents_service::{self as service_api, CommandPlanner, DomainPlanner};
use currents_types::{
    commands::{CommandResultV1, CommandState},
    errors::ErrorClass,
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, ObservationKind, SourceAliasV1, SourceIdentityV1,
    },
    ids::{AccountId, CommitSeq, ComponentId, DatasetId, Fraction, Seconds, UnitId},
    ledger::DecisionKind,
    policy::{
        FreshnessSourceV1, FreshnessThresholdV1, OwnershipV1, PolicyChangeV1, SetDatasetPolicyV1,
    },
    queries::{
        AccountScope, AggregateObstructionV1, AggregateV1, FreshnessStatus, FreshnessV1,
        MissingInputV1, PositionResponseV1,
    },
    records::AuthoritativeRecordV1,
    time::{DateBasis, DateScope, ReadBasis, SourceValue},
};

#[path = "support/counting.rs"]
mod counting;
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/replay.rs"]
#[allow(dead_code)]
mod replay;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use counting::Counting;
use replay::replay_through;
use std::sync::{Arc, atomic::Ordering::SeqCst};
use support_financial::*;

#[tokio::test]
async fn cur_018_4_service_query_uses_one_basis() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = bootstrap(&dir.path().join("one-basis.db")).await;
    // The test host authorizes queries that name record 700 only, so the
    // component is record 700.
    let component = support::id(700);
    let mut request = fixture::catalog();
    request.revision_id = support::id(702);
    request.catalog.component_id = component;
    request.catalog.account_id = support::id::<AccountId>(703);
    request.ownership.account_id = request.catalog.account_id;
    request.catalog.display_name = "Synthetic position".into();
    let earlier = f.state();
    submit(&mut f, 56_001, OperationV1::SetAccountCatalog(request)).await;
    let state = f.state();
    let head = f.prefix().await.through;
    assert_eq!(state.through(), head);

    let basis: ReadBasis = serde_json::from_value(serde_json::json!({
        "dataset_id": support::id::<DatasetId>(1000),
        "through_commit": head,
        "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"},
        "evaluation_instant": "2026-11-15T12:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap();
    let scope = AccountScope {
        accounts: vec![],
        components: vec![component],
    };
    // A position query and an explanation, each at `basis`.
    let queries = |basis: &ReadBasis| {
        [
            QueryV1::QueryPosition(PositionQueryV1 {
                basis: basis.clone(),
                scope: scope.clone(),
            }),
            QueryV1::Explain(ExplainQueryV1 {
                basis: basis.clone(),
                component,
            }),
        ]
    };
    let expected = [
        QueryOutputV1::Position(PositionEngine::query(&state, &basis, &scope).unwrap()),
        QueryOutputV1::Explanation(PositionEngine::explain(&state, &basis, component).unwrap()),
    ];
    let previous = ReadBasis {
        through_commit: earlier.through(),
        ..basis.clone()
    };
    // At the previous commit the component was not declared yet.
    let refused = [
        PositionEngine::query(&earlier, &previous, &scope).unwrap_err(),
        PositionEngine::explain(&earlier, &previous, component).unwrap_err(),
    ];
    let next = ReadBasis {
        through_commit: CommitSeq(head.0 + 1),
        ..basis.clone()
    };
    for (((query, earlier), later), (expected, refused)) in queries(&basis)
        .into_iter()
        .zip(queries(&previous))
        .zip(queries(&next))
        .zip(expected.into_iter().zip(refused))
    {
        let response = f.service.query(f.ctx(), query).await.unwrap();
        assert_eq!(response.basis, basis);
        assert_eq!(response.processed_head, head);
        assert_eq!(response.output, expected);
        // The same query naming the previous commit answers as the state
        // at that commit does.
        let error = f.service.query(f.ctx(), earlier).await.unwrap_err();
        assert_eq!(error, refused);
        // A query naming a commit past the head is refused.
        let error = f.service.query(f.ctx(), later).await.unwrap_err();
        assert_eq!(error.class, ErrorClass::StaleBasis);
    }
}

/// The planner the service opened with plans a catalog command, an import and
/// a catalog revision, and answers a position query after each commit.
#[tokio::test]
async fn one_planner_serves_every_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = bootstrap(&dir.path().join("one-planner.db")).await;
    let component = support::id(700);
    let mut request = fixture::catalog();
    request.revision_id = support::id(702);
    request.catalog.component_id = component;
    request.catalog.account_id = support::id::<AccountId>(703);
    request.ownership.account_id = request.catalog.account_id;
    let mut renamed = request.clone();
    renamed.prior_revision = Some(request.revision_id);
    renamed.revision_id = support::id(704);
    renamed.catalog.display_name = "Synthetic renamed position".into();
    let genesis = f.state().through();
    submit(&mut f, 56_101, OperationV1::SetAccountCatalog(request)).await;
    answers_at(&f, component, CommitSeq(genesis.0 + 1)).await;
    publish_csv(&mut f, 200, "1", "2026-11-01").await;
    answers_at(&f, component, CommitSeq(genesis.0 + 2)).await;
    submit(&mut f, 56_102, OperationV1::SetAccountCatalog(renamed)).await;
    answers_at(&f, component, CommitSeq(genesis.0 + 3)).await;
}

/// Checks that the service is at `head` and answers a position query for
/// `component` there from its verified state.
async fn answers_at(f: &support::Fixture, component: ComponentId, head: CommitSeq) {
    let state = f.state();
    assert_eq!(state.through(), head);
    let basis = read_basis(head);
    let scope = AccountScope {
        accounts: vec![],
        components: vec![component],
    };
    let query = QueryV1::QueryPosition(PositionQueryV1 {
        basis: basis.clone(),
        scope: scope.clone(),
    });
    let response = f.service.query(f.ctx(), query).await.unwrap();
    assert_eq!(response.processed_head, head);
    let expected = PositionEngine::query(&state, &basis, &scope).unwrap();
    assert_eq!(response.output, QueryOutputV1::Position(expected));
}

/// Connections S1 and S2.
const S1: u32 = 801;
const S2: u32 = 802;
/// Every balance is as of this date.
const AS_OF: &str = "2026-11-05";

/// Components A and B on S1, and C on S2. B also has an alias on S2.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Name {
    A,
    B,
    C,
}

const NAMES: [Name; 3] = [Name::A, Name::B, Name::C];

impl Name {
    fn index(self) -> u128 {
        match self {
            Name::A => 0,
            Name::B => 1,
            Name::C => 2,
        }
    }
    fn account(self) -> AccountId {
        support::id::<AccountId>(1703 + 10 * self.index())
    }
    /// The test host authorizes queries that name record 700 only, so the
    /// component a test reads, its focus, is record 700.
    fn component(self, focus: Name) -> ComponentId {
        if self == focus {
            support::id(700)
        } else {
            support::id(710 + 10 * self.index())
        }
    }
}

fn alias(connection: u32, original_id: &str) -> SourceAliasV1 {
    SourceAliasV1 {
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(connection),
            device_id: None,
        },
        original_id: original_id.into(),
    }
}

/// A position read at `head` for 15 November.
fn read_basis(head: CommitSeq) -> ReadBasis {
    serde_json::from_value(serde_json::json!({
        "dataset_id": support::id::<DatasetId>(1000),
        "through_commit": head,
        "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"},
        "evaluation_instant": "2026-11-15T12:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

/// A service whose genesis retains one balance for A, two for B with the
/// same as-of date that disagree (one per connection), and one for C. Owner
/// commands then declare the three components.
struct World {
    dir: tempfile::TempDir,
    f: support::Fixture,
    focus: Name,
}

impl World {
    async fn new(focus: Name) -> Self {
        Self::with_planner(focus, Arc::new(DomainPlanner)).await
    }

    async fn with_planner(focus: Name, planner: Arc<dyn CommandPlanner>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        // Observation `n`, its connection, original ID and amount.
        let balances = [
            (3000, S1, "A-1", 1000),
            (3010, S1, "B-1", 500),
            (3020, S2, "B-2", 600),
            (3030, S2, "C-1", 300),
        ];
        let texts = balances.map(|(n, ..)| format!("synthetic balance {n}"));
        let evidence: Vec<RetainedEvidence> = balances
            .iter()
            .zip(&texts)
            .map(|(&(n, _, _, value), text)| RetainedEvidence {
                n,
                value,
                day: AS_OF,
                kind: ObservationKind::Balance,
                text,
            })
            .collect();
        // Trusted synthetic history: no parser emits balance kinds yet.
        let (mut f, _) = bootstrap_genesis(
            &dir.path().join("policy.db"),
            &evidence,
            |n, observation, product| {
                let (_, connection, original_id, _) = balances.iter().find(|b| b.0 == n).unwrap();
                observation.source.connection_id = fixture::id(*connection);
                observation.original_ids = vec![(*original_id).into()];
                product.balance_kinds = vec![BalanceFacetKindV1 {
                    facet: product.product.facets[0].lineage_key,
                    kind: BalanceKindV1::Posted,
                }];
            },
            planner,
            &[],
        )
        .await;
        for name in NAMES {
            let mut request = fixture::catalog();
            request.revision_id = support::id(1702 + 10 * name.index());
            request.catalog.component_id = name.component(focus);
            request.catalog.account_id = name.account();
            request.ownership.account_id = name.account();
            request.catalog.display_name = format!("Synthetic {name:?}");
            request.catalog.aliases = match name {
                Name::A => vec![alias(S1, "A-1")],
                Name::B => vec![alias(S1, "B-1"), alias(S2, "B-2")],
                Name::C => vec![alias(S2, "C-1")],
            };
            submit(
                &mut f,
                57_100 + name.index(),
                OperationV1::SetAccountCatalog(request),
            )
            .await;
        }
        Self { dir, f, focus }
    }

    async fn head(&self) -> CommitSeq {
        self.f.prefix().await.through
    }

    /// A body for command `n` at the current head.
    async fn body(&self, n: u128, request: SetDatasetPolicyV1) -> CommandBodyV1 {
        let mut body = self.f.body(n);
        body.expected_head = self.head().await;
        body.operation = OperationV1::SetDatasetPolicy(request);
        body
    }

    /// The focus component's position through the service at `basis`.
    async fn query(&self, basis: &ReadBasis) -> PositionResponseV1 {
        let query = QueryV1::QueryPosition(PositionQueryV1 {
            basis: basis.clone(),
            scope: AccountScope {
                accounts: vec![],
                components: vec![self.focus.component(self.focus)],
            },
        });
        let response = self.f.service.query(self.f.ctx(), query).await.unwrap();
        let QueryOutputV1::Position(position) = response.output else {
            panic!("a position response")
        };
        position
    }

    /// Previews and commits `request` as command `n`, after checking that
    /// the preview lists the revision and the accounts of `affected`. Returns
    /// the focus component's position before and after, and the result. The
    /// position before is also what history replayed through the prior
    /// commit gives.
    async fn change(
        &mut self,
        n: u128,
        request: SetDatasetPolicyV1,
        affected: &[Name],
    ) -> (PositionResponseV1, PositionResponseV1, CommandResultV1) {
        let prior = self.head().await;
        let before = self.query(&read_basis(prior)).await;
        let body = self.body(n, request).await;
        let preview = self
            .f
            .service
            .preview(self.f.ctx(), body.clone())
            .await
            .unwrap();
        let mut accounts: Vec<AccountId> = affected.iter().map(|n| n.account()).collect();
        accounts.sort();
        assert_eq!(preview.effects.accounts, accounts);
        assert_eq!(preview.approval_scope.accounts, accounts);
        assert_eq!(preview.approval_scope.operation, DecisionKind::Policy);
        assert!(preview.effects.invalidations.is_empty());
        assert!(preview.effects.amounts.is_empty());
        let result = self
            .f
            .service
            .submit(self.f.ctx(), body.clone(), self.f.approve(&body).await)
            .await
            .unwrap();
        assert_eq!(result.commit, Some(CommitSeq(prior.0 + 1)));
        assert_eq!(result.effects, preview.effects);
        let state = self.f.state();
        // The preview's one record is the committed revision.
        let [revision] = result.effects.records.as_slice() else {
            panic!("one revision")
        };
        assert!(matches!(
            state.records().get(revision),
            Some(AuthoritativeRecordV1::DatasetPolicyRevision(_))
        ));
        let after = self.query(&read_basis(state.through())).await;
        // A query at the prior commit still reads as before the change.
        assert_eq!(self.query(&read_basis(prior)).await, before);
        // A query replayed through the prior commit reads as before.
        let store = open(&self.dir.path().join("policy.db")).await;
        let witness = open(&self.dir.path().join(format!("witness-{}.db", prior.0))).await;
        let replayed = replay_through(&store.history(), prior, &witness).await;
        witness.close().await.unwrap();
        store.close().await.unwrap();
        let scope = AccountScope {
            accounts: vec![],
            components: vec![self.focus.component(self.focus)],
        };
        assert_eq!(
            PositionEngine::query(&replayed, &read_basis(prior), &scope).unwrap(),
            before
        );
        (before, after, result)
    }
}

/// A revision of the bootstrap policy family, in effect on every day, that
/// changes no field yet.
fn policy(prior_version: Option<u32>) -> SetDatasetPolicyV1 {
    SetDatasetPolicyV1 {
        policy_id: fixture::id(104),
        prior_version,
        effective_scope: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        ownership_perimeter: None,
        source_priority: None,
        freshness_thresholds: None,
        timezone: None,
        reporting_currency: None,
    }
}

fn change<T>(head: CommitSeq, value: SourceValue<T>) -> Option<PolicyChangeV1<T>> {
    Some(PolicyChangeV1 {
        value,
        basis: read_basis(head),
    })
}

/// A first revision whose perimeter gives A `numerator`/2 and keeps B and C
/// at their catalog shares of 1/1.
fn perimeter(head: CommitSeq, numerator: i64) -> SetDatasetPolicyV1 {
    let share = |name: Name, numerator, denominator| OwnershipV1 {
        account_id: name.account(),
        share: Fraction::new(numerator, denominator).unwrap(),
    };
    let mut request = policy(None);
    request.ownership_perimeter = change(
        head,
        SourceValue::Known(vec![
            share(Name::A, numerator, 2),
            share(Name::B, 1, 1),
            share(Name::C, 1, 1),
        ]),
    );
    request
}

#[tokio::test]
async fn cur_018_policy_commands_authorized_and_versioned() {
    let counting = Arc::new(Counting::default());
    let world = World::with_planner(Name::A, counting.clone()).await;
    let prepared = counting.prepared.load(SeqCst);
    let head = world.head().await;
    let next = CommitSeq(head.0 + 1);
    let body = world.body(57_001, perimeter(head, 1)).await;

    // A client the host does not grant the command is refused before any
    // plan is prepared, at preview and at submit, and so is a submit that
    // presents another capability.
    world.f.host.unrelated.store(true, SeqCst);
    let refused = world.f.service.preview(world.f.ctx(), body.clone()).await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::Unauthorized);
    let refused = world
        .f
        .service
        .submit(world.f.ctx(), body.clone(), world.f.auth(None))
        .await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::Unauthorized);
    world.f.host.unrelated.store(false, SeqCst);
    let mut forged = world.f.auth(None);
    forged.capability = "synthetic-capability-forged".into();
    let refused = world
        .f
        .service
        .submit(world.f.ctx(), body.clone(), forged)
        .await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::Unauthorized);
    assert_eq!(counting.prepared.load(SeqCst), prepared);
    assert_eq!(world.head().await, head);

    // Two approved requests name the same prior version. The first commits.
    // The second, now naming a stale prior version, is refused at submit and
    // the head does not move.
    let rival = world.body(57_002, perimeter(head, 2)).await;
    let rival_auth = world.f.approve(&rival).await;
    let first = world
        .f
        .service
        .submit(world.f.ctx(), body.clone(), world.f.approve(&body).await)
        .await
        .unwrap();
    assert_eq!(first.state, CommandState::Committed);
    assert_eq!(first.commit, Some(next));
    let refused = world
        .f
        .service
        .submit(world.f.ctx(), rival, rival_auth)
        .await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::StaleBasis);
    assert_eq!(world.head().await, next);
    // Restated at the new head, the stale prior version has no plan to
    // approve.
    let restated = world.body(57_003, perimeter(next, 2)).await;
    let refused = world.f.service.preview(world.f.ctx(), restated).await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::InvalidReference);
    assert_eq!(world.head().await, next);

    // An identical retry returns the original result without a second
    // commit, and the same command ID with a changed body is refused.
    let retry = world
        .f
        .service
        .submit(world.f.ctx(), body.clone(), world.f.auth(None))
        .await
        .unwrap();
    assert_eq!(retry, first);
    let mut changed = body;
    changed.operation = OperationV1::SetDatasetPolicy(perimeter(head, 2));
    let refused = world
        .f
        .service
        .submit(world.f.ctx(), changed, world.f.auth(None))
        .await;
    assert_eq!(refused.unwrap_err().class, ErrorClass::InvalidReference);
    assert_eq!(world.head().await, next);
}

#[tokio::test]
async fn cur_018_policy_freshness_edit_affects_only_its_source() {
    let mut world = World::new(Name::C).await;
    let head = world.head().await;
    let mut request = policy(None);
    request.freshness_thresholds = change(
        head,
        SourceValue::Known(vec![FreshnessThresholdV1 {
            source: FreshnessSourceV1::Connection(fixture::id(S2)),
            seconds: Seconds(604_800),
        }]),
    );
    let (before, after, _) = world.change(57_010, request, &[Name::C]).await;
    let label = |status, threshold| {
        vec![FreshnessV1 {
            source: fixture::id(3030),
            status,
            as_of: fixture::date(AS_OF),
            threshold_seconds: Seconds(threshold),
        }]
    };
    // Even the latest instant 5 November can mean is more than seven days
    // before the evaluation instant.
    assert_eq!(after.freshness, label(FreshnessStatus::Stale, 604_800));
    assert_eq!(before.freshness, label(FreshnessStatus::NotAssessed, 0));
    assert_eq!(after.selected_basis, before.selected_basis);
}

#[tokio::test]
async fn cur_018_policy_priority_edit_affects_only_ties() {
    let mut world = World::new(Name::B).await;
    let head = world.head().await;
    let mut request = policy(None);
    request.source_priority = change(
        head,
        SourceValue::Known(vec![fixture::id(S2), fixture::id(S1)]),
    );
    let (before, after, _) = world.change(57_020, request, &[Name::B]).await;
    let conflict = MissingInputV1::Conflict;
    assert_eq!(after.selected_basis, vec![fixture::id(3020)]);
    assert!(!after.missing_inputs.contains(&conflict));
    assert!(before.selected_basis.is_empty());
    assert!(before.missing_inputs.contains(&conflict));
}

/// A client reads A and then B as two pages at one basis. A source priority
/// edit that changes B's selection commits between the pages, and the second
/// page still answers at the first page's commit.
#[tokio::test]
async fn a_commit_between_pages_leaves_the_second_page_at_their_basis() {
    let world = World::new(Name::A).await;
    world.f.host.every_record.store(true, SeqCst);
    let head = world.head().await;
    let page = |name: Name, through: CommitSeq| {
        QueryV1::QueryPosition(PositionQueryV1 {
            basis: read_basis(through),
            scope: AccountScope {
                accounts: vec![],
                components: vec![name.component(Name::A)],
            },
        })
    };
    let QueryV1::QueryPosition(b_at_head) = page(Name::B, head) else {
        unreachable!()
    };
    let expected =
        PositionEngine::query(&world.f.state(), &b_at_head.basis, &b_at_head.scope).unwrap();
    // B's two balances share an as-of date and disagree.
    assert!(expected.missing_inputs.contains(&MissingInputV1::Conflict));
    let first = world.f.service.query(world.f.ctx(), page(Name::A, head));
    assert_eq!(first.await.unwrap().processed_head, head);

    let mut request = policy(None);
    request.source_priority = change(
        head,
        SourceValue::Known(vec![fixture::id(S2), fixture::id(S1)]),
    );
    let body = world.body(57_050, request).await;
    let approval = world.f.approve(&body).await;
    let result = world.f.service.submit(world.f.ctx(), body, approval).await;
    let next = CommitSeq(head.0 + 1);
    assert_eq!(result.unwrap().commit, Some(next));

    // The second page names the newer head beside the first page's basis,
    // which marks it historical, and B still conflicts there.
    let second = world.f.service.query(world.f.ctx(), page(Name::B, head));
    let second = second.await.unwrap();
    assert_eq!(second.processed_head, next);
    assert_eq!(second.basis, b_at_head.basis);
    assert_eq!(second.output, QueryOutputV1::Position(expected));
    // At the new head the priority selects S2's balance.
    let current = world.f.service.query(world.f.ctx(), page(Name::B, next));
    let QueryOutputV1::Position(current) = current.await.unwrap().output else {
        panic!("a position response")
    };
    assert_eq!(current.selected_basis, vec![fixture::id(3020)]);
}

#[tokio::test]
async fn cur_018_policy_ownership_edit_affects_only_named_account() {
    let mut world = World::new(Name::A).await;
    let head = world.head().await;
    let (before, after, _) = world.change(57_030, perimeter(head, 1), &[Name::A]).await;
    assert_eq!(before.aggregate, AggregateV1::Exact(fixture::dollars(1000)));
    assert_eq!(after.aggregate, AggregateV1::Exact(fixture::dollars(500)));
}

#[tokio::test]
async fn cur_018_policy_unknown_not_defaulted() {
    let mut world = World::new(Name::A).await;
    let head = world.head().await;
    let mut request = policy(None);
    request.timezone = change(head, SourceValue::Unknown);
    request.reporting_currency = change(head, SourceValue::Unknown);
    let (_, after, result) = world.change(57_040, request, &NAMES).await;
    let state = world.f.service.verified_projection().unwrap();
    let Some(AuthoritativeRecordV1::DatasetPolicyRevision(revision)) =
        state.records().get(&result.effects.records[0])
    else {
        panic!("the committed revision")
    };
    assert_eq!(
        revision.timezone.as_ref().map(|c| &c.value),
        Some(&SourceValue::Unknown)
    );
    assert_eq!(
        revision.reporting_currency.as_ref().map(|c| &c.value),
        Some(&SourceValue::Unknown)
    );
    // Every component is omitted for the unknown reporting currency, so the
    // aggregate has no total in any unit. The service reads the focus
    // component; the position engine reads all three at the same head.
    let everything = PositionEngine::query(
        &state,
        &read_basis(state.through()),
        &AccountScope {
            accounts: vec![],
            components: NAMES.iter().map(|n| n.component(Name::A)).collect(),
        },
    )
    .unwrap();
    for response in [&after, &everything] {
        let AggregateV1::Indeterminate {
            components,
            obstructions,
        } = &response.aggregate
        else {
            panic!("no total: {:?}", response.aggregate)
        };
        assert_eq!(components.len(), response.scope.components.len());
        assert_eq!(
            obstructions,
            &vec![AggregateObstructionV1::UnknownReportingCurrency]
        );
    }
    // No zone and no reporting unit stands in for either unknown.
    let usd = serde_json::to_string(&fixture::id::<UnitId>(1)).unwrap();
    let revision = serde_json::to_string(revision).unwrap();
    assert!(!revision.contains("\"zone\"") && !revision.contains(&usd));
    for response in [&after, &everything] {
        assert!(
            !serde_json::to_string(response)
                .unwrap()
                .contains("\"zone\"")
        );
    }
}
