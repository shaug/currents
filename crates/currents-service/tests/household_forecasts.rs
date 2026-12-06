//! CUR-027: `RunForecast` through the real encrypted service, over inputs
//! the service gathers from its verified state. All input is synthetic.
use currents_planning::{
    calendar::CalendarEngine, commitments::CommitmentEngine, forecast::ForecastEngine,
};
use currents_protocol::{CommandBodyV1, OperationV1, QueryOutputV1, QueryV1, decode};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner};
use currents_types::{
    errors::{EngineError, ErrorClass},
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, ObservationKind, SourceAliasV1, SourceIdentityV1,
    },
    ids::{AccountId, CommitSeq, DatasetId, RecordId},
    planning::{
        AssumptionVersionV1, CivilDateV1, CommitmentKindV1, CommitmentV1, CommitmentVersionV1,
        ForecastAssumptionV1, ForecastMonthsV1, ForecastRequestV1, ForecastRunV1,
        ForecastVariantV1, MonthlyRecurrenceV1, OccurrenceMatchV1, PlanningAmountsV1,
        RecurrenceDayV1, RecurrenceV1, ScenarioV1, StartingInclusionV1, StartingUncertaintyKindV1,
    },
    records::RevisionV1,
    time::{DateBasis, DateScope, ReadBasis, SourceValue},
};
use std::sync::Arc;

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use fixture::TermsMut;
use refusal::refuses;
use support_financial::*;

/// Checking holds the posted balance; savings, which the transfer also
/// touches, holds none. The expense account takes the purchase's other side.
const CHECKING: u32 = 10;
const SAVINGS: u32 = 20;
const EXPENSE: u32 = 30;
/// The genesis observation of checking's posted balance of 1000 USD on
/// 5 November.
const BALANCE: u32 = 3000;
/// The CSV row of -96 USD on checking on 10 November. Its adoption is
/// `ROW + 100` and its leg `ROW + 101`.
const ROW: u32 = 200;

/// The operation of the golden command `kind` in the contract fixtures.
fn golden(kind: &str) -> OperationV1 {
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/v1/specified-commands.json"
    ))
    .unwrap();
    let case = cases
        .into_iter()
        .find(|c| c["operation"]["kind"] == kind)
        .unwrap();
    decode::<CommandBodyV1>(&serde_json::to_vec(&case).unwrap())
        .unwrap()
        .operation
}

fn day(text: &str) -> CivilDateV1 {
    serde_json::from_value(serde_json::json!(text)).unwrap()
}

fn calendar() -> CalendarEngine {
    let (zone, tzif) = jiff_tzdb::get("America/New_York").unwrap();
    CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif).unwrap()
}

/// A monthly transfer of 100 USD from checking to savings on the 10th.
fn transfer() -> CommitmentV1 {
    let OperationV1::SetCommitment(mut c) = golden("SetCommitment") else {
        panic!("a commitment")
    };
    *c.calendar_data = calendar().calendar_data();
    c.id = fixture::id(9700);
    c.revision = RevisionV1::first(c.id);
    c.kind = CommitmentKindV1::Transfer;
    c.amounts = PlanningAmountsV1::Nominal(fixture::dollars(100));
    c.recurrence = RecurrenceV1::Monthly(MonthlyRecurrenceV1 {
        interval: 1,
        day: Some(RecurrenceDayV1::Day(10)),
    });
    c.due_date = day("2026-11-10");
    c.start = day("2026-11-10");
    let mut sent = c.legs[0].clone();
    sent.id = fixture::id(9701);
    sent.account_id = fixture::id(CHECKING);
    sent.amounts = PlanningAmountsV1::Nominal(fixture::dollars(-100));
    let mut received = sent.clone();
    received.id = fixture::id(9702);
    received.account_id = fixture::id(SAVINGS);
    received.amounts = c.amounts.clone();
    c.legs = vec![sent, received];
    c.provenance.evidence = vec![];
    c
}

/// A spending assumption on checking, with the transfer's provenance.
fn assumption() -> ForecastAssumptionV1 {
    let id = fixture::id(9710);
    ForecastAssumptionV1 {
        id,
        revision: RevisionV1::first(id),
        account: fixture::id(CHECKING),
        category: None,
        dates: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        exclusions: vec![],
        amounts: PlanningAmountsV1::Nominal(fixture::dollars(-50)),
        provenance: transfer().provenance,
    }
}

/// The basis through `through`, on 15 November 2026.
fn read_basis(through: CommitSeq) -> ReadBasis {
    serde_json::from_value(serde_json::json!({
        "dataset_id": support::id::<DatasetId>(1000),
        "through_commit": through,
        "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"},
        "evaluation_instant": "2026-11-15T12:00:00Z",
        "query_semantics_version": 1,
        "selection_policy_version": 1,
        "unit_catalog_version": 1
    }))
    .unwrap()
}

