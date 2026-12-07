//! CUR025 portable behavior through public APIs, with only synthetic records.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_planning::{
    calendar::{CalendarEngine, ConversionPolicy, MAX_TIMEZONE_BYTES},
    commitments::{CommitmentEngine, resolve_occurrence},
};
use currents_types::{
    errors::{EngineError, ErrorClass},
    ids::{Digest, Id, Ordinal, RecordId},
    ledger::{AccountComponentV1, AuthorityKind, DecisionKind},
    measure::Money,
    planning::{
        AnnualRecurrenceV1, CivilDateV1, CommitmentSupersessionV1, CommitmentV1,
        MonthlyRecurrenceV1, OccurrenceKeyV1, OccurrenceRemapV1, OccurrenceV1, PlannedLegV1,
        PlanningAmountsV1, PlanningEmptyV1, PlanningExceptionActionV1, PlanningExceptionV1,
        PlanningRangeV1, PlanningReplacementV1, RecurrenceDayV1, RecurrenceIntervalV1,
        RecurrenceV1, SettlementRuleV1,
    },
    records::AuthoritativeRecordV1,
    results::AccountingIntent,
    state::DomainState,
    time::{Date, SourceValue},
};
use refusal::refuses;
fn date(s: &str) -> Date {
    serde_json::from_value::<CivilDateV1>(serde_json::json!(s))
        .unwrap()
        .0
}
fn id<T: Id>(n: u32) -> T {
    T::new(format!("00000000-0000-0000-0000-{n:012}").parse().unwrap()).unwrap()
}
fn fixtures() -> Vec<AuthoritativeRecordV1> {
    serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json")).unwrap()
}
/// `coefficient` hundredths of unit 1.
fn nominal(coefficient: i128) -> PlanningAmountsV1 {
    PlanningAmountsV1::Nominal(Money::new(coefficient, 2, id(1)).unwrap())
}
fn monthly(day: RecurrenceDayV1) -> RecurrenceV1 {
    RecurrenceV1::Monthly(MonthlyRecurrenceV1 {
        interval: 1,
        day: Some(day),
    })
}
fn daily(interval: u32) -> RecurrenceV1 {
    RecurrenceV1::Daily(RecurrenceIntervalV1 { interval })
}
fn weekly(interval: u32) -> RecurrenceV1 {
    RecurrenceV1::Weekly(RecurrenceIntervalV1 { interval })
}
fn skip(ordinal: u64, reason: &str) -> PlanningExceptionV1 {
    PlanningExceptionV1 {
        ordinal: Ordinal(ordinal),
        action: PlanningExceptionActionV1::Skip(PlanningEmptyV1 {}),
        reason: reason.into(),
    }
}
/// A `Replace` that moves occurrence `ordinal` to `due`, if any, and swaps
/// in `legs`, if any.
fn replace(
    ordinal: u64,
    due: Option<&str>,
    legs: Vec<PlannedLegV1>,
    reason: &str,
) -> PlanningExceptionV1 {
    PlanningExceptionV1 {
        ordinal: Ordinal(ordinal),
        action: PlanningExceptionActionV1::Replace(PlanningReplacementV1 {
            due_date: due.map(|d| CivilDateV1(date(d))),
            legs,
        }),
        reason: reason.into(),
    }
}
fn calendar() -> CalendarEngine {
    let (zone, bytes) = jiff_tzdb::get("America/New_York").unwrap();
    CalendarEngine::new(zone, jiff_tzdb::VERSION, bytes).unwrap()
}
fn commitment() -> CommitmentV1 {
    let mut c = fixtures()
        .into_iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::Commitment(c) => Some(c),
            _ => None,
        })
        .unwrap();
    c.id = id(25);
    c.revision.identity = c.id;
    *c.calendar_data = calendar().calendar_data();
    c.provenance.kind = DecisionKind::Planning;
    c.amounts = nominal(10001);
    c.legs = vec![PlannedLegV1 {
        id: id(26),
        account_id: id(1),
        amounts: c.amounts.clone(),
        settlement: c.settlement.clone(),
    }];
    c.start = CivilDateV1(date("2024-01-31"));
    c.due_date = c.start;
    c.recurrence = monthly(RecurrenceDayV1::Day(31));
    c
}
fn state(c: &CommitmentV1) -> DomainState {
    let mut s = DomainState::default();
    for r in fixtures() {
        match r {
            AuthoritativeRecordV1::Dataset(mut d) => {
                d.id = id(10);
                d.household_timezone = SourceValue::Known(c.calendar_data.timezone.clone());
                s.records_mut().insert(AuthoritativeRecordV1::Dataset(d));
            }
            AuthoritativeRecordV1::AccountComponent(mut a) => {
                a.id = id(11);
                s.records_mut()
                    .insert(AuthoritativeRecordV1::AccountComponent(a));
            }
            _ => {}
        }
    }
    s
}
fn save(s: &mut DomainState, c: &CommitmentV1) {
    let plan = CommitmentEngine::new(calendar()).set(s, c).unwrap();
    assert!(matches!(plan.accounting, AccountingIntent::NoEffect(_)));
    s.records_mut().insert(plan.records[0].clone());
}
/// The revision after `prior`: the same commitment one version later, under
/// an ID of its own.
fn revise(prior: &CommitmentV1) -> CommitmentV1 {
    let mut c = prior.clone();
    c.revision.version += 1;
    c.revision.prior = Some(prior.id);
    let n = c.revision.identity.uuid().as_u128() + (u128::from(c.revision.version) << 64);
    c.id = Id::new(format!("{n:032x}").parse().unwrap()).unwrap();
    c
}
fn key(c: &CommitmentV1, n: u64) -> OccurrenceKeyV1 {
    OccurrenceKeyV1 {
        commitment_id: c.revision.identity,
        series_generation: c.series_generation,
        ordinal: Ordinal(n),
    }
}
fn pattern(prior: &CommitmentV1, from: u64, day: u8, not_before: &str) -> CommitmentV1 {
    let mut c = revise(prior);
    c.series_generation += 1;
    c.recurrence = monthly(RecurrenceDayV1::Day(day));
    c.supersession = Some(CommitmentSupersessionV1 {
        prior_version: prior.revision.version,
        prior_generation: prior.series_generation,
        from_ordinal: Ordinal(from),
        not_before: CivilDateV1(date(not_before)),
        remaps: vec![],
    });
    c
}
#[test]
fn cur_025_1() {
    amount_and_recurrence_rules();
    let edges: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/planning/calendar/edges.json"
    ))
    .unwrap();
    for edge in edges.as_array().unwrap() {
        let mut c = commitment();
        c.start = CivilDateV1(date(edge["start"].as_str().unwrap()));
        c.due_date = c.start;
        let actual = calendar()
            .expand(&c, c.start.0, edge["months"].as_u64().unwrap() as u8)
            .unwrap();
        assert_eq!(
            actual
                .iter()
                .map(|o| o.due_date.0.to_string())
                .collect::<Vec<_>>(),
            edge["dates"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        );
    }
    let engine = calendar();
    let mut c = commitment();
    let expanded = engine.expand(&c, c.start.0, 1).unwrap();
    assert_eq!(
        expanded.iter().map(|o| o.due_date.0).collect::<Vec<_>>(),
        vec![date("2024-01-31"), date("2024-02-29")]
    );
    c.start = CivilDateV1(date("2023-01-31"));
    c.due_date = c.start;
    assert_eq!(
        engine.expand(&c, c.start.0, 1).unwrap()[1].due_date.0,
        date("2023-02-28")
    );
    c.start = CivilDateV1(date("2024-02-29"));
    c.due_date = c.start;
    c.recurrence = RecurrenceV1::Annual(AnnualRecurrenceV1 {
        interval: 1,
        month: Some(2),
        day: Some(RecurrenceDayV1::Day(29)),
    });
    assert_eq!(
        engine.expand(&c, c.start.0, 12).unwrap()[1].due_date.0,
        date("2025-02-28")
    );
    c = commitment();
    c.start = CivilDateV1(date("2024-01-30"));
    c.due_date = c.start;
    c.recurrence = monthly(RecurrenceDayV1::Day(30));
    assert_eq!(
        engine.expand(&c, c.start.0, 3).unwrap()[2].due_date.0,
        date("2024-03-30")
    );
    c.recurrence = monthly(RecurrenceDayV1::LastDay(PlanningEmptyV1 {}));
    assert_eq!(
        engine.expand(&c, c.start.0, 3).unwrap()[2].due_date.0,
        date("2024-03-31")
    );
    c = commitment();
    c.start = CivilDateV1(date("2024-06-01"));
    c.due_date = c.start;
    c.recurrence = daily(2);
    let daily = engine.expand(&c, c.start.0, 1).unwrap();
    assert_eq!(daily.len(), 16);
    assert_eq!(daily[0].settlement_range.earliest, c.start);
    assert_eq!(daily.last().unwrap().due_date.0, date("2024-07-01"));
    c.recurrence = weekly(1);
    assert_eq!(engine.expand(&c, c.start.0, 1).unwrap().len(), 5);
    c.settlement = SettlementRuleV1::NextWeekday(PlanningEmptyV1 {});
    assert_eq!(
        engine.expand(&c, c.start.0, 1).unwrap()[0]
            .settlement_range
            .earliest
            .0,
        date("2024-06-03")
    );
    c.settlement = SettlementRuleV1::PreviousWeekday(PlanningEmptyV1 {});
    assert_eq!(
        engine.expand(&c, c.start.0, 1).unwrap()[0]
            .settlement_range
            .earliest
            .0,
        date("2024-05-31")
    );
    c.end = Some(CivilDateV1(date("2024-06-08")));
    assert_eq!(engine.expand(&c, c.start.0, 1).unwrap().len(), 2);
    c.exceptions = vec![skip(1, "synthetic skip")];
    assert_eq!(engine.expand(&c, c.start.0, 1).unwrap().len(), 1);
    // Each refusal names the field it rejected.
    for months in [0, 2, 13] {
        assert_eq!(
            engine.expand(&c, c.start.0, months),
            Err(EngineError::refused("months"))
        );
    }
    c.recurrence = weekly(0);
    assert_eq!(
        engine.expand(&c, c.start.0, 1),
        Err(EngineError::refused("recurrence.interval"))
    );
}
/// The engines accept a whole range in the account's unit, and refuse the
/// amounts and recurrence values that their shapes allow and their rules do
/// not.
fn amount_and_recurrence_rules() {
    let engine = calendar();
    let planner = CommitmentEngine::new(calendar());
    let amount = |coefficient: i128, unit: u32| Money::new(coefficient, 2, id(unit)).unwrap();
    let range = |low, base, high| PlanningAmountsV1::Range(PlanningRangeV1 { low, base, high });
    let s = state(&commitment());
    let with = |amounts: PlanningAmountsV1| {
        let mut c = commitment();
        c.amounts = amounts.clone();
        c.legs[0].amounts = amounts;
        c
    };
    let ranged = with(range(amount(9000, 1), amount(10001, 1), amount(12000, 1)));
    assert_eq!(engine.expand(&ranged, ranged.start.0, 1).unwrap().len(), 2);
    assert!(planner.set(&s, &ranged).is_ok());
    // Each leg plans in its account's unit, whichever form its amounts take.
    for other in [
        PlanningAmountsV1::Nominal(amount(10001, 2)),
        range(amount(9000, 2), amount(10001, 2), amount(12000, 2)),
    ] {
        let c = with(other);
        assert!(engine.expand(&c, c.start.0, 1).is_ok());
        assert_eq!(
            planner.set(&s, &c).unwrap_err(),
            EngineError::refused("legs.amounts")
        );
    }
    // A range keeps one unit and orders low, base and high.
    for amounts in [
        range(amount(9000, 2), amount(10001, 1), amount(12000, 1)),
        range(amount(9000, 1), amount(10001, 1), amount(12000, 2)),
        range(amount(10002, 1), amount(10001, 1), amount(12000, 1)),
        range(amount(9000, 1), amount(12001, 1), amount(12000, 1)),
    ] {
        let c = with(amounts);
        assert_eq!(
            engine.expand(&c, c.start.0, 1),
            Err(EngineError::refused("amounts"))
        );
    }
    let mut c = commitment();
    let annual = |month| {
        RecurrenceV1::Annual(AnnualRecurrenceV1 {
            interval: 1,
            month: Some(month),
            day: None,
        })
    };
    for (recurrence, field) in [
        (monthly(RecurrenceDayV1::Day(0)), "recurrence.day"),
        (monthly(RecurrenceDayV1::Day(32)), "recurrence.day"),
        (annual(13), "recurrence.month"),
        (annual(0), "recurrence.month"),
        (
            RecurrenceV1::Monthly(MonthlyRecurrenceV1 {
                interval: 0,
                day: None,
            }),
            "recurrence.interval",
        ),
    ] {
        c.recurrence = recurrence;
        assert_eq!(
            engine.expand(&c, c.start.0, 1),
            Err(EngineError::refused(field))
        );
    }
}
#[test]
fn cur_025_2() {
    let engine = calendar();
    let c = commitment();
    let gap = "2024-03-10T02:30:00".parse().unwrap();
    let overlap = "2024-11-03T01:30:00".parse().unwrap();
    assert_eq!(
        engine.resolve_local(gap, ConversionPolicy::Reject),
        Err(EngineError::refused("local"))
    );
    refuses(
        engine.resolve_local(overlap, ConversionPolicy::Reject),
        "local",
    );
    for local in [gap, overlap] {
        let earlier = engine
            .resolve_local(local, ConversionPolicy::Earlier)
            .unwrap();
        let later = engine
            .resolve_local(local, ConversionPolicy::Later)
            .unwrap();
        assert_eq!((later - earlier).whole_seconds(), 3600);
    }
    let saved = engine.expand(&c, c.start.0, 12).unwrap();
    let wire = serde_json::to_string(&saved).unwrap();
    assert!(!wire.contains("T00:00"));
    let (_, bytes) = jiff_tzdb::get(&c.calendar_data.timezone).unwrap();
    refuses(
        CalendarEngine::new(&c.calendar_data.timezone, "future-tzdb", bytes).map(drop),
        ErrorClass::UnsupportedVersion,
    );
    let mut historical = c.calendar_data.clone();
    historical.timezone_data_version = "previous-accepted-release".into();
    let older = CalendarEngine::from_saved(&historical, bytes).unwrap();
    let mut historical_commitment = c.clone();
    historical_commitment.calendar_data = historical;
    assert_eq!(
        older.expand(&historical_commitment, c.start.0, 12).unwrap(),
        saved
    );
    let newer = CalendarEngine::from_saved(&historical_commitment.calendar_data, bytes).unwrap();
    assert_eq!(
        newer.expand(&c, c.start.0, 12).unwrap_err().class,
        ErrorClass::UnsupportedVersion
    );
    let restored: Vec<OccurrenceV1> = serde_json::from_str(&wire).unwrap();
    assert_eq!(restored, engine.expand(&c, c.start.0, 12).unwrap());
    let mut wrong = c.clone();
    wrong.calendar_data.timezone_data.digest = Digest([42; 32]);
    refuses(
        engine.expand(&wrong, c.start.0, 1),
        ErrorClass::UnsupportedVersion,
    );
    wrong = c.clone();
    wrong.calendar_data.timezone = "UTC".into();
    refuses(
        engine.expand(&wrong, c.start.0, 1),
        ErrorClass::UnsupportedVersion,
    );
    refuses(
        CalendarEngine::new("America/New_York", "synthetic", b"not tzif").map(drop),
        ErrorClass::UnsupportedVersion,
    );
    refuses(
        CalendarEngine::new(
            "America/New_York",
            "synthetic",
            &vec![0; MAX_TIMEZONE_BYTES + 1],
        )
        .map(drop),
        ErrorClass::UnsupportedVersion,
    );
}
#[test]
fn cur_025_3() {
    supersession_boundary_regressions();
    supersession_boundary_edge_controls();
    let mut c = commitment();
    let mut s = state(&c);
    save(&mut s, &c);
    let mut history = vec![c.clone()];
    let old = calendar().expand(&c, c.start.0, 1).unwrap();
    c = revise(&c);
    c.amounts = nominal(20001);
    c.legs[0].amounts = c.amounts.clone();
    c.due_date = CivilDateV1(date("2024-02-01"));
    save(&mut s, &c);
    history.push(c.clone());
    let edited = calendar().expand(&c, c.start.0, 3).unwrap();
    assert_eq!(old[0].key, edited[0].key);
    assert_eq!(edited[0].version, 2);
    let mut next = pattern(&c, 0, 15, "2024-02-29");
    next.start = CivilDateV1(date("2024-03-01"));
    next.due_date = next.start;
    let next_key = key(&next, 0);
    next.supersession
        .as_mut()
        .unwrap()
        .remaps
        .push(OccurrenceRemapV1 {
            old: key(&c, 0),
            new: Some(next_key),
        });
    save(&mut s, &next);
    history.push(next.clone());
    assert_eq!(
        resolve_occurrence(&history, &key(&c, 0)).unwrap(),
        Some(key(&next, 0))
    );
    assert_eq!(resolve_occurrence(&history, &key(&c, 1)).unwrap(), None);
    // A later amount/date edit retains the generation's original transition.
    next = revise(&next);
    next.legs[0].amounts = nominal(30001);
    save(&mut s, &next);
    history.push(next.clone());
    let mut third = pattern(&next, 0, 20, "2024-03-15");
    third.start = CivilDateV1(date("2024-04-01"));
    third.due_date = third.start;
    let third_key = key(&third, 0);
    third
        .supersession
        .as_mut()
        .unwrap()
        .remaps
        .push(OccurrenceRemapV1 {
            old: key(&next, 0),
            new: Some(third_key),
        });
    save(&mut s, &third);
    history.push(third.clone());
    assert_eq!(
        resolve_occurrence(&history, &key(&c, 0)).unwrap(),
        Some(key(&third, 0))
    );
    let active = CommitmentEngine::new(calendar())
        .expand_history(&history, date("2024-01-01"), 12)
        .unwrap();
    assert!(active.iter().all(|o| o.key.series_generation == 3));
    assert_eq!(active.len(), 9);

    // A once-valid key becomes inactive when a later same-generation revision
    // removes it. Direct keys and one- or two-transition remaps agree with the
    // active expansion, without rewriting the accepted earlier snapshot.
    for (prefix_len, later_start, cutoff) in [
        (4, "2024-04-01", "2024-03-15"),
        (5, "2024-05-01", "2024-04-20"),
        (2, "2024-03-01", "2024-02-29"),
    ] {
        let prefix = &history[..prefix_len];
        let latest = prefix.last().unwrap();
        let target = key(latest, 0);
        let sources: Vec<_> = [key(&c, 0), key(&next, 0), key(&third, 0)]
            .into_iter()
            .filter(|k| k.series_generation <= latest.series_generation)
            .collect();
        let planner = CommitmentEngine::new(calendar());
        let saved = planner
            .expand_history(prefix, date("2024-01-01"), 12)
            .unwrap();
        assert!(saved.iter().any(|o| o.key == target));
        for removal in ["skip", "end", "start"] {
            let mut removed = revise(latest);
            match removal {
                "skip" => removed
                    .exceptions
                    .push(skip(0, "Synthetic owner removed the expectation")),
                "end" => removed.end = Some(removed.start),
                "start" => removed.start = CivilDateV1(date(later_start)),
                _ => unreachable!(),
            }
            let mut accepted = state(&removed);
            for revision in prefix {
                save(&mut accepted, revision);
            }
            save(&mut accepted, &removed);
            let mut changed = prefix.to_vec();
            changed.push(removed.clone());
            let remaining = planner
                .expand_history(&changed, date("2024-01-01"), 12)
                .unwrap();
            assert!(!remaining.iter().any(|o| o.key == target));
            for source in &sources {
                assert_eq!(
                    resolve_occurrence(prefix, source).unwrap(),
                    Some(target.clone())
                );
                assert_eq!(
                    resolve_occurrence(&changed, source).unwrap(),
                    None,
                    "{removal} must retire generation {} through source {source:?}",
                    latest.series_generation
                );
            }
            for occurrence in &remaining {
                assert_eq!(
                    resolve_occurrence(&changed, &occurrence.key).unwrap(),
                    Some(occurrence.key.clone())
                );
            }
            assert_eq!(
                planner
                    .expand_history(prefix, date("2024-01-01"), 12)
                    .unwrap(),
                saved
            );
            // A subsequent pattern change cannot resurrect the removed key or
            // a match that reached it through an earlier remap.
            let mut later = pattern(&removed, 0, 27, cutoff);
            later.start = CivilDateV1(date("2024-06-01"));
            later.due_date = later.start;
            later.end = None;
            later.exceptions.clear();
            save(&mut accepted, &later);
            changed.push(later.clone());
            for source in &sources {
                assert_eq!(resolve_occurrence(&changed, source).unwrap(), None);
            }
            assert_eq!(
                resolve_occurrence(&changed, &key(&later, 0)).unwrap(),
                Some(key(&later, 0))
            );
        }
    }
    // Inactive historical keys are not interchangeable with fabricated keys
    // that never denoted an occurrence in any accepted revision.
    let mut foreign = key(&third, 0);
    foreign.commitment_id = id(999);
    let mut unknown_generation = key(&third, 0);
    unknown_generation.series_generation = 999;
    for invalid in [foreign, unknown_generation, key(&third, u64::MAX)] {
        assert_eq!(
            resolve_occurrence(&history, &invalid),
            Err(EngineError::refused("occurrence"))
        );
    }
    let mut never_active = commitment();
    never_active.exceptions.push(skip(
        0,
        "Synthetic occurrence absent from its first revision",
    ));
    let mut accepted = state(&never_active);
    save(&mut accepted, &never_active);
    assert_eq!(
        resolve_occurrence(std::slice::from_ref(&never_active), &key(&never_active, 0))
            .unwrap_err()
            .class,
        ErrorClass::InvalidReference
    );
    let mut bounded = commitment();
    bounded.end = Some(bounded.start);
    save(&mut state(&bounded), &bounded);
    assert_eq!(
        resolve_occurrence(std::slice::from_ref(&bounded), &key(&bounded, 1))
            .unwrap_err()
            .class,
        ErrorClass::InvalidReference
    );
    let mut valid_transition = pattern(&third, 0, 21, "2024-04-20");
    // The prior series' ordinal zero is April 20, despite its April 1 anchor.
    // Satisfy that cutoff so each variant reaches the intended remap guard.
    valid_transition.start = CivilDateV1(date("2024-04-20"));
    valid_transition.due_date = valid_transition.start;
    valid_transition.supersession.as_mut().unwrap().remaps = vec![
        OccurrenceRemapV1 {
            old: key(&third, 0),
            new: Some(key(&valid_transition, 0)),
        },
        OccurrenceRemapV1 {
            old: key(&third, 1),
            new: Some(key(&valid_transition, 1)),
        },
    ];
    assert!(
        CommitmentEngine::new(calendar())
            .set(&s, &valid_transition)
            .is_ok(),
        "distinct remap targets in the new generation must be accepted"
    );
    let mut duplicate = valid_transition.clone();
    duplicate.supersession.as_mut().unwrap().remaps[1].new = Some(key(&valid_transition, 0));
    // duplicate remap targets must be rejected
    refuses(
        CommitmentEngine::new(calendar()).set(&s, &duplicate),
        "supersession.remaps.new",
    );
    let mut wrong_generation = valid_transition.clone();
    wrong_generation.supersession.as_mut().unwrap().remaps[0]
        .new
        .as_mut()
        .unwrap()
        .series_generation = 999;
    // a remap target in the wrong generation must be rejected
    refuses(
        CommitmentEngine::new(calendar()).set(&s, &wrong_generation),
        "supersession.remaps.new",
    );
    let mut absent_transition = duplicate.clone();
    absent_transition.supersession = None;
    refuses(
        CommitmentEngine::new(calendar()).set(&s, &absent_transition),
        "supersession",
    );
    // A revision names its prior, the current revision, and the version
    // after it, under an ID no record has.
    let mut invalid_version = revise(&third);
    invalid_version.revision.version += 1;
    let mut stale = revise(&c);
    stale.id = id(77);
    let mut reused = revise(&third);
    reused.id = c.id;
    let mut foreign = revise(&third);
    foreign.revision.identity = id(99);
    for (revision, field) in [
        (invalid_version, "revision.version"),
        (stale, "revision.prior"),
        (reused, "id"),
        (foreign, "revision.identity"),
    ] {
        assert_eq!(
            CommitmentEngine::new(calendar())
                .set(&s, &revision)
                .unwrap_err()
                .field
                .as_ref()
                .map(|f| f.as_str()),
            Some(field)
        );
    }
}
#[test]
fn cur_025_4() {
    let mut c = commitment();
    let mut s = state(&c);
    let planner = CommitmentEngine::new(calendar());
    assert!(matches!(
        planner.set(&s, &c).unwrap().accounting,
        AccountingIntent::NoEffect(_)
    ));
    save(&mut s, &c);
    for future in ["2025-01-01", "2035-01-01"] {
        assert!(calendar().expand(&c, date(future), 12).is_ok());
        assert_eq!(
            s.records().get(&RecordId::from(c.id)),
            Some(&AuthoritativeRecordV1::Commitment(c.clone()))
        );
    }
    c.provenance.authority = AuthorityKind::Source;
    assert_eq!(
        planner.set(&s, &c).unwrap_err(),
        EngineError::refused("provenance.authority")
    );
    let manifest = include_str!("../Cargo.toml");
    assert!(!manifest.contains("currents-accounting"));
    assert!(!manifest.contains("currents-storage"));
    assert!(!manifest.contains("sqlx"));
    s = state(&commitment());
    s.records_mut().remove(&id(10));
    assert_eq!(
        planner.set(&s, &commitment()).unwrap_err(),
        EngineError::refused("calendar_data.timezone")
    );
}

