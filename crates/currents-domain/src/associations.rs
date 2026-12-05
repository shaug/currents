//! Explicit source-to-economic association admission and replay audit.
use crate::organization::next_revision;
use currents_types::{
    associations::{
        AssociationRequestV1, AssociationRevisionV1, CapturedFacetBindingV1, FactKey,
        RelationshipCaptureV1, RelationshipSourceRowV1, ResolvedCapturedFacet,
    },
    errors::{EngineError, ErrorClass},
    evidence::RelationshipKind,
    ids::{AssociationId, UnitId},
    ledger::SegmentReemissionV1,
    results::DecisionPlan,
    state::DomainState,
};
use std::collections::{BTreeMap, BTreeSet};
pub struct IdentityEngine;
fn conflict(field: &'static str) -> EngineError {
    EngineError {
        class: ErrorClass::AllocationConflict,
        ..EngineError::refused(field)
    }
}
/// A captured binding that no current, complete capture resolves.
fn unresolved(binding: &CapturedFacetBindingV1) -> EngineError {
    conflict("revision.captured_allocations.source").naming(binding.capture)
}
impl IdentityEngine {
    /// Check one revision's own bounds and that it follows `current`, the
    /// current revision of its identity, without choosing an alternative by
    /// arrival order. With no current revision it is a first revision, its
    /// own identity at version 1; otherwise it names `current` as its prior,
    /// one version after it, and keeps its kind. This structural view is not
    /// financial admission, proof of prior ownership or a durable append.
    pub fn check_revision(
        revision: &AssociationRevisionV1,
        current: Option<&AssociationRevisionV1>,
    ) -> Result<(), EngineError> {
        let named = |field: &'static str| conflict(field).naming(revision.id);
        if revision.legs.is_empty() || revision.legs.len() > 1024 {
            return Err(named("revision.legs"));
        }
        if revision.allocations.len() > 16384 {
            return Err(named("revision.allocations"));
        }
        if revision.retired_recognitions.len() > 16384 {
            return Err(named("revision.retired_recognitions"));
        }
        if revision.governing_policy.version == 0 {
            return Err(named("revision.governing_policy"));
        }
        if !crate::recognition::owner_decision(&revision.interpretation) {
            return Err(named("revision.interpretation"));
        }
        let legs: BTreeSet<_> = revision.legs.iter().copied().collect();
        let retired: BTreeSet<_> = revision.retired_recognitions.iter().copied().collect();
        if legs.len() != revision.legs.len() {
            return Err(named("revision.legs"));
        }
        if retired.len() != revision.retired_recognitions.len() {
            return Err(named("revision.retired_recognitions"));
        }
        if revision
            .allocations
            .iter()
            .any(|edge| !legs.contains(&edge.leg))
        {
            return Err(named("revision.allocations"));
        }
        if revision.survivor.is_some_and(|id| !legs.contains(&id)) {
            return Err(named("revision.survivor"));
        }
        let follows = next_revision(revision.id, current.map(|c| (c.id, &c.revision)))?;
        if revision.revision != follows {
            return Err(named("revision.revision"));
        }
        if current.is_some_and(|c| c.kind != revision.kind) {
            return Err(named("revision.kind"));
        }
        Ok(())
    }
}

