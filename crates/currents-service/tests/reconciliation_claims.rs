//! CUR-017 reconciliation claims through the encrypted writer and replay,
//! and the command routes that record, confirm and dispute them.
use currents_accounting::AccountingAdapter;
use currents_domain::correction::CorrectionEngine;
use currents_domain::reconciliation::ReconciliationEngine;
use currents_protocol::{CommandBodyV1, OperationV1, QueryOutputV1, QueryV1};
use currents_service as service_api;
use currents_storage::{CommitControl, CommitFailure, PreparedCommit, UncheckedBasis};
use currents_types::{
    associations::RelationshipSourceRowV1,
    errors::ErrorClass,
    evidence::{CoverageStatus, CoverageV1, ObservationKind},
    ids::{
        AccountId, CommandId, CommitSeq, DatasetId, DecisionId, Digest, RecognitionId, RecordId,
    },
    ledger::{CorrectionV1, DecisionKind},
    reconciliation::{
        ClaimApplicabilityV1, ClaimDispositionV1, ClaimQueryV1, ConfirmReconciliationV1,
        DisputeReconciliationV1, ReconciliationClaimV1, ReconciliationKindV1,
        ReconciliationRequestV1, ReconciliationStatus,
    },
    records::AuthoritativeRecordV1,
    results::{
        AccountingIntent, CommandResultV1, CommandState, DecisionPlan, EffectsV1, NoEffectV1,
    },
    state::DomainState,
    time::{Date, DateBasis, DateScope, ReadBasis, TemporalValue},
};
use std::path::Path;
use std::sync::Arc;

#[path = "../../currents-domain/tests/support/associations.rs"]
#[allow(dead_code)]
mod association_fixtures;
#[path = "support/claims.rs"]
mod claims;
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use refusal::{Refusal, refuses};
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::TermsMut;
#[path = "support/replay.rs"]
#[allow(dead_code)]
mod replay;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use replay::replay_through;
use support_financial::*;

const ACCOUNT_A: u32 = 10;
const EXPENSE: u32 = 30;
const DIGEST: Digest = Digest([71; 32]);

/// Account A holds a 96 USD purchase recognized on 2026-10-15 as
/// recognition R, which this returns.
async fn purchase_on_a(path: &Path) -> (support::Fixture, DomainState, RecognitionId) {
    let (mut f, _) = bootstrap(path).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, 200, "1", "2026-10-15").await;
    let mut request = fixture::posted(csv_binding(200), 300, EXPENSE);
    let day = fixture::date("2026-10-15");
    for item in &mut request.legs {
        item.leg.effective = day.clone();
        item.leg.posting = day.clone();
    }
    let terms = request.terms_mut();
    terms.bookkeeping_date = day.clone();
    for posting in &mut terms.postings {
        posting.effective = day.clone();
        posting.posting = day.clone();
    }
    let recognition = terms.recognition_id;
    submit(&mut f, 55_001, OperationV1::AdoptActivity(request)).await;
    let state = f.state();
    (f, state, recognition)
}

/// Claim `n`, `Proposed` on A over October by effective date, read at
/// `state`, with empty dependency lists.
fn claim(state: &DomainState, n: u32) -> ReconciliationClaimV1 {
    let fixtures: Vec<AuthoritativeRecordV1> =
        serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json")).unwrap();
    let Some(AuthoritativeRecordV1::ReconciliationClaim(mut claim)) = fixtures
        .into_iter()
        .find(|r| matches!(r, AuthoritativeRecordV1::ReconciliationClaim(_)))
    else {
        panic!("claim fixture missing");
    };
    let civil = |day: &str| {
        let TemporalValue::Date { civil, .. } = fixture::date(day) else {
            panic!("civil date")
        };
        Some(civil)
    };
    claim.id = fixture::id(n);
    claim.kind = ReconciliationKindV1::Activity;
    claim.basis.dataset_id = support::id::<DatasetId>(1000);
    claim.basis.through_commit = state.through();
    claim.scope = vec![fixture::id::<AccountId>(ACCOUNT_A)];
    claim.cutoffs = DateScope {
        start: civil("2026-10-01"),
        end: civil("2026-10-31"),
        basis: DateBasis::Effective,
    };
    claim.status = ReconciliationStatus::Proposed;
    claim
}

