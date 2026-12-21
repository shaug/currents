//! C08 replay admission uses the exact prior prefix, never a later repaired state.
use crate::{
    agent_access::AgentAccessEngine,
    catalog::CatalogEngine,
    dataset::{DatasetEngine, define_request},
    investments::{InvestmentEngine, quantity::declaration_in},
    policy::{PolicyEngine, request_of},
    recognition::{RecognitionEngine, restore},
    replay::both,
};
use currents_types::{
    associations::AssociationRequestV1,
    errors::EngineError,
    evidence::RelationshipKind,
    ledger::{AccountComponentV1, UnitKind},
    policy::DeclareCurrencyV1,
    recognition::CatalogRequestV1,
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, DomainCommitV1, NoEffectV1},
    state::Transition,
};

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
    if let Some(plan) = whole_commit_plan(transition, commit)? {
        return crate::ReplayEngine::check_plan(commit, &plan);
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
                transition.after().records().get(id),
                Some(AuthoritativeRecordV1::ReconciliationClaim(_))
            )
        })
    {
        return Err(EngineError::refused("command_result.effects.invalidations"));
    }
    // Synthetic history and test planners write a dataset definition and
    // currency catalogs without the setup commands, so replay derives a setup
    // plan only for a commit a command wrote, which holds its decision.
    let commanded = !commit.decisions.is_empty();
    let mut emitted = Vec::new();
    for record in &commit.records {
        // Each check reads its input from the next projection into an owned
        // value before it plans against the prior one.
        let plan = match record {
            AuthoritativeRecordV1::AccountCatalogRevision(revision) => {
                let (prior, next) = both(transition);
                let Some(root) = next.records().find(revision.component_id) else {
                    return Err(EngineError::refused("records").naming(revision.component_id));
                };
                // Independent plans share the prior prefix. Their combined
                // projection must still have unambiguous aliases.
                crate::catalog::validate_aliases(next, &revision.catalog)?;
                // Only a creation request declares overlaps, and no two
                // totals in the combined projection list one part.
                let overlaps = if prior.contains_key(&revision.component_id.into()) {
                    vec![]
                } else {
                    root.overlapping_components.clone()
                };
                for part in &overlaps {
                    let listed = next
                        .records()
                        .of::<AccountComponentV1>()
                        .filter(|t| t.overlapping_components.contains(part));
                    if listed.count() != 1 {
                        return Err(EngineError::refused("records").naming(revision.component_id));
                    }
                }
                let request = CatalogRequestV1 {
                    revision_id: revision.id,
                    prior_revision: revision.revision.prior,
                    catalog: revision.catalog.clone(),
                    ownership: root.ownership.clone(),
                    origin: revision.origin.clone(),
                    overlaps,
                };
                Some(CatalogEngine::set(transition.prior(), &request)?)
            }
            AuthoritativeRecordV1::ActivityAdoption(adoption) => {
                let request = restore(transition.after(), adoption)?;
                Some(RecognitionEngine::adopt_traced(
                    transition.prior(),
                    &request,
                    trail,
                )?)
            }
            AuthoritativeRecordV1::PendingExpiry(expiry) => {
                let prior = transition.prior();
                Some(match trail {
                    Some(trail) => {
                        crate::expiry::PendingExpiryEngine::expire_traced(prior, expiry, trail)?
                    }
                    None => crate::expiry::PendingExpiryEngine::expire(prior, expiry)?,
                })
            }
            // A new security's commit also declares its unit; a revision
            // declares nothing.
            AuthoritativeRecordV1::Security(security) if security.revision.prior.is_none() => {
                let declaration = declaration_in(transition.after(), security)?;
                Some(InvestmentEngine::declare_security(
                    transition.prior(),
                    &declaration,
                )?)
            }
            AuthoritativeRecordV1::Security(security) => Some(InvestmentEngine::revise_security(
                transition.prior(),
                security,
            )?),
            // A dataset's setup is its first commit. Its stored calendar
            // stands, whatever timezone database the engine bundles now.
            AuthoritativeRecordV1::Dataset(definition) if commanded => {
                let request = define_request(&commit.records, definition)?;
                Some(DatasetEngine::replay(
                    transition.prior(),
                    definition.id,
                    &request,
                    &definition.household_calendar,
                )?)
            }
            // A catalog of one currency that a command wrote after setup
            // declares that currency. Setup's own catalog has no dataset
            // before it.
            AuthoritativeRecordV1::UnitCatalog(catalog)
                if commanded
                    && crate::policy::dataset(transition.prior()).is_ok()
                    && (catalog.units.iter()).all(|unit| unit.kind == UnitKind::Currency) =>
            {
                let [unit] = catalog.units.as_slice() else {
                    return Err(EngineError::refused("records").naming(catalog.id));
                };
                Some(DatasetEngine::declare_currency(
                    transition.prior(),
                    &DeclareCurrencyV1 {
                        unit_catalog: catalog.id,
                        unit: unit.clone(),
                    },
                )?)
            }
            AuthoritativeRecordV1::Position(position) => Some(InvestmentEngine::declare_position(
                transition.prior(),
                position,
            )?),
            AuthoritativeRecordV1::Trade(trade) => {
                let request = crate::investments::replay::trade_request(transition.after(), trade)?;
                Some(InvestmentEngine::recognize(transition.prior(), &request)?)
            }
            AuthoritativeRecordV1::FxExchange(exchange) => {
                let request = crate::fx::request(transition.after(), exchange)?;
                Some(crate::fx::FxEngine::recognize(
                    transition.prior(),
                    &request,
                )?)
            }
            AuthoritativeRecordV1::DisposalBasis(basis) => {
                let request = crate::investments::basis::request(transition.after(), basis)?;
                Some(crate::investments::BasisEngine::adopt(
                    transition.prior(),
                    &request,
                )?)
            }
            AuthoritativeRecordV1::LotTransfer(moved) => {
                let request =
                    crate::investments::basis::transfer_request(transition.after(), moved)?;
                Some(crate::investments::BasisEngine::transfer(
                    transition.prior(),
                    &request,
                )?)
            }
            AuthoritativeRecordV1::HoldingsSnapshot(snapshot) => {
                Some(crate::investments::holdings::readmit(transition, snapshot)?)
            }
            AuthoritativeRecordV1::FxRates(rates) => {
                Some(crate::fx::readmit_rates(transition, rates)?)
            }
            AuthoritativeRecordV1::Reinvestment(link) => Some(
                crate::investments::actions::readmit_reinvestment(transition, link, trail)?,
            ),
            AuthoritativeRecordV1::CorporateAction(action) => {
                let request =
                    crate::investments::actions::action_request(transition.after(), action)?;
                Some(InvestmentEngine::act(transition.prior(), &request)?)
            }
            AuthoritativeRecordV1::ManualObservation(observation) => {
                Some(crate::manual::readmit(transition, observation)?)
            }
            AuthoritativeRecordV1::LoanPayment(payment) => {
                let request = crate::loans::request_of(transition.after(), payment)?;
                Some(crate::loans::LoanEngine::recognize(
                    transition.prior(),
                    &request,
                )?)
            }
            // A revision is the plan the engine derives again from the prior
            // prefix. Two revisions of one family version share an ID, so the
            // projection must keep exactly this one.
            AuthoritativeRecordV1::DatasetPolicyRevision(revision) => {
                if transition.after().records().get(&revision.id.into()) != Some(record) {
                    return Err(EngineError::refused("records").naming(revision.id));
                }
                Some(PolicyEngine::set(
                    transition.prior(),
                    &request_of(revision),
                )?)
            }
            // A grant is the plan the engine derives again from the prior
            // prefix. Two grants of one version share an ID, so the
            // projection must keep exactly this one.
            AuthoritativeRecordV1::AgentAccess(grant) => {
                if transition.after().records().get(&grant.id.into()) != Some(record) {
                    return Err(EngineError::refused("records").naming(grant.id));
                }
                Some(AgentAccessEngine::set(
                    transition.prior(),
                    &crate::agent_access::request_of(grant),
                )?)
            }
            AuthoritativeRecordV1::RelationshipParseRevision(p) => {
                let Some(r) = transition.after().records().find(p.receipt_id).cloned() else {
                    return Err(EngineError::refused("records").naming(p.receipt_id));
                };
                Some(crate::relationship_parse::plan(transition.prior(), p, &r)?)
            }
            AuthoritativeRecordV1::RelationshipCapture(capture) => {
                let Some(receipt) = transition
                    .after()
                    .records()
                    .find(capture.receipt_id)
                    .cloned()
                else {
                    return Err(EngineError::refused("records").naming(capture.receipt_id));
                };
                crate::relationship_evidence::validate_metadata(capture, &receipt)?;
                let prior = transition.prior();
                if prior.records().contains_key(&capture.id.into())
                    || prior.records().contains_key(&receipt.id.into())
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
                if matches!(
                    revision.kind,
                    RelationshipKind::Duplicate | RelationshipKind::Refund
                ) =>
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
                let next = transition.after();
                let mut legs = Vec::new();
                let mut events = Vec::new();
                for id in &revision.legs {
                    let Some(leg) = next.records().find(*id) else {
                        return Err(EngineError::refused("records").naming(*id));
                    };
                    let Some(event) = next.records().find(leg.event_id) else {
                        return Err(EngineError::refused("records").naming(leg.event_id));
                    };
                    if !events.contains(event) {
                        events.push(event.clone());
                    }
                    legs.push(leg.clone());
                }
                let mut recognitions = Vec::new();
                for id in &revision.recognitions {
                    let Some(recognition) = next.records().find(*id) else {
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
    let next = transition.after();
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
            | AuthoritativeRecordV1::AgentAccess(_)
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
                    || crate::investments::basis::moves_basis(next, r)?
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
    transition: &mut Transition,
    commit: &DomainCommitV1,
) -> Result<Option<DecisionPlan>, EngineError> {
    for record in &commit.records {
        let plan = match record {
            AuthoritativeRecordV1::AccountingSegment(s) if s.prior_segment.is_some() => {
                crate::segments::replayed(transition, commit, s)?
            }
            AuthoritativeRecordV1::RecognitionCorrectionRevision(_) => {
                crate::correction::replayed(transition.prior(), commit)?
            }
            AuthoritativeRecordV1::SplitCorrection(correction) => {
                crate::investments::actions::replayed_correction(transition, correction)?
            }
            AuthoritativeRecordV1::ReconciliationClaim(_)
            | AuthoritativeRecordV1::ReconciliationDisposition(_) => {
                crate::reconciliation::replayed(transition.prior(), commit)?
            }
            _ => continue,
        };
        return Ok(Some(plan));
    }
    Ok(None)
}
