//! Separate CUR-016_2 acceptance of append-only compensation and new refunds.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_accounting::AccountingAdapter;
use currents_domain::correction::{CorrectionEngine, CorrectionPreviewV1};
use currents_protocol::OperationV1;
use currents_service as service_api;
use currents_service::synthetic_commit_verified_correction;
use currents_storage::{CommitControl, PreparedCommit, ReplayReport, UncheckedBasis};
use currents_types::{
    errors::{EngineError, ErrorClass},
    evidence::{ImportContext, ImportFormat, ImportRowIds, ParserProfile, SourceIdentityV1},
    ids::{
        AccountId, AdoptionId, CommandId, CommitSeq, CorrectionRevisionId, Digest, RecognitionId,
        RecordId, UnitId,
    },
    ledger::{
        CorrectionV1, RecognitionCorrectionRemapV1, RecognitionCorrectionRevisionV1,
        ReplacedAdoptionV1, ReplacedLegsV1, UnitDefinition, UnitKind,
    },
    organization::{OrganizationKindV1, OrganizationRecordV1, OrganizationRemapV1},
    recognition::{ActivityRequestV1, SourceFacetBindingV1},
    records::{AuthoritativeRecordV1, ReviewDisposition, ReviewRecordV1, RevisionV1},
    results::{
        AccountingIntent, CommandResultV1, CommandState, DecisionPlan, EffectsV1, NoEffectV1,
    },
    state::DomainState,
};
use refusal::refuses;
use std::sync::Arc;

#[path = "../../currents-domain/tests/support/recognition.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::{KindMut, TermsMut};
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

fn fresh_correction(state: &DomainState, original: RecognitionId, serial: u32) -> CorrectionV1 {
    let AuthoritativeRecordV1::Recognition(original) = &state.records()[&RecordId::from(original)]
    else {
        panic!("original was not retained");
    };
    let mut rematerialized = original.clone();
    rematerialized.id = fixture::id::<RecognitionId>(serial);
    for (ordinal, posting) in rematerialized.postings.iter_mut().enumerate() {
        posting.id = fixture::id(serial + 1 + u32::try_from(ordinal).unwrap());
    }
    CorrectionV1 {
        active_recognition: original.id,
        replacement: vec![rematerialized],
        remapping: vec![],
        reason: "Append another exact identity compensation for the one active recognition".into(),
    }
}

fn prepare(
    state: &DomainState,
    request: &CorrectionV1,
    serial: u32,
) -> Result<PreparedCommit, EngineError> {
    let plan = CorrectionEngine::correct_durable(state, fixture::id(serial), request)?;
    prepared(state, plan, serial)
}

/// The commit input for a correction `plan` whose revision is `serial`.
fn prepared(
    state: &DomainState,
    plan: DecisionPlan,
    serial: u32,
) -> Result<PreparedCommit, EngineError> {
    let revision = fixture::id(serial);
    let AccountingIntent::Corrections(corrections) = &plan.accounting else {
        return Err(EngineError::refused("accounting"));
    };
    let [request] = corrections.as_slice() else {
        return Err(EngineError::refused("accounting"));
    };
    let request = request.clone();
    let frozen_batch = AccountingAdapter::freeze(&plan.accounting, state)?;
    Ok(PreparedCommit {
        evidence: vec![],
        result: CommandResultV1 {
            command_id: fixture::id::<CommandId>(serial + 1),
            digest: Digest([71; 32]),
            state: CommandState::Committed,
            commit: None,
            effects: EffectsV1 {
                records: vec![revision, RecordId::from(request.replacement[0].id)],
                accounts: vec![],
                amounts: vec![],
                invalidations: plan.invalidations.clone(),
            },
            health: vec![],
            rule_runs: vec![],
        },
        decision_plan: plan,
        frozen_batch,
        prior_head: state.through(),
        decisions: vec![],
        manifest_id: fixture::id(serial + 2),
        control: Arc::new(CommitControl::default()),
    })
}

