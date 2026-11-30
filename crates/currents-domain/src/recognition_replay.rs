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

/// What one record's check reads from the next projection, before the
/// prior projection plans it again.
enum Gathered {
    /// No input from the next projection, or no plan at all.
    Nothing,
    /// A plan the record's check derived from both projections.
    Planned(Option<DecisionPlan>),
    Adoption(Box<ActivityRequestV1>),
    Security(Box<SecurityDeclarationV1>),
    Trade(Box<TradeRequestV1>),
    Exchange(Box<FxRequestV1>),
    Disposal(Box<DisposalBasisRequestV1>),
    Transfer(Box<LotTransferRequestV1>),
    Action(Box<CorporateActionRequestV1>),
    Loan(Box<LoanPaymentV1>),
    Receipt(ImportReceiptV1),
    Association {
        events: Vec<FinancialEventV1>,
        legs: Vec<FinancialLegV1>,
        recognitions: Vec<RecognitionV1>,
    },
}

/// Read what `record`'s check needs from the next projection. A record that
/// needs both projections is checked here completely.
fn gather(
    transition: &mut Transition,
    record: &AuthoritativeRecordV1,
    commit: &DomainCommitV1,
) -> Result<Gathered, EngineError> {
    if let Some((prior, next)) = transition.both()
        && let Some(planned) = gather_both(prior, next, record, commit)?
    {
        return Ok(planned);
    }
    gather_next(transition.next(), record)
}

