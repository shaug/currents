//! CUR025 synthetic durable C03 planning qualification.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use refusal::refuses;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_planning::{
    calendar::CalendarEngine,
    commitments::{CommitmentEngine, resolve_occurrence},
};
use currents_protocol::{ApprovalScopeV1, OperationV1, command_digest};
use currents_service as service_api;
use currents_storage::{CommitFailure, EncryptedStore, HistoryAppend};
use currents_types::{
    accounting::AccountingIndex,
    errors::{EngineError, ErrorClass, Health},
    evidence::ImportResult,
    ids::{
        AccountId, CommandId, CommitSeq, CommitmentId, DatasetId, Digest, InstanceId, Ordinal,
        RecordId, UnitId,
    },
    ledger::{AccountComponentV1, AuthorityKind, DecisionKind, InterpretationV1, UnitCatalogV1},
    measure::Money,
    planning::{
        CivilDateV1, CommitmentSupersessionV1, CommitmentV1, ForecastCalendarDataV1,
        OccurrenceKeyV1, OccurrenceRemapV1, PlannedLegV1, PlanningAmountsV1, PlanningEmptyV1,
        PlanningExceptionActionV1, PlanningExceptionV1, PlanningReplacementV1,
        RecurrenceIntervalV1, RecurrenceV1, SettlementRuleV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{CommandResultV1, CommandState, DomainCommitV1, EffectsV1, NativeHead},
    state::DomainState,
    time::SourceValue,
};
use service_api::*;
use std::{path::Path, sync::Arc};
use support::{Fixture, id};

/// An exception at `ordinal` that replaces its occurrence's date with `due`,
/// when one is given, and changes nothing else.
fn replace(ordinal: u64, due: Option<CivilDateV1>, reason: &str) -> PlanningExceptionV1 {
    PlanningExceptionV1 {
        ordinal: Ordinal(ordinal),
        action: PlanningExceptionActionV1::Replace(PlanningReplacementV1 {
            due_date: due,
            legs: vec![],
        }),
        reason: reason.into(),
    }
}
fn daily(interval: u32) -> RecurrenceV1 {
    RecurrenceV1::Daily(RecurrenceIntervalV1 { interval })
}
fn weekly(interval: u32) -> RecurrenceV1 {
    RecurrenceV1::Weekly(RecurrenceIntervalV1 { interval })
}
fn date(s: &str) -> CivilDateV1 {
    serde_json::from_value(serde_json::json!(s)).unwrap()
}
fn fixtures() -> Vec<AuthoritativeRecordV1> {
    serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json")).unwrap()
}
async fn open(path: &Path) -> EncryptedStore {
    EncryptedStore::open(path, DatasetKey::new([0x10; 32]), CipherProfileV1)
        .await
        .unwrap()
}
async fn content(store: &EncryptedStore, through: CommitSeq, digest: Digest) -> Vec<u8> {
    let mut stream = store
        .history()
        .stream_content(through, digest)
        .await
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await.unwrap() {
        bytes.extend(chunk);
    }
    bytes
}
fn key(c: &CommitmentV1, generation: u32, ordinal: u64) -> OccurrenceKeyV1 {
    OccurrenceKeyV1 {
        commitment_id: c.revision.identity,
        series_generation: generation,
        ordinal: Ordinal(ordinal),
    }
}
/// The revision after `prior`: the same commitment one version later, under
/// an ID of its own.
fn revise(prior: &CommitmentV1) -> CommitmentV1 {
    let mut c = prior.clone();
    c.revision.version += 1;
    c.revision.prior = Some(prior.id);
    c.id = id(c.revision.identity.uuid().as_u128() + (u128::from(c.revision.version) << 64));
    c
}
/// Every revision of `commitment` that the state of `f`'s service holds,
/// oldest first.
fn revisions(f: &Fixture, commitment: CommitmentId) -> Vec<CommitmentV1> {
    f.state().records().revisions(commitment).cloned().collect()
}
/// Open a new service on `store` with the production planner and replay
/// the whole history into it, as a new process would.
async fn serve(f: &mut Fixture, store: EncryptedStore) {
    f.host.reconnect();
    f.service = Service::new(
        store,
        id::<DatasetId>(1000),
        id::<InstanceId>(999),
        ServiceProfile::Synthetic,
        f.host.clone(),
        Arc::new(DomainPlanner),
        f.clock.clone(),
    )
    .await
    .unwrap();
    support::recover_service(&f.service).await;
}

/// The history at `path`: the support catalog's commit, then a commit that
/// declares the dataset in America/New_York and retains that zone's TZif
/// bytes, which `calendar` holds.
struct Seeded {
    f: Fixture,
    metadata_native: NativeHead,
    calendar: CalendarEngine,
    unit: UnitId,
    account: AccountId,
}
async fn seeded(path: &Path) -> Seeded {
    let f = Fixture::at_path(path.to_path_buf()).await;
    let catalog = f.body(10);
    let r = f
        .service
        .submit(f.ctx(), catalog.clone(), f.approve(&catalog).await)
        .await
        .unwrap();
    assert_eq!(r.state, CommandState::Committed);
    let metadata_native = f.prefix().await.native_head;
    let declared = f.state();
    f.service.close().await.unwrap();

    // Synthetic trusted-host acquisition, before opening commitment Service.
    // The receipt makes TZif content part of accepted authority, not staging-only.
    let (zone, tzif) = jiff_tzdb::get("America/New_York").unwrap();
    let version = jiff_tzdb::VERSION;
    let calendar = CalendarEngine::new(zone, version, tzif).unwrap();
    let calendar_data = calendar.calendar_data();
    let store = open(path).await;
    let staged = store.stage(tzif).await.unwrap();
    assert_eq!(staged.digest(), calendar_data.timezone_data.digest);
    let mut dataset = fixtures()
        .into_iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::Dataset(d) => Some(d),
            _ => None,
        })
        .unwrap();
    dataset.id = id::<DatasetId>(1000);
    dataset.household_timezone = SourceValue::Known(zone.into());
    let unit_catalog = declared.records().of::<UnitCatalogV1>().next().unwrap();
    dataset.unit_catalog = unit_catalog.id;
    dataset.reporting_currency = unit_catalog.units[0].id;
    dataset.commit_head = CommitSeq(1);
    dataset.ownership_perimeter = vec![];
    dataset.policy_versions.timezone_data = version.into();
    let unit = dataset.reporting_currency;
    let account = declared
        .records()
        .of::<AccountComponentV1>()
        .next()
        .unwrap()
        .account_id;
    let mut receipt = fixtures()
        .into_iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::ImportReceipt(v) => Some(v),
            _ => None,
        })
        .unwrap();
    receipt.id = id(50_001);
    receipt.contents = vec![calendar_data.timezone_data.clone()];
    receipt.requested_coverage.clear();
    receipt.reported_coverage.clear();
    receipt.result = ImportResult::Complete;
    let seed = store
        .writer()
        .synthetic_append_records(HistoryAppend {
            prior_head: CommitSeq(1),
            records: vec![
                AuthoritativeRecordV1::Dataset(dataset),
                AuthoritativeRecordV1::ImportReceipt(receipt),
            ],
            decisions: vec![],
            staged: vec![staged],
            result: CommandResultV1 {
                command_id: id::<CommandId>(50_002),
                digest: Digest([25; 32]),
                state: CommandState::Committed,
                commit: None,
                effects: EffectsV1 {
                    records: vec![],
                    accounts: vec![],
                    amounts: vec![],
                    invalidations: vec![],
                },
                health: vec![],
            },
        })
        .await
        .unwrap();
    assert_eq!(seed.seq, CommitSeq(2));
    assert_eq!(seed.native_head_after, metadata_native);
    assert_eq!(
        content(&store, seed.seq, calendar_data.timezone_data.digest).await,
        tzif
    );
    store.close().await.unwrap();
    Seeded {
        f,
        metadata_native,
        calendar,
        unit,
        account,
    }
}