/// `original` again from `serial` with its counter posting on `counter`.
fn reinterpretation(
    state: &DomainState,
    original: RecognitionId,
    serial: u32,
    counter: u32,
) -> CorrectionV1 {
    let mut request = fresh_correction(state, original, serial);
    request.replacement[0].postings[1].account_id = fixture::id::<AccountId>(counter);
    request.reason = "Reinterpret the purchase; its leg stays".into();
    request
}

/// The purchase of CSV evidence 200 again from `n` on 2026-11-02,
/// consuming `prior_pending` when given.
fn moved_purchase(n: u32, prior_pending: Option<AdoptionId>) -> ActivityRequestV1 {
    let mut replacing = fixture::posted(csv_binding(200), n, 30);
    let day = fixture::date("2026-11-02");
    for item in &mut replacing.legs {
        item.leg.effective = day.clone();
        item.leg.posting = day.clone();
    }
    let terms = replacing.terms_mut();
    terms.bookkeeping_date = day.clone();
    for posting in &mut terms.postings {
        posting.effective = day.clone();
        posting.posting = day.clone();
    }
    replacing.movement_mut().prior_pending = prior_pending;
    replacing
}

/// Commit `prepared` through the encrypted writer while the service is closed,
/// then reopen. Recovery rebuilds the whole history into a fresh encrypted
/// file, and the rebuild's report is returned.
async fn commit(
    f: &mut support::Fixture,
    path: &std::path::Path,
    prepared: PreparedCommit,
) -> ReplayReport {
    f.service.close().await.unwrap();
    let store = open(path).await;
    synthetic_commit_verified_correction(store.writer(), prepared)
        .await
        .unwrap();
    store.close().await.unwrap();
    f.service = f.reopen().await;
    let rebuilt = tempfile::tempdir().unwrap();
    f.service
        .recover_into(open(&rebuilt.path().join("rebuild.db")).await)
        .await
        .unwrap()
}

/// Checks that `state` holds what `expected`, a state at the same commit,
/// holds: the head, each record and the commit that first wrote it, the
/// invalidations, the dataset policies and the accounting index.
fn assert_same_state(state: &DomainState, expected: &DomainState) {
    assert_eq!(
        (state.through(), state.domain_digest()),
        (expected.through(), expected.domain_digest())
    );
    assert_eq!(state.records(), expected.records());
    for id in expected.records().keys() {
        assert_eq!(state.first_commit(*id), expected.first_commit(*id));
    }
    assert_eq!(state.invalidated(), expected.invalidated());
    let index = state.accounting().unwrap();
    let expected = expected.accounting().unwrap();
    assert_eq!(index.prefix, expected.prefix);
    assert_eq!(index.calendar_declared, expected.calendar_declared);
    assert_eq!(index.units, expected.units);
    assert_eq!(index.accounts, expected.accounts);
    assert_eq!(index.recognitions, expected.recognitions);
    assert_eq!(index.reversed, expected.reversed);
    assert_eq!(index.lineages, expected.lineages);
    assert_eq!(index.steps.len(), expected.steps.len());
}

