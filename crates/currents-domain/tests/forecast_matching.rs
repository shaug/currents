//! CUR-026: occurrence matches conserve each actual and pending leg across
//! the planned legs it satisfies, decide starting-balance inclusion, and
//! leave residuals per planned leg. All input is synthetic.
use currents_domain::{
    correction::{CorrectionEngine, CorrectionPreviewV1},
    expiry::PendingExpiryEngine,
    matches::{Consumption, MatchEngine, StartingBoundary},
    recognition::RecognitionEngine,
};
use currents_types::{
    errors::EngineError,
    evidence::{BalanceKindV1, EvidenceAllocationV1, ObservationKind},
    ids::{CommitmentId, Ordinal, RecordId},
    ledger::{CorrectionV1, PostingV1},
    planning::{
        CivilDateV1, OccurrenceKeyV1, OccurrenceMatchV1, OccurrenceV1, PlannedLegV1,
        PlanningAmountsV1, PlanningEmptyV1, PlanningRangeV1, SettlementRangeV1, SettlementRuleV1,
        StartingInclusionV1,
    },
    recognition::PendingExpiryV1,
    records::AuthoritativeRecordV1,
    results::DecisionPlan,
    state::DomainState,
    time::DateBasis,
};
#[path = "support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::*;
#[path = "support/admission.rs"]
#[allow(dead_code)]
mod admission;
use admission::{admitted, refusal::refuses};
#[path = "support/corrections.rs"]
#[allow(dead_code)]
mod corrections;
#[path = "support/transfers.rs"]
#[allow(dead_code)]
mod transfers;
use corrections::*;

const CHECKING: u32 = 10;

/// Occurrence `ordinal` of commitment `commitment`, due on `due`, with one
/// planned leg per `(id, account, amounts)`.
fn occurrence(
    commitment: u32,
    ordinal: u64,
    due: &str,
    legs: &[(u32, u32, PlanningAmountsV1)],
) -> OccurrenceV1 {
    let due = CivilDateV1(civil(due));
    OccurrenceV1 {
        key: OccurrenceKeyV1 {
            commitment_id: id::<CommitmentId>(commitment),
            series_generation: 1,
            ordinal: Ordinal(ordinal),
        },
        version: 1,
        legs: legs
            .iter()
            .map(|(n, on, amounts)| PlannedLegV1 {
                id: id(*n),
                account_id: account(*on),
                amounts: amounts.clone(),
                settlement: SettlementRuleV1::SameDay(PlanningEmptyV1 {}),
            })
            .collect(),
        due_date: due,
        settlement_range: SettlementRangeV1 {
            earliest: due,
            latest: due,
        },
    }
}
fn nominal(value: i128) -> PlanningAmountsV1 {
    PlanningAmountsV1::Nominal(dollars(value))
}
/// Match `n`: `value` of leg `leg` to the first planned leg of `o`.
fn allocation(n: u32, o: &OccurrenceV1, leg: u32, value: i128) -> OccurrenceMatchV1 {
    OccurrenceMatchV1 {
        id: id(n),
        occurrence: o.key.clone(),
        planned_leg: o.legs[0].id,
        economic_leg: id(leg),
        allocation_version: 1,
        amount: amount(value),
        inclusion: StartingInclusionV1::Unknown,
        pending: false,
    }
}
/// Each key as its own active key: no commitment revision since the match.
fn same(key: &OccurrenceKeyV1) -> Result<Option<OccurrenceKeyV1>, EngineError> {
    Ok(Some(key.clone()))
}
/// `MatchEngine::set` with no commitment revision since any match.
fn set(
    state: &DomainState,
    m: &OccurrenceMatchV1,
    o: &OccurrenceV1,
) -> Result<DecisionPlan, EngineError> {
    MatchEngine::set(state, m, o, &same)
}
/// The state after the match `m` of `o` commits.
fn matched(state: &DomainState, m: &OccurrenceMatchV1, o: &OccurrenceV1) -> DomainState {
    admitted(state, &set(state, m, o).unwrap())
}
/// A posted `value` USD on `on` dated `day` from evidence `n`; its leg is
/// `n + 11`.
fn post(state: &DomainState, n: u32, on: u32, value: i128, day: &str) -> DomainState {
    posting(state, n, on, value, day, None)
}
/// `post`, consuming pending adoption `prior_pending` when given.
fn posting(
    state: &DomainState,
    n: u32,
    on: u32,
    value: i128,
    day: &str,
    prior_pending: Option<u32>,
) -> DomainState {
    let mut state = state.clone();
    let source = dated(&mut state, n, value, day, ObservationKind::Movement);
    let mut request = posted(source, n + 10, EXPENSE);
    request.movement_mut().prior_pending = prior_pending.map(id);
    at(&mut request, day);
    request.legs[0].leg.account_id = account(on);
    request.terms_mut().postings[0].account_id = account(on);
    admitted(&state, &RecognitionEngine::adopt(&state, &request).unwrap())
}
/// A pending `value` USD hold on `on` dated `day` from evidence `n`; its
/// adoption is `n + 10` and its leg `n + 11`.
fn hold(state: &DomainState, n: u32, on: u32, value: i128, day: &str) -> DomainState {
    let mut state = state.clone();
    let source = dated(&mut state, n, value, day, ObservationKind::Movement);
    let mut request = pending(source, n + 10);
    request.legs[0].leg.account_id = account(on);
    request.legs[0].leg.effective = date(day);
    request.legs[0].leg.posting = date(day);
    recorded(
        &state,
        RecognitionEngine::adopt(&state, &request).unwrap().records,
    )
}
fn boundary(kind: BalanceKindV1, day: &str) -> StartingBoundary {
    StartingBoundary {
        kind,
        as_of: civil(day),
        basis: DateBasis::Posting,
    }
}
/// What remains of `o`'s planned leg `leg` at `start`.
fn remains(
    state: &DomainState,
    o: &OccurrenceV1,
    leg: usize,
    start: &StartingBoundary,
) -> Consumption {
    let map = MatchEngine::inclusion_map(state, start, &same).unwrap();
    MatchEngine::consume(o, o.legs[leg].id, &map, start.as_of).unwrap()
}
/// `(included, applied, pending, unknown, residual, variance)` in USD.
fn parts(c: &Consumption) -> [i128; 6] {
    [
        c.included, c.applied, c.pending, c.unknown, c.residual, c.variance,
    ]
    .map(|a| a.coefficient())
}