/// A `Replace` must change its occurrence's date or legs, and its legs follow
/// the commitment's leg rules under `exceptions.action.legs`.
#[test]
fn cur_025_replace_exceptions() {
    let engine = calendar();
    let mut c = commitment();
    let nominal_dates: Vec<_> = (engine.expand(&c, c.start.0, 1).unwrap())
        .iter()
        .map(|o| o.due_date)
        .collect();
    let mut swapped = c.legs.clone();
    swapped[0].amounts = nominal(4200);
    c.exceptions = vec![replace(0, None, swapped.clone(), "Synthetic new amount")];
    let replaced = engine.expand(&c, c.start.0, 1).unwrap();
    assert_eq!(replaced[0].due_date, nominal_dates[0]);
    assert_eq!(replaced[0].legs[0].amounts, swapped[0].amounts);
    assert_eq!(replaced[1].legs[0].amounts, commitment().legs[0].amounts);

    c.exceptions = vec![replace(0, None, vec![], "Synthetic no change")];
    assert_eq!(
        engine.expand(&c, c.start.0, 1),
        Err(EngineError::refused("exceptions.action"))
    );
    let repeated = vec![swapped[0].clone(), swapped[0].clone()];
    c.exceptions = vec![replace(0, None, repeated, "Synthetic repeated leg")];
    assert_eq!(
        engine.expand(&c, c.start.0, 1),
        Err(EngineError::refused("exceptions.action.legs.id"))
    );
}