/// The first revision of a daily commitment from 2024-01-01 in the zone of
/// `calendar_data`, with one leg that plans 1.01 `unit` for `account`.
fn commitment(
    calendar_data: &ForecastCalendarDataV1,
    unit: UnitId,
    account: AccountId,
) -> CommitmentV1 {
    let mut c = fixtures()
        .into_iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::Commitment(c) => Some(c),
            _ => None,
        })
        .unwrap();
    c.id = id::<CommitmentId>(51_000);
    c.revision = RevisionV1 {
        identity: c.id,
        version: 1,
        prior: None,
    };
    c.series_generation = 1;
    c.supersession = None;
    *c.calendar_data = calendar_data.clone();
    c.start = date("2024-01-01");
    c.due_date = c.start;
    c.end = None;
    c.exceptions.clear();
    c.recurrence = daily(1);
    c.settlement = SettlementRuleV1::SameDay(PlanningEmptyV1 {});
    c.amounts = PlanningAmountsV1::Nominal(Money::new(101, 2, unit).unwrap());
    c.legs = vec![PlannedLegV1 {
        id: id(51_001),
        account_id: account,
        amounts: c.amounts.clone(),
        settlement: c.settlement.clone(),
    }];
    c.provenance = InterpretationV1 {
        kind: DecisionKind::Planning,
        authority: AuthorityKind::Owner,
        evidence: vec![],
        reason: "Synthetic owner confirmed obligation".into(),
    };
    c
}

