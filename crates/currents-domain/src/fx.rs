//! C11 currency exchanges. One exchange moves one currency out of an
//! external account and another currency into a second one. Each currency
//! balances on its own against an exchange-control account in that currency,
//! so the two amounts never offset each other. An exchange's quote converts
//! nothing else. Dated FX rates are evidence apart from any exchange.
use crate::catalog::{incomplete, known_time, unit, version};
use crate::evidence::decimal;
use crate::investments::holdings::{Rows, new_rows};
use crate::investments::quantity::{account, known_leg, owner_interpretation, slotted_entry};
use crate::investments::valuation::half_even;
use crate::lookup::Lookup;
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};

pub struct FxEngine;

fn invalid() -> EngineError {
    EngineError::invalid()
}

/// Where an exchange posting goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    /// The source leg's external account.
    Source,
    /// The exchange-control account in the source currency.
    SourceControl,
    /// The destination leg's external account.
    Destination,
    /// The exchange-control account in the destination currency.
    DestinationControl,
}

/// Whether an exchange record names `recognition`. Corrections and segment
/// replacements refuse such a recognition, as they refuse trades.
pub(crate) fn exchanges(state: &DomainState, recognition: &RecognitionV1) -> bool {
    state.records.values().any(|record| {
        matches!(record, AuthoritativeRecordV1::FxExchange(x) if x.recognition == recognition.id)
    })
}

/// The source amount `paid` times `quote`, exactly, in the quote's unit.
fn product(paid: Amount, quote: Amount) -> Result<Amount, EngineError> {
    let precision = EngineError::precision;
    let scale = paid.scale.checked_add(quote.scale).ok_or_else(precision)?;
    let coefficient = paid
        .coefficient
        .checked_mul(quote.coefficient)
        .ok_or_else(precision)?;
    Amount::new(coefficient, scale, quote.unit_id)?.normalized()
}

/// `exact` rounded half to even to a multiple of `increment`, a positive
/// amount in the same unit.
fn quantize(exact: Amount, increment: Amount) -> Result<Amount, EngineError> {
    let scale = exact.scale.max(increment.scale);
    let step = increment.checked_rescale(scale)?.coefficient;
    let steps = half_even(exact.checked_rescale(scale)?.coefficient, step)?;
    let coefficient = steps.checked_mul(step).ok_or_else(EngineError::precision)?;
    Amount::new(coefficient, scale, exact.unit_id)?.normalized()
}

/// The quoting source and quote time are known, the price is positive and
/// its direction is destination per source.
fn check_quote(quote: &FxQuoteV1, source: UnitId, destination: UnitId) -> Result<(), EngineError> {
    if quote.per != source
        || quote.price.unit_id != destination
        || quote.price.coefficient <= 0
        || !known_time(&quote.quoted_at)
        || quote.source.trim().is_empty()
        || quote.source.len() > 128
    {
        return Err(invalid());
    }
    Ok(())
}

/// `control` is an exchange-control account in `unit`.
fn check_control(state: &DomainState, control: AccountId, unit: UnitId) -> Result<(), EngineError> {
    let (component, catalog) = account(state, control)?;
    match catalog.origin {
        AccountOriginV1::Internal(c)
            if c.role == ControlRoleV1::ExchangeControl && component.unit_id == unit =>
        {
            Ok(())
        }
        _ => Err(invalid()),
    }
}

/// The request whose plan holds `exchange` and the records `next` holds
/// for it: its event, each side's leg and the recognition, whose postings
/// name the two exchange-control accounts.
pub(crate) fn request(
    next: &DomainState,
    exchange: &FxExchangeV1,
) -> Result<FxRequestV1, EngineError> {
    let Some(AuthoritativeRecordV1::FinancialEvent(event)) = next.records.get(&exchange.event_id)
    else {
        return Err(incomplete());
    };
    let Some(AuthoritativeRecordV1::Recognition(recognition)) =
        next.records.get(&RecordId(exchange.recognition.0))
    else {
        return Err(incomplete());
    };
    let side = |facet: &AdoptedFacetV1| {
        let Some(AuthoritativeRecordV1::FinancialLeg(leg)) =
            next.records.get(&RecordId(facet.leg_id.0))
        else {
            return Err(incomplete());
        };
        Ok(AdoptedLegV1 {
            leg: leg.clone(),
            sources: vec![facet.source.clone()],
        })
    };
    // The one other account the recognition posts in the leg's unit.
    let control = |leg: &FinancialLegV1| {
        let mut found = recognition
            .postings
            .iter()
            .filter(|p| p.account_id != leg.account_id && p.amount.unit_id == leg.movement.unit_id)
            .map(|p| p.account_id);
        match (found.next(), found.next()) {
            (Some(control), None) => Ok(control),
            _ => Err(invalid()),
        }
    };
    let source = side(&exchange.source)?;
    let destination = side(&exchange.destination)?;
    Ok(FxRequestV1 {
        schema_version: exchange.schema_version,
        id: exchange.id,
        event: event.clone(),
        source_control: control(&source.leg)?,
        destination_control: control(&destination.leg)?,
        source,
        destination,
        quote: exchange.quote.clone(),
        increment: exchange.increment,
        terms: RecognitionTermsV1 {
            recognition_id: exchange.recognition,
            lineage: recognition.lineage,
            postings: recognition.postings.clone(),
            bookkeeping_date: recognition.bookkeeping_date.clone(),
            date_policy: recognition.date_policy.clone(),
            unresolved_account: None,
            opening: None,
        },
        interpretation: exchange.interpretation.clone(),
        governing_policy: exchange.governing_policy.clone(),
    })
}

