//! The owner's setup of a new dataset (CUR-038): its definition, its first
//! unit catalog and its starting policies, each currency declared after, and
//! the setup a client reads back.
use crate::catalog::incomplete;
use crate::dependencies::stale;
use crate::policy::{PolicyEngine, dataset};
use currents_types::{
    accounting::{BookkeepingFallbackV1, DateConversionPolicyV1, DateConversionV1},
    errors::EngineError,
    evidence::ContentReferenceV1,
    ids::{CommitSeq, Count, DatasetId, Digest, RecordId},
    ledger::{UnitCatalogV1, UnitKind},
    planning::ForecastCalendarDataV1,
    policy::{
        DatasetDefinitionV1, DatasetPolicyV1, DatasetV1, DatePolicyReferenceV1, DeclareCurrencyV1,
        DefineDatasetV1, PolicyReferenceV1, PolicySettingV1,
    },
    records::{AuthoritativeRecordV1, RevisionV1},
    results::{AccountingIntent, DecisionPlan, MetadataDeclarationV1},
    state::{DomainState, Revised},
    time::{DateBasis, ReadBasis, SourceValue},
};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;

pub struct DatasetEngine;

impl DatasetEngine {
    /// Sets up dataset `id` as its first commit: its definition in the
    /// request's timezone, with the calendar data of that zone's bundled
    /// TZif bytes, and reporting currency, a unit catalog of the
    /// request's currencies, a dataset policy, and a date conversion policy
    /// that converts civil dates only and requires a posting date.
    pub fn define(
        state: &DomainState,
        id: DatasetId,
        request: &DefineDatasetV1,
    ) -> Result<DecisionPlan, EngineError> {
        let zone = request.household_timezone.as_str();
        let Some((_, tzif)) = jiff_tzdb::get(zone).filter(|(name, _)| *name == zone) else {
            return Err(EngineError::refused("household_timezone"));
        };
        Self::set_up(state, id, request, household_calendar(zone, tzif)?)
    }

    /// The setup `define` planned, derived again for replay with the
    /// household calendar its commit stored, which a later bundled timezone
    /// database does not change. The calendar must be TZif data of the
    /// request's zone; the commit carries its bytes.
    pub(crate) fn replay(
        state: &DomainState,
        id: DatasetId,
        request: &DefineDatasetV1,
        calendar: &ForecastCalendarDataV1,
    ) -> Result<DecisionPlan, EngineError> {
        if calendar.timezone != request.household_timezone
            || calendar.timezone_data.media_type != "application/tzif"
        {
            return Err(EngineError::refused("household_calendar"));
        }
        Self::set_up(state, id, request, calendar.clone())
    }

    /// The setup records of `request` with `household_calendar`.
    fn set_up(
        state: &DomainState,
        id: DatasetId,
        request: &DefineDatasetV1,
        household_calendar: ForecastCalendarDataV1,
    ) -> Result<DecisionPlan, EngineError> {
        if state.through() != CommitSeq(0) {
            return Err(EngineError::refused("expected_head"));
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
                    household_timezone: SourceValue::Known(request.household_timezone.clone()),
                    household_calendar,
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
        crate::catalog::new_unit(state, request.unit_catalog, unit)
    }

    /// The setup of the dataset `state` holds: its definition, the
    /// identity and latest version of its dataset policy and of its date
    /// conversion policy, and the reporting currency that governs on the
    /// basis's effective end day: the highest-version policy revision in
    /// effect then that sets one, or else the definition's. A basis other
    /// than `state`'s commit is stale. A state without a definition or
    /// either policy is incomplete, and one with a second identity of
    /// either policy is refused on that policy's field. A basis with no
    /// effective end day is refused on `basis.effective_scope`.
    pub fn query(state: &DomainState, basis: &ReadBasis) -> Result<DatasetV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(stale());
        }
        let definition = dataset(state)?.clone();
        let policy = latest::<DatasetPolicyV1>(state, "dataset_policy")?;
        let date_policy = latest::<DateConversionPolicyV1>(state, "date_conversion_policy")?;
        let (Some(day), DateBasis::Effective) =
            (basis.effective_scope.end, basis.effective_scope.basis)
        else {
            return Err(EngineError::refused("basis.effective_scope"));
        };
        let reporting_currency = match PolicyEngine::governing(state, day)?.reporting_currency {
            PolicySettingV1::NotSet => SourceValue::Known(definition.reporting_currency),
            PolicySettingV1::Set { value, .. } => value,
        };
        Ok(DatasetV1 {
            reporting_currency,
            definition,
            dataset_policy: PolicyReferenceV1 {
                identity: policy.identity,
                version: policy.version,
            },
            date_conversion_policy: DatePolicyReferenceV1 {
                identity: date_policy.identity,
                version: date_policy.version,
            },
        })
    }
}

/// The calendar data of `zone`'s bundled TZif bytes `tzif`: the value
/// `CalendarEngine::new` gives for them, which a commitment in the
/// household zone names.
fn household_calendar(zone: &str, tzif: &[u8]) -> Result<ForecastCalendarDataV1, EngineError> {
    Ok(ForecastCalendarDataV1 {
        timezone: zone.into(),
        timezone_data_version: jiff_tzdb::VERSION.into(),
        timezone_data: ContentReferenceV1 {
            digest: Digest(Sha256::digest(tzif).into()),
            byte_count: Count(u64::try_from(tzif.len()).map_err(|_| EngineError::precision())?),
            media_type: "application/tzif".into(),
        },
    })
}

/// The latest revision of the one policy of kind `K` that `state` holds,
/// refused on `field` when a second identity has a revision.
fn latest<'s, K: Revised>(
    state: &'s DomainState,
    field: &'static str,
) -> Result<&'s RevisionV1<K::Id>, EngineError> {
    let mut revisions = state.records().of::<K>().map(Revised::revision);
    let mut latest = revisions.next().ok_or_else(incomplete)?;
    for revision in revisions {
        if revision.identity != latest.identity {
            return Err(EngineError::refused(field).naming(revision.identity));
        }
        if revision.version > latest.version {
            latest = revision;
        }
    }
    Ok(latest)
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