#[tokio::test]
async fn cur_025_service_durable_revisions_and_no_recognition() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("commitments.db");
    let Seeded {
        mut f,
        metadata_native,
        calendar,
        unit,
        account,
    } = seeded(&path).await;
    let calendar_data = calendar.calendar_data();
    let zone = calendar_data.timezone.as_str();
    let version = calendar_data.timezone_data_version.as_str();
    let mut c = commitment(&calendar_data, unit, account);
    let identity = c.revision.identity;
    let first = c.clone();
    let before = calendar.expand(&first, first.start.0, 1).unwrap();
    // Amount/date-only revision retains key identity and generation.
    c = revise(&c);
    c.due_date = date("2024-01-02");
    c.amounts = PlanningAmountsV1::Nominal(Money::new(251, 2, unit).unwrap());
    c.legs[0].amounts = c.amounts.clone();
    let edited = c.clone();
    let after = calendar.expand(&edited, edited.start.0, 1).unwrap();
    assert_eq!(before[0].key, after[0].key);
    assert_ne!(before[0].due_date, after[0].due_date);
    assert_ne!(before[0].legs[0].amounts, after[0].legs[0].amounts);
    assert_eq!(after[0].version, 2);

    // First transition: keep ordinal 0, map ordinal 1, explicitly retire 2,
    // and retire unlisted future keys at/after the cutoff.
    c = revise(&c);
    c.series_generation = 2;
    c.start = date("2024-01-03");
    c.due_date = c.start;
    c.recurrence = weekly(1);
    c.supersession = Some(CommitmentSupersessionV1 {
        prior_version: 2,
        prior_generation: 1,
        from_ordinal: Ordinal(1),
        not_before: date("2024-01-03"),
        remaps: vec![
            OccurrenceRemapV1 {
                old: key(&c, 1, 1),
                new: Some(key(&c, 2, 0)),
            },
            OccurrenceRemapV1 {
                old: key(&c, 1, 2),
                new: None,
            },
        ],
    });
    let transition_one = c.clone();
    // Second transition chains the first remap into generation 3.
    c = revise(&c);
    c.series_generation = 3;
    c.recurrence = weekly(2);
    c.supersession = Some(CommitmentSupersessionV1 {
        prior_version: 3,
        prior_generation: 2,
        from_ordinal: Ordinal(0),
        not_before: date("2024-01-03"),
        remaps: vec![
            OccurrenceRemapV1 {
                old: key(&c, 2, 0),
                new: Some(key(&c, 3, 0)),
            },
            OccurrenceRemapV1 {
                old: key(&c, 2, 1),
                new: None,
            },
        ],
    });
    let mut expected = vec![first, edited, transition_one, c.clone()];
    // Accept each way of removing the chained remap target through real C03
    // commands. Every revision is checked again after closing and reopening.
    c = revise(&c);
    c.exceptions.push(PlanningExceptionV1 {
        ordinal: Ordinal(0),
        action: PlanningExceptionActionV1::Skip(PlanningEmptyV1 {}),
        reason: "Synthetic owner skipped the mapped expectation".into(),
    });
    expected.push(c.clone());
    c = revise(&c);
    c.exceptions.clear();
    c.start = date("2024-01-04");
    expected.push(c.clone());
    c = revise(&c);
    c.start = date("2024-01-03");
    c.due_date = date("2024-01-05");
    c.end = Some(date("2024-01-04"));
    expected.push(c.clone());
    let engine = CommitmentEngine::new(calendar);
    let mut submitted = vec![];
    for (i, revision) in expected.iter().enumerate() {
        // Fresh process-like reopen and durable state load for EVERY revision.
        serve(&mut f, open(&path).await).await;
        let state = f.state();
        let history = state.records().revisions(identity);
        assert!(history.clone().eq(&expected[..i]));
        if i > 4 {
            for source in [key(&c, 1, 1), key(&c, 2, 0), key(&c, 3, 0)] {
                assert_eq!(resolve_occurrence(history.clone(), &source).unwrap(), None);
            }
            assert!(
                !engine
                    .expand_history(history, date("2024-01-01").0, 1)
                    .unwrap()
                    .iter()
                    .any(|o| o.key == key(&c, 3, 0))
            );
        }
        let mut body = f.body(60_000 + i as u128);
        body.expected_head = state.through();
        body.operation = OperationV1::SetCommitment(revision.clone());
        let auth = f.approve(&body).await;
        let result = f.service.submit(f.ctx(), body.clone(), auth).await.unwrap();
        assert_eq!(result.state, CommandState::Committed);
        assert_eq!(result.commit, Some(CommitSeq(3 + i as u64)));
        submitted.push((body, result));
        f.service.close().await.unwrap();
    }
    let store = open(&path).await;
    let tip = store.writer().audited_prefix().await.unwrap();
    // Commitments post nothing, so the native head stays at the catalog's.
    assert_eq!(tip.native_head, metadata_native);
    let retained = content(&store, tip.through, calendar_data.timezone_data.digest).await;
    let engine = CommitmentEngine::new(CalendarEngine::new(zone, version, &retained).unwrap());
    serve(&mut f, store).await;
    let history = revisions(&f, identity);
    assert_eq!(history, expected);
    assert_eq!(
        resolve_occurrence(&history[..4], &key(&c, 1, 1)).unwrap(),
        Some(key(&c, 3, 0))
    );
    for source in [key(&c, 1, 1), key(&c, 2, 0), key(&c, 3, 0)] {
        assert_eq!(resolve_occurrence(&history, &source).unwrap(), None);
    }
    assert_eq!(resolve_occurrence(&history, &key(&c, 1, 2)).unwrap(), None);
    assert_eq!(resolve_occurrence(&history, &key(&c, 2, 1)).unwrap(), None);
    assert_eq!(
        resolve_occurrence(&history, &key(&c, 1, 0)).unwrap(),
        Some(key(&c, 1, 0))
    );
    let active = engine
        .expand_history(&history, date("2024-01-01").0, 1)
        .unwrap();
    let before_removal = engine
        .expand_history(&history[..4], date("2024-01-01").0, 1)
        .unwrap();
    assert_eq!(
        before_removal
            .iter()
            .filter(|o| o.key == key(&c, 3, 0))
            .count(),
        1
    );
    assert!(!active.iter().any(|o| o.key == key(&c, 3, 0)));
    assert!(!active.iter().any(|o| o.key.series_generation == 2));
    assert!(
        active
            .iter()
            .all(|o| o.key.series_generation != 1 || o.key.ordinal == Ordinal(0))
    );
    let snapshot = active.clone();
    for (body, result) in submitted {
        assert_eq!(
            f.service
                .command_result(f.ctx(), body.command_id, command_digest(&body).unwrap())
                .await
                .unwrap(),
            result
        );
    }
    // Obligations are already overdue relative to fixture clock. Advance within
    // its one-hour auth TTL, drain real service, close, independently audit.
    f.clock.advance(60);
    f.service.drain().await.unwrap();
    f.service.close().await.unwrap();
    let store = open(&path).await;
    assert_eq!(store.writer().audited_prefix().await.unwrap(), tip);
    let retained = content(&store, tip.through, calendar_data.timezone_data.digest).await;
    // A different available tzdb version cannot silently substitute for saved data.
    refuses(
        CalendarEngine::new(zone, "synthetic-upgrade-not-the-pinned-version", &retained).map(drop),
        ErrorClass::UnsupportedVersion,
    );
    let restored = CalendarEngine::new(zone, version, &retained).unwrap();
    serve(&mut f, store).await;
    assert_eq!(
        CommitmentEngine::new(restored)
            .expand_history(
                f.state().records().revisions(identity),
                date("2024-01-01").0,
                1
            )
            .unwrap(),
        snapshot
    );
    f.service.close().await.unwrap();
    durable_boundary_regressions(&mut f, &path, &metadata_native, &calendar_data, &c).await;
}

