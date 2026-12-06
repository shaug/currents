//! CUR-028 suggestions through `RecurrenceEngine::suggest` and
//! `VariableRateEngine::suggest`, and daily variable spending through
//! `ForecastEngine::run`, over the synthetic inputs in
//! `fixtures/planning/suggestions`. Each party in the recurrence fixture
//! holds one case.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_planning::{
    forecast::ForecastEngine, recurrence::RecurrenceEngine, variable::VariableRateEngine,
};
use currents_types::{
    amount::Amount,
    ids::{AssumptionId, Id, LegId, OrganizationId},
    measure::Money,
    planning::{
        AssumptionActualV1, CadenceV1, CivilDateV1, ExpandedForecastInputsV1, ForecastOutputV1,
        ForecastRequestV1, ForecastVariantV1, PlanningAmountsV1, RecurrenceInputsV1,
        RecurrenceProposalV1, VariableAssumptionV1, VariableDayV1, VariableRateInputsV1,
    },
    time::SourceValue,
};
use refusal::refuses;

fn id<T: Id>(n: u32) -> T {
    T::new(format!("00000000-0000-0000-0000-{n:012}").parse().unwrap()).unwrap()
}
fn date(s: &str) -> CivilDateV1 {
    serde_json::from_value(serde_json::json!(s)).unwrap()
}
fn dates(days: &[&str]) -> Vec<CivilDateV1> {
    days.iter().map(|d| date(d)).collect()
}
/// `n` hundredths of a dollar.
fn cents(n: i128) -> Amount {
    Amount::new(n, 2, id(1)).unwrap()
}
fn ids<T: Id>(ns: &[u32]) -> Vec<T> {
    ns.iter().map(|n| id(*n)).collect()
}
fn recurrence() -> RecurrenceInputsV1 {
    serde_json::from_str(include_str!(
        "../../../fixtures/planning/suggestions/legs.json"
    ))
    .unwrap()
}
/// The proposals for `party`'s legs.
fn of(proposals: &[RecurrenceProposalV1], party: u32) -> Vec<&RecurrenceProposalV1> {
    let party: OrganizationId = id(party);
    proposals.iter().filter(|p| p.party == party).collect()
}

#[test]
fn cur_028_1() {
    let inputs = recurrence();
    let all = RecurrenceEngine::suggest(&inputs).unwrap();

    // Two legs with one party give no proposal.
    assert!(of(&all, 21).is_empty());

    // Three monthly legs with different amounts give one Monthly proposal.
    let [p] = of(&all, 22)[..] else {
        panic!("{all:?}")
    };
    assert_eq!(p.cadence, CadenceV1::Monthly);
    assert!(!p.conflict);
    assert_eq!(p.support, ids::<_>(&[2201, 2202, 2203]));
    assert_eq!(
        (p.median, p.minimum, p.maximum),
        (cents(-11025), cents(-12050), cents(-10000))
    );
    assert_eq!((p.first, p.last), (date("2026-01-05"), date("2026-03-05")));
    assert_eq!((p.date_error, p.missing.len()), (0, 0));

    // Three monthly legs with no party give no proposal: every proposal
    // names a fixture party, and none supports a leg without one.
    let unnamed = ids::<_>(&[2301, 2302, 2303]);
    assert!(
        all.iter()
            .all(|p| p.support.iter().all(|l| !unnamed.contains(l)))
    );

    // Weekly and monthly fit with a total date error of 3 each, so each
    // gives a proposal marked `conflict`.
    let tied = of(&all, 24);
    let cadences: Vec<_> = tied
        .iter()
        .map(|p| (p.cadence, p.conflict, p.date_error))
        .collect();
    assert_eq!(
        cadences,
        [(CadenceV1::Weekly, true, 3), (CadenceV1::Monthly, true, 3)]
    );
    assert_eq!(tied[1].missing, dates(&["2026-08-01"]));
    // Each four-week gap misses three weeks, and the nine-week gap eight.
    assert_eq!(tied[0].missing.len(), 14);
    assert_eq!(tied[0].missing[..2], dates(&["2026-07-08", "2026-07-15"]));

    // A missing month is listed, not filled.
    let [p] = of(&all, 25)[..] else {
        panic!("{all:?}")
    };
    assert_eq!(p.cadence, CadenceV1::Monthly);
    assert_eq!(p.missing, dates(&["2026-03-15"]));
    assert_eq!(p.date_error, 0);

    // Quarterly legs give a Quarterly proposal, and the Monthly fit they
    // tie with gives none.
    let found: Vec<_> = of(&all, 26)
        .iter()
        .map(|p| (p.cadence, p.conflict))
        .collect();
    assert_eq!(found, [(CadenceV1::Quarterly, false)]);

    // Month ends step to the next month's end.
    let [p] = of(&all, 27)[..] else {
        panic!("{all:?}")
    };
    assert_eq!((p.cadence, p.date_error), (CadenceV1::Monthly, 0));
    assert_eq!(p.median, cents(250_000));

    // Pending and matched supporting legs, and their commitments in ID order.
    let [p] = of(&all, 28)[..] else {
        panic!("{all:?}")
    };
    assert_eq!(p.pending, ids::<_>(&[2802]));
    assert_eq!(p.matched, ids::<_>(&[2801, 2803]));
    assert_eq!(p.commitments, ids::<_>(&[501, 502]));

    // Seven legs give a proposal from the latest six. The two middle
    // amounts, -10.03 and -10.02, average -10.025, which rounds half to
    // even to -10.02.
    let [p] = of(&all, 29)[..] else {
        panic!("{all:?}")
    };
    assert_eq!(p.support, ids::<_>(&[2902, 2903, 2904, 2905, 2906, 2907]));
    assert_eq!(p.first, date("2026-02-20"));
    assert_eq!(
        (p.median, p.minimum, p.maximum),
        (cents(-1002), cents(-1005), cents(-1000))
    );
}

