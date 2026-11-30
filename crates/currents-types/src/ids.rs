//! Identifiers carry type, not economic identity. Creation belongs to acceptance.
//!
//! Every identifier wraps a UUID that is never nil: [`Id::new`] and
//! deserialization refuse the nil UUID. Each record kind has its own
//! identifier type, and [`RecordId`] names a record of any kind. The `From`
//! conversions at the end of this module are the only places one identifier
//! kind becomes another.
use crate::{errors::EngineError, schema::Schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;
/// An identifier over a UUID that is never nil.
pub trait Id: Copy + Ord + std::hash::Hash + std::fmt::Debug {
    /// The identifier `uuid` names. The nil UUID names nothing.
    fn new(uuid: Uuid) -> Result<Self, EngineError>;
    fn uuid(self) -> Uuid;
}
macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => { $(
    ids!(@id $(#[$doc])* $name);
    impl crate::walk::Walk for $name {
        fn walk(&self, _: &mut dyn crate::walk::Walker) {}
    }
    )+ };
    (@id $(#[$doc:meta])* $name:ident) => {
    $(#[$doc])*
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct $name(Uuid);
    impl $name {
        /// The identifier `uuid` names. The nil UUID names nothing.
        pub fn new(uuid: Uuid) -> Result<Self, EngineError> {
            if uuid.is_nil() { Err(EngineError::invalid()) } else { Ok(Self(uuid)) }
        }
        pub fn uuid(self) -> Uuid {
            self.0
        }
    }
    impl Id for $name {
        fn new(uuid: Uuid) -> Result<Self, EngineError> {
            Self::new(uuid)
        }
        fn uuid(self) -> Uuid {
            self.0
        }
    }
    impl std::fmt::Display for $name {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            self.0.fmt(f)
        }
    }
    impl Serialize for $name {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            self.0.serialize(s)
        }
    }
    impl<'de> Deserialize<'de> for $name {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            Self::new(Uuid::deserialize(d)?)
                .map_err(|_| serde::de::Error::custom("nil identifier"))
        }
    }
    impl Schema for $name {
        fn schema() -> serde_json::Value {
            serde_json::json!({"type":"string","format":"uuid","not":{"const":Uuid::nil()}})
        }
    }
    };
}
ids!(@id AccountId);
ids!(
    DatasetId,
    InstanceId,
    CommandId,
    /// A record of any kind.
    RecordId,
    UnitId,
    LegId,
    RecognitionId,
    CommitmentId,
    OccurrenceId,
    GrantId,
    SessionId,
    PairingId,
    // One identifier for each record kind.
    DatePolicyId,
    ManifestId,
    DatasetPolicyId,
    PolicyRevisionId,
    UnitCatalogId,
    ComponentId,
    AccountAliasId,
    PerimeterId,
    ReceiptId,
    ObservationId,
    ParseProductId,
    EventId,
    DecisionId,
    CorrectionRevisionId,
    SegmentId,
    ReemissionId,
    ClaimId,
    ClaimDispositionId,
    OrganizationId,
    ReviewId,
    ScenarioId,
    ForecastRunId,
    CatalogRevisionId,
    AdoptionId,
    ExpiryId,
    AssociationId,
    CaptureId,
    RelationshipParseId,
    SecurityId,
    PositionId,
    TradeId,
    SnapshotId,
    AssignmentId,
    ReinvestmentId,
    CorporateActionId,
    ProposalId,
    RuleId,
    ManualObservationId,
    FxExchangeId,
    RuleGrantId,
    FxRatesId,
    DisposalBasisId,
    LoanPaymentId,
    LotTransferId,
    SplitCorrectionId,
    // Parts of records, and things outside the dataset.
    /// One fact a parse product reports, by its lineage key.
    FacetId,
    PostingId,
    /// The lineage a recognition and its replacements share.
    LineageId,
    PlannedLegId,
    AssumptionId,
    /// A source connection.
    ConnectionId,
    /// A source device.
    DeviceId,
    /// An authenticated client of the service.
    ClientId,
    /// A holiday calendar a settlement rule follows.
    CalendarId,
);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitSeq(pub u64);
impl Serialize for CommitSeq {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0.to_string())
    }
}
impl<'de> Deserialize<'de> for CommitSeq {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text.is_empty()
            || text.len() > 20
            || !text.bytes().all(|b| b.is_ascii_digit())
            || (text.len() > 1 && text.starts_with('0'))
        {
            return Err(serde::de::Error::custom("invalid sequence"));
        }
        text.parse()
            .map(Self)
            .map_err(|_| serde::de::Error::custom("sequence overflow"))
    }
}
impl Schema for CommitSeq {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","pattern":"^(0|[1-9][0-9]{0,19})$","maxLength":20})
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest(pub [u8; 32]);
impl Serialize for Digest {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(
            &self
                .0
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
        )
    }
}
impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text.len() != 64
            || !text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(serde::de::Error::custom("invalid digest"));
        }
        let mut out = [0; 32];
        for (i, chunk) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            out[i] = u8::from_str_radix(
                std::str::from_utf8(chunk).map_err(serde::de::Error::custom)?,
                16,
            )
            .map_err(serde::de::Error::custom)?;
        }
        Ok(Self(out))
    }
}
impl Schema for Digest {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","pattern":"^[0-9a-f]{64}$"})
    }
}
/// A rule grant's first version names the grant.
impl From<RuleGrantId> for GrantId {
    fn from(id: RuleGrantId) -> Self {
        Self(id.0)
    }
}
// Each record kind's identifier names a record, so a reference that may
// name any kind holds it as a `RecordId`.
macro_rules! records { ($($name:ident),+ $(,)?) => { $(
    impl From<$name> for RecordId {
        fn from(id: $name) -> Self {
            Self(id.0)
        }
    }
)+ }; }
records!(
    DatasetId,
    LegId,
    RecognitionId,
    CommitmentId,
    DatePolicyId,
    ManifestId,
    DatasetPolicyId,
    PolicyRevisionId,
    UnitCatalogId,
    ComponentId,
    AccountAliasId,
    PerimeterId,
    ReceiptId,
    ObservationId,
    ParseProductId,
    EventId,
    DecisionId,
    CorrectionRevisionId,
    SegmentId,
    ReemissionId,
    ClaimId,
    ClaimDispositionId,
    OrganizationId,
    ReviewId,
    ScenarioId,
    ForecastRunId,
    CatalogRevisionId,
    AdoptionId,
    ExpiryId,
    AssociationId,
    CaptureId,
    RelationshipParseId,
    SecurityId,
    PositionId,
    TradeId,
    SnapshotId,
    AssignmentId,
    ReinvestmentId,
    CorporateActionId,
    ProposalId,
    RuleId,
    ManualObservationId,
    FxExchangeId,
    RuleGrantId,
    FxRatesId,
    DisposalBasisId,
    LoanPaymentId,
    LotTransferId,
    SplitCorrectionId,
);