// Uses actual C03 commands and retained C02/C03 history, not an in-memory save.
async fn durable_boundary_regressions(
    f: &mut Fixture,
    path: &Path,
    metadata_native: &NativeHead,
    calendar_data: &ForecastCalendarDataV1,
    template: &CommitmentV1,
) {
    for (case, initial, shifted, transition, lower, unsafe_date) in [
        (
            0,
            "2024-01-01",
            "2024-01-15",
            "2024-01-20",
            "2024-01-16",
            "2024-01-15",
        ),
        (
            1,
            "9999-11-01",
            "9999-11-15",
            "9999-11-20",
            "9999-11-16",
            "9999-11-15",
        ),
    ] {
        let mut first = template.clone();
        first.id = id::<CommitmentId>(80_000 + case);
        first.revision = RevisionV1 {
            identity: first.id,
            version: 1,
            prior: None,
        };
        first.series_generation = 1;
        first.supersession = None;
        first.start = date(initial);
        first.due_date = first.start;
        first.end = None;
        first.recurrence = daily(1);
        first.exceptions = vec![replace(
            0,
            Some(date(shifted)),
            "Synthetic retained pre-cutoff shift",
        )];
        let mut second = revise(&first);
        second.series_generation = 2;
        second.recurrence = weekly(1);
        second.start = date(transition);
        second.due_date = second.start;
        second.exceptions.clear();
        second.supersession = Some(CommitmentSupersessionV1 {
            prior_version: 1,
            prior_generation: 1,
            from_ordinal: Ordinal(10),
            not_before: date(lower),
            remaps: vec![],
        });
        let mut safe = revise(&second);
        safe.start = date(lower);
        safe.due_date = safe.start;
        let mut earlier_anchor = revise(&safe);
        earlier_anchor.due_date = first.due_date;
        let mut third = revise(&earlier_anchor);
        third.series_generation += 1;
        third.recurrence = daily(2);
        third.due_date = third.start;
        third.supersession = Some(CommitmentSupersessionV1 {
            prior_version: earlier_anchor.revision.version,
            prior_generation: earlier_anchor.series_generation,
            from_ordinal: Ordinal(0),
            not_before: date(lower),
            remaps: vec![],
        });
        let expected = [first.clone(), second, safe, earlier_anchor, third];
        let mut saved = None;
        // A final read-only iteration also tests unsafe editing after transition 2.
        for i in 0..=expected.len() {
            let store = open(path).await;
            let tip = store.writer().audited_prefix().await.unwrap();
            assert_eq!(&tip.native_head, metadata_native);
            let bytes = content(&store, tip.through, calendar_data.timezone_data.digest).await;
            let engine =
                CommitmentEngine::new(CalendarEngine::from_saved(calendar_data, &bytes).unwrap());
            serve(f, store).await;
            let history = revisions(f, first.id);
            assert_eq!(history, expected[..i]);
            if i >= 2 {
                let original = engine
                    .expand_history(&history[..2], first.start.0, 1)
                    .unwrap();
                if let Some(saved) = &saved {
                    assert_eq!(&original, saved);
                } else {
                    saved = Some(original);
                }
                let active = engine.expand_history(&history, first.start.0, 1).unwrap();
                assert_eq!(
                    resolve_occurrence(&history, &key(&first, 1, 0)).unwrap(),
                    Some(key(&first, 1, 0))
                );
                assert!(
                    active
                        .iter()
                        .any(|o| o.key == key(&first, 1, 0) && o.due_date == date(shifted))
                );
                assert!(
                    active
                        .iter()
                        .filter(|o| o.key.series_generation > 1)
                        .all(|o| o.due_date.0 >= date(lower).0)
                );
                if i == 3 {
                    let moved = active.iter().find(|o| o.key == key(&first, 2, 0)).unwrap();
                    assert_eq!(moved.due_date, date(lower));
                    assert_eq!(moved.version, 3);
                }
                if i == 5 {
                    assert!(!active.iter().any(|o| o.key.series_generation == 2));
                }
                let mut unsafe_edit = revise(history.last().unwrap());
                unsafe_edit.start = date(unsafe_date);
                unsafe_edit.due_date = unsafe_edit.start;
                let mut body = f.body(90_000 + case * 100 + i as u128);
                body.expected_head = tip.through;
                body.operation = OperationV1::SetCommitment(unsafe_edit.clone());
                // C03 prepares the decision during mandatory preview. An invalid
                // plan must fail there, before any approval or submit exists.
                assert_eq!(
                    f.service.preview(f.ctx(), body).await.unwrap_err().class,
                    ErrorClass::InvalidReference,
                    "C03 must reject unsafe boundary edit after durable reopen, case={case}, revision={i}"
                );
                assert_eq!(f.prefix().await.through, tip.through);
                let mut invalid_history = history.clone();
                invalid_history.push(unsafe_edit);
                refuses(
                    engine.expand_history(&invalid_history, first.start.0, 1),
                    "start",
                );
                refuses(
                    resolve_occurrence(&invalid_history, &key(&first, 1, 0)),
                    "start",
                );
            }
            if let Some(revision) = expected.get(i) {
                let mut body = f.body(100_000 + case * 100 + i as u128);
                body.expected_head = tip.through;
                body.operation = OperationV1::SetCommitment(revision.clone());
                let auth = f.approve(&body).await;
                let result = f.service.submit(f.ctx(), body, auth).await.unwrap();
                assert_eq!(result.state, CommandState::Committed);
            }
            f.service.close().await.unwrap();
        }
    }
}

