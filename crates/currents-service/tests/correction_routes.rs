//! The CUR-016 correction and segment replacement routes through the
//! encrypted service, from their golden wire commands.
use currents_domain::audit_trail::AuditTrail;
use currents_protocol::{CommandBodyV1, OperationV1};
use currents_service::{self as service_api, CommandPlanner, DomainPlanner};
use currents_types::{
    errors::{ClosureSizeV1, EngineError, ErrorClass, ErrorDetailV1},
    evidence::ObservationKind,
    ids::{CommitSeq, CorrectionRevisionId, Count, LegId, RecognitionId, RecordId, SegmentId},
    ledger::{
        AccountClass, CorrectionChangeV1, CorrectionRequestV1, CorrectionV1, DecisionKind,
        NormalSign, RecognitionCorrectionRemapV1, ReinterpretationV1,
    },
    organization::OrganizationChangeV1,
    recognition::{AccountOriginV1, ControlRoleV1, InternalAccountV1},
    records::AuthoritativeRecordV1,
    results::{CommandResultV1, CommandState},
};

#[path = "../../currents-domain/tests/support/admission.rs"]
#[allow(dead_code)]
mod admission;
#[path = "../../currents-domain/tests/support/corrections.rs"]
#[allow(dead_code)]
mod corrections;
#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::KindMut;
#[path = "support/segments.rs"]
#[allow(dead_code)]
mod segments;
#[path = "support/lifecycle.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/financial_service.rs"]
#[allow(dead_code)]
mod support_financial;
use segments::*;
use support_financial::*;

const UNRESOLVED: u32 = 40;
const WAGES: u32 = 45;

/// The operation of the golden command `kind` in the contract fixtures.
fn golden(kind: &str) -> OperationV1 {
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/v1/specified-commands.json"
    ))
    .unwrap();
    let case = cases
        .into_iter()
        .find(|c| c["operation"]["kind"] == kind)
        .unwrap();
    currents_protocol::decode::<CommandBodyV1>(&serde_json::to_vec(&case).unwrap())
        .unwrap()
        .operation
}

/// Command `n` running `operation` at the service's head.
async fn body(f: &support::Fixture, n: u128, operation: OperationV1) -> CommandBodyV1 {
    let mut body = f.body(n);
    body.expected_head = f.prefix().await.through;
    body.operation = operation;
    body
}

/// Previews `body` as a correction and commits it once. An identical retry
/// reads the same result, and the command ID with a changed digest is
/// refused; neither moves the head.
async fn commits_once(f: &support::Fixture, body: &CommandBodyV1) -> CommandResultV1 {
    let prior = f.prefix().await.through;
    let preview = f.service.preview(f.ctx(), body.clone()).await.unwrap();
    assert_eq!(preview.approval_scope.operation, DecisionKind::Correction);
    let result = f
        .service
        .submit(f.ctx(), body.clone(), f.approval(body))
        .await
        .unwrap();
    assert_eq!(result.state, CommandState::Committed);
    assert_eq!(result.commit, Some(CommitSeq(prior.0 + 1)));
    assert_eq!(result.effects, preview.effects);
    let retry = f
        .service
        .submit(f.ctx(), body.clone(), f.auth(None))
        .await
        .unwrap();
    assert_eq!(retry, result);
    let mut changed = body.clone();
    changed.expected_head = CommitSeq(prior.0 + 1);
    let refused = f.service.submit(f.ctx(), changed, f.auth(None)).await;
    assert_eq!(refused.unwrap_err(), EngineError::refused("command_id"));
    assert_eq!(f.prefix().await.through, CommitSeq(prior.0 + 1));
    result
}

/// The refusal of `body`'s preview. The domain and native heads keep their
/// prior values.
async fn refused(f: &support::Fixture, body: CommandBodyV1) -> EngineError {
    let prior = f.prefix().await;
    let error = f.service.preview(f.ctx(), body).await.unwrap_err();
    assert_eq!(f.prefix().await, prior);
    error
}

#[tokio::test]
async fn cur_016_route_correction_commits_once() {
    // A 1,200 USD deposit to account A, adopted against unresolved equity,
    // is wages.
    let day = "2026-11-03";
    let dir = tempfile::tempdir().unwrap();
    let evidence = [RetainedEvidence {
        n: 3100,
        value: 1200,
        day,
        kind: ObservationKind::Movement,
        text: "Synthetic unexplained deposit to account A",
    }];
    let (mut f, _) =
        bootstrap_with_evidence(&dir.path().join("correction-route.db"), &evidence).await;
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
    let operation = OperationV1::CorrectRecognition(CorrectionRequestV1 {
        revision,
        correction: CorrectionV1 {
            active_recognition: original,
            replacement: vec![replacement],
            remapping: vec![],
            reason: "The unexplained deposit is wages".into(),
        },
        change: CorrectionChangeV1::Reinterpretation(ReinterpretationV1 {
            governing_policy: governing.clone(),
            unresolved_account: None,
        }),
    });
    assert_eq!(operation, golden("CorrectRecognition"));
    let body = body(&f, 53_210, operation).await;
    let result = commits_once(&f, &body).await;
    let mut accounts = vec![account(ACCOUNT_A), account(UNRESOLVED), account(WAGES)];
    accounts.sort();
    assert_eq!(result.effects.accounts, accounts);
    f.assert_decided(body.command_id, DecisionKind::Correction, Some(governing));

    // The commit reverses the deposit's recognition and records the new
    // interpretation.
    let state = f.state();
    assert!(state.accounting().unwrap().reversed.contains(&original));
    assert!(matches!(
        state.records().get(&revision.into()),
        Some(AuthoritativeRecordV1::RecognitionCorrectionRevision(r))
            if matches!(r.remap_disposition, RecognitionCorrectionRemapV1::ReinterpretedStableLegs(_))
    ));
}