impl IdentityEngine {
    /// Exact currently ordered source version. Parser/capture identity is not
    /// economic identity, and receipt order cannot resolve competing revisions.
    pub fn captured_facet(
        state: &DomainState,
        binding: &CapturedFacetBindingV1,
        unit: UnitId,
    ) -> Result<ResolvedCapturedFacet, EngineError> {
        let Some(capture) = state.records().find(binding.capture) else {
            return Err(unresolved(binding));
        };
        let mut versions = BTreeMap::<String, RelationshipSourceRowV1>::new();
        for candidate in state.records().of::<RelationshipCaptureV1>() {
            if candidate.source != capture.source {
                continue;
            }
            RelationshipSourceRowV1::validate_all("rows", &candidate.rows)
                .map_err(|e| e.naming(candidate.id))?;
            let Some(receipt) = state.records().find(candidate.receipt_id) else {
                return Err(unresolved(binding).naming(candidate.receipt_id));
            };
            crate::relationship_evidence::validate_metadata(candidate, receipt)
                .map_err(|_| unresolved(binding).naming(candidate.receipt_id))?;
            for row in &candidate.rows {
                if row.source_record != binding.source_record {
                    continue;
                }
                if versions
                    .get(&row.source_revision)
                    .is_some_and(|old| old != row)
                {
                    return Err(unresolved(binding));
                }
                versions.insert(row.source_revision.clone(), row.clone());
                if versions.len() > 16384 {
                    return Err(unresolved(binding));
                }
            }
        }
        let mut heads: BTreeSet<_> = versions.keys().cloned().collect();
        for row in versions.values() {
            if let Some(prior) = &row.prior_revision {
                if !versions.contains_key(prior) {
                    return Err(unresolved(binding));
                }
                heads.remove(prior);
            }
        }
        if heads.len() != 1 || !heads.contains(&binding.source_revision) {
            return Err(unresolved(binding));
        }
        let mut seen = BTreeSet::new();
        let mut current = Some(binding.source_revision.as_str());
        while let Some(version) = current {
            if !seen.insert(version) {
                return Err(unresolved(binding));
            }
            current = versions
                .get(version)
                .ok_or_else(|| unresolved(binding))?
                .prior_revision
                .as_deref();
        }
        if seen.len() != versions.len() {
            return Err(unresolved(binding));
        }
        crate::relationship_parse::require_current(state, binding)?;
        Self::retained_facet(state, binding, unit)
    }
    /// Resolve immutable captured evidence, not eligibility for a new decision.
    /// New admission must additionally use `captured_facet`'s revision ordering.
    pub fn retained_facet(
        state: &DomainState,
        binding: &CapturedFacetBindingV1,
        unit: UnitId,
    ) -> Result<ResolvedCapturedFacet, EngineError> {
        let Some(capture) = state.records().find(binding.capture) else {
            return Err(unresolved(binding));
        };
        let Some(receipt) = state.records().find(capture.receipt_id) else {
            return Err(unresolved(binding).naming(capture.receipt_id));
        };
        crate::relationship_evidence::validate_metadata(capture, receipt)?;
        let row = crate::relationship_parse::retained_row(state, binding)?;
        let facet = row
            .facets
            .iter()
            .find(|facet| facet.lineage == binding.facet)
            .ok_or_else(|| unresolved(binding))?;
        let definition = crate::catalog::unit(state, unit)?;
        Ok(ResolvedCapturedFacet {
            fact_key: FactKey {
                source: capture.source.clone(),
                source_record: row.source_record.clone(),
                facet: facet.lineage.clone(),
            },
            amount: facet
                .exact_amount(&definition)
                .map_err(|e| e.naming(capture.id))?,
            role: facet.role,
            group: facet.group.clone(),
            effective: row.effective_date().ok_or_else(|| unresolved(binding))?,
            status: row.status,
        })
    }
}
/// The identity of every association family: its first revision's ID.
fn identities(state: &DomainState) -> impl Iterator<Item = AssociationId> + '_ {
    state
        .records()
        .of::<AssociationRevisionV1>()
        .filter(|r| r.revision.prior.is_none())
        .map(|r| r.id)
}
/// The current revision of each association family, by identity.
pub(crate) fn current_heads(state: &DomainState) -> BTreeMap<AssociationId, AssociationRevisionV1> {
    identities(state)
        .filter_map(|identity| Some((identity, state.records().current(identity)?.clone())))
        .collect()
}
/// The current revision of each association family, in identity order.
pub(crate) fn current_revisions(
    state: &DomainState,
) -> impl Iterator<Item = &AssociationRevisionV1> {
    identities(state).filter_map(|identity| state.records().current(identity))
}
/// The captured facts these current family revisions allocate. Only current
/// heads own capacity; prior snapshots never consume it a second time.
pub(crate) fn held_facts<'a>(
    state: &DomainState,
    heads: impl IntoIterator<Item = &'a AssociationRevisionV1>,
) -> Result<BTreeSet<FactKey>, EngineError> {
    let mut held = BTreeSet::new();
    for edge in heads.into_iter().flat_map(|h| &h.captured_allocations) {
        let fact = IdentityEngine::retained_facet(state, &edge.source, edge.allocated.unit_id())?;
        held.insert(fact.fact_key);
    }
    Ok(held)
}
impl IdentityEngine {
    pub fn associate(
        state: &DomainState,
        request: &AssociationRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        // A revision of a current `Refund` family goes to the refund planner
        // whatever its kind, which refuses any kind change.
        let family = state.records().current(request.revision.revision.identity);
        match (request.revision.kind, family.map(|f| f.kind)) {
            (RelationshipKind::Refund, _) | (_, Some(RelationshipKind::Refund)) => {
                crate::association_refunds::plan(state, request)
            }
            (RelationshipKind::Duplicate, _) => crate::association_duplicates::plan(state, request),
            _ => crate::association_admission::initial(state, request),
        }
    }
}