/// Proposals come in party order for one account, kind and unit, and the
/// order of the input legs does not change them.
#[test]
fn cur_028_1_order() {
    let mut inputs = recurrence();
    let all = RecurrenceEngine::suggest(&inputs).unwrap();
    let parties: Vec<OrganizationId> = all.iter().map(|p| p.party).collect();
    assert_eq!(
        parties,
        ids::<_>(&[22, 24, 24, 25, 26, 27, 28, 29]),
        "{all:?}"
    );
    inputs.legs.reverse();
    assert_eq!(RecurrenceEngine::suggest(&inputs).unwrap(), all);
}

/// A leg whose unit `units` does not define, or a leg ID twice, is refused.
#[test]
fn cur_028_1_refusals() {
    let mut inputs = recurrence();
    inputs.units.clear();
    refuses(RecurrenceEngine::suggest(&inputs), "units");

    let mut inputs = recurrence();
    let again = inputs.legs[0].clone();
    inputs.legs.push(again);
    refuses(RecurrenceEngine::suggest(&inputs), "legs");
}

/// One account's spending in one category as of 2 April 2026: January totals
/// −300.00, February −310.00 in one pending leg, and March −400.00. A
/// December leg and a pending April leg sit outside the three months.
fn variable() -> VariableRateInputsV1 {
    serde_json::from_str(include_str!(
        "../../../fixtures/planning/suggestions/variable.json"
    ))
    .unwrap()
}
fn suggest(inputs: &VariableRateInputsV1) -> VariableAssumptionV1 {
    VariableRateEngine::suggest(inputs).unwrap()
}

#[test]
fn cur_028_3_insufficient() {
    let months = vec![date("2026-01-01"), date("2026-02-01"), date("2026-03-01")];
    // Three complete months give their median, with the months, their totals
    // and the legs in them. The pending February leg is disclosed; the
    // pending April leg supports nothing.
    let three = suggest(&variable());
    assert_eq!(
        three,
        VariableAssumptionV1 {
            account: id(10),
            category: Some(id(70)),
            months: months.clone(),
            totals: vec![cents(-30000), cents(-31000), cents(-40000)],
            estimate: SourceValue::Known(Money::new(-31000, 2, id(1)).unwrap()),
            support: ids(&[601, 602, 603, 604, 605]),
            pending: ids(&[603]),
        }
    );

    // With January not complete, two complete months give no estimate, not
    // zero, and still name the months examined.
    let mut two = variable();
    two.complete_months.retain(|m| *m != date("2026-01-01"));
    let missing = VariableAssumptionV1 {
        months,
        totals: vec![],
        estimate: SourceValue::Missing,
        support: vec![],
        pending: vec![],
        ..three
    };
    assert_eq!(suggest(&two), missing);

    // A middle month that is not complete also leaves the estimate missing.
    let mut gap = variable();
    gap.complete_months.retain(|m| *m != date("2026-02-01"));
    assert_eq!(suggest(&gap), missing);

    // A complete month with no legs totals zero: −300.00, 0.00 and −400.00
    // give −300.00.
    let mut empty = variable();
    empty.legs.retain(|l| l.date != date("2026-02-14"));
    let zero = suggest(&empty);
    assert_eq!(zero.totals, [cents(-30000), cents(0), cents(-40000)]);
    assert_eq!(
        zero.estimate,
        SourceValue::Known(Money::new(-30000, 2, id(1)).unwrap())
    );
    assert_eq!(zero.pending, []);

    // Legs in two units are refused on `legs`.
    let mut mixed = variable();
    mixed.legs[0].amount = Amount::new(-100, 0, id(2)).unwrap();
    refuses(VariableRateEngine::suggest(&mixed), "legs");
}

