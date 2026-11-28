//! C11 currency exchanges. One exchange moves one currency out of an
//! external account and another currency into a second one. Each currency
//! balances on its own against an exchange-control account in that currency,
//! so the two amounts never offset each other. An exchange's quote converts
//! nothing else.
use crate::catalog::{incomplete, known_time, version};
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
