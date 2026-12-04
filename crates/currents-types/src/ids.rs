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
    fn new(uuid: Uuid) -> Option<Self>;
    fn uuid(self) -> Uuid;
}
macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => { $(
    $(#[$doc])*
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct $name(Uuid);
    impl $name {
        /// The identifier `uuid` names. The nil UUID names nothing.
        pub fn new(uuid: Uuid) -> Option<Self> {
            (!uuid.is_nil()).then_some(Self(uuid))
        }
        pub fn uuid(self) -> Uuid {
            self.0
        }
    }
    impl Id for $name {
        fn new(uuid: Uuid) -> Option<Self> {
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
                .ok_or_else(|| serde::de::Error::custom("nil identifier"))
        }
    }
    impl Schema for $name {
        fn schema() -> serde_json::Value {
            serde_json::json!({"type":"string","format":"uuid","not":{"const":Uuid::nil()}})
        }
    }
    )+ };
}
ids!(
    AccountId,
    DatasetId,
    InstanceId,
    CommandId,
    /// A record of any kind.
    RecordId,
    UnitId,
    LegId,
    RecognitionId,
    CommitmentId,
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
    OccurrenceMatchId,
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
// Whole numbers that serialize as decimal strings, so a value past 2^53
// survives a JSON reader that parses numbers as doubles. Each kind of
// number has its own type.
macro_rules! decimals {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => { $(
    $(#[$doc])*
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct $name(pub u64);
    impl Serialize for $name {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.serialize_str(&self.0.to_string())
        }
    }
    impl<'de> Deserialize<'de> for $name {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            let text = String::deserialize(d)?;
            decimal(&text)
                .and_then(|n| u64::try_from(n).ok())
                .map(Self)
                .ok_or_else(|| serde::de::Error::custom("invalid decimal"))
        }
    }
    impl Schema for $name {
        fn schema() -> serde_json::Value {
            serde_json::json!({"type":"string","pattern":"^(0|[1-9][0-9]{0,19})$","maxLength":20})
        }
    }
    )+ };
}
decimals!(
    /// A commit's place in a dataset's history.
    CommitSeq,
    /// How many bytes, operations or entries something holds.
    Count,
    /// A length of time in whole seconds.
    Seconds,
    /// An occurrence's place in its commitment's recurrence, from zero.
    Ordinal,
);
/// The integer `text` writes in canonical decimal form: an optional minus
/// sign and digits with no leading zero, never `-0`.
fn decimal(text: &str) -> Option<i128> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = !digits.is_empty()
        && digits.len() <= 20
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits.len() == 1 || !digits.starts_with('0'))
        && text != "-0";
    canonical.then(|| text.parse().ok()).flatten()
}
/// An exact fraction, `numerator / denominator`, in lowest terms with a
/// positive denominator. Each value has one form, so two fractions are
/// equal exactly when their values are, and fractions order by value. Each
/// side serializes as a decimal string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Fraction {
    numerator: i64,
    denominator: i64,
}
impl Fraction {
    pub const ZERO: Self = Self {
        numerator: 0,
        denominator: 1,
    };
    pub const ONE: Self = Self {
        numerator: 1,
        denominator: 1,
    };
    /// `numerator / denominator` in lowest terms, or none when
    /// `denominator` is below one.
    pub fn new(numerator: i64, denominator: i64) -> Option<Self> {
        // Dividing two `i64` sides by their positive greatest common
        // divisor never grows either side, so `reduced` cannot fail here.
        (denominator >= 1)
            .then(|| Self::reduced(numerator.into(), denominator.into()).ok())
            .flatten()
    }
    /// `numerator / denominator` in lowest terms, refused when `denominator`
    /// is not positive or a side of the result does not fit in an `i64`.
    /// An error names `field`, the caller's path to the fraction.
    pub fn lowest(
        numerator: i128,
        denominator: i128,
        field: &'static str,
    ) -> Result<Self, EngineError> {
        if denominator < 1 {
            return Err(EngineError::refused(field));
        }
        Self::reduced(numerator, denominator).map_err(|e| e.at(field))
    }
    /// `numerator / denominator` in lowest terms, for a positive
    /// `denominator`.
    fn reduced(numerator: i128, denominator: i128) -> Result<Self, EngineError> {
        let common = gcd(numerator, denominator)?;
        let side = |n: i128| {
            n.checked_div(common)
                .and_then(|n| i64::try_from(n).ok())
                .ok_or_else(EngineError::precision)
        };
        Ok(Self {
            numerator: side(numerator)?,
            denominator: side(denominator)?,
        })
    }
    pub const fn numerator(self) -> i64 {
        self.numerator
    }
    pub const fn denominator(self) -> i64 {
        self.denominator
    }
    /// Whether the fraction is at least zero and at most one.
    pub const fn is_share(self) -> bool {
        self.numerator >= 0 && self.numerator <= self.denominator
    }
    /// `self + other`, in lowest terms.
    pub fn checked_add(self, other: Self) -> Result<Self, EngineError> {
        let (a, b) = (i128::from(self.numerator), i128::from(self.denominator));
        let (c, d) = (i128::from(other.numerator), i128::from(other.denominator));
        let numerator = a
            .checked_mul(d)
            .zip(c.checked_mul(b))
            .and_then(|(x, y)| x.checked_add(y))
            .ok_or_else(EngineError::precision)?;
        // Both denominators are positive, so their product is too.
        Self::reduced(
            numerator,
            b.checked_mul(d).ok_or_else(EngineError::precision)?,
        )
    }
    /// The least common multiple of the denominators of `fractions`.
    pub fn common_denominator(
        fractions: impl IntoIterator<Item = Self>,
    ) -> Result<i128, EngineError> {
        fractions.into_iter().try_fold(1i128, |common, f| {
            let d = i128::from(f.denominator);
            common
                .checked_div(gcd(common, d)?)
                .and_then(|c| c.checked_mul(d))
                .ok_or_else(EngineError::precision)
        })
    }
    /// The numerator of `self` written over `denominator`, which must be a
    /// multiple of its own denominator. An error names `field`, the
    /// caller's path to the fraction.
    pub fn numerator_over(
        self,
        denominator: i128,
        field: &'static str,
    ) -> Result<i128, EngineError> {
        let own = i128::from(self.denominator);
        if denominator.checked_rem(own) != Some(0) {
            return Err(EngineError::refused(field));
        }
        denominator
            .checked_div(own)
            .and_then(|m| m.checked_mul(i128::from(self.numerator)))
            .ok_or_else(|| EngineError::precision().at(field))
    }
}
/// By value: `a/b` against `c/d` compares `a*d` with `c*b`.
impl Ord for Fraction {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Each product of two `i64`s fits in an `i128`.
        let cross = |n: i64, d: i64| i128::from(n).checked_mul(i128::from(d));
        cross(self.numerator, other.denominator).cmp(&cross(other.numerator, self.denominator))
    }
}
impl PartialOrd for Fraction {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
fn gcd(mut a: i128, mut b: i128) -> Result<i128, EngineError> {
    while b != 0 {
        let rest = a.checked_rem(b).ok_or_else(EngineError::precision)?;
        a = b;
        b = rest;
    }
    a.checked_abs().ok_or_else(EngineError::precision)
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FractionWire {
    numerator: String,
    denominator: String,
}
impl Serialize for Fraction {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        FractionWire {
            numerator: self.numerator.to_string(),
            denominator: self.denominator.to_string(),
        }
        .serialize(s)
    }
}
impl<'de> Deserialize<'de> for Fraction {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let wire = FractionWire::deserialize(d)?;
        let side = |text: &str| decimal(text).and_then(|n| i64::try_from(n).ok());
        side(&wire.numerator)
            .zip(side(&wire.denominator))
            .and_then(|(n, d)| Self::new(n, d))
            .ok_or_else(|| serde::de::Error::custom("invalid fraction"))
    }
}
impl Schema for Fraction {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"object","additionalProperties":false,"required":["numerator","denominator"],"properties":{
            "numerator":{"type":"string","pattern":"^(0|-?[1-9][0-9]{0,18})$","maxLength":20},
            "denominator":{"type":"string","pattern":"^[1-9][0-9]{0,18}$","maxLength":19}
        }})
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
    OccurrenceMatchId,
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