/// The plan that records `claims` with no accounting effect, as their owner
/// will.
fn claims_plan(claims: Vec<ReconciliationClaimV1>) -> DecisionPlan {
    DecisionPlan {
        records: claims
            .into_iter()
            .map(AuthoritativeRecordV1::ReconciliationClaim)
            .collect(),
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Synthetic reconciliation claims".into(),
        }),
    }
}

/// The commit input for `decision_plan` at `state`.
fn prepared(state: &DomainState, decision_plan: DecisionPlan, command: u32) -> PreparedCommit {
    let records = decision_plan
        .records
        .iter()
        .map(|r| {
            serde_json::from_value(serde_json::to_value(r).unwrap()["value"]["id"].clone()).unwrap()
        })
        .collect();
    PreparedCommit {
        evidence: vec![],
        result: CommandResultV1 {
            command_id: fixture::id::<CommandId>(command),
            digest: DIGEST,
            state: CommandState::Committed,
            commit: None,
            effects: EffectsV1 {
                records,
                accounts: vec![],
                amounts: vec![],
                invalidations: decision_plan.invalidations.clone(),
            },
            health: vec![],
            rule_runs: vec![],
        },
        frozen_batch: AccountingAdapter::freeze(&decision_plan.accounting, state).unwrap(),
        decision_plan,
        prior_head: state.through(),
        decisions: vec![],
        manifest_id: fixture::id(command + 1),
        control: Arc::new(CommitControl::default()),
    }
}

#[tokio::test]
async fn cur_017_storage_checks_dependency_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dependency-kinds.db");
    let (f, state, recognition) = purchase_on_a(&path).await;
    f.service.close().await.unwrap();
    let r = RecordId::from(recognition);
    let observation = csv_binding(200).observation;

    let mut as_evidence = claim(&state, 4001);
    as_evidence.evidence_dependencies = vec![r];
    let mut as_decision = claim(&state, 4002);
    as_decision.decision_dependencies = vec![DecisionId::new(recognition.uuid()).unwrap()];
    let mut observation_as_accounting = claim(&state, 4003);
    observation_as_accounting.accounting_dependencies = vec![observation.into()];
    for (n, refused) in [
        (52_000, as_evidence),
        (52_010, as_decision),
        (52_020, observation_as_accounting),
    ] {
        let store = open(&path).await;
        let before = store.writer().audited_prefix().await.unwrap();
        let outcome = store
            .writer()
            .commit(
                UncheckedBasis(&state),
                prepared(&state, claims_plan(vec![refused]), n),
            )
            .await;
        assert!(matches!(
            outcome,
            Err(CommitFailure::DefinitelyRolledBack(_))
        ));
        assert_eq!(store.writer().audited_prefix().await.unwrap(), before);
        assert_eq!(before.through, state.through());
        store.close().await.unwrap();
    }

    let mut named = claim(&state, 4004);
    named.accounting_dependencies = vec![r];
    let store = open(&path).await;
    store
        .writer()
        .commit(
            UncheckedBasis(&state),
            prepared(&state, claims_plan(vec![named]), 52_030),
        )
        .await
        .expect("a claim that names R in its accounting dependencies commits");
    let after = store.writer().audited_prefix().await.unwrap();
    assert_eq!(after.through, CommitSeq(state.through().0 + 1));
    store.close().await.unwrap();
}