#[tokio::test]
async fn cur_016_2_reinterpreted_tip_chain() {
    const UNRESOLVED: u32 = 40;
    const EXPENSE: u32 = 30;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reinterpreted-chain.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, 200, "1", "2026-11-01").await;
    let purchase = fixture::posted(csv_binding(200), 300, EXPENSE);
    let root = purchase.terms().unwrap().recognition_id;
    let adoption = purchase.adoption_id;
    let policy = purchase.governing_policy.clone();
    submit(&mut f, 55_001, OperationV1::AdoptActivity(purchase)).await;
    let initial = f.state();
    let reinterpret =
        |state: &DomainState, request: &CorrectionV1, serial: u32, unresolved: Option<u32>| {
            let unresolved = unresolved.map(fixture::id::<AccountId>);
            let revision = fixture::id(serial);
            CorrectionEngine::reinterpret(state, revision, request, &policy, unresolved)
        };

    // The expense becomes unresolved equity.
    let first = reinterpretation(&initial, root, 9400, UNRESOLVED);
    let middle = first.replacement[0].id;
    let plan = reinterpret(&initial, &first, 55_010, Some(UNRESOLVED)).unwrap();
    commit(&mut f, &path, prepared(&initial, plan, 55_010).unwrap()).await;
    let once = f.state();
    let index = once.accounting().unwrap();
    assert!(index.reversed.contains(&root));
    assert!(!index.reversed.contains(&middle));

    // The retired original cannot be corrected again, and a replacement that
    // reuses its ID would close a cycle.
    let retired = reinterpretation(&once, root, 9450, EXPENSE);
    refuses(
        reinterpret(&once, &retired, 55_020, None),
        "active_recognition",
    );
    refuses(
        prepare(&once, &fresh_correction(&once, root, 9450), 55_020).map(drop),
        "active_recognition",
    );
    let mut cycle = reinterpretation(&once, middle, 9500, EXPENSE);
    cycle.replacement[0].id = root;
    refuses(reinterpret(&once, &cycle, 55_020, None), "replacement");

    // The live tip is reinterpreted again, back to the expense account.
    let second = reinterpretation(&once, middle, 9500, EXPENSE);
    let tip = second.replacement[0].id;
    let plan = reinterpret(&once, &second, 55_030, None).unwrap();
    let report = commit(&mut f, &path, prepared(&once, plan, 55_030).unwrap()).await;
    let current = f.state();
    // At each earlier commit the state reads as it did there, before the
    // later reinterpretations reversed their recognitions.
    for earlier in [&initial, &once] {
        assert_same_state(&current.at(earlier.through()).unwrap(), earlier);
    }
    let index = current.accounting().unwrap();
    assert!(index.reversed.contains(&root));
    assert!(index.reversed.contains(&middle));
    assert!(!index.reversed.contains(&tip));
    assert_eq!(
        current.records().get(&RecordId::from(adoption)),
        initial.records().get(&RecordId::from(adoption))
    );
    for (old, next, owner) in [(root, middle, 55_010), (middle, tip, 55_030)] {
        assert!(matches!(current.records().get(&fixture::id(owner)),
            Some(AuthoritativeRecordV1::RecognitionCorrectionRevision(r))
                if r.prior_recognition == old
                    && r.replacement_recognition == next
                    && matches!(r.remap_disposition, RecognitionCorrectionRemapV1::ReinterpretedStableLegs(_))));
    }
    for retired in [root, middle] {
        let again = reinterpretation(&current, retired, 9600, EXPENSE);
        refuses(
            reinterpret(&current, &again, 55_040, None),
            "active_recognition",
        );
    }
    use currents_domain::recognition::RecognitionEngine;
    RecognitionEngine::audit(&current).unwrap();

    // The rebuild after the second commit re-admitted both reinterpretations.
    f.service.close().await.unwrap();
    let store = open(&path).await;
    let head = store.writer().audited_prefix().await.unwrap().native_head;
    assert_eq!(report.native_head, head);
    store.close().await.unwrap();

    // A forged edge back to the root fails the chain audit.
    let Some(AuthoritativeRecordV1::RecognitionCorrectionRevision(last)) =
        current.records().get(&fixture::id(55_030))
    else {
        panic!("the second revision is retained");
    };
    let mut forged = current.clone();
    let key: CorrectionRevisionId = fixture::id(55_050);
    forged
        .records_mut()
        .insert(AuthoritativeRecordV1::RecognitionCorrectionRevision(
            RecognitionCorrectionRevisionV1 {
                id: key,
                prior_recognition: tip,
                replacement_recognition: root,
                ..last.clone()
            },
        ));
    refuses(RecognitionEngine::audit(&forged), "prior_recognition");
}

