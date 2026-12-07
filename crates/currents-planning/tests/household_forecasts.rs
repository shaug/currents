//! CUR-027 forecasts through `ForecastEngine::run` and their comparisons,
//! over the synthetic inputs in `fixtures/planning/forecast`. No test opens a
//! service.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_planning::{
    calendar::CalendarEngine, commitments::CommitmentEngine, forecast::ForecastEngine,
};
use currents_types::{
    amount::Amount,
    errors::ErrorClass,
    evidence::CoverageStatus,
    ids::{AccountId, Id},
    measure::Money,
    planning::{
        AssumptionStatusV1, CardPaymentRuleV1, CivilDateV1, CommitmentKindV1,
        ExpandedForecastInputsV1, ForecastOutputV1, ForecastRequestV1, ForecastRunV1,
        ForecastStartingPositionV1, ForecastVariantV1, OccurrenceKeyV1, OccurrenceStatusV1,
        PlannedLegConsumptionV1, PlannedLegV1, PlanningAmountsV1, PlanningEmptyV1,
        PlanningExceptionActionV1, PlanningExceptionV1, PlanningReplacementV1, SettlementRangeV1,
        SettlementRuleV1, StartingInclusionV1, StartingUncertaintyKindV1, StatementDayV1,
    },
    records::AuthoritativeRecordV1,
    results::AccountingIntent,
    state::DomainState,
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
fn read(text: &str) -> (ForecastRequestV1, ExpandedForecastInputsV1) {
    let mut f: serde_json::Value = serde_json::from_str(text).unwrap();
    let request = serde_json::from_value(f["request"].take()).unwrap();
    (request, serde_json::from_value(f["inputs"].take()).unwrap())
}
fn fixture() -> (ForecastRequestV1, ExpandedForecastInputsV1) {
    read(include_str!(
        "../../../fixtures/planning/forecast/inputs.json"
    ))
}
/// A household with checking, savings, a card and a loan, and one commitment
/// of each kind.
fn household() -> (ForecastRequestV1, ExpandedForecastInputsV1) {
    read(include_str!(
        "../../../fixtures/planning/forecast/household.json"
    ))
}
const SAVINGS: u32 = 20;
const CARD: u32 = 30;
const LOAN: u32 = 40;
const TRANSFER: u32 = 101;
const CARD_PAYMENT: u32 = 106;
const LOAN_PAYMENT: u32 = 107;
/// The run's `Base`, `Downside` and `Upside` outputs.
fn variants(
    request: &ForecastRequestV1,
    inputs: &ExpandedForecastInputsV1,
) -> [ForecastOutputV1; 3] {
    let run = ForecastEngine::run(request, inputs).unwrap();
    let names: Vec<_> = run.outputs.iter().map(|o| o.variant).collect();
    use ForecastVariantV1::{Base, Downside, Upside};
    assert_eq!(names, [Base, Downside, Upside]);
    run.outputs.try_into().unwrap()
}
/// The amount each day moves the account's balance, keyed by day.
fn moves(output: &ForecastOutputV1, account: u32) -> Vec<(String, Amount)> {
    let days = balances(output, account);
    (days.windows(2))
        .filter_map(|w| {
            let (before, after) = (w[0].1.unwrap(), w[1].1.unwrap());
            let change = after
                .checked_add(&before.checked_neg().unwrap(), "test")
                .unwrap();
            (change.coefficient() != 0).then(|| (w[1].0.clone(), change))
        })
        .collect()
}
fn last(output: &ForecastOutputV1, account: u32) -> Amount {
    on(output, account, "2024-02-29")
}
fn spending(output: &ForecastOutputV1, account: u32) -> SourceValue<Money> {
    (output.spending.iter())
        .find(|s| s.account == id(account))
        .unwrap()
        .amount
        .clone()
}
fn spent(n: i128) -> SourceValue<Money> {
    SourceValue::Known(Money::new(n, 0, id(1)).unwrap())
}
fn key(commitment: u32) -> OccurrenceKeyV1 {
    OccurrenceKeyV1 {
        commitment_id: id(commitment),
        series_generation: 1,
        ordinal: currents_types::ids::Ordinal(0),
    }
}
fn moved(day: &str, n: i128) -> (String, Amount) {
    (day.to_string(), usd(n))
}
fn base(request: &ForecastRequestV1, inputs: &ExpandedForecastInputsV1) -> ForecastOutputV1 {
    let mut run = ForecastEngine::run(request, inputs).unwrap();
    assert_eq!(run.outputs.len(), 3);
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

#[test]
fn cur_027_1() {
    let (request, inputs) = household();
    let [base, downside, upside] = variants(&request, &inputs);

    // Criterion 1: the transfer leaves checking on February 5 and reaches
    // savings two days later, for 1,000, in every variant.
    for output in [&base, &downside, &upside] {
        assert!(moves(output, CHECKING).contains(&moved("2024-02-05", -1000)));
        assert!(moves(output, SAVINGS).contains(&moved("2024-02-07", 1000)));
    }
    // A receiving leg that can settle before its sending leg is refused.
    let mut early = inputs.clone();
    let receiving = &mut early.occurrences[0].legs[1];
    receiving.settlement = SettlementRuleV1::Range(SettlementRangeV1 {
        earliest: date("2024-02-04"),
        latest: date("2024-02-07"),
    });
    let error = refuses(ForecastEngine::run(&request, &early), "commitments");
    assert_eq!(error.class, ErrorClass::InvalidReference);
    assert_eq!(error.affected_scope, [id(TRANSFER)]);

    // A leg that repeats its commitment's rule settles in the commitment's
    // range, as expansion resolves both: the Saturday utilities bill moves
    // to Monday under next-weekday, and a shared window stays the window.
    let mut repeated = inputs.clone();
    for (earliest, latest, base_day, downside_day) in [
        ("2024-02-12", "2024-02-12", "2024-02-12", "2024-02-12"),
        ("2024-02-08", "2024-02-12", "2024-02-10", "2024-02-08"),
    ] {
        let range = SettlementRangeV1 {
            earliest: date(earliest),
            latest: date(latest),
        };
        let utilities = &mut repeated.occurrences[1];
        utilities.settlement_range = range.clone();
        utilities.legs[0].settlement = SettlementRuleV1::Range(range);
        let [base, downside, _] = variants(&request, &repeated);
        assert!(moves(&base, CHECKING).contains(&moved(base_day, -500)));
        assert!(moves(&downside, CHECKING).contains(&moved(downside_day, -600)));
    }

    // Criterion 2: the downside takes the larger expense on its earliest day
    // and the smaller income on its latest, and lowers checking and savings.
    assert_eq!(
        moves(&downside, CHECKING),
        [
            moved("2024-02-05", -1000),
            moved("2024-02-08", -600),
            moved("2024-02-20", -400),
            moved("2024-02-25", -500)
        ]
    );
    assert!(moves(&downside, SAVINGS).contains(&moved("2024-02-17", 1800)));
    assert!(moves(&upside, SAVINGS).contains(&moved("2024-02-13", 2200)));
    assert_eq!(
        (last(&base, CHECKING), last(&downside, CHECKING)),
        (usd(2900), usd(2500))
    );
    assert_eq!(
        (last(&base, SAVINGS), last(&downside, SAVINGS)),
        (usd(4000), usd(3800))
    );
    // A range that opens before the starting boundary still moves the
    // downside's larger bill, on the first day, and leaves nothing overdue.
    let mut early = inputs.clone();
    early.occurrences[1].settlement_range.earliest = date("2024-01-29");
    let [early_base, early_downside, _] = variants(&request, &early);
    assert_eq!(on(&early_downside, CHECKING, "2024-01-31"), usd(4400));
    assert_eq!(last(&early_downside, CHECKING), usd(2500));
    assert!(early_downside.overdue.is_empty());
    assert!(
        early_downside
            .opposite_accounts
            .iter()
            .all(|a| *a != id(CHECKING))
    );
    assert_eq!(last(&early_base, CHECKING), usd(2900));
    // The groceries settle after the statement day in the base and before it
    // in the downside, so the downside's payment covers them and the card
    // ends the horizon higher.
    assert!(moves(&base, CARD).contains(&moved("2024-02-12", -250)));
    assert!(moves(&downside, CARD).contains(&moved("2024-02-09", -300)));
    assert_eq!(
        (last(&base, CARD), last(&downside, CARD)),
        (usd(-250), usd(0))
    );
    assert_eq!(downside.opposite_accounts, [id::<AccountId>(CARD)]);
    assert!(base.opposite_accounts.is_empty());
    // In the upside every account ends at least as well off as in the base.
    assert!(upside.opposite_accounts.is_empty());
    assert_eq!(last(&upside, CARD), usd(-200));
}

#[test]
fn cur_027_2() {
    let (request, inputs) = household();
    let [base, downside, upside] = variants(&request, &inputs);

    // Criterion 3: the fuel purchase lowers the card by 100 and adds 100 to
    // its spending; the card payment moves checking and the card by the same
    // amount and adds no spending.
    assert_eq!(moves(&base, CARD)[0], moved("2024-02-03", -100));
    assert!(moves(&base, CARD).contains(&moved("2024-02-20", 100)));
    assert!(moves(&base, CHECKING).contains(&moved("2024-02-20", -100)));
    assert_eq!(spending(&base, CARD), spent(350));
    assert_eq!(
        (spending(&downside, CARD), spending(&upside, CARD)),
        (spent(400), spent(300))
    );
    assert!(!base.spending.iter().any(|s| s.account == id(SAVINGS)));

    // Criterion 4: each variant's payment is its purchases from the run's
    // start through the February 10 statement day.
    let payments: Vec<_> = [&base, &downside, &upside]
        .iter()
        .map(|o| {
            assert_eq!(o.derived_payments.len(), 1);
            let p = &o.derived_payments[0];
            assert_eq!(p.occurrence, key(CARD_PAYMENT));
            let period = (p.period.start.unwrap(), p.period.end.unwrap());
            assert_eq!(period, (date("2024-01-31").0, date("2024-02-10").0));
            p.amount.amount()
        })
        .collect();
    assert_eq!(payments, [usd(100), usd(400), usd(100)]);
    // A statement day of 31 is February 29 in February, which falls after
    // the payment's due date, so the period ends on January 31.
    let mut clamped = inputs.clone();
    clamped.commitments[5].payment = Some(CardPaymentRuleV1::StatementBalance(StatementDayV1 {
        statement_day: 31,
    }));
    let [clamped, ..] = variants(&request, &clamped);
    let period = &clamped.derived_payments[0].period;
    assert_eq!(period.end, Some(date("2024-01-31").0));
    assert_eq!(clamped.derived_payments[0].amount.amount(), usd(0));

    // Criterion 5: the loan leg pays 400 of principal, and the other 100 is
    // checking's spending beside the 500 utilities bill.
    assert!(moves(&base, LOAN).contains(&moved("2024-02-25", 400)));
    assert_eq!(spending(&base, CHECKING), spent(600));
    assert_eq!(spending(&downside, CHECKING), spent(700));
    assert!(base.unknown_principal.is_empty());
    // Without a loan leg, the split is unknown.
    let mut unsplit = inputs.clone();
    unsplit.occurrences[6].legs.truncate(1);
    unsplit.consumptions.pop();
    for output in variants(&request, &unsplit) {
        assert_eq!(output.unknown_principal, [key(LOAN_PAYMENT)]);
        assert_eq!(spending(&output, CHECKING), SourceValue::Unknown);
    }
}

#[test]
fn cur_027_card_payment_rule() {
    // Criterion 6: a card payment without a rule, a rule on an expense and a
    // statement day outside 1 to 31 are refused on `payment`.
    let (request, inputs) = household();
    let (zone, bytes) = jiff_tzdb::get("America/New_York").unwrap();
    let engine =
        CommitmentEngine::new(CalendarEngine::new(zone, jiff_tzdb::VERSION, bytes).unwrap());
    let payment = inputs.commitments[5].clone();
    assert_eq!(payment.kind, CommitmentKindV1::CardPayment);
    let mut no_rule = payment.clone();
    no_rule.payment = None;
    let mut expense = inputs.commitments[1].clone();
    expense.payment = Some(CardPaymentRuleV1::Fixed(PlanningEmptyV1 {}));
    let mut day = payment.clone();
    day.payment = Some(CardPaymentRuleV1::StatementBalance(StatementDayV1 {
        statement_day: 32,
    }));
    for case in [no_rule, expense, day] {
        let error = refuses(engine.set(&DomainState::default(), &case), "payment");
        assert_eq!(error.class, ErrorClass::InvalidReference);
    }
    // A transfer whose legs do not sum to zero is refused on `commitments`.
    let mut uneven = inputs.clone();
    uneven.commitments[0].legs[1].amounts =
        PlanningAmountsV1::Nominal(Money::new(900, 0, id(1)).unwrap());
    let error = refuses(ForecastEngine::run(&request, &uneven), "commitments");
    assert_eq!(error.affected_scope, [id(TRANSFER)]);
}

/// A nominal amount of `n` in unit `unit`: 1 is USD and 2 is EUR.
fn nominal(n: i128, unit: u32) -> PlanningAmountsV1 {
    PlanningAmountsV1::Nominal(Money::new(n, 0, id(unit)).unwrap())
}
const USD: u32 = 1;
const EUR: u32 = 2;
const INCOME: u32 = 103;
/// The household with savings in EUR and without its income, whose transfer
/// sends 500 USD from checking and receives 460 EUR into savings. Nothing has
/// matched either transfer leg yet, so each moves its whole amount.
fn two_units() -> (ForecastRequestV1, ExpandedForecastInputsV1) {
    let (request, mut inputs) = household();
    let savings = &mut inputs.starting_positions[1];
    assert_eq!(savings.account, id(SAVINGS));
    savings.amount = SourceValue::Known(Money::new(1000, 0, id(EUR)).unwrap());
    inputs.commitments.retain(|c| c.id != id(INCOME));
    (inputs.occurrences).retain(|o| o.key.commitment_id != id(INCOME));
    (inputs.consumptions).retain(|c| c.occurrence.commitment_id != id(INCOME));
    for legs in [
        &mut inputs.commitments[0].legs,
        &mut inputs.occurrences[0].legs,
    ] {
        legs[0].amounts = nominal(-500, USD);
        legs[1].amounts = nominal(460, EUR);
    }
    for (c, unit) in inputs.consumptions[..2].iter_mut().zip([USD, EUR]) {
        assert_eq!(c.occurrence, key(TRANSFER));
        let zero = Amount::new(0, 0, id(unit)).unwrap();
        (c.expected, c.included, c.applied, c.pending) = (zero, zero, zero, zero);
        (c.unknown, c.residual, c.variance) = (zero, zero, zero);
    }
    (request, inputs)
}

#[test]
fn cur_027_transfer_two_units() {
    // Criterion 1: each balance moves in its own unit on its settlement day,
    // alike in every variant, and neither account is labeled `UnitMismatch`.
    let (request, inputs) = two_units();
    for output in variants(&request, &inputs) {
        assert!(moves(&output, CHECKING).contains(&moved("2024-02-05", -500)));
        let received = Amount::new(460, 0, id(EUR)).unwrap();
        assert_eq!(moves(&output, SAVINGS), [("2024-02-07".into(), received)]);
        for account in [CHECKING, SAVINGS] {
            let labels = labels(&output, account);
            assert!(!labels.contains(&StartingUncertaintyKindV1::UnitMismatch));
        }
    }

    // Criterion 2: a cross-unit transfer with two sending legs, a third leg
    // or a zero leg is refused on `commitments`, naming the commitment.
    let mut sends_twice = inputs.clone();
    sends_twice.commitments[0].legs[1].amounts = nominal(-460, EUR);
    let mut third = inputs.clone();
    let mut extra = third.commitments[0].legs[1].clone();
    (extra.id, extra.amounts) = (id(1013), nominal(10, EUR));
    third.commitments[0].legs.push(extra);
    let mut zero = inputs.clone();
    zero.commitments[0].legs[1].amounts = nominal(0, EUR);
    for case in [sends_twice, third, zero] {
        let error = refuses(ForecastEngine::run(&request, &case), "commitments");
        assert_eq!(error.class, ErrorClass::InvalidReference);
        assert_eq!(error.affected_scope, [id(TRANSFER)]);
    }

    // Criterion 3: a `Replace` exception that sends USD and receives EUR
    // runs, and an occurrence whose EUR leg settles before its USD leg is
    // refused on `commitments`.
    let mut replaced = inputs.clone();
    let mut legs = replaced.occurrences[0].legs.clone();
    (legs[0].amounts, legs[1].amounts) = (nominal(-400, USD), nominal(370, EUR));
    replaced.commitments[0]
        .exceptions
        .push(PlanningExceptionV1 {
            ordinal: currents_types::ids::Ordinal(0),
            action: PlanningExceptionActionV1::Replace(PlanningReplacementV1 {
                due_date: None,
                legs: legs.clone(),
            }),
            reason: "synthetic smaller transfer".into(),
        });
    replaced.occurrences[0].legs = legs;
    let output = base(&request, &replaced);
    let received = Amount::new(370, 0, id(EUR)).unwrap();
    assert_eq!(moves(&output, SAVINGS), [("2024-02-07".into(), received)]);
    let mut early = inputs.clone();
    early.occurrences[0].legs[1].settlement = SettlementRuleV1::Range(SettlementRangeV1 {
        earliest: date("2024-02-04"),
        latest: date("2024-02-04"),
    });
    let error = refuses(ForecastEngine::run(&request, &early), "commitments");
    assert_eq!(error.affected_scope, [id(TRANSFER)]);
}

#[test]
fn cur_027_card_payment_two_units() {
    // Criterion 4: a card payment whose card leg is in EUR is refused on
    // `commitments` under either rule.
    let (request, inputs) = household();
    let mut statement = inputs.clone();
    let payment = &mut statement.commitments[5];
    assert!(matches!(
        payment.payment,
        Some(CardPaymentRuleV1::StatementBalance(_))
    ));
    payment.legs[1].amounts = nominal(200, EUR);
    let mut fixed = statement.clone();
    fixed.commitments[5].payment = Some(CardPaymentRuleV1::Fixed(PlanningEmptyV1 {}));
    for case in [statement, fixed] {
        let error = refuses(ForecastEngine::run(&request, &case), "commitments");
        assert_eq!(error.class, ErrorClass::InvalidReference);
        assert_eq!(error.affected_scope, [id(CARD_PAYMENT)]);
    }
}

/// The state the inputs fixture's request reads: its scenario, commitment
/// and assumption, through the request's basis.
fn saved_state(request: &ForecastRequestV1, inputs: &ExpandedForecastInputsV1) -> DomainState {
    let mut state = DomainState::default();
    let records = state.records_mut();
    records.insert(AuthoritativeRecordV1::Scenario(inputs.scenario.clone()));
    for c in &inputs.commitments {
        records.insert(AuthoritativeRecordV1::Commitment(c.clone()));
    }
    for a in &inputs.assumptions {
        records.insert(AuthoritativeRecordV1::ForecastAssumption(a.clone()));
    }
    state.set_through(request.basis.through_commit);
    state
}

#[test]
fn cur_027_3_save_ignores_algorithm() {
    let (request, inputs) = fixture();
    let state = saved_state(&request, &inputs);
    // A run from another algorithm, with other outputs, saves as it is.
    let mut run = ForecastEngine::run(&request, &inputs).unwrap();
    run.algorithm_version += 1;
    run.outputs.truncate(1);
    let plan = ForecastEngine::save(&state, &run).unwrap();
    assert_eq!(
        plan.records,
        [AuthoritativeRecordV1::ForecastRun(run.clone())]
    );
    assert!(plan.invalidations.is_empty());
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));

    // The state must hold the run's basis, scenario and revisions, and no
    // record under its ID.
    let mut held = state.clone();
    held.records_mut()
        .insert(AuthoritativeRecordV1::ForecastRun(run.clone()));
    refuses(ForecastEngine::save(&held, &run), "id");
    let mut later = run.clone();
    later.request.basis.through_commit.0 += 1;
    refuses(ForecastEngine::save(&state, &later), "request.basis");
    let mut unknown = run.clone();
    unknown.request.scenario = id(299);
    refuses(ForecastEngine::save(&state, &unknown), "request.scenario");
    let mut missing = run.clone();
    missing.request.commitment_versions[0].version = 2;
    refuses(
        ForecastEngine::save(&state, &missing),
        "request.commitment_versions",
    );
    let mut missing = run;
    missing.request.assumption_versions[0].version = 2;
    refuses(
        ForecastEngine::save(&state, &missing),
        "request.assumption_versions",
    );
}

