//! C06 replay snapshots. A snapshot of the service's verified projection,
//! stored in the dataset's encrypted database and read back, decodes to the
//! state and audit trail full replay builds. A fixture records the state hash
//! of a fixed synthetic history at the current projector version, so a change
//! to derived state that keeps `PROJECTOR_VERSION` fails. The service stores
//! a snapshot after the commit that takes the committed record count to
//! 10,000, and on a clean close when at least 1,000 records follow the last.
//! CUR-030: snapshot-plus-tail state equals full replay for the planning and
//! organization records of the every-variant history, and a host rebuild
//! compares the service's projection with full replay and keeps the replay.
use currents_accounting::AccountingAdapter;
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_domain::audit_trail::AuditTrail;
use currents_protocol::{
    ArchivePathV1, ArchiveRequestV1, MaintenanceRequestV1, MaintenanceResponseV1, OperationV1,
    PositionQueryV1, QueryOutputV1, QueryV1, RebuildReportV1, RebuildRequestV1, RequestContext,
    VerifyRequestV1,
};
// The lifecycle support names the service crate this way.
use currents_service::{
    self as service_api, ImportEvidence, PROJECTOR_VERSION, SCHEMA_VERSION, SnapshotV1,
};
use currents_storage::{CommitControl, PreparedCommit, UncheckedBasis};
use currents_types::{
    associations::{
        AssociationRequestV1, AssociationRevisionV1, FacetAllocationModeV1,
        QuantifiedFacetAllocationV1,
    },
    errors::{EngineError, ErrorClass, Health},
    evidence::{
        ImportContext, ImportFormat, ImportRowIds, ObservationKind, ParserProfile,
        RelationshipKind, SourceIdentityV1,
    },
    ids::{CommandId, CommitSeq, CorrectionRevisionId, DatasetId, Digest, RecognitionId},
    ledger::{
        AccountClass, CorrectionChangeV1, CorrectionRequestV1, CorrectionV1, FinancialLegV1,
        NormalSign, RecognitionCorrectionRevisionV1, ReinterpretationV1, UnitDefinition, UnitKind,
    },
    organization::{OrganizationKindV1, OrganizationRecordV1},
    queries::AccountScope,
    recognition::{AccountOriginV1, ActivityRequestV1, ControlRoleV1, InternalAccountV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{
        AccountingIntent, CommandResultV1, CommandState, DecisionPlan, EffectsV1, NoEffectV1,
    },
    state::DomainState,
    time::ReadBasis,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;
use std::sync::{Arc, atomic::Ordering::SeqCst};

#[path = "support/claims.rs"]
#[allow(dead_code)]
mod claims;
#[path = "support/every_variant.rs"]
#[allow(dead_code)]
mod every_variant;
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::{KindMut, TermsMut};
#[path = "support/generations.rs"]
#[allow(dead_code)]
mod generations;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
#[path = "../../currents-domain/tests/support/security_transfers.rs"]
#[allow(dead_code)]
mod security_transfers;
#[path = "support/segments.rs"]
#[allow(dead_code)]
mod segments;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
#[path = "../../currents-domain/tests/support/transfers.rs"]
#[allow(dead_code)]
mod transfer_fixtures;
use refusal::refuses;
use segments::{ACCOUNT_A, account, dated_draft, retained};
use support_financial::*;

const UNRESOLVED: u32 = 40;
const WAGES: u32 = 45;
/// The two CSV rows of -96 USD the duplicate association joins.
const ROWS: [(u32, &str); 2] = [(200, "2026-11-01"), (220, "2026-11-02")];

/// The posted adoption of CSV row `n` on `day`, against the expense account.
fn posted(n: u32, day: &str) -> ActivityRequestV1 {
    let mut request = fixture::posted(csv_binding(n), n + 100, 30);
    request.legs[0].leg.effective = fixture::date(day);
    request.legs[0].leg.posting = fixture::date(day);
    let terms = request.terms_mut();
    terms.bookkeeping_date = fixture::date(day);
    for p in &mut terms.postings {
        p.effective = fixture::date(day);
        p.posting = fixture::date(day);
    }
    request
}

/// A duplicate association of the two posted rows that keeps the second.
fn duplicate(first: &ActivityRequestV1, second: &ActivityRequestV1) -> OperationV1 {
    let survivor = second.event.legs[0];
    let recognition = |r: &ActivityRequestV1| r.terms().unwrap().recognition_id;
    OperationV1::AssociateLegs(AssociationRequestV1 {
        revision: AssociationRevisionV1 {
            id: fixture::id(9500),
            revision: RevisionV1::first(fixture::id(9500)),
            kind: RelationshipKind::Duplicate,
            legs: vec![first.event.legs[0], survivor],
            allocations: ROWS
                .iter()
                .map(|&(n, _)| QuantifiedFacetAllocationV1 {
                    source: csv_binding(n),
                    leg: survivor,
                    allocated: fixture::amount(-96),
                    mode: FacetAllocationModeV1::Corroborating,
                })
                .collect(),
            captured_allocations: vec![],
            recognitions: vec![recognition(second)],
            residuals: vec![],
            superseded_adoptions: vec![first.adoption_id],
            survivor: Some(survivor),
            retired_recognitions: vec![recognition(first)],
            interpretation: fixture::interpretation(),
            governing_policy: first.governing_policy.clone(),
        },
        events: vec![],
        legs: vec![],
        recognitions: vec![],
        remapping: vec![],
    })
}

/// The fixed synthetic history at `path`, replayed in full: a genesis that
/// retains a 1,200 USD deposit to account A, the deposit adopted against
/// unresolved equity and then corrected to wages, two imported CSV rows
/// adopted as posted, and a duplicate association of those two rows.
async fn history(path: &std::path::Path) -> support::Fixture {
    let day = "2026-11-03";
    let evidence = [RetainedEvidence {
        n: 3100,
        value: 1200,
        day,
        kind: ObservationKind::Movement,
        text: "Synthetic unexplained deposit to account A",
    }];
    let (mut f, _) = bootstrap_with_evidence(path, &evidence).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    let mut income = fixture::catalog();
    income.revision_id = fixture::id(WAGES + 2);
    income.catalog.component_id = fixture::id(WAGES + 1);
    income.catalog.account_id = account(WAGES);
    income.catalog.account_class = AccountClass::Income;
    income.catalog.normal_sign = NormalSign::Credit;
    income.catalog.display_name = "Synthetic wages".into();
    income.ownership.account_id = account(WAGES);
    income.origin = AccountOriginV1::Internal(InternalAccountV1 {
        role: ControlRoleV1::IncomeFlow,
        created_at: fixture::date("2026-01-01"),
    });
    submit(&mut f, 11_200, OperationV1::SetAccountCatalog(income)).await;
    let mut deposit = dated_draft(retained(3100, 1200), 3110, ACCOUNT_A, UNRESOLVED, day, day);
    deposit.movement_mut().unresolved_account = Some(account(UNRESOLVED));
    let original = deposit.terms().unwrap().recognition_id;
    let governing = deposit.governing_policy.clone();
    submit(&mut f, 53_200, OperationV1::AdoptActivity(deposit)).await;
    let mut replacement = f.state().records().find(original).unwrap().clone();
    replacement.id = fixture::id::<RecognitionId>(9300);
    for (posting, n) in replacement.postings.iter_mut().zip(9301..) {
        posting.id = fixture::id(n);
    }
    replacement.postings[1].account_id = account(WAGES);
    let revision: CorrectionRevisionId = fixture::id(9310);
    let correction = OperationV1::CorrectRecognition(CorrectionRequestV1 {
        revision,
        correction: CorrectionV1 {
            active_recognition: original,
            replacement: vec![replacement],
            remapping: vec![],
            reason: "The unexplained deposit is wages".into(),
        },
        change: CorrectionChangeV1::Reinterpretation(ReinterpretationV1 {
            governing_policy: governing,
            unresolved_account: None,
        }),
    });
    submit(&mut f, 53_210, correction).await;
    for (n, day) in ROWS {
        publish_csv(&mut f, n, "1", day).await;
    }
    let [first, second] = ROWS.map(|(n, day)| posted(n, day));
    submit(&mut f, 53_220, OperationV1::AdoptActivity(first.clone())).await;
    submit(&mut f, 53_221, OperationV1::AdoptActivity(second.clone())).await;
    submit(&mut f, 53_230, duplicate(&first, &second)).await;
    support::recover_service(&f.service).await;
    let records = f.state();
    let records = records.records();
    assert!(
        records
            .of::<RecognitionCorrectionRevisionV1>()
            .next()
            .is_some()
    );
    assert!(records.of::<AssociationRevisionV1>().next().is_some());
    f
}

/// The dataset every fixture's service opens.
fn dataset() -> DatasetId {
    support::id(1000)
}

/// Checks that `decoded` holds every field of `replayed`: the head, each
/// record and the commit that first wrote it, the invalidations and each
/// part of the accounting index, its steps included.
fn assert_same_state(decoded: &DomainState, replayed: &DomainState) {
    assert_eq!(
        (decoded.through(), decoded.domain_digest()),
        (replayed.through(), replayed.domain_digest())
    );
    assert_eq!(decoded.records(), replayed.records());
    for id in replayed
        .records()
        .keys()
        .chain(replayed.invalidated().keys())
    {
        assert_eq!(decoded.first_commit(*id), replayed.first_commit(*id));
    }
    assert_eq!(decoded.invalidated(), replayed.invalidated());
    let (index, expected) = (
        decoded.accounting().unwrap(),
        replayed.accounting().unwrap(),
    );
    assert_eq!(index.prefix, expected.prefix);
    assert_eq!(index.calendar_declared, expected.calendar_declared);
    assert_eq!(index.units, expected.units);
    assert_eq!(index.accounts, expected.accounts);
    assert_eq!(index.recognitions, expected.recognitions);
    assert_eq!(index.reversed, expected.reversed);
    assert_eq!(index.lineages, expected.lineages);
    assert_eq!(index.steps.len(), expected.steps.len());
    for (step, expected) in index.steps.iter().zip(&expected.steps) {
        assert_eq!(step.prior, expected.prior);
        assert_eq!(step.calendar, expected.calendar);
        assert_eq!(step.units, expected.units);
        assert_eq!(step.accounts, expected.accounts);
        assert_eq!(step.recognitions, expected.recognitions);
        assert_eq!(step.reversed, expected.reversed);
        assert_eq!(step.lineages, expected.lineages);
    }
}

#[tokio::test]
async fn decoded_snapshot_equals_full_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("snapshot.db");
    let f = history(&path).await;
    let (state, trail) = f.service.verified_projection_and_trail().unwrap();
    assert!(!state.records().is_empty());
    let snapshot = SnapshotV1::of(dataset(), &state, &trail).unwrap();
    assert_eq!(
        (snapshot.through, snapshot.prefix_digest),
        (state.through(), state.domain_digest())
    );
    assert_eq!(
        (snapshot.schema_version, snapshot.projector_version),
        (SCHEMA_VERSION, PROJECTOR_VERSION)
    );
    assert!(snapshot.basis.is_empty());
    let bytes = snapshot.encode().unwrap();

    // The store holds the bytes as they are and returns them unchanged.
    f.service.close().await.unwrap();
    let store = open(&path).await;
    store
        .writer()
        .write_snapshot(snapshot.through, &bytes)
        .await
        .unwrap();
    let stored = store.writer().read_snapshot().await.unwrap();
    store.close().await.unwrap();
    assert_eq!(stored, Some((snapshot.through, bytes.clone())));

    let decoded = SnapshotV1::decode(&stored.unwrap().1).unwrap();
    assert_eq!(decoded.dataset_id, dataset());
    assert_eq!(decoded.state_hash, snapshot.state_hash);
    let (restored, restored_trail): (DomainState, AuditTrail) = decoded.restore().unwrap();
    assert_eq!(restored_trail, trail);
    assert_same_state(&restored, &state);
    let again = SnapshotV1::of(dataset(), &restored, &restored_trail).unwrap();
    assert_eq!(again.state_hash, snapshot.state_hash);
    assert_eq!(again.encode().unwrap(), bytes);
}

/// The recorded state hash of the fixed history.
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Recorded {
    projector_version: u32,
    schema_version: u32,
    state_hash: Digest,
}

#[tokio::test]
async fn projector_version_guard() {
    let dir = tempfile::tempdir().unwrap();
    let f = history(&dir.path().join("guard.db")).await;
    let (state, trail) = f.service.verified_projection_and_trail().unwrap();
    let actual = Recorded {
        projector_version: PROJECTOR_VERSION,
        schema_version: SCHEMA_VERSION,
        state_hash: SnapshotV1::of(dataset(), &state, &trail)
            .unwrap()
            .state_hash,
    };
    // An explicit output path records the hash again for review. It never
    // skips the comparison with the committed fixture.
    if let Some(path) = std::env::var_os("CURRENTS_SNAPSHOT_GUARD_OUTPUT") {
        let text = serde_json::to_string_pretty(&actual).unwrap();
        std::fs::write(path, format!("{text}\n")).unwrap();
    }
    let recorded: Recorded = serde_json::from_str(include_str!(
        "../../../fixtures/replay/snapshots/projector.json"
    ))
    .unwrap();
    assert_eq!(
        actual, recorded,
        "derived state changed: raise PROJECTOR_VERSION and record the fixture again"
    );
    f.service.close().await.unwrap();
}

/// A synthetic CSV of `rows` rows as the import of receipt `receipt`, each
/// row's observation, product and facet the next three IDs.
fn rows(receipt: u32, rows: u32) -> ImportEvidence {
    let mut csv = String::from("original_id,amount,unit,effective,description\n");
    for i in 0..rows {
        csv.push_str(&format!(
            "synthetic-{receipt}-{i},-96,USD,2026-11-01,synthetic row\n"
        ));
    }
    let context = ImportContext {
        receipt_id: fixture::id(receipt),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: fixture::id(102),
            device_id: None,
        },
        captured_at: serde_json::from_str("\"2026-11-01T12:00:00Z\"").unwrap(),
        received_at: serde_json::from_str("\"2026-11-02T12:00:00Z\"").unwrap(),
        coverage: vec![],
        row_ids: (0..rows)
            .map(|i| ImportRowIds {
                observation: fixture::id(receipt + 1 + 3 * i),
                product: fixture::id(receipt + 2 + 3 * i),
                facet: fixture::id(receipt + 3 + 3 * i),
            })
            .collect(),
    };
    let profile = ParserProfile {
        format: ImportFormat::SyntheticCsv,
        parser_version: "1".into(),
        unit: UnitDefinition {
            id: fixture::id(1),
            exponent: 2,
            native_code: "USD".into(),
            kind: UnitKind::Currency,
        },
    };
    let input = BoundedEvidence::new("synthetic.csv", csv.into_bytes(), context).unwrap();
    ImportEvidence::new(FileParser::parse(input, profile).unwrap()).unwrap()
}

