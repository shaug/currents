//! Trusted, bounded import content. Raw bytes never enter command/preview DTOs.
use currents_domain::{
    evidence::{EvidenceEngine, ValidatedEvidenceBatchV1},
    relationship_evidence::{RelationshipEvidenceEngine, ValidatedRelationshipCaptureV1},
    relationship_parse::{RelationshipParseEngine, ValidatedRelationshipParseV1},
};
use currents_protocol::{CanonicalLimits, canonical_bytes_with_limits};
use currents_types::{
    associations::{RelationshipCaptureBatch, RelationshipParseBatch},
    errors::EngineError,
    evidence::{CaptureBatch, EvidenceContent},
    ids::{Count, Digest, ReceiptId},
    records::AuthoritativeRecordV1,
    requests::{PublishImportV1, StagedImportV1},
    results::DecisionPlan,
    state::DomainState,
    time::SourceValue,
};
use sha2::{Digest as _, Sha256};
use std::sync::Arc;

/// The most raw contents one capture may retain.
const MAX_CONTENTS: usize = 10_002;
/// The bounds on the canonical metadata that a capture's identity binds.
const IDENTITY_LIMITS: CanonicalLimits = CanonicalLimits {
    max_bytes: 64 * 1_048_576,
    max_collection_items: 65_536,
};

/// A capture, validated once when the host builds its evidence.
enum Capture {
    Ordinary(ValidatedEvidenceBatchV1),
    Relationship(ValidatedRelationshipCaptureV1),
    RelationshipParse(ValidatedRelationshipParseV1),
}
impl Capture {
    fn contents(&self) -> &[EvidenceContent] {
        match self {
            Capture::Ordinary(c) => c.contents(),
            Capture::Relationship(c) => c.contents(),
            Capture::RelationshipParse(c) => c.contents(),
        }
    }
}

