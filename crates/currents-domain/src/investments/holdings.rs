//! Holdings snapshots: what a source reports an account scope held on one
//! day. A snapshot never changes a recognized quantity. A complete snapshot
//! asserts that each position in its scope whose security it omits holds
//! none, unless it also lists a position whose identifier names no
//! security; a partial or unknown snapshot asserts nothing about what it
//! omits.
use super::InvestmentEngine;
use crate::catalog::unit;
use crate::evidence::{decimal, normalized};
use crate::replay::Transition;
use currents_types::{
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    evidence::{
        AddressedParseProductV1, CoverageStatus, MovementFacetV1, ObservationKind,
        ObservationVersionV1, ReportedFieldV1, SyntheticHoldingRowV1, SyntheticPriceRowV1,
    },
    ids::{AccountId, CommitSeq, ObservationId, ReceiptId, SnapshotId},
    investments::{
        HoldingAbsenceV1, HoldingsSnapshotV1, PositionV1, SecuritySourceIdV1, SnapshotHoldingV1,
        SnapshotPriceV1,
    },
    ledger::{AccountComponentV1, UnitDefinition, UnitKind},
    measure::{Money, Quantity},
    recognition::SourceFacetBindingV1,
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::{Date, SourceValue, TemporalValue},
};
use std::collections::{BTreeMap, BTreeSet};

/// Each listed observation and its one facet.
pub(crate) type Rows<'a> = BTreeMap<ObservationId, (&'a ObservationVersionV1, &'a MovementFacetV1)>;

pub(crate) fn snapshots(state: &DomainState) -> impl Iterator<Item = &HoldingsSnapshotV1> {
    state.records().of::<HoldingsSnapshotV1>()
}

/// The fields a holdings row reports, as the profile records them.
fn fields(row: &SyntheticHoldingRowV1) -> Vec<ReportedFieldV1> {
    let known = |value: &String| SourceValue::Known(value.clone());
    let optional = |value: &Option<String>| value.as_ref().map_or(SourceValue::Absent, known);
    [
        ("source", known(&row.source)),
        ("identifier", known(&row.identifier)),
        ("symbol", optional(&row.symbol)),
        ("quantity", known(&row.quantity)),
        ("market_value", optional(&row.market_value)),
    ]
    .into_iter()
    .map(|(name, value)| ReportedFieldV1 {
        name: name.into(),
        value,
    })
    .collect()
}