/// Publishes an import of `rows` CSV rows from receipt `receipt` and adds
/// the records and decisions its commit holds to `count`: the decision's
/// records (each row's observation and product, and the receipt), the
/// manifest and the decision. Returns the commit.
async fn import(f: &mut support::Fixture, receipt: u32, rows: u32, count: &mut usize) -> CommitSeq {
    let result = submit_import(f, u128::from(receipt), self::rows(receipt, rows)).await;
    assert_eq!(result.state, CommandState::Committed);
    let adopted = 2 * rows as usize + 1;
    assert_eq!(result.effects.records.len(), adopted);
    *count += adopted + 2;
    result.commit.unwrap()
}

/// The records genesis writes: the dataset, its policy, date conversion
/// policy and unit catalog, and the manifest. It holds no decision.
fn genesis(f: &support::Fixture) -> usize {
    let count = f.state().records().len();
    assert_eq!(count, 5);
    count
}

/// The stored snapshot's `through` and the snapshot its bytes decode to,
/// read from the closed store at `path`.
async fn stored(path: &std::path::Path) -> Option<(CommitSeq, SnapshotV1)> {
    let store = open(path).await;
    let stored = store.writer().read_snapshot().await.unwrap();
    store.close().await.unwrap();
    stored.map(|(through, bytes)| (through, SnapshotV1::decode(&bytes).unwrap()))
}