#[test]
fn cur_026_1() {
    // A 100 USD card charge: authorized at 80, then posted at 96.
    let (state, source) = card_source();
    let state = hold(&state, 8000, CARD, -80, "2026-11-02");
    let charge = occurrence(9000, 1, "2026-11-03", &[(9101, CARD, nominal(-100))]);
    let provisional = OccurrenceMatchV1 {
        pending: true,
        ..allocation(9201, &charge, 8011, -80)
    };
    let state = matched(&state, &provisional, &charge);
    // The pending 80 consumes 80 of the expectation; the two never add.
    let before = boundary(BalanceKindV1::Posted, "2026-11-01");
    assert_eq!(
        parts(&remains(&state, &charge, 0, &before)),
        [0, 0, -80, 0, -20, 0]
    );
    let state = bought(&state, source, Some(id(8010)));
    // Posting carries the match to the posted 96. A starting balance before
    // the charge applies 96 once; one that holds it applies nothing more.
    // Neither reaches 176.
    let excluding = boundary(BalanceKindV1::Posted, "2026-11-02");
    assert_eq!(
        parts(&remains(&state, &charge, 0, &excluding)),
        [0, -96, 0, 0, -4, 0]
    );
    let including = boundary(BalanceKindV1::Posted, "2026-11-03");
    assert_eq!(
        parts(&remains(&state, &charge, 0, &including)),
        [-96, 0, 0, 0, -4, 0]
    );
    // An available balance after the hold but before the posting may already
    // hold the hold, so the 96 is an alternative, not an addition. Before the
    // hold, it applies once.
    let held = boundary(BalanceKindV1::Available, "2026-11-02");
    assert_eq!(
        parts(&remains(&state, &charge, 0, &held)),
        [0, 0, 0, -96, -4, 0]
    );
    let unheld = boundary(BalanceKindV1::Available, "2026-11-01");
    assert_eq!(
        parts(&remains(&state, &charge, 0, &unheld)),
        [0, -96, 0, 0, -4, 0]
    );
    // A match on the posted leg is the carried allocation's next version.
    let posted = allocation(9202, &charge, CARD_PURCHASE + 11, -90);
    refuses(set(&state, &posted, &charge), "allocation_version");
    let revised = OccurrenceMatchV1 {
        allocation_version: 2,
        ..posted
    };
    let plan = set(&state, &revised, &charge).unwrap();
    assert_eq!(plan.invalidations, [id::<RecordId>(9201)]);
    let state = admitted(&state, &plan);
    assert_eq!(
        parts(&remains(&state, &charge, 0, &excluding)),
        [0, -90, 0, 0, -10, 0]
    );
    // The new version names the posted leg, whose hold the available
    // balance may still hold.
    assert_eq!(
        parts(&remains(&state, &charge, 0, &held)),
        [0, 0, 0, -90, -10, 0]
    );
    // The released pending leg can take no new match.
    let again = OccurrenceMatchV1 {
        pending: true,
        ..allocation(9203, &charge, 8011, -80)
    };
    refuses(set(&state, &again, &charge), "economic_leg");
}

#[test]
fn cur_026_2() {
    // A 1,000 USD transfer from checking to the card, as two planned legs.
    let state = post(&reinterpretable(), 8100, CHECKING, -1000, "2026-11-05");
    let sent = 8111;
    let transfer = occurrence(
        9000,
        1,
        "2026-11-05",
        &[
            (9101, CHECKING, nominal(-1000)),
            (9102, CARD, nominal(1000)),
        ],
    );
    // The sending leg cannot satisfy the receiving expectation.
    let receiving = OccurrenceMatchV1 {
        planned_leg: id(9102),
        ..allocation(9201, &transfer, sent, -1000)
    };
    refuses(set(&state, &receiving, &transfer), "economic_leg");
    let first = OccurrenceMatchV1 {
        amount: amount(-600),
        ..allocation(9201, &transfer, sent, -1000)
    };
    let state = matched(&state, &first, &transfer);
    // An unrelated commitment cannot take the same 1,000 again; it can take
    // the 400 the transfer leaves.
    let rent = occurrence(9001, 1, "2026-11-05", &[(9103, CHECKING, nominal(-1000))]);
    refuses(
        set(&state, &allocation(9202, &rent, sent, -1000), &rent),
        "amount",
    );
    // The allocation's next version takes the whole leg back.
    let whole = OccurrenceMatchV1 {
        allocation_version: 2,
        ..allocation(9203, &transfer, sent, -1000)
    };
    refuses(
        set(&state, &allocation(9203, &transfer, sent, -1000), &transfer),
        "allocation_version",
    );
    let plan = set(&state, &whole, &transfer).unwrap();
    assert_eq!(plan.invalidations, [id::<RecordId>(9201)]);
    let state = admitted(&state, &plan);
    refuses(
        set(&state, &allocation(9204, &rent, sent, -1), &rent),
        "amount",
    );
    let start = boundary(BalanceKindV1::Posted, "2026-11-01");
    assert_eq!(
        parts(&remains(&state, &transfer, 0, &start)),
        [0, -1000, 0, 0, 0, 0]
    );
    // The receiving expectation stays open until its own leg supports it.
    assert_eq!(
        parts(&remains(&state, &transfer, 1, &start)),
        [0, 0, 0, 0, 1000, 0]
    );
}