impl IdentityEngine {
    /// Check combined current ownership against a reconstructed native prefix.
    /// Each historical transition is separately admitted against its own prefix;
    /// this final audit must not reinterpret old evidence using the latest parser.
    pub fn audit(state: &DomainState) -> Result<(), EngineError> {
        let families: Vec<Vec<&AssociationRevisionV1>> = identities(state)
            .map(|identity| state.records().revisions(identity).collect())
            .collect();
        let reemissions: Vec<_> = state.records().of::<SegmentReemissionV1>().collect();
        if families.is_empty() && reemissions.is_empty() {
            return Ok(());
        }
        let index = state.accounting().ok_or_else(|| conflict("revision"))?;
        if index.prefix.through != state.through()
            || index.prefix.domain_digest != state.domain_digest()
        {
            return Err(conflict("revision"));
        }
        // A segment replacement reversed each original and issued it again.
        // One family revision retires the original and names the re-emission,
        // which the family accepts as current only with identical economics.
        for link in reemissions {
            let (Some(original), Some(again)) = (
                state.records().find(link.original),
                state.records().find(link.replacement),
            ) else {
                return Err(conflict("original").naming(link.original));
            };
            if !index.reversed.contains(&original.id)
                || !crate::correction::same_economics(original, again)
                || !families.iter().flatten().any(|revision| {
                    revision.retired_recognitions.contains(&original.id)
                        && revision.recognitions.contains(&again.id)
                })
            {
                return Err(conflict("original").naming(original.id));
            }
        }
        let mut facts = BTreeMap::new();
        let mut active = BTreeSet::new();
        let mut retired = BTreeSet::new();
        for chain in families {
            for pair in chain.windows(2) {
                if pair[1]
                    .retired_recognitions
                    .iter()
                    .copied()
                    .collect::<BTreeSet<_>>()
                    != pair[0].recognitions.iter().copied().collect()
                {
                    return Err(conflict("revision.retired_recognitions").naming(pair[1].id));
                }
            }
            for revision in &chain {
                for id in &revision.retired_recognitions {
                    if !retired.insert(*id)
                        || !index.reversed.contains(id)
                        || !index.recognitions.contains_key(id)
                    {
                        return Err(conflict("revision.retired_recognitions").naming(*id));
                    }
                }
            }
            let current = chain.last().ok_or_else(|| conflict("revision"))?;
            for id in &current.recognitions {
                if !active.insert(*id)
                    || index.reversed.contains(id)
                    || !index.recognitions.contains_key(id)
                    || state.records().find(*id).is_none()
                {
                    return Err(conflict("revision.recognitions").naming(*id));
                }
            }
            for edge in &current.captured_allocations {
                let fact = Self::retained_facet(state, &edge.source, edge.allocated.unit_id())?;
                let family = current.revision.identity;
                if facts
                    .insert(fact.fact_key, family)
                    .is_some_and(|owner| owner != family)
                {
                    return Err(conflict("revision.captured_allocations").naming(current.id));
                }
            }
        }
        if !active.is_disjoint(&retired) {
            return Err(conflict("revision.recognitions"));
        }
        Ok(())
    }
}