#[tokio::test]
async fn cur_017_identity_correction_keeps_claims_current() {
    use currents_service::synthetic_commit_verified_correction;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("identity-correction.db");
    let (mut f, mut state, recognition) = purchase_on_a(&path).await;
    f.service.close().await.unwrap();

    // NAMED is the October claim on A, which names R's leg. DATED is the
    // October claim on the expense account, which names nothing R touches;
    // R's counter posting falls on a date inside it.
    let mut recorded = Vec::new();
    for (n, on) in [(52_000, ACCOUNT_A), (52_010, EXPENSE)] {
        let on = fixture::id::<AccountId>(on);
        let request = claims::request(&state, on, "2026-10-01", "2026-10-31");
        let (claim, prepared) = claims::recorded(&state, &request, n);
        let store = open(&path).await;
        store
            .writer()
            .commit(UncheckedBasis(&state), prepared)
            .await
            .unwrap();
        store.close().await.unwrap();
        f.service = f.reopen().await;
        support::recover_service(&f.service).await;
        state = f.state();
        f.service.close().await.unwrap();
        recorded.push(claim);
    }
    let claimed = state;
    let (named, dated) = (recorded[0].id, recorded[1].id);
    let AuthoritativeRecordV1::Recognition(original) =
        &claimed.records()[&RecordId::from(recognition)]
    else {
        panic!("R is retained");
    };
    // A claim names the legs it compared, never a recognition.
    let leg = RecordId::from(original.leg_ids[0]);
    assert_eq!(recorded[0].accounting_dependencies, vec![leg]);
    assert!(recorded[1].accounting_dependencies.is_empty());

    // An identity-only correction of R: the same purchase with fresh IDs.
    let mut replacement = original.clone();
    replacement.id = fixture::id::<RecognitionId>(9400);
    for (ordinal, posting) in replacement.postings.iter_mut().enumerate() {
        posting.id = fixture::id(9401 + u32::try_from(ordinal).unwrap());
    }
    let request = CorrectionV1 {
        active_recognition: recognition,
        replacement: vec![replacement],
        remapping: vec![],
        reason: "Correct the posting identities only".into(),
    };
    let revision = fixture::id(55_010);
    let plan = CorrectionEngine::correct_durable(&claimed, revision, &request).unwrap();
    assert!(!plan.invalidations.contains(&named.into()));
    assert!(!plan.invalidations.contains(&dated.into()));
    let store = open(&path).await;
    let receipt =
        synthetic_commit_verified_correction(store.writer(), prepared(&claimed, plan, 55_011))
            .await
            .expect("the identity-only correction commits");

    let witness = open(&dir.path().join("replayed.db")).await;
    let replayed = replay_through(&store.history(), receipt.commit, &witness).await;
    witness.close().await.unwrap();
    store.close().await.unwrap();
    // The legs and the digest stay, so both claims still apply.
    for key in [named, dated] {
        assert!(!replayed.claim_invalidated(key));
        assert_eq!(
            ReconciliationEngine::applicability(&replayed, key).unwrap(),
            ClaimApplicabilityV1::Current
        );
        assert_eq!(replayed.claim_status(key), claimed.claim_status(key));
        assert_eq!(
            serde_json::to_vec(&replayed.records()[&key.into()]).unwrap(),
            serde_json::to_vec(&claimed.records()[&key.into()]).unwrap()
        );
    }
}

// The CUR-017 command routes.

/// The receipt of the October CSV row, which reports October complete by
/// effective date, and A's statement balances at the end of September and
/// of October.
const COVERED: u32 = 200;
const OPENING: u32 = 250;
const CLOSING: u32 = 260;

/// Account A holds a 96 USD purchase on 2026-10-15, recognized from row
/// `COVERED`, whose receipt reports October complete by effective date. A's
/// statement opens October at 1000 and closes it at 904.
async fn covered_purchase(path: &Path) -> support::Fixture {
    let balance = |n, value, day| RetainedEvidence {
        n,
        value,
        day,
        kind: ObservationKind::Balance,
        text: if n == OPENING {
            "synthetic opening balance"
        } else {
            "synthetic closing balance"
        },
    };
    let (mut f, _) = bootstrap_with_evidence(
        path,
        &[
            balance(OPENING, 1000, "2026-09-30"),
            balance(CLOSING, 904, "2026-10-31"),
        ],
    )
    .await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    let october = DateScope {
        start: civil("2026-10-01"),
        end: civil("2026-10-31"),
        basis: DateBasis::Effective,
    };
    let coverage = vec![CoverageV1 {
        scope: october,
        status: CoverageStatus::Complete,
    }];
    publish_csv_covering(&mut f, COVERED, "1", "2026-10-15", coverage).await;
    adopt_purchase(&mut f, COVERED, "2026-10-15", 55_001).await;
    f
}

fn civil(day: &str) -> Option<Date> {
    let TemporalValue::Date { civil, .. } = fixture::date(day) else {
        panic!("civil date")
    };
    Some(civil)
}

/// Adopts CSV row `n`, a 96 USD purchase on A on `day`, as command
/// `command`.
async fn adopt_purchase(f: &mut support::Fixture, n: u32, day: &str, command: u128) {
    let mut request = fixture::posted(csv_binding(n), n + 100, EXPENSE);
    let day = fixture::date(day);
    for item in &mut request.legs {
        item.leg.effective = day.clone();
        item.leg.posting = day.clone();
    }
    let terms = request.terms_mut();
    terms.bookkeeping_date = day.clone();
    for posting in &mut terms.postings {
        posting.effective = day.clone();
        posting.posting = day.clone();
    }
    submit(f, command, OperationV1::AdoptActivity(request)).await;
}

