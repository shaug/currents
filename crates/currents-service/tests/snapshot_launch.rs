//! C06 replay snapshots. A snapshot of the service's verified projection,
//! stored in the dataset's encrypted database and read back, decodes to the
//! state and audit trail full replay builds. A fixture records the state hash
//! of a fixed synthetic history at the current projector version, so a change
//! to derived state that keeps `PROJECTOR_VERSION` fails.
use currents_domain::audit_trail::AuditTrail;
use currents_protocol::OperationV1;
// The lifecycle support names the service crate this way.
use currents_service::{self as service_api, PROJECTOR_VERSION, SCHEMA_VERSION, SnapshotV1};
use currents_types::{
    associations::{
        AssociationRequestV1, AssociationRevisionV1, FacetAllocationModeV1,
        QuantifiedFacetAllocationV1,
    },
    evidence::{ObservationKind, RelationshipKind},
    ids::{CorrectionRevisionId, DatasetId, Digest, RecognitionId},
    ledger::{
        AccountClass, CorrectionChangeV1, CorrectionRequestV1, CorrectionV1, NormalSign,
        RecognitionCorrectionRevisionV1, ReinterpretationV1,
    },
    recognition::{AccountOriginV1, ActivityRequestV1, ControlRoleV1, InternalAccountV1},
    records::RevisionV1,
    state::DomainState,
};
use serde::{Deserialize, Serialize};

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::{KindMut, TermsMut};
#[path = "support/segments.rs"]
#[allow(dead_code)]
mod segments;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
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