/// One balance row of a comparison: its variant, date and prediction.
type Row = (ForecastVariantV1, String, SourceValue<Money>);
/// A comparison's balance rows and its statuses.
fn compared(saved: &ForecastRunV1, current: &ForecastRunV1) -> (Vec<Row>, Vec<OccurrenceStatusV1>) {
    let comparison = ForecastEngine::compare(saved, current).unwrap();
    assert_eq!(comparison.run, saved.id);
    let position = &current.expanded_inputs.starting_positions[0];
    let rows = (comparison.balances.iter())
        .map(|b| {
            assert_eq!((b.account, &b.actual), (position.account, &position.amount));
            (b.variant, b.date.0.to_string(), b.predicted.clone())
        })
        .collect();
    let statuses = comparison.occurrences.iter().map(|o| o.status).collect();
    (rows, statuses)
}

#[test]
fn cur_027_compare() {
    let (request, inputs) = fixture();
    let saved = ForecastEngine::run(&request, &inputs).unwrap();
    let mut later = request.clone();
    later.basis.through_commit.0 += 1;
    use ForecastVariantV1::{Base, Downside, Upside};
    use OccurrenceStatusV1::{Exceeded, Met, NotActive, Open, Overdue, PartlyMet};

    // Criterion 3: checking's position is dated January 30, the day before
    // the saved horizon, so each variant's prediction is `Absent`.
    let current = ForecastEngine::run(&later, &inputs).unwrap();
    let (rows, statuses) = compared(&saved, &current);
    let absent = |v| (v, "2024-01-30".to_string(), SourceValue::Absent);
    assert_eq!(rows, [absent(Base), absent(Downside), absent(Upside)]);
    // January's occurrence is overdue, and February's has 500 of 1,500 met.
    assert_eq!(statuses, [Overdue, PartlyMet]);

    // A later position on February 10 gives each variant's saved balance
    // that day. A revision skips February's occurrence, so the current run
    // has no consumption for it.
    let mut now = inputs.clone();
    let position = &mut now.starting_positions[0];
    position.as_of = date("2024-02-10");
    position.amount = SourceValue::Known(Money::new(4700, 0, id(1)).unwrap());
    position.inclusion_map.clear();
    now.matches.clear();
    now.occurrences.remove(1);
    now.consumptions.remove(1);
    let current = ForecastEngine::run(&later, &now).unwrap();
    let (rows, statuses) = compared(&saved, &current);
    let predicted: Vec<_> = (saved.outputs.iter())
        .map(|o| {
            let amount = Money::new(on(o, CHECKING, "2024-02-10").coefficient(), 0, id(1));
            let known = SourceValue::Known(amount.unwrap());
            (o.variant, "2024-02-10".to_string(), known)
        })
        .collect();
    assert_eq!(rows, predicted);
    assert_eq!(
        rows[0].2,
        SourceValue::Known(Money::new(4500, 0, id(1)).unwrap())
    );
    assert_eq!(statuses, [Overdue, NotActive]);

    // Each other status follows from the current consumption.
    type Edit = fn(&mut PlannedLegConsumptionV1);
    let cases: [(Edit, OccurrenceStatusV1); 4] = [
        (|c| c.residual = usd(0), Met),
        (|c| (c.residual, c.variance) = (usd(0), usd(-100)), Exceeded),
        (|c| c.residual = c.expected, Open),
        (|c| (c.residual, c.overdue) = (usd(-1000), true), Overdue),
    ];
    for (edit, status) in cases {
        let mut current = ForecastEngine::run(&later, &inputs).unwrap();
        edit(&mut current.expanded_inputs.consumptions[1]);
        assert_eq!(compared(&saved, &current).1, [Overdue, status]);
    }

    // Criterion 4: a current run of another request is refused, whatever
    // its basis.
    let mut other = later.clone();
    other.start = date("2024-02-01");
    let current = ForecastEngine::run(&other, &inputs).unwrap();
    let error = refuses(ForecastEngine::compare(&saved, &current), "current.request");
    assert_eq!(error.class, ErrorClass::InvalidReference);
    let mut other = request.clone();
    other.assumption_versions.clear();
    let current = ForecastEngine::run(&other, &inputs).unwrap();
    refuses(ForecastEngine::compare(&saved, &current), "current.request");
}