/// A three-month run from 5 November at `through`, of the transfer and the
/// assumption through scenario 9720.
fn request(through: CommitSeq) -> ForecastRequestV1 {
    ForecastRequestV1 {
        basis: read_basis(through),
        start: day("2026-11-05"),
        months: ForecastMonthsV1::Three,
        commitment_versions: vec![CommitmentVersionV1 {
            identity: fixture::id(9700),
            version: 1,
        }],
        assumption_versions: vec![AssumptionVersionV1 {
            identity: fixture::id(9710),
            version: 1,
        }],
        scenario: fixture::id(9720),
    }
}

/// The run the service answers for `request`.
async fn forecast(
    f: &support::Fixture,
    request: ForecastRequestV1,
) -> Result<(CommitSeq, ForecastRunV1), EngineError> {
    let response = f
        .service
        .query(f.ctx(), QueryV1::RunForecast(request))
        .await?;
    let QueryOutputV1::Forecast(run) = response.output else {
        panic!("a forecast")
    };
    Ok((response.processed_head, run))
}

#[tokio::test]
async fn cur_027_route_replay_run() {
    let dir = tempfile::tempdir().unwrap();
    let balance = RetainedEvidence {
        n: BALANCE,
        value: 1000,
        day: "2026-11-05",
        kind: ObservationKind::Balance,
        text: "synthetic checking balance",
    };
    let (mut f, _) = bootstrap_genesis_in(
        &dir.path().join("forecasts.db"),
        &[balance],
        |_, _, product| {
            product.balance_kinds = vec![BalanceFacetKindV1 {
                facet: product.product.facets[0].lineage_key,
                kind: BalanceKindV1::Posted,
            }];
        },
        Arc::new(DomainPlanner),
        &[],
        Some("America/New_York"),
    )
    .await;
    // Checking's alias binds the balance's observation.
    for (n, mut operation) in template_catalog_commands(&fixture::monetary_state()) {
        if let OperationV1::SetAccountCatalog(request) = &mut operation
            && request.catalog.account_id == fixture::id(CHECKING)
        {
            request.catalog.aliases = vec![SourceAliasV1 {
                source: SourceIdentityV1 {
                    source: "synthetic".into(),
                    connection_id: fixture::id(102),
                    device_id: None,
                },
                original_id: "fixture-only".into(),
            }];
        }
        submit(&mut f, n, operation).await;
    }
    let mut savings = fixture::catalog();
    savings.revision_id = fixture::id(SAVINGS + 2);
    savings.catalog.component_id = fixture::id(SAVINGS + 1);
    savings.catalog.account_id = fixture::id(SAVINGS);
    savings.ownership.account_id = savings.catalog.account_id;
    savings.catalog.display_name = "Synthetic savings".into();
    submit(&mut f, 61_001, OperationV1::SetAccountCatalog(savings)).await;

    // A 96 USD payment from checking posts on 10 November, after the
    // balance's boundary.
    publish_csv(&mut f, ROW, "1", "2026-11-10").await;
    let mut paid = fixture::posted(csv_binding(ROW), ROW + 100, EXPENSE);
    let posted = fixture::date("2026-11-10");
    for item in &mut paid.legs {
        item.leg.effective = posted.clone();
        item.leg.posting = posted.clone();
    }
    let terms = paid.terms_mut();
    terms.bookkeeping_date = posted.clone();
    for posting in &mut terms.postings {
        posting.effective = posted.clone();
        posting.posting = posted.clone();
    }
    submit(&mut f, 61_002, OperationV1::AdoptActivity(paid)).await;
    let bill = transfer();
    submit(&mut f, 61_003, OperationV1::SetCommitment(bill.clone())).await;
    submit(
        &mut f,
        61_004,
        OperationV1::SetForecastAssumption(assumption()),
    )
    .await;
    let scenario = ScenarioV1 {
        id: fixture::id(9720),
        revision: RevisionV1::first(fixture::id(9720)),
        basis: read_basis(f.state().through()),
        commitments: vec![bill.id],
        assumptions: vec![fixture::id(9710)],
    };
    submit(&mut f, 61_005, OperationV1::SetScenario(scenario.clone())).await;
    let unmatched = f.state().through();

    // The payment matches 96 USD of the transfer's checking leg on
    // 10 November.
    let occurrences = CommitmentEngine::new(calendar())
        .expand_history([&bill], day("2026-11-05").0, 3)
        .unwrap();
    let due: Vec<_> = occurrences.iter().map(|o| o.due_date).collect();
    assert_eq!(due, ["2026-11-10", "2026-12-10", "2027-01-10"].map(day));
    let first = &occurrences[0];
    let allocation = OccurrenceMatchV1 {
        id: fixture::id(9800),
        occurrence: first.key.clone(),
        planned_leg: fixture::id(9701),
        economic_leg: fixture::id(ROW + 101),
        allocation_version: 1,
        amount: fixture::amount(-96),
        inclusion: StartingInclusionV1::Unknown,
        pending: false,
    };
    submit(
        &mut f,
        61_006,
        OperationV1::SetOccurrenceMatch(allocation.clone()),
    )
    .await;
    let head = f.state().through();

    // The run holds the named revisions, the expanded occurrences, checking's
    // starting position with the match after its boundary, and the checking
    // leg's consumptions. Savings has no balance, so it gets no position.
    let (processed, run) = forecast(&f, request(head)).await.unwrap();
    assert_eq!(processed, head);
    let inputs = &run.expanded_inputs;
    assert_eq!(inputs.scenario, scenario);
    assert_eq!(inputs.commitments, std::slice::from_ref(&bill));
    assert_eq!(inputs.assumptions, [assumption()]);
    assert_eq!(inputs.occurrences, occurrences);
    let after = OccurrenceMatchV1 {
        inclusion: StartingInclusionV1::AfterStartingBoundary,
        ..allocation
    };
    let [position] = inputs.starting_positions.as_slice() else {
        panic!("one starting position")
    };
    let checking: AccountId = fixture::id(CHECKING);
    assert_eq!(position.account, checking);
    assert_eq!(position.as_of, day("2026-11-05"));
    assert_eq!(position.amount, SourceValue::Known(fixture::dollars(1000)));
    assert_eq!(position.selected_basis, [fixture::id::<RecordId>(BALANCE)]);
    assert_eq!(position.inclusion_map, std::slice::from_ref(&after));
    // The balance is dated before the requested date.
    assert_eq!(
        position.uncertainty,
        [StartingUncertaintyKindV1::BoundaryBeforeStart]
    );
    assert_eq!(inputs.matches, [after]);
    let residuals: Vec<_> = (inputs.consumptions.iter())
        .map(|c| (c.occurrence.clone(), c.planned_leg, c.applied, c.residual))
        .collect();
    let leg = fixture::id(9701);
    let expected: Vec<_> = (occurrences.iter())
        .zip([(-96, -4), (0, -100), (0, -100)])
        .map(|(o, (applied, residual))| {
            let applied = fixture::amount(applied);
            (o.key.clone(), leg, applied, fixture::amount(residual))
        })
        .collect();
    assert_eq!(residuals, expected);
    assert_eq!(run, ForecastEngine::run(&request(head), inputs).unwrap());
    let base = (run.outputs.iter())
        .find(|o| o.variant == ForecastVariantV1::Base)
        .expect("a base output");
    assert_eq!(base.omitted_accounts, [fixture::id::<AccountId>(SAVINGS)]);
    // 1000 less the 96 payment, its 4 residual and two more transfers.
    let [minimum] = base.minimum_balances.as_slice() else {
        panic!("one minimum")
    };
    assert_eq!(minimum.date, SourceValue::Known(day("2027-01-10")));
    assert_eq!(minimum.amount, SourceValue::Known(fixture::dollars(700)));

    // Each request check refuses before gathering.
    let outside = CommitmentVersionV1 {
        identity: fixture::id(9750),
        version: 1,
    };
    let missing = CommitmentVersionV1 {
        identity: bill.id,
        version: 2,
    };
    let named = request(head).commitment_versions;
    let repeated = [named.clone(), named].concat();
    let cases = [
        (vec![outside], fixture::id(9750)),
        (vec![missing], bill.id),
        (repeated, bill.id),
    ];
    for (versions, named) in cases {
        let mut wrong = request(head);
        wrong.commitment_versions = versions;
        let refusal = refuses(forecast(&f, wrong).await, "commitment_versions");
        assert_eq!(refusal.affected_scope, [RecordId::from(named)]);
    }
    let mut unknown = request(head);
    unknown.scenario = fixture::id(9799);
    refuses(forecast(&f, unknown).await, "scenario");
    let mut later = request(head);
    later.start = day("2026-11-16");
    refuses(forecast(&f, later).await, "start");

    // At the commit before the match, the run reads that commit's state: no
    // match, so the first transfer stays fully expected.
    let (processed, earlier) = forecast(&f, request(unmatched)).await.unwrap();
    assert_eq!(processed, head);
    let inputs = &earlier.expanded_inputs;
    assert_eq!(earlier.request.basis.through_commit, unmatched);
    assert!(inputs.matches.is_empty());
    assert!(inputs.starting_positions[0].inclusion_map.is_empty());
    let first = &inputs.consumptions[0];
    assert_eq!(
        (first.applied, first.residual),
        (fixture::amount(0), fixture::amount(-100))
    );
    assert_eq!(
        earlier,
        ForecastEngine::run(&request(unmatched), inputs).unwrap()
    );
}

#[tokio::test]
async fn cur_027_run_before_recovery() {
    let f = support::Fixture::with_planner(Arc::new(DomainPlanner)).await;
    let through = f.state().through();
    // A reopened service has no verified prefix until it recovers.
    let service = f.reopen().await;
    let query = QueryV1::RunForecast(request(through));
    let refused = service.query(f.ctx(), query.clone()).await.unwrap_err();
    assert_eq!(refused.class, ErrorClass::IncompleteBasis);
    // Once it recovers, the request reaches its checks.
    support::recover_service(&service).await;
    refuses(service.query(f.ctx(), query).await, "scenario");
}
