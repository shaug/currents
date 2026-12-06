//! CUR-027 base forecasts through `ForecastEngine::run`, over the synthetic
//! inputs in `fixtures/planning/forecast`. No test opens a service.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_planning::forecast::ForecastEngine;
use currents_types::{
    amount::Amount,
    errors::ErrorClass,
    evidence::CoverageStatus,
    ids::{AccountId, Id},
    measure::Money,
    planning::{
        AssumptionStatusV1, CivilDateV1, ExpandedForecastInputsV1, ForecastOutputV1,
        ForecastRequestV1, ForecastRunV1, ForecastStartingPositionV1, PlannedLegV1,
        PlanningAmountsV1, PlanningEmptyV1, PlanningExceptionActionV1, PlanningExceptionV1,
        PlanningReplacementV1, SettlementRuleV1, StartingInclusionV1, StartingUncertaintyKindV1,
    },
    time::SourceValue,
};
use refusal::refuses;
use std::collections::BTreeSet;

fn id<T: Id>(n: u32) -> T {
    T::new(format!("00000000-0000-0000-0000-{n:012}").parse().unwrap()).unwrap()
}
const CHECKING: u32 = 10;
fn date(s: &str) -> CivilDateV1 {
    serde_json::from_value(serde_json::json!(s)).unwrap()
}
fn usd(n: i128) -> Amount {
    Amount::new(n, 0, id(1)).unwrap()
}
fn fixture() -> (ForecastRequestV1, ExpandedForecastInputsV1) {
    let mut f: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/planning/forecast/inputs.json"
    ))
    .unwrap();
    let request = serde_json::from_value(f["request"].take()).unwrap();
    (request, serde_json::from_value(f["inputs"].take()).unwrap())
}
fn base(request: &ForecastRequestV1, inputs: &ExpandedForecastInputsV1) -> ForecastOutputV1 {
    let mut run = ForecastEngine::run(request, inputs).unwrap();
    assert_eq!(run.outputs.len(), 1);
    run.outputs.remove(0)
}
/// The account's balance on each horizon day, `None` where it is unknown.
fn balances(output: &ForecastOutputV1, account: u32) -> Vec<(String, Option<Amount>)> {
    (output.daily_balances.iter())
        .filter(|b| b.account == id(account))
        .map(|b| {
            let amount = match &b.amount {
                SourceValue::Known(m) => Some(m.amount()),
                _ => None,
            };
            (b.date.0.to_string(), amount)
        })
        .collect()
}
/// The balance on `day`, which must be a horizon day with a known balance.
fn on(output: &ForecastOutputV1, account: u32, day: &str) -> Amount {
    let balances = balances(output, account);
    let found = balances.iter().find(|(d, _)| d == day).unwrap();
    found.1.unwrap()
}
fn labels(output: &ForecastOutputV1, account: u32) -> BTreeSet<StartingUncertaintyKindV1> {
    (output.starting_position_uncertainty.iter())
        .filter(|u| u.account == id(account))
        .map(|u| u.kind)
        .collect()
}
fn position(account: u32, amount: SourceValue<Money>) -> ForecastStartingPositionV1 {
    ForecastStartingPositionV1 {
        account: id(account),
        as_of: date("2024-01-30"),
        amount,
        selected_basis: vec![],
        inclusion_map: vec![],
        uncertainty: vec![],
    }
}
/// The account's balances are unknown on every day, and so is its minimum.
fn unknown_every_day(output: &ForecastOutputV1, account: u32) {
    let days = balances(output, account);
    assert_eq!(days.len(), 30);
    assert!(days.iter().all(|(_, amount)| amount.is_none()));
    let minimum = (output.minimum_balances.iter())
        .find(|m| m.account == id(account))
        .unwrap();
    assert_eq!(minimum.amount, SourceValue::Unknown);
    assert_eq!(minimum.date, SourceValue::Unknown);
}

