//! The one test commit builder, and commits admitted as the service admits
//! them: domain replay, the C05 native index and its correspondence, then the
//! recognition and association audits. Each commit is admitted twice, with
//! the full audits and as recovery does with an audit trail of the prior
//! state, and both must give the same result. A commit the trail clears is
//! also admitted with the trail over a copy of the prior state whose
//! adoptions all fail their audits, which shows that the trail audited no
//! earlier adoption again. Include it beside `support/recognition.rs` as
//! `fixture`. It includes `support/refusal.rs` as `admission::refusal`.
#[path = "refusal.rs"]
pub mod refusal;
use refusal::Refusal;

use super::fixture::id;
use currents_accounting::AccountingAdapter;
use currents_domain::{
    ReplayEngine, associations::IdentityEngine, audit_trail::AuditTrail,
    recognition::RecognitionEngine,
};
use currents_types::{
    accounting::{AccountingBatchV1, AccountingIndex},
    associations::AssociationRevisionV1,
    errors::EngineError,
    ids::{CommitSeq, Digest, RecordId, UnitCatalogId},
    ledger::{
        AccountComponentV1, AuthorityKind, DecisionKind, RecognitionCorrectionRevisionV1,
        SegmentReemissionV1, UnitCatalogV1, UnitDefinition,
    },
    policy::PolicyReferenceV1,
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1, RevisionV1},
    results::{
        AccountingIntent, CommandResultV1, CommandState, DecisionPlan, DomainCommitV1, EffectsV1,
        MetadataDeclarationV1, NativeHead, NoEffectV1,
    },
    state::DomainState,
};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;

/// `state` with an empty native index that holds the units of its unit
/// catalogs, so commits after it can be admitted.
pub fn indexed(mut state: DomainState) -> DomainState {
    let mut index = AccountingIndex::empty(NativeHead {
        checkpoint: Digest([0; 32]),
    });
    index.prefix.through = state.through();
    index.prefix.domain_digest = state.domain_digest();
    for record in state.records().values() {
        if let AuthoritativeRecordV1::UnitCatalog(catalog) = record {
            for unit in &catalog.units {
                index.units.insert(unit.id, unit.clone());
            }
        }
    }
    state.set_accounting(index);
    state
}

/// The plan that declares `units` in a unit catalog with ID `catalog`,
/// beside the other no-money `records`.
pub fn declaring(
    catalog: UnitCatalogId,
    units: Vec<UnitDefinition>,
    mut records: Vec<AuthoritativeRecordV1>,
) -> DecisionPlan {
    records.push(AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
        id: catalog,
        revision: RevisionV1::first(catalog),
        units: units.clone(),
    }));
    DecisionPlan {
        records,
        invalidations: vec![],
        accounting: AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
            accounts: vec![],
            units,
        }),
    }
}

/// One proposed commit and the frozen operations its manifest names.
#[derive(Clone)]
pub struct Candidate {
    pub commit: DomainCommitV1,
    pub bytes: Vec<u8>,
    pub batch: AccountingBatchV1,
}

/// The frozen batch of a commit after `state` that posts no money.
pub fn empty(state: &DomainState) -> AccountingBatchV1 {
    let reason = "Synthetic records with no accounting effect".into();
    AccountingAdapter::freeze(&AccountingIntent::NoEffect(NoEffectV1 { reason }), state).unwrap()
}

/// The committed commit after `state` that holds `records`, records
/// `invalidations` and ends with the manifest of `batch`.
pub fn commit(
    state: &DomainState,
    mut records: Vec<AuthoritativeRecordV1>,
    invalidations: &[RecordId],
    batch: &AccountingBatchV1,
) -> DomainCommitV1 {
    let seq = CommitSeq(state.through().0 + 1);
    let n = u32::try_from(seq.0).unwrap();
    let manifest = AccountingAdapter::manifest(id(7_000_000 + n), batch).unwrap();
    records.push(AuthoritativeRecordV1::FrozenAccountingManifest(manifest));
    // A commit with no native operations leaves the native head where it was.
    let native_head_after = if batch.operations.is_empty() {
        state.accounting().unwrap().prefix.native_head.clone()
    } else {
        NativeHead {
            checkpoint: Digest([u8::try_from(seq.0 % 256).unwrap(); 32]),
        }
    };
    let mut commit = DomainCommitV1 {
        seq,
        previous_digest: state.domain_digest(),
        records,
        decisions: vec![],
        native_head_after,
        command_result: CommandResultV1 {
            command_id: id(7_100_000 + n),
            digest: Digest([9; 32]),
            state: CommandState::Committed,
            commit: Some(seq),
            effects: EffectsV1 {
                records: vec![],
                accounts: vec![],
                amounts: vec![],
                invalidations: invalidations.to_vec(),
            },
            health: vec![],
            rule_runs: vec![],
        },
        digest: Digest([0; 32]),
    };
    seal(&mut commit);
    commit
}