#[tokio::test]
async fn cur_016_leg_correction_encrypted_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leg-correction.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, 200, "1", "2026-11-01").await;
    let purchase = fixture::posted(csv_binding(200), 300, 30);
    let original = purchase.terms().unwrap().recognition_id;
    let adoption = purchase.adoption_id;
    let old_leg = purchase.legs[0].leg.id;
    submit(&mut f, 56_001, OperationV1::AdoptActivity(purchase)).await;
    let adopted = f.state();

    // A note on the purchase's leg commits with no accounting effect.
    let note = OrganizationRecordV1 {
        id: fixture::id(56_005),
        revision: RevisionV1 {
            identity: fixture::id(56_005),
            version: 1,
            prior: None,
        },
        kind: OrganizationKindV1::Note {
            targets: vec![old_leg],
        },
        text: "Office supplies".into(),
    };
    let plan = DecisionPlan {
        records: vec![AuthoritativeRecordV1::Organization(note.clone())],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Synthetic organization".into(),
        }),
    };
    let frozen_batch = AccountingAdapter::freeze(&plan.accounting, &adopted).unwrap();
    f.service.close().await.unwrap();
    let store = open(&path).await;
    let noted = store
        .writer()
        .commit(
            UncheckedBasis(&adopted),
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
                decision_plan: plan,
                frozen_batch,
                prior_head: adopted.through(),
                decisions: vec![],
                manifest_id: fixture::id(56_007),
                control: Arc::new(CommitControl::default()),
            },
        )
        .await
        .unwrap();
    // A witness replay reads the state after the note; the service stays
    // closed until the correction commits.
    let witness = open(&dir.path().join("note-witness.db")).await;
    let initial = replay_through(&store.history(), noted.commit, &witness).await;
    witness.close().await.unwrap();
    store.close().await.unwrap();

    // New legs move the purchase from 2026-11-01 to 2026-11-02.
    let replacing = moved_purchase(9800, None);
    let replacement = fixture::recognized(&replacing);
    let mut request = CorrectionV1 {
        active_recognition: original,
        replacement: vec![replacement.clone()],
        remapping: vec![],
        reason: "Correct the purchase date".into(),
    };
    let revision = fixture::id(56_010);
    assert!(matches!(
        CorrectionEngine::replace_legs(&initial, revision, &request, &replacing).unwrap(),
        CorrectionPreviewV1::NeedsOrganizationDecision(_)
    ));
    // The note's successor moves to the new leg in the same commit.
    let successor = OrganizationRecordV1 {
        id: fixture::id(56_008),
        revision: RevisionV1 {
            version: 2,
            prior: Some(note.id),
            ..note.revision
        },
        kind: OrganizationKindV1::Note {
            targets: vec![replacing.legs[0].leg.id],
        },
        ..note.clone()
    };
    request.remapping = vec![OrganizationRemapV1::Record(successor.clone())];
    let CorrectionPreviewV1::Ready(plan) =
        CorrectionEngine::replace_legs(&initial, revision, &request, &replacing).unwrap()
    else {
        panic!("the note has its successor");
    };
    let report = commit(&mut f, &path, prepared(&initial, *plan, 56_010).unwrap()).await;
    let current = f.state();
    let index = current.accounting().unwrap();
    assert!(index.reversed.contains(&original));
    assert!(!index.reversed.contains(&replacement.id));
    let entry = &index.recognitions[&replacement.id];
    assert_eq!(entry.value_date, "2026-11-02");
    for key in [RecordId::from(adoption), note.id.into()] {
        assert_eq!(current.records().get(&key), initial.records().get(&key));
    }
    assert_eq!(
        current.records().get(&RecordId::from(successor.id)),
        Some(&AuthoritativeRecordV1::Organization(successor.clone()))
    );
    assert!(matches!(current.records().get(&RecordId::from(revision)),
    Some(AuthoritativeRecordV1::RecognitionCorrectionRevision(r))
        if r.remap_disposition == RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::Adoption(ReplacedAdoptionV1 { retired: adoption, replacement: replacing.adoption_id }))));
    use currents_domain::recognition::RecognitionEngine;
    RecognitionEngine::audit(&current).unwrap();

    // History through the earlier commit still holds the old belief, and the
    // rebuild after the commit re-admitted the correction.
    f.service.close().await.unwrap();
    let store = open(&path).await;
    store
        .history()
        .verify_checkpoint(initial.through(), initial.domain_digest())
        .await
        .unwrap();
    let head = store.writer().audited_prefix().await.unwrap().native_head;
    assert_eq!(report.native_head, head);
    store.close().await.unwrap();
}

