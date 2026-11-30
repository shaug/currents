//! Explicit source-to-economic association admission and replay audit.
use currents_types::*;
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
    /// Validate an explicitly supplied immutable revision family without
    /// choosing an alternative by arrival order. This structural view is not
    /// financial admission, proof of prior ownership or a durable append.
    pub fn revision_chain(
        revisions: &[AssociationRevisionV1],
        root: AssociationId,
    ) -> Result<Vec<AssociationRevisionV1>, EngineError> {
        if revisions.is_empty() || revisions.len() > 16384 {
            return Err(conflict("revision"));
        }
        let mut by_id = BTreeMap::new();
        let mut successors = BTreeMap::new();
        for revision in revisions {
            if revision.schema_version != 1 {
                return Err(EngineError::version());
            }
            let named = |field: &'static str| conflict(field).naming(revision.id);
            if revision.root != root {
                return Err(named("revision.root"));
            }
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
            if revision.interpretation.authority != AuthorityKind::Owner {
                return Err(named("revision.interpretation.authority"));
            }
            if revision.interpretation.kind != DecisionKind::Interpretation {
                return Err(named("revision.interpretation.kind"));
            }
            if revision.interpretation.reason.trim().is_empty()
                || revision.interpretation.reason.len() > 4096
            {
                return Err(named("revision.interpretation.reason"));
            }
            if by_id.insert(revision.id, revision).is_some() {
                return Err(named("revision.id"));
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
            match revision.prior_revision {
                None if revision.id == root => {}
                Some(prior) if revision.id != root && prior != revision.id => {
                    if successors.insert(prior, revision.id).is_some() {
                        return Err(named("revision.prior_revision"));
                    }
                }
                _ => return Err(named("revision.prior_revision")),
            }
        }
        let first = by_id
            .get(&root)
            .ok_or_else(|| conflict("revision.root").naming(root))?;
        let mut current = root;
        let mut seen = BTreeSet::new();
        let mut ordered = Vec::with_capacity(revisions.len());
        loop {
            if !seen.insert(current) {
                return Err(conflict("revision.prior_revision").naming(current));
            }
            let revision = by_id
                .get(&current)
                .ok_or_else(|| conflict("revision.prior_revision").naming(current))?;
            if revision.kind != first.kind {
                return Err(conflict("revision.kind").naming(revision.id));
            }
            ordered.push((*revision).clone());
            match successors.get(&current) {
                Some(next) => current = *next,
                None => break,
            }
        }
        if ordered.len() != revisions.len() {
            return Err(conflict("revision.prior_revision"));
        }
        Ok(ordered)
    }
}

