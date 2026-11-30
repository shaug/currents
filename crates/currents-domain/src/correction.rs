//! Proposals for corrections to an accepted recognition.
use crate::dependents::{self, Change, Dependents, OrganizationQuestionV1};
use crate::investments::{InvestmentEngine, basis, quantity::day};
use currents_types::{
    AccountId, AccountingIndexV1, AccountingIntent, ActivityAdoptionV1, ActivityKindV1,
    ActivityRequestV1, ActivityStatusV1, AdoptionId, AssignmentRemapV1, AuthoritativeRecordV1,
    CorrectionRevisionId, CorrectionV1, Date, DecisionPlan, DomainCommitV1, DomainState,
    EngineError, LegAssignedValueV1, LegId, LoanPaymentRecordV1, LoanPaymentV1, MovementActivityV1,
    OrganizationAssignmentV1, OrganizationRemapV1, OrganizationSourceV1, OverrideActionV1,
    PolicyReferenceV1, PostedActivityV1, RecognitionCorrectionRemapV1,
    RecognitionCorrectionRevisionV1, RecognitionId, RecognitionKind, RecognitionTermsV1,
    RecognitionV1, RecordId, ReplacedAdoptionV1, ReplacedLegsV1, ReplacedLoanPaymentV1,
    SourceFacetBindingV1, SourceValue, StableLegsReinterpretationV1, TradeRequestV1, TradeV1,
};
use std::collections::{BTreeMap, BTreeSet};

pub struct CorrectionEngine;

/// The preview of a correction that replaces a recognition's legs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CorrectionPreviewV1 {
    Ready(Box<DecisionPlan>),
    /// Current organization records or owner values target a leg the
    /// correction retires, and the request does not remap them. No plan
    /// exists: the owner must give each one answer on the replacement legs.
    NeedsOrganizationDecision(Vec<OrganizationQuestionV1>),
}

