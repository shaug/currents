//! CUR-027: `RunForecast`, `SaveForecast` and `CompareForecast` through the
//! real encrypted service, over inputs the service gathers from its verified
//! state. All input is synthetic.
use currents_planning::{
    calendar::CalendarEngine, commitments::CommitmentEngine, forecast::ForecastEngine,
};
use currents_protocol::{
    CommandBodyV1, OperationV1, PreviewV1, QueryOutputV1, QueryV1, canonical_bytes, decode,
};
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, DomainPlanner};
use currents_types::{
    errors::{EngineError, ErrorClass},
    evidence::{
        BalanceFacetKindV1, BalanceKindV1, ObservationKind, SourceAliasV1, SourceIdentityV1,
    },
    ids::{AccountId, CommitSeq, DatasetId, ForecastRunId, RecordId},
    ledger::{CorrectionChangeV1, CorrectionRequestV1, CorrectionV1, DecisionKind},
    planning::{
        AssumptionVersionV1, CivilDateV1, CommitmentKindV1, CommitmentV1, CommitmentVersionV1,
        ForecastAssumptionV1, ForecastComparisonRequestV1, ForecastComparisonV1, ForecastMonthsV1,
        ForecastRequestV1, ForecastRunV1, ForecastVariantV1, MonthlyRecurrenceV1,
        OccurrenceMatchV1, OccurrenceStatusV1, OccurrenceV1, PlanningAmountsV1, PlanningEmptyV1,
        PlanningExceptionActionV1, PlanningExceptionV1, RecurrenceDayV1, RecurrenceV1, ScenarioV1,
        StartingInclusionV1, StartingUncertaintyKindV1,
    },
    recognition::ActivityRequestV1,
    records::{AuthoritativeRecordV1, RevisionV1},
    state::DomainState,
    time::{DateBasis, DateScope, ReadBasis, SourceValue},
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
    let (mut f, _) = bootstrap_genesis_in(
        path,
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
    (f, scenario)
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