/// Bind `commit`'s digest again after a change.
pub fn seal(commit: &mut DomainCommitV1) {
    commit.digest = Digest([0; 32]);
    commit.digest =
        Digest(Sha256::digest(serde_json_canonicalizer::to_vec(&*commit).unwrap()).into());
}

/// The commit after `state` that holds `records`, records `invalidations`
/// and ends with the manifest of `batch`.
pub fn invalidating(
    state: &DomainState,
    records: Vec<AuthoritativeRecordV1>,
    invalidations: &[RecordId],
    batch: AccountingBatchV1,
) -> Candidate {
    Candidate {
        commit: commit(state, records, invalidations, &batch),
        bytes: AccountingAdapter::instruction_bytes(&batch).unwrap(),
        batch,
    }
}

/// The commit after `state` that holds `records`, invalidates nothing and
/// ends with the manifest of `batch`.
pub fn candidate(
    state: &DomainState,
    records: Vec<AuthoritativeRecordV1>,
    batch: AccountingBatchV1,
) -> Candidate {
    invalidating(state, records, &[], batch)
}

/// The commit after `state` that holds `records` and posts no money.
pub fn unposted(state: &DomainState, records: Vec<AuthoritativeRecordV1>) -> Candidate {
    candidate(state, records, empty(state))
}

/// `plan` frozen against `state` and proposed as the next commit.
pub fn planned(state: &DomainState, plan: &DecisionPlan) -> Candidate {
    let batch = AccountingAdapter::freeze(&plan.accounting, state).unwrap();
    invalidating(state, plan.records.clone(), &plan.invalidations, batch)
}

/// `plan` proposed as the next commit with one owner decision of `kind`
/// that adopts its records.
pub fn decided(state: &DomainState, plan: &DecisionPlan, kind: DecisionKind) -> Candidate {
    let mut c = planned(state, plan);
    let adopted: Vec<RecordId> = plan
        .records
        .iter()
        .map(|r| serde_json::from_value(serde_json::to_value(r).unwrap()["value"]["id"].clone()))
        .collect::<Result<_, _>>()
        .unwrap();
    let seq = c.commit.seq;
    c.commit.decisions = vec![DecisionEnvelopeV1 {
        id: id(7_200_000 + u32::try_from(seq.0).unwrap()),
        commit: seq,
        item_position: u32::try_from(c.commit.records.len() + 1).unwrap(),
        decision_type: kind,
        schema_version: 1,
        actor: id(102),
        authority: AuthorityKind::Owner,
        grant_id: None,
        command_id: c.commit.command_result.command_id,
        command_digest: c.commit.command_result.digest,
        references: vec![],
        recorded_time: serde_json::from_value(serde_json::json!("2026-12-01T00:00:00Z")).unwrap(),
        adopted_result: adopted.clone(),
        policy: Some(PolicyReferenceV1 {
            identity: id(104),
            version: 1,
        }),
        corrections: vec![],
        supersedes: vec![],
    }];
    c.commit.command_result.effects.records = adopted;
    seal(&mut c.commit);
    c
}