/// The snapshot record `draft` publishes after `state`, with the absences
/// it asserts and the prices its file reports. Each holding names its observation, the security its
/// identifier names at `state` and its quantity in that security's unit, or
/// no security when the identifier names none; a display symbol names
/// nothing. A scope whose positions hold one security twice is refused.
///
/// An unmapped holding could be any security in scope, so a complete
/// snapshot that lists one records no absence. An absence's version counts
/// the absences recorded for its position in publication order, and `prior`
/// names the snapshot that holds the previous version, whatever their as-of
/// dates: a statement imported late takes the next version.
pub(crate) fn derive(
    state: &DomainState,
    rows: &Rows,
    draft: &HoldingsSnapshotV1,
) -> Result<HoldingsSnapshotV1, EngineError> {
    if draft.schema_version != 1 {
        return Err(EngineError::version());
    }
    let TemporalValue::Date {
        civil,
        original_text,
    } = &draft.as_of
    else {
        return Err(EngineError::refused("as_of"));
    };
    let currency = unit(state, draft.currency)?;
    let scope: BTreeSet<AccountId> = draft.scope.iter().copied().collect();
    if state.records().contains_key(&draft.id.into()) {
        return Err(EngineError::refused("id").naming(draft.id));
    }
    if civil.to_string() != *original_text {
        return Err(EngineError::refused("as_of"));
    }
    if currency.kind != UnitKind::Currency {
        return Err(EngineError::refused("currency"));
    }
    if scope.is_empty() || scope.len() > 256 || scope.len() != draft.scope.len() {
        return Err(EngineError::refused("scope"));
    }
    if rows.len() != draft.holdings.len().saturating_add(draft.prices.len()) {
        return Err(EngineError::refused("holdings"));
    }
    if draft
        .market_value
        .is_some_and(|m| m.unit_id() != currency.id || m.amount().scale > currency.exponent)
    {
        return Err(EngineError::refused("market_value"));
    }
    for account in &scope {
        let declared = state
            .records()
            .of::<AccountComponentV1>()
            .any(|c| c.account_id == *account);
        if !declared {
            return Err(crate::catalog::incomplete());
        }
    }
    let mut listed = BTreeSet::new();
    for holding in &draft.holdings {
        let (observation, facet) = rows
            .get(&holding.observation)
            .ok_or_else(|| EngineError::refused("holdings").naming(holding.observation))?;
        let row: SyntheticHoldingRowV1 =
            serde_json::from_str(&observation.sanitized_representation)
                .map_err(|_| EngineError::refused("holdings").naming(observation.id))?;
        let identifier = SecuritySourceIdV1 {
            source: row.source.clone(),
            identifier: row.identifier.clone(),
        };
        let (security, quantity) = match InvestmentEngine::resolve(state, &identifier)? {
            Some(security) => (
                Some(security.root),
                Some(Quantity::from(
                    decimal("quantity", &row.quantity, &unit(state, security.unit_id)?)?
                        .normalized()?,
                )),
            ),
            None => (None, None),
        };
        let market_value = row
            .market_value
            .as_deref()
            .map(|text| {
                decimal("market_value", text, &currency)
                    .and_then(|amount| amount.normalized())
                    .map(Money::from)
            })
            .transpose()?;
        let expected = SnapshotHoldingV1 {
            observation: observation.id,
            security,
            quantity,
            market_value,
        };
        let stated = SnapshotHoldingV1 {
            quantity: holding.quantity.map(Quantity::normalized).transpose()?,
            market_value: holding.market_value.map(Money::normalized).transpose()?,
            ..holding.clone()
        };
        if observation.semantic_kind != ObservationKind::Holding
            || observation.temporal != draft.as_of
            || observation.reported_fields != fields(&row)
            || facet.kind != ObservationKind::Holding
            || facet.temporal != draft.as_of
            || normalized(&facet.amount)?
                != quantity.map_or(SourceValue::Unknown, |q| SourceValue::Known(q.amount()))
            || stated != expected
            || security.is_some_and(|s| !listed.insert(s))
        {
            return Err(EngineError::refused("holdings").naming(observation.id));
        }
    }
    for price in &draft.prices {
        let (observation, facet) = rows
            .get(&price.observation)
            .ok_or_else(|| EngineError::refused("prices").naming(price.observation))?;
        let row: SyntheticPriceRowV1 = serde_json::from_str(&observation.sanitized_representation)
            .map_err(|_| EngineError::refused("prices").naming(observation.id))?;
        let identifier = SecuritySourceIdV1 {
            source: row.source.clone(),
            identifier: row.identifier.clone(),
        };
        let quoted = UnitDefinition {
            exponent: row.precision,
            ..currency.clone()
        };
        // The row's day, as the parser states it.
        let observed = observation.temporal.clone();
        let dated = matches!(&observed, TemporalValue::Date { civil, original_text }
            if *original_text == row.observed && civil.to_string() == row.observed);
        let expected = SnapshotPriceV1 {
            observation: observation.id,
            security: InvestmentEngine::resolve(state, &identifier)?.map(|s| s.root),
            venue: row.venue.clone(),
            price: decimal("price", &row.price, &quoted)?.normalized()?.into(),
            observed: observed.clone(),
            precision: row.precision,
            basis: row.basis,
        };
        let stated = SnapshotPriceV1 {
            price: price.price.normalized()?,
            ..price.clone()
        };
        if !dated
            || observation.semantic_kind != ObservationKind::Valuation
            || observation.reported_fields != row.reported_fields()
            || facet.kind != ObservationKind::Valuation
            || facet.temporal != observed
            || normalized(&facet.amount)? != SourceValue::Known(expected.price.amount())
            || stated != expected
            || row.venue.trim().is_empty()
            || row.currency != currency.native_code
            || row.precision > 18
            || row.basis == 0
        {
            return Err(EngineError::refused("prices").naming(observation.id));
        }
    }
    // The position each security in scope belongs to.
    let mut held = BTreeMap::new();
    for p in state.records().of::<PositionV1>() {
        if scope.contains(&p.quantity_account) && held.insert(p.security, p.id).is_some() {
            return Err(EngineError::refused("scope").naming(p.id));
        }
    }
    let mut snapshot = draft.clone();
    snapshot.absences = vec![];
    let unmapped = draft.holdings.iter().any(|h| h.security.is_none());
    if draft.completeness == CoverageStatus::Complete && !unmapped {
        for (security, position) in held {
            if listed.contains(&security) {
                continue;
            }
            let prior = snapshots(state)
                .flat_map(|s| s.absences.iter().map(move |a| (s.id, a)))
                .filter(|(_, a)| a.position == position)
                .max_by_key(|(_, a)| a.version);
            let version = match prior {
                Some((_, a)) => a
                    .version
                    .checked_add(1)
                    .ok_or_else(|| EngineError::refused("absences"))?,
                None => 1,
            };
            snapshot.absences.push(HoldingAbsenceV1 {
                position,
                security,
                version,
                prior: prior.map(|(id, _)| id),
            });
        }
    }
    Ok(snapshot)
}

