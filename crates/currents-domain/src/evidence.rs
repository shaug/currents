//! Pure evidence publication. No storage handles, clocks, UUID generation or monetary authority.
use crate::investments::holdings::Rows;
use currents_types::{
    amount::Amount,
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    evidence::{
        CAPTURE_METADATA_MEDIA_TYPE, CaptureBatchV1, CaptureFormatV1, EvidenceContentV1,
        ImportCaptureMetadataV1, ImportResult, MovementFacetV1, ObservationKind,
        ObservationVersionV1, ReportedFieldV1, SyntheticHoldingsV1, SyntheticImportRowV1,
        SyntheticRateRowV1,
    },
    fx::FxRatesV1,
    ids::{Digest, ObservationId},
    investments::HoldingsSnapshotV1,
    ledger::UnitDefinition,
    measure::Money,
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::{Date, SourceValue, TemporalValue},
};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub struct ValidatedEvidenceBatchV1(CaptureBatchV1);
pub(crate) fn safe(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    ![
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
    .any(|s| lower.contains(s))
}
impl ValidatedEvidenceBatchV1 {
    pub fn new(batch: CaptureBatchV1) -> Result<Self, EngineError> {
        let receipt = &batch.receipt;
        batch.unit.validate()?;
        if batch.sanitized_contract != "synthetic-allowlist/1" {
            return Err(EngineError::refused("sanitized_contract"));
        }
        if batch.source_identity.source != "synthetic" || batch.source_identity.device_id.is_some()
        {
            return Err(EngineError::refused("source_identity"));
        }
        if batch.connection_id != batch.source_identity.connection_id {
            return Err(EngineError::refused("connection_id"));
        }
        if receipt.source != batch.source_identity {
            return Err(EngineError::refused("receipt.source").naming(receipt.id));
        }
        if receipt.parser_version != batch.parser_version
            || !matches!(batch.parser_version.as_str(), "1" | "2")
        {
            return Err(EngineError::refused("parser_version"));
        }
        if receipt.adapter_version != "synthetic-file/1" {
            return Err(EngineError::refused("receipt.adapter_version").naming(receipt.id));
        }
        if receipt.requested_coverage != batch.coverage
            || receipt.reported_coverage != batch.coverage
            || batch.coverage.len() > 16
        {
            return Err(EngineError::refused("coverage"));
        }
        if receipt.cursor != batch.cursor || batch.cursor != SourceValue::Absent {
            return Err(EngineError::refused("cursor"));
        }
        if receipt.result != ImportResult::Complete {
            return Err(EngineError::refused("receipt.result").naming(receipt.id));
        }
        if batch.observations.len() > 9_998 || batch.products.len() != batch.observations.len() {
            return Err(EngineError::refused("observations"));
        }
        if receipt.contents.len() != 2
            || batch.contents.len() != batch.observations.len().saturating_add(2)
        {
            return Err(EngineError::refused("contents"));
        }
        let mut bytes = BTreeMap::new();
        for content in &batch.contents {
            if content.bytes.len() > 104_857_600
                || Digest(Sha256::digest(&content.bytes).into()) != content.digest
                || !safe(&content.bytes)
            {
                return Err(EngineError::refused("contents"));
            }
            bytes.insert(content.digest, content.bytes.as_slice());
        }
        let file = receipt
            .contents
            .first()
            .ok_or_else(|| EngineError::refused("receipt.contents").naming(receipt.id))?;
        if batch.contents.first().map(|content| content.digest) != Some(file.digest) {
            return Err(EngineError::refused("contents"));
        }

        if bytes.get(&file.digest).map(|b| b.len() as u64) != Some(file.byte_count.0) {
            return Err(EngineError::refused("contents"));
        }
        let metadata_reference = receipt
            .contents
            .get(1)
            .ok_or_else(|| EngineError::refused("receipt.contents").naming(receipt.id))?;
        let metadata_content = batch
            .contents
            .get(1)
            .ok_or_else(|| EngineError::refused("contents"))?;
        if metadata_reference.media_type != CAPTURE_METADATA_MEDIA_TYPE
            || metadata_reference.digest != metadata_content.digest
            || metadata_reference.byte_count.0 != metadata_content.bytes.len() as u64
            || metadata_content.bytes.len() > 1_048_576
            || file.media_type
                != if matches!(batch.format, CaptureFormatV1::InertText) {
                    "text/plain"
                } else {
                    "application/x-currents-synthetic"
                }
        {
            return Err(EngineError::refused("receipt.contents").naming(receipt.id));
        }
        let metadata: ImportCaptureMetadataV1 = serde_json::from_slice(&metadata_content.bytes)
            .map_err(|_| EngineError::refused("contents"))?;
        if metadata.schema_version != 1 {
            return Err(EngineError::version());
        }
        if metadata
            != (ImportCaptureMetadataV1 {
                schema_version: 1,
                receipt_id: receipt.id,
                source_identity: batch.source_identity.clone(),
                original_capture_time: batch.original_capture_time.clone(),
                file_digest: file.digest,
                sanitizer_version: batch.sanitized_contract.clone(),
                profile_id: batch.format.import_format().parser_id().into(),
                parser_version: batch.parser_version.clone(),
                unit: batch.unit.clone(),
            })
        {
            return Err(EngineError::refused("contents"));
        }
        // A holdings batch lists each position, then each price; a rates
        // batch lists each rate. Every other batch lists movements.
        let listed = match &batch.format {
            CaptureFormatV1::SyntheticHoldings(snapshot) => Some(snapshot.holdings.len()),
            CaptureFormatV1::SyntheticRates(_) => Some(0),
            _ => None,
        };
        let kind = |position: usize| match listed {
            None => ObservationKind::Movement,
            Some(listed) if position < listed => ObservationKind::Holding,
            Some(_) => ObservationKind::Valuation,
        };
        let mut ids = BTreeSet::from([receipt.id.uuid()]);
        for (position, (observation, product)) in
            batch.observations.iter().zip(&batch.products).enumerate()
        {
            product.validate()?;
            if product.product.source_version_id != observation.id
                || product.product.parser_id != batch.format.import_format().parser_id()
                || product.product.parser_version != batch.parser_version
                || product.product.facets.len() != 1
            {
                return Err(EngineError::refused("products").naming(product.id));
            }
            if observation.source != batch.source_identity
                || observation.prior_version.is_some()
                || observation.tombstone_of.is_some()
                || observation.semantic_kind != kind(position)
                || observation.sanitized_representation.len() > 1_048_576
                || bytes.get(&observation.content_digest).copied()
                    != Some(observation.sanitized_representation.as_bytes())
            {
                return Err(EngineError::refused("observations").naming(observation.id));
            }
            if serde_json::to_vec(observation)
                .map_err(|_| EngineError::refused("observations").naming(observation.id))?
                .len()
                > 1_048_576
            {
                return Err(EngineError::refused("observations").naming(observation.id));
            }
            if serde_json::to_vec(product)
                .map_err(|_| EngineError::refused("products").naming(product.id))?
                .len()
                > 1_048_576
            {
                return Err(EngineError::refused("products").naming(product.id));
            }
            let facet = product
                .product
                .facets
                .first()
                .ok_or_else(|| EngineError::refused("products").naming(product.id))?;
            for id in [
                observation.id.uuid(),
                product.id.uuid(),
                facet.lineage_key.uuid(),
            ] {
                if !ids.insert(id) {
                    return Err(EngineError::refused("products").naming(product.id));
                }
            }
            if facet.kind != kind(position) || facet.temporal != observation.temporal {
                return Err(EngineError::refused("products").naming(product.id));
            }
            if batch
                .contents
                .get(position.saturating_add(2))
                .map(|content| content.digest)
                != Some(observation.content_digest)
            {
                return Err(EngineError::refused("contents").naming(observation.id));
            }
            if listed.is_none() {
                validate_row(observation, facet, &batch.unit, file.digest, position)?;
            } else if observation.original_ids != file_ids(file.digest, position)? {
                return Err(EngineError::refused("observations").naming(observation.id));
            }
            if let SourceValue::Known(amount) = &facet.amount {
                amount.validate()?;
            }
        }
        let source = || {
            bytes
                .get(&file.digest)
                .copied()
                .ok_or_else(|| EngineError::refused("contents"))
        };
        match &batch.format {
            CaptureFormatV1::SyntheticHoldings(snapshot) => {
                snapshot_file(&batch, snapshot, source()?)?;
            }
            CaptureFormatV1::SyntheticRates(draft) => rates_file(&batch, draft, source()?)?,
            _ => {}
        }
        Ok(Self(batch))
    }
    /// Trusted host stages exactly these bytes in the existing encrypted store before atomic append.
    pub fn contents(&self) -> &[EvidenceContentV1] {
        &self.0.contents
    }
}
/// Similarity is review-only and carries no merge, supersession or recognition authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSimilarityCandidateV1 {
    pub incoming: ObservationId,
    pub existing: ObservationId,
}
pub struct EvidenceEngine;
impl EvidenceEngine {
    pub fn similarity_candidates(
        state: &DomainState,
        batch: &ValidatedEvidenceBatchV1,
    ) -> Vec<ImportSimilarityCandidateV1> {
        let mut candidates = Vec::new();
        for incoming in &batch.0.observations {
            for existing in state.records().of::<ObservationVersionV1>() {
                if existing.id != incoming.id
                    && ["amount", "unit", "effective", "description"]
                        .iter()
                        .all(|name| {
                            match (
                                existing
                                    .reported_fields
                                    .iter()
                                    .find(|field| field.name == *name),
                                incoming
                                    .reported_fields
                                    .iter()
                                    .find(|field| field.name == *name),
                            ) {
                                (Some(existing), Some(incoming)) => {
                                    existing.value == incoming.value
                                }
                                _ => false,
                            }
                        })
                    && existing.original_ids != incoming.original_ids
                {
                    candidates.push(ImportSimilarityCandidateV1 {
                        incoming: incoming.id,
                        existing: existing.id,
                    });
                }
            }
        }
        candidates
    }
    /// Publish `batch` after `state`: its receipt, observations and
    /// products, and for a holdings or rates batch the snapshot or rates
    /// record its rows give.
    pub fn publish(
        state: &DomainState,
        batch: &ValidatedEvidenceBatchV1,
    ) -> Result<DecisionPlan, EngineError> {
        let batch = &batch.0;
        // A snapshot changes no quantity, and rates convert nothing.
        match &batch.format {
            CaptureFormatV1::SyntheticHoldings(draft) => {
                return derived(
                    state,
                    batch,
                    |rows| {
                        crate::investments::holdings::derive(state, rows, draft)
                            .map(AuthoritativeRecordV1::HoldingsSnapshot)
                    },
                    "Holdings snapshot evidence only; no quantity change.",
                );
            }
            CaptureFormatV1::SyntheticRates(draft) => {
                return derived(
                    state,
                    batch,
                    |rows| crate::fx::rates(state, rows, draft).map(AuthoritativeRecordV1::FxRates),
                    crate::fx::RATES_ONLY,
                );
            }
            _ => {}
        }
        let mut records = Vec::new();
        if state.records().contains_key(&batch.receipt.id.into()) {
            return Err(EngineError::refused("receipt.id").naming(batch.receipt.id));
        }
        records.push(AuthoritativeRecordV1::ImportReceipt(batch.receipt.clone()));
        for observation in &batch.observations {
            let incoming = AuthoritativeRecordV1::ObservationVersion(observation.clone());
            match state.records().get(&observation.id.into()) {
                Some(prior) if prior != &incoming => {
                    return Err(EngineError::refused("observations").naming(observation.id));
                }
                Some(_) => {}
                None => records.push(incoming),
            }
        }
        for product in &batch.products {
            if state.records().contains_key(&product.id.into()) {
                return Err(EngineError::refused("products").naming(product.id));
            }
            // A reparse keeps source facet lineage; a new product cannot rename or resize it.
            for prior in state
                .records()
                .parse_products(product.product.source_version_id)
            {
                if prior
                    .product
                    .facets
                    .iter()
                    .map(|f| f.lineage_key)
                    .collect::<Vec<_>>()
                    != product
                        .product
                        .facets
                        .iter()
                        .map(|f| f.lineage_key)
                        .collect::<Vec<_>>()
                {
                    return Err(EngineError::refused("products").naming(product.id));
                }
            }
            records.push(AuthoritativeRecordV1::AddressedParseProduct(
                product.clone(),
            ));
        }
        Ok(DecisionPlan {
            records,
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Evidence import only; no recognition or provider precedence.".into(),
            }),
        })
    }
}