#[tokio::test]
async fn snapshot_at_ten_thousand_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ten-thousand.db");
    let (mut f, _) = bootstrap(&path).await;
    let mut count = genesis(&f);
    // Three imports take the count to exactly 10,000; the first two leave
    // it below.
    for (receipt, rows) in [(100_000, 1664), (200_000, 1664)] {
        import(&mut f, receipt, rows, &mut count).await;
        assert!(count < 10_000);
        assert_eq!(f.service.snapshot_through().await.unwrap(), None);
    }
    let crossing = import(&mut f, 300_000, 1665, &mut count).await;
    assert_eq!(count, 10_000);
    assert_eq!(f.service.snapshot_through().await.unwrap(), Some(crossing));
    // Exactly 1,000 more records cross no multiple of 10,000.
    import(&mut f, 400_000, 248, &mut count).await;
    let tip = import(&mut f, 500_000, 249, &mut count).await;
    assert_eq!(count, 11_000);
    assert_eq!(f.service.snapshot_through().await.unwrap(), Some(crossing));
    f.service.close().await.unwrap();
    let (through, snapshot) = stored(&path).await.unwrap();
    assert_eq!((through, snapshot.through), (tip, tip));
    assert_eq!(snapshot.dataset_id, dataset());
}

#[tokio::test]
async fn close_snapshot_threshold() {
    let dir = tempfile::tempdir().unwrap();
    // After the genesis records, two imports reach 999 and one reaches
    // 1,000.
    let below = dir.path().join("999.db");
    let (mut f, _) = bootstrap(&below).await;
    let mut count = genesis(&f);
    import(&mut f, 100_000, 247, &mut count).await;
    import(&mut f, 200_000, 247, &mut count).await;
    assert_eq!(count, 999);
    f.service.close().await.unwrap();
    assert!(stored(&below).await.is_none());

    let at = dir.path().join("1000.db");
    let (mut f, _) = bootstrap(&at).await;
    let mut count = genesis(&f);
    let tip = import(&mut f, 100_000, 496, &mut count).await;
    assert_eq!(count, 1_000);
    assert_eq!(f.service.snapshot_through().await.unwrap(), None);
    f.service.close().await.unwrap();
    let (through, snapshot) = stored(&at).await.unwrap();
    assert_eq!((through, snapshot.through), (tip, tip));
}