/// The one position whose quantity account is `account`.
pub(crate) fn position_of(
    state: &DomainState,
    account: AccountId,
) -> Result<&PositionV1, EngineError> {
    let mut positions = state
        .records()
        .of::<PositionV1>()
        .filter(|p| p.quantity_account == account);
    match (positions.next(), positions.next()) {
        (Some(position), None) => Ok(position),
        _ => Err(EngineError::refused("quantity_account")),
    }
}

/// Check the evidence of an opening of `component`'s account at `cutoff`:
/// one snapshot as of the cutoff lists it as a holding of the security of
/// the one position whose quantity account that is, with the evidence's
/// quantity, and its scope covers that account.
pub(crate) fn opening_evidence(
    state: &DomainState,
    component: &AccountComponentV1,
    evidence: &SourceFacetBindingV1,
    cutoff: Date,
) -> Result<(), EngineError> {
    let position = position_of(state, component.account_id)?;
    let mut listed = snapshots(state).filter_map(|snapshot| {
        snapshot
            .holdings
            .iter()
            .find(|h| h.observation == evidence.observation)
            .map(|holding| (snapshot, holding))
    });
    let (Some((snapshot, holding)), None) = (listed.next(), listed.next()) else {
        return Err(EngineError::refused("evidence").naming(evidence.observation));
    };
    let quantity = holding
        .quantity
        .ok_or_else(|| EngineError::refused("evidence").naming(snapshot.id))?;
    if !matches!(snapshot.as_of, TemporalValue::Date { civil, .. } if civil == cutoff)
        || !snapshot.scope.contains(&position.quantity_account)
        || holding.security != Some(position.security)
        || quantity.normalized()? != Quantity::from(evidence.amount).normalized()?
    {
        return Err(EngineError::refused("evidence").naming(snapshot.id));
    }
    Ok(())
}

/// The plan replay derives again for `snapshot`: its receipt and each
/// listed observation are new in the next projection, and the record is the
/// one `derive` gives from the prior prefix.
pub(crate) fn readmit(
    transition: &mut Transition,
    snapshot: &HoldingsSnapshotV1,
) -> Result<DecisionPlan, EngineError> {
    let holdings = snapshot.holdings.iter().map(|h| h.observation);
    let wanted: BTreeSet<ObservationId> = holdings
        .chain(snapshot.prices.iter().map(|p| p.observation))
        .collect();
    let record = readmitted(transition, snapshot.receipt, &wanted, |prior, rows| {
        derive(prior, rows, snapshot)
    })?;
    Ok(DecisionPlan {
        records: vec![AuthoritativeRecordV1::HoldingsSnapshot(record)],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Holdings snapshot evidence only; no quantity change.".into(),
        }),
    })
}

/// What `derive` gives on the prior projection from each observation in
/// `wanted` and its one facet, as the next projection holds them. The
/// receipt `receipt` and every one of those observations are new since the
/// prior projection, and each observation has one addressed product.
pub(crate) fn readmitted<T>(
    transition: &mut Transition,
    receipt: ReceiptId,
    wanted: &BTreeSet<ObservationId>,
    derive: impl FnOnce(&DomainState, &Rows) -> Result<T, EngineError>,
) -> Result<T, EngineError> {
    let (prior, next) = transition.both();
    if prior.contains_key(&receipt.into()) || next.records().find(receipt).is_none() {
        return Err(EngineError::refused("receipt").naming(receipt));
    }
    // In product ID order, as a scan of every product gives them.
    let mut products: Vec<&AddressedParseProductV1> = wanted
        .iter()
        .flat_map(|source| next.records().parse_products(*source))
        .collect();
    products.sort_by_key(|product| product.id);
    let mut found = BTreeMap::new();
    for product in products {
        let source = product.product.source_version_id;
        let Some(observation) = next.records().find(source) else {
            return Err(EngineError::refused("holdings").naming(source));
        };
        let [facet] = product.product.facets.as_slice() else {
            return Err(EngineError::refused("holdings").naming(source));
        };
        if prior.contains_key(&source.into())
            || found
                .insert(source, (observation.clone(), facet.clone()))
                .is_some()
        {
            return Err(EngineError::refused("holdings").naming(source));
        }
    }
    let rows: Rows = found
        .iter()
        .map(|(source, (observation, facet))| (*source, (observation, facet)))
        .collect();
    derive(transition.prior(), &rows)
}