#[test]
fn cur_026_3() {
    let state = post(&reinterpretable(), 8100, CHECKING, -40, "2026-11-05");
    let state = post(&state, 8200, CHECKING, -120, "2026-11-06");
    let state = post(&state, 8300, CHECKING, -90, "2026-11-07");
    let state = hold(&state, 8400, CHECKING, -50, "2026-11-08");
    let bill = |ordinal, due, amounts| occurrence(9000, ordinal, due, &[(9101, CHECKING, amounts)]);
    let partial = bill(1, "2026-11-05", nominal(-100));
    let excess = bill(2, "2026-11-06", nominal(-100));
    let variable = bill(
        3,
        "2026-11-07",
        PlanningAmountsV1::Range(PlanningRangeV1 {
            low: dollars(-120),
            base: dollars(-100),
            high: dollars(-80),
        }),
    );
    let expiring = bill(4, "2026-11-08", nominal(-100));
    let state = matched(&state, &allocation(9201, &partial, 8111, -40), &partial);
    let state = matched(&state, &allocation(9202, &excess, 8211, -120), &excess);
    let state = matched(&state, &allocation(9203, &variable, 8311, -90), &variable);
    let held = OccurrenceMatchV1 {
        pending: true,
        ..allocation(9204, &expiring, 8411, -50)
    };
    refuses(
        set(
            &state,
            &OccurrenceMatchV1 {
                pending: false,
                ..held.clone()
            },
            &expiring,
        ),
        "pending",
    );
    let state = matched(&state, &held, &expiring);
    let start = boundary(BalanceKindV1::Posted, "2026-11-01");
    // A fixed 100 paid 40 leaves 60; paid 120 leaves nothing and a 20
    // variance.
    assert_eq!(
        parts(&remains(&state, &partial, 0, &start)),
        [0, -40, 0, 0, -60, 0]
    );
    assert_eq!(
        parts(&remains(&state, &excess, 0, &start)),
        [0, -120, 0, 0, 0, -20]
    );
    // A variable bill paid within its range stays partly open.
    assert_eq!(
        parts(&remains(&state, &variable, 0, &start)),
        [0, -90, 0, 0, -10, 0]
    );
    assert_eq!(
        parts(&remains(&state, &expiring, 0, &start)),
        [0, 0, -50, 0, -50, 0]
    );
    // Expiry releases the hold's match, and the bill is expected in full.
    let expiry = PendingExpiryV1 {
        id: id(8490),
        pending_adoption: id(8410),
        interpretation: currents_types::ledger::InterpretationV1 {
            evidence: vec![id(8400)],
            ..interpretation()
        },
        governing_policy: governing(),
    };
    let state = admitted(
        &state,
        &PendingExpiryEngine::expire(&state, &expiry).unwrap(),
    );
    assert_eq!(
        parts(&remains(&state, &expiring, 0, &start)),
        [0, 0, 0, 0, -100, 0]
    );
    // A hold of 80 split over two bills posts at 60. The carried matches
    // keep to the 60, in match order.
    let state = hold(&state, 8500, CHECKING, -80, "2026-11-09");
    let first = bill(5, "2026-11-09", nominal(-100));
    let second = bill(6, "2026-11-09", nominal(-100));
    let mut state = state;
    for (n, o) in [(9205, &first), (9206, &second)] {
        let half = OccurrenceMatchV1 {
            pending: true,
            ..allocation(n, o, 8511, -40)
        };
        state = matched(&state, &half, o);
    }
    let state = posting(&state, 8600, CHECKING, -60, "2026-11-09", Some(8510));
    assert_eq!(
        parts(&remains(&state, &first, 0, &start)),
        [0, -40, 0, 0, -60, 0]
    );
    assert_eq!(
        parts(&remains(&state, &second, 0, &start)),
        [0, -20, 0, 0, -80, 0]
    );
    // A new version of the first match on the posted leg leaves the second
    // its 20, and together they still keep to the 60.
    let revised = |value| OccurrenceMatchV1 {
        allocation_version: 2,
        ..allocation(9207, &first, 8611, value)
    };
    refuses(set(&state, &revised(-50), &first), "amount");
    let state = matched(&state, &revised(-40), &first);
    assert_eq!(
        parts(&remains(&state, &first, 0, &start)),
        [0, -40, 0, 0, -60, 0]
    );
    assert_eq!(
        parts(&remains(&state, &second, 0, &start)),
        [0, -20, 0, 0, -80, 0]
    );
}

#[test]
fn cur_026_4() {
    let state = hold(&reinterpretable(), 8100, CHECKING, -30, "2026-11-02");
    let fee = occurrence(9000, 1, "2026-11-02", &[(9101, CHECKING, nominal(-30))]);
    let held = OccurrenceMatchV1 {
        pending: true,
        ..allocation(9201, &fee, 8111, -30)
    };
    let included = OccurrenceMatchV1 {
        inclusion: StartingInclusionV1::IncludedInStartingBalance,
        ..held.clone()
    };
    refuses(set(&state, &included, &fee), "inclusion");
    let state = matched(&state, &held, &fee);
    // An available balance may already hold the hold: both alternatives
    // remain, and the hold still consumes the fee.
    let available = boundary(BalanceKindV1::Available, "2026-11-03");
    let map = MatchEngine::inclusion_map(&state, &available, &same).unwrap();
    assert_eq!(map[0].inclusion, StartingInclusionV1::Unknown);
    assert_eq!(
        parts(&remains(&state, &fee, 0, &available)),
        [0, 0, 0, -30, 0, 0]
    );
    // A posted balance never holds a pending leg.
    let posted = boundary(BalanceKindV1::Posted, "2026-11-03");
    assert_eq!(
        parts(&remains(&state, &fee, 0, &posted)),
        [0, 0, -30, 0, 0, 0]
    );
    let payoff = boundary(BalanceKindV1::Payoff, "2026-11-03");
    assert_eq!(
        parts(&remains(&state, &fee, 0, &payoff)),
        [0, 0, 0, -30, 0, 0]
    );
    // A late, unsatisfied bill stays one open expectation however many days
    // pass; nothing charges it again each day.
    let late = occurrence(9001, 1, "2026-10-20", &[(9102, CHECKING, nominal(-100))]);
    for day in ["2026-11-03", "2026-11-30"] {
        let c = remains(&state, &late, 0, &boundary(BalanceKindV1::Posted, day));
        assert!(c.overdue);
        assert_eq!(parts(&c), [0, 0, 0, 0, -100, 0]);
    }
    let due = remains(
        &state,
        &late,
        0,
        &boundary(BalanceKindV1::Posted, "2026-10-20"),
    );
    assert!(!due.overdue);
    // A leg that a hold no match named posts later. A match on the posted
    // leg is unknown at an available balance that may hold the hold, and
    // applied once at one before the hold or at a posted balance.
    let state = hold(&state, 8300, CHECKING, -40, "2026-11-04");
    let state = posting(&state, 8400, CHECKING, -40, "2026-11-05", Some(8310));
    let rent = occurrence(9002, 1, "2026-11-05", &[(9103, CHECKING, nominal(-40))]);
    let state = matched(&state, &allocation(9202, &rent, 8411, -40), &rent);
    for (kind, day, expected) in [
        (BalanceKindV1::Available, "2026-11-04", [0, 0, 0, -40, 0, 0]),
        (BalanceKindV1::Available, "2026-11-03", [0, -40, 0, 0, 0, 0]),
        (BalanceKindV1::Posted, "2026-11-04", [0, -40, 0, 0, 0, 0]),
    ] {
        assert_eq!(
            parts(&remains(&state, &rent, 0, &boundary(kind, day))),
            expected
        );
    }
}