/// A capture the trusted host holds for a `PublishImport`. Clones share one
/// copy of the capture.
#[derive(Clone, serde::Serialize)]
pub struct ImportEvidence {
    identity: Digest,
    descriptors: Vec<(Digest, Count)>,
    #[serde(skip)]
    receipt: ReceiptId,
    #[serde(skip)]
    checkpoint: SourceValue<String>,
    #[serde(skip)]
    capture: Arc<Capture>,
    #[serde(skip)]
    retained_bytes: usize,
    /// How the owner parsed a staged file, or none for host evidence.
    #[serde(skip)]
    staged: Option<StagedImportV1>,
}
impl ImportEvidence {
    pub fn new(capture: CaptureBatch) -> Result<Self, EngineError> {
        let bound = Bound::new(&capture.contents, |descriptors| {
            // Metadata references bind profile, source, capture time and raw digest;
            // the entire addressed parse result/receipt identity is bound separately.
            canonical_bytes_with_limits(
                &(
                    &capture.unit,
                    &capture.receipt,
                    &capture.observations,
                    &capture.products,
                    descriptors,
                ),
                IDENTITY_LIMITS,
            )
        })?;
        let (receipt, checkpoint) = (capture.receipt.id, capture.cursor.clone());
        let capture = Capture::Ordinary(ValidatedEvidenceBatchV1::new(capture)?);
        Ok(bound.evidence(receipt, checkpoint, capture))
    }
    /// The capture the owner parsed from the staged file `file` as `staged`
    /// names. Its identity is the file's digest.
    pub(crate) fn staged(
        capture: CaptureBatch,
        file: Digest,
        staged: StagedImportV1,
    ) -> Result<Self, EngineError> {
        let mut evidence = Self::new(capture)?;
        evidence.identity = file;
        evidence.staged = Some(staged);
        Ok(evidence)
    }
    /// Explicit synthetic relationship profile; retains the established staged
    /// evidence path without placing source bytes in command or preview DTOs.
    pub fn new_relationship(capture: RelationshipCaptureBatch) -> Result<Self, EngineError> {
        let bound = Bound::new(&capture.contents, |descriptors| {
            canonical_bytes_with_limits(
                &(
                    "relationship-capture/1",
                    &capture.receipt,
                    &capture.capture,
                    descriptors,
                ),
                IDENTITY_LIMITS,
            )
        })?;
        let receipt = capture.receipt.id;
        let capture = Capture::Relationship(ValidatedRelationshipCaptureV1::new(capture)?);
        Ok(bound.evidence(receipt, SourceValue::Absent, capture))
    }
    /// Explicit correction profile, independently retained from immutable raw evidence.
    pub fn new_relationship_parse(batch: RelationshipParseBatch) -> Result<Self, EngineError> {
        let bound = Bound::new(&batch.contents, |descriptors| {
            canonical_bytes_with_limits(
                &(
                    "relationship-parse/1",
                    &batch.receipt,
                    &batch.revision,
                    descriptors,
                ),
                IDENTITY_LIMITS,
            )
        })?;
        let receipt = batch.receipt.id;
        let capture = Capture::RelationshipParse(ValidatedRelationshipParseV1::new(batch)?);
        Ok(bound.evidence(receipt, SourceValue::Absent, capture))
    }
    /// Refuse a `PublishImport` request that does not name this evidence,
    /// naming the first field that differs.
    pub(crate) fn check(&self, request: &PublishImportV1) -> Result<(), EngineError> {
        let expected = self.request();
        if request.staged_batch_digest != expected.staged_batch_digest {
            return Err(EngineError::refused("staged_batch_digest"));
        }
        if request.receipt != expected.receipt {
            return Err(EngineError::refused("receipt"));
        }
        if request.checkpoint != expected.checkpoint {
            return Err(EngineError::refused("checkpoint"));
        }
        if request.staged != expected.staged {
            return Err(EngineError::refused("staged"));
        }
        Ok(())
    }
    pub fn request(&self) -> PublishImportV1 {
        PublishImportV1 {
            staged_batch_digest: self.identity,
            receipt: self.receipt,
            checkpoint: self.checkpoint.clone(),
            staged: self.staged.clone(),
        }
    }
    /// The capture's publication after `state`, from its evidence engine.
    pub fn plan(&self, state: &DomainState) -> Result<DecisionPlan, EngineError> {
        match &*self.capture {
            Capture::Ordinary(c) => EvidenceEngine::publish(state, c),
            Capture::Relationship(c) => RelationshipEvidenceEngine::publish(state, c),
            Capture::RelationshipParse(c) => RelationshipParseEngine::publish(state, c),
        }
    }
    pub(crate) fn contents(&self, records: &[AuthoritativeRecordV1]) -> Vec<EvidenceContent> {
        // Reparse may reuse an already-persisted observation. Only stage content
        // referenced by this exact publication; the complete batch stays bound.
        let required: std::collections::BTreeSet<_> = records
            .iter()
            .flat_map(|record| match record {
                AuthoritativeRecordV1::ImportReceipt(r) => {
                    r.contents.iter().map(|c| c.digest).collect::<Vec<_>>()
                }
                AuthoritativeRecordV1::ObservationVersion(o) => vec![o.content_digest],
                _ => vec![],
            })
            .collect();
        self.capture
            .contents()
            .iter()
            .filter(|c| required.contains(&c.digest))
            .map(|c| (c.digest, c.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
            .into_values()
            .collect()
    }
    pub(crate) fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }
}

/// A capture's identity and retained size, bound before it is validated.
struct Bound {
    identity: Digest,
    descriptors: Vec<(Digest, Count)>,
    retained_bytes: usize,
}
impl Bound {
    /// Binds `contents` and the canonical metadata `encode` gives for their
    /// descriptors, and refuses a capture larger than one admission may retain.
    fn new(
        contents: &[EvidenceContent],
        encode: impl FnOnce(&[(Digest, Count)]) -> Result<Vec<u8>, EngineError>,
    ) -> Result<Self, EngineError> {
        if contents.len() > MAX_CONTENTS {
            return Err(EngineError::refused("contents"));
        }
        let descriptors: Vec<_> = contents
            .iter()
            .map(|c| (c.digest, Count(c.bytes.len() as u64)))
            .collect();
        let metadata = encode(&descriptors)?;
        let retained_bytes = contents
            .iter()
            .fold(metadata.len(), |n, c| n.saturating_add(c.bytes.len()));
        if retained_bytes > crate::admission::MAX_RETAINED_BYTES {
            return Err(EngineError::refused("contents"));
        }
        Ok(Self {
            identity: Digest(Sha256::digest(&metadata).into()),
            descriptors,
            retained_bytes,
        })
    }
    fn evidence(
        self,
        receipt: ReceiptId,
        checkpoint: SourceValue<String>,
        capture: Capture,
    ) -> ImportEvidence {
        ImportEvidence {
            identity: self.identity,
            descriptors: self.descriptors,
            receipt,
            checkpoint,
            capture: Arc::new(capture),
            retained_bytes: self.retained_bytes,
            staged: None,
        }
    }
}