/// The latest snapshot that lists a position's security: its quantity in
/// the security's unit and its source market value. A read result, not a
/// record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotQuantityV1 {
    pub snapshot: SnapshotId,
    pub as_of: Date,
    pub quantity: Quantity,
    pub market_value: Option<Money>,
}

/// An absence assertion no later snapshot contradicts by listing the
/// security. A read result, not a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotAbsenceV1 {
    pub snapshot: SnapshotId,
    pub as_of: Date,
    pub version: u32,
}

/// The positions a snapshot lists with no security. Any of them could be a
/// position's security. A read result, not a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotUnmappedV1 {
    pub snapshot: SnapshotId,
    pub as_of: Date,
    pub observations: Vec<ObservationId>,
}

/// What snapshots report for one position. See `latest`.
pub(crate) type Latest = (
    Option<SnapshotQuantityV1>,
    Option<SnapshotAbsenceV1>,
    Option<SnapshotUnmappedV1>,
);

/// For `position` through `through`: the latest snapshot whose scope covers
/// its quantity account and lists its security; the latest absence
/// assertion for it when no snapshot at least as late lists the security;
/// and the unmapped positions of the latest snapshot whose scope covers its
/// quantity account, if it lists any. Snapshots order by as-of date, then
/// by the commit of their receipt. The current absence is therefore the one
/// with the latest as-of date, not the highest version.
pub(crate) fn latest(
    state: &DomainState,
    position: &PositionV1,
    through: Date,
) -> Result<Latest, EngineError> {
    type Keyed<T> = Option<((Date, Option<CommitSeq>), T)>;
    let mut listed: Keyed<SnapshotQuantityV1> = None;
    let mut absent: Keyed<SnapshotAbsenceV1> = None;
    let mut covering: Keyed<(&HoldingsSnapshotV1, Date)> = None;
    for snapshot in snapshots(state) {
        let TemporalValue::Date { civil, .. } = snapshot.as_of else {
            return Err(EngineError::refused("as_of").naming(snapshot.id));
        };
        if civil > through || !snapshot.scope.contains(&position.quantity_account) {
            continue;
        }
        let key = (
            civil,
            state.receipt_commits().get(&snapshot.receipt).copied(),
        );
        if covering.as_ref().is_none_or(|(old, _)| key > *old) {
            covering = Some((key, (snapshot, civil)));
        }
        let holding = snapshot
            .holdings
            .iter()
            .find(|h| h.security == Some(position.security));
        if let Some(holding) = holding
            && listed.as_ref().is_none_or(|(old, _)| key > *old)
        {
            let value = SnapshotQuantityV1 {
                snapshot: snapshot.id,
                as_of: civil,
                quantity: holding
                    .quantity
                    .ok_or_else(|| EngineError::refused("holdings").naming(snapshot.id))?,
                market_value: holding.market_value,
            };
            listed = Some((key, value));
        }
        let absence = snapshot.absences.iter().find(|a| a.position == position.id);
        if let Some(absence) = absence
            && absent.as_ref().is_none_or(|(old, _)| key > *old)
        {
            let value = SnapshotAbsenceV1 {
                snapshot: snapshot.id,
                as_of: civil,
                version: absence.version,
            };
            absent = Some((key, value));
        }
    }
    let current = match (&listed, absent) {
        (Some((seen, _)), Some((key, absence))) if key > *seen => Some(absence),
        (None, Some((_, absence))) => Some(absence),
        _ => None,
    };
    let unmapped = covering.and_then(|(_, (snapshot, as_of))| {
        let observations: Vec<ObservationId> = snapshot
            .holdings
            .iter()
            .filter(|h| h.security.is_none())
            .map(|h| h.observation)
            .collect();
        (!observations.is_empty()).then_some(SnapshotUnmappedV1 {
            snapshot: snapshot.id,
            as_of,
            observations,
        })
    });
    Ok((listed.map(|(_, value)| value), current, unmapped))
}
