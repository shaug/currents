//! CUR-028 recurrence suggestions through `RecurrenceEngine::suggest`, over
//! the synthetic legs in `fixtures/planning/suggestions`. Each party in the
//! fixture holds one case.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_planning::recurrence::RecurrenceEngine;
use currents_types::{
    amount::Amount,
    ids::{Id, OrganizationId},
    planning::{CadenceV1, CivilDateV1, RecurrenceInputsV1, RecurrenceProposalV1},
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
/// `cents` hundredths of a dollar.
fn usd(cents: i128) -> Amount {
    Amount::new(cents, 2, id(1)).unwrap()
}
fn ids<T: Id>(ns: &[u32]) -> Vec<T> {
    ns.iter().map(|n| id(*n)).collect()
}
fn fixture() -> RecurrenceInputsV1 {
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
    let inputs = fixture();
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
        (usd(-11025), usd(-12050), usd(-10000))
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
    assert_eq!(p.median, usd(250_000));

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
        (usd(-1002), usd(-1005), usd(-1000))
    );
}

/// Proposals come in party order for one account, kind and unit, and the
/// order of the input legs does not change them.
#[test]
fn cur_028_1_order() {
    let mut inputs = fixture();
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
    let mut inputs = fixture();
    inputs.units.clear();
    refuses(RecurrenceEngine::suggest(&inputs), "units");

    let mut inputs = fixture();
    let again = inputs.legs[0].clone();
    inputs.legs.push(again);
    refuses(RecurrenceEngine::suggest(&inputs), "legs");
}
