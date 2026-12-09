//! The snapshot-only encoding of a `DomainState`. Only the service's replay
//! snapshots (C06) use it; no wire schema, contract vector or history record
//! holds it. It is deterministic: one state always gives the same bytes.
use super::{DomainState, Records};
use crate::{
    accounting::{
        AccountingIndex, AccountingPrefixV1, FrozenEntryV1, IndexStep, NativeAccountMappingV1,
        RecognitionEntries,
    },
    errors::EngineError,
    ids::{AccountId, CommitSeq, Digest, LineageId, RecognitionId, RecordId, UnitId},
    ledger::UnitDefinition,
    records::AuthoritativeRecordV1,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

/// The version of this encoding of a state.
const VERSION: u32 = 1;

/// `value` as snapshot bytes: `version` as four big-endian bytes, then the
/// JSON text of `value`.
pub fn encode<T: Serialize>(version: u32, value: &T) -> Result<Vec<u8>, EngineError> {
    let mut bytes = version.to_be_bytes().to_vec();
    serde_json::to_writer(&mut bytes, value).map_err(|_| EngineError::malformed())?;
    Ok(bytes)
}

/// The value `encode` wrote at `version`. Bytes of another version are
/// unsupported.
pub fn decode<T: DeserializeOwned>(version: u32, bytes: &[u8]) -> Result<T, EngineError> {
    let (tag, json) = bytes
        .split_first_chunk::<4>()
        .ok_or_else(EngineError::malformed)?;
    if u32::from_be_bytes(*tag) != version {
        return Err(EngineError::version());
    }
    serde_json::from_slice(json).map_err(|_| EngineError::malformed())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StateV1<'a> {
    domain_digest: Digest,
    through: CommitSeq,
    accounting: Option<IndexV1<'a>>,
    records: Cow<'a, BTreeMap<RecordId, AuthoritativeRecordV1>>,
    invalidated: Cow<'a, BTreeMap<RecordId, CommitSeq>>,
    first_commits: Cow<'a, BTreeMap<RecordId, CommitSeq>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IndexV1<'a> {
    prefix: Cow<'a, AccountingPrefixV1>,
    calendar_declared: bool,
    units: Cow<'a, BTreeMap<UnitId, UnitDefinition>>,
    accounts: Cow<'a, BTreeMap<AccountId, NativeAccountMappingV1>>,
    /// Each recognition's entry, in recognition ID order. The entry set's
    /// posting and account views follow from these.
    recognitions: Vec<Cow<'a, FrozenEntryV1>>,
    reversed: Cow<'a, BTreeSet<RecognitionId>>,
    lineages: Cow<'a, BTreeSet<LineageId>>,
    steps: Vec<StepV1<'a>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StepV1<'a> {
    prior: Cow<'a, AccountingPrefixV1>,
    calendar: bool,
    units: Cow<'a, [UnitId]>,
    accounts: Cow<'a, [AccountId]>,
    recognitions: Cow<'a, [RecognitionId]>,
    reversed: Cow<'a, [RecognitionId]>,
    lineages: Cow<'a, [LineageId]>,
}

impl<'a> From<&'a AccountingIndex> for IndexV1<'a> {
    fn from(index: &'a AccountingIndex) -> Self {
        Self {
            prefix: Cow::Borrowed(&index.prefix),
            calendar_declared: index.calendar_declared,
            units: Cow::Borrowed(&index.units),
            accounts: Cow::Borrowed(&index.accounts),
            recognitions: index.recognitions.values().map(Cow::Borrowed).collect(),
            reversed: Cow::Borrowed(&index.reversed),
            lineages: Cow::Borrowed(&index.lineages),
            steps: index.steps.iter().map(StepV1::from).collect(),
        }
    }
}

impl<'a> From<&'a IndexStep> for StepV1<'a> {
    fn from(step: &'a IndexStep) -> Self {
        Self {
            prior: Cow::Borrowed(&step.prior),
            calendar: step.calendar,
            units: Cow::Borrowed(&step.units),
            accounts: Cow::Borrowed(&step.accounts),
            recognitions: Cow::Borrowed(&step.recognitions),
            reversed: Cow::Borrowed(&step.reversed),
            lineages: Cow::Borrowed(&step.lineages),
        }
    }
}

impl IndexV1<'_> {
    /// The index these fields describe. Entries that `RecognitionEntries`
    /// would not hold together are malformed.
    fn index(self) -> Result<AccountingIndex, EngineError> {
        let mut recognitions = RecognitionEntries::default();
        for entry in self.recognitions {
            if !recognitions.record(entry.into_owned()) {
                return Err(EngineError::malformed());
            }
        }
        Ok(AccountingIndex {
            prefix: self.prefix.into_owned(),
            calendar_declared: self.calendar_declared,
            units: self.units.into_owned(),
            accounts: self.accounts.into_owned(),
            recognitions,
            reversed: self.reversed.into_owned(),
            lineages: self.lineages.into_owned(),
            steps: self.steps.into_iter().map(StepV1::step).collect(),
        })
    }
}

impl StepV1<'_> {
    fn step(self) -> IndexStep {
        IndexStep {
            prior: self.prior.into_owned(),
            calendar: self.calendar,
            units: self.units.into_owned(),
            accounts: self.accounts.into_owned(),
            recognitions: self.recognitions.into_owned(),
            reversed: self.reversed.into_owned(),
            lineages: self.lineages.into_owned(),
        }
    }
}

impl DomainState {
    /// This state's snapshot encoding. Only the service's replay snapshots
    /// call it.
    #[doc(hidden)]
    pub fn encode_snapshot(&self) -> Result<Vec<u8>, EngineError> {
        encode(
            VERSION,
            &StateV1 {
                domain_digest: self.domain_digest,
                through: self.through,
                accounting: self.accounting.as_ref().map(IndexV1::from),
                records: Cow::Borrowed(&self.records.all),
                invalidated: Cow::Borrowed(&self.invalidated),
                first_commits: Cow::Borrowed(&self.first_commits),
            },
        )
    }

    /// The state `encode_snapshot` encoded. Its record index is built again
    /// on the first read that needs it.
    #[doc(hidden)]
    pub fn decode_snapshot(bytes: &[u8]) -> Result<Self, EngineError> {
        let state: StateV1<'static> = decode(VERSION, bytes)?;
        Ok(Self {
            domain_digest: state.domain_digest,
            accounting: state.accounting.map(IndexV1::index).transpose()?,
            records: Records {
                all: state.records.into_owned(),
                index: OnceLock::new(),
            },
            through: state.through,
            invalidated: state.invalidated.into_owned(),
            first_commits: state.first_commits.into_owned(),
        })
    }
}