/// The plan that publishes `batch` after `state`: its receipt, then each
/// observation and product, all new, then the one record `derive` gives
/// from those rows, with `NoEffect` accounting for `reason`.
fn derived(
    state: &DomainState,
    batch: &CaptureBatchV1,
    derive: impl FnOnce(&Rows) -> Result<AuthoritativeRecordV1, EngineError>,
    reason: &str,
) -> Result<DecisionPlan, EngineError> {
    if state.records().contains_key(&batch.receipt.id.into()) {
        return Err(EngineError::refused("receipt.id").naming(batch.receipt.id));
    }
    let mut rows = Rows::new();
    for (observation, product) in batch.observations.iter().zip(&batch.products) {
        if state.records().contains_key(&observation.id.into()) {
            return Err(EngineError::refused("observations").naming(observation.id));
        }
        if state.records().contains_key(&product.id.into()) {
            return Err(EngineError::refused("products").naming(product.id));
        }
        let facet = product
            .product
            .facets
            .first()
            .ok_or_else(|| EngineError::refused("products").naming(product.id))?;
        rows.insert(observation.id, (observation, facet));
    }
    let record = derive(&rows)?;
    let mut records = vec![AuthoritativeRecordV1::ImportReceipt(batch.receipt.clone())];
    records.extend(
        batch
            .observations
            .iter()
            .cloned()
            .map(AuthoritativeRecordV1::ObservationVersion),
    );
    records.extend(
        batch
            .products
            .iter()
            .cloned()
            .map(AuthoritativeRecordV1::AddressedParseProduct),
    );
    records.push(record);
    Ok(DecisionPlan {
        records,
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: reason.into(),
        }),
    })
}

