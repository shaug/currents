//! Source evidence: receipts, observation versions and parse products, and the
//! C07 in-process synthetic import values, which are not wire or durable schemas.
use crate::{
    amount::Amount,
    choices, dto,
    errors::EngineError,
    fx::FxRatesV1,
    ids::{
        AccountId, ConnectionId, Count, DeviceId, Digest, FacetId, FxRatesId, ObservationId,
        ParseProductId, ReceiptId, RecordId, SecurityId, SnapshotId,
    },
    investments::{HoldingsSnapshotV1, SecuritySourceIdV1},
    ledger::UnitDefinition,
    records::RevisionV1,
    time::{DateScope, RecordedInstant, SourceValue, TemporalValue},
};

/// Explicit profiles only; no content guessing or live provider formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportFormat {
    SyntheticCsv,
    SyntheticManual,
    InertText,
    SyntheticHoldings,
    SyntheticRates,
}
impl ImportFormat {
    pub fn parser_id(self) -> &'static str {
        match self {
            Self::SyntheticCsv => "synthetic-csv",
            Self::SyntheticManual => "synthetic-manual",
            Self::InertText => "inert-text",
            Self::SyntheticHoldings => "synthetic-holdings",
            Self::SyntheticRates => "synthetic-rates",
        }
    }
    /// The parser versions this format's parser reads.
    pub fn parser_versions(self) -> &'static [&'static str] {
        match self {
            Self::SyntheticCsv | Self::SyntheticManual | Self::InertText => &["1", "2"],
            Self::SyntheticHoldings | Self::SyntheticRates => &["1"],
        }
    }
}
#[derive(Clone, Debug)]
pub struct ParserProfile {
    pub format: ImportFormat,
    pub parser_version: String,
    pub unit: UnitDefinition,
}
/// Identities are allocated once by trusted command acceptance, never during parsing/replay.
#[derive(Clone, Debug)]
pub struct ImportRowIds {
    pub observation: ObservationId,
    pub product: ParseProductId,
    pub facet: FacetId,
}
#[derive(Clone, Debug)]
pub struct ImportContext {
    pub receipt_id: ReceiptId,
    pub source: SourceIdentityV1,
    pub captured_at: RecordedInstant,
    pub received_at: RecordedInstant,
    pub coverage: Vec<CoverageV1>,
    pub row_ids: Vec<ImportRowIds>,
}
/// Retained bytes are staged only after validation; deliberately no Debug implementation.
#[derive(Clone)]
pub struct EvidenceContent {
    pub digest: Digest,
    pub bytes: Vec<u8>,
}
/// A batch's format. A holdings batch holds the snapshot it publishes, with
/// no absences yet, and a rates batch holds the rates record it publishes.
#[derive(Clone)]
pub enum CaptureFormat {
    SyntheticCsv,
    SyntheticManual,
    InertText,
    SyntheticHoldings(Box<HoldingsSnapshotV1>),
    SyntheticRates(Box<FxRatesV1>),
}
impl CaptureFormat {
    /// The profile format that parsed the batch.
    pub fn import_format(&self) -> ImportFormat {
        match self {
            Self::SyntheticCsv => ImportFormat::SyntheticCsv,
            Self::SyntheticManual => ImportFormat::SyntheticManual,
            Self::InertText => ImportFormat::InertText,
            Self::SyntheticHoldings(_) => ImportFormat::SyntheticHoldings,
            Self::SyntheticRates(_) => ImportFormat::SyntheticRates,
        }
    }
}
#[derive(Clone)]
pub struct CaptureBatch {
    pub format: CaptureFormat,
    pub unit: UnitDefinition,
    pub connection_id: ConnectionId,
    pub source_identity: SourceIdentityV1,
    pub parser_version: String,
    pub coverage: Vec<CoverageV1>,
    pub cursor: SourceValue<String>,
    pub observations: Vec<ObservationVersionV1>,
    pub sanitized_contract: String,
    pub original_capture_time: RecordedInstant,
    pub receipt: ImportReceiptV1,
    pub products: Vec<AddressedParseProductV1>,
    pub contents: Vec<EvidenceContent>,
}

/// Explicit synthetic source grammar, not a client command or authoritative record.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyntheticImportRowV1 {
    pub original_id: SourceValue<String>,
    pub amount: SourceValue<String>,
    pub unit: String,
    pub effective: SourceValue<String>,
    pub description: SourceValue<String>,
}