/// Planned leg `n` of `coefficient` hundredths on account `account`.
fn planned_leg(n: u32, account: u32, coefficient: i128) -> PlannedLegV1 {
    PlannedLegV1 {
        id: id(n),
        account_id: id(account),
        amounts: nominal(coefficient),
        settlement: SettlementRuleV1::SameDay(PlanningEmptyV1 {}),
    }
}

/// A revision invalidates each match whose planned leg it removes or moves to
/// another account or sign, and keeps the rest.
#[test]
fn cur_025_revision_invalidates_changed_planned_legs() {
    // Rent of 1,500 on the 1st, as planned leg P1 (26) on account 1. A
    // second account (2) shares its unit.
    let p1 = |coefficient| planned_leg(26, 1, coefficient);
    let (p2, p3) = (planned_leg(27, 1, -140000), planned_leg(28, 1, -10000));
    let mut rent = commitment();
    rent.start = CivilDateV1(date("2027-01-01"));
    rent.due_date = rent.start;
    rent.recurrence = monthly(RecurrenceDayV1::Day(1));
    rent.legs = vec![p1(-150000)];
    let mut s = state(&rent);
    let mut second = (s.records().of::<AccountComponentV1>().next().unwrap()).clone();
    second.id = id(12);
    second.account_id = id(2);
    second.ownership.account_id = id(2);
    s.records_mut()
        .insert(AuthoritativeRecordV1::AccountComponent(second));
    save(&mut s, &rent);
    // April's rent (ordinal 3) is matched to a 1,500 debit, leg 600.
    let mut debit = fixtures()
        .into_iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::FinancialLeg(l) => Some(l),
            _ => None,
        })
        .unwrap();
    debit.id = id(600);
    debit.account_id = id(1);
    debit.movement = Money::new(-150000, 2, id(1)).unwrap().amount();
    let mut paid = fixtures()
        .into_iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::OccurrenceMatch(m) => Some(m),
            _ => None,
        })
        .unwrap();
    paid.id = id(500);
    paid.occurrence = key(&rent, 3);
    paid.planned_leg = id(26);
    paid.economic_leg = debit.id;
    paid.amount = debit.movement;
    s.records_mut()
        .insert(AuthoritativeRecordV1::FinancialLeg(debit));
    s.records_mut()
        .insert(AuthoritativeRecordV1::OccurrenceMatch(paid.clone()));

    let planner = CommitmentEngine::new(calendar());
    let invalidations =
        |s: &DomainState, c: &CommitmentV1| planner.set(s, c).unwrap().invalidations;
    let replaced: RecordId = rent.id.into();
    let both = [replaced, paid.id.into()];
    // Same-generation revisions, each from rent's first revision.
    let revised = |edit: &dyn Fn(&mut CommitmentV1)| {
        let mut c = revise(&rent);
        edit(&mut c);
        c
    };
    let april = |legs: Vec<PlannedLegV1>, due: Option<&str>| {
        vec![replace(3, due, legs, "Synthetic April rent")]
    };
    // A recurrence change to the 5th from April, whose generation 2 has
    // `legs` and remaps April's key to its first occurrence.
    let fifth = |legs: Vec<PlannedLegV1>| {
        let mut c = pattern(&rent, 3, 5, "2027-04-01");
        c.start = CivilDateV1(date("2027-04-01"));
        c.due_date = c.start;
        c.legs = legs;
        let new = Some(key(&c, 0));
        let remaps = &mut c.supersession.as_mut().unwrap().remaps;
        remaps.push(OccurrenceRemapV1 {
            old: key(&rent, 3),
            new,
        });
        c
    };
    let changed = [
        revised(&|c| c.legs = vec![p2.clone(), p3.clone()]),
        revised(&|c| c.exceptions = april(vec![p2.clone(), p3.clone()], None)),
        revised(&|c| c.legs = vec![planned_leg(26, 2, -150000)]),
        revised(&|c| c.legs = vec![p1(150000)]),
        fifth(vec![p2.clone(), p3.clone()]),
    ];
    for c in &changed {
        assert_eq!(invalidations(&s, c), both);
    }
    let kept = [
        revised(&|c| c.legs = vec![p1(-160000)]),
        revised(&|c| c.exceptions = april(vec![], Some("2027-04-03"))),
        revised(&|c| c.exceptions = april(vec![p1(-140000), p3.clone()], None)),
        fifth(vec![p1(-150000)]),
        revised(&|c| c.exceptions = vec![skip(3, "Synthetic skip")]),
    ];
    for c in &kept {
        assert_eq!(invalidations(&s, c), [replaced]);
    }
    // Once the match record is gone, no revision names it.
    s.records_mut().remove(&paid.id.into());
    for c in &changed {
        assert_eq!(invalidations(&s, c), [replaced]);
    }
}

