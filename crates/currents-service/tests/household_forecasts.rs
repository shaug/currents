//! CUR-027: `RunForecast`, `SaveForecast` and `CompareForecast` through the
//! real encrypted service, over inputs the service gathers from its verified
//! state, and CUR-038: the planning query that lists those inputs and the
//! saved runs. All input is synthetic.
use currents_domain::paging::{Listing, Pager};
use currents_planning::{
    calendar::CalendarEngine, commitments::CommitmentEngine, forecast::ForecastEngine,
};
use currents_protocol::{
    CommandBodyV1, OperationV1, PlanningQueryV1, PreviewV1, QueryOutputV1, QueryV1,
    canonical_bytes, decode,
};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner, ReadScope};
use currents_types::{
    errors::{EngineError, ErrorClass},
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, ObservationKind, SourceAliasV1, SourceIdentityV1,
    },
    ids::{AccountId, CommitSeq, CommitmentId, DatasetId, ForecastRunId, Ordinal, RecordId},
    ledger::{
        AccountClass, CorrectionChangeV1, CorrectionRequestV1, CorrectionV1, DecisionKind,
        NormalSign,
    },
    planning::{
        AssumptionVersionV1, CivilDateV1, CommitmentKindV1, CommitmentSupersessionV1, CommitmentV1,
        CommitmentVersionV1, ForecastAssumptionV1, ForecastComparisonRequestV1,
        ForecastComparisonV1, ForecastMonthsV1, ForecastRequestV1, ForecastRunV1,
        ForecastStartingPositionV1, ForecastVariantV1, MonthlyRecurrenceV1, OccurrenceKeyV1,
        OccurrenceMatchV1, OccurrenceRemapV1, OccurrenceStatusV1, OccurrenceV1,
        PlannedLegConsumptionV1, PlanningAmountsV1, PlanningEmptyV1, PlanningExceptionActionV1,
        PlanningExceptionV1, PlanningListingV1, PlanningPageV1, RecurrenceDayV1, RecurrenceV1,
        SavedRunV1, ScenarioV1, StartingInclusionV1, StartingUncertaintyKindV1,
    },
    recognition::ActivityRequestV1,
    records::{AuthoritativeRecordV1, RevisionV1},
    state::DomainState,
    time::{DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use std::sync::{Arc, atomic::Ordering::SeqCst};

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "support/generations.rs"]
#[allow(dead_code)]
mod generations;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "support/segments.rs"]
#[allow(dead_code)]
mod segments;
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
/// The adoption that corrects the payment's date. Its leg is `MOVED + 1`.
const MOVED: u32 = 9900;
/// A card account, and the genesis observation of its posted balance.
const CARD: u32 = 90;
const CARD_BALANCE: u32 = 3010;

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
    transfer_of(100)
}

/// A monthly transfer of `dollars` USD from checking to savings on the 10th.
fn transfer_of(dollars: i128) -> CommitmentV1 {
    let OperationV1::SetCommitment(mut c) = golden("SetCommitment") else {
        panic!("a commitment")
    };
    *c.calendar_data = calendar().calendar_data();
    c.id = fixture::id(9700);
    c.revision = RevisionV1::first(c.id);
    c.kind = CommitmentKindV1::Transfer;
    c.amounts = PlanningAmountsV1::Nominal(fixture::dollars(dollars));
    c.recurrence = RecurrenceV1::Monthly(MonthlyRecurrenceV1 {
        interval: 1,
        day: Some(RecurrenceDayV1::Day(10)),
    });
    c.due_date = day("2026-11-10");
    c.start = day("2026-11-10");
    let mut sent = c.legs[0].clone();
    sent.id = fixture::id(9701);
    sent.account_id = fixture::id(CHECKING);
    sent.amounts = PlanningAmountsV1::Nominal(fixture::dollars(-dollars));
    let mut received = sent.clone();
    received.id = fixture::id(9702);
    received.account_id = fixture::id(SAVINGS);
    received.amounts = c.amounts.clone();
    c.legs = vec![sent, received];
    c.provenance.evidence = vec![];
    c
}

/// A spending assumption on checking, with the transfer's provenance. Its
/// dates end before the horizon, so it spreads nothing over the run's days.
fn assumption() -> ForecastAssumptionV1 {
    let id = fixture::id(9710);
    ForecastAssumptionV1 {
        id,
        revision: RevisionV1::first(id),
        account: fixture::id(CHECKING),
        category: None,
        dates: DateScope {
            start: None,
            end: Some(day("2026-10-31").0),
            basis: DateBasis::Effective,
        },
        exclusions: vec![],
        amounts: PlanningAmountsV1::Nominal(fixture::dollars(-50)),
        provenance: transfer().provenance,
    }
}

/// The basis through `through`, on 15 November 2026.
fn read_basis(through: CommitSeq) -> ReadBasis {
    read_basis_on(through, "2026-11-15")
}