impl CorrectionEngine {
    /// Preview a one-for-one correction that changes recognition/posting identities only.
    ///
    /// This slice is not wired to service dispatch or replay admission. Broader replacement
    /// and remapping must remain unavailable until their ownership and dependency checks exist.
    pub fn correct(
        state: &DomainState,
        request: &CorrectionV1,
    ) -> Result<DecisionPlan, EngineError> {
        let (original, replacement) = live(state, request, Owner::Adoption)?;
        if !request.remapping.is_empty() || !same_economics(original, replacement) {
            return Err(EngineError::version());
        }
        Ok(plan(original, request))
    }
    /// Produce an append-only revision for the standalone identity correction slice.
    /// Dispatch remains disabled; dependency-aware remapping is not yet implemented.
    /// The plan invalidates every claim that sees the change or names the
    /// retired recognition or its postings.
    pub fn correct_durable(
        state: &DomainState,
        revision_id: CorrectionRevisionId,
        request: &CorrectionV1,
    ) -> Result<DecisionPlan, EngineError> {
        Self::durable(state, revision_id, request, Interpretation::Unchanged)
    }
    /// Produce an append-only revision that keeps the recognition's legs and
    /// changes its interpretation. The replacement's external postings must
    /// be the legs exactly, and the recognition rules of a fresh adoption of
    /// those legs must derive it under the exact `governing_policy` and the
    /// named `unresolved_account`. The revision records that interpretation
    /// and every account whose balance moves. Dispatch remains disabled.
    pub fn reinterpret(
        state: &DomainState,
        revision_id: CorrectionRevisionId,
        request: &CorrectionV1,
        governing_policy: &PolicyReferenceV1,
        unresolved_account: Option<AccountId>,
    ) -> Result<DecisionPlan, EngineError> {
        let interpretation = Interpretation::New {
            governing_policy,
            unresolved_account,
        };
        Self::durable(state, revision_id, request, interpretation)
    }
    /// Preview a correction that replaces the legs of a live standalone
    /// recognition: a revised amount, a changed date or a split leg.
    /// `adoption` is a fresh posted adoption of new legs for the same source
    /// facets, and the recognition it derives is the request's one
    /// replacement. Each facet keeps its bound total, unless the adoption
    /// binds a later source revision of that facet, which binds its own
    /// amount. The plan holds a version-3 revision, the new adoption's
    /// records and the records that answer each current organization record
    /// and owner value on a retired leg. Dispatch remains disabled.
    pub fn replace_legs(
        state: &DomainState,
        revision_id: CorrectionRevisionId,
        request: &CorrectionV1,
        adoption: &ActivityRequestV1,
    ) -> Result<CorrectionPreviewV1, EngineError> {
        let (original, replacement) = live(state, request, Owner::Adoption)?;
        fresh_revision(state, revision_id, replacement)?;
        let chains = correction_chains(state)?;
        let owner = original_adoption(state, chains.root_of(original.id))?;
        refuse_dependents(
            state,
            &chains,
            original.id,
            RecordId::from(owner.id),
            &owner.legs,
        )?;
        let (records, replacing, recognition) =
            crate::recognition::replace_adoption(state, adoption, owner)?;
        if recognition != *replacement {
            return Err(EngineError::refused("replacement"));
        }
        same_sources(state, owner, &replacing)?;
        // The old adoption, its event, legs, recognition and postings retire.
        let change = Change::new(
            state,
            std::slice::from_ref(request),
            owner.legs.iter().copied(),
            [owner.id.into(), owner.event_id.into()],
        )?;
        let Dependents { claims, questions } = dependents::assess(state, &change)?;
        let Some(successors) = remapped(state, &questions, &request.remapping, &replacing.legs)?
        else {
            return Ok(CorrectionPreviewV1::NeedsOrganizationDecision(questions));
        };
        let revision = RecognitionCorrectionRevisionV1 {
            id: revision_id,
            schema_version: 3,
            prior_recognition: original.id,
            replacement_recognition: replacement.id,
            reason: request.reason.clone(),
            remap_disposition: RecognitionCorrectionRemapV1::ReplacedLegs(
                ReplacedLegsV1::Adoption(ReplacedAdoptionV1 {
                    retired: owner.id,
                    replacement: replacing.id,
                }),
            ),
        };
        let mut plan = plan(original, request);
        plan.records = std::iter::once(AuthoritativeRecordV1::RecognitionCorrectionRevision(
            revision,
        ))
        .chain(records)
        .chain(successors)
        .collect();
        // Every record is new and has its own ID, and the organization
        // records meet every rule replay applies to them.
        let mut taken: BTreeSet<uuid::Uuid> = [recognition.lineage.uuid()]
            .into_iter()
            .chain(recognition.postings.iter().map(|p| p.id.uuid()))
            .collect();
        let mut next = state.records.clone();
        for record in &plan.records {
            let id = record_id(record).ok_or_else(|| EngineError::refused("remapping"))?;
            if !taken.insert(id.uuid()) {
                return Err(EngineError::refused("replacement").naming(id));
            }
            next.insert(id, record.clone());
        }
        crate::organization::validate(state, &next, &plan.records)?;
        plan.invalidations.extend(claims);
        Ok(CorrectionPreviewV1::Ready(Box::new(plan)))
    }
    /// Plan a correction that replaces a live trade: a revised cost or
    /// quantity, or a changed date. `trade` is a fresh trade request for the
    /// same position and side. It binds the facts the retired trade bound,
    /// each at its bound amount or as a later source revision of its facet,
    /// and the recognition it derives is the request's one replacement. The
    /// plan holds a version-4 revision, then the new trade's records. In the
    /// same commit it reverses, at its own dates, every live disposal basis
    /// of the position whose sale or cash in lieu is dated on or after the
    /// earlier of the two trades' first dates, and every live lot transfer
    /// out of the position that departs on or after it, with the
    /// destination's own dependent allocations from the arrival on. It lists
    /// each reversed recognition as retired, bases in disposal order and
    /// then lot transfers by departure, and invalidates each lot transfer;
    /// each may be adopted again (ruling G4 on #31). The planner refuses organization
    /// records or owner values on a retired leg, a reinvested dividend's
    /// buy, a trade whose quantity is dated before the security's latest
    /// split and any recognition no trade owns. Dispatch remains disabled.
    pub fn replace_trade(
        state: &DomainState,
        revision_id: CorrectionRevisionId,
        request: &CorrectionV1,
        trade: &TradeRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        let (original, replacement) = replaced(state, revision_id, request, Owner::Trade)?;
        let retired = trade_of(state, original.id)?;
        let chains = correction_chains(state)?;
        refuse_dependents(
            state,
            &chains,
            original.id,
            RecordId::from(retired.id),
            &original.leg_ids,
        )?;
        if trade.position != retired.position {
            return Err(EngineError::refused("position").naming(retired.id));
        }
        if trade.side != retired.side {
            return Err(EngineError::refused("side").naming(retired.id));
        }
        // A split already posted the quantity held before it, so a quantity
        // dated before the latest split stays (#220 corrects splits).
        if let SourceValue::Known(facet) = &retired.quantity {
            let Some(AuthoritativeRecordV1::FinancialLeg(leg)) =
                state.records.get(&RecordId::from(facet.leg_id))
            else {
                return Err(EngineError::refused("quantity").naming(facet.leg_id));
            };
            let Some(AuthoritativeRecordV1::Position(position)) =
                state.records.get(&retired.position.into())
            else {
                return Err(EngineError::refused("position").naming(retired.position));
            };
            if crate::investments::actions::after_splits(state, position.security, &leg.effective)
                .is_err()
            {
                return Err(EngineError::version());
            }
        }
        // The retired trade's recognition stops binding its facts, so the
        // new trade may bind them again. An earlier trade correction already
        // released the facts of the trades it reversed.
        let index = state
            .accounting
            .as_ref()
            .ok_or_else(|| EngineError::refused("active_recognition"))?;
        let released_trades: BTreeSet<RecognitionId> = state
            .records
            .values()
            .filter_map(|record| match record {
                AuthoritativeRecordV1::Trade(t)
                    if t.recognition == original.id || index.reversed.contains(&t.recognition) =>
                {
                    Some(t.recognition)
                }
                _ => None,
            })
            .collect();
        let planned = rederived(state, &released_trades, replacement, |released| {
            InvestmentEngine::recognize(released, trade)
        })?;
        let replacing = planned.records.iter().find_map(|record| match record {
            AuthoritativeRecordV1::Trade(t) => Some(t),
            _ => None,
        });
        let Some(replacing) = replacing else {
            return Err(EngineError::refused("replacement"));
        };
        same_facts(state, trade_sources(retired), trade_sources(replacing))?;
        // A change to either trade can change every allocation of a sale on
        // or after the earlier of their first dates.
        let mut from: Option<Date> = None;
        for posting in original.postings.iter().chain(&replacement.postings) {
            let on = day(&posting.effective)?;
            from = Some(from.map_or(on, |earlier| earlier.min(on)));
        }
        let reached = basis::dependent(
            state,
            retired.position,
            from.ok_or_else(|| EngineError::refused("replacement"))?,
        )?;
        // Each reversed basis, then each reversed lot transfer that moved a
        // known cost.
        let allocations: Vec<RecognitionId> = reached
            .bases
            .iter()
            .map(|b| b.recognition)
            .chain(reached.transfers.iter().filter_map(|t| t.recognition))
            .collect();
        let corrections: Vec<CorrectionV1> = std::iter::once(request.clone())
            .chain(allocations.iter().map(|&active_recognition| CorrectionV1 {
                active_recognition,
                replacement: vec![],
                remapping: vec![],
                reason: request.reason.clone(),
            }))
            .collect();
        // The old trade, its event and legs, and each reversed allocation
        // retire with the reversed recognitions.
        let claims = retired_claims(
            state,
            &corrections,
            &original.leg_ids,
            [RecordId::from(retired.id), retired.event_id.into()]
                .into_iter()
                .chain(reached.bases.iter().map(|b| RecordId::from(b.id)))
                .chain(reached.transfers.iter().map(|t| RecordId::from(t.id))),
        )?;
        let disposition = RecognitionCorrectionRemapV1::ReplacedTrade {
            retired_trade: retired.id,
            replacement_trade: replacing.id,
            retired_allocations: allocations.clone(),
        };
        // A reversed lot transfer is invalidated, so it no longer moves lots
        // even when it posted nothing.
        let invalidations = allocations
            .iter()
            .map(|r| RecordId::from(*r))
            .chain(reached.transfers.iter().map(|t| RecordId::from(t.id)))
            .chain(claims);
        let mut plan = revised(
            (original, replacement),
            request,
            (revision_id, disposition),
            &planned.records,
            invalidations,
        )?;
        plan.accounting = AccountingIntent::Corrections(corrections);
        Ok(plan)
    }
    /// Plan the owner's resolution of a loan payment's unresolved portion
    /// (ruling G8 on #33). `payment` is a fresh payment request with new
    /// legs that binds the facts the retired payment bound and resolves its
    /// unresolved portion into known principal, interest or fee amounts, as
    /// `loans::resolves` checks. The recognition it derives is the request's
    /// one replacement. The plan holds a version-3 `ReplacedLegs` revision
    /// that names the retired and the new payment, then the new payment's
    /// records, and it reverses the original at its own dates. Organization
    /// records or owner values on a retired leg refuse it. Dispatch remains
    /// disabled.
    pub fn resolve_loan_payment(
        state: &DomainState,
        revision_id: CorrectionRevisionId,
        request: &CorrectionV1,
        payment: &LoanPaymentV1,
    ) -> Result<DecisionPlan, EngineError> {
        let (original, replacement) = replaced(state, revision_id, request, Owner::LoanPayment)?;
        let retired =
            crate::loans::payment_of(state, original.id)?.ok_or_else(EngineError::version)?;
        crate::loans::resolves(state, retired, payment)?;
        let chains = correction_chains(state)?;
        refuse_dependents(
            state,
            &chains,
            original.id,
            RecordId::from(retired.id),
            &original.leg_ids,
        )?;
        // The retired recognition stops binding its facts, so the new
        // payment may bind them again.
        let planned = rederived(state, &[original.id], replacement, |released| {
            crate::loans::LoanEngine::recognize(released, payment)
        })?;
        let replacing = planned.records.iter().find_map(|record| match record {
            AuthoritativeRecordV1::LoanPayment(p) => Some(p),
            _ => None,
        });
        let Some(replacing) = replacing else {
            return Err(EngineError::refused("replacement"));
        };
        same_payment_facts(state, retired, replacing)?;
        // The old payment, its event and legs retire with the reversed
        // recognition.
        let claims = retired_claims(
            state,
            std::slice::from_ref(request),
            &original.leg_ids,
            [retired.id.into(), retired.event_id.into()],
        )?;
        let disposition = RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::LoanPayment(
            ReplacedLoanPaymentV1 {
                retired: retired.id,
                replacement: replacing.id,
            },
        ));
        revised(
            (original, replacement),
            request,
            (revision_id, disposition),
            &planned.records,
            claims,
        )
    }
    /// Derive again the plan that `revision` records for `request`. `records`
    /// are the plan's records after the revision; a leg correction's new
    /// adoption or loan payment and a trade correction's new trade are
    /// restored from them.
    pub fn readmit(
        state: &DomainState,
        revision: &RecognitionCorrectionRevisionV1,
        request: &CorrectionV1,
        records: &[AuthoritativeRecordV1],
    ) -> Result<DecisionPlan, EngineError> {
        match &revision.remap_disposition {
            RecognitionCorrectionRemapV1::UnchangedStableLegs => {
                Self::correct_durable(state, revision.id, request)
            }
            RecognitionCorrectionRemapV1::ReinterpretedStableLegs(new) => Self::reinterpret(
                state,
                revision.id,
                request,
                &new.governing_policy,
                new.unresolved_account,
            ),
            RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::LoanPayment(replaced)) => {
                let held = holding(records)?;
                let Some(AuthoritativeRecordV1::LoanPayment(payment)) =
                    held.records.get(&replaced.replacement.into())
                else {
                    return Err(
                        EngineError::refused("remap_disposition").naming(replaced.replacement)
                    );
                };
                let payment = crate::loans::request_of(&held, payment)?;
                Self::resolve_loan_payment(state, revision.id, request, &payment)
            }
            RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::Adoption(replaced)) => {
                let held = holding(records)?;
                let Some(AuthoritativeRecordV1::ActivityAdoption(adoption)) =
                    held.records.get(&replaced.replacement.into())
                else {
                    return Err(
                        EngineError::refused("remap_disposition").naming(replaced.replacement)
                    );
                };
                let adoption = crate::recognition::restore(&held, adoption)?;
                match Self::replace_legs(state, revision.id, request, &adoption)? {
                    CorrectionPreviewV1::Ready(plan) => Ok(*plan),
                    CorrectionPreviewV1::NeedsOrganizationDecision(_) => {
                        Err(EngineError::refused("remapping"))
                    }
                }
            }
            RecognitionCorrectionRemapV1::ReplacedTrade {
                replacement_trade, ..
            } => {
                let held = holding(records)?;
                let Some(AuthoritativeRecordV1::Trade(trade)) =
                    held.records.get(&RecordId::from(*replacement_trade))
                else {
                    return Err(
                        EngineError::refused("remap_disposition").naming(*replacement_trade)
                    );
                };
                let trade = crate::investments::replay::trade_request(&held, trade)?;
                Self::replace_trade(state, revision.id, request, &trade)
            }
        }
    }
    fn durable(
        state: &DomainState,
        revision_id: CorrectionRevisionId,
        request: &CorrectionV1,
        interpretation: Interpretation,
    ) -> Result<DecisionPlan, EngineError> {
        let (original, replacement) = live(state, request, Owner::Adoption)?;
        if !request.remapping.is_empty()
            || (interpretation == Interpretation::Unchanged
                && !same_economics(original, replacement))
        {
            return Err(EngineError::version());
        }
        let mut plan = plan(original, request);
        let original_id = request.active_recognition;
        fresh_revision(state, revision_id, replacement)?;
        let chains = correction_chains(state)?;
        let owner = original_adoption(state, chains.root_of(original_id))?;
        refuse_dependents(
            state,
            &chains,
            original_id,
            RecordId::from(owner.id),
            &owner.legs,
        )?;
        if let Interpretation::New {
            governing_policy,
            unresolved_account,
        } = interpretation
        {
            let interpretation = (governing_policy, unresolved_account);
            reinterpreted(state, owner, original, replacement, interpretation, true)?;
        }
        // The legs stay, so organization on them stays current. Claims that
        // see the change or name the retired recognition are invalidated.
        let change = Change::new(state, std::slice::from_ref(request), [], [])?;
        let Dependents { claims, questions } = dependents::assess(state, &change)?;
        if !questions.is_empty() {
            return Err(EngineError::refused("remapping"));
        }
        plan.invalidations.extend(claims);
        let remap_disposition = match interpretation {
            Interpretation::Unchanged => RecognitionCorrectionRemapV1::UnchangedStableLegs,
            Interpretation::New {
                governing_policy,
                unresolved_account,
            } => RecognitionCorrectionRemapV1::ReinterpretedStableLegs(
                StableLegsReinterpretationV1 {
                    governing_policy: governing_policy.clone(),
                    unresolved_account,
                    changed_accounts: change.changed_accounts(),
                },
            ),
        };
        plan.records.insert(
            0,
            AuthoritativeRecordV1::RecognitionCorrectionRevision(RecognitionCorrectionRevisionV1 {
                id: revision_id,
                schema_version: remap_disposition.schema_version(),
                prior_recognition: original_id,
                replacement_recognition: replacement.id,
                reason: request.reason.clone(),
                remap_disposition,
            }),
        );
        Ok(plan)
    }
}