#[test]
fn cur_026_correction_invalidates_match() {
    let state = card_purchase();
    let leg = CARD_PURCHASE + 11;
    let charge = occurrence(9000, 1, "2026-11-03", &[(9101, CARD, nominal(-96))]);
    let state = matched(&state, &allocation(9201, &charge, leg, -96), &charge);
    let start = boundary(BalanceKindV1::Posted, "2026-11-01");
    assert_eq!(
        parts(&remains(&state, &charge, 0, &start)),
        [0, -96, 0, 0, 0, 0]
    );
    // An identity-only correction keeps the match.
    let again = transfers::reemission(&state, CARD_PURCHASE + 13, 4200);
    let identity = CorrectionV1 {
        active_recognition: again.original,
        replacement: vec![again.replacement],
        remapping: vec![],
        reason: "Correct the posting identities only".into(),
    };
    let plan = CorrectionEngine::correct_durable(&state, id(4300), &identity).unwrap();
    assert!(!plan.invalidations.contains(&id(9201)));
    // Correcting the date retires the leg and invalidates its match in the
    // same commit, which reopens the expectation.
    let state = redated(&state, 8710, None);
    assert!(state.invalidated().contains_key(&id(9201)));
    assert_eq!(
        parts(&remains(&state, &charge, 0, &start)),
        [0, 0, 0, 0, -96, 0]
    );
    // So does correcting a purchase whose hold the match named, even when
    // the replacement adoption sorts before the purchase.
    let (state, source) = card_source();
    let state = hold(&state, 8000, CARD, -96, "2026-11-02");
    let held = OccurrenceMatchV1 {
        pending: true,
        ..allocation(9201, &charge, 8011, -96)
    };
    let state = matched(&state, &held, &charge);
    let state = bought(&state, source, Some(id(8010)));
    assert_eq!(
        parts(&remains(&state, &charge, 0, &start)),
        [0, -96, 0, 0, 0, 0]
    );
    let state = redated(&state, 7710, Some(8010));
    assert!(state.invalidated().contains_key(&id(9201)));
    assert_eq!(
        parts(&remains(&state, &charge, 0, &start)),
        [0, 0, 0, 0, -96, 0]
    );
}

/// The card purchase's state after a correction that moves it to 2026-11-02
/// with a fresh adoption `n`, which consumes `prior_pending` when given. The
/// plan invalidates match 9201.
fn redated(state: &DomainState, n: u32, prior_pending: Option<u32>) -> DomainState {
    let source = binding_of(state, CARD_PURCHASE);
    let mut adoption = posted(source, n, EXPENSE);
    adoption.legs[0].leg.account_id = account(CARD);
    adoption.terms_mut().postings[0].account_id = account(CARD);
    adoption.movement_mut().prior_pending = prior_pending.map(id);
    at(&mut adoption, "2026-11-02");
    let request = CorrectionV1 {
        active_recognition: recognition(CARD_PURCHASE + 13),
        replacement: vec![recognized(&adoption)],
        remapping: vec![],
        reason: "Correct the purchase's date".into(),
    };
    let Ok(CorrectionPreviewV1::Ready(plan)) =
        CorrectionEngine::replace_legs(state, id(8790), &request, &adoption)
    else {
        panic!("expected a ready plan")
    };
    assert!(plan.invalidations.contains(&id(9201)));
    admitted(state, &plan)
}

/// `m`'s next version, with amount zero.
fn release(n: u32, m: &OccurrenceMatchV1) -> OccurrenceMatchV1 {
    OccurrenceMatchV1 {
        id: id(n),
        allocation_version: m.allocation_version + 1,
        amount: amount(0),
        ..m.clone()
    }
}

#[test]
fn cur_026_zero_version_releases_match() {
    // A 60 USD Phone Co card charge, matched by mistake to the 80 USD
    // Internet bill.
    let state = post(&reinterpretable(), 8100, CARD, -60, "2026-03-15");
    let internet = occurrence(9000, 1, "2026-03-20", &[(9101, CARD, nominal(-80))]);
    let phone = occurrence(9001, 1, "2026-03-15", &[(9102, CARD, nominal(-60))]);
    let mistaken = allocation(9201, &internet, 8111, -60);
    let state = matched(&state, &mistaken, &internet);
    let start = boundary(BalanceKindV1::Posted, "2026-03-01");
    let open = |state: &DomainState, o: &OccurrenceV1| remains(state, o, 0, &start).residual;
    assert_eq!(open(&state, &internet), amount(-20));
    assert_eq!(open(&state, &phone), amount(-60));
    // The charge is fully allocated, so the phone bill can't take it.
    let to_phone = allocation(9203, &phone, 8111, -60);
    refuses(set(&state, &to_phone, &phone), "amount");

    // Version 2 with amount zero releases the match, and the inclusion map
    // lists neither version.
    let zero = release(9202, &mistaken);
    let plan = set(&state, &zero, &internet).unwrap();
    assert_eq!(plan.invalidations, [id::<RecordId>(9201)]);
    let state = admitted(&state, &plan);
    assert_eq!(open(&state, &internet), amount(-80));
    assert_eq!(open(&state, &phone), amount(-60));
    let map = MatchEngine::inclusion_map(&state, &start, &same).unwrap();
    assert!(map.is_empty());

    // A zero amount with no active prior is refused: a first match, and a
    // second release.
    refuses(set(&state, &release(9204, &to_phone), &phone), "amount");
    let first = OccurrenceMatchV1 {
        allocation_version: 1,
        ..release(9204, &to_phone)
    };
    refuses(set(&state, &first, &phone), "amount");
    refuses(set(&state, &release(9204, &zero), &internet), "amount");

    // Matching the charge to the Internet bill again gives version 3 and
    // invalidates the zero version.
    let again = OccurrenceMatchV1 {
        allocation_version: 3,
        ..allocation(9205, &internet, 8111, -60)
    };
    let plan = set(&state, &again, &internet).unwrap();
    assert_eq!(plan.invalidations, [id::<RecordId>(9202)]);
    let first_again = allocation(9205, &internet, 8111, -60);
    refuses(set(&state, &first_again, &internet), "allocation_version");

    // Instead the charge matches the phone bill as version 1.
    let plan = set(&state, &to_phone, &phone).unwrap();
    assert!(plan.invalidations.is_empty());
    let state = admitted(&state, &plan);
    assert_eq!(open(&state, &phone), amount(0));
    assert_eq!(open(&state, &internet), amount(-80));

    // An 80 USD hold matched to a 100 USD bill posts as 96, and the match
    // moves to the posted leg. A zero version 2 on the posted leg releases
    // the moved match, and the bill is open in full.
    let (state, source) = card_source();
    let state = hold(&state, 8000, CARD, -80, "2026-11-02");
    let charge = occurrence(9000, 1, "2026-11-03", &[(9101, CARD, nominal(-100))]);
    let provisional = OccurrenceMatchV1 {
        pending: true,
        ..allocation(9201, &charge, 8011, -80)
    };
    let state = matched(&state, &provisional, &charge);
    let state = bought(&state, source, Some(id(8010)));
    let posted_start = boundary(BalanceKindV1::Posted, "2026-11-01");
    assert_eq!(
        parts(&remains(&state, &charge, 0, &posted_start)),
        [0, -96, 0, 0, -4, 0]
    );
    let moved = OccurrenceMatchV1 {
        economic_leg: id(CARD_PURCHASE + 11),
        pending: false,
        ..release(9202, &provisional)
    };
    let plan = set(&state, &moved, &charge).unwrap();
    assert_eq!(plan.invalidations, [id::<RecordId>(9201)]);
    let state = admitted(&state, &plan);
    assert_eq!(
        parts(&remains(&state, &charge, 0, &posted_start)),
        [0, 0, 0, 0, -100, 0]
    );
}