/// The Activity request on A over October at `state`, naming the covering
/// receipt, the purchase's row and A's two statement balances.
fn october(state: &DomainState) -> ReconciliationRequestV1 {
    let mut request = claims::request(state, fixture::id(ACCOUNT_A), "2026-10-01", "2026-10-31");
    request.evidence = [COVERED + 2, COVERED, OPENING, CLOSING]
        .into_iter()
        .map(fixture::id::<RecordId>)
        .collect();
    request
}

/// Command `n` carrying `operation` at the service's head.
fn body(f: &support::Fixture, n: u128, operation: OperationV1) -> CommandBodyV1 {
    let mut body = f.body(n);
    body.expected_head = f.state().through();
    body.operation = operation;
    body
}

/// Previews and commits `operation` as command `n`. Checks that the preview
/// names `record` and account A as a `Reconciliation` decision with a null
/// policy, and returns the result.
async fn route(
    f: &mut support::Fixture,
    n: u128,
    operation: OperationV1,
    record: RecordId,
) -> CommandResultV1 {
    let body = body(f, n, operation);
    let prior = f.state().through();
    let preview = f.service.preview(f.ctx(), body.clone()).await.unwrap();
    let a = vec![fixture::id::<AccountId>(ACCOUNT_A)];
    assert_eq!(preview.effects.records, vec![record]);
    assert_eq!(preview.effects.accounts, a);
    assert_eq!(preview.approval_scope.accounts, a);
    assert_eq!(
        preview.approval_scope.operation,
        DecisionKind::Reconciliation
    );
    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.approval(&body))
        .await
        .unwrap();
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(result.commit, Some(CommitSeq(prior.0 + 1)));
    assert_eq!(result.effects, preview.effects);
    f.assert_decided(body.command_id, DecisionKind::Reconciliation, None);
    result
}

/// The ID of the one disposition `plan` records.
fn disposition_id(plan: &DecisionPlan) -> RecordId {
    let [AuthoritativeRecordV1::ReconciliationDisposition(d)] = plan.records.as_slice() else {
        panic!("one disposition");
    };
    d.id.into()
}

/// Closes `f`'s service and replays its encrypted history at `path`, which
/// must give the records of the service's last verified state.
async fn replays_identically(f: support::Fixture, path: &Path) {
    let live = f.service.verified_projection().unwrap();
    f.service.close().await.unwrap();
    let store = open(path).await;
    let witness = open(&path.with_extension("witness.db")).await;
    let rebuilt = replay_through(&store.history(), live.through(), &witness).await;
    witness.close().await.unwrap();
    store.close().await.unwrap();
    assert_eq!(rebuilt.records(), live.records());
}

#[tokio::test]
async fn cur_017_route_records_claim() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("route-records.db");
    let mut f = covered_purchase(&path).await;
    let state = f.state();
    let request = october(&state);
    let expected = ReconciliationEngine::evaluate(&state, &request).unwrap();
    assert_eq!(expected.status, ReconciliationStatus::Proposed);

    let operation = OperationV1::EvaluateReconciliation(request);
    let result = route(&mut f, 56_000, operation, expected.id.into()).await;
    let committed = f.state();
    assert_eq!(committed.through(), result.commit.unwrap());
    assert_eq!(
        committed.records().find(expected.id),
        Some(&expected),
        "the commit holds the claim evaluated at the prior head"
    );
    replays_identically(f, &path).await;
}