/// The live recognition a trade or loan payment correction names and its one
/// replacement. The correction remaps nothing and its revision ID is new.
fn replaced<'a>(
    state: &'a DomainState,
    revision_id: CorrectionRevisionId,
    request: &'a CorrectionV1,
    owner: Owner,
) -> Result<(&'a RecognitionV1, &'a RecognitionV1), EngineError> {
    let (original, replacement) = live(state, request, owner)?;
    if !request.remapping.is_empty() {
        return Err(EngineError::version());
    }
    fresh_revision(state, revision_id, replacement)?;
    Ok((original, replacement))
}

/// The plan `derive` makes once the `released` recognitions stop binding
/// their facts, so the new trade or payment may bind them again. It must
/// recognize exactly `replacement`.
fn rederived<'a>(
    state: &DomainState,
    released: impl IntoIterator<Item = &'a RecognitionId>,
    replacement: &RecognitionV1,
    derive: impl FnOnce(&DomainState) -> Result<DecisionPlan, EngineError>,
) -> Result<DecisionPlan, EngineError> {
    let mut unbound = state.clone();
    for id in released {
        if let Some(AuthoritativeRecordV1::Recognition(r)) =
            unbound.records.get_mut(&RecordId::from(*id))
        {
            r.evidence_allocations.clear();
        }
    }
    let planned = derive(&unbound)?;
    if planned.accounting != AccountingIntent::Recognitions(vec![replacement.clone()]) {
        return Err(EngineError::refused("replacement"));
    }
    Ok(planned)
}