/// The basis through `through`, on `on`.
fn read_basis_on(through: CommitSeq, on: &str) -> ReadBasis {
    serde_json::from_value(serde_json::json!({
        "dataset_id": support::id::<DatasetId>(1000),
        "through_commit": through,
        "effective_scope": {"start": null, "end": on, "basis": "Effective"},
        "evaluation_instant": format!("{on}T12:00:00Z"),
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

/// The household the route tests share, with the commit before its match.
struct Household {
    f: support::Fixture,
    bill: CommitmentV1,
    scenario: ScenarioV1,
    allocation: OccurrenceMatchV1,
    occurrences: Vec<OccurrenceV1>,
    unmatched: CommitSeq,
}

/// The posted 96 USD payment from checking of CSV row `ROW` on `day`, as
/// adoption `n`.
fn payment(n: u32, day: &str) -> ActivityRequestV1 {
    let mut paid = fixture::posted(csv_binding(ROW), n, EXPENSE);
    let posted = fixture::date(day);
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
    paid
}

/// Checking's 1000 USD balance on 5 November, `bill`, the assumption and
/// their scenario, in a service at `path`.
async fn planned(path: &std::path::Path, bill: &CommitmentV1) -> (support::Fixture, ScenarioV1) {
    let balance = RetainedEvidence {
        n: BALANCE,
        value: 1000,
        day: "2026-11-05",
        kind: ObservationKind::Balance,
        text: "synthetic checking balance",
    };
    planned_with(path, std::slice::from_ref(bill), &[balance]).await
}

/// `bills`, the assumption and their scenario, in a service at `path` whose
/// genesis holds `evidence`. Each balance is a posted one, on the card when
/// it is observation `CARD_BALANCE` and on checking otherwise.
async fn planned_with(
    path: &std::path::Path,
    bills: &[CommitmentV1],
    evidence: &[RetainedEvidence<'_>],
) -> (support::Fixture, ScenarioV1) {
    let (mut f, _) = bootstrap_genesis_in(
        path,
        evidence,
        |n, observation, product| {
            if product.product.facets[0].kind == ObservationKind::Balance {
                product.balance_kinds = vec![BalanceFacetKindV1 {
                    facet: product.product.facets[0].lineage_key,
                    kind: BalanceKindV1::Posted,
                }];
            }
            if n == CARD_BALANCE {
                observation.original_ids = vec!["card-only".into()];
            }
        },
        Arc::new(DomainPlanner),
        &[],
        Some("America/New_York"),
    )
    .await;
    let scenario = furnish(&mut f, bills).await;
    (f, scenario)
}

/// The accounts' catalogs, `bills`, the assumption and their scenario.
/// Checking's alias binds the observations the fixture makes.
async fn furnish(f: &mut support::Fixture, bills: &[CommitmentV1]) -> ScenarioV1 {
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
        submit(f, n, operation).await;
    }
    let mut savings = fixture::catalog();
    savings.revision_id = fixture::id(SAVINGS + 2);
    savings.catalog.component_id = fixture::id(SAVINGS + 1);
    savings.catalog.account_id = fixture::id(SAVINGS);
    savings.ownership.account_id = savings.catalog.account_id;
    savings.catalog.display_name = "Synthetic savings".into();
    submit(f, 61_001, OperationV1::SetAccountCatalog(savings)).await;
    let mut card = fixture::catalog();
    card.revision_id = fixture::id(CARD + 2);
    card.catalog.component_id = fixture::id(CARD + 1);
    card.catalog.account_id = fixture::id(CARD);
    card.catalog.account_class = AccountClass::Liability;
    card.catalog.normal_sign = NormalSign::Credit;
    card.ownership.account_id = card.catalog.account_id;
    card.catalog.display_name = "Synthetic card".into();
    card.catalog.aliases = vec![SourceAliasV1 {
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(102),
            device_id: None,
        },
        original_id: "card-only".into(),
    }];
    submit(f, 61_007, OperationV1::SetAccountCatalog(card)).await;
    for (bill, n) in bills.iter().zip(61_010..) {
        submit(f, n, OperationV1::SetCommitment(bill.clone())).await;
    }
    submit(f, 61_004, OperationV1::SetForecastAssumption(assumption())).await;
    let scenario = ScenarioV1 {
        id: fixture::id(9720),
        revision: RevisionV1::first(fixture::id(9720)),
        basis: read_basis(f.state().through()),
        commitments: bills.iter().map(|bill| bill.id).collect(),
        assumptions: vec![fixture::id(9710)],
    };
    submit(f, 61_005, OperationV1::SetScenario(scenario.clone())).await;
    scenario
}

/// Posts the 96 USD payment from checking on 10 November, after the
/// balance's boundary.
async fn pay(f: &mut support::Fixture) {
    publish_csv(f, ROW, "1", "2026-11-10").await;
    let paid = payment(ROW + 100, "2026-11-10");
    submit(f, 61_002, OperationV1::AdoptActivity(paid)).await;
}

/// The occurrences of `bill` over the three months from 5 November.
fn occurrences(bill: &CommitmentV1) -> Vec<OccurrenceV1> {
    CommitmentEngine::new(calendar())
        .expand_history([bill], day("2026-11-05").0, 3)
        .unwrap()
}

/// Match `n` of `amount` USD of economic leg `leg` to the first transfer's
/// checking leg.
fn allocation(bill: &CommitmentV1, n: u32, leg: u32, amount: i128) -> OccurrenceMatchV1 {
    OccurrenceMatchV1 {
        id: fixture::id(n),
        occurrence: occurrences(bill)[0].key.clone(),
        planned_leg: fixture::id(9701),
        economic_leg: fixture::id(leg),
        allocation_version: 1,
        amount: fixture::amount(amount),
        inclusion: StartingInclusionV1::Unknown,
        pending: false,
    }
}

/// Checking's 1000 USD balance on 5 November, the transfer, the assumption
/// and their scenario, the 96 USD payment on 10 November and its match to
/// the transfer's first checking leg, in a service at `path`.
async fn household(path: &std::path::Path) -> Household {
    let bill = transfer();
    let (mut f, scenario) = planned(path, &bill).await;
    pay(&mut f).await;
    let unmatched = f.state().through();

    // The payment matches 96 USD of the transfer's checking leg on
    // 10 November.
    let occurrences = occurrences(&bill);
    let due: Vec<_> = occurrences.iter().map(|o| o.due_date).collect();
    assert_eq!(due, ["2026-11-10", "2026-12-10", "2027-01-10"].map(day));
    let allocation = allocation(&bill, 9800, ROW + 101, -96);
    submit(
        &mut f,
        61_006,
        OperationV1::SetOccurrenceMatch(allocation.clone()),
    )
    .await;
    Household {
        f,
        bill,
        scenario,
        allocation,
        occurrences,
        unmatched,
    }
}

/// The correction that moves the payment to 11 November with new legs, the
/// checking leg `MOVED + 1`.
fn moved() -> CorrectionRequestV1 {
    let moved = payment(MOVED, "2026-11-11");
    CorrectionRequestV1 {
        revision: fixture::id(9910),
        correction: CorrectionV1 {
            active_recognition: payment(ROW + 100, "2026-11-10")
                .terms()
                .unwrap()
                .recognition_id,
            replacement: vec![fixture::recognized(&moved)],
            remapping: vec![],
            reason: "Correct the payment's date".into(),
        },
        change: CorrectionChangeV1::Legs(Box::new(moved)),
    }
}

/// The comparison the service answers for saved run `run` at `through`.
async fn compare(
    f: &support::Fixture,
    through: CommitSeq,
    run: ForecastRunId,
) -> Result<ForecastComparisonV1, EngineError> {
    let compare = ForecastComparisonRequestV1 {
        basis: read_basis(through),
        run,
    };
    let response = f
        .service
        .query(f.ctx(), QueryV1::CompareForecast(compare))
        .await?;
    let QueryOutputV1::ForecastComparison(comparison) = response.output else {
        panic!("a comparison")
    };
    Ok(comparison)
}

/// Previews saving `run` as command `n` at the service's head.
async fn preview_save(
    f: &support::Fixture,
    n: u128,
    run: &ForecastRunV1,
) -> Result<PreviewV1, EngineError> {
    let mut body = f.body(n);
    body.expected_head = f.state().through();
    body.operation = OperationV1::SaveForecast(run.clone());
    f.service.preview(f.ctx(), body).await
}

/// Saves `run` as command `n` and checks that the commit holds it as a
/// planning decision that names checking and savings.
async fn save(f: &mut support::Fixture, n: u128, run: &ForecastRunV1) {
    let result = submit(f, n, OperationV1::SaveForecast(run.clone())).await;
    let accounts: [AccountId; 2] = [fixture::id(CHECKING), fixture::id(SAVINGS)];
    assert_eq!(result.effects.accounts, accounts);
    assert_eq!(result.effects.invalidations, []);
    f.assert_decided(f.body(n).command_id, DecisionKind::Planning, None);
    assert_eq!(saved(&f.state(), run), saved_bytes(run));
}

/// The canonical bytes of the record `state` holds under `run`'s ID.
fn saved(state: &DomainState, run: &ForecastRunV1) -> Vec<u8> {
    let record = state.records().get(&run.id.into()).expect("a saved run");
    canonical_bytes(record).unwrap()
}

/// The canonical bytes of `run` as a record.
fn saved_bytes(run: &ForecastRunV1) -> Vec<u8> {
    canonical_bytes(&AuthoritativeRecordV1::ForecastRun(run.clone())).unwrap()
}

/// Closes the fixture's service and opens it again, which replays every
/// commit.
async fn reopen(f: &mut support::Fixture) {
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
}

#[tokio::test]
async fn cur_027_route_replay_run() {
    let dir = tempfile::tempdir().unwrap();
    let Household {
        f,
        bill,
        scenario,
        allocation,
        occurrences,
        unmatched,
    } = household(&dir.path().join("forecasts.db")).await;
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
async fn cur_027_route_replay_save() {
    let dir = tempfile::tempdir().unwrap();
    let Household { mut f, .. } = household(&dir.path().join("saved.db")).await;
    let head = f.state().through();
    let (_, run) = forecast(&f, request(head)).await.unwrap();

    // A run must be the one its request gives at its basis.
    let mut other_inputs = run.clone();
    other_inputs.expanded_inputs.matches.clear();
    let refusal = refuses(
        preview_save(&f, 61_100, &other_inputs).await,
        "expanded_inputs",
    );
    assert_eq!(refusal.affected_scope, [RecordId::from(run.id)]);
    let mut other_outputs = run.clone();
    other_outputs.outputs[0].minimum_balances.clear();
    refuses(preview_save(&f, 61_101, &other_outputs).await, "outputs");

    // The run `RunForecast` answered previews and commits once.
    save(&mut f, 61_102, &run).await;
    let refusal = refuses(preview_save(&f, 61_103, &run).await, "id");
    assert_eq!(refusal.affected_scope, [RecordId::from(run.id)]);

    // Domain replay, the audit trail and service replay accept the commit,
    // and the run keeps its bytes.
    reopen(&mut f).await;
    assert_eq!(saved(&f.state(), &run), saved_bytes(&run));
}

#[tokio::test]
async fn cur_027_3_saved_run_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let Household {
        mut f,
        bill,
        allocation,
        ..
    } = household(&dir.path().join("unchanged.db")).await;
    let head = f.state().through();
    let (_, run) = forecast(&f, request(head)).await.unwrap();
    save(&mut f, 61_200, &run).await;

    // A correction moves the payment to 11 November with new legs. It
    // retires the matched leg the run's inputs name, which invalidates the
    // match and leaves the run as it was.
    let leg = allocation.economic_leg;
    assert!(
        run.expanded_inputs
            .matches
            .iter()
            .any(|m| m.economic_leg == leg)
    );
    submit(&mut f, 61_201, OperationV1::CorrectRecognition(moved())).await;
    let state = f.state();
    assert!(state.invalidated().contains_key(&allocation.id.into()));
    assert_eq!(saved(&state, &run), saved_bytes(&run));

    // A new revision of the transfer names other timezone data.
    let mut revised = bill.clone();
    revised.id = fixture::id(9705);
    revised.revision = RevisionV1 {
        version: 2,
        prior: Some(bill.id),
        ..bill.revision
    };
    revised.calendar_data.timezone_data_version = "2099z".into();
    submit(&mut f, 61_202, OperationV1::SetCommitment(revised)).await;
    assert_eq!(saved(&f.state(), &run), saved_bytes(&run));

    // Replay checks the run against the state it was saved in, so it keeps
    // its bytes.
    reopen(&mut f).await;
    assert_eq!(saved(&f.state(), &run), saved_bytes(&run));
}

#[tokio::test]
async fn cur_027_3_new_comparison() {
    let dir = tempfile::tempdir().unwrap();
    // The transfer's checking leg expects exactly the 96 USD payment.
    let bill = transfer_of(96);
    let (mut f, _) = planned(&dir.path().join("compared.db"), &bill).await;
    f.host.every_record.store(true, SeqCst);
    let saved_at = f.state().through();
    let (_, run) = forecast(&f, request(saved_at)).await.unwrap();
    save(&mut f, 61_300, &run).await;

    // Criterion 1: after the payment posts and meets the first transfer, a
    // comparison at the later basis gives checking's saved prediction and
    // actual balance on the actual's date in each variant, and the matched
    // occurrence as `Met`.
    pay(&mut f).await;
    let met = allocation(&bill, 9800, ROW + 101, -96);
    submit(&mut f, 61_301, OperationV1::SetOccurrenceMatch(met)).await;
    let comparison = compare(&f, f.state().through(), run.id).await.unwrap();
    assert_eq!(comparison.run, run.id);
    let balances: Vec<_> = (comparison.balances.iter())
        .map(|b| (b.variant, b.account, b.date, &b.predicted, &b.actual))
        .collect();
    let thousand = SourceValue::Known(fixture::dollars(1000));
    let checking: AccountId = fixture::id(CHECKING);
    let row = |variant| (variant, checking, day("2026-11-05"), &thousand, &thousand);
    use ForecastVariantV1::{Base, Downside, Upside};
    assert_eq!(balances, [row(Base), row(Downside), row(Upside)]);
    let statuses =
        |c: &ForecastComparisonV1| -> Vec<_> { c.occurrences.iter().map(|o| o.status).collect() };
    use OccurrenceStatusV1::{Met, NotActive, Open, PartlyMet};
    assert_eq!(statuses(&comparison), [Met, Open, Open]);
    let expected = fixture::amount(-96);
    assert!(
        comparison
            .occurrences
            .iter()
            .all(|o| o.expected == expected)
    );

    // Criterion 2: a correction moves the payment with new legs, which
    // reopens the transfer, and the replacement leg meets 90 of its 96. Each
    // later basis gives a new comparison, and the saved run keeps its bytes.
    submit(&mut f, 61_302, OperationV1::CorrectRecognition(moved())).await;
    let reopened = compare(&f, f.state().through(), run.id).await.unwrap();
    assert_eq!(statuses(&reopened), [Open, Open, Open]);
    let partial = allocation(&bill, 9801, MOVED + 1, -90);
    submit(&mut f, 61_303, OperationV1::SetOccurrenceMatch(partial)).await;
    let partly = compare(&f, f.state().through(), run.id).await.unwrap();
    assert_eq!(statuses(&partly), [PartlyMet, Open, Open]);
    assert_eq!(partly.balances, comparison.balances);
    assert_eq!(saved(&f.state(), &run), saved_bytes(&run));

    // Criterion 3: a later revision skips December's transfer, which is
    // `NotActive` from the next basis on.
    let mut skipping = bill.clone();
    skipping.id = fixture::id(9705);
    skipping.revision = RevisionV1 {
        version: 2,
        prior: Some(bill.id),
        ..bill.revision
    };
    skipping.exceptions = vec![PlanningExceptionV1 {
        ordinal: occurrences(&bill)[1].key.ordinal,
        action: PlanningExceptionActionV1::Skip(PlanningEmptyV1 {}),
        reason: "Skip December".into(),
    }];
    submit(&mut f, 61_304, OperationV1::SetCommitment(skipping)).await;
    let skipped = compare(&f, f.state().through(), run.id).await.unwrap();
    assert_eq!(statuses(&skipped), [PartlyMet, NotActive, Open]);
    assert_eq!(saved(&f.state(), &run), saved_bytes(&run));

    // A run the state does not save at the basis is refused on `run`: one
    // with no record, and this run before its save.
    let missing = fixture::id::<ForecastRunId>(9999);
    let refusal = refuses(compare(&f, f.state().through(), missing).await, "run");
    assert_eq!(refusal.affected_scope, [RecordId::from(missing)]);
    refuses(compare(&f, saved_at, run.id).await, "run");
}

/// Version 2 of `bill`, which moves the transfer from the 10th to the 12th
/// from its first occurrence and remaps each of its three occurrences from
/// 5 November to the new occurrence in the same position.
fn remapped(bill: &CommitmentV1) -> CommitmentV1 {
    let mut c = revised(bill, 9705, |c| {
        c.series_generation = 2;
        c.recurrence = RecurrenceV1::Monthly(MonthlyRecurrenceV1 {
            interval: 1,
            day: Some(RecurrenceDayV1::Day(12)),
        });
        c.start = day("2026-11-12");
        c.due_date = c.start;
        c.supersession = Some(CommitmentSupersessionV1 {
            prior_version: 1,
            prior_generation: 1,
            from_ordinal: occurrences(bill)[0].key.ordinal,
            not_before: day("2026-11-10"),
            remaps: vec![],
        });
    });
    let targets = CommitmentEngine::new(calendar())
        .expand_history([bill, &c], day("2026-11-05").0, 3)
        .unwrap();
    let remaps: Vec<_> = (occurrences(bill).into_iter())
        .zip(targets)
        .map(|(old, new)| OccurrenceRemapV1 {
            old: old.key,
            new: Some(new.key),
        })
        .collect();
    assert_eq!(remaps.len(), 3);
    if let Some(s) = &mut c.supersession {
        s.remaps = remaps;
    }
    c
}

/// The consumption of `key`'s checking leg in `run`.
fn checking_leg(run: &ForecastRunV1, key: &OccurrenceKeyV1) -> PlannedLegConsumptionV1 {
    (run.expanded_inputs.consumptions.iter())
        .find(|c| c.occurrence == *key && c.planned_leg == fixture::id(9701))
        .cloned()
        .expect("a consumption")
}

#[tokio::test]
async fn cur_027_remapped_match_forecast() {
    let dir = tempfile::tempdir().unwrap();
    let bill = transfer_of(96);
    let (mut f, _) = planned(&dir.path().join("remapped.db"), &bill).await;
    pay(&mut f).await;
    let paid = allocation(&bill, 9800, ROW + 101, -96);
    submit(&mut f, 61_400, OperationV1::SetOccurrenceMatch(paid)).await;
    let revision = remapped(&bill);
    submit(&mut f, 61_401, OperationV1::SetCommitment(revision.clone())).await;
    let head = f.state().through();

    // A run that names version 1 counts the payment against the first
    // occurrence, which the revision remapped.
    let (_, older) = forecast(&f, request(head)).await.unwrap();
    let first = checking_leg(&older, &occurrences(&bill)[0].key);
    assert_eq!(first.residual, fixture::amount(0));
    assert_eq!(first.applied, fixture::amount(-96));

    // A run that names version 2 counts it against the remap target.
    let mut current = request(head);
    current.commitment_versions[0].version = 2;
    let (_, run) = forecast(&f, current).await.unwrap();
    let target = (revision.supersession.as_ref())
        .and_then(|s| s.remaps[0].new.clone())
        .expect("a remap target");
    assert_eq!(checking_leg(&run, &target).residual, fixture::amount(0));
}

#[tokio::test]
async fn cur_027_remapped_match_comparison() {
    let dir = tempfile::tempdir().unwrap();
    let bill = transfer_of(96);
    let (mut f, _) = planned(&dir.path().join("compared.db"), &bill).await;
    f.host.every_record.store(true, SeqCst);
    let (_, run) = forecast(&f, request(f.state().through())).await.unwrap();
    save(&mut f, 61_500, &run).await;

    // The payment meets the first transfer, and a revision then remaps all
    // three. Each remapped occurrence keeps the status its consumption gives.
    pay(&mut f).await;
    let paid = allocation(&bill, 9800, ROW + 101, -96);
    submit(&mut f, 61_501, OperationV1::SetOccurrenceMatch(paid)).await;
    submit(&mut f, 61_502, OperationV1::SetCommitment(remapped(&bill))).await;
    let comparison = compare(&f, f.state().through(), run.id).await.unwrap();
    let statuses: Vec<_> = comparison.occurrences.iter().map(|o| o.status).collect();
    use OccurrenceStatusV1::{Met, Open};
    assert_eq!(statuses, [Met, Open, Open]);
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

#[tokio::test]
async fn cur_027_older_generation_calendar() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = generations::household(&dir.path().join("gym.db")).await;
    let OperationV1::SetCommitment(base) = golden("SetCommitment") else {
        panic!("a commitment")
    };
    let (first, second) = generations::gym(&base);
    submit(&mut f, 61_401, OperationV1::SetCommitment(first)).await;
    submit(&mut f, 61_402, OperationV1::SetCommitment(second.clone())).await;
    generations::scenario(&mut f, 61_403, &[&second]).await;

    // Generation 1 gives 1 February, and generation 2 gives 10 March and
    // 10 April, each with its own calendar.
    let run = generations::forecast(&f, &[&second]).await.unwrap();
    let due: Vec<_> = (run.expanded_inputs.occurrences.iter())
        .map(|o| (o.due_date, o.key.series_generation))
        .collect();
    let expected = [("2027-02-01", 1), ("2027-03-10", 2), ("2027-04-10", 2)];
    assert_eq!(due, expected.map(|(d, g)| (generations::day(d), g)));
    let calendars = ["2026a", "2026c"].map(generations::labeled);
    assert_eq!(run.expanded_inputs.calendar_data, calendars);
}

#[tokio::test]
async fn cur_027_mixed_calendar_versions() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = generations::household(&dir.path().join("mixed.db")).await;
    let OperationV1::SetCommitment(base) = golden("SetCommitment") else {
        panic!("a commitment")
    };
    // Rent saved once on 2026a. The phone bill's second revision changes only
    // its amount and saves 2026c.
    let rent = generations::bill(&base, 9770, 1, -1200, "2026a");
    let phone = generations::bill(&base, 9780, 15, -60, "2026a");
    let mut repriced = generations::revised(&phone, 9782, "2026c");
    repriced.amounts = PlanningAmountsV1::Nominal(fixture::dollars(-65));
    repriced.legs[0].amounts = repriced.amounts.clone();
    submit(&mut f, 61_501, OperationV1::SetCommitment(rent.clone())).await;
    submit(&mut f, 61_502, OperationV1::SetCommitment(phone)).await;
    submit(&mut f, 61_503, OperationV1::SetCommitment(repriced.clone())).await;
    generations::scenario(&mut f, 61_504, &[&rent, &repriced]).await;

    // The run expects both bills and lists both calendars.
    let run = generations::forecast(&f, &[&rent, &repriced])
        .await
        .unwrap();
    let bills: std::collections::BTreeSet<_> = (run.expanded_inputs.occurrences.iter())
        .map(|o| o.key.commitment_id)
        .collect();
    assert_eq!(bills, [rent.id, repriced.revision.identity].into());
    let calendars = ["2026a", "2026c"].map(generations::labeled);
    assert_eq!(run.expanded_inputs.calendar_data, calendars);

    // The saved run keeps its bytes through a reopen.
    submit(&mut f, 61_505, OperationV1::SaveForecast(run.clone())).await;
    assert_eq!(saved(&f.state(), &run), saved_bytes(&run));
    reopen(&mut f).await;
    assert_eq!(saved(&f.state(), &run), saved_bytes(&run));
}

/// A monthly bill `n` of `dollars` USD from `on` on day `day` from March
/// 2027, as planned leg `n + 1`.
fn bill(n: u32, on: u32, dollars: i128, day_of_month: u8) -> CommitmentV1 {
    let mut c = transfer_of(dollars);
    c.id = fixture::id(n);
    c.revision = RevisionV1::first(c.id);
    c.kind = CommitmentKindV1::Expense;
    c.amounts = PlanningAmountsV1::Nominal(fixture::dollars(dollars));
    c.recurrence = RecurrenceV1::Monthly(MonthlyRecurrenceV1 {
        interval: 1,
        day: Some(RecurrenceDayV1::Day(day_of_month)),
    });
    c.start = day("2027-03-01");
    c.due_date = day(&format!("2027-03-{day_of_month:02}"));
    c.legs.truncate(1);
    c.legs[0].id = fixture::id(n + 1);
    c.legs[0].account_id = fixture::id(on);
    c.legs[0].amounts = c.amounts.clone();
    c
}

/// The next revision of `bill`, as record `n`, after `edit`.
fn revised(bill: &CommitmentV1, n: u32, edit: impl FnOnce(&mut CommitmentV1)) -> CommitmentV1 {
    let mut c = bill.clone();
    c.id = fixture::id(n);
    c.revision = bill.revision.after(bill.id).unwrap();
    edit(&mut c);
    c
}

/// A posted balance of `value` USD on `day`: checking's when `n` is
/// `BALANCE` and the card's when it is `CARD_BALANCE`.
fn balance(n: u32, value: i128, day: &str) -> RetainedEvidence<'_> {
    RetainedEvidence {
        n,
        value,
        day,
        kind: ObservationKind::Balance,
        text: if n == CARD_BALANCE {
            "synthetic card balance"
        } else {
            "synthetic checking balance"
        },
    }
}

/// A movement of `value` USD on `day`, observation `n`.
fn movement<'a>(n: u32, value: i128, day: &'a str, text: &'a str) -> RetainedEvidence<'a> {
    RetainedEvidence {
        n,
        value,
        day,
        kind: ObservationKind::Movement,
        text,
    }
}

/// Posts movement `e` on account `on` as adoption `e.n + 10`, whose leg is
/// `e.n + 11`, against the expense account.
async fn post(f: &mut support::Fixture, e: &RetainedEvidence<'_>, on: u32) {
    let binding = currents_types::recognition::SourceFacetBindingV1 {
        observation: fixture::id(e.n),
        parse_product: fixture::id(e.n + 1),
        facet: fixture::id(900),
        amount: fixture::amount(e.value),
    };
    let mut posted = fixture::posted(binding, e.n + 10, EXPENSE);
    let dated = fixture::date(e.day);
    let leg = &mut posted.legs[0].leg;
    leg.account_id = fixture::id(on);
    leg.effective = dated.clone();
    leg.posting = dated.clone();
    let terms = posted.terms_mut();
    terms.bookkeeping_date = dated.clone();
    terms.postings[0].account_id = fixture::id(on);
    for posting in &mut terms.postings {
        posting.effective = dated.clone();
        posting.posting = dated.clone();
    }
    submit(
        f,
        62_000 + u128::from(e.n),
        OperationV1::AdoptActivity(posted),
    )
    .await;
}

/// Match `n`, version `version`: `amount` USD of leg `leg` to `bill`'s first
/// planned leg in occurrence `ordinal`, or to `planned` when given.
fn occurrence_match(
    n: u32,
    bill: &CommitmentV1,
    ordinal: u64,
    planned: Option<u32>,
    leg: u32,
    amount: i128,
    version: u32,
) -> OccurrenceMatchV1 {
    OccurrenceMatchV1 {
        id: fixture::id(n),
        occurrence: OccurrenceKeyV1 {
            commitment_id: bill.revision.identity,
            series_generation: 1,
            ordinal: Ordinal(ordinal),
        },
        planned_leg: planned.map_or(bill.legs[0].id, fixture::id),
        economic_leg: fixture::id(leg),
        allocation_version: version,
        amount: fixture::amount(amount),
        inclusion: StartingInclusionV1::Unknown,
        pending: false,
    }
}

/// Submits match `m` as command `62_500 + n` and returns what it
/// invalidated.
async fn set_match(f: &mut support::Fixture, m: &OccurrenceMatchV1) -> Vec<RecordId> {
    let n = 62_500 + m.id.uuid().as_u128() % 1_000_000;
    let operation = OperationV1::SetOccurrenceMatch(m.clone());
    submit(f, n, operation).await.effects.invalidations
}

/// Submits revision `c` and returns what it invalidated.
async fn set_revision(f: &mut support::Fixture, c: &CommitmentV1) -> Vec<RecordId> {
    let n = 63_000 + c.id.uuid().as_u128() % 1_000_000;
    let operation = OperationV1::SetCommitment(c.clone());
    submit(f, n, operation).await.effects.invalidations
}

/// A one-month run from `start` of `bills` at the service's head, on the
/// basis dated `on`.
async fn month(
    f: &support::Fixture,
    on: &str,
    start: &str,
    bills: &[&CommitmentV1],
) -> ForecastRunV1 {
    let through = f.state().through();
    let request = ForecastRequestV1 {
        basis: read_basis_on(through, on),
        start: day(start),
        months: ForecastMonthsV1::One,
        commitment_versions: (bills.iter())
            .map(|b| CommitmentVersionV1 {
                identity: b.revision.identity,
                version: b.revision.version,
            })
            .collect(),
        ..request(through)
    };
    forecast(f, request).await.unwrap().1
}

/// The consumption of planned leg `leg` of `bill`'s occurrence `ordinal` in
/// `run`, as `(residual, overdue)` in USD.
fn open(run: &ForecastRunV1, bill: &CommitmentV1, ordinal: u64, leg: u32) -> (i128, bool) {
    let c: &PlannedLegConsumptionV1 = (run.expanded_inputs.consumptions.iter())
        .find(|c| {
            c.occurrence.commitment_id == bill.revision.identity
                && c.occurrence.ordinal == Ordinal(ordinal)
                && c.planned_leg == fixture::id(leg)
        })
        .expect("a consumption");
    (c.residual.coefficient(), c.overdue)
}

#[tokio::test]
async fn cur_027_release_and_rematch() {
    // Phone (-60 USD, due on the 17th) and Internet (-80 USD, due on the
    // 20th) bills on the card. A -60 Phone Co charge posts on March 15, and
    // the card's posted balance is dated March 18.
    let dir = tempfile::tempdir().unwrap();
    let phone = bill(9760, CARD, -60, 17);
    let internet = bill(9780, CARD, -80, 20);
    let charge = movement(4000, -60, "2027-03-15", "Synthetic Phone Co charge");
    let evidence = [
        balance(BALANCE, 1000, "2027-03-18"),
        balance(CARD_BALANCE, 500, "2027-03-18"),
        movement(4000, -60, "2027-03-15", "Synthetic Phone Co charge"),
    ];
    let path = dir.path().join("released.db");
    let (mut f, _) = planned_with(&path, &[phone.clone(), internet.clone()], &evidence).await;
    post(&mut f, &charge, CARD).await;
    let bills = [&phone, &internet];
    const ON: &str = "2027-03-18";
    const START: &str = "2027-03-16";

    // The charge is matched by mistake to the Internet bill.
    let mistaken = occurrence_match(9800, &internet, 0, None, 4011, -60, 1);
    assert_eq!(set_match(&mut f, &mistaken).await, []);
    let r = month(&f, ON, START, &bills).await;
    assert_eq!(open(&r, &internet, 0, 9781), (-20, false));
    assert_eq!(open(&r, &phone, 0, 9761), (-60, true));

    // A zero version 2 releases it.
    let zero = OccurrenceMatchV1 {
        id: fixture::id(9801),
        allocation_version: 2,
        amount: fixture::amount(0),
        ..mistaken.clone()
    };
    assert_eq!(
        set_match(&mut f, &zero).await,
        [RecordId::from(mistaken.id)]
    );
    let r = month(&f, ON, START, &bills).await;
    assert_eq!(open(&r, &internet, 0, 9781), (-80, false));
    assert_eq!(open(&r, &phone, 0, 9761), (-60, true));

    // The charge then matches the phone bill. The phone bill is paid and not
    // overdue, and the Internet bill expects 80 USD on March 20.
    let paid = occurrence_match(9802, &phone, 0, None, 4011, -60, 1);
    assert_eq!(set_match(&mut f, &paid).await, []);
    let r = month(&f, ON, START, &bills).await;
    assert_eq!(open(&r, &phone, 0, 9761), (0, false));
    assert_eq!(open(&r, &internet, 0, 9781), (-80, false));
    let due = (r.expanded_inputs.occurrences.iter())
        .find(|o| o.key.commitment_id == internet.id && o.key.ordinal == Ordinal(0))
        .map(|o| o.due_date);
    assert_eq!(due, Some(day("2027-03-20")));

    // Replay accepts every commit.
    reopen(&mut f).await;
    assert_eq!(month(&f, ON, START, &bills).await, r);
}

#[tokio::test]
async fn cur_027_revision_invalidates_and_rematch() {
    let dir = tempfile::tempdir().unwrap();
    let rent = bill(9730, CHECKING, -1500, 1);
    let water = bill(9740, CHECKING, -60, 10);
    let phone = bill(9760, CHECKING, -60, 15);
    let insurance = bill(9770, CHECKING, -120, 20);
    let rent_debit = movement(4000, -1500, "2027-03-30", "Synthetic rent debit");
    let water_debit = movement(4100, -60, "2027-03-10", "Synthetic Water Co debit");
    let phone_charge = movement(4200, -60, "2027-03-15", "Synthetic Phone Co charge");
    let premium = movement(4300, -120, "2027-03-20", "Synthetic premium debit");
    let refund = movement(4400, 120, "2027-03-25", "Synthetic insurance refund");
    let evidence = [
        balance(BALANCE, 5000, "2027-03-31"),
        balance(CARD_BALANCE, 500, "2027-03-31"),
        movement(4000, -1500, "2027-03-30", "Synthetic rent debit"),
        movement(4100, -60, "2027-03-10", "Synthetic Water Co debit"),
        movement(4200, -60, "2027-03-15", "Synthetic Phone Co charge"),
        movement(4300, -120, "2027-03-20", "Synthetic premium debit"),
        movement(4400, 120, "2027-03-25", "Synthetic insurance refund"),
    ];
    let bills = [
        rent.clone(),
        water.clone(),
        phone.clone(),
        insurance.clone(),
    ];
    let path = dir.path().join("revised.db");
    let (mut f, _) = planned_with(&path, &bills, &evidence).await;
    for (e, on) in [
        (&rent_debit, CHECKING),
        (&water_debit, CHECKING),
        (&phone_charge, CARD),
        (&premium, CHECKING),
        (&refund, CHECKING),
    ] {
        post(&mut f, e, on).await;
    }
    const ON: &str = "2027-03-31";

    // Rent split: April's rent is paid on March 30 and matched to P1. The
    // owner then splits rent into P2 and P3, which invalidates the match.
    let april = occurrence_match(9800, &rent, 1, None, 4011, -1500, 1);
    set_match(&mut f, &april).await;
    let split = revised(&rent, 9735, |c| {
        let mut p3 = c.legs[0].clone();
        c.legs[0].id = fixture::id(9732);
        c.legs[0].amounts = PlanningAmountsV1::Nominal(fixture::dollars(-1400));
        p3.id = fixture::id(9733);
        p3.amounts = PlanningAmountsV1::Nominal(fixture::dollars(-100));
        c.legs.push(p3);
    });
    let invalidated = set_revision(&mut f, &split).await;
    assert_eq!(invalidated, [RecordId::from(rent.id), april.id.into()]);
    let r = month(&f, ON, ON, &[&split]).await;
    assert_eq!(open(&r, &split, 1, 9732), (-1400, false));
    assert_eq!(open(&r, &split, 1, 9733), (-100, false));
    for (n, leg, amount) in [(9801, 9732, -1400), (9802, 9733, -100)] {
        let m = occurrence_match(n, &split, 1, Some(leg), 4011, amount, 1);
        assert_eq!(set_match(&mut f, &m).await, []);
    }
    let r = month(&f, ON, ON, &[&split]).await;
    assert_eq!(open(&r, &split, 1, 9732), (0, false));
    assert_eq!(open(&r, &split, 1, 9733), (0, false));

    // Moved account: the March 10 Water Co debit was matched to the phone
    // bill on checking. Moving the phone bill to the card invalidates it.
    let mistaken = occurrence_match(9803, &phone, 0, None, 4111, -60, 1);
    set_match(&mut f, &mistaken).await;
    let moved = revised(&phone, 9765, |c| c.legs[0].account_id = fixture::id(CARD));
    let invalidated = set_revision(&mut f, &moved).await;
    assert_eq!(invalidated, [RecordId::from(phone.id), mistaken.id.into()]);
    let card_paid = occurrence_match(9804, &moved, 0, None, 4211, -60, 1);
    let water_paid = occurrence_match(9805, &water, 0, None, 4111, -60, 1);
    for m in [card_paid, water_paid] {
        assert_eq!(set_match(&mut f, &m).await, []);
    }
    let r = month(&f, ON, "2027-03-01", &[&water, &moved]).await;
    assert_eq!(open(&r, &water, 0, 9741), (0, false));
    assert_eq!(open(&r, &moved, 0, 9761), (0, false));

    // Sign flip: the refund leg, typed as -120, was matched to the premium
    // debit. Changing it to +120 invalidates the match, so the leg is open
    // at +120, not 240.
    let premium_match = occurrence_match(9806, &insurance, 0, None, 4311, -120, 1);
    set_match(&mut f, &premium_match).await;
    let flipped = revised(&insurance, 9775, |c| {
        c.amounts = PlanningAmountsV1::Nominal(fixture::dollars(120));
        c.legs[0].amounts = c.amounts.clone();
    });
    let invalidated = set_revision(&mut f, &flipped).await;
    assert_eq!(
        invalidated,
        [RecordId::from(insurance.id), premium_match.id.into()]
    );
    let r = month(&f, ON, "2027-03-01", &[&flipped]).await;
    assert_eq!(open(&r, &flipped, 0, 9771).0, 120);
    let deposit = occurrence_match(9807, &flipped, 0, None, 4411, 120, 1);
    assert_eq!(set_match(&mut f, &deposit).await, []);
    let r = month(&f, ON, "2027-03-01", &[&flipped]).await;
    assert_eq!(open(&r, &flipped, 0, 9771), (0, false));

    // Replay accepts every commit.
    reopen(&mut f).await;
    for m in [april.id, mistaken.id, premium_match.id] {
        assert!(f.state().invalidated().contains_key(&m.into()));
    }
}

/// Checking's posted balance of 4,050 USD, which an instant dates.
const INSTANT: u32 = 3020;

/// Checking anchored at 4,200 USD at the end of 1 November, with no leg
/// after, and a posted balance of 4,050 USD at `utc`; the transfer, the
/// assumption and their scenario. The household time zone is
/// America/New_York.
async fn instant_household(path: &std::path::Path, utc: &str) -> support::Fixture {
    let evidence = [
        RetainedEvidence {
            n: 2900,
            value: 4200,
            day: "2026-11-01",
            kind: ObservationKind::Balance,
            text: "synthetic opening balance",
        },
        RetainedEvidence {
            n: INSTANT,
            value: 4050,
            day: "2026-11-15",
            kind: ObservationKind::Balance,
            text: "synthetic checking balance",
        },
    ];
    let instant: TemporalValue = serde_json::from_value(serde_json::json!({
        "kind": "Instant",
        "utc": utc,
        "original_offset": "Z",
        "original_zone": null,
        "precision": "Second",
        "original_text": utc,
    }))
    .unwrap();
    let (mut f, _) = bootstrap_genesis_in(
        path,
        &evidence,
        |n, observation, product| {
            if n == INSTANT {
                let facet = &mut product.product.facets[0];
                facet.temporal = instant.clone();
                observation.temporal = instant.clone();
                product.balance_kinds = vec![BalanceFacetKindV1 {
                    facet: facet.lineage_key,
                    kind: BalanceKindV1::Posted,
                }];
            }
        },
        Arc::new(DomainPlanner),
        &[],
        Some("America/New_York"),
    )
    .await;
    furnish(&mut f, &[transfer()]).await;
    let opening = segments::opening_draft(
        segments::retained(2900, 4200),
        700,
        CHECKING,
        707,
        "2026-11-01",
    );
    submit(&mut f, 61_020, OperationV1::AdoptActivity(opening)).await;
    f
}

/// Checking's starting position in the run on 15 November.
async fn checking_start(f: &support::Fixture) -> ForecastStartingPositionV1 {
    let (_, run) = forecast(f, request(f.state().through())).await.unwrap();
    let checking: AccountId = fixture::id(CHECKING);
    (run.expanded_inputs.starting_positions.into_iter())
        .find(|p| p.account == checking)
        .expect("checking's starting position")
}

#[tokio::test]
async fn cur_027_instant_balance_previous_day() {
    let dir = tempfile::tempdir().unwrap();
    // 23:10 on 14 November in New York.
    let f = instant_household(&dir.path().join("forecasts.db"), "2026-11-15T04:10:00Z").await;
    let position = checking_start(&f).await;
    assert_eq!(position.amount, SourceValue::Known(fixture::dollars(4050)));
    assert_eq!(position.as_of, day("2026-11-14"));
    assert_eq!(position.selected_basis, [fixture::id::<RecordId>(INSTANT)]);
    assert_eq!(
        position.uncertainty,
        [StartingUncertaintyKindV1::BoundaryBeforeStart]
    );
}

#[tokio::test]
async fn cur_027_instant_balance_same_day() {
    let dir = tempfile::tempdir().unwrap();
    // Noon on 15 November in New York.
    let f = instant_household(&dir.path().join("forecasts.db"), "2026-11-15T17:00:00Z").await;
    let position = checking_start(&f).await;
    assert_eq!(position.amount, SourceValue::Known(fixture::dollars(4050)));
    assert_eq!(position.as_of, day("2026-11-15"));
    assert_eq!(position.selected_basis, [fixture::id::<RecordId>(INSTANT)]);
    assert_eq!(position.uncertainty, []);

    // A run without a commitment has no calendar to date the balance.
    let mut bare = request(f.state().through());
    bare.commitment_versions.clear();
    let refusal = refuses(forecast(&f, bare).await, "commitment_versions");
    assert_eq!(refusal.class, ErrorClass::InvalidReference);
}

#[tokio::test]
async fn cur_027_instant_balance_next_day() {
    let dir = tempfile::tempdir().unwrap();
    // 04:00 on 16 November in New York, after the requested date.
    let f = instant_household(&dir.path().join("forecasts.db"), "2026-11-16T09:00:00Z").await;
    let position = checking_start(&f).await;
    assert_eq!(position.amount, SourceValue::Known(fixture::dollars(4200)));
    assert_eq!(position.as_of, day("2026-11-15"));
    assert_eq!(position.selected_basis, [fixture::id::<RecordId>(707)]);
    assert_eq!(position.uncertainty, []);
}

/// The page of `listing` the service answers at `through`, after `cursor`.
async fn planning(
    f: &support::Fixture,
    through: CommitSeq,
    listing: PlanningListingV1,
    cursor: Option<String>,
) -> Result<PlanningPageV1, EngineError> {
    let query = QueryV1::QueryPlanning(PlanningQueryV1 {
        basis: read_basis(through),
        listing,
        page_cursor: cursor,
    });
    let QueryOutputV1::Planning(page) = f.service.query(f.ctx(), query).await?.output else {
        panic!("a planning page")
    };
    Ok(page)
}

/// The four listings' first pages at `through`, in listing order.
async fn listings(f: &support::Fixture, through: CommitSeq) -> [PlanningPageV1; 4] {
    let mut pages = vec![];
    for listing in [
        PlanningListingV1::Commitments,
        PlanningListingV1::Assumptions,
        PlanningListingV1::Scenarios,
        PlanningListingV1::Runs,
    ] {
        let page = planning(f, through, listing, None).await.unwrap();
        assert_eq!(page.next_cursor, None);
        pages.push(page);
    }
    pages.try_into().unwrap()
}

#[tokio::test]
async fn cur_038_planning_query() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("planning.db");
    let water = bill(9730, CHECKING, -60, 10);
    let balance = balance(BALANCE, 1000, "2026-11-05");
    let (mut f, scenario) = planned_with(&path, &[transfer(), water.clone()], &[balance]).await;
    let (_, run) = forecast(&f, request(f.state().through())).await.unwrap();
    save(&mut f, 61_300, &run).await;
    let before = f.state().through();
    let cheaper = revised(&water, 9735, |c| {
        c.amounts = PlanningAmountsV1::Nominal(fixture::dollars(-45));
        c.legs[0].amounts = c.amounts.clone();
    });
    set_revision(&mut f, &cheaper).await;
    let head = f.state().through();

    // Each listing holds its current revisions in identity order, the
    // revised commitment at version 2, and leaves the other vectors empty.
    let empty = PlanningPageV1 {
        commitments: vec![],
        assumptions: vec![],
        scenarios: vec![],
        runs: vec![],
        next_cursor: None,
    };
    let [commitments, assumptions, scenarios, runs] = listings(&f, head).await;
    assert_eq!(
        commitments,
        PlanningPageV1 {
            commitments: vec![transfer(), cheaper.clone()],
            ..empty.clone()
        }
    );
    assert_eq!(cheaper.revision.version, 2);
    assert_eq!(
        assumptions,
        PlanningPageV1 {
            assumptions: vec![assumption()],
            ..empty.clone()
        }
    );
    assert_eq!(
        scenarios,
        PlanningPageV1 {
            scenarios: vec![scenario.clone()],
            ..empty.clone()
        }
    );
    let saved = SavedRunV1 {
        id: run.id,
        request: run.request.clone(),
    };
    assert_eq!(
        runs,
        PlanningPageV1 {
            runs: vec![saved],
            ..empty.clone()
        }
    );

    // A forecast built only from the listings answers as one built from the
    // IDs the test committed.
    let listed = ForecastRequestV1 {
        commitment_versions: (commitments.commitments.iter())
            .map(|c| CommitmentVersionV1 {
                identity: c.revision.identity,
                version: c.revision.version,
            })
            .collect(),
        assumption_versions: (assumptions.assumptions.iter())
            .map(|a| AssumptionVersionV1 {
                identity: a.revision.identity,
                version: a.revision.version,
            })
            .collect(),
        scenario: scenarios.scenarios[0].revision.identity,
        ..request(head)
    };
    let committed = ForecastRequestV1 {
        commitment_versions: vec![
            CommitmentVersionV1 {
                identity: fixture::id(9700),
                version: 1,
            },
            CommitmentVersionV1 {
                identity: fixture::id(9730),
                version: 2,
            },
        ],
        ..request(head)
    };
    assert_eq!(
        forecast(&f, listed).await.unwrap(),
        forecast(&f, committed).await.unwrap()
    );

    // The listed run compares by its ID.
    f.host.every_record.store(true, SeqCst);
    let compared = compare(&f, head, runs.runs[0].id).await.unwrap();
    assert_eq!(compared.run, run.id);

    // Before the revision the commitment lists at version 1, and the other
    // listings are as they are at the head.
    let [earlier, rest @ ..] = listings(&f, before).await;
    assert_eq!(earlier.commitments, [transfer(), water.clone()]);
    assert_eq!(rest, [assumptions, scenarios, runs]);

    // A cursor pages after the item it records, at the basis it records,
    // and only in the listing that issued it.
    let pager = Pager::at(Listing::Commitments, before, &serde_json::Value::Null).unwrap();
    let identities = [fixture::id::<CommitmentId>(9700), fixture::id(9730)];
    let (_, cursor) = pager
        .page(identities, |c| serde_json::json!(c), |_| 0, |_| false)
        .unwrap();
    let cursor = cursor.expect("a cursor after the first commitment");
    let second = planning(
        &f,
        before,
        PlanningListingV1::Commitments,
        Some(cursor.clone()),
    )
    .await
    .unwrap();
    assert_eq!(second.commitments, [water]);
    assert_eq!(second.next_cursor, None);
    refuses(
        planning(
            &f,
            head,
            PlanningListingV1::Commitments,
            Some(cursor.clone()),
        )
        .await,
        "page_cursor",
    );
    refuses(
        planning(&f, before, PlanningListingV1::Runs, Some(cursor)).await,
        "page_cursor",
    );

    // A session that reads only some accounts, as an MCP session does, may
    // not list planning records.
    *f.host.read_scope.lock().unwrap() = ReadScope::Accounts([fixture::id(CHECKING)].into());
    refuses(
        planning(&f, head, PlanningListingV1::Commitments, None).await,
        ErrorClass::Unauthorized,
    );
}