#[tokio::test]
async fn cur_017_route_confirms_and_disputes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("route-decides.db");
    let mut f = covered_purchase(&path).await;

    // P is the Proposed October claim; the owner confirms it.
    let request = october(&f.state());
    let p = ReconciliationEngine::evaluate(&f.state(), &request).unwrap();
    let operation = OperationV1::EvaluateReconciliation(request);
    route(&mut f, 56_100, operation, p.id.into()).await;
    let plan = ReconciliationEngine::confirm(&f.state(), p.id, p.dependency_digest).unwrap();
    let confirm = OperationV1::ConfirmReconciliation(ConfirmReconciliationV1 {
        claim: p.id,
        digest: p.dependency_digest,
    });
    route(&mut f, 56_101, confirm, disposition_id(&plan)).await;
    let state = f.state();
    assert_eq!(
        ReconciliationEngine::lifecycle(&state, p.id).unwrap(),
        ReconciliationStatus::ConfirmedForScope
    );
    let Some(AuthoritativeRecordV1::ReconciliationDisposition(confirmed)) =
        state.records().get(&disposition_id(&plan))
    else {
        panic!("the confirmation");
    };
    assert_eq!(confirmed.disposition, ClaimDispositionV1::ConfirmedForScope);

    // Q is the November claim on A, which no evidence supports; the owner
    // disputes it.
    let request = claims::request(&state, fixture::id(ACCOUNT_A), "2026-11-01", "2026-11-30");
    let q = ReconciliationEngine::evaluate(&state, &request).unwrap();
    assert_eq!(q.status, ReconciliationStatus::PartiallySupported);
    let operation = OperationV1::EvaluateReconciliation(request);
    route(&mut f, 56_102, operation, q.id.into()).await;
    let reason = "synthetic statement omits a refund";
    let plan =
        ReconciliationEngine::dispute(&f.state(), q.id, q.dependency_digest, reason).unwrap();
    let dispute = OperationV1::DisputeReconciliation(DisputeReconciliationV1 {
        claim: q.id,
        digest: q.dependency_digest,
        reason: reason.into(),
    });
    route(&mut f, 56_103, dispute, disposition_id(&plan)).await;
    let state = f.state();
    let Some(AuthoritativeRecordV1::ReconciliationDisposition(disputed)) =
        state.records().get(&disposition_id(&plan))
    else {
        panic!("the dispute");
    };
    assert_eq!(disputed.disposition, ClaimDispositionV1::Disputed);
    assert_eq!(disputed.reason, reason);
    replays_identically(f, &path).await;
}

/// Previews `operation` as command `n`, which must be refused as `refusal`
/// names, and checks that the head stays put.
async fn refused(
    f: &support::Fixture,
    n: u128,
    operation: OperationV1,
    refusal: impl Into<Refusal>,
) {
    let head = f.prefix().await.through;
    refuses(
        f.service.preview(f.ctx(), body(f, n, operation)).await,
        refusal,
    );
    assert_eq!(f.prefix().await.through, head);
}

#[tokio::test]
async fn cur_017_route_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("route-refusals.db");
    let mut f = covered_purchase(&path).await;
    let earlier = f.state().through();
    let request = october(&f.state());
    let p = ReconciliationEngine::evaluate(&f.state(), &request).unwrap();
    route(
        &mut f,
        56_200,
        OperationV1::EvaluateReconciliation(request.clone()),
        p.id.into(),
    )
    .await;
    let confirm = |claim: &ReconciliationClaimV1| {
        OperationV1::ConfirmReconciliation(ConfirmReconciliationV1 {
            claim: claim.id,
            digest: claim.dependency_digest,
        })
    };

    // A request whose basis names an earlier commit, and a confirmation
    // with another digest.
    assert!(request.basis.through_commit == earlier);
    let stale = OperationV1::EvaluateReconciliation(request);
    refused(&f, 56_201, stale, ErrorClass::StaleBasis).await;
    let other = OperationV1::ConfirmReconciliation(ConfirmReconciliationV1 {
        claim: p.id,
        digest: DIGEST,
    });
    refused(&f, 56_202, other, ErrorClass::StaleBasis).await;

    // A partial claim cannot be confirmed, and a dispute needs a reason.
    let november = claims::request(
        &f.state(),
        fixture::id(ACCOUNT_A),
        "2026-11-01",
        "2026-11-30",
    );
    let q = ReconciliationEngine::evaluate(&f.state(), &november).unwrap();
    let operation = OperationV1::EvaluateReconciliation(november);
    route(&mut f, 56_203, operation, q.id.into()).await;
    refused(&f, 56_204, confirm(&q), "claim").await;
    let blank = OperationV1::DisputeReconciliation(DisputeReconciliationV1 {
        claim: q.id,
        digest: q.dependency_digest,
        reason: " ".into(),
    });
    refused(&f, 56_205, blank, "reason").await;

    // A confirmed claim cannot be confirmed again.
    let plan = ReconciliationEngine::confirm(&f.state(), p.id, p.dependency_digest).unwrap();
    route(&mut f, 56_206, confirm(&p), disposition_id(&plan)).await;
    refused(&f, 56_207, confirm(&p), "claim").await;

    // P2 records October again. A backdated adoption on A inside October
    // stops it applying, so its confirmation is stale.
    let request = october(&f.state());
    let p2 = ReconciliationEngine::evaluate(&f.state(), &request).unwrap();
    assert_eq!(p2.status, ReconciliationStatus::Proposed);
    let operation = OperationV1::EvaluateReconciliation(request);
    route(&mut f, 56_208, operation, p2.id.into()).await;
    publish_csv(&mut f, 400, "1", "2026-10-20").await;
    adopt_purchase(&mut f, 400, "2026-10-20", 56_209).await;
    refused(&f, 56_210, confirm(&p2), ErrorClass::StaleBasis).await;
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_017_route_names_relationship_accounts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("route-relationship.db");
    let (mut f, _) = bootstrap(&path).await;
    let (template, association) = association_fixtures::transfer_request();
    declare_template(&mut f, &template).await;
    let rows: Vec<RelationshipSourceRowV1> = serde_json::from_slice(include_bytes!(
        "../../../fixtures/journeys/s2/relationship-source.json"
    ))
    .unwrap();
    publish_relationship_rows(&mut f, 1500, rows).await;
    let revision = association.revision.id;
    submit(&mut f, 56_300, OperationV1::AssociateLegs(association)).await;

    let state = f.state();
    let Some(compared) = state.records().find(revision) else {
        panic!("the association revision");
    };
    let mut accounts: Vec<AccountId> = compared
        .legs
        .iter()
        .map(|leg| state.records().find(*leg).unwrap().account_id)
        .collect();
    accounts.sort();
    accounts.dedup();
    assert!(accounts.len() > 1, "the transfer's legs span accounts");
    let mut request = claims::request(&state, fixture::id(ACCOUNT_A), "2026-11-01", "2026-11-30");
    request.kind = ReconciliationKindV1::Relationship;
    request.scope.accounts.clear();
    request.cutoffs.start = None;
    request.cutoffs.end = None;
    request.evidence = vec![revision.into()];
    let body = body(&f, 56_301, OperationV1::EvaluateReconciliation(request));
    let preview = f.service.preview(f.ctx(), body).await.unwrap();
    assert_eq!(preview.effects.accounts, accounts);
    assert_eq!(preview.approval_scope.accounts, accounts);
    f.service.close().await.unwrap();
}