/// The claims that see a correction's change: its `corrections`, the
/// `retired_legs` and the other `retired` records. Organization records or
/// owner values on a retired leg refuse it.
fn retired_claims(
    state: &DomainState,
    corrections: &[CorrectionV1],
    retired_legs: &[LegId],
    retired: impl IntoIterator<Item = RecordId>,
) -> Result<Vec<RecordId>, EngineError> {
    let change = Change::new(state, corrections, retired_legs.iter().copied(), retired)?;
    let Dependents { claims, questions } = dependents::assess(state, &change)?;
    if !questions.is_empty() {
        return Err(dependents::organized(&questions));
    }
    Ok(claims)
}

/// The plan that reverses `original` and adds `replacement`: a revision with
/// `disposition`, then the new owner's `records`. It also invalidates
/// `invalidations`.
fn revised(
    (original, replacement): (&RecognitionV1, &RecognitionV1),
    request: &CorrectionV1,
    (revision_id, disposition): (CorrectionRevisionId, RecognitionCorrectionRemapV1),
    records: &[AuthoritativeRecordV1],
    invalidations: impl IntoIterator<Item = RecordId>,
) -> Result<DecisionPlan, EngineError> {
    let revision = RecognitionCorrectionRevisionV1 {
        id: revision_id,
        schema_version: disposition.schema_version(),
        prior_recognition: original.id,
        replacement_recognition: replacement.id,
        reason: request.reason.clone(),
        remap_disposition: disposition,
    };
    let mut plan = plan(original, request);
    plan.records = std::iter::once(AuthoritativeRecordV1::RecognitionCorrectionRevision(
        revision,
    ))
    .chain(records.iter().cloned())
    .collect();
    // The revision's ID is new to the new owner's records too.
    let mut ids = BTreeSet::new();
    for record in &plan.records {
        if !ids.insert(record_id(record).ok_or_else(|| EngineError::refused("replacement"))?) {
            return Err(EngineError::refused("replacement"));
        }
    }
    plan.invalidations.extend(invalidations);
    Ok(plan)
}

/// The state that holds only `records`, by ID.
fn holding(records: &[AuthoritativeRecordV1]) -> Result<DomainState, EngineError> {
    let mut held = DomainState::default();
    for record in records {
        let id = record_id(record).ok_or_else(|| EngineError::refused("records"))?;
        held.records.insert(id, record.clone());
    }
    Ok(held)
}

/// The plan a correction's commit records, derived again from the prior
/// prefix: the revision, then its replacement and, for a leg or trade
/// correction, the new adoption's, payment's or trade's records and any
/// organization successors. The manifest follows them.
pub(crate) fn replayed(
    prior: &DomainState,
    commit: &DomainCommitV1,
) -> Result<DecisionPlan, EngineError> {
    let [
        AuthoritativeRecordV1::RecognitionCorrectionRevision(revision),
        body @ ..,
        AuthoritativeRecordV1::FrozenAccountingManifest(_),
    ] = commit.records.as_slice()
    else {
        return Err(EngineError::refused("records"));
    };
    let replacement = body
        .iter()
        .find_map(|record| match record {
            AuthoritativeRecordV1::Recognition(r) if r.id == revision.replacement_recognition => {
                Some(r)
            }
            _ => None,
        })
        .ok_or_else(|| EngineError::refused("records").naming(revision.id))?;
    let request = CorrectionV1 {
        active_recognition: revision.prior_recognition,
        replacement: vec![replacement.clone()],
        remapping: answers(body)?,
        reason: revision.reason.clone(),
    };
    CorrectionEngine::readmit(prior, revision, &request, body)
}

/// The interpretation a durable correction asks for: the current one, or a
/// new governing policy and named unresolved-equity account.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Interpretation<'a> {
    Unchanged,
    New {
        governing_policy: &'a PolicyReferenceV1,
        unresolved_account: Option<AccountId>,
    },
}

/// The record a correction route replaces: an activity adoption, a trade or
/// a loan payment.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Adoption,
    Trade,
    LoanPayment,
}

/// The live recognition a correction names and its one fresh replacement.
/// Only a trade correction may name a recognition that posts a security
/// quantity, and only a loan payment resolution a payment's recognition.
fn live<'a>(
    state: &'a DomainState,
    request: &'a CorrectionV1,
    owner: Owner,
) -> Result<(&'a RecognitionV1, &'a RecognitionV1), EngineError> {
    let index = state
        .accounting
        .as_ref()
        .ok_or_else(|| EngineError::refused("active_recognition"))?;
    let key = RecordId::from(request.active_recognition);
    let Some(AuthoritativeRecordV1::Recognition(original)) = state.records.get(&key) else {
        return Err(EngineError::refused("active_recognition").naming(request.active_recognition));
    };
    if original.id != request.active_recognition
        || index.prefix.through != state.through
        || index.prefix.domain_digest != state.domain_digest
        || index.prefix.native_head.semantics_version != 1
        || index.reversed.contains(&original.id)
        || index
            .recognitions
            .get(&original.id)
            .is_none_or(Vec::is_empty)
    {
        return Err(EngineError::refused("active_recognition").naming(original.id));
    }
    if request.reason.trim().is_empty() {
        return Err(EngineError::refused("reason"));
    }
    // Only `replace_trade` corrects a trade's quantity, and a disposal basis
    // is reversed only by the trade correction it depends on. Either half of
    // a reinvested dividend is refused: correcting one half alone would leave
    // the link naming a dividend that no longer matches its buy. No ticket
    // corrects a currency exchange yet, and a loan payment changes only by
    // the owner's resolution of its unresolved portion (ruling G8).
    if (owner != Owner::Trade && crate::investments::quantity::holds_quantity(state, original)?)
        || crate::investments::actions::reinvested(state, original.id)
        || crate::fx::exchanges(state, original)
        || crate::investments::basis::allocates(state, original)
        || (owner != Owner::LoanPayment && crate::loans::pays(state, original))
    {
        return Err(EngineError::version());
    }
    let [replacement] = request.replacement.as_slice() else {
        return Err(EngineError::version());
    };
    if state.records.contains_key(&RecordId::from(replacement.id))
        || index.recognitions.contains_key(&replacement.id)
    {
        return Err(EngineError::refused("replacement").naming(replacement.id));
    }
    let mut ids = BTreeSet::new();
    for posting in &replacement.postings {
        if !ids.insert(posting.id)
            || index.recognitions.values().flatten().any(|entry| {
                entry
                    .postings
                    .iter()
                    .any(|seen| seen.original.id == posting.id)
            })
        {
            return Err(EngineError::refused("replacement.postings"));
        }
    }
    Ok((original, replacement))
}

