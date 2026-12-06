//! Admission of a `Refund` family: the owner links one purchase leg to the
//! refund legs that return part or all of it. The link changes no accounting.
use crate::associations::IdentityEngine;
use currents_types::{
    associations::AssociationRequestV1,
    errors::EngineError,
    evidence::RelationshipKind,
    ids::LegId,
    ledger::UnitKind,
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
};
use std::collections::BTreeSet;

fn legs() -> EngineError {
    EngineError::refused("revision.legs")
}

/// Plan one revision of a `Refund` family. Its legs are the purchase, a live
/// outflow in a currency, then one or more live refunds of it in that
/// currency that total at most the purchase. A later revision keeps the
/// purchase. No leg sits in another current `Refund` family whose legs
/// are all live.
pub(crate) fn plan(
    state: &DomainState,
    request: &AssociationRequestV1,
) -> Result<DecisionPlan, EngineError> {
    let r = &request.revision;
    let family = r.revision.identity;
    let current = state.records().current(family);
    if r.kind != RelationshipKind::Refund
        || current.is_some_and(|c| c.kind != RelationshipKind::Refund)
    {
        return Err(EngineError::refused("revision.kind"));
    }
    for (field, empty) in [
        ("events", request.events.is_empty()),
        ("legs", request.legs.is_empty()),
        ("recognitions", request.recognitions.is_empty()),
        ("remapping", request.remapping.is_empty()),
        ("revision.allocations", r.allocations.is_empty()),
        (
            "revision.captured_allocations",
            r.captured_allocations.is_empty(),
        ),
        ("revision.recognitions", r.recognitions.is_empty()),
        ("revision.residuals", r.residuals.is_empty()),
        (
            "revision.superseded_adoptions",
            r.superseded_adoptions.is_empty(),
        ),
        (
            "revision.retired_recognitions",
            r.retired_recognitions.is_empty(),
        ),
        ("revision.survivor", r.survivor.is_none()),
    ] {
        if !empty {
            return Err(EngineError::refused(field));
        }
    }
    let Some((purchase, refunds)) = r.legs.split_first() else {
        return Err(legs());
    };
    let distinct: BTreeSet<_> = r.legs.iter().collect();
    if refunds.is_empty() || distinct.len() != r.legs.len() {
        return Err(legs());
    }
    IdentityEngine::check_revision(r, current)?;
    if state.records().contains_key(&r.id.into()) {
        return Err(EngineError::refused("revision.id").naming(r.id));
    }
    if crate::policy::governing_policy(state, &r.governing_policy).is_none() {
        return Err(EngineError::refused("revision.governing_policy"));
    }
    if current.is_some_and(|c| c.legs.first() != Some(purchase)) {
        return Err(legs().naming(*purchase));
    }
    let index = state
        .accounting()
        .ok_or_else(|| EngineError::refused("revision"))?;
    if index.prefix.through != state.through() {
        return Err(EngineError::refused("revision"));
    }
    let live = |id: LegId| match state.records().find(id) {
        Some(leg) if crate::dependencies::live(state, &index.reversed, leg) => Ok(leg),
        _ => Err(legs().naming(id)),
    };
    let bought = live(*purchase)?;
    let unit = bought.movement.unit_id();
    if bought.movement.coefficient() >= 0
        || crate::catalog::unit(state, unit)?.kind != UnitKind::Currency
    {
        return Err(legs().naming(*purchase));
    }
    // The purchase plus its refunds stays at or below zero.
    let mut left = bought.movement;
    for id in refunds {
        let refund = live(*id)?;
        if refund.movement.unit_id() != unit || refund.movement.coefficient() <= 0 {
            return Err(legs().naming(*id));
        }
        left = left.checked_add(&refund.movement, "revision.legs")?;
    }
    if left.coefficient() > 0 {
        return Err(legs());
    }
    for other in crate::refunds::linking(state) {
        if other.revision.identity == family {
            continue;
        }
        if let Some(shared) = r.legs.iter().find(|id| other.legs.contains(id)) {
            return Err(legs().naming(*shared));
        }
    }
    Ok(DecisionPlan {
        records: vec![AuthoritativeRecordV1::AssociationRevision(r.clone())],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Owner link of refunds to their purchase".into(),
        }),
    })
}
