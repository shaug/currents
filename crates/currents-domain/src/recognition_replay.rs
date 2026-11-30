//! C08 replay admission uses the exact prior prefix, never a later repaired state.
use crate::{
    catalog::CatalogEngine,
    investments::{InvestmentEngine, quantity::declaration_in},
    policy::{PolicyEngine, request_of},
    recognition::{RecognitionEngine, restore},
};
use currents_types::*;

/// The prior and next projections of one commit. `Separate` holds both.
/// `Turning` holds one state that its `Delta` turns between them, so a
/// commit is checked without copying the projection.
pub(crate) enum Transition<'a> {
    Separate {
        prior: &'a DomainState,
        next: &'a DomainState,
    },
    Turning {
        state: &'a mut DomainState,
        delta: &'a mut crate::replay::Delta,
    },
}
impl Transition<'_> {
    fn next(&mut self) -> &DomainState {
        match self {
            Self::Separate { next, .. } => next,
            Self::Turning { state, delta } => {
                delta.turn_to_next(state);
                state
            }
        }
    }
    fn prior(&mut self) -> &DomainState {
        match self {
            Self::Separate { prior, .. } => prior,
            Self::Turning { state, delta } => {
                delta.turn_to_prior(state);
                state
            }
        }
    }
    fn both(&self) -> Option<(&DomainState, &DomainState)> {
        match self {
            Self::Separate { prior, next } => Some((prior, next)),
            Self::Turning { .. } => None,
        }
    }
}

/// A record whose check reads the prior and next projections together. A
/// commit that holds one needs `Transition::Separate`.
pub(crate) fn needs_both(record: &AuthoritativeRecordV1) -> bool {
    matches!(
        record,
        AuthoritativeRecordV1::AccountingSegment(AccountingSegmentV1 {
            prior_segment: Some(_),
            ..
        }) | AuthoritativeRecordV1::RecognitionCorrectionRevision(_)
            | AuthoritativeRecordV1::SplitCorrection(_)
            | AuthoritativeRecordV1::ReconciliationClaim(_)
            | AuthoritativeRecordV1::ReconciliationDisposition(_)
            | AuthoritativeRecordV1::AccountCatalogRevision(_)
            | AuthoritativeRecordV1::HoldingsSnapshot(_)
            | AuthoritativeRecordV1::FxRates(_)
            | AuthoritativeRecordV1::Reinvestment(_)
            | AuthoritativeRecordV1::ManualObservation(_)
            | AuthoritativeRecordV1::Organization(_)
            | AuthoritativeRecordV1::OrganizationAssignment(_)
            | AuthoritativeRecordV1::OrganizationProposal(_)
            | AuthoritativeRecordV1::RuleDefinition(_)
            | AuthoritativeRecordV1::RuleGrant(_)
    )
}