impl FxEngine {
    /// Plan one currency exchange. Both legs post in one recognition, so they
    /// freeze as one native entry. The source account is credited against
    /// the source exchange-control account, and the destination account is
    /// debited against the destination exchange-control account, so each
    /// currency balances on its own. The engine accepts the exchange only
    /// when the destination amount equals the source amount times the quote,
    /// rounded half to even to the declared increment, and it never adds a
    /// rounding posting.
    pub fn recognize(
        state: &DomainState,
        request: &FxRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        let lookup = Lookup::new(state);
        version(request.schema_version)?;
        let policy = state
            .dataset_policies
            .get(&(
                request.governing_policy.id,
                request.governing_policy.version,
            ))
            .ok_or_else(incomplete)?;
        if policy.id != request.governing_policy.id
            || policy.version != request.governing_policy.version
        {
            return Err(incomplete());
        }
        let interpretation = &request.interpretation;
        owner_interpretation(state, interpretation)?;
        let (source, destination) = (&request.source, &request.destination);
        let event = &request.event;
        if event.interpretation != SourceValue::Known(interpretation.clone())
            || !event.relationships.is_empty()
            || event.legs != [source.leg.id, destination.leg.id]
        {
            return Err(invalid());
        }
        let from = known_leg(
            &lookup,
            event.id,
            interpretation,
            source,
            UnitKind::Currency,
        )?;
        let to = known_leg(
            &lookup,
            event.id,
            interpretation,
            destination,
            UnitKind::Currency,
        )?;
        let (paid, received) = (source.leg.movement, destination.leg.movement);
        if from == to
            || paid.unit_id == received.unit_id
            || paid.coefficient >= 0
            || received.coefficient <= 0
        {
            return Err(invalid());
        }
        check_control(state, request.source_control, paid.unit_id)?;
        check_control(state, request.destination_control, received.unit_id)?;
        check_quote(&request.quote, paid.unit_id, received.unit_id)?;

        // The increment is a positive multiple of the destination unit's
        // smallest step.
        let increment = request.increment;
        let unit = lookup.unit(received.unit_id)?;
        if increment.unit_id != received.unit_id || increment.coefficient <= 0 {
            return Err(invalid());
        }
        increment.checked_rescale(unit.exponent)?;
        let exact = product(paid.checked_neg()?, request.quote.price)?;
        let posted = received.normalized()?;
        if quantize(exact, increment)? != posted {
            return Err(invalid());
        }
        let remainder = exact.checked_add(&posted.checked_neg()?)?.normalized()?;

        let mut ids = BTreeSet::new();
        let legs = [source, destination].map(|l| RecordId(l.leg.id.0));
        for id in [request.id, event.id].into_iter().chain(legs) {
            if id.0.is_nil() || !ids.insert(id) || state.records.contains_key(&id) {
                return Err(invalid());
            }
        }
        let (se, sp) = (&source.leg.effective, &source.leg.posting);
        let (de, dp) = (&destination.leg.effective, &destination.leg.posting);
        let required = BTreeMap::from([
            (Slot::Source, (paid, se, sp)),
            (Slot::SourceControl, (paid.checked_neg()?, se, sp)),
            (Slot::Destination, (received, de, dp)),
            (Slot::DestinationControl, (received.checked_neg()?, de, dp)),
        ]);
        let slot = |account_id: AccountId| match account_id {
            a if a == source.leg.account_id => Ok(Slot::Source),
            a if a == request.source_control => Ok(Slot::SourceControl),
            a if a == destination.leg.account_id => Ok(Slot::Destination),
            a if a == request.destination_control => Ok(Slot::DestinationControl),
            _ => Err(invalid()),
        };
        let recognition = slotted_entry(
            &lookup,
            slot,
            &[source, destination],
            &request.terms,
            &required,
            &mut ids,
        )?;
        let bound = |item: &AdoptedLegV1| AdoptedFacetV1 {
            leg_id: item.leg.id,
            source: item.sources[0].clone(),
        };
        let exchange = FxExchangeV1 {
            id: request.id,
            schema_version: 1,
            event_id: event.id,
            source: bound(source),
            destination: bound(destination),
            quote: request.quote.clone(),
            increment,
            exact,
            posted,
            remainder,
            recognition: request.terms.recognition_id,
            interpretation: interpretation.clone(),
            governing_policy: request.governing_policy.clone(),
        };
        Ok(DecisionPlan {
            records: vec![
                AuthoritativeRecordV1::FinancialEvent(event.clone()),
                AuthoritativeRecordV1::FinancialLeg(source.leg.clone()),
                AuthoritativeRecordV1::FinancialLeg(destination.leg.clone()),
                AuthoritativeRecordV1::FxExchange(exchange),
                AuthoritativeRecordV1::Recognition(recognition.clone()),
            ],
            invalidations: vec![],
            accounting: AccountingIntent::Recognition(recognition),
        })
    }
}