/// The state after admitting `c`, or the first refusal. `state` needs a
/// native index; `indexed` gives one.
pub fn admit(state: &DomainState, c: &Candidate) -> Result<DomainState, EngineError> {
    let full = admit_in_full(state, c);
    // When `state` passes its audits, replay with its trail must give the
    // same state and the trail a full audit of that state records, or the
    // same error.
    if let Ok(mut trail) = AuditTrail::verified(state) {
        let mut prior = trail.clone();
        let traced = admit_traced(state, &mut trail, c);
        match (&full, &traced) {
            (Ok(full), Ok(traced)) => {
                assert_eq!(
                    format!("{full:?}"),
                    format!("{traced:?}"),
                    "the traced replay built a different state"
                );
                assert_eq!(
                    Some(&trail),
                    AuditTrail::verified(traced).ok().as_ref(),
                    "the trail differs from a full audit's"
                );
            }
            (Err(full), Err(traced)) => {
                assert_eq!(full, traced, "the traced replay refused differently")
            }
            _ => panic!("the traced replay disagrees: full {full:?}, traced {traced:?}"),
        }
        // A cleared commit does not depend on any earlier adoption's audit.
        if full.is_ok() && clears(state, c) {
            let mut forged = state.clone();
            for record in forged.records_mut().values_mut() {
                if let AuthoritativeRecordV1::ActivityAdoption(adoption) = record {
                    adoption.interpretation.reason.clear();
                }
            }
            if let Err(error) = admit_traced(&forged, &mut prior, c) {
                panic!("the trail audited an earlier adoption again: {error:?}");
            }
        }
    }
    full
}

/// The trail clears `c` after `state`, as `docs/replay.md` states: `state`
/// holds no correction revision, `c` writes only new IDs, and each record is
/// of a kind the trail clears. A parse product must be of a new observation
/// version, a segment a new opening's first, a component the only one on its
/// account, and relationship evidence after no association revision or
/// segment re-emission.
pub fn clears(state: &DomainState, c: &Candidate) -> bool {
    use AuthoritativeRecordV1 as R;
    let records = state.records();
    let associated = records.of::<AssociationRevisionV1>().next().is_some()
        || records.of::<SegmentReemissionV1>().next().is_some();
    let on = |account| {
        let prior = records.of::<AccountComponentV1>();
        let new = c.commit.records.iter().filter_map(|r| match r {
            R::AccountComponent(component) => Some(component),
            _ => None,
        });
        prior.chain(new).filter(|c| c.account_id == account).count()
    };
    let mut ids = BTreeSet::new();
    let fresh = c
        .commit
        .records
        .iter()
        .map(R::id)
        .all(|id| !records.contains_key(&id) && ids.insert(id));
    fresh
        && records
            .of::<RecognitionCorrectionRevisionV1>()
            .next()
            .is_none()
        && c.commit.records.iter().all(|record| match record {
            R::AddressedParseProduct(p) => ids.contains(&p.product.source_version_id.into()),
            R::AccountingSegment(s) => s.prior_segment.is_none(),
            R::AccountComponent(component) => on(component.account_id) == 1,
            R::RelationshipCapture(_) | R::RelationshipParseRevision(_) => !associated,
            R::Commitment(_)
            | R::OccurrenceMatch(_)
            | R::Scenario(_)
            | R::ForecastAssumption(_)
            | R::ImportReceipt(_)
            | R::ObservationVersion(_)
            | R::FinancialEvent(_)
            | R::FinancialLeg(_)
            | R::FrozenAccountingManifest(_)
            | R::Recognition(_)
            | R::ActivityAdoption(_)
            | R::PendingExpiry(_)
            | R::Trade(_)
            | R::FxExchange(_)
            | R::FxRates(_)
            | R::ManualObservation(_)
            | R::LoanPayment(_)
            | R::DatasetPolicyRevision(_)
            | R::AccountCatalogRevision(_)
            | R::UnitCatalog(_)
            | R::Security(_)
            | R::Position(_)
            | R::HoldingsSnapshot(_)
            | R::Reinvestment(_)
            | R::CorporateAction(_)
            | R::DisposalBasis(_)
            | R::LotTransfer(_)
            | R::Organization(_)
            | R::OrganizationAssignment(_)
            | R::OrganizationProposal(_)
            | R::RuleDefinition(_)
            | R::RuleGrant(_)
            | R::ReconciliationClaim(_)
            | R::ReconciliationDisposition(_) => true,
            // A correction, an association revision and a segment
            // re-emission can retire or supersede earlier adoptions. #322
            // clears them.
            R::RecognitionCorrectionRevision(_)
            | R::AssociationRevision(_)
            | R::SegmentReemission(_) => false,
            // A split correction reverses recognitions, disposal bases and
            // lot transfers the trail does not record.
            R::SplitCorrection(_) => false,
            // Only genesis declares the dataset, its policy and its date
            // conversion policies, and the audits read them.
            R::Dataset(_) | R::DatasetPolicy(_) | R::DateConversionPolicy(_) => false,
            // The domain planner writes no alias record and no review.
            R::AccountAlias(_) | R::Review(_) => false,
            // A commit carries its decisions beside its records.
            R::Decision(_) => false,
            // Replay refuses these kinds.
            R::ForecastRun(_) => false,
        })
}

