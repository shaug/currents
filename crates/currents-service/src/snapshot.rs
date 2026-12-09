//! C06 replay snapshots: the service's verified projection and its audit
//! trail as bytes the dataset's encrypted database can hold, and those bytes
//! decoded back into the state and trail full replay builds.
use crate::{admission::error, verified_prefix::Verified};
use currents_domain::audit_trail::AuditTrail;
use currents_storage::Writer;
use currents_types::{
    errors::{EngineError, ErrorClass},
    ids::{CommitSeq, DatasetId, Digest},
    state::DomainState,
    time::ReadBasis,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// The version of the rules that derive a projection from history. Raise it
/// with any change that alters the state a history replays to; a snapshot
/// of another version describes state this build would not derive.
pub const PROJECTOR_VERSION: u32 = 1;
/// The version of this snapshot encoding.
pub const SCHEMA_VERSION: u32 = 1;
/// The service writes a snapshot after each commit that takes the committed
/// record count to or past a multiple of this.
pub(crate) const EVERY: u64 = 10_000;
/// A clean close writes a snapshot when at least this many records follow
/// the stored one.
pub(crate) const CLOSE_TAIL: u64 = 1_000;

/// Whether a commit that takes the committed record count from `before` to
/// `after` reaches a multiple of `EVERY`.
pub(crate) fn crosses(before: u64, after: u64) -> bool {
    after / EVERY > before / EVERY
}

/// Stores a snapshot of `verified`, dataset `dataset_id`'s verified
/// projection at the store's tip, in place of the stored one. A snapshot is
/// a disposable cache, so a failed write leaves the stored one and reports
/// nothing.
pub(crate) async fn store(writer: &Writer, dataset_id: DatasetId, verified: &Verified) {
    let encoded = SnapshotV1::of(dataset_id, &verified.state, &verified.trail)
        .and_then(|snapshot| Ok((snapshot.through, snapshot.encode()?)));
    if let Ok((through, bytes)) = encoded {
        let _ = writer.write_snapshot(through, &bytes).await;
    }
}

/// Chooses the stored snapshot a launch may seed its projection from.
pub(crate) struct SnapshotManager;
impl SnapshotManager {
    /// The verified projection and audit trail of dataset `dataset`'s stored
    /// snapshot, for a history whose tip is `tip`. Returns `None`, so the
    /// launch runs full replay, when the store holds no snapshot or holds
    /// one of another dataset, schema or projector version, one whose
    /// `prefix_digest` is not the digest of the stored commit at its
    /// `through`, or one whose bytes do not match their hash or do not
    /// decode. A snapshot past `tip` names history the store lacks, so it
    /// fails with `IntegrityFailure`.
    pub(crate) async fn select(
        writer: &Writer,
        dataset: DatasetId,
        tip: CommitSeq,
    ) -> Result<Option<Verified>, EngineError> {
        let Some((through, bytes)) = writer.read_snapshot().await? else {
            return Ok(None);
        };
        let Ok(snapshot) = SnapshotV1::decode(&bytes) else {
            return Ok(None);
        };
        if snapshot.dataset_id != dataset
            || snapshot.schema_version != SCHEMA_VERSION
            || snapshot.projector_version != PROJECTOR_VERSION
            || snapshot.through != through
        {
            return Ok(None);
        }
        if through.0 > tip.0 {
            return Err(error(ErrorClass::IntegrityFailure));
        }
        if writer.retained_history().digest_at(through).await? != Some(snapshot.prefix_digest)
            || Digest(Sha256::digest(&snapshot.replay_state).into()) != snapshot.state_hash
        {
            return Ok(None);
        }
        let Ok((state, trail)) = snapshot.restore() else {
            return Ok(None);
        };
        if state.through() != through || state.domain_digest() != snapshot.prefix_digest {
            return Ok(None);
        }
        Ok(Some(Verified { state, trail }))
    }
}

/// A verified projection at commit `through` of dataset `dataset_id`, whose
/// domain digest there is `prefix_digest`. `replay_state` holds the encoded
/// state and its audit trail, and `state_hash` is their SHA-256. `basis`
/// names the read basis of each source-dependent view the snapshot holds;
/// it holds none.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotV1 {
    pub dataset_id: DatasetId,
    pub through: CommitSeq,
    pub prefix_digest: Digest,
    pub schema_version: u32,
    pub projector_version: u32,
    pub replay_state: Vec<u8>,
    pub state_hash: Digest,
    pub basis: Vec<ReadBasis>,
}