/// The CSV row the snapshot tests adopt after their snapshot.
const LATE: (u32, &str) = (240, "2026-11-04");

/// The fixed synthetic history at `path` with a snapshot at its end, then
/// one more CSV row imported and adopted after it, and the service closed.
/// Returns the fixture, the snapshot's `through` and the adoption's result.
async fn snapshot_partway(
    path: &std::path::Path,
) -> (support::Fixture, CommitSeq, CommandResultV1) {
    let mut f = history(path).await;
    let through = snapshot_now(&f).await;
    let (n, day) = LATE;
    publish_csv(&mut f, n, "1", day).await;
    let adopted = submit(&mut f, 53_240, OperationV1::AdoptActivity(posted(n, day))).await;
    assert_eq!(adopted.state, CommandState::Committed);
    f.service.close().await.unwrap();
    (f, through, adopted)
}

/// Stores a snapshot of the service's verified projection now and returns
/// its `through`.
async fn snapshot_now(f: &support::Fixture) -> CommitSeq {
    f.service.store_snapshot().await.unwrap();
    let through = f.state().through();
    assert_eq!(f.service.snapshot_through().await.unwrap(), Some(through));
    through
}

/// Closes the fixture's service and opens a new one on the same file by
/// full replay. Returns the replayed state.
async fn replay_in_full(f: &mut support::Fixture) -> DomainState {
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    f.state()
}

#[tokio::test]
async fn snapshot_launch_equals_full_replay() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, through, _) = snapshot_partway(&dir.path().join("equal.db")).await;
    let launched;
    (f.service, launched) = f.launch().await.unwrap();
    assert_eq!(launched, Some(through));
    let (state, trail) = f.service.verified_projection_and_trail().unwrap();
    assert!(state.through().0 > through.0);
    let replayed = replay_in_full(&mut f).await;
    let (_, replayed_trail) = f.service.verified_projection_and_trail().unwrap();
    assert_same_state(&state, &replayed);
    assert_eq!(trail, replayed_trail);
    f.service.close().await.unwrap();
}

/// The service's processed head, a position query on the wages component
/// and the result of the command with `id` and `digest`.
async fn answers(
    f: &support::Fixture,
    adopted: &CommandResultV1,
) -> (CommitSeq, QueryOutputV1, CommandResultV1) {
    let head = f.state().through();
    let query = QueryV1::QueryPosition(PositionQueryV1 {
        basis: ReadBasis {
            effective_scope: serde_json::from_value(serde_json::json!(
                {"start": null, "end": "2026-11-15", "basis": "Effective"}
            ))
            .unwrap(),
            ..f.basis(head)
        },
        scope: AccountScope {
            accounts: vec![],
            components: vec![fixture::id(WAGES + 1)],
        },
    });
    let response = f.service.query(f.ctx(), query).await.unwrap();
    assert!(matches!(response.output, QueryOutputV1::Position(_)));
    let result = f
        .service
        .command_result(f.ctx(), adopted.command_id, adopted.digest)
        .await
        .unwrap();
    (response.processed_head, response.output, result)
}

#[tokio::test]
async fn snapshot_launch_answers_like_full_replay() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, through, adopted) = snapshot_partway(&dir.path().join("answers.db")).await;
    f.host.every_record.store(true, SeqCst);
    let launched;
    (f.service, launched) = f.launch().await.unwrap();
    assert_eq!(launched, Some(through));
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    let from_snapshot = answers(&f, &adopted).await;
    assert_eq!(from_snapshot.0, adopted.commit.unwrap());
    assert_eq!(from_snapshot.2.state, CommandState::Committed);
    replay_in_full(&mut f).await;
    assert_eq!(answers(&f, &adopted).await, from_snapshot);
    f.service.close().await.unwrap();
}