#[tokio::test]
async fn cur_016_leg_pending_encrypted_commit() {
    use currents_domain::recognition::RecognitionEngine;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leg-pending.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, 200, "1", "2026-11-01").await;
    // A pending authorization, then the purchase that consumes it.
    let hold = fixture::pending(csv_binding(200), 9700);
    submit(&mut f, 57_001, OperationV1::AdoptActivity(hold.clone())).await;
    let mut purchase = fixture::posted(csv_binding(200), 300, 30);
    purchase.movement_mut().prior_pending = Some(hold.adoption_id);
    let original = purchase.terms().unwrap().recognition_id;
    submit(&mut f, 57_002, OperationV1::AdoptActivity(purchase.clone())).await;
    let initial = f.state();
    assert!(RecognitionEngine::pending(&initial).unwrap().is_empty());

    // The date correction's new adoption takes over the consumption.
    let replacing = moved_purchase(9800, Some(hold.adoption_id));
    let request = CorrectionV1 {
        active_recognition: original,
        replacement: vec![fixture::recognized(&replacing)],
        remapping: vec![],
        reason: "Correct the purchase date".into(),
    };
    let CorrectionPreviewV1::Ready(plan) =
        CorrectionEngine::replace_legs(&initial, fixture::id(57_010), &request, &replacing)
            .unwrap()
    else {
        panic!("no organization depends on the purchase");
    };
    let report = commit(&mut f, &path, prepared(&initial, *plan, 57_010).unwrap()).await;
    let current = f.state();
    assert!(RecognitionEngine::pending(&current).unwrap().is_empty());
    assert!(current.accounting().unwrap().reversed.contains(&original));
    assert_eq!(
        current.records().get(&RecordId::from(purchase.adoption_id)),
        initial.records().get(&RecordId::from(purchase.adoption_id))
    );

    // History through the earlier commit still holds the old purchase, and
    // the rebuild after the commit re-admitted the correction.
    f.service.close().await.unwrap();
    let store = open(&path).await;
    store
        .history()
        .verify_checkpoint(initial.through(), initial.domain_digest())
        .await
        .unwrap();
    let head = store.writer().audited_prefix().await.unwrap().native_head;
    assert_eq!(report.native_head, head);
    store.close().await.unwrap();
}