/// The file and row identities a synthetic row's observation lists first.
fn file_ids(file: Digest, position: usize) -> Result<Vec<String>, EngineError> {
    Ok(vec![
        format!(
            "file:{}",
            serde_json::to_string(&file)
                .map_err(|_| EngineError::refused("contents"))?
                .trim_matches('"')
        ),
        format!("row:{position}"),
    ])
}

/// `text` as an exact amount in `unit`: an optional minus sign, digits with
/// no leading zero, and a fraction no longer than the unit's exponent. A
/// malformed `text` is refused as the input in `field`.
pub(crate) fn decimal(
    field: &'static str,
    text: &str,
    unit: &UnitDefinition,
) -> Result<Amount, EngineError> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let mut parts = unsigned.split('.');
    let whole = parts.next().ok_or_else(|| EngineError::refused(field))?;
    let fraction = parts.next();
    if text.len() > 58
        || whole.is_empty()
        || (whole.len() > 1 && whole.starts_with('0'))
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || parts.next().is_some()
        || fraction.is_some_and(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(EngineError::refused(field));
    }
    let scale =
        u8::try_from(fraction.map_or(0, str::len)).map_err(|_| EngineError::refused(field))?;
    if scale > unit.exponent {
        return Err(EngineError::precision());
    }
    Amount::new(
        text.replace('.', "")
            .parse()
            .map_err(|_| EngineError::refused(field))?,
        scale,
        unit.id,
    )
}