/// Append `records` to the history in `store` as one commit that posts
/// nothing and records `invalidations`.
async fn append(
    store: &EncryptedStore,
    records: Vec<AuthoritativeRecordV1>,
    invalidations: Vec<RecordId>,
) {
    try_append(store, records, invalidations).await.unwrap();
}
/// `append`, or the storage refusal.
async fn try_append(
    store: &EncryptedStore,
    records: Vec<AuthoritativeRecordV1>,
    invalidations: Vec<RecordId>,
) -> Result<(), CommitFailure> {
    let tip = store.writer().audited_prefix().await.unwrap();
    store
        .writer()
        .synthetic_append_records(HistoryAppend {
            prior_head: tip.through,
            records,
            decisions: vec![],
            staged: vec![],
            result: CommandResultV1 {
                command_id: id::<CommandId>(70_000 + u128::from(tip.through.0)),
                digest: Digest([26; 32]),
                state: CommandState::Committed,
                commit: None,
                effects: EffectsV1 {
                    records: vec![],
                    accounts: vec![],
                    amounts: vec![],
                    invalidations,
                },
                health: vec![],
            },
        })
        .await
        .map(|_| ())
}

/// Replay the history at `path` into a new store at `copy`.
async fn rebuild(path: &Path, copy: &Path) -> Result<(), EngineError> {
    let source = open(path).await;
    let rebuilt = ReplayCoordinator::rebuild(source.history(), open(copy).await).await;
    source.close().await.unwrap();
    rebuilt.map(|_| ())
}