/// A small history at `path`: genesis, the monetary template and an
/// imported CSV row, a snapshot there, and the row adopted after it, with
/// the service closed. Returns the fixture, the snapshot's `through` and
/// the state at the tip.
async fn small(path: &std::path::Path) -> (support::Fixture, CommitSeq, DomainState) {
    let (mut f, _) = bootstrap(path).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    let (n, day) = ROWS[0];
    publish_csv(&mut f, n, "1", day).await;
    let through = snapshot_now(&f).await;
    submit(&mut f, 53_220, OperationV1::AdoptActivity(posted(n, day))).await;
    let tip = f.state();
    f.service.close().await.unwrap();
    (f, through, tip)
}

/// The files of the closed store at `path`, by name suffix.
fn files(path: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    ["", "-wal", "-shm"]
        .into_iter()
        .filter_map(|suffix| {
            let bytes = std::fs::read(format!("{}{suffix}", path.display())).ok()?;
            Some((suffix.to_owned(), bytes))
        })
        .collect()
}

/// Puts the closed store at `path` back to `saved`.
fn restore(path: &std::path::Path, saved: &[(String, Vec<u8>)]) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
    for (suffix, bytes) in saved {
        std::fs::write(format!("{}{suffix}", path.display()), bytes).unwrap();
    }
}

/// Replaces the stored snapshot of the closed store at `path` with the one
/// `change` makes of it.
async fn rewrite(path: &std::path::Path, change: impl FnOnce(&mut SnapshotV1)) {
    let (_, mut snapshot) = stored(path).await.unwrap();
    change(&mut snapshot);
    let store = open(path).await;
    store
        .writer()
        .write_snapshot(snapshot.through, &snapshot.encode().unwrap())
        .await
        .unwrap();
    store.close().await.unwrap();
}

/// A change to a stored snapshot.
type Change = Box<dyn FnOnce(&mut SnapshotV1)>;

#[tokio::test]
async fn discarded_snapshot_falls_back_to_full_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("discarded.db");
    let (mut f, _, tip) = small(&path).await;
    let saved = files(&path);
    let undecodable = b"not a replay state".to_vec();
    let cases: [(&str, Change); 6] = [
        ("dataset", Box::new(|s| s.dataset_id = support::id(1001))),
        ("schema", Box::new(|s| s.schema_version += 1)),
        ("projector", Box::new(|s| s.projector_version += 1)),
        (
            "prefix digest",
            Box::new(|s| s.prefix_digest = Digest([7; 32])),
        ),
        (
            "one byte",
            Box::new(|s| *s.replay_state.last_mut().unwrap() ^= 1),
        ),
        (
            "undecodable",
            Box::new(move |s| {
                s.state_hash = Digest(Sha256::digest(&undecodable).into());
                s.replay_state = undecodable;
            }),
        ),
    ];
    for (case, change) in cases {
        restore(&path, &saved);
        rewrite(&path, change).await;
        let launched;
        (f.service, launched) = f.launch().await.unwrap();
        assert_eq!(launched, None, "{case}");
        assert_eq!(
            f.service.replay_health().unwrap(),
            Health::Healthy,
            "{case}"
        );
        assert_same_state(&f.state(), &tip);
        f.service.close().await.unwrap();
    }
}

/// The error a launch of the fixture's store ends in.
async fn launch_error(f: &support::Fixture) -> EngineError {
    match f.launch().await {
        Ok(_) => panic!("the launch succeeded"),
        Err(e) => e,
    }
}

#[tokio::test]
async fn snapshot_past_tip_fails_launch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("past-tip.db");
    let (f, _, tip) = small(&path).await;
    rewrite(&path, |s| s.through = CommitSeq(tip.through().0 + 1)).await;
    let failed = launch_error(&f).await;
    assert_eq!(failed.class, ErrorClass::IntegrityFailure);
}

/// A commit after `tip` that replay refuses: a note that targets no leg.
fn targetless_note(tip: &DomainState) -> PreparedCommit {
    let note = OrganizationRecordV1 {
        id: fixture::id(56_005),
        revision: RevisionV1::first(fixture::id(56_005)),
        kind: OrganizationKindV1::Note { targets: vec![] },
        text: "Synthetic note".into(),
    };
    let plan = DecisionPlan {
        records: vec![AuthoritativeRecordV1::Organization(note.clone())],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Synthetic organization".into(),
        }),
    };
    PreparedCommit {
        evidence: vec![],
        result: CommandResultV1 {
            command_id: fixture::id::<CommandId>(56_006),
            digest: Digest([72; 32]),
            state: CommandState::Committed,
            commit: None,
            effects: EffectsV1 {
                records: vec![note.id.into()],
                accounts: vec![],
                amounts: vec![],
                invalidations: vec![],
            },
            health: vec![],
            rule_runs: vec![],
        },
        frozen_batch: AccountingAdapter::freeze(&plan.accounting, tip).unwrap(),
        decision_plan: plan,
        prior_head: tip.through(),
        decisions: vec![],
        manifest_id: fixture::id(56_007),
        control: Arc::new(CommitControl::default()),
    }
}