#[test]
fn cur_026_remapped_and_skipped_occurrences() {
    let state = post(&reinterpretable(), 8100, CHECKING, -100, "2026-11-05");
    let state = post(&state, 8200, CHECKING, -50, "2026-11-06");
    let old = occurrence(9000, 1, "2026-11-05", &[(9101, CHECKING, nominal(-100))]);
    let skipped = occurrence(9000, 2, "2026-11-06", &[(9101, CHECKING, nominal(-50))]);
    let state = matched(&state, &allocation(9201, &old, 8111, -100), &old);
    let state = matched(&state, &allocation(9202, &skipped, 8211, -50), &skipped);
    // A commitment revision remaps ordinal 1 to the next generation's
    // ordinal 0 and skips ordinal 2.
    let mut new = old.clone();
    new.key.series_generation = 2;
    new.key.ordinal = Ordinal(0);
    let remapped = new.key.clone();
    let revised = |k: &OccurrenceKeyV1| -> Result<Option<OccurrenceKeyV1>, EngineError> {
        Ok(match k.ordinal.0 {
            1 => Some(remapped.clone()),
            2 => None,
            _ => Some(k.clone()),
        })
    };
    // The remapped match counts against the active key; the skipped one is
    // not active.
    let start = boundary(BalanceKindV1::Posted, "2026-11-01");
    let map = MatchEngine::inclusion_map(&state, &start, &revised).unwrap();
    let keys: Vec<_> = map.iter().map(|m| (m.id, m.occurrence.clone())).collect();
    assert_eq!(keys, [(id(9201), new.key.clone())]);
    let c = MatchEngine::consume(&new, new.legs[0].id, &map, start.as_of).unwrap();
    assert_eq!(parts(&c), [0, -100, 0, 0, 0, 0]);
    // The next version names the active key and replaces the remapped match.
    let next = OccurrenceMatchV1 {
        allocation_version: 2,
        ..allocation(9203, &new, 8111, -60)
    };
    let plan = MatchEngine::set(&state, &next, &new, &revised).unwrap();
    assert_eq!(plan.invalidations, [id::<RecordId>(9201)]);
    let stale = OccurrenceMatchV1 {
        allocation_version: 2,
        ..allocation(9203, &old, 8111, -60)
    };
    refuses(
        MatchEngine::set(&state, &stale, &new, &revised),
        "occurrence",
    );
    // The skip releases the 50 for another bill; before it, the leg is taken.
    let other = occurrence(9001, 1, "2026-11-06", &[(9102, CHECKING, nominal(-50))]);
    let elsewhere = allocation(9204, &other, 8211, -50);
    refuses(set(&state, &elsewhere, &other), "amount");
    let plan = MatchEngine::set(&state, &elsewhere, &other, &revised).unwrap();
    let state = admitted(&state, &plan);
    // Restoring ordinal 2 brings its match back. The leg still allocates no
    // more than its 50: the earlier match by ID takes it, and the other
    // bill's match is not active.
    let map = MatchEngine::inclusion_map(&state, &start, &same).unwrap();
    let on_leg: Vec<_> = (map.iter())
        .filter(|m| m.economic_leg == id(8211))
        .map(|m| (m.id, m.amount))
        .collect();
    assert_eq!(on_leg, [(id(9202), amount(-50))]);
}

#[test]
fn cur_026_hold_posted_as_two_legs() {
    // A 100 USD card charge, held at 80 and posted as a 90 purchase and a 6
    // fee on the card.
    let (state, _) = card_source();
    let state = hold(&state, 8000, CARD, -80, "2026-11-02");
    let charge = occurrence(9000, 1, "2026-11-03", &[(9101, CARD, nominal(-100))]);
    let held = OccurrenceMatchV1 {
        pending: true,
        ..allocation(9201, &charge, 8011, -80)
    };
    let state = matched(&state, &held, &charge);
    let mut state = state;
    let purchase = dated(
        &mut state,
        8600,
        -90,
        "2026-11-03",
        ObservationKind::Movement,
    );
    let fee = dated(
        &mut state,
        8650,
        -6,
        "2026-11-03",
        ObservationKind::Movement,
    );
    let mut request = posted(purchase, 8610, EXPENSE);
    at(&mut request, "2026-11-03");
    request.legs[0].leg.account_id = account(CARD);
    request.terms_mut().postings[0].account_id = account(CARD);
    request.movement_mut().prior_pending = Some(id(8010));
    let mut second = request.legs[0].clone();
    second.leg.id = id(8621);
    second.leg.movement = fee.amount;
    second.leg.allocations = vec![EvidenceAllocationV1 {
        observation: fee.observation,
        facet: fee.facet,
        amount: fee.amount,
    }];
    second.sources = vec![fee.clone()];
    request.event.legs.push(second.leg.id);
    request.legs.push(second);
    let terms = request.terms_mut();
    let template = terms.postings[0].clone();
    terms.postings.push(PostingV1 {
        id: id(8622),
        amount: fee.amount,
        ..template.clone()
    });
    terms.postings.push(PostingV1 {
        id: id(8623),
        account_id: account(EXPENSE),
        amount: amount(6),
        ..template
    });
    let state = admitted(&state, &RecognitionEngine::adopt(&state, &request).unwrap());
    // Either leg could carry the match, so it stays on the hold, unresolved:
    // the 80 still consumes the bill, as an alternative.
    let start = boundary(BalanceKindV1::Posted, "2026-11-02");
    assert_eq!(
        parts(&remains(&state, &charge, 0, &start)),
        [0, 0, 0, -80, -20, 0]
    );
    // Until then the 80 counts against both legs, so another bill cannot
    // take the 90 purchase or the 6 fee in full.
    let other = occurrence(9001, 1, "2026-11-03", &[(9102, CARD, nominal(-96))]);
    for (n, leg, value) in [(9203, 8611, -90), (9204, 8621, -6)] {
        refuses(
            set(&state, &allocation(n, &other, leg, value), &other),
            "amount",
        );
    }
    // A match on the purchase leg resolves it as the next version.
    let resolved = OccurrenceMatchV1 {
        allocation_version: 2,
        ..allocation(9202, &charge, 8611, -90)
    };
    let plan = set(&state, &resolved, &charge).unwrap();
    assert_eq!(plan.invalidations, [id::<RecordId>(9201)]);
    let state = admitted(&state, &plan);
    assert_eq!(
        parts(&remains(&state, &charge, 0, &start)),
        [0, -90, 0, 0, -10, 0]
    );
    let available = boundary(BalanceKindV1::Available, "2026-11-02");
    assert_eq!(
        parts(&remains(&state, &charge, 0, &available)),
        [0, 0, 0, -90, -10, 0]
    );
}