#[tokio::test]
async fn cur_016_route_segment_commits_once() {
    let dir = tempfile::tempdir().unwrap();
    let (f, old) = anchored_a(&dir.path().join("segment-route.db")).await;
    let operation = OperationV1::ReplaceAccountingSegment(a_replacement());
    assert_eq!(operation, golden("ReplaceAccountingSegment"));
    let body = body(&f, 53_300, operation).await;
    commits_once(&f, &body).await;
    f.assert_decided(body.command_id, DecisionKind::Correction, None);
    // The old opening is reversed, and a successor names the replaced
    // segment.
    let state = f.state();
    let opening = fixture::id::<RecognitionId>(703);
    assert!(!old.accounting().unwrap().reversed.contains(&opening));
    assert!(state.accounting().unwrap().reversed.contains(&opening));
    let successor = state
        .records()
        .find(fixture::id::<SegmentId>(3017))
        .unwrap();
    assert_eq!(successor.prior_segment, Some(fixture::id(707)));
}

#[tokio::test]
async fn cur_016_route_blocked_outcomes() {
    // Evidence for a replacement that reconciles (observations 3000 and
    // 3100) and one that leaves 50 USD over the old opening (4000 and 4100).
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _) = anchored_with(
        &dir.path().join("blocked-route.db"),
        &[
            (3000, 3400, "2026-10-30", ObservationKind::Balance),
            (3100, -100, "2026-10-31", ObservationKind::Movement),
            (4000, 3450, "2026-10-30", ObservationKind::Balance),
            (4100, -100, "2026-10-31", ObservationKind::Movement),
        ],
    )
    .await;

    // The residual is stated as an amount.
    let over = replacement_request(
        ACCOUNT_A,
        4000,
        (3450, "2026-10-30"),
        (-100, "2026-10-31", "2026-10-31"),
    );
    let operation = OperationV1::ReplaceAccountingSegment(over);
    let error = refused(&f, body(&f, 53_400, operation).await).await;
    assert_eq!(error.class, ErrorClass::Unbalanced);
    assert_eq!(error.field.unwrap().as_str(), "opening");
    assert_eq!(
        error.detail,
        Some(Box::new(ErrorDetailV1::Residual(fixture::amount(50))))
    );

    // A note on the old opening's leg asks the owner first; the refusal
    // names the note and the leg.
    let opening = fixture::id::<RecognitionId>(703);
    let leg: LegId = f.state().records().find(opening).unwrap().leg_ids[0];
    let AuthoritativeRecordV1::Organization(note) = corrections::note(8000, leg) else {
        panic!("a note")
    };
    let change = OrganizationChangeV1 {
        records: vec![note],
        values: vec![],
    };
    submit(&mut f, 53_401, OperationV1::SetOrganization(change)).await;
    let operation = OperationV1::ReplaceAccountingSegment(a_replacement());
    let error = refused(&f, body(&f, 53_402, operation).await).await;
    assert_eq!(error.field.unwrap().as_str(), "prior_segment");
    assert_eq!(
        error.affected_scope,
        vec![fixture::id::<RecordId>(8000), RecordId::from(leg)]
    );
    assert_eq!(error.detail, None);

    // A closure of 20,001 native operations is stated as a count. No
    // command that large fits a message, so the planner reads it directly.
    let mut state = corrections::anchored();
    let count = 19_999;
    let large = corrections::replacement_from(
        &mut state,
        100_000,
        3300 + i128::from(count),
        "2026-10-30",
        &vec![(-1, "2026-10-31"); count as usize],
    );
    let heads = state.accounting().unwrap().prefix.clone();
    let mut command = f.body(53_403);
    command.operation = OperationV1::ReplaceAccountingSegment(large);
    let planned = DomainPlanner.prepare(&command, &state, &AuditTrail::default(), None, None);
    let Err(error) = planned else {
        panic!("a closure over the limit has no plan")
    };
    assert_eq!(
        error.detail,
        Some(Box::new(ErrorDetailV1::TooLarge(ClosureSizeV1 {
            operations: Count(20_001),
            limit: Count(20_000),
        })))
    );
    assert_eq!(state.accounting().unwrap().prefix, heads);
}