/// Every field of a snapshot but its replay state, which follows it.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    dataset_id: DatasetId,
    through: CommitSeq,
    prefix_digest: Digest,
    schema_version: u32,
    projector_version: u32,
    state_hash: Digest,
    basis: Vec<ReadBasis>,
}

/// `bytes` split after their eight-byte big-endian length prefix and the
/// prefixed part.
fn prefixed(bytes: &[u8]) -> Result<(&[u8], &[u8]), EngineError> {
    let (length, rest) = bytes
        .split_first_chunk::<8>()
        .ok_or_else(EngineError::malformed)?;
    let length =
        usize::try_from(u64::from_be_bytes(*length)).map_err(|_| EngineError::malformed())?;
    if length > rest.len() {
        return Err(EngineError::malformed());
    }
    Ok(rest.split_at(length))
}

/// `part` after its eight-byte big-endian length, then `rest`.
fn prefix(part: &[u8], rest: &[u8]) -> Vec<u8> {
    let mut bytes = (part.len() as u64).to_be_bytes().to_vec();
    bytes.extend_from_slice(part);
    bytes.extend_from_slice(rest);
    bytes
}

impl SnapshotV1 {
    /// The snapshot of dataset `dataset_id`'s verified `state` and its audit
    /// `trail`.
    pub fn of(
        dataset_id: DatasetId,
        state: &DomainState,
        trail: &AuditTrail,
    ) -> Result<Self, EngineError> {
        let replay_state = prefix(&state.encode_snapshot()?, &trail.encode_snapshot()?);
        Ok(Self {
            dataset_id,
            through: state.through(),
            prefix_digest: state.domain_digest(),
            schema_version: SCHEMA_VERSION,
            projector_version: PROJECTOR_VERSION,
            state_hash: Digest(Sha256::digest(&replay_state).into()),
            replay_state,
            basis: vec![],
        })
    }

    /// The bytes the store holds: the length-prefixed JSON of every other
    /// field, then the replay state.
    pub fn encode(&self) -> Result<Vec<u8>, EngineError> {
        let header = Header {
            dataset_id: self.dataset_id,
            through: self.through,
            prefix_digest: self.prefix_digest,
            schema_version: self.schema_version,
            projector_version: self.projector_version,
            state_hash: self.state_hash,
            basis: self.basis.clone(),
        };
        let header = serde_json::to_vec(&header).map_err(|_| EngineError::malformed())?;
        Ok(prefix(&header, &self.replay_state))
    }

    /// The snapshot `encode` wrote. Its replay state stays encoded.
    pub fn decode(bytes: &[u8]) -> Result<Self, EngineError> {
        let (header, replay_state) = prefixed(bytes)?;
        let header: Header =
            serde_json::from_slice(header).map_err(|_| EngineError::malformed())?;
        Ok(Self {
            dataset_id: header.dataset_id,
            through: header.through,
            prefix_digest: header.prefix_digest,
            schema_version: header.schema_version,
            projector_version: header.projector_version,
            replay_state: replay_state.to_vec(),
            state_hash: header.state_hash,
            basis: header.basis,
        })
    }

    /// The state and audit trail the replay state encodes.
    pub fn restore(&self) -> Result<(DomainState, AuditTrail), EngineError> {
        let (state, trail) = prefixed(&self.replay_state)?;
        Ok((
            DomainState::decode_snapshot(state)?,
            AuditTrail::decode_snapshot(trail)?,
        ))
    }
}