fn admit_in_full(state: &DomainState, c: &Candidate) -> Result<DomainState, EngineError> {
    let mut projection = state.clone();
    ReplayEngine::apply(&mut projection, &c.commit)?;
    let mut native = state.clone();
    AccountingAdapter::advance_index(&mut native, &c.commit, &c.bytes)?;
    let index = native
        .accounting()
        .cloned()
        .ok_or_else(|| EngineError::refused("accounting"))?;
    AccountingAdapter::verify_correspondence(&c.commit, &c.batch, &index, state.records())?;
    projection.set_accounting(index);
    RecognitionEngine::audit(&projection)?;
    IdentityEngine::audit(&projection)?;
    Ok(projection)
}

/// The replay step of recovery: the commit applied in place with the
/// trail, the native index moved in place, then the trail's audits.
pub fn admit_traced(
    state: &DomainState,
    trail: &mut AuditTrail,
    c: &Candidate,
) -> Result<DomainState, EngineError> {
    let mut projection = state.clone();
    ReplayEngine::apply_traced(&mut projection, &c.commit, trail)?;
    let index = projection
        .accounting_mut()
        .ok_or_else(|| EngineError::refused("accounting"))?;
    AccountingAdapter::advance_in_place(
        index,
        state.through(),
        &c.commit,
        &c.bytes,
        state.records(),
        |index| {
            AccountingAdapter::verify_correspondence(&c.commit, &c.batch, index, state.records())
        },
    )?;
    trail.audit(&projection, &c.commit)?;
    Ok(projection)
}

/// The state after admitting a commit of `records` that posts no money, or
/// the first refusal.
pub fn unfrozen(
    state: &DomainState,
    records: Vec<AuthoritativeRecordV1>,
) -> Result<DomainState, EngineError> {
    admit(state, &unposted(state, records))
}

/// The state after committing and admitting `plan`.
pub fn admitted(state: &DomainState, plan: &DecisionPlan) -> DomainState {
    admit(state, &planned(state, plan)).unwrap()
}

/// Admission refuses `c` with `refusal`.
#[track_caller]
pub fn rejected(state: &DomainState, c: &Candidate, refusal: impl Into<Refusal>) {
    let Err(error) = admit(state, c) else {
        panic!("admitted {:?}", c.commit.records);
    };
    refusal.into().check(&error);
}

impl std::borrow::Borrow<DomainCommitV1> for Candidate {
    fn borrow(&self) -> &DomainCommitV1 {
        &self.commit
    }
}

/// Domain replay refuses `commit`, or a candidate's commit, after `state`
/// with `refusal` and keeps the prior head.
#[track_caller]
pub fn refused_commit(
    state: &DomainState,
    commit: &impl std::borrow::Borrow<DomainCommitV1>,
    refusal: impl Into<Refusal>,
) {
    let commit = commit.borrow();
    let mut copy = state.clone();
    let Err(error) = ReplayEngine::apply(&mut copy, commit) else {
        panic!("replayed {:?}", commit.records);
    };
    refusal.into().check(&error);
    assert_eq!(copy.through(), state.through());
    assert_eq!(copy.domain_digest(), state.domain_digest());
    assert_eq!(copy.records(), state.records());
}

/// Domain replay refuses a commit after `state` that holds only `records`
/// and posts no money, with `refusal`.
#[track_caller]
pub fn refused(
    state: &DomainState,
    records: Vec<AuthoritativeRecordV1>,
    refusal: impl Into<Refusal>,
) {
    refused_commit(state, &unposted(state, records), refusal);
}