/// A seeded xorshift generator, so the invariant test is the same on every
/// run.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
    fn value(&mut self) -> i128 {
        -i128::from(10 + self.below(91))
    }
    fn day(&mut self) -> String {
        format!("2026-11-0{}", 1 + self.below(9))
    }
}

/// A pending adoption of one leg per value on checking, from evidence `n`.
/// Its adoption is `n + 10`, its first leg `n + 11` and leg `i` after it
/// `n + 60 + i`.
fn hold_legs(state: &DomainState, n: u32, values: &[i128], day: &str) -> DomainState {
    let mut state = state.clone();
    let first = dated(&mut state, n, values[0], day, ObservationKind::Movement);
    let mut request = pending(first, n + 10);
    request.legs[0].leg.account_id = account(CHECKING);
    request.legs[0].leg.effective = date(day);
    request.legs[0].leg.posting = date(day);
    for (i, value) in (1u32..).zip(&values[1..]) {
        let source = dated(
            &mut state,
            n + 40 + 2 * i,
            *value,
            day,
            ObservationKind::Movement,
        );
        let mut extra = request.legs[0].clone();
        extra.leg.id = id(n + 60 + i);
        extra.leg.movement = source.amount;
        extra.leg.allocations = vec![EvidenceAllocationV1 {
            observation: source.observation,
            facet: source.facet,
            amount: source.amount,
        }];
        extra.sources = vec![source.clone()];
        request.event.legs.push(extra.leg.id);
        request.legs.push(extra);
    }
    recorded(
        &state,
        RecognitionEngine::adopt(&state, &request).unwrap().records,
    )
}

/// A posted adoption of one leg per value on checking, from evidence `n`,
/// consuming `prior_pending` when given. Its recognition is `n + 13`, its
/// first leg `n + 11` and leg `i` after it `n + 60 + i`.
fn post_legs(
    state: &DomainState,
    n: u32,
    values: &[i128],
    day: &str,
    prior_pending: Option<u32>,
) -> DomainState {
    let mut state = state.clone();
    let first = dated(&mut state, n, values[0], day, ObservationKind::Movement);
    let mut request = posted(first, n + 10, EXPENSE);
    at(&mut request, day);
    request.legs[0].leg.account_id = account(CHECKING);
    request.terms_mut().postings[0].account_id = account(CHECKING);
    request.movement_mut().prior_pending = prior_pending.map(id);
    for (i, value) in (1u32..).zip(&values[1..]) {
        let source = dated(
            &mut state,
            n + 40 + 2 * i,
            *value,
            day,
            ObservationKind::Movement,
        );
        let mut extra = request.legs[0].clone();
        extra.leg.id = id(n + 60 + i);
        extra.leg.movement = source.amount;
        extra.leg.allocations = vec![EvidenceAllocationV1 {
            observation: source.observation,
            facet: source.facet,
            amount: source.amount,
        }];
        extra.sources = vec![source.clone()];
        request.event.legs.push(extra.leg.id);
        request.legs.push(extra);
        let terms = request.terms_mut();
        let template = terms.postings[0].clone();
        terms.postings.push(PostingV1 {
            id: id(n + 70 + 2 * i),
            amount: source.amount,
            ..template.clone()
        });
        terms.postings.push(PostingV1 {
            id: id(n + 71 + 2 * i),
            account_id: account(EXPENSE),
            amount: source.amount.checked_neg().unwrap(),
            ..template
        });
    }
    admitted(&state, &RecognitionEngine::adopt(&state, &request).unwrap())
}

/// A hold in the invariant test: its evidence, adoption and legs, and the
/// legs of the posting that consumed it.
struct Hold {
    evidence: u32,
    adoption: u32,
    legs: Vec<u32>,
    open: bool,
    posted_as: Vec<u32>,
}
/// A posted leg in the invariant test that a correction can replace: its
/// leg, recognition and evidence, and the hold its posting consumed.
struct Single {
    leg: u32,
    recognition: u32,
    evidence: u32,
    prior: Option<u32>,
}
/// The commitment's three occurrences: whether each is active, and its
/// generation after remaps.
#[derive(Clone, Copy)]
struct Calendar {
    alive: [bool; 3],
    generation: [u32; 3],
}
impl Calendar {
    fn key(&self, k: &OccurrenceKeyV1) -> Result<Option<OccurrenceKeyV1>, EngineError> {
        let i = usize::try_from(k.ordinal.0).unwrap();
        Ok(self.alive[i].then(|| OccurrenceKeyV1 {
            series_generation: self.generation[i],
            ..k.clone()
        }))
    }
    fn occurrence(&self, i: usize) -> OccurrenceV1 {
        let mut o = occurrence(
            9000,
            i as u64,
            "2026-11-05",
            &[(9101, CHECKING, nominal(-60))],
        );
        o.key.series_generation = self.generation[i];
        o
    }
}