/// The revision ID is new and differs from the replacement's identities.
fn fresh_revision(
    state: &DomainState,
    revision_id: CorrectionRevisionId,
    replacement: &RecognitionV1,
) -> Result<(), EngineError> {
    let index = state
        .accounting
        .as_ref()
        .ok_or_else(|| EngineError::refused("active_recognition"))?;
    let id = revision_id.uuid();
    if id == replacement.id.uuid()
        || id == replacement.lineage.uuid()
        || replacement.postings.iter().any(|p| p.id.uuid() == id)
        || index
            .recognitions
            .values()
            .flatten()
            .flat_map(|e| &e.postings)
            .any(|p| p.original.id.uuid() == id)
        || state.records.contains_key(&revision_id.into())
    {
        return Err(EngineError::refused("replacement").naming(revision_id));
    }
    Ok(())
}

/// Refuse a correction of `original` that association, review or segment
/// records depend on, and any correction while an occurrence match or
/// forecast run exists. `owner`, an adoption or a
/// trade, holds the `legs`.
fn refuse_dependents(
    state: &DomainState,
    chains: &CorrectionChains,
    original: RecognitionId,
    owner: RecordId,
    legs: &[LegId],
) -> Result<(), EngineError> {
    let root = chains.root_of(original);
    let in_family = |candidate: &RecognitionId| chains.root_of(*candidate) == root;
    let target_in_family = |candidate: &RecordId| {
        matches!(state.records.get(candidate),
            Some(AuthoritativeRecordV1::Recognition(r)) if in_family(&r.id))
    };
    if state.records.values().any(|record| match record {
        AuthoritativeRecordV1::OccurrenceMatch(_) | AuthoritativeRecordV1::ForecastRun(_) => true,
        AuthoritativeRecordV1::AssociationRevision(a) => {
            a.recognitions.iter().any(in_family)
                || a.retired_recognitions.iter().any(in_family)
                || a.superseded_adoptions
                    .iter()
                    .any(|&a| RecordId::from(a) == owner)
                || a.legs.iter().any(|leg| legs.contains(leg))
        }
        AuthoritativeRecordV1::Review(review) => {
            review.targets.iter().any(target_in_family)
                || review.targets.contains(&owner)
                || legs
                    .iter()
                    .any(|leg| review.targets.contains(&RecordId::from(*leg)))
        }
        AuthoritativeRecordV1::AccountingSegment(s) => {
            in_family(&s.opening)
                || s.included_activity.iter().any(in_family)
                || s.replacement_closure.iter().any(in_family)
        }
        AuthoritativeRecordV1::SegmentReemission(r) => {
            in_family(&r.original) || in_family(&r.replacement)
        }
        _ => false,
    }) {
        return Err(EngineError::version());
    }
    Ok(())
}

/// The organization records that answer `questions`, in request order, or
/// `None` when the request gives no answer. Each question's record needs
/// exactly one answer, on the `replacing` legs only. A record's answer is its
/// successor version: the next version, with no allocations, that supersedes
/// it. An assignment's answer gives the value each listed leg takes, in leg
/// order; the plan releases the assignment and writes a first version on
/// each leg. `organization::validate` checks the rest.
pub(crate) fn remapped(
    state: &DomainState,
    questions: &[OrganizationQuestionV1],
    remapping: &[OrganizationRemapV1],
    replacing: &[LegId],
) -> Result<Option<Vec<AuthoritativeRecordV1>>, EngineError> {
    let affected: BTreeSet<RecordId> = questions.iter().map(|q| q.record).collect();
    if remapping.is_empty() {
        return Ok(affected.is_empty().then(Vec::new));
    }
    let replaces = |leg: &LegId| replacing.contains(leg);
    let mut answered = BTreeSet::new();
    let mut records = Vec::new();
    for answer in remapping {
        match answer {
            OrganizationRemapV1::Record(next) => {
                let old = next
                    .supersedes
                    .ok_or_else(|| EngineError::refused("remapping"))?;
                let Some(AuthoritativeRecordV1::Organization(prior)) =
                    state.records.get(&old.into())
                else {
                    return Err(EngineError::refused("remapping").naming(old));
                };
                if !prior.allocations.is_empty() || !next.allocations.is_empty() {
                    return Err(EngineError::version());
                }
                if !affected.contains(&old.into())
                    || !answered.insert(RecordId::from(old))
                    || !next.targets.iter().all(replaces)
                {
                    return Err(EngineError::refused("remapping").naming(old));
                }
                records.push(AuthoritativeRecordV1::Organization(next.clone()));
            }
            OrganizationRemapV1::Assignment(remap) => {
                let Some(AuthoritativeRecordV1::OrganizationAssignment(prior)) =
                    state.records.get(&remap.supersedes.into())
                else {
                    return Err(EngineError::refused("remapping").naming(remap.supersedes));
                };
                // Releasing a value on several legs would drop it from legs
                // that stay; owner values are per leg.
                let [retired] = prior.legs.as_slice() else {
                    return Err(EngineError::version());
                };
                if !affected.contains(&prior.id.into())
                    || !answered.insert(RecordId::from(prior.id))
                    || remap.values.is_empty()
                    || !remap.values.iter().all(|v| replaces(&v.leg))
                    || !remap
                        .values
                        .windows(2)
                        .all(|pair| pair[0].leg < pair[1].leg)
                {
                    return Err(EngineError::refused("remapping").naming(prior.id));
                }
                records.push(AuthoritativeRecordV1::OrganizationAssignment(
                    OrganizationAssignmentV1 {
                        id: crate::organization::assignment_id(
                            prior.field,
                            *retired,
                            Some(prior.id),
                        )?,
                        schema_version: 1,
                        version: prior
                            .version
                            .checked_add(1)
                            .ok_or_else(|| EngineError::refused("remapping").naming(prior.id))?,
                        supersedes: Some(prior.id),
                        field: prior.field,
                        legs: prior.legs.clone(),
                        value: None,
                        override_action: OverrideActionV1::Clear,
                        source: OrganizationSourceV1::Owner,
                    },
                ));
                for value in &remap.values {
                    records.push(AuthoritativeRecordV1::OrganizationAssignment(
                        OrganizationAssignmentV1 {
                            id: crate::organization::assignment_id(prior.field, value.leg, None)?,
                            schema_version: 1,
                            version: 1,
                            supersedes: None,
                            field: prior.field,
                            legs: vec![value.leg],
                            value: Some(value.value.clone()),
                            override_action: OverrideActionV1::Replace,
                            source: OrganizationSourceV1::Owner,
                        },
                    ));
                }
            }
        }
    }
    if answered != affected {
        return Err(EngineError::refused("remapping"));
    }
    Ok(Some(records))
}