/// One security the host has declared, by an identifier that names it.
#[derive(Clone, Debug)]
pub struct HoldingsSecurity {
    pub identifier: SecuritySourceIdV1,
    pub security: SecurityId,
    pub unit: UnitDefinition,
}
/// The `SyntheticHoldings` profile. `currency` prices market values;
/// `securities` gives each declared security's unit, so the parser can
/// state quantities in it. `snapshot` is the snapshot record's ID.
#[derive(Clone, Debug)]
pub struct HoldingsProfile {
    pub parser_version: String,
    pub currency: UnitDefinition,
    pub securities: Vec<HoldingsSecurity>,
    pub snapshot: SnapshotId,
}
/// Explicit synthetic holdings grammar: one account scope's positions as of
/// one day. `scope` names local accounts.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyntheticHoldingsV1 {
    pub as_of: String,
    pub scope: Vec<AccountId>,
    pub completeness: CoverageStatus,
    pub market_value: Option<String>,
    pub positions: Vec<SyntheticHoldingRowV1>,
    pub prices: Vec<SyntheticPriceRowV1>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyntheticHoldingRowV1 {
    pub source: String,
    pub identifier: String,
    pub symbol: Option<String>,
    pub quantity: String,
    pub market_value: Option<String>,
}

/// One price a holdings file reports for the security `source` and
/// `identifier` name: `price` in `currency` per unit of quantity on quantity
/// basis `basis`, quoted by `venue` on `observed` to `precision` decimal
/// places.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyntheticPriceRowV1 {
    pub source: String,
    pub identifier: String,
    pub venue: String,
    pub price: String,
    pub currency: String,
    pub observed: String,
    pub precision: u8,
    pub basis: u32,
}
impl SyntheticPriceRowV1 {
    /// The fields the row reports, in file order, each a known string.
    pub fn reported_fields(&self) -> Vec<ReportedFieldV1> {
        [
            ("source", self.source.clone()),
            ("identifier", self.identifier.clone()),
            ("venue", self.venue.clone()),
            ("price", self.price.clone()),
            ("currency", self.currency.clone()),
            ("observed", self.observed.clone()),
            ("precision", self.precision.to_string()),
            ("basis", self.basis.to_string()),
        ]
        .into_iter()
        .map(|(name, value)| ReportedFieldV1 {
            name: name.into(),
            value: SourceValue::Known(value),
        })
        .collect()
    }
}

/// The `SyntheticRates` profile. `currencies` are the currency units a row
/// may name, by native code, and `rates` is the rates record's ID.
#[derive(Clone, Debug)]
pub struct RatesProfile {
    pub parser_version: String,
    pub currencies: Vec<UnitDefinition>,
    pub rates: FxRatesId,
}
/// One rate a rates file reports: the price of one `base` unit in `quote`,
/// quoted by `venue` on `observed` to `precision` decimal places.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyntheticRateRowV1 {
    pub base: String,
    pub quote: String,
    pub rate: String,
    pub observed: String,
    pub venue: String,
    pub precision: u8,
}
impl SyntheticRateRowV1 {
    /// The fields the row reports, in file order, each a known string.
    pub fn reported_fields(&self) -> Vec<ReportedFieldV1> {
        [
            ("base", self.base.clone()),
            ("quote", self.quote.clone()),
            ("rate", self.rate.clone()),
            ("observed", self.observed.clone()),
            ("venue", self.venue.clone()),
            ("precision", self.precision.to_string()),
        ]
        .into_iter()
        .map(|(name, value)| ReportedFieldV1 {
            name: name.into(),
            value: SourceValue::Known(value),
        })
        .collect()
    }
}

