//! Strict selected synthetic profiles. Preserves row order, explicit source states and bytes.
use crate::capture::{BoundedEvidence, MAX_CHUNK_BYTES};
use currents_types::{
    amount::Amount,
    errors::EngineError,
    evidence::{
        AddressedParseProductV1, CAPTURE_METADATA_MEDIA_TYPE, CaptureBatch, CaptureFormat,
        ContentReferenceV1, EvidenceContent, HoldingsProfile, ImportCaptureMetadataV1,
        ImportContext, ImportFormat, ImportReceiptV1, ImportResult, ImportRowIds, MovementFacetV1,
        ObservationKind, ObservationVersionV1, ParseProductV1, ParserProfile, RatesProfile,
        ReportedFieldV1, SyntheticHoldingsV1, SyntheticImportRowV1, SyntheticRateRowV1,
    },
    fx::{FxRateV1, FxRatesV1},
    ids::{Count, Digest},
    investments::{HoldingsSnapshotV1, SecuritySourceIdV1, SnapshotHoldingV1, SnapshotPriceV1},
    ledger::{UnitDefinition, UnitKind},
    measure::{Money, Quantity, Rate},
    records::RevisionV1,
    time::{Date, SourceValue, TemporalValue},
};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

type CsvRow = SyntheticImportRowV1;
pub struct FileParser;
fn digest(bytes: &[u8]) -> Digest {
    Digest(Sha256::digest(bytes).into())
}
fn invalid<T>(_: T) -> EngineError {
    EngineError::invalid()
}
fn state_map<T, U>(
    value: SourceValue<T>,
    f: impl FnOnce(T) -> Result<U, EngineError>,
) -> Result<SourceValue<U>, EngineError> {
    Ok(match value {
        SourceValue::Known(v) => SourceValue::Known(f(v)?),
        SourceValue::Missing => SourceValue::Missing,
        SourceValue::Unknown => SourceValue::Unknown,
        SourceValue::Null => SourceValue::Null,
        SourceValue::Absent => SourceValue::Absent,
        SourceValue::Deleted => SourceValue::Deleted,
    })
}
fn amount(text: String, unit: &UnitDefinition) -> Result<Amount, EngineError> {
    if text.is_empty() || text.len() > 58 {
        return Err(EngineError::precision());
    }
    let unsigned = text.strip_prefix('-').unwrap_or(&text);
    let mut parts = unsigned.split('.');
    let whole = parts.next().ok_or_else(EngineError::precision)?;
    let fraction = parts.next();
    if parts.next().is_some()
        || whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || (whole.len() > 1 && whole.starts_with('0'))
        || fraction.is_some_and(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(EngineError::precision());
    }
    let scale = u8::try_from(fraction.map_or(0, str::len)).map_err(invalid)?;
    if scale > unit.exponent {
        return Err(EngineError::precision());
    }
    let coefficient = text.replace('.', "").parse::<i128>().map_err(invalid)?;
    Amount::new(coefficient, scale, unit.id)
}
/// The CSV library deliberately accepts malformed quotes; this fixed-profile lexical gate does not.
fn csv_quotes(text: &str) -> Result<(), EngineError> {
    let mut quoted = false;
    let mut field_start = true;
    let mut after_quote = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                } else {
                    quoted = false;
                    after_quote = true;
                }
            }
        } else if after_quote {
            if matches!(c, ',' | '\n' | '\r') {
                after_quote = false;
                field_start = true;
            } else {
                return Err(EngineError::invalid());
            }
        } else if c == '"' {
            if !field_start {
                return Err(EngineError::invalid());
            }
            quoted = true;
            field_start = false;
        } else {
            field_start = matches!(c, ',' | '\n' | '\r');
        }
    }
    if quoted {
        Err(EngineError::invalid())
    } else {
        Ok(())
    }
}
fn rows(bytes: &[u8], format: ImportFormat) -> Result<Vec<CsvRow>, EngineError> {
    if format == ImportFormat::SyntheticManual {
        if bytes.len() > MAX_CHUNK_BYTES {
            return Err(EngineError::invalid());
        }
        return serde_json::from_slice(bytes).map_err(invalid);
    }
    let text = std::str::from_utf8(bytes).map_err(invalid)?;
    csv_quotes(text)?;
    let mut reader = csv::ReaderBuilder::new().flexible(false).from_reader(bytes);
    if reader
        .headers()
        .map_err(invalid)?
        .iter()
        .collect::<Vec<_>>()
        != ["original_id", "amount", "unit", "effective", "description"]
    {
        return Err(EngineError::invalid());
    }
    let mut out = Vec::new();
    for record in reader.records() {
        let r = record.map_err(invalid)?;
        if r.as_slice().len() > MAX_CHUNK_BYTES || out.len() >= 10_000 {
            return Err(EngineError::invalid());
        }
        let known = |n| {
            r.get(n)
                .map(|s| SourceValue::Known(s.to_owned()))
                .ok_or_else(EngineError::invalid)
        };
        out.push(CsvRow {
            original_id: known(0)?,
            amount: known(1)?,
            unit: r.get(2).ok_or_else(EngineError::invalid)?.into(),
            effective: known(3)?,
            description: known(4)?,
        });
    }
    Ok(out)
}
/// Refuse a body that is not plain text or that bears a secret marker, then
/// the context's identities. No generic transport envelope is accepted.
fn screen(bytes: &[u8], ctx: &ImportContext) -> Result<(), EngineError> {
    let text = std::str::from_utf8(bytes).map_err(invalid)?;
    let lower = text.to_ascii_lowercase();
    if [
        "authorization",
        "bearer ",
        "access_token",
        "refresh_token",
        "password",
        "private key",
        "cookie:",
        "client_secret",
        "token=",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
        || text
            .bytes()
            .any(|b| b == 0 || b == 127 || (b < 32 && !matches!(b, b'\t' | b'\r' | b'\n')))
        || text.starts_with("MZ")
        || text.starts_with("PK")
        || text.starts_with("#!")
    {
        return Err(EngineError::invalid());
    }
    if ctx.source.source != "synthetic" || ctx.source.device_id.is_some() || ctx.coverage.len() > 16
    {
        return Err(EngineError::invalid());
    }
    let mut identities = BTreeSet::from([ctx.receipt_id.uuid()]);
    for ids in &ctx.row_ids {
        for id in [ids.observation.uuid(), ids.product.uuid(), ids.facet.uuid()] {
            if !identities.insert(id) {
                return Err(EngineError::invalid());
            }
        }
    }
    Ok(())
}
fn day(text: &str) -> Result<TemporalValue, EngineError> {
    let fmt =
        ::time::format_description::parse_borrowed::<2>("[year]-[month]-[day]").map_err(invalid)?;
    Ok(TemporalValue::Date {
        civil: Date::parse(text, &fmt).map_err(invalid)?,
        original_text: text.to_owned(),
    })
}
/// The file and row identities a row's observation lists first.
fn row_ids(file: Digest, position: usize) -> Result<Vec<String>, EngineError> {
    Ok(vec![
        format!(
            "file:{}",
            serde_json::to_string(&file)
                .map_err(invalid)?
                .trim_matches('"')
        ),
        format!("row:{position}"),
    ])
}
/// One parsed row: its observation, its product and its retained bytes.
type Parsed = (ObservationVersionV1, AddressedParseProductV1, Vec<u8>);
/// The batch that retains `file`, its capture metadata and each row.
fn assemble(
    file: Vec<u8>,
    ctx: ImportContext,
    format: CaptureFormat,
    parser_version: String,
    unit: UnitDefinition,
    parsed: Vec<Parsed>,
) -> Result<CaptureBatch, EngineError> {
    let file_digest = digest(&file);
    let file_reference = ContentReferenceV1 {
        digest: file_digest,
        byte_count: Count(file.len() as u64),
        media_type: if matches!(format, CaptureFormat::InertText) {
            "text/plain"
        } else {
            "application/x-currents-synthetic"
        }
        .into(),
    };
    let metadata = ImportCaptureMetadataV1 {
        receipt_id: ctx.receipt_id,
        source_identity: ctx.source.clone(),
        original_capture_time: ctx.captured_at.clone(),
        file_digest,
        sanitizer_version: "synthetic-allowlist/1".into(),
        profile_id: format.import_format().parser_id().into(),
        parser_version: parser_version.clone(),
        unit: unit.clone(),
    };
    let metadata_bytes = serde_json::to_vec(&metadata).map_err(invalid)?;
    if metadata_bytes.len() > MAX_CHUNK_BYTES {
        return Err(EngineError::invalid());
    }
    let metadata_reference = ContentReferenceV1 {
        digest: digest(&metadata_bytes),
        byte_count: Count(metadata_bytes.len() as u64),
        media_type: CAPTURE_METADATA_MEDIA_TYPE.into(),
    };
    let mut contents = vec![
        EvidenceContent {
            digest: file_digest,
            bytes: file,
        },
        EvidenceContent {
            digest: metadata_reference.digest,
            bytes: metadata_bytes,
        },
    ];
    let mut observations = Vec::new();
    let mut products = Vec::new();
    for (observation, product, bytes) in parsed {
        contents.push(EvidenceContent {
            digest: observation.content_digest,
            bytes,
        });
        observations.push(observation);
        products.push(product);
    }
    let receipt = ImportReceiptV1 {
        id: ctx.receipt_id,
        source: ctx.source.clone(),
        adapter_version: "synthetic-file/1".into(),
        parser_version: parser_version.clone(),
        requested_coverage: ctx.coverage.clone(),
        reported_coverage: ctx.coverage.clone(),
        received_time: ctx.received_at,
        result: ImportResult::Complete,
        cursor: SourceValue::Absent,
        contents: vec![file_reference, metadata_reference],
    };
    Ok(CaptureBatch {
        format,
        unit,
        connection_id: ctx.source.connection_id,
        source_identity: ctx.source,
        parser_version,
        coverage: ctx.coverage,
        cursor: SourceValue::Absent,
        observations,
        sanitized_contract: "synthetic-allowlist/1".into(),
        original_capture_time: ctx.captured_at,
        receipt,
        products,
        contents,
    })
}
/// What one row reports: its retained bytes, its original identities and
/// fields, its date, and its one facet's kind and amount.
struct Row {
    bytes: Vec<u8>,
    original_ids: Vec<String>,
    fields: Vec<ReportedFieldV1>,
    temporal: TemporalValue,
    kind: ObservationKind,
    amount: SourceValue<Amount>,
}
/// `row`'s observation and its product with one facet, under `ids`.
fn observed(
    ctx: &ImportContext,
    ids: &ImportRowIds,
    parser: (ImportFormat, &str),
    row: Row,
) -> Result<Parsed, EngineError> {
    if row.bytes.len() > MAX_CHUNK_BYTES {
        return Err(EngineError::invalid());
    }
    let observation = ObservationVersionV1 {
        id: ids.observation,
        revision: RevisionV1::first(ids.observation),
        source: ctx.source.clone(),
        original_ids: row.original_ids,
        sanitized_representation: String::from_utf8(row.bytes.clone()).map_err(invalid)?,
        reported_fields: row.fields,
        temporal: row.temporal.clone(),
        semantic_kind: row.kind,
        tombstone_of: None,
        content_digest: digest(&row.bytes),
    };
    let product = AddressedParseProductV1 {
        id: ids.product,
        product: ParseProductV1 {
            source_version_id: ids.observation,
            parser_id: parser.0.parser_id().into(),
            parser_version: parser.1.into(),
            facets: vec![MovementFacetV1 {
                lineage_key: ids.facet,
                kind: row.kind,
                amount: row.amount,
                temporal: row.temporal,
            }],
        },
        balance_kinds: vec![],
    };
    Ok((observation, product, row.bytes))
}
fn field(name: &str, value: SourceValue<String>) -> ReportedFieldV1 {
    ReportedFieldV1 {
        name: name.into(),
        value,
    }
}
fn optional(value: Option<&String>) -> SourceValue<String> {
    value.map_or(SourceValue::Absent, |v| SourceValue::Known(v.clone()))
}
impl FileParser {
    /// The number of rows the `format` parser reads from `bytes`, read as
    /// that parser reads them, so a caller can allocate each row's IDs
    /// before it parses. Refuses a file that parser cannot read.
    pub fn count(bytes: &[u8], format: ImportFormat) -> Result<usize, EngineError> {
        if matches!(
            format,
            ImportFormat::SyntheticHoldings | ImportFormat::SyntheticRates
        ) && bytes.len() > MAX_CHUNK_BYTES
        {
            return Err(EngineError::invalid());
        }
        match format {
            ImportFormat::SyntheticCsv | ImportFormat::SyntheticManual => {
                Ok(rows(bytes, format)?.len())
            }
            ImportFormat::InertText => Ok(0),
            ImportFormat::SyntheticHoldings => {
                let source: SyntheticHoldingsV1 = serde_json::from_slice(bytes).map_err(invalid)?;
                Ok(source.positions.len().saturating_add(source.prices.len()))
            }
            ImportFormat::SyntheticRates => {
                let source: Vec<SyntheticRateRowV1> =
                    serde_json::from_slice(bytes).map_err(invalid)?;
                Ok(source.len())
            }
        }
    }

    pub fn parse(
        input: BoundedEvidence,
        profile: ParserProfile,
    ) -> Result<CaptureBatch, EngineError> {
        if !(profile.format.parser_versions()).contains(&profile.parser_version.as_str()) {
            return Err(EngineError::version());
        }
        profile.unit.validate()?;
        let format = match profile.format {
            ImportFormat::SyntheticCsv => CaptureFormat::SyntheticCsv,
            ImportFormat::SyntheticManual => CaptureFormat::SyntheticManual,
            ImportFormat::InertText => CaptureFormat::InertText,
            ImportFormat::SyntheticHoldings | ImportFormat::SyntheticRates => {
                return Err(EngineError::invalid());
            }
        };
        screen(&input.bytes, &input.context)?;
        let ctx = input.context;
        let parsed = if profile.format == ImportFormat::InertText {
            let lower = String::from_utf8_lossy(&input.bytes).to_ascii_lowercase();
            if lower.contains("http:") || lower.contains("https:") || lower.contains('<') {
                return Err(EngineError::invalid());
            }
            Vec::new()
        } else {
            rows(&input.bytes, profile.format)?
        };
        // Reserve a receipt, frozen no-effect manifest and decision under C04's unchanged 20,000-item limit.
        if parsed.len() != ctx.row_ids.len() || parsed.len() > 9_998 {
            return Err(EngineError::invalid());
        }
        let file_digest = digest(&input.bytes);
        let mut out = Vec::new();
        for (position, (row, ids)) in parsed.into_iter().zip(&ctx.row_ids).enumerate() {
            if row.unit != profile.unit.native_code {
                return Err(EngineError::invalid());
            }
            let bytes = serde_json::to_vec(&row).map_err(invalid)?;
            let temporal = match &row.effective {
                SourceValue::Known(s) => day(s)?,
                _ => TemporalValue::Unknown {
                    original_text: String::new(),
                },
            };
            let amount = state_map(row.amount.clone(), |s| amount(s, &profile.unit))?;
            let mut original_ids = row_ids(file_digest, position)?;
            if let SourceValue::Known(id) = &row.original_id {
                original_ids.push(id.clone());
            }
            let fields = vec![
                field("original_id", row.original_id),
                field("amount", row.amount),
                field("unit", SourceValue::Known(row.unit)),
                field("effective", row.effective),
                field("description", row.description),
            ];
            let row = Row {
                bytes,
                original_ids,
                fields,
                temporal,
                kind: ObservationKind::Movement,
                amount,
            };
            out.push(observed(
                &ctx,
                ids,
                (profile.format, &profile.parser_version),
                row,
            )?);
        }
        assemble(
            input.bytes,
            ctx,
            format,
            profile.parser_version,
            profile.unit,
            out,
        )
    }

    /// Parse a `SyntheticHoldings` snapshot. Each position becomes one
    /// `Holding` observation whose facet states its quantity in its
    /// security's unit, or `Unknown` when its identifier names no security
    /// in `profile`. The symbol never identifies a security. Each price
    /// then becomes one `Valuation` observation whose facet states the
    /// price in the profile's currency, to the precision the row quotes.
    pub fn parse_holdings(
        input: BoundedEvidence,
        profile: HoldingsProfile,
    ) -> Result<CaptureBatch, EngineError> {
        if !(ImportFormat::SyntheticHoldings.parser_versions())
            .contains(&profile.parser_version.as_str())
        {
            return Err(EngineError::version());
        }
        profile.currency.validate()?;
        for security in &profile.securities {
            security.unit.validate()?;
        }
        screen(&input.bytes, &input.context)?;
        let ctx = input.context;
        let snapshot = profile.snapshot.uuid();
        let reused = ctx.receipt_id.uuid() == snapshot
            || ctx.row_ids.iter().any(|r| {
                [r.observation.uuid(), r.product.uuid(), r.facet.uuid()].contains(&snapshot)
            });
        if input.bytes.len() > MAX_CHUNK_BYTES || reused {
            return Err(EngineError::invalid());
        }
        let source: SyntheticHoldingsV1 = serde_json::from_slice(&input.bytes).map_err(invalid)?;
        let scope: BTreeSet<_> = source.scope.iter().collect();
        let rows = source.positions.len().saturating_add(source.prices.len());
        if rows != ctx.row_ids.len()
            || rows > 9_998
            || source.scope.is_empty()
            || source.scope.len() > 256
            || scope.len() != source.scope.len()
        {
            return Err(EngineError::invalid());
        }
        let as_of = day(&source.as_of)?;
        let price = |text: Option<&String>| {
            text.map(|t| {
                let value = amount(t.clone(), &profile.currency)?;
                Money::of(value, &profile.currency, "currency")
            })
            .transpose()
        };
        let file_digest = digest(&input.bytes);
        let mut named = BTreeSet::new();
        let mut out = Vec::new();
        let mut holdings = Vec::new();
        for (position, (row, ids)) in source.positions.iter().zip(&ctx.row_ids).enumerate() {
            let identifier = SecuritySourceIdV1 {
                source: row.source.clone(),
                identifier: row.identifier.clone(),
            };
            if row.source.trim().is_empty()
                || row.identifier.trim().is_empty()
                || !named.insert((&row.source, &row.identifier))
            {
                return Err(EngineError::invalid());
            }
            let security = profile
                .securities
                .iter()
                .find(|s| s.identifier == identifier);
            let quantity = security
                .map(|s| {
                    Quantity::of(
                        amount(row.quantity.clone(), &s.unit)?,
                        &s.unit,
                        "securities",
                    )
                })
                .transpose()?;
            holdings.push(SnapshotHoldingV1 {
                observation: ids.observation,
                security: security.map(|s| s.security),
                quantity,
                market_value: price(row.market_value.as_ref())?,
            });
            let row = Row {
                bytes: serde_json::to_vec(row).map_err(invalid)?,
                original_ids: row_ids(file_digest, position)?,
                fields: vec![
                    field("source", SourceValue::Known(row.source.clone())),
                    field("identifier", SourceValue::Known(row.identifier.clone())),
                    field("symbol", optional(row.symbol.as_ref())),
                    field("quantity", SourceValue::Known(row.quantity.clone())),
                    field("market_value", optional(row.market_value.as_ref())),
                ],
                temporal: as_of.clone(),
                kind: ObservationKind::Holding,
                amount: quantity.map_or(SourceValue::Unknown, |q| SourceValue::Known(q.amount())),
            };
            out.push(observed(
                &ctx,
                ids,
                (ImportFormat::SyntheticHoldings, &profile.parser_version),
                row,
            )?);
        }
        let mut prices = Vec::new();
        let first = source.positions.len();
        for (position, (row, ids)) in source
            .prices
            .iter()
            .zip(ctx.row_ids.iter().skip(first))
            .enumerate()
        {
            if row.source.trim().is_empty()
                || row.identifier.trim().is_empty()
                || row.venue.trim().is_empty()
                || row.currency != profile.currency.native_code
                || row.precision > 18
                || row.basis == 0
            {
                return Err(EngineError::invalid());
            }
            let quoted = UnitDefinition {
                exponent: row.precision,
                ..profile.currency.clone()
            };
            let price = amount(row.price.clone(), &quoted)?;
            let on = day(&row.observed)?;
            let identifier = SecuritySourceIdV1 {
                source: row.source.clone(),
                identifier: row.identifier.clone(),
            };
            prices.push(SnapshotPriceV1 {
                observation: ids.observation,
                security: profile
                    .securities
                    .iter()
                    .find(|s| s.identifier == identifier)
                    .map(|s| s.security),
                venue: row.venue.clone(),
                price: Money::of(price, &quoted, "currency")?,
                observed: on.clone(),
                precision: row.precision,
                basis: row.basis,
            });
            let row = Row {
                bytes: serde_json::to_vec(row).map_err(invalid)?,
                original_ids: row_ids(file_digest, first.saturating_add(position))?,
                fields: row.reported_fields(),
                temporal: on,
                kind: ObservationKind::Valuation,
                amount: SourceValue::Known(price),
            };
            out.push(observed(
                &ctx,
                ids,
                (ImportFormat::SyntheticHoldings, &profile.parser_version),
                row,
            )?);
        }
        let snapshot = HoldingsSnapshotV1 {
            id: profile.snapshot,
            receipt: ctx.receipt_id,
            as_of,
            scope: source.scope,
            completeness: source.completeness,
            currency: profile.currency.id,
            holdings,
            market_value: price(source.market_value.as_ref())?,
            absences: vec![],
            prices,
        };
        assemble(
            input.bytes,
            ctx,
            CaptureFormat::SyntheticHoldings(Box::new(snapshot)),
            profile.parser_version,
            profile.currency,
            out,
        )
    }

    /// Parse a `SyntheticRates` file. Each row becomes one `Valuation`
    /// observation whose facet states the rate as an amount in the quote
    /// currency, to the precision the row quotes, and one rate in the
    /// batch's rates draft. A row names its currencies by the native codes
    /// of `profile`'s units.
    pub fn parse_rates(
        input: BoundedEvidence,
        profile: RatesProfile,
    ) -> Result<CaptureBatch, EngineError> {
        if !(ImportFormat::SyntheticRates.parser_versions())
            .contains(&profile.parser_version.as_str())
        {
            return Err(EngineError::version());
        }
        let mut codes = BTreeMap::new();
        for unit in &profile.currencies {
            unit.validate()?;
            if unit.kind != UnitKind::Currency || codes.insert(&unit.native_code, unit).is_some() {
                return Err(EngineError::invalid());
            }
        }
        let first = profile
            .currencies
            .first()
            .cloned()
            .ok_or_else(EngineError::invalid)?;
        screen(&input.bytes, &input.context)?;
        let ctx = input.context;
        let rates = profile.rates.uuid();
        let reused = ctx.receipt_id.uuid() == rates
            || ctx
                .row_ids
                .iter()
                .any(|r| [r.observation.uuid(), r.product.uuid(), r.facet.uuid()].contains(&rates));
        if input.bytes.len() > MAX_CHUNK_BYTES || reused {
            return Err(EngineError::invalid());
        }
        let source: Vec<SyntheticRateRowV1> =
            serde_json::from_slice(&input.bytes).map_err(invalid)?;
        if source.is_empty() || source.len() != ctx.row_ids.len() || source.len() > 9_998 {
            return Err(EngineError::invalid());
        }
        let file_digest = digest(&input.bytes);
        let mut pairs = BTreeSet::new();
        let mut out = Vec::new();
        let mut rates = Vec::new();
        for (position, (row, ids)) in source.iter().zip(&ctx.row_ids).enumerate() {
            let (Some(base), Some(quote)) = (codes.get(&row.base), codes.get(&row.quote)) else {
                return Err(EngineError::invalid());
            };
            if base.id == quote.id || row.venue.trim().is_empty() || row.precision > 18 {
                return Err(EngineError::invalid());
            }
            let quoted = UnitDefinition {
                exponent: row.precision,
                ..(*quote).clone()
            };
            let rate = amount(row.rate.clone(), &quoted)?;
            let on = day(&row.observed)?;
            if rate.coefficient() <= 0 || !pairs.insert((base.id, quote.id, &row.observed)) {
                return Err(EngineError::invalid());
            }
            rates.push(FxRateV1 {
                observation: ids.observation,
                rate: Rate {
                    per: base.id,
                    price: Money::of(rate, &quoted, "currencies")?,
                },
                observed: on.clone(),
                venue: row.venue.clone(),
                precision: row.precision,
            });
            let row = Row {
                bytes: serde_json::to_vec(row).map_err(invalid)?,
                original_ids: row_ids(file_digest, position)?,
                fields: row.reported_fields(),
                temporal: on,
                kind: ObservationKind::Valuation,
                amount: SourceValue::Known(rate),
            };
            out.push(observed(
                &ctx,
                ids,
                (ImportFormat::SyntheticRates, &profile.parser_version),
                row,
            )?);
        }
        let record = FxRatesV1 {
            id: profile.rates,
            receipt: ctx.receipt_id,
            rates,
        };
        assemble(
            input.bytes,
            ctx,
            CaptureFormat::SyntheticRates(Box::new(record)),
            profile.parser_version,
            first,
            out,
        )
    }
}