// These assertions would fail if same-generation admission or history validation
// forgot the predecessor boundary. Explicit dates are independent test oracles.
fn supersession_boundary_regressions() {
    let planner = CommitmentEngine::new(calendar());
    for shifted in [false, true] {
        let mut first = commitment();
        first.start = CivilDateV1(date("2024-01-01"));
        first.due_date = first.start;
        first.recurrence = daily(1);
        if shifted {
            first.exceptions.push(replace(
                0,
                Some("2024-01-15"),
                vec![],
                "Synthetic surviving pre-cutoff date shift",
            ));
        }
        let mut second = revise(&first);
        second.series_generation = 2;
        second.recurrence = weekly(1);
        second.start = CivilDateV1(date("2024-01-20"));
        second.due_date = second.start;
        second.exceptions.clear();
        second.supersession = Some(CommitmentSupersessionV1 {
            prior_version: 1,
            prior_generation: 1,
            from_ordinal: Ordinal(10),
            not_before: CivilDateV1(date(if shifted { "2024-01-16" } else { "2024-01-11" })),
            remaps: vec![],
        });
        if !shifted {
            let wire: serde_json::Value = serde_json::from_str(include_str!(
                "../../../fixtures/planning/calendar/supersession.json"
            ))
            .unwrap();
            let saved: CommitmentSupersessionV1 = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(second.supersession.as_ref(), Some(&saved));
            assert_eq!(serde_json::to_value(&saved).unwrap(), wire);
            let mut missing_bound = wire;
            missing_bound.as_object_mut().unwrap().remove("not_before");
            assert!(
                serde_json::from_value::<CommitmentSupersessionV1>(missing_bound)
                    .unwrap_err()
                    .to_string()
                    .contains("missing field `not_before`")
            );
        }
        let mut accepted = state(&first);
        save(&mut accepted, &first);
        for forged_floor in ["2024-01-01", "2024-01-20"] {
            let mut forged = second.clone();
            forged.supersession.as_mut().unwrap().not_before = CivilDateV1(date(forged_floor));
            // transition must attest the exact derived floor, not merely a stricter or weaker one
            refuses(planner.set(&accepted, &forged), "supersession.not_before");
        }
        save(&mut accepted, &second);
        let mut history = vec![first.clone(), second.clone()];
        let saved = planner.expand_history(&history, first.start.0, 1).unwrap();
        let saved_wire = serde_json::to_string(&saved).unwrap();
        let lower = if shifted { "2024-01-16" } else { "2024-01-11" };
        let mut safe = revise(&second);
        safe.start = CivilDateV1(date(lower));
        safe.due_date = safe.start;
        safe.legs[0].amounts = nominal(42001);
        let mut rewritten_boundary = safe.clone();
        rewritten_boundary.supersession.as_mut().unwrap().not_before = first.start;
        refuses(planner.set(&accepted, &rewritten_boundary), "supersession");
        save(&mut accepted, &safe);
        history.push(safe.clone());
        let edited = planner.expand_history(&history, first.start.0, 1).unwrap();
        let moved = edited.iter().find(|o| o.key == key(&second, 0)).unwrap();
        assert_eq!(moved.due_date, safe.start);
        assert_eq!(moved.version, 3);
        assert_eq!(
            resolve_occurrence(&history, &key(&second, 0)).unwrap(),
            Some(moved.key.clone())
        );
        assert_eq!(
            serde_json::to_string(
                &planner
                    .expand_history(&history[..2], first.start.0, 1)
                    .unwrap()
            )
            .unwrap(),
            saved_wire
        );
        let mut unsafe_edit = revise(&safe);
        unsafe_edit.start = CivilDateV1(date(if shifted { "2024-01-15" } else { "2024-01-01" }));
        unsafe_edit.due_date = unsafe_edit.start;
        // later edit must preserve the predecessor boundary (shifted={shifted})
        refuses(planner.set(&accepted, &unsafe_edit), "start");
        let mut invalid_history = history.clone();
        invalid_history.push(unsafe_edit);
        refuses(
            planner.expand_history(&invalid_history, first.start.0, 1),
            "start",
        );
        refuses(
            resolve_occurrence(&invalid_history, &key(&first, 0)),
            "start",
        );

        // A legal earlier anchor can leave ordinal zero inactive. The following
        // transition must inherit the earlier generation's boundary, not reopen it.
        safe = revise(&safe);
        safe.due_date = first.due_date;
        save(&mut accepted, &safe);
        history.push(safe.clone());
        let mut third = revise(&safe);
        third.series_generation += 1;
        third.recurrence = daily(2);
        third.due_date = third.start;
        third.supersession = Some(CommitmentSupersessionV1 {
            prior_version: safe.revision.version,
            prior_generation: safe.series_generation,
            from_ordinal: Ordinal(0),
            not_before: CivilDateV1(date(lower)),
            remaps: vec![],
        });
        let mut lost_inheritance = third.clone();
        lost_inheritance.supersession.as_mut().unwrap().not_before = first.start;
        refuses(
            planner.set(&accepted, &lost_inheritance),
            "supersession.not_before",
        );
        save(&mut accepted, &third);
        history.push(third.clone());
        assert_eq!(
            resolve_occurrence(&history, &key(&first, 0)).unwrap(),
            Some(key(&first, 0))
        );
        let active = planner.expand_history(&history, first.start.0, 1).unwrap();
        assert!(!active.iter().any(|o| o.key.series_generation == 2));
        assert!(
            active
                .iter()
                .filter(|o| o.key.series_generation == 3)
                .all(|o| o.due_date.0 >= date(lower))
        );
        third = revise(&third);
        third.start = CivilDateV1(date("2024-01-01"));
        third.due_date = third.start;
        // successive transitions must not forget inherited boundary
        refuses(planner.set(&accepted, &third), "start");
        history.push(third);
        refuses(planner.expand_history(&history, first.start.0, 1), "start");
        refuses(resolve_occurrence(&history, &key(&first, 0)), "start");
    }
}