/// Check `commit` against the prior projection. A `trail` of the prior
/// projection's audits lets an adoption's plan skip the audit of every
/// earlier adoption.
pub(crate) fn validate_transition(
    transition: &mut Transition,
    commit: &DomainCommitV1,
    trail: Option<&crate::audit_trail::AuditTrail>,
) -> Result<(), EngineError> {
    // A whole-commit kind owns its commit: the plan derived again from the
    // prior prefix is every record before the manifest, with the same
    // invalidations.
    if let Some((prior, next)) = transition.both()
        && let Some(plan) = whole_commit_plan(prior, next, commit)?
    {
        let [
            records @ ..,
            AuthoritativeRecordV1::FrozenAccountingManifest(_),
        ] = commit.records.as_slice()
        else {
            return Err(EngineError::refused("records"));
        };
        if records != plan.records.as_slice() {
            return Err(EngineError::refused("records"));
        }
        if commit.command_result.effects.invalidations != plan.invalidations {
            return Err(EngineError::refused("command_result.effects.invalidations"));
        }
        return Ok(());
    }
    // Only a whole-commit kind invalidates a claim, and each derives its
    // invalidations again. A later input change in a claim's scope shows in
    // its dependency digest instead.
    if commit
        .command_result
        .effects
        .invalidations
        .iter()
        .any(|id| {
            matches!(
                transition.next().records.get(id),
                Some(AuthoritativeRecordV1::ReconciliationClaim(_))
            )
        })
    {
        return Err(EngineError::refused("command_result.effects.invalidations"));
    }
    let mut emitted = Vec::new();
    for record in &commit.records {
        // Each check reads its input from the next projection into an owned
        // value before it plans against the prior one.
        let plan = match record {
            AuthoritativeRecordV1::AccountCatalogRevision(revision) => {
                let (prior, next) = transition
                    .both()
                    .ok_or_else(|| EngineError::refused("records"))?;
                let Some(AuthoritativeRecordV1::AccountComponent(root)) =
                    next.records.get(&revision.component_id.into())
                else {
                    return Err(EngineError::refused("records").naming(revision.component_id));
                };
                // Independent plans share the prior prefix. Their combined
                // projection must still have one chain and unambiguous aliases.
                CatalogEngine::current(next, revision.component_id)?;
                // Only a creation request declares overlaps, and no two
                // totals in the combined projection list one part.
                let overlaps = if prior.records.contains_key(&revision.component_id.into()) {
                    vec![]
                } else {
                    root.overlapping_components.clone()
                };
                for part in &overlaps {
                    let listed = next.records.values().filter(|r| {
                        matches!(r, AuthoritativeRecordV1::AccountComponent(t) if t.overlapping_components.contains(part))
                    });
                    if listed.count() != 1 {
                        return Err(EngineError::refused("records").naming(revision.component_id));
                    }
                }
                Some(CatalogEngine::set(
                    prior,
                    &CatalogRequestV1 {
                        schema_version: 1,
                        revision_id: revision.id,
                        prior_revision: revision.prior_revision,
                        catalog: revision.catalog.clone(),
                        ownership: root.ownership.clone(),
                        origin: revision.origin.clone(),
                        overlaps,
                    },
                )?)
            }
            AuthoritativeRecordV1::ActivityAdoption(adoption) => {
                let request = restore(transition.next(), adoption)?;
                let prior = transition.prior();
                Some(match trail {
                    Some(trail) => RecognitionEngine::adopt_traced(prior, &request, trail)?,
                    None => RecognitionEngine::adopt(prior, &request)?,
                })
            }
            AuthoritativeRecordV1::PendingExpiry(expiry) => Some(
                crate::expiry::PendingExpiryEngine::expire(transition.prior(), expiry)?,
            ),
            // A new security's commit also declares its unit; a revision
            // declares nothing.
            AuthoritativeRecordV1::Security(security) if security.prior_revision.is_none() => {
                let declaration = declaration_in(transition.next(), security)?;
                Some(InvestmentEngine::declare_security(
                    transition.prior(),
                    &declaration,
                )?)
            }
            AuthoritativeRecordV1::Security(security) => Some(InvestmentEngine::revise_security(
                transition.prior(),
                security,
            )?),
            AuthoritativeRecordV1::Position(position) => Some(InvestmentEngine::declare_position(
                transition.prior(),
                position,
            )?),
            AuthoritativeRecordV1::Trade(trade) => {
                let request = crate::investments::replay::trade_request(transition.next(), trade)?;
                Some(InvestmentEngine::recognize(transition.prior(), &request)?)
            }
            AuthoritativeRecordV1::FxExchange(exchange) => {
                let request = crate::fx::request(transition.next(), exchange)?;
                Some(crate::fx::FxEngine::recognize(
                    transition.prior(),
                    &request,
                )?)
            }
            AuthoritativeRecordV1::DisposalBasis(basis) => {
                let request = crate::investments::basis::request(transition.next(), basis)?;
                Some(crate::investments::BasisEngine::adopt(
                    transition.prior(),
                    &request,
                )?)
            }
            AuthoritativeRecordV1::LotTransfer(moved) => {
                let request =
                    crate::investments::basis::transfer_request(transition.next(), moved)?;
                Some(crate::investments::BasisEngine::transfer(
                    transition.prior(),
                    &request,
                )?)
            }
            AuthoritativeRecordV1::HoldingsSnapshot(snapshot) => {
                let (prior, next) = transition
                    .both()
                    .ok_or_else(|| EngineError::refused("records"))?;
                Some(crate::investments::holdings::readmit(
                    prior, next, snapshot,
                )?)
            }
            AuthoritativeRecordV1::FxRates(rates) => {
                let (prior, next) = transition
                    .both()
                    .ok_or_else(|| EngineError::refused("records"))?;
                Some(crate::fx::readmit_rates(prior, next, rates)?)
            }
            AuthoritativeRecordV1::Reinvestment(link) => {
                let (prior, next) = transition
                    .both()
                    .ok_or_else(|| EngineError::refused("records"))?;
                Some(crate::investments::actions::readmit_reinvestment(
                    prior, next, link,
                )?)
            }
            AuthoritativeRecordV1::CorporateAction(action) => {
                let request =
                    crate::investments::actions::action_request(transition.next(), action)?;
                Some(InvestmentEngine::act(transition.prior(), &request)?)
            }
            AuthoritativeRecordV1::ManualObservation(observation) => {
                let (prior, next) = transition
                    .both()
                    .ok_or_else(|| EngineError::refused("records"))?;
                Some(crate::manual::readmit(prior, next, observation)?)
            }
            AuthoritativeRecordV1::LoanPayment(payment) => {
                let request = crate::loans::request_of(transition.next(), payment)?;
                Some(crate::loans::LoanEngine::recognize(
                    transition.prior(),
                    &request,
                )?)
            }
            // A revision is the plan the engine derives again from the prior
            // prefix. Two revisions of one family version share an ID, so the
            // projection must keep exactly this one.
            AuthoritativeRecordV1::DatasetPolicyRevision(revision) => {
                if transition.next().records.get(&revision.id.into()) != Some(record) {
                    return Err(EngineError::refused("records").naming(revision.id));
                }
                Some(PolicyEngine::set(
                    transition.prior(),
                    &request_of(revision),
                )?)
            }
            AuthoritativeRecordV1::RelationshipParseRevision(p) => {
                let Some(AuthoritativeRecordV1::ImportReceipt(r)) =
                    transition.next().records.get(&p.receipt_id.into()).cloned()
                else {
                    return Err(EngineError::refused("records").naming(p.receipt_id));
                };
                Some(crate::relationship_parse::plan(transition.prior(), p, &r)?)
            }
            AuthoritativeRecordV1::RelationshipCapture(capture) => {
                let Some(AuthoritativeRecordV1::ImportReceipt(receipt)) = transition
                    .next()
                    .records
                    .get(&capture.receipt_id.into())
                    .cloned()
                else {
                    return Err(EngineError::refused("records").naming(capture.receipt_id));
                };
                crate::relationship_evidence::validate_metadata(capture, &receipt)?;
                let prior = transition.prior();
                if prior.records.contains_key(&capture.id.into())
                    || prior.records.contains_key(&receipt.id.into())
                {
                    return Err(EngineError::refused("records").naming(capture.id));
                }
                Some(DecisionPlan {
                    records: vec![
                        AuthoritativeRecordV1::ImportReceipt(receipt),
                        record.clone(),
                    ],
                    invalidations: vec![],
                    accounting: AccountingIntent::NoEffect(NoEffectV1 {
                        reason: "Retained descriptive relationship source only".into(),
                    }),
                })
            }
            AuthoritativeRecordV1::AssociationRevision(revision)
                if revision.kind == RelationshipKind::Duplicate =>
            {
                Some(crate::associations::IdentityEngine::associate(
                    transition.prior(),
                    &AssociationRequestV1 {
                        revision: revision.clone(),
                        events: vec![],
                        legs: vec![],
                        recognitions: vec![],
                        remapping: crate::correction::answers(&commit.records)?,
                    },
                )?)
            }
            AuthoritativeRecordV1::AssociationRevision(revision) => {
                let next = transition.next();
                let mut legs = Vec::new();
                let mut events = Vec::new();
                for id in &revision.legs {
                    let Some(AuthoritativeRecordV1::FinancialLeg(leg)) =
                        next.records.get(&(*id).into())
                    else {
                        return Err(EngineError::refused("records").naming(*id));
                    };
                    let Some(AuthoritativeRecordV1::FinancialEvent(event)) =
                        next.records.get(&leg.event_id.into())
                    else {
                        return Err(EngineError::refused("records").naming(leg.event_id));
                    };
                    if !events.contains(event) {
                        events.push(event.clone());
                    }
                    legs.push(leg.clone());
                }
                let mut recognitions = Vec::new();
                for id in &revision.recognitions {
                    let Some(AuthoritativeRecordV1::Recognition(recognition)) =
                        next.records.get(&(*id).into())
                    else {
                        return Err(EngineError::refused("records").naming(*id));
                    };
                    recognitions.push(recognition.clone());
                }
                Some(crate::associations::IdentityEngine::associate(
                    transition.prior(),
                    &AssociationRequestV1 {
                        revision: revision.clone(),
                        events,
                        legs,
                        recognitions,
                        // The commit's organization records answer the
                        // organization on the legs a remap retires.
                        remapping: crate::correction::answers(&commit.records)?,
                    },
                )?)
            }
            _ => None,
        };
        if let Some(plan) = plan {
            for expected in plan.records {
                if !commit.records.contains(&expected) || emitted.contains(&expected) {
                    return Err(EngineError::refused("records"));
                }
                emitted.push(expected);
            }
        }
    }
    let next = transition.next();
    // One lookup serves every recognition's account roles below.
    let lookup = crate::lookup::Lookup::new(next);
    for record in &commit.records {
        let requires_owner = match record {
            AuthoritativeRecordV1::AccountCatalogRevision(_)
            | AuthoritativeRecordV1::ActivityAdoption(_)
            | AuthoritativeRecordV1::RelationshipCapture(_)
            | AuthoritativeRecordV1::RelationshipParseRevision(_)
            | AuthoritativeRecordV1::AssociationRevision(_)
            | AuthoritativeRecordV1::PendingExpiry(_)
            | AuthoritativeRecordV1::AccountingSegment(_)
            | AuthoritativeRecordV1::SegmentReemission(_)
            | AuthoritativeRecordV1::Security(_)
            | AuthoritativeRecordV1::Position(_)
            | AuthoritativeRecordV1::Trade(_)
            | AuthoritativeRecordV1::FxExchange(_)
            | AuthoritativeRecordV1::DisposalBasis(_)
            | AuthoritativeRecordV1::LotTransfer(_)
            | AuthoritativeRecordV1::FxRates(_)
            | AuthoritativeRecordV1::HoldingsSnapshot(_)
            | AuthoritativeRecordV1::Reinvestment(_)
            | AuthoritativeRecordV1::CorporateAction(_)
            | AuthoritativeRecordV1::DatasetPolicyRevision(_)
            | AuthoritativeRecordV1::ManualObservation(_)
            | AuthoritativeRecordV1::LoanPayment(_) => true,
            // Only a security declaration declares a security unit.
            AuthoritativeRecordV1::UnitCatalog(catalog) => catalog
                .units
                .iter()
                .any(|unit| unit.kind == UnitKind::Security),
            AuthoritativeRecordV1::FinancialLeg(l) => !l.allocations.is_empty(),
            // A recognition that moves a security quantity or a basis needs
            // an owner even when it binds no evidence, as a split adjustment
            // or a disposal basis does.
            AuthoritativeRecordV1::Recognition(r) => {
                !r.evidence_allocations.is_empty()
                    || !r.leg_ids.is_empty()
                    || crate::investments::quantity::holds_quantity(next, r)?
                    || crate::investments::basis::moves_basis(&lookup, r)?
            }
            _ => false,
        };
        if requires_owner && !emitted.contains(record) {
            return Err(EngineError::version());
        }
    }
    Ok(())
}

/// The plan replay derives again for a commit that one record owns whole: a
/// successor segment, a recognition correction, a split correction, or a
/// reconciliation claim, confirmation or dispute.
fn whole_commit_plan(
    prior: &DomainState,
    next: &DomainState,
    commit: &DomainCommitV1,
) -> Result<Option<DecisionPlan>, EngineError> {
    for record in &commit.records {
        let plan = match record {
            AuthoritativeRecordV1::AccountingSegment(s) if s.prior_segment.is_some() => {
                crate::segments::replayed(prior, next, commit, s)?
            }
            AuthoritativeRecordV1::RecognitionCorrectionRevision(_) => {
                crate::correction::replayed(prior, commit)?
            }
            AuthoritativeRecordV1::SplitCorrection(correction) => {
                crate::investments::actions::replayed_correction(prior, next, correction)?
            }
            AuthoritativeRecordV1::ReconciliationClaim(_)
            | AuthoritativeRecordV1::ReconciliationDisposition(_) => {
                crate::reconciliation::replayed(prior, commit)?
            }
            _ => continue,
        };
        return Ok(Some(plan));
    }
    Ok(None)
}