// A planner bug writes history around `CommitmentEngine`. Replay derives
// each stored commitment again from the calendar bytes history retains, so
// such a history rebuilds only while every commitment is the plan the engine
// would make.
#[tokio::test]
async fn cur_025_replay_derives_each_commitment_again() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base.db");
    let Seeded {
        calendar,
        unit,
        account,
        ..
    } = seeded(&base).await;
    let first = commitment(&calendar.calendar_data(), unit, account);
    let store = open(&base).await;
    append(
        &store,
        vec![AuthoritativeRecordV1::Commitment(first.clone())],
        vec![],
    )
    .await;
    store.close().await.unwrap();

    let revision = revise(&first);
    let mut regenerated = revise(&first);
    regenerated.series_generation = 2;
    let mut another = first.clone();
    another.id = id(52_000);
    another.revision.identity = another.id;
    let revised = vec![RecordId::from(first.id)];
    // Storage keeps one chain per commitment, so history never holds a
    // revision that skips a version or a second revision of one version.
    let chain = dir.path().join("chain.db");
    rebuild(&base, &chain).await.unwrap();
    let store = open(&chain).await;
    append(
        &store,
        vec![AuthoritativeRecordV1::Commitment(revision.clone())],
        revised.clone(),
    )
    .await;
    let mut skipped = revise(&revision);
    skipped.revision.version = 4;
    let mut fork = revise(&first);
    fork.id = id(52_001);
    let tip = store.writer().audited_prefix().await.unwrap();
    for forged in [skipped, fork] {
        let records = vec![AuthoritativeRecordV1::Commitment(forged)];
        let refusal = try_append(&store, records, revised.clone()).await;
        assert!(matches!(
            refusal,
            Err(CommitFailure::DefinitelyRolledBack(_))
        ));
    }
    assert_eq!(store.writer().audited_prefix().await.unwrap(), tip);
    store.close().await.unwrap();
    for (case, forged, invalidations, field) in [
        // The engine refuses a new generation of an unchanged recurrence.
        (
            "generation",
            vec![regenerated],
            revised.clone(),
            Some("series_generation"),
        ),
        // A revision invalidates the revision it replaces.
        (
            "invalidations",
            vec![revision.clone()],
            vec![],
            Some("command_result.effects.invalidations"),
        ),
        // A commitment's commit holds only the engine's plan.
        ("records", vec![revision, another], revised, Some("records")),
    ] {
        // Each case forges a commit on a rebuilt copy of the base, so the
        // base itself replays.
        let copy = dir.path().join(format!("{case}.db"));
        rebuild(&base, &copy).await.unwrap();
        let store = open(&copy).await;
        let records = forged
            .into_iter()
            .map(AuthoritativeRecordV1::Commitment)
            .collect();
        append(&store, records, invalidations).await;
        store.close().await.unwrap();
        let refusal = rebuild(&copy, &dir.path().join(format!("{case}-rebuilt.db")))
            .await
            .unwrap_err();
        assert_eq!(refusal.class, ErrorClass::InvalidReference, "{case}");
        assert_eq!(refusal.field.as_ref().map(|f| f.as_str()), field, "{case}");
    }
}