#[tokio::test]
async fn cur_016_2_live_tip_can_be_corrected_again_without_a_supersession_cycle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("correction-chain.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, 200, "1", "2026-11-01").await;
    let purchase = fixture::posted(csv_binding(200), 300, 30);
    let root = purchase.terms().unwrap().recognition_id;
    let adoption = purchase.adoption_id;
    submit(&mut f, 53_001, OperationV1::AdoptActivity(purchase)).await;
    let initial = f.state();

    let first = fresh_correction(&initial, root, 9400);
    let middle = first.replacement[0].id;
    f.service.close().await.unwrap();
    let store = open(&path).await;
    synthetic_commit_verified_correction(
        store.writer(),
        prepare(&initial, &first, 53_010).unwrap(),
    )
    .await
    .unwrap();
    store.close().await.unwrap();
    f.service = f.reopen().await;
    support::recover_service(&f.service).await;
    let once = f.state();
    assert!(once.accounting().unwrap().reversed.contains(&root));
    assert!(!once.accounting().unwrap().reversed.contains(&middle));

    // Cycling back to a retained recognition ID must not create an old owner.
    let mut cycle = fresh_correction(&once, middle, 9500);
    cycle.replacement[0].id = root;
    refuses(prepare(&once, &cycle, 53_020).map(drop), "replacement");

    let second = fresh_correction(&once, middle, 9500);
    let tip = second.replacement[0].id;
    let second = prepare(&once, &second, 53_030)
        .expect("a valid active successor is not an obsolete root and can be corrected again");
    f.service.close().await.unwrap();
    let store = open(&path).await;
    let committed = synthetic_commit_verified_correction(store.writer(), second)
        .await
        .unwrap();
    assert_eq!(committed.commit, CommitSeq(once.through().0 + 1));
    store
        .history()
        .verify_checkpoint(initial.through(), initial.domain_digest())
        .await
        .unwrap();
    store
        .history()
        .verify_checkpoint(once.through(), once.domain_digest())
        .await
        .unwrap();
    store.close().await.unwrap();

    // Reopening rebuilds the whole history into a fresh encrypted file.
    f.service = f.reopen().await;
    let report = f
        .service
        .recover_into(open(&dir.path().join("chain-rebuild.db")).await)
        .await
        .unwrap();
    assert_eq!(report.native_head, committed.native_head);
    let current = f.state();
    assert_eq!(
        current.records().get(&RecordId::from(adoption)),
        initial.records().get(&RecordId::from(adoption))
    );
    for (id, historical) in once.records() {
        assert_eq!(current.records().get(id), Some(historical));
    }
    let index = current.accounting().unwrap();
    assert!(index.reversed.contains(&root));
    assert!(index.reversed.contains(&middle));
    assert!(!index.reversed.contains(&tip));
    for (old, next, owner) in [(root, middle, 53_010), (middle, tip, 53_030)] {
        assert!(matches!(current.records().get(&fixture::id(owner)),
            Some(AuthoritativeRecordV1::RecognitionCorrectionRevision(r))
                if r.prior_recognition == old && r.replacement_recognition == next));
    }
    let mut cycle = fresh_correction(&current, tip, 9600);
    cycle.replacement[0].id = root;
    refuses(prepare(&current, &cycle, 53_040).map(drop), "replacement");
    use currents_domain::recognition::RecognitionEngine;
    RecognitionEngine::audit(&current).unwrap();

    for (from, into) in [(tip, root), (root, tip)] {
        // Fabricate a coherent-looking edge in a copied projection. This must
        // fail graph audit independently of the fresh-ID preview guard.
        let mut forged = current.clone();
        let key: CorrectionRevisionId = fixture::id(53_050);
        forged
            .records_mut()
            .insert(AuthoritativeRecordV1::RecognitionCorrectionRevision(
                RecognitionCorrectionRevisionV1 {
                    id: key,
                    prior_recognition: from,
                    replacement_recognition: into,
                    reason: "synthetic attempted cycle or fork".into(),
                    remap_disposition: RecognitionCorrectionRemapV1::UnchangedStableLegs,
                },
            ));
        refuses(RecognitionEngine::audit(&forged), "prior_recognition");
    }
    let mut orphaned = current.clone();
    orphaned.records_mut().remove(&RecordId::from(adoption));
    refuses(
        RecognitionEngine::audit(&orphaned),
        ErrorClass::UnsupportedVersion,
    );

    let mut altered = current.clone();
    let Some(AuthoritativeRecordV1::Recognition(revision)) =
        altered.records_mut().get_mut(&RecordId::from(middle))
    else {
        panic!("known archived correction revision disappeared");
    };
    revision.postings[0].amount = fixture::shifted(revision.postings[0].amount, -1);
    revision.postings[1].amount = fixture::shifted(revision.postings[1].amount, 1);
    let postings = revision.postings.clone();
    let index = altered.accounting_mut().unwrap();
    let mut frozen = index.recognitions.remove(&middle).unwrap();
    for (posting, typed) in frozen.postings.iter_mut().zip(&postings) {
        posting.original.amount = typed.amount;
        posting.native_coefficient = typed.amount.coefficient_at(18).unwrap().to_string();
    }
    assert!(index.recognitions.record(frozen));
    refuses(
        RecognitionEngine::audit(&altered),
        "replacement_recognition",
    );

    let mut no_live_tip = current.clone();
    no_live_tip.accounting_mut().unwrap().reversed.insert(tip);
    refuses(RecognitionEngine::audit(&no_live_tip), "prior_recognition");

    let mut historical_dependency = current.clone();
    historical_dependency
        .records_mut()
        .insert(AuthoritativeRecordV1::Review(ReviewRecordV1 {
            id: fixture::id(53_060),
            targets: vec![RecordId::from(root)],
            disposition: ReviewDisposition::Flagged,
            reason: "archived dependency cannot be silently remapped".into(),
        }));
    let late = fresh_correction(&historical_dependency, tip, 9700);
    refuses(
        prepare(&historical_dependency, &late, 53_070).map(drop),
        ErrorClass::UnsupportedVersion,
    );
}