/// The answers that `records`, a leg correction's or family remap's
/// organization records in plan order, give: a record's successor version,
/// or an assignment's release followed by the first version it writes on
/// each leg.
pub(crate) fn answers(
    records: &[AuthoritativeRecordV1],
) -> Result<Vec<OrganizationRemapV1>, EngineError> {
    let mut answers = Vec::new();
    for record in records {
        match record {
            AuthoritativeRecordV1::Organization(o) => {
                answers.push(OrganizationRemapV1::Record(o.clone()));
            }
            AuthoritativeRecordV1::OrganizationAssignment(a) => match (a.supersedes, &a.value) {
                (Some(supersedes), None) => {
                    answers.push(OrganizationRemapV1::Assignment(AssignmentRemapV1 {
                        supersedes,
                        values: vec![],
                    }));
                }
                (None, Some(value)) => {
                    let (Some(OrganizationRemapV1::Assignment(remap)), [leg]) =
                        (answers.last_mut(), a.legs.as_slice())
                    else {
                        return Err(EngineError::refused("records"));
                    };
                    remap.values.push(LegAssignedValueV1 {
                        leg: *leg,
                        value: value.clone(),
                    });
                }
                _ => return Err(EngineError::refused("records")),
            },
            _ => {}
        }
    }
    Ok(answers)
}

/// The ID of a record a leg correction's or family remap's plan holds.
pub(crate) fn record_id(record: &AuthoritativeRecordV1) -> Option<RecordId> {
    use AuthoritativeRecordV1 as R;
    match record {
        R::FinancialEvent(_)
        | R::FinancialLeg(_)
        | R::ActivityAdoption(_)
        | R::Recognition(_)
        | R::Organization(_)
        | R::OrganizationAssignment(_)
        | R::RecognitionCorrectionRevision(_)
        | R::AssociationRevision(_)
        | R::Trade(_)
        | R::LoanPayment(_) => record.id(),
        _ => None,
    }
}

/// `replacing` binds the facts `retired` bound, and nothing else.
fn same_sources(
    state: &DomainState,
    retired: &ActivityAdoptionV1,
    replacing: &ActivityAdoptionV1,
) -> Result<(), EngineError> {
    same_facts(
        state,
        retired.facets.iter().map(|f| &f.source),
        replacing.facets.iter().map(|f| &f.source),
    )
}

/// The source binding of each known side of `trade`.
fn trade_sources(trade: &TradeV1) -> impl Iterator<Item = &SourceFacetBindingV1> {
    [&trade.cash, &trade.quantity]
        .into_iter()
        .filter_map(|side| match side {
            SourceValue::Known(facet) => Some(&facet.source),
            _ => None,
        })
}

/// `replacing` binds the cash fact `retired` bound and the lender's row its
/// principal leg bound, if any. An unknown principal had no leg, so a
/// resolved principal leg may bind a lender row of its own.
fn same_payment_facts(
    state: &DomainState,
    retired: &LoanPaymentRecordV1,
    replacing: &LoanPaymentRecordV1,
) -> Result<(), EngineError> {
    let lender =
        |p: &LoanPaymentRecordV1| p.principal_leg.as_ref().and_then(|leg| leg.source.clone());
    let old = std::iter::once(retired.cash.source.clone()).chain(lender(retired));
    let new = std::iter::once(replacing.cash.source.clone())
        .chain(lender(retired).and(lender(replacing)));
    same_facts(state, &old.collect::<Vec<_>>(), &new.collect::<Vec<_>>())
}

/// The trade whose recognition is `recognition`. Any other recognition,
/// such as a split adjustment or cash in lieu, has none.
fn trade_of(state: &DomainState, recognition: RecognitionId) -> Result<&TradeV1, EngineError> {
    let mut trades = state.records.values().filter_map(|record| match record {
        AuthoritativeRecordV1::Trade(t) if t.recognition == recognition => Some(t),
        _ => None,
    });
    match (trades.next(), trades.next()) {
        (Some(trade), None) => Ok(trade),
        (None, _) => Err(EngineError::version()),
        _ => Err(EngineError::refused("active_recognition").naming(recognition)),
    }
}

/// The `new` bindings bind the facts the `old` ones bound, and nothing else.
/// Each fact keeps its facet version and bound total, or binds a later
/// source revision of that facet, whose own amount the new owner's checks
/// have bound.
fn same_facts<'a>(
    state: &DomainState,
    old: impl IntoIterator<Item = &'a SourceFacetBindingV1>,
    new: impl IntoIterator<Item = &'a SourceFacetBindingV1>,
) -> Result<(), EngineError> {
    let lookup = crate::lookup::Lookup::new(state);
    let old = crate::recognition::portions(&lookup, old)?;
    let new = crate::recognition::portions(&lookup, new)?;
    if !old.keys().eq(new.keys()) {
        return Err(EngineError::refused("replacement"));
    }
    for (key, (first, _, total)) in &old {
        let (revised, _, now) = new[key];
        let kept = if revised.observation == first.observation {
            now.normalized()? == total.normalized()?
        } else {
            crate::recognition::revises(state, revised.observation, first.observation)?
        };
        if !kept {
            return Err(EngineError::refused("replacement"));
        }
    }
    Ok(())
}

/// The adoptions whose legs a correction replaced, and their replacements.
/// An adoption is retired once a `ReplacedLegs` revision names it and the
/// native index shows its recognition reversed.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ReplacedAdoptions {
    pub(crate) retired: BTreeSet<AdoptionId>,
    pub(crate) replacements: BTreeSet<AdoptionId>,
}
pub(crate) fn replaced_adoptions(state: &DomainState) -> ReplacedAdoptions {
    let mut replaced = ReplacedAdoptions {
        retired: BTreeSet::new(),
        replacements: BTreeSet::new(),
    };
    let reversed = state.accounting.as_ref().map(|index| &index.reversed);
    for record in state.records.values() {
        let AuthoritativeRecordV1::RecognitionCorrectionRevision(RecognitionCorrectionRevisionV1 {
            prior_recognition,
            remap_disposition:
                RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::Adoption(adoptions)),
            ..
        }) = record
        else {
            continue;
        };
        replaced.replacements.insert(adoptions.replacement);
        if reversed.is_some_and(|r| r.contains(prior_recognition)) {
            replaced.retired.insert(adoptions.retired);
        }
    }
    replaced
}

/// Reverse the original and add its replacement. The original recognition
/// and its legs are invalidated.
fn plan(original: &RecognitionV1, request: &CorrectionV1) -> DecisionPlan {
    DecisionPlan {
        records: request
            .replacement
            .iter()
            .cloned()
            .map(AuthoritativeRecordV1::Recognition)
            .collect(),
        invalidations: std::iter::once(RecordId::from(original.id))
            .chain(original.leg_ids.iter().map(|id| RecordId::from(*id)))
            .collect(),
        accounting: AccountingIntent::Corrections(vec![request.clone()]),
    }
}