/// Damages the link from the commit after `through` to the one before it
/// in the closed store at `path`.
async fn damage_link(path: &std::path::Path, after: CommitSeq) {
    let pool = currents_cipher::open_pool(path, DatasetKey::new([0x10; 32]), CipherProfileV1, 1)
        .await
        .unwrap();
    let triggers: Vec<(String, String)> = sqlx::query_as(
        "SELECT name,sql FROM sqlite_schema WHERE type='trigger' AND tbl_name='currents_commits'",
    )
    .fetch_all(pool.pool())
    .await
    .unwrap();
    for (name, _) in &triggers {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP TRIGGER \"{name}\"")))
            .execute(pool.pool())
            .await
            .unwrap();
    }
    let changed = sqlx::query("UPDATE currents_commits SET previous_digest=? WHERE seq=?")
        .bind([7u8; 32].as_slice())
        .bind(i64::try_from(after.0 + 1).unwrap())
        .execute(pool.pool())
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    for (_, sql) in triggers {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(pool.pool())
            .await
            .unwrap();
    }
    pool.close().await;
}

#[tokio::test]
async fn damaged_tail_fails_launch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("damaged.db");
    let (f, through, tip) = small(&path).await;
    let saved = files(&path);

    // A tail commit that fails replay's checks.
    let store = open(&path).await;
    store
        .writer()
        .commit(UncheckedBasis(&tip), targetless_note(&tip))
        .await
        .unwrap();
    store.close().await.unwrap();
    let failed = launch_error(&f).await;
    assert_eq!(failed.class, ErrorClass::IntegrityFailure);

    // A tail commit whose chain link is damaged. The store opens, and the
    // launch fails.
    restore(&path, &saved);
    damage_link(&path, through).await;
    open(&path).await.close().await.unwrap();
    let failed = launch_error(&f).await;
    assert_eq!(failed.class, ErrorClass::IntegrityFailure);
}

/// Changes the path of one native ledger account in the closed store at
/// `path`, so the native ledger no longer matches the history.
async fn damage_native(path: &std::path::Path) {
    let pool = currents_cipher::open_pool(path, DatasetKey::new([0x10; 32]), CipherProfileV1, 1)
        .await
        .unwrap();
    let triggers: Vec<(String, String)> = sqlx::query_as(
        "SELECT name,sql FROM sqlite_schema WHERE type='trigger' AND tbl_name='accounts'",
    )
    .fetch_all(pool.pool())
    .await
    .unwrap();
    for (name, _) in &triggers {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP TRIGGER \"{name}\"")))
            .execute(pool.pool())
            .await
            .unwrap();
    }
    let changed = sqlx::query(
        "UPDATE accounts SET path='Assets:synthetic-damage' \
         WHERE handle=(SELECT min(handle) FROM accounts)",
    )
    .execute(pool.pool())
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    for (_, sql) in triggers {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(pool.pool())
            .await
            .unwrap();
    }
    pool.close().await;
}

/// A new empty encrypted shadow named `name` in `dir`.
async fn shadow(dir: &std::path::Path, name: &str) -> currents_storage::EncryptedStore {
    currents_storage::EncryptedStore::open(
        &dir.join(name),
        DatasetKey::new([0x55; 32]),
        CipherProfileV1,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn full_replay_keeps_whole_history_audits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audited.db");
    let (f, _, _) = small(&path).await;
    let saved = files(&path);
    for case in ["commit before the tip", "native ledger row"] {
        restore(&path, &saved);
        if case == "native ledger row" {
            damage_native(&path).await;
        } else {
            damage_link(&path, CommitSeq(1)).await;
        }
        let store = open(&path).await;
        let rebuilt = service_api::ReplayCoordinator::rebuild(
            store.history(),
            shadow(dir.path(), &format!("rebuilt-{}.db", case.len())).await,
        )
        .await;
        assert_eq!(
            rebuilt.unwrap_err().class,
            ErrorClass::IntegrityFailure,
            "{case}"
        );
        f.host.reconnect();
        let service = service_api::Service::new(
            store,
            dataset(),
            support::id(999),
            service_api::ServiceProfile::Synthetic,
            f.host.clone(),
            f.planner.clone(),
            f.clock.clone(),
        )
        .await
        .unwrap();
        let recovered = service
            .recover_into(shadow(dir.path(), &format!("recovered-{}.db", case.len())).await)
            .await;
        assert_eq!(
            recovered.unwrap_err().class,
            ErrorClass::IntegrityFailure,
            "{case}"
        );
        service.close().await.unwrap();
    }
}

/// The planning and organization record kinds the every-variant history
/// commits after its loan family.
const PLANNING_AND_ORGANIZATION: [&str; 7] = [
    "Commitment",
    "OccurrenceMatch",
    "ForecastAssumption",
    "ForecastRun",
    "Organization",
    "RuleDefinition",
    "RuleGrant",
];

/// The kinds of the records `state` holds.
fn kinds(state: &DomainState) -> BTreeSet<&'static str> {
    state
        .records()
        .values()
        .map(AuthoritativeRecordV1::kind)
        .collect()
}

/// The service's verified projection, its audit trail and its snapshot's
/// state hash.
fn projection(f: &support::Fixture) -> (DomainState, AuditTrail, Digest) {
    let (state, trail) = f.service.verified_projection_and_trail().unwrap();
    let hash = SnapshotV1::of(dataset(), &state, &trail)
        .unwrap()
        .state_hash;
    (state, trail, hash)
}

/// Closes the fixture's service, opens a new one on the same file by full
/// replay and returns the replay's report.
async fn full_replay(f: &mut support::Fixture) -> currents_storage::ReplayReport {
    f.service.close().await.unwrap();
    f.service = f.reopen().await;
    let dir = tempfile::tempdir().unwrap();
    let destination = shadow(dir.path(), "replay.db").await;
    f.service.recover_into(destination).await.unwrap()
}