impl IdentityEngine {
    /// Exact currently ordered source version. Parser/capture identity is not
    /// economic identity, and receipt order cannot resolve competing revisions.
    pub fn captured_facet(
        state: &DomainState,
        binding: &CapturedFacetBindingV1,
        unit: UnitId,
    ) -> Result<ResolvedCapturedFacetV1, EngineError> {
        let Some(AuthoritativeRecordV1::RelationshipCapture(capture)) =
            state.records.get(&binding.capture.into())
        else {
            return Err(unresolved(binding));
        };
        if capture.id != binding.capture || capture.schema_version != 1 {
            return Err(unresolved(binding));
        }
        let mut versions = BTreeMap::<String, RelationshipSourceRowV1>::new();
        for record in state.records.values() {
            let AuthoritativeRecordV1::RelationshipCapture(candidate) = record else {
                continue;
            };
            if candidate.source != capture.source {
                continue;
            }
            RelationshipSourceRowV1::validate_all("rows", &candidate.rows)
                .map_err(|e| e.naming(candidate.id))?;
            let Some(AuthoritativeRecordV1::ImportReceipt(receipt)) =
                state.records.get(&candidate.receipt_id.into())
            else {
                return Err(unresolved(binding).naming(candidate.receipt_id));
            };
            if candidate.schema_version != 1
                || receipt.source != candidate.source
                || receipt.adapter_version != "synthetic-relationships/1"
                || !matches!(receipt.parser_version.as_str(), "1" | "2")
                || receipt.contents != vec![candidate.raw.clone()]
                || receipt.result != ImportResult::Complete
            {
                return Err(unresolved(binding).naming(candidate.receipt_id));
            }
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
    ) -> Result<ResolvedCapturedFacetV1, EngineError> {
        let Some(AuthoritativeRecordV1::RelationshipCapture(capture)) =
            state.records.get(&binding.capture.into())
        else {
            return Err(unresolved(binding));
        };
        let Some(AuthoritativeRecordV1::ImportReceipt(receipt)) =
            state.records.get(&capture.receipt_id.into())
        else {
            return Err(unresolved(binding).naming(capture.receipt_id));
        };
        if capture.id != binding.capture {
            return Err(unresolved(binding));
        }
        crate::relationship_evidence::validate_metadata(capture, receipt)?;
        let row = crate::relationship_parse::retained_row(state, binding)?;
        let facet = row
            .facets
            .iter()
            .find(|facet| facet.lineage == binding.facet)
            .ok_or_else(|| unresolved(binding))?;
        let definition = crate::catalog::unit(state, unit)?;
        let date: TemporalValue = serde_json::from_value(
            serde_json::json!({"kind":"Date","civil":row.effective,"original_text":row.effective}),
        )
        .map_err(|_| unresolved(binding))?;
        Ok(ResolvedCapturedFacetV1 {
            fact_key: serde_json::to_string(&(&capture.source, &row.source_record, &facet.lineage))
                .map_err(|_| unresolved(binding))?,
            amount: facet
                .exact_amount(&definition)
                .map_err(|e| e.naming(capture.id))?,
            role: facet.role,
            group: facet.group.clone(),
            effective: date,
            status: row.status,
        })
    }
}
/// The current revision of each association family, by root.
pub(crate) fn current_heads(
    state: &DomainState,
) -> Result<BTreeMap<AssociationId, AssociationRevisionV1>, EngineError> {
    let mut families = BTreeMap::<AssociationId, Vec<AssociationRevisionV1>>::new();
    for record in state.records.values() {
        if let AuthoritativeRecordV1::AssociationRevision(r) = record {
            families.entry(r.root).or_default().push(r.clone());
        }
    }
    let mut heads = BTreeMap::new();
    for (root, revisions) in families {
        let head = IdentityEngine::revision_chain(&revisions, root)?
            .pop()
            .ok_or_else(|| EngineError::refused("revision"))?;
        heads.insert(root, head);
    }
    Ok(heads)
}
/// The captured facts these current family revisions allocate. Only current
/// heads own capacity; prior snapshots never consume it a second time.
pub(crate) fn held_facts<'a>(
    state: &DomainState,
    heads: impl IntoIterator<Item = &'a AssociationRevisionV1>,
) -> Result<BTreeSet<String>, EngineError> {
    let mut held = BTreeSet::new();
    for edge in heads.into_iter().flat_map(|h| &h.captured_allocations) {
        let fact = IdentityEngine::retained_facet(state, &edge.source, edge.allocated.unit_id)?;
        held.insert(fact.fact_key);
    }
    Ok(held)
}
impl IdentityEngine {
    pub fn associate(
        state: &DomainState,
        request: &AssociationRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        if request.revision.kind == RelationshipKind::Duplicate {
            crate::association_duplicates::plan(state, request)
        } else {
            crate::association_admission::initial(state, request)
        }
    }
}

impl IdentityEngine {
    /// Check combined current ownership against a reconstructed native prefix.
    /// Each historical transition is separately admitted against its own prefix;
    /// this final audit must not reinterpret old evidence using the latest parser.
    pub fn audit(state: &DomainState) -> Result<(), EngineError> {
        let mut families = BTreeMap::<AssociationId, Vec<AssociationRevisionV1>>::new();
        let mut reemissions = Vec::new();
        for (id, record) in &state.records {
            match record {
                AuthoritativeRecordV1::AssociationRevision(revision) => {
                    if *id != RecordId::from(revision.id) {
                        return Err(conflict("id").naming(revision.id));
                    }
                    families
                        .entry(revision.root)
                        .or_default()
                        .push(revision.clone());
                }
                AuthoritativeRecordV1::SegmentReemission(link) => reemissions.push(link),
                _ => {}
            }
        }
        if families.is_empty() && reemissions.is_empty() {
            return Ok(());
        }
        let index = state
            .accounting
            .as_ref()
            .ok_or_else(|| conflict("revision"))?;
        if index.prefix.through != state.through
            || index.prefix.domain_digest != state.domain_digest
        {
            return Err(conflict("revision"));
        }
        // A segment replacement reversed each original and issued it again.
        // One family revision retires the original and names the re-emission,
        // which the family accepts as current only with identical economics.
        for link in reemissions {
            let (
                Some(AuthoritativeRecordV1::Recognition(original)),
                Some(AuthoritativeRecordV1::Recognition(again)),
            ) = (
                state.records.get(&link.original.into()),
                state.records.get(&link.replacement.into()),
            )
            else {
                return Err(conflict("original").naming(link.original));
            };
            if !index.reversed.contains(&original.id)
                || !crate::correction::same_economics(original, again)
                || !families.values().flatten().any(|revision| {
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
        for (root, revisions) in families {
            let chain = Self::revision_chain(&revisions, root)?;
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
                    || index.recognitions.get(id).is_none_or(Vec::is_empty)
                    || !matches!(state.records.get(&(*id).into()),Some(AuthoritativeRecordV1::Recognition(r)) if r.id == *id)
                {
                    return Err(conflict("revision.recognitions").naming(*id));
                }
            }
            for edge in &current.captured_allocations {
                let fact = Self::retained_facet(state, &edge.source, edge.allocated.unit_id)?;
                if facts
                    .insert(fact.fact_key, root)
                    .is_some_and(|owner| owner != root)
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