/// Check that `replacement` reinterprets `prior`, a recognition of the legs
/// `owner` adopted: a fresh adoption of those legs under the interpretation's
/// governing policy and unresolved-equity account derives it, and its
/// external postings are the legs exactly. `admission` applies the rules of
/// a new adoption; otherwise retained history is checked against its prefix.
fn reinterpreted(
    state: &DomainState,
    owner: &ActivityAdoptionV1,
    prior: &RecognitionV1,
    replacement: &RecognitionV1,
    (governing_policy, unresolved_account): (&PolicyReferenceV1, Option<AccountId>),
    admission: bool,
) -> Result<(), EngineError> {
    let mut request = crate::recognition::restore(state, owner)?;
    request.governing_policy = governing_policy.clone();
    request.status = ActivityStatusV1::Posted(PostedActivityV1 {
        terms: RecognitionTermsV1 {
            recognition_id: replacement.id,
            lineage: prior.lineage,
            postings: replacement.postings.clone(),
            bookkeeping_date: prior.bookkeeping_date.clone(),
            date_policy: prior.date_policy.clone(),
        },
        kind: ActivityKindV1::Movement(MovementActivityV1 {
            prior_pending: owner.prior_pending(),
            unresolved_account,
        }),
    });
    let derived = crate::recognition::readopt(state, &request, admission)?;
    if derived.as_ref() != Some(replacement)
        || !crate::recognition::postings_are_legs(state, &request.legs, &prior.postings)?
        || !crate::recognition::postings_are_legs(state, &request.legs, &replacement.postings)?
    {
        return Err(EngineError::refused("replacement").naming(replacement.id));
    }
    Ok(())
}

/// The replacement is the original with only its recognition and posting
/// identities changed.
pub(crate) fn same_economics(original: &RecognitionV1, replacement: &RecognitionV1) -> bool {
    if original.postings.len() != replacement.postings.len() {
        return false;
    }
    let mut same = replacement.clone();
    same.id = original.id;
    for (new, old) in same.postings.iter_mut().zip(&original.postings) {
        new.id = old.id;
    }
    &same == original
}

/// An immutable rooted chain. The root owns historical evidence; the native
/// index proves which entries are retired and which terminal is live.
#[derive(Default)]
pub(crate) struct CorrectionChains {
    roots: BTreeMap<RecognitionId, RecognitionId>,
}
impl CorrectionChains {
    fn root_of(&self, id: RecognitionId) -> RecognitionId {
        self.roots.get(&id).copied().unwrap_or(id)
    }

    pub(crate) fn is_replacement(&self, id: RecognitionId) -> bool {
        self.root_of(id) != id
    }
}

fn original_adoption(
    state: &DomainState,
    root: RecognitionId,
) -> Result<&ActivityAdoptionV1, EngineError> {
    let mut owners = state
        .records
        .iter()
        .filter_map(|(key, record)| match record {
            AuthoritativeRecordV1::ActivityAdoption(a) if a.recognition() == Some(root) => {
                Some((key, a))
            }
            _ => None,
        });
    let (key, owner) = owners.next().ok_or_else(EngineError::version)?;
    if owners.next().is_some()
        || *key != RecordId::from(owner.id)
        || owner.opening().is_some()
        || owner.posted().is_none()
    {
        return Err(EngineError::version());
    }
    Ok(owner)
}

fn retained_recognition<'a>(
    state: &'a DomainState,
    index: &AccountingIndexV1,
    id: RecognitionId,
    field: &'static str,
) -> Result<&'a RecognitionV1, EngineError> {
    let Some(AuthoritativeRecordV1::Recognition(r)) = state.records.get(&RecordId::from(id)) else {
        return Err(EngineError::refused(field).naming(id));
    };
    let [frozen] = index
        .recognitions
        .get(&id)
        .ok_or_else(|| EngineError::refused(field).naming(id))?
        .as_slice()
    else {
        return Err(EngineError::refused(field).naming(id));
    };
    if r.id != id
        || r.kind != RecognitionKind::Activity
        || frozen.recognition_id != id
        || frozen.reverses.is_some()
        || r.postings.len() != frozen.postings.len()
    {
        return Err(EngineError::refused(field).naming(id));
    }
    for (typed, native) in r.postings.iter().zip(&frozen.postings) {
        let mut canonical = typed.clone();
        canonical.amount = typed.amount.normalized()?;
        if canonical != native.original {
            return Err(EngineError::refused(field).naming(id));
        }
    }
    Ok(r)
}

pub(crate) fn correction_chains(state: &DomainState) -> Result<CorrectionChains, EngineError> {
    // Each revision is the one edge out of its prior recognition and the one
    // edge into its replacement.
    let mut edges = BTreeMap::new();
    let mut targets = BTreeSet::new();
    for (id, record) in &state.records {
        let AuthoritativeRecordV1::RecognitionCorrectionRevision(revision) = record else {
            continue;
        };
        if revision.schema_version != revision.remap_disposition.schema_version() {
            return Err(EngineError::version());
        }
        if *id != RecordId::from(revision.id) {
            return Err(EngineError::refused("id").naming(*id));
        }
        if revision.prior_recognition == revision.replacement_recognition {
            return Err(EngineError::refused("replacement_recognition").naming(*id));
        }
        if revision.reason.trim().is_empty() {
            return Err(EngineError::refused("reason").naming(*id));
        }
        if edges.insert(revision.prior_recognition, revision).is_some() {
            return Err(EngineError::refused("prior_recognition").naming(*id));
        }
        if !targets.insert(revision.replacement_recognition) {
            return Err(EngineError::refused("replacement_recognition").naming(*id));
        }
    }
    let mut chains = CorrectionChains::default();
    if edges.is_empty() {
        return Ok(chains);
    }
    let index = state
        .accounting
        .as_ref()
        .ok_or_else(|| EngineError::refused("prior_recognition"))?;
    if index.prefix.through != state.through
        || index.prefix.domain_digest != state.domain_digest
        || index.prefix.native_head.semantics_version != 1
    {
        return Err(EngineError::refused("prior_recognition"));
    }
    let roots = edges.keys().filter(|id| !targets.contains(id));
    for &root in roots {
        if matches!(
            edges[&root].remap_disposition,
            RecognitionCorrectionRemapV1::ReplacedTrade { .. }
        ) {
            trade_chain(state, index, &edges, root, &mut chains)?;
            continue;
        }
        if let Some(payment) = crate::loans::payment_of(state, root)? {
            payment_chain(state, index, &edges, (root, payment), &mut chains)?;
            continue;
        }
        let mut owner = original_adoption(state, root)?;
        // A leg correction starts a new chain at its replacement, which its
        // new adoption owns.
        let mut chain = root;
        let mut prior_id = root;
        let mut prior = retained_recognition(state, index, prior_id, "prior_recognition")?;
        if prior.leg_ids != owner.legs || chains.roots.insert(root, root).is_some() {
            return Err(EngineError::refused("prior_recognition").naming(prior_id));
        }
        let mut posting_ids = BTreeSet::new();
        if prior
            .postings
            .iter()
            .any(|posting| !posting_ids.insert(posting.id))
        {
            return Err(EngineError::refused("prior_recognition").naming(prior_id));
        }
        while let Some(&revision) = edges.get(&prior_id) {
            let next_id = revision.replacement_recognition;
            let next = retained_recognition(state, index, next_id, "replacement_recognition")?;
            if !index.reversed.contains(&prior_id)
                || next.postings.iter().any(|p| !posting_ids.insert(p.id))
            {
                return Err(EngineError::refused("replacement_recognition").naming(next_id));
            }
            match &revision.remap_disposition {
                RecognitionCorrectionRemapV1::UnchangedStableLegs => {
                    if !same_economics(prior, next) {
                        return Err(EngineError::refused("replacement_recognition").naming(next_id));
                    }
                }
                RecognitionCorrectionRemapV1::ReinterpretedStableLegs(new) => {
                    let interpretation = (&new.governing_policy, new.unresolved_account);
                    reinterpreted(state, owner, prior, next, interpretation, false)?;
                    let request = CorrectionV1 {
                        active_recognition: prior_id,
                        replacement: vec![next.clone()],
                        remapping: vec![],
                        reason: revision.reason.clone(),
                    };
                    let change = Change::new(state, &[request], [], [])?;
                    if change.changed_accounts() != new.changed_accounts {
                        return Err(EngineError::refused("remap_disposition").naming(revision.id));
                    }
                }
                RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::Adoption(adoptions)) => {
                    let successor = original_adoption(state, next_id)?;
                    // The replacement takes over the pending adoption that
                    // the retired one consumed.
                    if owner.id != adoptions.retired
                        || successor.id != adoptions.replacement
                        || next.leg_ids != successor.legs
                        || successor.prior_pending() != owner.prior_pending()
                    {
                        return Err(EngineError::refused("remap_disposition").naming(revision.id));
                    }
                    same_sources(state, owner, successor)?;
                    owner = successor;
                    chain = next_id;
                }
                // A loan payment has its own chain, and a trade's chain holds
                // trade corrections only.
                RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::LoanPayment(_))
                | RecognitionCorrectionRemapV1::ReplacedTrade { .. } => {
                    return Err(EngineError::refused("remap_disposition").naming(revision.id));
                }
            }
            if chains.roots.insert(next_id, chain).is_some() {
                return Err(EngineError::refused("replacement_recognition").naming(next_id));
            }
            prior_id = next_id;
            prior = next;
        }
        if index.reversed.contains(&prior_id) {
            return Err(EngineError::refused("prior_recognition").naming(prior_id));
        }
    }
    // A disconnected cycle cannot be reached from a uniquely adopted root.
    if edges.keys().any(|id| !chains.roots.contains_key(id))
        || state.records.values().any(|record| {
            matches!(record,
            AuthoritativeRecordV1::ActivityAdoption(adoption)
                if adoption.recognition().is_some_and(|id| chains.is_replacement(id)))
        })
    {
        return Err(EngineError::refused("prior_recognition"));
    }
    Ok(chains)
}