/// One explicitly typed metadata content reference is mandatory for every receipt.
pub const CAPTURE_METADATA_MEDIA_TYPE: &str = "application/vnd.currents.capture-metadata.v1+json";
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportCaptureMetadataV1 {
    pub receipt_id: ReceiptId,
    pub source_identity: SourceIdentityV1,
    pub original_capture_time: RecordedInstant,
    pub file_digest: Digest,
    pub sanitizer_version: String,
    pub profile_id: String,
    pub parser_version: String,
    pub unit: UnitDefinition,
}
choices!(CoverageStatus {
    Complete,
    Partial,
    Unknown
});
choices!(ObservationKind {
    Movement,
    Balance,
    Holding,
    Valuation,
    Identity,
    Tombstone
});
choices!(RelationshipKind {
    Lifecycle,
    Transfer,
    Payroll,
    Duplicate,
    Overlap,
    Refund
});
// How a retrieval ended: complete, partial, cut short by the source, or
// failed. Only a complete receipt is evidence of complete retrieval.
choices!(ImportResult {
    Complete,
    Partial,
    Truncated,
    Failed
});
dto!(CoverageV1 {
    scope: DateScope,
    status: CoverageStatus
});
dto!(SourceIdentityV1 { source:String, connection_id:ConnectionId, device_id:Option<DeviceId> });
impl Ord for SourceIdentityV1 {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (&self.source, self.connection_id, self.device_id).cmp(&(
            &other.source,
            other.connection_id,
            other.device_id,
        ))
    }
}
impl PartialOrd for SourceIdentityV1 {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
dto!(SourceAliasV1 {
    source: SourceIdentityV1,
    original_id: String
});
dto!(ContentReferenceV1 {
    digest: Digest,
    byte_count: Count,
    media_type: String
});
dto!(ImportReceiptV1 { id:ReceiptId, source:SourceIdentityV1, adapter_version:String, parser_version:String, requested_coverage:Vec<CoverageV1>, reported_coverage:Vec<CoverageV1>, received_time:RecordedInstant, result:ImportResult, cursor:SourceValue<String>, contents:Vec<ContentReferenceV1> });
dto!(ReportedFieldV1 { name:String, value:SourceValue<String> });
dto!(ObservationVersionV1 { id:ObservationId, revision:RevisionV1<ObservationId>, source:SourceIdentityV1, original_ids:Vec<String>, sanitized_representation:String, reported_fields:Vec<ReportedFieldV1>, temporal:TemporalValue, semantic_kind:ObservationKind, tombstone_of:Option<ObservationId>, content_digest:Digest });
dto!(MovementFacetV1 { lineage_key:FacetId, kind:ObservationKind, amount:SourceValue<Amount>, temporal:TemporalValue });
dto!(ParseProductV1 { source_version_id:ObservationId, parser_id:String, parser_version:String, facets:Vec<MovementFacetV1> });
// What a source-reported balance measures (technical design section 6).
// Only balances of the same kind compare. A lender's payoff quote and its
// accrued-interest figure are their own kinds, never a posted balance.
choices!(BalanceKindV1 {
    Posted,
    Available,
    Statement,
    Payoff,
    AccruedInterest,
    Unknown
});
dto!(BalanceFacetKindV1 {
    facet: FacetId,
    kind: BalanceKindV1
});
// Addressable immutable product. `balance_kinds` holds one kind for each
// balance facet, in facet ID order.
dto!(AddressedParseProductV1 {
    id: ParseProductId,
    product: ParseProductV1,
    balance_kinds: Vec<BalanceFacetKindV1>
});
impl AddressedParseProductV1 {
    pub fn validate(&self) -> Result<(), EngineError> {
        if RecordId::from(self.id) == self.product.source_version_id.into()
            || self
                .product
                .facets
                .iter()
                .any(|facet| facet.lineage_key.uuid() == self.id.uuid())
        {
            return Err(EngineError::refused("id").naming(self.id));
        }
        let mut balances: Vec<FacetId> = self
            .product
            .facets
            .iter()
            .filter(|facet| facet.kind == ObservationKind::Balance)
            .map(|facet| facet.lineage_key)
            .collect();
        balances.sort();
        let named: Vec<FacetId> = self.balance_kinds.iter().map(|k| k.facet).collect();
        if named != balances || !named.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err(EngineError::refused("balance_kinds").naming(self.id));
        }
        Ok(())
    }
    /// The kind of balance `facet` reports.
    pub fn balance_kind(&self, facet: FacetId) -> BalanceKindV1 {
        self.balance_kinds
            .iter()
            .find(|k| k.facet == facet)
            .map_or(BalanceKindV1::Unknown, |k| k.kind)
    }
}
dto!(EvidenceAllocationV1 {
    observation: ObservationId,
    facet: FacetId,
    amount: Amount
});