/// Why a rates plan has no accounting effect.
pub(crate) const RATES_ONLY: &str = "FX rate evidence only; no conversion.";

/// `id` is a declared currency whose native code is `code`.
fn currency(state: &DomainState, id: UnitId, code: &str) -> Result<UnitDefinition, EngineError> {
    let unit = unit(state, id)?;
    if unit.kind != UnitKind::Currency || unit.native_code != code {
        return Err(invalid());
    }
    Ok(unit)
}

/// The rates record `draft` publishes after `state`, with each rate's
/// observation and facet in `rows`. Every field of a rate is the one its
/// row reports, and its base and quote are declared currencies with the
/// row's codes. A base equal to its quote, a rate that is not positive or
/// has more places than its precision, and one pair observed twice on one
/// day are refused.
pub(crate) fn rates(
    state: &DomainState,
    rows: &Rows,
    draft: &FxRatesV1,
) -> Result<FxRatesV1, EngineError> {
    version(draft.schema_version)?;
    if draft.id.0.is_nil()
        || state.records.contains_key(&draft.id)
        || draft.rates.is_empty()
        || rows.len() != draft.rates.len()
    {
        return Err(invalid());
    }
    let mut pairs = BTreeSet::new();
    for rate in &draft.rates {
        let (observation, facet) = rows.get(&rate.observation).ok_or_else(invalid)?;
        let row: SyntheticRateRowV1 =
            serde_json::from_str(&observation.sanitized_representation).map_err(|_| invalid())?;
        let base = currency(state, rate.base, &row.base)?;
        let quote = currency(state, rate.rate.unit_id, &row.quote)?;
        if base.id == quote.id || row.precision > 18 || row.venue.trim().is_empty() {
            return Err(invalid());
        }
        let quoted = UnitDefinition {
            exponent: row.precision,
            ..quote
        };
        // The row's day, as the parser states it.
        let observed = observation.temporal.clone();
        let TemporalValue::Date {
            civil,
            original_text,
        } = &observed
        else {
            return Err(invalid());
        };
        let expected = FxRateV1 {
            observation: observation.id,
            base: base.id,
            rate: decimal(&row.rate, &quoted)?,
            observed: observed.clone(),
            venue: row.venue.clone(),
            precision: row.precision,
        };
        if *original_text != row.observed
            || civil.to_string() != row.observed
            || expected.rate.coefficient <= 0
            || observation.semantic_kind != ObservationKind::Valuation
            || observation.reported_fields != row.reported_fields()
            || facet.kind != ObservationKind::Valuation
            || facet.temporal != observed
            || facet.amount != SourceValue::Known(expected.rate)
            || *rate != expected
            || !pairs.insert((base.id, quoted.id, *civil))
        {
            return Err(invalid());
        }
    }
    Ok(draft.clone())
}

/// The plan replay derives again for `record`: its receipt and each rate's
/// observation are new in `next`, and the record is the one `rates` gives
/// from the prior prefix.
pub(crate) fn readmit_rates(
    prior: &DomainState,
    next: &DomainState,
    record: &FxRatesV1,
) -> Result<DecisionPlan, EngineError> {
    let wanted = record.rates.iter().map(|r| r.observation).collect();
    let rows = new_rows(prior, next, record.receipt, &wanted)?;
    Ok(DecisionPlan {
        records: vec![AuthoritativeRecordV1::FxRates(rates(prior, &rows, record)?)],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: RATES_ONLY.into(),
        }),
    })
}

impl FxEngine {
    /// The latest rate for exactly `base` in `quote` observed on or before
    /// `on`, ordered by observed day, then by the commit of its receipt. A
    /// rate for the reverse pair is never inverted, and an exchange's quote
    /// is never a rate.
    pub fn rate(
        state: &DomainState,
        base: UnitId,
        quote: UnitId,
        on: Date,
    ) -> Result<Option<FxRateV1>, EngineError> {
        let mut latest: Option<((Date, Option<CommitSeq>), &FxRateV1)> = None;
        for record in state.records.values() {
            let AuthoritativeRecordV1::FxRates(published) = record else {
                continue;
            };
            let commit = state.receipt_commits.get(&published.receipt).copied();
            for rate in &published.rates {
                let TemporalValue::Date { civil, .. } = &rate.observed else {
                    return Err(invalid());
                };
                let key = (*civil, commit);
                if rate.base == base
                    && rate.rate.unit_id == quote
                    && *civil <= on
                    && latest.as_ref().is_none_or(|(old, _)| key > *old)
                {
                    latest = Some((key, rate));
                }
            }
        }
        Ok(latest.map(|(_, rate)| rate.clone()))
    }
}