/// The posting and domain hashes of the whole history of the closed store
/// at `path`.
async fn audited(path: &std::path::Path) -> (Digest, Digest) {
    let store = open(path).await;
    let audit = store.history().audit_report().await.unwrap();
    store.close().await.unwrap();
    (audit.posting_hash, audit.domain_hash)
}

#[tokio::test]
async fn cur_030_1() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("every-variant.db");
    let mut h = every_variant::EveryVariant::through_loan(&path).await;
    let through = snapshot_now(&h.f).await;
    h.after_loan().await;
    let mut f = h.f;
    f.service.close().await.unwrap();
    let (_, snapshot) = stored(&path).await.unwrap();
    let (before, _) = snapshot.restore().unwrap();
    assert!(kinds(&before).is_disjoint(&BTreeSet::from(PLANNING_AND_ORGANIZATION)));

    // The commits after the snapshot hold every planning and organization
    // kind.
    let launched;
    (f.service, launched) = f.launch().await.unwrap();
    assert_eq!(launched, Some(through));
    let from_tail = projection(&f);
    let found = kinds(&from_tail.0);
    for kind in PLANNING_AND_ORGANIZATION {
        assert!(found.contains(kind), "{kind}");
    }

    // A snapshot at the tip holds those records itself.
    let tip = snapshot_now(&f).await;
    f.service.close().await.unwrap();
    let launched;
    (f.service, launched) = f.launch().await.unwrap();
    assert_eq!(launched, Some(tip));
    let from_tip = projection(&f);

    let report = full_replay(&mut f).await;
    let replayed = projection(&f);
    for (case, launched) in [("tail", from_tail), ("tip", from_tip)] {
        assert_same_state(&launched.0, &replayed.0);
        assert_eq!(launched.1, replayed.1, "{case}");
        assert_eq!(launched.2, replayed.2, "{case}");
    }
    f.service.close().await.unwrap();
    assert_eq!(
        audited(&path).await,
        (report.posting_hash, report.domain_hash)
    );
}

/// A rebuild of the fixtures' dataset.
fn rebuild() -> MaintenanceRequestV1 {
    MaintenanceRequestV1::Rebuild(RebuildRequestV1 {
        dataset_id: dataset(),
    })
}

/// The report in a maintenance answer, or the refusal.
fn answered(response: MaintenanceResponseV1) -> Result<RebuildReportV1, EngineError> {
    match response {
        MaintenanceResponseV1::Rebuilt(report) => Ok(report),
        MaintenanceResponseV1::Archive(report) => panic!("an archive report: {report:?}"),
        MaintenanceResponseV1::Error(error) => Err(error),
    }
}

/// The answer to `request` without a recovery key.
async fn maintain(
    f: &support::Fixture,
    request: MaintenanceRequestV1,
) -> Result<RebuildReportV1, EngineError> {
    answered(f.service.maintain(f.ctx(), request, None).await)
}

/// The stored snapshot's `through` and bytes in the closed store at `path`.
async fn stored_bytes(path: &std::path::Path) -> Option<(CommitSeq, Vec<u8>)> {
    let store = open(path).await;
    let stored = store.writer().read_snapshot().await.unwrap();
    store.close().await.unwrap();
    stored
}

#[tokio::test]
async fn cur_030_3_matched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("matched.db");
    let (mut f, through, tip) = small(&path).await;
    let before = stored_bytes(&path).await;
    let launched;
    (f.service, launched) = f.launch().await.unwrap();
    assert_eq!(launched, Some(through));
    let report = maintain(&f, rebuild()).await.unwrap();
    assert_eq!(
        (report.dataset_id, report.through),
        (dataset(), tip.through())
    );
    assert_eq!(report.prior_state_hash, Some(report.state_hash));
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    assert_eq!(f.state().through(), tip.through());
    f.service.close().await.unwrap();
    assert_eq!(stored_bytes(&path).await, before);
    assert_eq!(
        audited(&path).await,
        (report.journal_hash, report.domain_hash)
    );
}

/// Changes, in `snapshot`'s replay state, the record whose ID is `id` with
/// `change`, and recomputes the state hash, so a launch accepts it.
fn change_record(
    snapshot: &mut SnapshotV1,
    id: serde_json::Value,
    change: impl FnOnce(&mut serde_json::Value),
) {
    let (length, rest) = snapshot.replay_state.split_first_chunk::<8>().unwrap();
    let (state, trail) = rest.split_at(usize::try_from(u64::from_be_bytes(*length)).unwrap());
    let (version, json) = state.split_at(4);
    let mut value: serde_json::Value = serde_json::from_slice(json).unwrap();
    let record = (value["records"].as_object_mut().unwrap().values_mut())
        .find(|record| record["value"]["id"] == id)
        .unwrap();
    change(record);
    let mut state = version.to_vec();
    serde_json::to_writer(&mut state, &value).unwrap();
    let mut replay_state = (state.len() as u64).to_be_bytes().to_vec();
    replay_state.extend_from_slice(&state);
    replay_state.extend_from_slice(trail);
    snapshot.state_hash = Digest(Sha256::digest(&replay_state).into());
    snapshot.replay_state = replay_state;
}

/// A position query on account A at the service's head.
async fn account_a(f: &support::Fixture) -> QueryOutputV1 {
    let query = QueryV1::QueryPosition(PositionQueryV1 {
        basis: ReadBasis {
            effective_scope: serde_json::from_value(serde_json::json!(
                {"start": null, "end": "2026-11-15", "basis": "Effective"}
            ))
            .unwrap(),
            ..f.basis(f.state().through())
        },
        scope: AccountScope {
            accounts: vec![account(ACCOUNT_A)],
            components: vec![],
        },
    });
    f.service.query(f.ctx(), query).await.unwrap().output
}