/// Fails unless no leg's active matches allocate more than it moves, and
/// a hold's unresolved matches no more than its posted legs have left.
fn conserved(state: &DomainState, calendar: &Calendar, holds: &[Hold]) {
    let key = |k: &OccurrenceKeyV1| calendar.key(k);
    let start = boundary(BalanceKindV1::Posted, "2026-12-31");
    let map = MatchEngine::inclusion_map(state, &start, &key).unwrap();
    let mut on: std::collections::BTreeMap<u32, i128> = Default::default();
    // `id(n)` writes `n` as the UUID's last twelve decimal digits.
    let leg_of = |m: &OccurrenceMatchV1| {
        m.economic_leg.uuid().to_string()[24..]
            .parse::<u32>()
            .unwrap()
    };
    let movement = |leg: u32| {
        let leg: &currents_types::ledger::FinancialLegV1 = state
            .records()
            .find(id::<currents_types::ids::LegId>(leg))
            .unwrap();
        leg.movement.coefficient()
    };
    let unresolved =
        |leg: u32| (holds.iter()).find(|h| h.legs.contains(&leg) && h.posted_as.len() > 1);
    for m in &map {
        let leg = leg_of(m);
        if unresolved(leg).is_none() {
            *on.entry(leg).or_default() += m.amount.coefficient();
        }
    }
    for (leg, total) in &on {
        assert!(*total >= movement(*leg), "leg {leg} allocates {total}");
    }
    // A hold's unresolved matches, on any of its legs, together take no
    // more than its posted legs have left.
    for hold in holds.iter().filter(|h| h.posted_as.len() > 1) {
        let taken: i128 = (map.iter())
            .filter(|m| hold.legs.contains(&leg_of(m)))
            .map(|m| m.amount.coefficient())
            .sum();
        let room: i128 = (hold.posted_as.iter())
            .map(|leg| movement(*leg) - on.get(leg).copied().unwrap_or(0))
            .sum();
        assert!(
            taken >= room,
            "hold {} allocates {taken} of {room}",
            hold.adoption
        );
    }
}

// Seeded sequences of holds, single and split postings, expiries, date
// corrections, commitment skips, ends, restores and remaps, matches and
// releases. After every step no leg's active matches allocate more than it
// moves, the inclusion map lists no released match, and an accepted match
// takes its whole amount without another giving way.
#[test]
fn cur_026_matches_never_overallocate() {
    for seed in 1..=16u64 {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed);
        let mut state = reinterpretable();
        let mut calendar = Calendar {
            alive: [true; 3],
            generation: [1; 3],
        };
        let mut holds: Vec<Hold> = vec![];
        let mut singles: Vec<Single> = vec![];
        let mut legs: Vec<u32> = vec![];
        let mut next = 20_000u32;
        let mut block = || {
            next += 100;
            next
        };
        let mut released: Vec<RecordId> = vec![];
        for step in 0..60u32 {
            match rng.below(17) {
                0 => {
                    let n = block();
                    state = post_legs(&state, n, &[rng.value()], &rng.day(), None);
                    singles.push(Single {
                        leg: n + 11,
                        recognition: n + 13,
                        evidence: n,
                        prior: None,
                    });
                    legs.push(n + 11);
                }
                1 => {
                    // One hold in three has two legs on checking.
                    let n = block();
                    let count = if rng.below(3) == 0 { 2 } else { 1 };
                    let values: Vec<i128> = (0..count).map(|_| rng.value()).collect();
                    state = hold_legs(&state, n, &values, &rng.day());
                    let held: Vec<u32> = (0..count)
                        .map(|i| if i == 0 { n + 11 } else { n + 60 + i })
                        .collect();
                    legs.extend(&held);
                    holds.push(Hold {
                        evidence: n,
                        adoption: n + 10,
                        legs: held,
                        open: true,
                        posted_as: vec![],
                    });
                }
                2 => {
                    let open: Vec<usize> = (0..holds.len()).filter(|i| holds[*i].open).collect();
                    if open.is_empty() {
                        continue;
                    }
                    let h = open[usize::try_from(rng.below(open.len() as u64)).unwrap()];
                    let n = block();
                    let count = 1 + rng.below(2);
                    let values: Vec<i128> = (0..count).map(|_| rng.value()).collect();
                    state = post_legs(&state, n, &values, &rng.day(), Some(holds[h].adoption));
                    let posted: Vec<u32> = (0..count as u32)
                        .map(|i| if i == 0 { n + 11 } else { n + 60 + i })
                        .collect();
                    if count == 1 {
                        singles.push(Single {
                            leg: n + 11,
                            recognition: n + 13,
                            evidence: n,
                            prior: Some(holds[h].adoption),
                        });
                    }
                    legs.extend(&posted);
                    holds[h].open = false;
                    holds[h].posted_as = posted;
                }
                3 => {
                    let open: Vec<usize> = (0..holds.len()).filter(|i| holds[*i].open).collect();
                    if open.is_empty() {
                        continue;
                    }
                    let h = open[usize::try_from(rng.below(open.len() as u64)).unwrap()];
                    let expiry = PendingExpiryV1 {
                        id: id(block()),
                        pending_adoption: id(holds[h].adoption),
                        interpretation: currents_types::ledger::InterpretationV1 {
                            evidence: vec![id(holds[h].evidence)],
                            ..interpretation()
                        },
                        governing_policy: governing(),
                    };
                    state = admitted(
                        &state,
                        &PendingExpiryEngine::expire(&state, &expiry).unwrap(),
                    );
                    holds[h].open = false;
                }
                4 => {
                    if singles.is_empty() {
                        continue;
                    }
                    let i = usize::try_from(rng.below(singles.len() as u64)).unwrap();
                    let n = block();
                    let single = &singles[i];
                    let mut adoption = posted(binding_of(&state, single.evidence), n, EXPENSE);
                    adoption.legs[0].leg.account_id = account(CHECKING);
                    adoption.terms_mut().postings[0].account_id = account(CHECKING);
                    adoption.movement_mut().prior_pending = single.prior.map(id);
                    at(&mut adoption, &rng.day());
                    let request = CorrectionV1 {
                        active_recognition: recognition(single.recognition),
                        replacement: vec![recognized(&adoption)],
                        remapping: vec![],
                        reason: "Correct the date".into(),
                    };
                    if let Ok(CorrectionPreviewV1::Ready(plan)) =
                        CorrectionEngine::replace_legs(&state, id(n + 90), &request, &adoption)
                    {
                        state = admitted(&state, &plan);
                        let old = singles[i].leg;
                        for hold in &mut holds {
                            for leg in &mut hold.posted_as {
                                if *leg == old {
                                    *leg = n + 1;
                                }
                            }
                        }
                        singles[i].leg = n + 1;
                        singles[i].recognition = n + 3;
                        legs.push(n + 1);
                    }
                }
                5 | 8 => {
                    // A skip, or an end before the occurrence and every
                    // later one.
                    let i = usize::try_from(rng.below(3)).unwrap();
                    let to = if rng.below(2) == 0 { i + 1 } else { 3 };
                    calendar.alive[i..to].iter_mut().for_each(|a| *a = false);
                }
                6 | 9 => {
                    // A skip cleared, or the end moved later.
                    let i = usize::try_from(rng.below(3)).unwrap();
                    let to = if rng.below(2) == 0 { i + 1 } else { 3 };
                    calendar.alive[i..to].iter_mut().for_each(|a| *a = true);
                }
                7 => {
                    let i = usize::try_from(rng.below(3)).unwrap();
                    calendar.generation[i] = 2;
                }
                16 => {
                    // A zero version of a random active match. A match left
                    // unresolved on its hold has no live leg to version it.
                    let key = |k: &OccurrenceKeyV1| calendar.key(k);
                    let start = boundary(BalanceKindV1::Posted, "2026-12-31");
                    let map = MatchEngine::inclusion_map(&state, &start, &key).unwrap();
                    let unresolved = |m: &&OccurrenceMatchV1| {
                        (holds.iter()).any(|h| {
                            h.posted_as.len() > 1
                                && h.legs.iter().any(|leg| m.economic_leg == id(*leg))
                        })
                    };
                    let live: Vec<_> = map.iter().filter(|m| !unresolved(m)).collect();
                    if live.is_empty() {
                        continue;
                    }
                    let m = live[usize::try_from(rng.below(live.len() as u64)).unwrap()];
                    let i = usize::try_from(m.occurrence.ordinal.0).unwrap();
                    let zero = OccurrenceMatchV1 {
                        inclusion: StartingInclusionV1::Unknown,
                        ..release(800_000 + seed as u32 * 1000 + step, m)
                    };
                    let plan = MatchEngine::set(&state, &zero, &calendar.occurrence(i), &key)
                        .unwrap_or_else(|e| panic!("seed {seed} step {step}: {e:?}"));
                    released.extend(plan.invalidations.iter().copied());
                    released.push(zero.id.into());
                    state = admitted(&state, &plan);
                }
                _ => {
                    if legs.is_empty() {
                        continue;
                    }
                    let leg = legs[usize::try_from(rng.below(legs.len() as u64)).unwrap()];
                    let i = usize::try_from(rng.below(3)).unwrap();
                    if !calendar.alive[i] {
                        continue;
                    }
                    let o = calendar.occurrence(i);
                    let hold = holds.iter().find(|h| h.legs.contains(&leg) && h.open);
                    let pending = hold.is_some();
                    let split = hold.is_some_and(|h| h.legs.len() > 1);
                    let key = |k: &OccurrenceKeyV1| calendar.key(k);
                    for version in 1..=4 {
                        let m = OccurrenceMatchV1 {
                            allocation_version: version,
                            pending,
                            ..allocation(
                                900_000 + seed as u32 * 1000 + step * 10 + version,
                                &o,
                                leg,
                                -i128::from(1 + rng.below(60)),
                            )
                        };
                        let result = MatchEngine::set(&state, &m, &o, &key);
                        // A hold of two legs on checking takes no match.
                        if split {
                            refuses(result, "economic_leg");
                            break;
                        }
                        match result {
                            Ok(plan) => {
                                let before = MatchEngine::inclusion_map(
                                    &state,
                                    &boundary(BalanceKindV1::Posted, "2026-12-31"),
                                    &key,
                                )
                                .unwrap();
                                state = admitted(&state, &plan);
                                let after = MatchEngine::inclusion_map(
                                    &state,
                                    &boundary(BalanceKindV1::Posted, "2026-12-31"),
                                    &key,
                                )
                                .unwrap();
                                // An accepted match takes its whole amount,
                                // and no other match on its leg gives way.
                                let total = |map: &[OccurrenceMatchV1]| -> i128 {
                                    (map.iter())
                                        .filter(|a| {
                                            a.economic_leg == m.economic_leg
                                                && !plan.invalidations.contains(&a.id.into())
                                        })
                                        .map(|a| a.amount.coefficient())
                                        .sum()
                                };
                                assert_eq!(
                                    total(&after),
                                    total(&before) + m.amount.coefficient(),
                                    "seed {seed} step {step}"
                                );
                                break;
                            }
                            Err(e)
                                if e.field.as_ref().map(|f| f.as_str())
                                    == Some("allocation_version") => {}
                            Err(_) => break,
                        }
                    }
                }
            }
            conserved(&state, &calendar, &holds);
            let key = |k: &OccurrenceKeyV1| calendar.key(k);
            let start = boundary(BalanceKindV1::Posted, "2026-12-31");
            let map = MatchEngine::inclusion_map(&state, &start, &key).unwrap();
            assert!(
                map.iter().all(|m| !released.contains(&m.id.into())),
                "seed {seed} step {step}"
            );
        }
    }
}