/// Checking's 5,000.00 balance on 28 February 2026 and a one-month run from
/// 1 March. Groceries, assumption 300, spend a range of −620.00, −310.00 and
/// −155.00 a month, with a −100.00 actual on 10 March. Assumption 301 spends
/// −31.00 a month with no category and reads the −25.00 leg 801 on 12 March,
/// whose category is not known.
fn allocation() -> (ForecastRequestV1, ExpandedForecastInputsV1) {
    let mut f: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/planning/suggestions/allocation.json"
    ))
    .unwrap();
    let request = serde_json::from_value(f["request"].take()).unwrap();
    (request, serde_json::from_value(f["inputs"].take()).unwrap())
}
const GROCERIES: u32 = 300;
const UNCLASSIFIED: u32 = 301;
/// The run's output in `variant`.
fn output(
    request: &ForecastRequestV1,
    inputs: &ExpandedForecastInputsV1,
    variant: ForecastVariantV1,
) -> ForecastOutputV1 {
    let run = ForecastEngine::run(request, inputs).unwrap();
    run.outputs
        .into_iter()
        .find(|o| o.variant == variant)
        .unwrap()
}
/// Assumption `n`'s days in `output`.
fn days_of(output: &ForecastOutputV1, n: u32) -> Vec<&VariableDayV1> {
    let assumption: AssumptionId = id(n);
    (output.variable_days.iter())
        .filter(|d| d.assumption == assumption)
        .collect()
}
/// Each of assumption `n`'s days in `output` with its share, as text.
fn shares(output: &ForecastOutputV1, n: u32) -> Vec<(String, Amount)> {
    (days_of(output, n).into_iter())
        .map(|d| (d.date.0.to_string(), d.share))
        .collect()
}
/// Checking's balance on `day` in `output`.
fn balance(output: &ForecastOutputV1, day: &str) -> SourceValue<Money> {
    (output.daily_balances.iter())
        .find(|b| b.date == date(day))
        .unwrap()
        .amount
        .clone()
}
fn known(n: i128) -> SourceValue<Money> {
    SourceValue::Known(Money::new(n, 2, id(1)).unwrap())
}
/// Each day of March 2026 from `first` on, as text.
fn march(first: u8) -> Vec<String> {
    (first..=31).map(|d| format!("2026-03-{d:02}")).collect()
}