fn supersession_boundary_edge_controls() {
    let planner = CommitmentEngine::new(calendar());
    let mut first = commitment();
    first.start = CivilDateV1(date("9999-10-01"));
    first.due_date = first.start;
    first.recurrence = daily(1);
    let reason = "Synthetic final representable date";
    first.exceptions = vec![replace(0, Some("9999-12-31"), vec![], reason)];
    let mut next = revise(&first);
    next.series_generation = 2;
    next.recurrence = weekly(1);
    next.start = CivilDateV1(date("9999-10-11"));
    next.due_date = next.start;
    next.exceptions.clear();
    next.supersession = Some(CommitmentSupersessionV1 {
        prior_version: 1,
        prior_generation: 1,
        from_ordinal: Ordinal(10),
        not_before: next.start,
        remaps: vec![],
    });
    // Only active, surviving pre-cutoff exceptions contribute. Ignoring either
    // liveness or the ordinal cutoff would incorrectly reject these controls.
    for inactive in ["skip", "end", "before-start", "retired"] {
        let mut prior = first.clone();
        match inactive {
            "skip" => prior.exceptions[0] = skip(0, reason),
            "end" => prior.end = Some(CivilDateV1(date("9999-10-10"))),
            "before-start" => prior.exceptions[0] = replace(0, Some("9999-09-30"), vec![], reason),
            "retired" => prior.exceptions[0].ordinal = Ordinal(10),
            _ => unreachable!(),
        }
        let mut accepted = state(&prior);
        save(&mut accepted, &prior);
        save(&mut accepted, &next);
        assert!(
            planner
                .expand_history(&[prior, next.clone()], first.start.0, 1)
                .is_ok(),
            "{inactive} is not a surviving late expectation"
        );
    }
    let mut accepted = state(&first);
    save(&mut accepted, &first);
    assert_eq!(
        planner.set(&accepted, &next).unwrap_err().class,
        ErrorClass::PrecisionOrOverflow
    );
    let invalid = vec![first.clone(), next.clone()];
    assert_eq!(
        planner
            .expand_history(&invalid, first.start.0, 1)
            .unwrap_err()
            .class,
        ErrorClass::PrecisionOrOverflow
    );
    assert_eq!(
        resolve_occurrence(&invalid, &key(&first, 0))
            .unwrap_err()
            .class,
        ErrorClass::PrecisionOrOverflow
    );

    // An inclusive floor at MAX is representable. Only an active predecessor
    // at MAX would require an impossible successor. No wrap/saturation is valid.
    first.exceptions[0] = replace(0, Some("9999-12-30"), vec![], reason);
    next.start = CivilDateV1(date("9999-12-31"));
    next.due_date = next.start;
    next.supersession.as_mut().unwrap().from_ordinal = Ordinal(91);
    next.supersession.as_mut().unwrap().not_before = next.start;
    let history = vec![first.clone(), next.clone()];
    assert_eq!(
        resolve_occurrence(&history, &key(&next, 0)).unwrap(),
        Some(key(&next, 0))
    );
    assert!(planner.expand_history(&history, first.start.0, 1).is_ok());
    // Admission's existing one-month horizon cannot extend beyond CivilDate MAX.
    let mut accepted = state(&first);
    save(&mut accepted, &first);
    assert_eq!(
        planner.set(&accepted, &next).unwrap_err().class,
        ErrorClass::PrecisionOrOverflow
    );
}