/// A dated valuation row, as a price or rate profile reports it.
pub(crate) struct ValuationRow<'r> {
    /// The quoted value's text.
    pub(crate) value: &'r str,
    /// The observed day's text.
    pub(crate) observed: &'r str,
    pub(crate) venue: &'r str,
    pub(crate) precision: u8,
    pub(crate) fields: Vec<ReportedFieldV1>,
}

/// The value and day of a dated valuation row whose observation and facet
/// are `parsed`. The row names its venue and quotes at most 18 places, and
/// its value reads as an amount of `unit` at that precision. The
/// observation reports the row's fields, and it and its facet are
/// valuations dated the civil day the row states as text. The facet's
/// amount is the value. Any other row is refused as `field`, naming the
/// observation; a value with more places than its precision is a precision
/// error.
pub(crate) fn valuation_row(
    (observation, facet): (&ObservationVersionV1, &MovementFacetV1),
    row: &ValuationRow<'_>,
    unit: &UnitDefinition,
    field: &'static str,
) -> Result<(Amount, Date), EngineError> {
    let refused = || EngineError::refused(field).naming(observation.id);
    if row.venue.trim().is_empty() || row.precision > 18 {
        return Err(refused());
    }
    let TemporalValue::Date {
        civil,
        original_text,
    } = &observation.temporal
    else {
        return Err(refused());
    };
    let quoted = UnitDefinition {
        exponent: row.precision,
        ..unit.clone()
    };
    let value = decimal(field, row.value, &quoted)
        .map_err(|e| e.naming(observation.id))?
        .normalized()?;
    if *original_text != row.observed
        || civil.to_string() != row.observed
        || observation.semantic_kind != ObservationKind::Valuation
        || observation.reported_fields != row.fields
        || facet.kind != ObservationKind::Valuation
        || facet.temporal != observation.temporal
        || normalized(&facet.amount)? != SourceValue::Known(value)
    {
        return Err(refused());
    }
    Ok((value, *civil))
}