#[tokio::test]
async fn cur_016_2_refund_is_a_new_economic_event_not_a_native_reversal() {
    use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
    use currents_service::ImportEvidence;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("refund.db");
    let (mut f, _) = bootstrap(&path).await;
    declare_template(&mut f, &fixture::monetary_state()).await;
    publish_csv(&mut f, 200, "1", "2026-11-01").await;
    let purchase = fixture::posted(csv_binding(200), 300, 30);
    let purchase_id = purchase.terms().unwrap().recognition_id;
    let purchase_event = purchase.event.id;
    submit(&mut f, 54_001, OperationV1::AdoptActivity(purchase)).await;
    let before = f.state();

    let serial = 220;
    let capture = FileParser::parse(
        BoundedEvidence::new(
            "refund.csv",
            b"original_id,amount,unit,effective,description\nsynthetic-refund,96,USD,2026-11-07,separate refund\n".to_vec(),
            ImportContext {
                receipt_id: fixture::id(serial + 2),
                source: SourceIdentityV1 {
                    source: "synthetic".into(),
                    connection_id: fixture::id(102),
                    device_id: None,
                },
                captured_at: serde_json::from_str("\"2026-11-07T16:01:00Z\"").unwrap(),
                received_at: serde_json::from_str("\"2026-11-07T16:01:01Z\"").unwrap(),
                coverage: vec![],
                row_ids: vec![ImportRowIds {
                    observation: fixture::id(serial),
                    product: fixture::id(serial + 1),
                    facet: fixture::id(900),
                }],
            },
        ).unwrap(),
        ParserProfile {
            format: ImportFormat::SyntheticCsv,
            parser_version: "1".into(),
            unit: UnitDefinition {
                id: fixture::id::<UnitId>(1),
                exponent: 2,
                native_code: "USD".into(),
                kind: UnitKind::Currency,
            },
        },
    ).unwrap();
    let evidence = ImportEvidence::new(capture).unwrap();
    submit_import(&mut f, 54_002, evidence).await;
    let mut refund = fixture::posted(
        SourceFacetBindingV1 {
            amount: fixture::amount(96),
            ..csv_binding(serial)
        },
        320,
        30,
    );
    let day = fixture::date("2026-11-07");
    refund.legs[0].leg.effective = day.clone();
    refund.legs[0].leg.posting = day.clone();
    let terms = refund.terms_mut();
    let refund_id = terms.recognition_id;
    terms.bookkeeping_date = day.clone();
    for posting in &mut terms.postings {
        posting.effective = day.clone();
        posting.posting = day.clone();
    }
    let refund_event = refund.event.id;
    assert_ne!(refund_event, purchase_event);
    submit(&mut f, 54_003, OperationV1::AdoptActivity(refund)).await;
    let after = f.state();
    assert_eq!(
        after.records().get(&RecordId::from(purchase_event)),
        before.records().get(&RecordId::from(purchase_event))
    );
    for id in [purchase_id, refund_id] {
        assert!(!after.accounting().unwrap().reversed.contains(&id));
    }
    let native = after.accounting().unwrap();
    let charge = &native.recognitions[&purchase_id];
    let refund = &native.recognitions[&refund_id];
    assert!(refund.reverses.is_none());
    assert_eq!(charge.value_date, "2026-11-01");
    assert_eq!(refund.value_date, "2026-11-07");
    assert_eq!(refund.booking_date, "2026-11-07");
    assert_eq!(charge.postings[0].original.amount, fixture::amount(-96));
    assert_eq!(refund.postings[0].original.amount, fixture::amount(96));
    assert!(after.records().contains_key(&RecordId::from(refund_event)));
}