#[test]
fn cur_027_4() {
    let (request, inputs) = fixture();

    // Criterion 2: an unknown starting amount, a known one labeled
    // `UnknownAmount`, and an exception-leg account with no starting position.
    let mut more = inputs.clone();
    more.starting_positions
        .push(position(11, SourceValue::Unknown));
    let mut labeled = position(13, SourceValue::Known(Money::new(10, 0, id(1)).unwrap()));
    labeled.uncertainty = vec![StartingUncertaintyKindV1::UnknownAmount];
    more.starting_positions.push(labeled);
    more.commitments[0].exceptions.push(PlanningExceptionV1 {
        ordinal: currents_types::ids::Ordinal(5),
        action: PlanningExceptionActionV1::Replace(PlanningReplacementV1 {
            due_date: None,
            legs: vec![PlannedLegV1 {
                id: id(111),
                account_id: id(12),
                amounts: PlanningAmountsV1::Nominal(Money::new(-1500, 0, id(1)).unwrap()),
                settlement: SettlementRuleV1::SameDay(PlanningEmptyV1 {}),
            }],
        }),
        reason: "synthetic card month".into(),
    });
    let output = base(&request, &more);
    assert_eq!(output.unknown_accounts, [id::<AccountId>(11), id(13)]);
    assert_eq!(output.omitted_accounts, [id::<AccountId>(12)]);
    for account in [11, 12, 13] {
        assert!(balances(&output, account).is_empty());
        assert!(
            !output
                .minimum_balances
                .iter()
                .any(|m| m.account == id(account))
        );
    }
    assert_eq!(
        labels(&output, 13),
        [StartingUncertaintyKindV1::UnknownAmount].into()
    );
    assert_eq!(output.coverage[0].status, CoverageStatus::Partial);

    // Criterion 3: `UnknownOwnership` on the starting position, an unknown
    // consumption and a unit mismatch each leave every balance unknown.
    let mut owner = inputs.clone();
    owner.starting_positions[0].uncertainty = vec![StartingUncertaintyKindV1::UnknownOwnership];
    let mut inclusion = inputs.clone();
    inclusion.consumptions[1].unknown = usd(-100);
    let mut unsure = inclusion.matches[0].clone();
    (unsure.id, unsure.inclusion) = (id(502), StartingInclusionV1::Unknown);
    inclusion.matches.push(unsure);
    let mut unit = inputs.clone();
    unit.starting_positions[0].amount = SourceValue::Known(Money::new(5000, 0, id(2)).unwrap());
    for (case, label) in [
        (owner, StartingUncertaintyKindV1::UnknownOwnership),
        (inclusion, StartingUncertaintyKindV1::UnknownInclusion),
        (unit, StartingUncertaintyKindV1::UnitMismatch),
    ] {
        let output = base(&request, &case);
        assert_eq!(labels(&output, CHECKING), [label].into());
        unknown_every_day(&output, CHECKING);
        assert_eq!(output.coverage[0].status, CoverageStatus::Unknown);
        let conflicts = usize::from(label == StartingUncertaintyKindV1::UnknownInclusion);
        assert_eq!(output.matching_conflicts, vec![id(502); conflicts]);
    }
    // `BoundaryBeforeStart` is a label only.
    let mut boundary = inputs.clone();
    boundary.starting_positions[0].uncertainty =
        vec![StartingUncertaintyKindV1::BoundaryBeforeStart];
    let output = base(&request, &boundary);
    assert_eq!(
        labels(&output, CHECKING),
        [StartingUncertaintyKindV1::BoundaryBeforeStart].into()
    );
    assert_eq!(on(&output, CHECKING, "2024-02-29"), usd(3500));

    // Criterion 4: the scenario's assumptions, listed or missing.
    let output = base(&request, &inputs);
    let statuses: Vec<_> = (output.assumptions.iter())
        .map(|a| (a.assumption, a.status))
        .collect();
    assert_eq!(
        statuses,
        [
            (id(300), AssumptionStatusV1::Listed),
            (id(301), AssumptionStatusV1::Missing)
        ]
    );

    // Criterion 5: the January occurrence fell due before the boundary. It
    // is overdue once and moves no balance, whatever the start date.
    assert_eq!(output.overdue, [inputs.consumptions[0].occurrence.clone()]);
    assert_eq!(on(&output, CHECKING, "2024-01-31"), usd(4500));
    assert_eq!(on(&output, CHECKING, "2024-02-29"), usd(3500));
    let mut later = request.clone();
    later.start = date("2024-02-20");
    let run = ForecastEngine::run(&later, &inputs).unwrap();
    assert_eq!(run.expanded_inputs, inputs);
    let output = &run.outputs[0];
    assert_eq!(output.overdue, [inputs.consumptions[0].occurrence.clone()]);
    assert_eq!(on(output, CHECKING, "2024-02-20"), usd(3500));
    assert_eq!(on(output, CHECKING, "2024-03-20"), usd(3500));
    let input_legs: BTreeSet<_> = inputs.matches.iter().map(|m| m.economic_leg).collect();
    assert!(
        output
            .inclusion_maps
            .iter()
            .all(|m| input_legs.contains(&m.economic_leg))
    );

    // Criterion 6: the applied 200 moves the balance once, and the pending
    // 300 stands in for its share of the 1,500 expectation, so February's
    // occurrence moves 1,500 in all. An included 500 is already in the
    // starting amount and moves nothing.
    let output = base(&request, &inputs);
    assert_eq!(on(&output, CHECKING, "2024-02-14"), usd(4500));
    assert_eq!(on(&output, CHECKING, "2024-02-15"), usd(3500));
    let mut included = inputs.clone();
    let february = &mut included.consumptions[1];
    (february.included, february.applied, february.pending) = (usd(-500), usd(0), usd(0));
    let output = base(&request, &included);
    assert_eq!(on(&output, CHECKING, "2024-01-31"), usd(5000));
    assert_eq!(on(&output, CHECKING, "2024-02-15"), usd(4000));
}