/// Follow the resolutions of a loan payment from `root`, its recognition,
/// and `payment`. Each edge is a `ReplacedLegs` revision that retires a
/// payment with an unresolved portion for a payment of the same loan that
/// owns its replacement and binds its facts, and the native index shows the
/// prior reversed. Each replacement starts its own chain.
fn payment_chain(
    state: &DomainState,
    index: &AccountingIndexV1,
    edges: &BTreeMap<RecognitionId, &RecognitionCorrectionRevisionV1>,
    (root, payment): (RecognitionId, &LoanPaymentRecordV1),
    chains: &mut CorrectionChains,
) -> Result<(), EngineError> {
    let mut prior_id = root;
    let mut prior = payment;
    retained_recognition(state, index, root, "prior_recognition")?;
    if chains.roots.insert(root, root).is_some() {
        return Err(EngineError::refused("prior_recognition").naming(root));
    }
    while let Some(revision) = edges.get(&prior_id) {
        let RecognitionCorrectionRemapV1::ReplacedLegs(ReplacedLegsV1::LoanPayment(payments)) =
            &revision.remap_disposition
        else {
            return Err(EngineError::refused("remap_disposition").naming(revision.id));
        };
        let next_id = revision.replacement_recognition;
        retained_recognition(state, index, next_id, "replacement_recognition")?;
        let next = crate::loans::payment_of(state, next_id)?
            .ok_or_else(|| EngineError::refused("replacement_recognition").naming(next_id))?;
        if prior.id != payments.retired
            || next.id != payments.replacement
            || next.loan != prior.loan
            || prior.unresolved.is_none()
            || !index.reversed.contains(&prior_id)
            || chains.roots.insert(next_id, next_id).is_some()
        {
            return Err(EngineError::refused("remap_disposition").naming(revision.id));
        }
        same_payment_facts(state, prior, next)?;
        prior_id = next_id;
        prior = next;
    }
    if index.reversed.contains(&prior_id) {
        return Err(EngineError::refused("prior_recognition").naming(prior_id));
    }
    Ok(())
}

/// Follow the trade corrections from `root`, a trade's recognition. Each
/// edge retires the trade that owns its prior recognition for a trade of the
/// same position and side that owns its replacement, and the native index
/// shows the prior and every allocation it lists reversed. Each replacement
/// starts its own chain, so a later trade correction starts from the live
/// tip.
fn trade_chain(
    state: &DomainState,
    index: &AccountingIndexV1,
    edges: &BTreeMap<RecognitionId, &RecognitionCorrectionRevisionV1>,
    root: RecognitionId,
    chains: &mut CorrectionChains,
) -> Result<(), EngineError> {
    let mut prior_id = root;
    let mut prior = trade_of(state, root)?;
    retained_recognition(state, index, root, "prior_recognition")?;
    if chains.roots.insert(root, root).is_some() {
        return Err(EngineError::refused("prior_recognition").naming(root));
    }
    while let Some(revision) = edges.get(&prior_id) {
        let RecognitionCorrectionRemapV1::ReplacedTrade {
            retired_trade,
            replacement_trade,
            retired_allocations,
        } = &revision.remap_disposition
        else {
            return Err(EngineError::refused("remap_disposition").naming(revision.id));
        };
        let next_id = revision.replacement_recognition;
        retained_recognition(state, index, next_id, "replacement_recognition")?;
        let next = trade_of(state, next_id)?;
        if prior.id != *retired_trade
            || next.id != *replacement_trade
            || (next.position, next.side) != (prior.position, prior.side)
            || !index.reversed.contains(&prior_id)
            || chains.roots.insert(next_id, next_id).is_some()
        {
            return Err(EngineError::refused("remap_disposition").naming(revision.id));
        }
        for allocation in retired_allocations {
            let recognition = retained_recognition(state, index, *allocation, "remap_disposition")?;
            if !index.reversed.contains(allocation) || !basis::allocates(state, recognition) {
                return Err(EngineError::refused("remap_disposition").naming(*allocation));
            }
        }
        prior_id = next_id;
        prior = next;
    }
    if index.reversed.contains(&prior_id) {
        return Err(EngineError::refused("prior_recognition").naming(prior_id));
    }
    Ok(())
}
