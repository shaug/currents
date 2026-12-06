//! CUR-028 suggestions through `RecurrenceEngine::suggest` and
//! `VariableRateEngine::suggest`, over the synthetic inputs in
//! `fixtures/planning/suggestions`. Each party in the recurrence fixture
//! holds one case.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_planning::{recurrence::RecurrenceEngine, variable::VariableRateEngine};
use currents_types::{
    amount::Amount,
    ids::{Id, OrganizationId},
    measure::Money,
    planning::{
        CadenceV1, CivilDateV1, RecurrenceInputsV1, RecurrenceProposalV1, VariableAssumptionV1,
        VariableRateInputsV1,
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