#[test]
fn cur_027_run_checks_calendar_list() {
    // Two commitments in one time zone saved time-zone data 2026a and 2026c.
    let (request, mut inputs) = fixture();
    let older = &mut inputs.commitments[0].calendar_data;
    older.timezone_data_version = "2026a".into();
    let older = (**older).clone();
    let mut other = inputs.commitments[0].clone();
    (other.id, other.revision.identity) = (id(102), id(102));
    other.calendar_data.timezone_data_version = "2026c".into();
    let newer = (*other.calendar_data).clone();
    inputs.scenario.commitments.push(id(102));
    inputs.commitments.push(other);
    inputs.calendar_data = vec![older.clone(), newer.clone()];
    let run = ForecastEngine::run(&request, &inputs).unwrap();
    assert_eq!(
        run.expanded_inputs.calendar_data,
        [older.clone(), newer.clone()]
    );

    // A list that is unsorted, repeats an entry, lacks a commitment's
    // calendar data or holds another time zone is refused.
    let mut paris = newer.clone();
    paris.timezone = "Europe/Paris".into();
    let lists = [
        vec![newer.clone(), older.clone()],
        vec![older.clone(), older.clone(), newer.clone()],
        vec![older.clone()],
        vec![older, newer, paris],
    ];
    for list in lists {
        let mut changed = inputs.clone();
        changed.calendar_data = list;
        let error = refuses(ForecastEngine::run(&request, &changed), "calendar_data");
        assert_eq!(error.class, ErrorClass::InvalidReference);
    }
}
