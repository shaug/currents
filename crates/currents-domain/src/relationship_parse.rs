//! Explicit synthetic interpretation revisions. Original source evidence and
//! economic identity remain immutable; publication has no financial effect.
use currents_types::{
    associations::{
        CapturedFacetBindingV1, RELATIONSHIP_CORRECTION_MEDIA, RELATIONSHIP_CORRECTION_PARSER,
        RelationshipCaptureV1, RelationshipCorrectionProfileV1, RelationshipParseBatchV1,
        RelationshipParseRevisionV1, RelationshipSourceRowV1,
    },
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    evidence::{EvidenceContentV1, ImportReceiptV1, ImportResult},
    ids::{CaptureId, Digest, RecordId},
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::SourceValue,
};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;

pub struct ValidatedRelationshipParseV1(RelationshipParseBatchV1);
impl ValidatedRelationshipParseV1 {
    pub fn new(batch: RelationshipParseBatchV1) -> Result<Self, EngineError> {
        metadata(&batch.revision, &batch.receipt)?;
        let id = batch.revision.id;
        if batch.contents.len() != 1 {
            return Err(EngineError::refused("contents").naming(id));
        }
        let c = &batch.contents[0];
        let p = &batch.revision.profile;
        if c.bytes.len() > 1_048_576 {
            return Err(EngineError::refused("contents").naming(id));
        }
        if c.digest != p.digest {
            return Err(EngineError::refused("profile.digest").naming(id));
        }
        if c.bytes.len() as u64 != p.byte_count.0 {
            return Err(EngineError::refused("profile.byte_count").naming(id));
        }
        if Digest(Sha256::digest(&c.bytes).into()) != c.digest {
            return Err(EngineError::refused("profile.digest").naming(id));
        }
        if !crate::evidence::safe(&c.bytes) {
            return Err(EngineError::refused("contents").naming(id));
        }
        let decoded: RelationshipCorrectionProfileV1 = serde_json::from_slice(&c.bytes)
            .map_err(|_| EngineError::refused("correction").naming(id))?;
        if decoded != batch.revision.correction {
            return Err(EngineError::refused("correction").naming(id));
        }
        Ok(Self(batch))
    }
    /// The correction profile bytes the host stages with the revision.
    pub fn contents(&self) -> &[EvidenceContentV1] {
        &self.0.contents
    }
}
fn metadata(p: &RelationshipParseRevisionV1, r: &ImportReceiptV1) -> Result<(), EngineError> {
    RelationshipSourceRowV1::validate_all("row", std::slice::from_ref(&p.row))
        .map_err(|e| e.naming(p.id))?;
    if p.schema_version != 1 {
        return Err(EngineError::refused("schema_version").naming(p.id));
    }
    if p.correction.schema_version != 1 {
        return Err(EngineError::refused("correction.schema_version").naming(p.id));
    }
    if RecordId::from(p.id) == p.receipt_id.into() {
        return Err(EngineError::refused("receipt_id").naming(p.id));
    }
    if RecordId::from(p.id) == p.capture.into() || RecordId::from(p.receipt_id) == p.capture.into()
    {
        return Err(EngineError::refused("capture").naming(p.id));
    }
    if p.receipt_id != r.id {
        return Err(EngineError::refused("receipt_id").naming(p.id));
    }
    if p.prior_parse == Some(p.id) {
        return Err(EngineError::refused("prior_parse").naming(p.id));
    }
    if r.source.source != "synthetic"
        || r.source.device_id.is_some()
        || r.adapter_version != "synthetic-relationships/1"
        || r.parser_version != RELATIONSHIP_CORRECTION_PARSER
        || r.requested_coverage != r.reported_coverage
        || r.requested_coverage.len() > 16
        || r.result != ImportResult::Complete
        || r.cursor != SourceValue::Absent
    {
        return Err(EngineError::refused("receipt_id").naming(r.id));
    }
    if r.contents != vec![p.profile.clone()]
        || p.profile.media_type != RELATIONSHIP_CORRECTION_MEDIA
        || p.profile.byte_count.0 > 1_048_576
    {
        return Err(EngineError::refused("profile").naming(p.id));
    }
    Ok(())
}
fn capture(state: &DomainState, id: CaptureId) -> Result<&RelationshipCaptureV1, EngineError> {
    let Some(c) = state.records().find(id) else {
        return Err(EngineError::refused("capture").naming(id));
    };
    let Some(r) = state.records().find(c.receipt_id) else {
        return Err(EngineError::refused("capture").naming(c.receipt_id));
    };
    crate::relationship_evidence::validate_metadata(c, r)?;
    if c.id != id {
        return Err(EngineError::refused("capture").naming(id));
    }
    Ok(c)
}
/// Pure verification also used by domain replay. Authenticated replay separately
/// verifies the retained profile bytes before invoking this semantic check.
pub(crate) fn validate(
    state: &DomainState,
    p: &RelationshipParseRevisionV1,
    receipt: &ImportReceiptV1,
) -> Result<(), EngineError> {
    let root = capture(state, p.capture)?;
    let base = root
        .rows
        .iter()
        .find(|r| {
            r.source_record == p.row.source_record && r.source_revision == p.row.source_revision
        })
        .ok_or_else(|| EngineError::refused("row").naming(p.id))?;
    let mut chain = vec![];
    let mut seen = BTreeSet::new();
    let mut current = p;
    let mut current_receipt = receipt;
    loop {
        if !seen.insert(current.id) || seen.len() > 1024 {
            return Err(EngineError::refused("prior_parse").naming(current.id));
        }
        metadata(current, current_receipt)?;
        // One exact original root per parse chain. Equivalent recaptures cannot
        // create separate financial capacity: current selection is source-wide.
        if current.capture != p.capture {
            return Err(EngineError::refused("capture").naming(current.id));
        }
        if current_receipt.source != root.source {
            return Err(EngineError::refused("receipt_id").naming(current.id));
        }
        if current.row.source_record != base.source_record
            || current.row.source_revision != base.source_revision
        {
            return Err(EngineError::refused("row").naming(current.id));
        }
        chain.push(current);
        let Some(id) = current.prior_parse else {
            break;
        };
        let Some(prior) = state.records().find(id) else {
            return Err(EngineError::refused("prior_parse").naming(id));
        };
        let Some(r) = state.records().find(prior.receipt_id) else {
            return Err(EngineError::refused("receipt_id").naming(prior.receipt_id));
        };
        if prior.id != id {
            return Err(EngineError::refused("prior_parse").naming(id));
        }
        current = prior;
        current_receipt = r;
    }
    let mut expected = base.clone();
    for revision in chain.into_iter().rev() {
        expected = revision
            .correction
            .apply("correction", &expected)
            .map_err(|e| e.naming(revision.id))?;
        if expected != revision.row {
            return Err(EngineError::refused("row").naming(revision.id));
        }
    }
    Ok(())
}
pub fn retained_row(
    state: &DomainState,
    binding: &CapturedFacetBindingV1,
) -> Result<RelationshipSourceRowV1, EngineError> {
    let c = capture(state, binding.capture)?;
    let base = c
        .rows
        .iter()
        .find(|r| {
            r.source_record == binding.source_record && r.source_revision == binding.source_revision
        })
        .ok_or_else(|| EngineError::refused("source_record"))?;
    let Some(id) = binding.parse_revision else {
        return Ok(base.clone());
    };
    let Some(p) = state.records().find(id) else {
        return Err(EngineError::refused("parse_revision").naming(id));
    };
    let Some(r) = state.records().find(p.receipt_id) else {
        return Err(EngineError::refused("parse_revision").naming(p.receipt_id));
    };
    if p.id != id || p.capture != c.id {
        return Err(EngineError::refused("parse_revision").naming(id));
    }
    if p.row.source_record != binding.source_record {
        return Err(EngineError::refused("source_record").naming(id));
    }
    if p.row.source_revision != binding.source_revision {
        return Err(EngineError::refused("source_revision").naming(id));
    }
    validate(state, p, r)?;
    Ok(p.row.clone())
}
pub(crate) fn require_current(
    state: &DomainState,
    binding: &CapturedFacetBindingV1,
) -> Result<(), EngineError> {
    let root = capture(state, binding.capture)?;
    let mut revisions = std::collections::BTreeMap::new();
    for p in state.records().of::<RelationshipParseRevisionV1>() {
        let c = capture(state, p.capture)?;
        if c.source != root.source
            || p.row.source_record != binding.source_record
            || p.row.source_revision != binding.source_revision
        {
            continue;
        }
        let Some(r) = state.records().find(p.receipt_id) else {
            return Err(EngineError::refused("parse_revision").naming(p.receipt_id));
        };
        validate(state, p, r)?;
        revisions.insert(p.id, p);
        if revisions.len() > 1024 {
            return Err(EngineError::refused("parse_revision").naming(p.id));
        }
    }
    if revisions.is_empty() {
        return match binding.parse_revision {
            None => Ok(()),
            Some(id) => Err(EngineError::refused("parse_revision").naming(id)),
        };
    }
    let mut heads: BTreeSet<_> = revisions.keys().copied().collect();
    for p in revisions.values() {
        if let Some(prior) = p.prior_parse {
            if !revisions.contains_key(&prior) {
                return Err(EngineError::refused("prior_parse").naming(prior));
            }
            heads.remove(&prior);
        }
    }
    if heads.len() != 1 || !binding.parse_revision.is_some_and(|id| heads.contains(&id)) {
        return Err(EngineError::refused("parse_revision"));
    }
    // Unique head alone is insufficient if an unrelated root/cycle is retained.
    let mut seen = BTreeSet::new();
    let mut cursor = binding.parse_revision;
    while let Some(id) = cursor {
        if !seen.insert(id) {
            return Err(EngineError::refused("parse_revision").naming(id));
        }
        cursor = revisions
            .get(&id)
            .ok_or_else(|| EngineError::refused("parse_revision").naming(id))?
            .prior_parse;
    }
    if seen.len() != revisions.len() {
        return Err(EngineError::refused("parse_revision"));
    }
    Ok(())
}
pub struct RelationshipParseEngine;
impl RelationshipParseEngine {
    pub fn publish(
        state: &DomainState,
        batch: &ValidatedRelationshipParseV1,
    ) -> Result<DecisionPlan, EngineError> {
        plan(state, &batch.0.revision, &batch.0.receipt)
    }
}
pub(crate) fn plan(
    state: &DomainState,
    p: &RelationshipParseRevisionV1,
    r: &ImportReceiptV1,
) -> Result<DecisionPlan, EngineError> {
    if state.records().contains_key(&p.id.into()) {
        return Err(EngineError::refused("id").naming(p.id));
    }
    if state.records().contains_key(&r.id.into()) {
        return Err(EngineError::refused("receipt_id").naming(r.id));
    }
    validate(state, p, r)?;
    Ok(DecisionPlan {
        records: vec![
            AuthoritativeRecordV1::ImportReceipt(r.clone()),
            AuthoritativeRecordV1::RelationshipParseRevision(p.clone()),
        ],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Retained explicit synthetic parse correction only".into(),
        }),
    })
}