/// The whole plan of a record whose check reads both projections, or
/// `None` for any other record.
fn gather_both(
    prior: &DomainState,
    next: &DomainState,
    record: &AuthoritativeRecordV1,
    commit: &DomainCommitV1,
) -> Result<Option<Gathered>, EngineError> {
    let planned = match record {
        AuthoritativeRecordV1::AccountCatalogRevision(revision) => {
            let Some(AuthoritativeRecordV1::AccountComponent(root)) =
                next.records.get(&revision.component_id.into())
            else {
                return Err(EngineError::invalid());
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
                    return Err(EngineError::invalid());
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
        AuthoritativeRecordV1::RecognitionCorrectionRevision(revision) => {
            let Some(AuthoritativeRecordV1::Recognition(replacement)) = next
                .records
                .get(&RecordId::from(revision.replacement_recognition))
            else {
                return Err(EngineError::invalid());
            };
            // The bounded slice is one owner and replacement, in a fixed order.
            let [
                owner,
                adopted,
                AuthoritativeRecordV1::FrozenAccountingManifest(_),
            ] = commit.records.as_slice()
            else {
                return Err(EngineError::invalid());
            };
            if owner != record
                || adopted != &AuthoritativeRecordV1::Recognition(replacement.clone())
            {
                return Err(EngineError::invalid());
            }
            // A reinterpretation is derived again under the governing
            // policy and unresolved account its revision records.
            let plan = crate::correction::CorrectionEngine::readmit(
                prior,
                revision,
                &CorrectionV1 {
                    active_recognition: revision.prior_recognition,
                    replacement: vec![replacement.clone()],
                    remapping: vec![],
                    reason: revision.reason.clone(),
                },
                &[],
            )?;
            // The commit records exactly the invalidations derived again.
            if commit.command_result.effects.invalidations != plan.invalidations {
                return Err(EngineError::invalid());
            }
            Some(plan)
        }
        AuthoritativeRecordV1::HoldingsSnapshot(snapshot) => Some(
            crate::investments::holdings::readmit(prior, next, snapshot)?,
        ),
        AuthoritativeRecordV1::FxRates(rates) => {
            Some(crate::fx::readmit_rates(prior, next, rates)?)
        }
        AuthoritativeRecordV1::Reinvestment(link) => Some(
            crate::investments::actions::readmit_reinvestment(prior, next, link)?,
        ),
        AuthoritativeRecordV1::ManualObservation(observation) => {
            Some(crate::manual::readmit(prior, next, observation)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(Gathered::Planned(planned)))
}

fn gather_next(
    next: &DomainState,
    record: &AuthoritativeRecordV1,
) -> Result<Gathered, EngineError> {
    Ok(match record {
        AuthoritativeRecordV1::ActivityAdoption(adoption) => {
            Gathered::Adoption(Box::new(restore(next, adoption)?))
        }
        // A new security's commit also declares its unit; a revision
        // declares nothing.
        AuthoritativeRecordV1::Security(security) if security.prior_revision.is_none() => {
            Gathered::Security(Box::new(declaration_in(next, security)?))
        }
        AuthoritativeRecordV1::Trade(trade) => Gathered::Trade(Box::new(
            crate::investments::replay::trade_request(next, trade)?,
        )),
        AuthoritativeRecordV1::FxExchange(exchange) => {
            Gathered::Exchange(Box::new(crate::fx::request(next, exchange)?))
        }
        AuthoritativeRecordV1::DisposalBasis(basis) => {
            Gathered::Disposal(Box::new(crate::investments::basis::request(next, basis)?))
        }
        AuthoritativeRecordV1::LotTransfer(moved) => Gathered::Transfer(Box::new(
            crate::investments::basis::transfer_request(next, moved)?,
        )),
        AuthoritativeRecordV1::CorporateAction(action) => Gathered::Action(Box::new(
            crate::investments::actions::action_request(next, action)?,
        )),
        AuthoritativeRecordV1::LoanPayment(payment) => {
            Gathered::Loan(Box::new(crate::loans::request_of(next, payment)?))
        }
        // Two revisions of one family version share an ID, so the
        // projection must keep exactly this one.
        AuthoritativeRecordV1::DatasetPolicyRevision(revision) => {
            if next.records.get(&revision.id.into()) != Some(record) {
                return Err(EngineError::invalid());
            }
            Gathered::Nothing
        }
        AuthoritativeRecordV1::RelationshipParseRevision(p) => {
            let Some(AuthoritativeRecordV1::ImportReceipt(r)) =
                next.records.get(&p.receipt_id.into())
            else {
                return Err(EngineError::invalid());
            };
            Gathered::Receipt(r.clone())
        }
        AuthoritativeRecordV1::RelationshipCapture(capture) => {
            let Some(AuthoritativeRecordV1::ImportReceipt(receipt)) =
                next.records.get(&capture.receipt_id.into())
            else {
                return Err(EngineError::invalid());
            };
            crate::relationship_evidence::validate_metadata(capture, receipt)?;
            Gathered::Receipt(receipt.clone())
        }
        AuthoritativeRecordV1::AssociationRevision(revision)
            if revision.kind != RelationshipKind::Duplicate =>
        {
            let mut legs = Vec::new();
            let mut events = Vec::new();
            for id in &revision.legs {
                let Some(AuthoritativeRecordV1::FinancialLeg(leg)) =
                    next.records.get(&(*id).into())
                else {
                    return Err(EngineError::invalid());
                };
                let Some(AuthoritativeRecordV1::FinancialEvent(event)) =
                    next.records.get(&leg.event_id.into())
                else {
                    return Err(EngineError::invalid());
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
                    return Err(EngineError::invalid());
                };
                recognitions.push(recognition.clone());
            }
            Gathered::Association {
                events,
                legs,
                recognitions,
            }
        }
        _ => Gathered::Nothing,
    })
}

/// Plan `record` again against the prior projection from what `gather` read.
fn plan(
    prior: &DomainState,
    record: &AuthoritativeRecordV1,
    gathered: Gathered,
    commit: &DomainCommitV1,
) -> Result<Option<DecisionPlan>, EngineError> {
    Ok(match (record, gathered) {
        (_, Gathered::Planned(plan)) => plan,
        (AuthoritativeRecordV1::ActivityAdoption(_), Gathered::Adoption(request)) => {
            Some(RecognitionEngine::adopt(prior, &request)?)
        }
        (AuthoritativeRecordV1::PendingExpiry(expiry), _) => {
            Some(crate::expiry::PendingExpiryEngine::expire(prior, expiry)?)
        }
        (AuthoritativeRecordV1::Security(_), Gathered::Security(declaration)) => {
            Some(InvestmentEngine::declare_security(prior, &declaration)?)
        }
        (AuthoritativeRecordV1::Security(security), _) => {
            Some(InvestmentEngine::revise_security(prior, security)?)
        }
        (AuthoritativeRecordV1::Position(position), _) => {
            Some(InvestmentEngine::declare_position(prior, position)?)
        }
        (AuthoritativeRecordV1::Trade(_), Gathered::Trade(request)) => {
            Some(InvestmentEngine::recognize(prior, &request)?)
        }
        (AuthoritativeRecordV1::FxExchange(_), Gathered::Exchange(request)) => {
            Some(crate::fx::FxEngine::recognize(prior, &request)?)
        }
        (AuthoritativeRecordV1::DisposalBasis(_), Gathered::Disposal(request)) => {
            Some(crate::investments::BasisEngine::adopt(prior, &request)?)
        }
        (AuthoritativeRecordV1::LotTransfer(_), Gathered::Transfer(request)) => {
            Some(crate::investments::BasisEngine::transfer(prior, &request)?)
        }
        (AuthoritativeRecordV1::CorporateAction(_), Gathered::Action(request)) => {
            Some(InvestmentEngine::act(prior, &request)?)
        }
        (AuthoritativeRecordV1::LoanPayment(_), Gathered::Loan(request)) => {
            Some(crate::loans::LoanEngine::recognize(prior, &request)?)
        }
        // A revision is the plan the engine derives again from the prior
        // prefix.
        (AuthoritativeRecordV1::DatasetPolicyRevision(revision), _) => {
            Some(PolicyEngine::set(prior, &request_of(revision))?)
        }
        (AuthoritativeRecordV1::RelationshipParseRevision(p), Gathered::Receipt(r)) => {
            Some(crate::relationship_parse::plan(prior, p, &r)?)
        }
        (AuthoritativeRecordV1::RelationshipCapture(capture), Gathered::Receipt(receipt)) => {
            if prior.records.contains_key(&capture.id.into())
                || prior.records.contains_key(&receipt.id.into())
            {
                return Err(EngineError::invalid());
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
        (AuthoritativeRecordV1::AssociationRevision(revision), Gathered::Nothing)
            if revision.kind == RelationshipKind::Duplicate =>
        {
            Some(crate::associations::IdentityEngine::associate(
                prior,
                &AssociationRequestV1 {
                    revision: revision.clone(),
                    events: vec![],
                    legs: vec![],
                    recognitions: vec![],
                    remapping: crate::correction::answers(&commit.records)?,
                },
            )?)
        }
        (
            AuthoritativeRecordV1::AssociationRevision(revision),
            Gathered::Association {
                events,
                legs,
                recognitions,
            },
        ) => Some(crate::associations::IdentityEngine::associate(
            prior,
            &AssociationRequestV1 {
                revision: revision.clone(),
                events,
                legs,
                recognitions,
                // The commit's organization records answer the
                // organization on the legs a remap retires.
                remapping: crate::correction::answers(&commit.records)?,
            },
        )?),
        _ => None,
    })
}

pub(crate) fn validate_transition(
    transition: &mut Transition,
    commit: &DomainCommitV1,
) -> Result<(), EngineError> {
    if let Some((prior, next)) = transition.both() {
        // A successor segment owns its whole commit: the plan derived again from
        // the prior prefix must match every record.
        if let Some(successor) = commit.records.iter().find_map(|record| match record {
            AuthoritativeRecordV1::AccountingSegment(s) if s.prior_segment.is_some() => Some(s),
            _ => None,
        }) {
            return crate::segments::readmit(prior, next, commit, successor);
        }
        // So does a correction that replaces a recognition's legs or a trade.
        if let Some(revision) = commit.records.iter().find_map(|record| match record {
            AuthoritativeRecordV1::RecognitionCorrectionRevision(r)
                if matches!(
                    r.remap_disposition,
                    RecognitionCorrectionRemapV1::ReplacedLegs { .. }
                        | RecognitionCorrectionRemapV1::ReplacedTrade { .. }
                ) =>
            {
                Some(r)
            }
            _ => None,
        }) {
            return crate::correction::readmit_replaced(prior, commit, revision);
        }
        // So does a split correction.
        if let Some(correction) = commit.records.iter().find_map(|record| match record {
            AuthoritativeRecordV1::SplitCorrection(c) => Some(c),
            _ => None,
        }) {
            return crate::investments::actions::readmit_correction(
                prior, next, commit, correction,
            );
        }
        // So does a reconciliation claim, confirmation or dispute.
        if commit.records.iter().any(|record| {
            matches!(
                record,
                AuthoritativeRecordV1::ReconciliationClaim(_)
                    | AuthoritativeRecordV1::ReconciliationDisposition(_)
            )
        }) {
            return crate::reconciliation::readmit(prior, commit);
        }
    }
    // Only a segment replacement or a correction invalidates a claim, and
    // each derives its invalidations again. A later input change in a claim's
    // scope shows in its dependency digest instead.
    let corrects = commit.records.iter().any(|record| {
        matches!(
            record,
            AuthoritativeRecordV1::RecognitionCorrectionRevision(_)
        )
    });
    if !corrects
        && commit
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
        return Err(EngineError::invalid());
    }
    // Read every record's input from the next projection first, then plan
    // each against the prior one, in record order. A failed read surfaces
    // where its plan would run, so errors keep their record order.
    let gathered: Vec<Result<Gathered, EngineError>> = commit
        .records
        .iter()
        .map(|record| gather(transition, record, commit))
        .collect();
    let mut emitted = Vec::new();
    let prior = transition.prior();
    for (record, gathered) in commit.records.iter().zip(gathered) {
        if let Some(plan) = plan(prior, record, gathered?, commit)? {
            for expected in plan.records {
                if !commit.records.contains(&expected) || emitted.contains(&expected) {
                    return Err(EngineError::invalid());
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
            | AuthoritativeRecordV1::RecognitionCorrectionRevision(_)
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
            | AuthoritativeRecordV1::SplitCorrection(_)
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