#[tokio::test]
async fn cur_017_service_reads_claim() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reads-claim.db");
    let mut f = covered_purchase(&path).await;
    f.host
        .every_record
        .store(true, std::sync::atomic::Ordering::SeqCst);

    // P is the Proposed October claim, which the owner then confirms.
    let request = october(&f.state());
    let p = ReconciliationEngine::evaluate(&f.state(), &request).unwrap();
    let operation = OperationV1::EvaluateReconciliation(request);
    let recorded = route(&mut f, 56_400, operation, p.id.into()).await;
    let plan = ReconciliationEngine::confirm(&f.state(), p.id, p.dependency_digest).unwrap();
    let confirm = OperationV1::ConfirmReconciliation(ConfirmReconciliationV1 {
        claim: p.id,
        digest: p.dependency_digest,
    });
    route(&mut f, 56_401, confirm, disposition_id(&plan)).await;

    let state = f.state();
    let head = state.through();
    let at = |through_commit| ReadBasis {
        through_commit,
        ..p.basis.clone()
    };
    let query = |through| {
        QueryV1::QueryClaim(ClaimQueryV1 {
            basis: at(through),
            claim: p.id,
        })
    };
    let response = f.service.query(f.ctx(), query(head)).await.unwrap();
    let expected = ReconciliationEngine::read(&state, &at(head), p.id).unwrap();
    assert_eq!(expected.status, ReconciliationStatus::ConfirmedForScope);
    assert_eq!(response.processed_head, head);
    assert_eq!(response.output, QueryOutputV1::Claim(expected));

    // At P's own commit the claim reads as it was there.
    let commit = recorded.commit.unwrap();
    let response = f.service.query(f.ctx(), query(commit)).await.unwrap();
    let QueryOutputV1::Claim(earlier) = response.output else {
        panic!("a claim read");
    };
    assert_eq!(earlier.claim, p);
    assert_eq!(earlier.status, ReconciliationStatus::Proposed);
    assert_eq!(earlier.applicability, ClaimApplicabilityV1::Current);
    assert_eq!(earlier.disposition, None);

    let past = CommitSeq(head.0 + 1);
    let error = f.service.query(f.ctx(), query(past)).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::StaleBasis);
    f.service.close().await.unwrap();
}
