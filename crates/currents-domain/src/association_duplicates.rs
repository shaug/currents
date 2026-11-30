//! Explicit N-way deduplication of already adopted economic movements.
use crate::{associations::IdentityEngine, recognition::RecognitionEngine};
use currents_types::{
    associations::{AssociationRequestV1, AssociationRevisionV1, FacetAllocationModeV1},
    commands::{AccountingIntent, DecisionPlan},
    errors::EngineError,
    evidence::RelationshipKind,
    ids::RecordId,
    ledger::CorrectionV1,
    records::AuthoritativeRecordV1,
    state::DomainState,
};
use std::collections::BTreeSet;
pub(crate) fn plan(
    state: &DomainState,
    request: &AssociationRequestV1,
) -> Result<DecisionPlan, EngineError> {
    let r = &request.revision;
    IdentityEngine::revision_chain(std::slice::from_ref(r), r.root)?;
    if r.kind != RelationshipKind::Duplicate {
        return Err(EngineError::refused("revision.kind"));
    }
    if r.prior_revision.is_some() {
        return Err(EngineError::refused("revision.prior_revision"));
    }
    if !request.events.is_empty() {
        return Err(EngineError::refused("events"));
    }
    if !request.legs.is_empty() {
        return Err(EngineError::refused("legs"));
    }
    if !request.recognitions.is_empty() {
        return Err(EngineError::refused("recognitions"));
    }
    if !r.captured_allocations.is_empty() {
        return Err(EngineError::refused("revision.captured_allocations"));
    }
    if !r.residuals.is_empty() {
        return Err(EngineError::refused("revision.residuals"));
    }
    if !request.remapping.is_empty() {
        return Err(EngineError::refused("remapping"));
    }
    if r.legs.len() < 2 {
        return Err(EngineError::refused("revision.legs"));
    }
    if r.allocations.len() != r.legs.len() {
        return Err(EngineError::refused("revision.allocations"));
    }
    if state.records().contains_key(&r.id.into()) {
        return Err(EngineError::refused("revision.id").naming(r.id));
    }
    if !state
        .dataset_policies()
        .contains_key(&(r.governing_policy.id, r.governing_policy.version))
    {
        return Err(EngineError::refused("revision.governing_policy"));
    }
    let survivor = r
        .survivor
        .ok_or_else(|| EngineError::refused("revision.survivor"))?;
    let Some(chosen) = state.records().find(survivor) else {
        return Err(EngineError::refused("revision.survivor").naming(survivor));
    };
    let index = state
        .accounting()
        .ok_or_else(|| EngineError::refused("revision"))?;
    if index.prefix.through != state.through() {
        return Err(EngineError::refused("revision"));
    }
    let adoptions = RecognitionEngine::audit(state)?;
    let mut retired = BTreeSet::new();
    let mut superseded = BTreeSet::new();
    let mut owner = None;
    let mut covered = BTreeSet::new();
    for leg_id in &r.legs {
        let Some(leg) = state.records().find(*leg_id) else {
            return Err(EngineError::refused("revision.legs").naming(*leg_id));
        };
        if leg.account_id != chosen.account_id {
            return Err(EngineError::refused("revision.legs").naming(*leg_id));
        }
        if leg.movement.normalized()? != chosen.movement.normalized()? {
            return Err(EngineError::refused("revision.legs").naming(*leg_id));
        }
        if state
            .records()
            .of::<AssociationRevisionV1>()
            .any(|v| v.legs.contains(leg_id))
        {
            return Err(EngineError::refused("revision.legs").naming(*leg_id));
        }
        let owners: Vec<_> = adoptions
            .iter()
            .filter(|a| a.legs.contains(leg_id))
            .collect();
        if owners.len() != 1 {
            return Err(EngineError::refused("revision.legs").naming(*leg_id));
        }
        let adoption = owners[0];
        if adoption.posted().is_none()
            || adoption.legs != vec![*leg_id]
            || adoption.facets.len() != 1
            || adoption.opening().is_some()
        {
            return Err(EngineError::refused("revision.legs").naming(adoption.id));
        }
        let recognition = adoption
            .recognition()
            .ok_or_else(|| EngineError::refused("revision.legs").naming(adoption.id))?;
        if index.reversed.contains(&recognition)
            || index
                .recognitions
                .get(&recognition)
                .is_none_or(Vec::is_empty)
        {
            return Err(EngineError::refused("revision.legs").naming(adoption.id));
        }
        if *leg_id == survivor {
            owner = Some(recognition);
        } else {
            if !retired.insert(recognition) {
                return Err(
                    EngineError::refused("revision.retired_recognitions").naming(recognition)
                );
            }
            if !superseded.insert(adoption.id) {
                return Err(
                    EngineError::refused("revision.superseded_adoptions").naming(adoption.id)
                );
            }
        }
        let source = &adoption.facets[0].source;
        let fact = crate::recognition::fact(state, source)?;
        if !covered.insert(fact) {
            return Err(EngineError::refused("revision.allocations").naming(*leg_id));
        }
        let edges: Vec<_> = r
            .allocations
            .iter()
            .filter(|edge| edge.source == *source)
            .collect();
        if edges.len() != 1 {
            return Err(EngineError::refused("revision.allocations").naming(*leg_id));
        }
        if edges[0].leg != survivor
            || edges[0].mode != FacetAllocationModeV1::Corroborating
            || edges[0].allocated.normalized()? != chosen.movement.normalized()?
        {
            return Err(EngineError::refused("revision.allocations").naming(*leg_id));
        }
    }
    if r.recognitions != vec![owner.ok_or_else(|| EngineError::refused("revision.recognitions"))?] {
        return Err(EngineError::refused("revision.recognitions"));
    }
    if retired != r.retired_recognitions.iter().copied().collect()
        || retired.len() != r.retired_recognitions.len()
    {
        return Err(EngineError::refused("revision.retired_recognitions"));
    }
    if superseded != r.superseded_adoptions.iter().copied().collect()
        || superseded.len() != r.superseded_adoptions.len()
    {
        return Err(EngineError::refused("revision.superseded_adoptions"));
    }
    // A merge retires each redundant leg's recognition as a correction does,
    // so it refuses either half of a reinvested dividend just as corrections
    // do: retiring one half alone would leave the link naming a superseded
    // adoption (C11).
    if retired
        .iter()
        .any(|id| crate::investments::actions::reinvested(state, *id))
    {
        return Err(EngineError::version());
    }
    // Current organization on a redundant leg must move or be released first.
    let redundant = r
        .legs
        .iter()
        .filter(|leg| **leg != survivor)
        .copied()
        .collect();
    let questions = crate::dependents::organization_on(state, &redundant);
    if !questions.is_empty() {
        return Err(crate::dependents::organized(&questions));
    }
    Ok(DecisionPlan {
        records: vec![AuthoritativeRecordV1::AssociationRevision(r.clone())],
        invalidations: r.legs.iter().map(|id| RecordId::from(*id)).collect(),
        accounting: AccountingIntent::Corrections(
            r.retired_recognitions
                .iter()
                .map(|id| CorrectionV1 {
                    active_recognition: *id,
                    replacement: vec![],
                    remapping: vec![],
                    reason: r.interpretation.reason.clone(),
                })
                .collect(),
        ),
    })
}