/// Waits until the service's held recovery reaches a checkpoint.
async fn wait_held(service: &service_api::Service) {
    for _ in 0..6_000 {
        if service.recovery_held() > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the rebuild never reached a checkpoint");
}

#[tokio::test]
async fn cur_030_3_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mismatch.db");
    let (mut f, _, adopted) = snapshot_partway(&path).await;
    f.host.every_record.store(true, SeqCst);
    f.host.every_account.store(true, SeqCst);
    // A snapshot at the tip, so the launch checks no commit after it.
    (f.service, _) = f.launch().await.unwrap();
    let through = snapshot_now(&f).await;
    replay_in_full(&mut f).await;
    let full = projection(&f);
    let full_answers = (answers(&f, &adopted).await, account_a(&f).await);
    f.service.close().await.unwrap();

    // The snapshot moves the deposit to account A tenfold.
    let deposit = (full.0.records().of::<FinancialLegV1>())
        .find(|leg| leg.account_id == account(ACCOUNT_A) && leg.movement == fixture::amount(1200))
        .unwrap();
    let deposit = serde_json::to_value(deposit.id).unwrap();
    rewrite(&path, |s| {
        change_record(s, deposit, |r| {
            r["value"]["movement"] = serde_json::to_value(fixture::amount(12_000)).unwrap();
        });
    })
    .await;
    let launched;
    (f.service, launched) = f.launch().await.unwrap();
    assert_eq!(launched, Some(through));
    assert_ne!(account_a(&f).await, full_answers.1);

    // While the rebuild runs, the service holds no projection.
    f.service.hold_recovery(true);
    let (service, ctx) = (f.service.clone(), f.ctx());
    let running = tokio::spawn(async move { service.maintain(ctx, rebuild(), None).await });
    wait_held(&f.service).await;
    assert_eq!(
        f.service.replay_health().unwrap(),
        Health::RecoveryInProgress
    );
    refuses(f.service.verified_projection(), ErrorClass::IncompleteBasis);
    f.service.hold_recovery(false);
    let report = answered(running.await.unwrap()).unwrap();
    assert!(report.prior_state_hash.is_some());
    assert_ne!(report.prior_state_hash, Some(report.state_hash));
    assert_eq!(report.state_hash, full.2);
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    let rebuilt = (answers(&f, &adopted).await, account_a(&f).await);
    assert_eq!(rebuilt, full_answers);

    // The rebuild replaced the stored snapshot.
    f.service.close().await.unwrap();
    let launched;
    (f.service, launched) = f.launch().await.unwrap();
    assert_eq!(launched, Some(full.0.through()));
    let relaunched = projection(&f);
    assert_same_state(&relaunched.0, &full.0);
    assert_eq!((relaunched.1, relaunched.2), (full.1, full.2));
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_030_3_damaged_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("damaged-history.db");
    let (mut f, through, _) = small(&path).await;
    // The link from the second commit to the first, before the snapshot.
    assert!(through.0 > 2);
    damage_link(&path, CommitSeq(1)).await;
    let launched;
    (f.service, launched) = f.launch().await.unwrap();
    assert_eq!(launched, Some(through));
    refuses(maintain(&f, rebuild()).await, ErrorClass::IntegrityFailure);
    assert_eq!(f.service.replay_health().unwrap(), Health::IntegrityFailed);
    refuses(
        f.service.query(f.ctx(), f.query()).await,
        ErrorClass::IntegrityFailure,
    );
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_030_3_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("refusals.db");
    let (mut f, _, tip) = small(&path).await;
    (f.service, _) = f.launch().await.unwrap();

    // A held recovery would wait, so a rebuild for another dataset that
    // returns has replayed nothing.
    f.service.hold_recovery(true);
    let other = MaintenanceRequestV1::Rebuild(RebuildRequestV1 {
        dataset_id: support::id(1001),
    });
    refuses(maintain(&f, other).await, ErrorClass::Unauthorized);
    assert_eq!(f.service.recovery_held(), 0);
    assert_eq!(f.service.replay_health().unwrap(), Health::Healthy);
    f.service.hold_recovery(false);
    let report = maintain(&f, rebuild()).await.unwrap();
    assert_eq!(report.through, tip.through());

    // Export and verification need the recovery key.
    let files = || std::fs::read_dir(dir.path()).unwrap().count();
    let before = files();
    let archive = || ArchivePathV1::new(dir.path().join("full.archive").to_str().unwrap().into());
    let export = MaintenanceRequestV1::Export(ArchiveRequestV1 {
        basis: f.basis(tip.through()),
        destination: archive().unwrap(),
    });
    let verify = MaintenanceRequestV1::Verify(VerifyRequestV1 {
        archive: archive().unwrap(),
    });
    for request in [export, verify] {
        refuses(maintain(&f, request).await, ErrorClass::Locked);
    }
    assert_eq!(files(), before);

    // Every request checks the caller first, even one no key could answer.
    let backup = MaintenanceRequestV1::Backup(ArchiveRequestV1 {
        basis: f.basis(tip.through()),
        destination: archive().unwrap(),
    });
    for request in [backup, rebuild()] {
        let stranger = RequestContext {
            instance_id: support::id(998),
            ..f.ctx()
        };
        let answer = f.service.maintain(stranger, request, None).await;
        refuses(answered(answer), ErrorClass::Unauthorized);
    }

    f.service.close().await.unwrap();
    refuses(maintain(&f, rebuild()).await, ErrorClass::Locked);
}