/// `value` with a known amount normalized, as history returns every amount.
/// A record derived again from its rows compares its amounts this way.
pub(crate) fn normalized(value: &SourceValue<Amount>) -> Result<SourceValue<Amount>, EngineError> {
    Ok(match value {
        SourceValue::Known(amount) => SourceValue::Known(amount.normalized()?),
        other => other.clone(),
    })
}

/// A holdings batch's snapshot draft states exactly what its file states:
/// the scope, completeness, as-of date and total, and one observation per
/// position and then per price, in file order.
fn snapshot_file(
    batch: &CaptureBatchV1,
    snapshot: &HoldingsSnapshotV1,
    file: &[u8],
) -> Result<(), EngineError> {
    let source: SyntheticHoldingsV1 =
        serde_json::from_slice(file).map_err(|_| EngineError::refused("contents"))?;
    let total = source
        .market_value
        .as_deref()
        .map(|text| decimal("market_value", text, &batch.unit).map(Money::from))
        .transpose()?;
    let as_of = matches!(&snapshot.as_of,
        TemporalValue::Date { original_text, .. } if *original_text == source.as_of);
    if !as_of {
        return Err(EngineError::refused("snapshot.as_of").naming(snapshot.id));
    }
    if snapshot.receipt != batch.receipt.id {
        return Err(EngineError::refused("snapshot.receipt").naming(snapshot.id));
    }
    if snapshot.scope != source.scope {
        return Err(EngineError::refused("snapshot.scope").naming(snapshot.id));
    }
    if snapshot.completeness != source.completeness {
        return Err(EngineError::refused("snapshot.completeness").naming(snapshot.id));
    }
    if snapshot.currency != batch.unit.id {
        return Err(EngineError::refused("snapshot.currency").naming(snapshot.id));
    }
    if snapshot.market_value != total {
        return Err(EngineError::refused("snapshot.market_value").naming(snapshot.id));
    }
    if !snapshot.absences.is_empty() {
        return Err(EngineError::refused("snapshot.absences").naming(snapshot.id));
    }
    if snapshot.holdings.len() != source.positions.len() {
        return Err(EngineError::refused("snapshot.holdings").naming(snapshot.id));
    }
    if snapshot.prices.len() != source.prices.len() {
        return Err(EngineError::refused("snapshot.prices").naming(snapshot.id));
    }
    if source.positions.len().saturating_add(source.prices.len()) != batch.observations.len() {
        return Err(EngineError::refused("observations"));
    }
    let (positions, prices) = batch.observations.split_at(source.positions.len());
    for ((holding, row), observation) in snapshot
        .holdings
        .iter()
        .zip(&source.positions)
        .zip(positions)
    {
        if holding.observation != observation.id
            || observation.sanitized_representation
                != serde_json::to_string(row)
                    .map_err(|_| EngineError::refused("snapshot.holdings").naming(snapshot.id))?
        {
            return Err(EngineError::refused("snapshot.holdings").naming(snapshot.id));
        }
    }
    for ((price, row), observation) in snapshot.prices.iter().zip(&source.prices).zip(prices) {
        if price.observation != observation.id
            || observation.sanitized_representation
                != serde_json::to_string(row)
                    .map_err(|_| EngineError::refused("snapshot.prices").naming(snapshot.id))?
        {
            return Err(EngineError::refused("snapshot.prices").naming(snapshot.id));
        }
    }
    Ok(())
}