#[test]
fn cur_028_2() {
    use ForecastVariantV1::{Base, Downside, Upside};
    let (request, inputs) = allocation();
    let base = output(&request, &inputs, Base);

    // Criterion 1: −310.00 over 31 days gives −10.00 on each day after
    // `as_of`. The run's last day, 1 April, takes April's first share.
    let groceries = shares(&base, GROCERIES);
    let expected: Vec<_> = (march(1).into_iter())
        .map(|d| (d, cents(-1000)))
        .chain([("2026-04-01".to_string(), cents(-1034))])
        .collect();
    assert_eq!(groceries, expected);

    // Criterion 2: the −100.00 actual consumes 10 March's share and leaves
    // −90.00 of variance; 11 March on keeps the full rate.
    let days = days_of(&base, GROCERIES);
    let tenth = days[9];
    assert_eq!(tenth.date, date("2026-03-10"));
    assert_eq!(
        (tenth.actual, tenth.residual, tenth.variance),
        (cents(-10000), cents(0), cents(-9000))
    );
    for d in &days[10..31] {
        assert_eq!(
            (d.actual, d.residual, d.variance),
            (cents(0), cents(-1000), cents(0))
        );
    }
    // The actual moves the balance on its own day: 5,000.00 less nine days
    // of 11.00, then 100.00 and assumption 301's 1.00 on 10 March.
    assert_eq!(balance(&base, "2026-03-09"), known(490_100));
    assert_eq!(balance(&base, "2026-03-10"), known(480_000));

    // Criterion 6: the leg with no known category is a warning in every
    // variant, and assumption 301 reads it as its actual on 12 March.
    let leg: LegId = id(801);
    for variant in [Base, Downside, Upside] {
        assert_eq!(output(&request, &inputs, variant).variable_warnings, [leg]);
    }
    let twelfth = days_of(&base, UNCLASSIFIED)[11];
    assert_eq!(twelfth.date, date("2026-03-12"));
    assert_eq!(
        (
            twelfth.share,
            twelfth.actual,
            twelfth.residual,
            twelfth.variance
        ),
        (cents(-100), cents(-2500), cents(0), cents(-2400))
    );

    // Spending counts every residual and actual: March's 300.00 and 100.00
    // and April's first 10.34 for groceries, and 30.00, 25.00 and 1.04 for
    // assumption 301. The last day's balance is 5,000.00 less that.
    let spending: Vec<_> = (base.spending.iter()).map(|s| s.amount.clone()).collect();
    assert_eq!(spending, [known(46_638)]);
    assert_eq!(balance(&base, "2026-04-01"), known(453_362));

    // A +20.00 refund on 20 March consumes none of the day's share: the
    // share stays whole, the refund is all variance, and spending does not
    // change. The balance moves by the refund less both shares.
    let mut refunded = inputs.clone();
    refunded.assumption_actuals.push(AssumptionActualV1 {
        assumption: id(GROCERIES),
        leg: id(802),
        date: date("2026-03-20"),
        amount: cents(2000),
    });
    let with_refund = output(&request, &refunded, Base);
    let twentieth = days_of(&with_refund, GROCERIES)[19];
    assert_eq!(twentieth.date, date("2026-03-20"));
    assert_eq!(
        (twentieth.actual, twentieth.residual, twentieth.variance),
        (cents(2000), cents(-1000), cents(2000))
    );
    assert_eq!(with_refund.spending, base.spending);
    assert_eq!(balance(&with_refund, "2026-03-19"), known(467_700));
    assert_eq!(balance(&with_refund, "2026-03-20"), known(468_600));

    // A −7.00 pending actual dated 27 February, which the starting amount
    // does not hold, moves the balance on 1 March and consumes none of that
    // day's share.
    let mut pending = inputs.clone();
    pending.assumption_actuals.insert(
        0,
        AssumptionActualV1 {
            assumption: id(GROCERIES),
            leg: id(803),
            date: date("2026-02-27"),
            amount: cents(-700),
        },
    );
    let with_pending = output(&request, &pending, Base);
    let first = days_of(&with_pending, GROCERIES)[0];
    assert_eq!(first.date, date("2026-03-01"));
    assert_eq!((first.actual, first.residual), (cents(0), cents(-1000)));
    assert_eq!(balance(&base, "2026-03-01"), known(498_900));
    assert_eq!(balance(&with_pending, "2026-03-01"), known(498_200));

    // Criterion 5: the range's low bound in Downside and its high bound in
    // Upside.
    for (variant, daily) in [(Downside, -2000), (Upside, -500)] {
        let first = shares(&output(&request, &inputs, variant), GROCERIES)[0].clone();
        assert_eq!(first, ("2026-03-01".to_string(), cents(daily)));
    }

    // Criterion 3: with `as_of` on 5 March, 6 March gets a full share and
    // 1 to 5 March get none.
    let mut later = inputs.clone();
    later.starting_positions[0].as_of = date("2026-03-05");
    let found = shares(&output(&request, &later, Base), GROCERIES);
    assert_eq!(found[0], ("2026-03-06".to_string(), cents(-1000)));
    let days: Vec<_> = found.iter().map(|(d, _)| d.clone()).collect();
    assert_eq!(days[..26], march(6));

    // Criterion 4: −100.00 over April's 30 days gives ten days of −3.34 and
    // twenty of −3.33, the larger shares first.
    let mut april = inputs.clone();
    april.starting_positions[0].as_of = date("2026-03-31");
    (april.assumption_actuals, april.unclassified_legs) = (vec![], vec![]);
    april.assumptions[0].amounts =
        PlanningAmountsV1::Nominal(Money::new(-10_000, 2, id(1)).unwrap());
    let mut from_april = request.clone();
    from_april.start = date("2026-04-01");
    let found = shares(&output(&from_april, &april, Base), GROCERIES);
    let in_april: Vec<_> = (found.iter())
        .filter(|(d, _)| d.starts_with("2026-04"))
        .map(|(_, share)| *share)
        .collect();
    let expected: Vec<_> = (0..30)
        .map(|n| cents(if n < 10 { -334 } else { -333 }))
        .collect();
    assert_eq!(in_april, expected);

    // An actual whose assumption is not an input, and an assumption whose
    // unit has no definition, are refused.
    let mut stray = inputs.clone();
    stray.assumption_actuals[0].assumption = id(399);
    refuses(ForecastEngine::run(&request, &stray), "assumption_actuals");
    let mut undefined = inputs;
    undefined.units.clear();
    refuses(ForecastEngine::run(&request, &undefined), "units");
}