// A match reads only the matches on its own leg, the hold it replaced and
// that hold's posted legs. The key resolver runs once for each stored match
// the call reads, because each unrelated match names its own occurrence.
#[test]
fn cur_026_match_cost_is_flat() {
    let (state, source) = card_source();
    let state = hold(&state, 8000, CARD, -80, "2026-11-02");
    let charge = occurrence(9000, 1, "2026-11-03", &[(9101, CARD, nominal(-100))]);
    let provisional = OccurrenceMatchV1 {
        pending: true,
        ..allocation(9201, &charge, 8011, -80)
    };
    let state = bought(
        &matched(&state, &provisional, &charge),
        source,
        Some(id(8010)),
    );
    let unrelated = [8100, 8200, 8300, 8400];
    let state = unrelated.iter().fold(state, |state, n| {
        post(&state, *n, CHECKING, -100_000, "2026-11-04")
    });
    let revised = OccurrenceMatchV1 {
        allocation_version: 2,
        ..allocation(9202, &charge, CARD_PURCHASE + 11, -90)
    };
    let reads = |stored: u32| {
        let budget = occurrence(9300, 1, "2026-11-04", &[(9301, CHECKING, nominal(-1))]);
        let records = (0..stored)
            .map(|i| {
                let mut m = allocation(30_000 + i, &budget, unrelated[i as usize % 4] + 11, -1);
                m.occurrence.ordinal = Ordinal(u64::from(i) + 1);
                AuthoritativeRecordV1::OccurrenceMatch(m)
            })
            .collect();
        let state = recorded(&state, records);
        let calls = std::cell::Cell::new(0);
        let counted = |key: &OccurrenceKeyV1| {
            calls.set(calls.get() + 1);
            same(key)
        };
        let plan = MatchEngine::set(&state, &revised, &charge, &counted).unwrap();
        assert_eq!(plan.invalidations, [id::<RecordId>(9201)]);
        calls.get()
    };
    assert_eq!(reads(100), 1);
    assert_eq!(reads(1_600), 1);
}
