//! The owner's setup of a new dataset (CUR-038): its definition, its first
//! unit catalog and its starting policies, and each currency declared after.
use crate::policy::dataset;
use currents_types::{
    accounting::{BookkeepingFallbackV1, DateConversionPolicyV1, DateConversionV1},
    errors::EngineError,
    ids::{CommitSeq, DatasetId, RecordId},
    ledger::{UnitCatalogV1, UnitKind},
    policy::{DatasetDefinitionV1, DatasetPolicyV1, DeclareCurrencyV1, DefineDatasetV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan, MetadataDeclarationV1},
    state::DomainState,
    time::SourceValue,
};
use std::collections::BTreeSet;

pub struct DatasetEngine;

impl DatasetEngine {
    /// Sets up dataset `id` as its first commit: its definition in the
    /// request's timezone and reporting currency, a unit catalog of the
    /// request's currencies, a dataset policy, and a date conversion policy
    /// that converts civil dates only and requires a posting date.
    pub fn define(
        state: &DomainState,
        id: DatasetId,
        request: &DefineDatasetV1,
    ) -> Result<DecisionPlan, EngineError> {
        if state.through() != CommitSeq(0) {
            return Err(EngineError::refused("expected_head"));
        }
        let zone = request.household_timezone.as_str();
        if jiff_tzdb::get(zone).is_none_or(|(name, _)| name != zone) {
            return Err(EngineError::refused("household_timezone"));
        }
        let (mut units, mut codes) = (BTreeSet::new(), BTreeSet::new());
        let currencies = &request.currencies;
        if currencies.is_empty()
            || currencies.iter().any(|unit| {
                unit.kind != UnitKind::Currency
                    || unit.validate().is_err()
                    || !units.insert(unit.id)
                    || !codes.insert(unit.native_code.as_str())
            })
        {
            return Err(EngineError::refused("currencies"));
        }
        if !units.contains(&request.reporting_currency) {
            return Err(EngineError::refused("reporting_currency"));
        }
        // Each record the setup writes has its own ID.
        let mut written = BTreeSet::from([RecordId::from(id)]);
        for (record, field) in [
            (request.unit_catalog.into(), "unit_catalog"),
            (request.dataset_policy.into(), "dataset_policy"),
            (
                request.date_conversion_policy.into(),
                "date_conversion_policy",
            ),
        ] {
            if !written.insert(record) {
                return Err(EngineError::refused(field));
            }
        }
        Ok(DecisionPlan {
            records: vec![
                AuthoritativeRecordV1::Dataset(DatasetDefinitionV1 {
                    id,
                    household_timezone: SourceValue::Known(zone.into()),
                    reporting_currency: request.reporting_currency,
                    unit_catalog: request.unit_catalog,
                }),
                AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
                    id: request.unit_catalog,
                    revision: RevisionV1::first(request.unit_catalog),
                    units: currencies.clone(),
                }),
                AuthoritativeRecordV1::DatasetPolicy(DatasetPolicyV1 {
                    id: request.dataset_policy,
                    revision: RevisionV1::first(request.dataset_policy),
                }),
                AuthoritativeRecordV1::DateConversionPolicy(DateConversionPolicyV1 {
                    id: request.date_conversion_policy,
                    revision: RevisionV1::first(request.date_conversion_policy),
                    conversion: DateConversionV1::CivilOnly,
                    bookkeeping: BookkeepingFallbackV1::RequirePosting,
                }),
            ],
            invalidations: vec![],
            accounting: AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
                accounts: vec![],
                units: currencies.clone(),
            }),
        })
    }

    /// Declares one more currency in a new unit catalog of its own, as
    /// `InvestmentEngine::declare_security` declares a security's unit.
    pub fn declare_currency(
        state: &DomainState,
        request: &DeclareCurrencyV1,
    ) -> Result<DecisionPlan, EngineError> {
        dataset(state)?;
        let unit = &request.unit;
        if unit.kind != UnitKind::Currency {
            return Err(EngineError::refused("unit.kind"));
        }
        unit.validate()?;
        for catalog in state.records().of::<UnitCatalogV1>() {
            if catalog
                .units
                .iter()
                .any(|old| old.id == unit.id || old.native_code == unit.native_code)
            {
                return Err(EngineError::refused("unit").naming(catalog.id));
            }
        }
        if state.records().contains_key(&request.unit_catalog.into()) {
            return Err(EngineError::refused("unit_catalog").naming(request.unit_catalog));
        }
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
                id: request.unit_catalog,
                revision: RevisionV1::first(request.unit_catalog),
                units: vec![unit.clone()],
            })],
            invalidations: vec![],
            accounting: AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
                accounts: vec![],
                units: vec![unit.clone()],
            }),
        })
    }
}

/// The setup request a commit's dataset definition records: the currencies
/// of the catalog it names, and the commit's dataset and date conversion
/// policies.
pub(crate) fn define_request(
    records: &[AuthoritativeRecordV1],
    definition: &DatasetDefinitionV1,
) -> Result<DefineDatasetV1, EngineError> {
    let SourceValue::Known(zone) = &definition.household_timezone else {
        return Err(EngineError::refused("household_timezone"));
    };
    let (mut currencies, mut policy, mut date_policy) = (None, None, None);
    for record in records {
        match record {
            AuthoritativeRecordV1::UnitCatalog(c) if c.id == definition.unit_catalog => {
                currencies = Some(c.units.clone());
            }
            AuthoritativeRecordV1::DatasetPolicy(p) => policy = policy.or(Some(p.id)),
            AuthoritativeRecordV1::DateConversionPolicy(p) => {
                date_policy = date_policy.or(Some(p.id));
            }
            _ => {}
        }
    }
    let missing = || EngineError::refused("records").naming(definition.id);
    Ok(DefineDatasetV1 {
        household_timezone: zone.clone(),
        reporting_currency: definition.reporting_currency,
        unit_catalog: definition.unit_catalog,
        currencies: currencies.ok_or_else(missing)?,
        dataset_policy: policy.ok_or_else(missing)?,
        date_conversion_policy: date_policy.ok_or_else(missing)?,
    })
}