/// The bundled New York calendar, relabeled as time-zone data `version`.
fn labeled(version: &str) -> CalendarEngine {
    let mut data = calendar().calendar_data();
    data.timezone_data_version = version.into();
    let (_, bytes) = jiff_tzdb::get(&data.timezone).unwrap();
    CalendarEngine::from_saved(&data, bytes).unwrap()
}

#[test]
fn cur_025_expand_history_per_generation_calendar() {
    // The gym's generation 1 is due on the 1st and saved with 2026a. Its
    // generation 2 moves to the 10th from March and saved with 2026c.
    let (older, newer) = (labeled("2026a"), labeled("2026c"));
    let mut first = commitment();
    first.amounts = nominal(-4000);
    first.legs[0].amounts = first.amounts.clone();
    first.start = CivilDateV1(date("2026-01-01"));
    first.due_date = first.start;
    first.recurrence = monthly(RecurrenceDayV1::Day(1));
    *first.calendar_data = older.calendar_data();
    let mut second = pattern(&first, 2, 10, "2026-03-01");
    second.start = CivilDateV1(date("2026-03-10"));
    second.due_date = second.start;
    *second.calendar_data = newer.calendar_data();
    let history = [&first, &second];
    let february = key(&first, 1);

    // An engine with both calendars expands each generation with its own.
    let both = CommitmentEngine::with_calendars(vec![older, newer.clone()]);
    let expanded = both.expand_history(history, date("2026-01-25"), 3).unwrap();
    let due: Vec<_> = (expanded.iter())
        .map(|o| (o.due_date.0, o.key.series_generation))
        .collect();
    let expected = [("2026-02-01", 1), ("2026-03-10", 2), ("2026-04-10", 2)];
    assert_eq!(due, expected.map(|(d, g)| (date(d), g)));
    let occurrence = both.occurrence(history, &february).unwrap().unwrap();
    assert_eq!(occurrence, expanded[0]);
    assert_eq!(occurrence.key, february);

    // An engine with only the 2026c calendar refuses both calls.
    let newest = CommitmentEngine::with_calendars(vec![newer]);
    refuses(
        newest.expand_history(history, date("2026-01-25"), 3),
        ErrorClass::UnsupportedVersion,
    );
    refuses(
        newest.occurrence(history, &february),
        ErrorClass::UnsupportedVersion,
    );
}