// Replay refuses records that no engine checks yet.
#[test]
fn cur_025_replay_refuses_occurrence_matches_scenarios_and_forecast_runs() {
    let state = DomainState::new(AccountingIndex::empty(NativeHead {
        semantics_version: 1,
        checkpoint: Digest([0; 32]),
    }));
    let commit = |records| DomainCommitV1 {
        seq: CommitSeq(1),
        previous_digest: state.domain_digest(),
        records,
        decisions: vec![],
        native_head_after: state.accounting().unwrap().prefix.native_head.clone(),
        command_result: CommandResultV1 {
            command_id: id::<CommandId>(80_000),
            digest: Digest([27; 32]),
            state: CommandState::Committed,
            commit: Some(CommitSeq(1)),
            effects: EffectsV1 {
                records: vec![],
                accounts: vec![],
                amounts: vec![],
                invalidations: vec![],
            },
            health: vec![],
        },
        digest: Digest([28; 32]),
    };
    currents_domain::ReplayEngine::apply(&mut state.clone(), &commit(vec![])).unwrap();
    let unchecked = fixtures().into_iter().filter(|record| {
        matches!(
            record,
            AuthoritativeRecordV1::OccurrenceMatch(_)
                | AuthoritativeRecordV1::Scenario(_)
                | AuthoritativeRecordV1::ForecastRun(_)
        )
    });
    let mut refused = 0;
    for record in unchecked {
        let refusal =
            currents_domain::ReplayEngine::apply(&mut state.clone(), &commit(vec![record]));
        assert_eq!(refusal.unwrap_err().class, ErrorClass::UnsupportedVersion);
        refused += 1;
    }
    assert_eq!(refused, 3);
}

// The service restores a calendar from the timezone bytes its history
// retains, so a planning route or forecast never reads an installed timezone
// database.
#[tokio::test]
async fn cur_025_service_restores_calendars_from_retained_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("calendars.db");
    let Seeded {
        f,
        calendar,
        unit,
        account,
        ..
    } = seeded(&path).await;
    let service = f.reopen().await;
    let retained = calendar.calendar_data();
    // Before recovery the service has no verified prefix to read at.
    let unrecovered = service.retained_calendar(&retained).await.err().unwrap();
    assert_eq!(unrecovered.class, ErrorClass::ResultUnknown);
    support::recover_service(&service).await;

    let restored = service.retained_calendar(&retained).await.unwrap();
    assert_eq!(restored.calendar_data(), retained);
    let c = commitment(&retained, unit, account);
    assert_eq!(
        restored.expand(&c, c.start.0, 3).unwrap(),
        calendar.expand(&c, c.start.0, 3).unwrap()
    );

    // The history retains no bytes for this zone.
    let (zone, tzif) = jiff_tzdb::get("Europe/London").unwrap();
    let absent = CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif)
        .unwrap()
        .calendar_data();
    let refusal = service.retained_calendar(&absent).await.err().unwrap();
    assert_eq!(refusal.class, ErrorClass::InvalidReference);
    assert_eq!(
        refusal.field.as_ref().map(|f| f.as_str()),
        Some("timezone_data")
    );
    // Refusals leave the service healthy and the retained calendar readable.
    assert_eq!(service.replay_health().unwrap(), Health::Healthy);
    assert!(service.retained_calendar(&retained).await.is_ok());
    service.close().await.unwrap();
}