#[test]
fn cur_027_base_run() {
    let (request, inputs) = fixture();

    // Criterion 1: one balance per horizon day through the clamped end.
    let horizons: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../fixtures/planning/forecast/horizons.json"
    ))
    .unwrap();
    for h in horizons {
        let mut r = request.clone();
        r.start = serde_json::from_value(h["start"].clone()).unwrap();
        r.months = serde_json::from_value(h["months"].clone()).unwrap();
        let output = base(&r, &inputs);
        let days = balances(&output, CHECKING);
        assert_eq!(days.len() as u64, h["days"], "{h}");
        assert_eq!(days.first().unwrap().0, h["start"], "{h}");
        assert_eq!(days.last().unwrap().0, h["end"], "{h}");
    }
    let run = ForecastEngine::run(&request, &inputs).unwrap();
    let expected: ForecastRunV1 = serde_json::from_str(include_str!(
        "../../../fixtures/planning/forecast/base-run.json"
    ))
    .unwrap();
    assert_eq!(run, expected);

    // Criterion 7: each refusal names its field.
    type Edit = fn(&mut ExpandedForecastInputsV1);
    let cases: [(Edit, &str); 6] = [
        (|i| i.commitments.clear(), "commitment_versions"),
        (
            |i| {
                let mut other = i.commitments[0].clone();
                (other.id, other.revision.identity) = (id(102), id(102));
                other.calendar_data.timezone = "Europe/Paris".into();
                i.scenario.commitments.push(id(102));
                i.commitments.push(other);
            },
            "commitments",
        ),
        (|i| i.scenario.commitments.clear(), "commitments"),
        (
            |i| i.scenario.assumptions.retain(|a| *a != id(300)),
            "assumptions",
        ),
        (
            |i| i.occurrences[0].key.commitment_id = id(102),
            "occurrences",
        ),
        (
            |i| i.consumptions[0].occurrence.commitment_id = id(102),
            "consumptions",
        ),
    ];
    for (edit, field) in cases {
        let mut changed = inputs.clone();
        edit(&mut changed);
        let error = refuses(ForecastEngine::run(&request, &changed), field);
        assert_eq!(error.class, ErrorClass::InvalidReference);
    }

    // Criterion 8: the same request and inputs give the same bytes and ID,
    // and other inputs another ID.
    let again = ForecastEngine::run(&request, &inputs).unwrap();
    assert_eq!(
        serde_json::to_vec(&again).unwrap(),
        serde_json::to_vec(&run).unwrap()
    );
    let mut later = request.clone();
    later.start = date("2024-02-01");
    assert_ne!(ForecastEngine::run(&later, &inputs).unwrap().id, run.id);
}