/// A rates batch's draft states exactly what its file states: one rate per
/// row, in file order, each naming its row's observation.
fn rates_file(batch: &CaptureBatchV1, rates: &FxRatesV1, file: &[u8]) -> Result<(), EngineError> {
    let source: Vec<SyntheticRateRowV1> =
        serde_json::from_slice(file).map_err(|_| EngineError::refused("contents"))?;
    if rates.receipt != batch.receipt.id {
        return Err(EngineError::refused("rates.receipt").naming(rates.id));
    }
    if rates.rates.len() != source.len() {
        return Err(EngineError::refused("rates.rates").naming(rates.id));
    }
    if source.len() != batch.observations.len() {
        return Err(EngineError::refused("observations"));
    }
    for ((rate, row), observation) in rates.rates.iter().zip(&source).zip(&batch.observations) {
        if rate.observation != observation.id
            || observation.sanitized_representation
                != serde_json::to_string(row)
                    .map_err(|_| EngineError::refused("rates.rates").naming(rates.id))?
        {
            return Err(EngineError::refused("rates.rates").naming(rates.id));
        }
    }
    Ok(())
}

// Validate independently supplied typed batches against their retained source fields.
fn validate_row(
    observation: &ObservationVersionV1,
    facet: &MovementFacetV1,
    unit: &UnitDefinition,
    file: Digest,
    position: usize,
) -> Result<(), EngineError> {
    let row: SyntheticImportRowV1 = serde_json::from_str(&observation.sanitized_representation)
        .map_err(|_| EngineError::refused("observations").naming(observation.id))?;
    if row.unit != unit.native_code {
        return Err(EngineError::refused("unit").naming(observation.id));
    }
    let expected = vec![
        ReportedFieldV1 {
            name: "original_id".into(),
            value: row.original_id,
        },
        ReportedFieldV1 {
            name: "amount".into(),
            value: row.amount,
        },
        ReportedFieldV1 {
            name: "unit".into(),
            value: SourceValue::Known(row.unit),
        },
        ReportedFieldV1 {
            name: "effective".into(),
            value: row.effective,
        },
        ReportedFieldV1 {
            name: "description".into(),
            value: row.description,
        },
    ];
    if observation.reported_fields != expected {
        return Err(EngineError::refused("observations").naming(observation.id));
    }
    let mut original_ids = file_ids(file, position)?;
    if let SourceValue::Known(id) = &expected
        .first()
        .ok_or_else(|| EngineError::refused("observations").naming(observation.id))?
        .value
    {
        original_ids.push(id.clone());
    }
    if observation.original_ids != original_ids {
        return Err(EngineError::refused("observations").naming(observation.id));
    }
    let effective = &expected
        .get(3)
        .ok_or_else(|| EngineError::refused("observations").naming(observation.id))?
        .value;
    let valid_time = match (effective, &observation.temporal) {
        (
            SourceValue::Known(text),
            TemporalValue::Date {
                civil,
                original_text,
            },
        ) => &civil.to_string() == text && original_text == text,
        (SourceValue::Known(_), _) => false,
        (_, TemporalValue::Unknown { original_text }) => original_text.is_empty(),
        _ => false,
    };
    if !valid_time {
        return Err(EngineError::refused("observations").naming(observation.id));
    }
    let amount = &expected
        .get(1)
        .ok_or_else(|| EngineError::refused("observations").naming(observation.id))?
        .value;
    // The facet holds the row's amount: parsed when the row states one, and in
    // the same state otherwise.
    let parsed = match amount {
        SourceValue::Known(text) => SourceValue::Known(decimal("amount", text, unit)?),
        SourceValue::Missing => SourceValue::Missing,
        SourceValue::Unknown => SourceValue::Unknown,
        SourceValue::Null => SourceValue::Null,
        SourceValue::Absent => SourceValue::Absent,
        SourceValue::Deleted => SourceValue::Deleted,
    };
    if facet.amount != parsed {
        return Err(EngineError::refused("products").naming(observation.id));
    }
    Ok(())
}