// The production planner plans a commitment with `CommitmentEngine` and the
// calendar the service restores from the bytes its history retains. A
// revision names the accounts of the revision it replaces. Amounts hold no
// trailing zeros, so a commitment written with them must still replay.
#[tokio::test]
async fn cur_025_set_commitment_route() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("route.db");
    let Seeded {
        mut f,
        calendar,
        unit,
        account,
        ..
    } = seeded(&path).await;
    f.planner = Arc::new(DomainPlanner);
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    let amount =
        |coefficient| PlanningAmountsV1::Nominal(Money::new(coefficient, 2, unit).unwrap());
    let mut first = commitment(&calendar.calendar_data(), unit, account);
    first.amounts = amount(110);
    first.legs[0].amounts = first.amounts.clone();
    // The revision moves the leg to the catalog's other account.
    let other = f
        .state()
        .records()
        .of::<AccountComponentV1>()
        .map(|a| a.account_id)
        .find(|a| *a != account)
        .unwrap();
    let mut second = revise(&first);
    second.amounts = amount(250);
    second.legs[0].amounts = second.amounts.clone();
    second.legs[0].account_id = other;

    // The history retains no bytes for this snapshot's zone.
    let (zone, tzif) = jiff_tzdb::get("Europe/London").unwrap();
    let mut absent = first.clone();
    *absent.calendar_data = CalendarEngine::new(zone, jiff_tzdb::VERSION, tzif)
        .unwrap()
        .calendar_data();
    let mut body = f.body(61_000);
    body.expected_head = CommitSeq(2);
    body.operation = OperationV1::SetCommitment(absent);
    let refusal = f.service.preview(f.ctx(), body).await.unwrap_err();
    assert_eq!(refusal.class, ErrorClass::InvalidReference);
    assert_eq!(
        refusal.field.as_ref().map(|f| f.as_str()),
        Some("timezone_data")
    );

    // A replacement that changes neither the date nor the legs gets no
    // preview.
    let mut unchanged = first.clone();
    unchanged.exceptions = vec![replace(0, None, "Synthetic replacement of nothing")];
    let mut body = f.body(60_999);
    body.expected_head = CommitSeq(2);
    body.operation = OperationV1::SetCommitment(unchanged);
    let refusal = f.service.preview(f.ctx(), body).await.unwrap_err();
    assert_eq!(refusal.class, ErrorClass::InvalidReference);
    assert_eq!(
        refusal.field.as_ref().map(|f| f.as_str()),
        Some("exceptions.action")
    );

    let replaced = RecordId::from(first.id);
    let mut both = vec![account, other];
    both.sort();
    // The revision is a record of its own that invalidates the one it replaces.
    for (head, revision, accounts, invalidations) in [
        (2, first, vec![account], vec![]),
        (3, second, both, vec![replaced]),
    ] {
        let id = RecordId::from(revision.id);
        let mut body = f.body(61_000 + u128::from(head));
        body.expected_head = CommitSeq(head);
        body.operation = OperationV1::SetCommitment(revision);
        let preview = f.service.preview(f.ctx(), body.clone()).await.unwrap();
        assert_eq!(
            preview.effects,
            EffectsV1 {
                records: vec![id],
                accounts: accounts.clone(),
                amounts: vec![],
                invalidations,
            }
        );
        assert_eq!(
            preview.approval_scope,
            ApprovalScopeV1 {
                accounts,
                operation: DecisionKind::Planning,
            }
        );
        let result = f
            .service
            .submit(f.ctx(), body.clone(), f.approval(&body))
            .await
            .unwrap();
        assert_eq!(result.state, CommandState::Committed);
        assert_eq!(result.commit, Some(CommitSeq(head + 1)));
        // The service replayed the stored commitment before answering.
        assert_eq!(result.health, vec![Health::Healthy]);
    }
    f.service.close().await.unwrap();
    rebuild(&path, &dir.path().join("rebuilt.db"))
        .await
        .unwrap();
}
