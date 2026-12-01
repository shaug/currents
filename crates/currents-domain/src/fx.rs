//! C11 currency exchanges. One exchange moves one currency out of an
//! external account and another currency into a second one. Each currency
//! balances on its own against an exchange-control account in that currency,
//! so the two amounts never offset each other. A fee posts once, in its
//! side's currency, to an expense account. An exchange's quote converts
//! nothing else. Dated FX rates are evidence apart from any exchange.
use crate::catalog::{incomplete, known_time, unit, version};
use crate::evidence::{decimal, normalized};
use crate::investments::holdings::{Rows, readmitted};
use crate::investments::quantity::{
    account, fresh_id, known_leg, owner_interpretation, slotted_entry,
};
use crate::replay::Transition;
use currents_types::rounding::half_even;
use currents_types::{
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::EngineError,
    evidence::{ObservationKind, SyntheticRateRowV1},
    fx::{
        FxBasisV1, FxExchangeV1, FxFeeV1, FxQuoteV1, FxRateTermsV1, FxRateV1, FxRatesV1,
        FxRequestV1, FxSideV1, FxStatedQuoteV1, FxStatusV1, FxUnresolvedTermsV1, FxUnresolvedV1,
        FxValidatedV1,
    },
    ids::{AccountId, CommitSeq, RecordId, UnitId},
    ledger::{FinancialLegV1, RecognitionV1, UnitDefinition, UnitKind},
    measure::{Money, Rate},
    recognition::{
        AccountOriginV1, AdoptedFacetV1, AdoptedLegV1, ControlRoleV1, RecognitionTermsV1,
    },
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::{Date, SourceValue, TemporalValue},
};
use std::collections::{BTreeMap, BTreeSet};

pub struct FxEngine;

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
    /// The source fee's expense account.
    SourceFee,
    /// The destination fee's expense account.
    DestinationFee,
}

/// Whether an exchange record names `recognition`. Corrections and segment
/// replacements refuse such a recognition, as they refuse trades.
pub(crate) fn exchanges(state: &DomainState, recognition: &RecognitionV1) -> bool {
    state
        .records()
        .of::<FxExchangeV1>()
        .any(|x| x.recognition == recognition.id)
}

/// `exact` rounded half to even to a multiple of `increment`, a positive
/// amount in the same unit.
fn quantize(exact: Money, increment: Money) -> Result<Money, EngineError> {
    let (exact, increment) = (exact.amount(), increment.amount());
    let scale = exact.scale.max(increment.scale);
    let step = increment.checked_rescale(scale)?.coefficient;
    let steps = half_even(exact.checked_rescale(scale)?.coefficient, step)?;
    let coefficient = steps.checked_mul(step).ok_or_else(EngineError::precision)?;
    Money::new(coefficient, scale, exact.unit_id)?.normalized()
}

/// The quoting source and quote time are known, the price is positive and
/// its direction is destination per source.
fn check_quote(quote: &FxQuoteV1, source: UnitId, destination: UnitId) -> Result<(), EngineError> {
    if quote.rate.per != source {
        return Err(EngineError::refused("basis.quote.rate.per"));
    }
    if quote.rate.price.unit_id() != destination || quote.rate.price.signum() <= 0 {
        return Err(EngineError::refused("basis.quote.rate.price"));
    }
    if !known_time(&quote.quoted_at) {
        return Err(EngineError::refused("basis.quote.quoted_at"));
    }
    if quote.source.trim().is_empty() || quote.source.len() > 128 {
        return Err(EngineError::refused("basis.quote.source"));
    }
    Ok(())
}

/// `account_id` is an internal account with `role` in `unit`.
fn check_role(
    state: &DomainState,
    field: &'static str,
    account_id: AccountId,
    role: ControlRoleV1,
    unit: UnitId,
) -> Result<(), EngineError> {
    let (component, catalog) = account(state, account_id)?;
    match catalog.origin {
        AccountOriginV1::Internal(c) if c.role == role && component.unit_id == unit => Ok(()),
        _ => Err(EngineError::refused(field)),
    }
}

/// The fee `fees` charges on `side`, whose leg moves `row`: at most one, a
/// positive amount in the row's unit and smaller than the row, posted to an
/// expense-flow account in that unit. `fees` lists the source fee first.
fn fee(
    state: &DomainState,
    fees: &[FxFeeV1],
    side: FxSideV1,
    row: Money,
) -> Result<Option<Money>, EngineError> {
    if fees.len() > 2 || (fees.len() == 2 && fees[0].side != FxSideV1::Source) {
        return Err(EngineError::refused("fees"));
    }
    let mut found = fees.iter().filter(|f| f.side == side);
    let fee = match (found.next(), found.next()) {
        (None, _) => return Ok(None),
        (Some(fee), None) => fee,
        (Some(_), Some(_)) => return Err(EngineError::refused("fees")),
    };
    let size = if row.signum() < 0 {
        row.checked_neg()?
    } else {
        row
    };
    if fee.amount.unit_id() != row.unit_id()
        || fee.amount.signum() <= 0
        || size.checked_sub(&fee.amount, "fees")?.signum() <= 0
    {
        return Err(EngineError::refused("fees"));
    }
    check_role(
        state,
        "fees",
        fee.account,
        ControlRoleV1::ExpenseFlow,
        row.unit_id(),
    )?;
    Ok(Some(fee.amount))
}

/// The owner's explanation of an unresolved exchange: not blank, and at
/// most 256 bytes.
fn check_explanation(explanation: &str) -> Result<(), EngineError> {
    if explanation.trim().is_empty() || explanation.len() > 256 {
        return Err(EngineError::refused("basis.explanation"));
    }
    Ok(())
}

/// The request whose plan holds `exchange` and the records `next` holds
/// for it: its event, each side's leg and the recognition, whose postings
/// name the two exchange-control accounts and each fee's account.
pub(crate) fn request(
    next: &DomainState,
    exchange: &FxExchangeV1,
) -> Result<FxRequestV1, EngineError> {
    let Some(event) = next.records().find(exchange.event_id) else {
        return Err(incomplete());
    };
    let Some(recognition) = next.records().find(exchange.recognition) else {
        return Err(incomplete());
    };
    let side = |facet: &AdoptedFacetV1| {
        let Some(leg) = next.records().find(facet.leg_id) else {
            return Err(incomplete());
        };
        Ok(AdoptedLegV1 {
            leg: leg.clone(),
            sources: vec![facet.source.clone()],
        })
    };
    // The one account the recognition posts in the leg's unit that is
    // neither the leg's nor a fee's.
    let control = |leg: &FinancialLegV1| {
        let mut found = recognition
            .postings
            .iter()
            .filter(|p| {
                p.account_id != leg.account_id
                    && p.amount.unit_id == leg.movement.unit_id
                    && exchange.fees.iter().all(|f| f.account != p.account_id)
            })
            .map(|p| p.account_id);
        match (found.next(), found.next()) {
            (Some(control), None) => Ok(control),
            _ => Err(EngineError::refused("recognition").naming(exchange.recognition)),
        }
    };
    let source = side(&exchange.source)?;
    let destination = side(&exchange.destination)?;
    let basis = match &*exchange.status {
        FxStatusV1::Validated(validated) => FxBasisV1::Validated(FxRateTermsV1 {
            quote: validated.quote.clone(),
            increment: validated.increment,
        }),
        FxStatusV1::Unresolved(unresolved) => FxBasisV1::Unresolved(FxUnresolvedTermsV1 {
            quote: unresolved.stated.as_ref().map(|s| s.quote.clone()),
            explanation: unresolved.explanation.clone(),
        }),
    };
    Ok(FxRequestV1 {
        schema_version: 1,
        id: exchange.id,
        event: event.clone(),
        source_control: control(&source.leg)?,
        destination_control: control(&destination.leg)?,
        source,
        destination,
        fees: exchange.fees.clone(),
        basis,
        terms: RecognitionTermsV1 {
            recognition_id: exchange.recognition,
            lineage: recognition.lineage,
            postings: recognition.postings.clone(),
            bookkeeping_date: recognition.bookkeeping_date.clone(),
            date_policy: recognition.date_policy.clone(),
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
    /// currency balances on its own. A source fee is part of the source
    /// movement and a destination fee is withheld from the destination
    /// movement; each posts once to its expense account, and the control
    /// accounts take the converted amounts. A validated exchange is accepted
    /// only when the converted destination amount equals the converted source
    /// amount times the quote, rounded half to even to the declared
    /// increment, and the engine never adds a rounding posting. An unresolved
    /// exchange, which only the owner can ask for, posts the same way and
    /// claims no rate.
    pub fn recognize(
        state: &DomainState,
        request: &FxRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        version(request.schema_version)?;
        let policy = state
            .dataset_policies()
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
        if event.interpretation != SourceValue::Known(interpretation.clone()) {
            return Err(EngineError::refused("event.interpretation").naming(event.id));
        }
        if event.legs != [source.leg.id, destination.leg.id] {
            return Err(EngineError::refused("event.legs").naming(event.id));
        }
        let from = known_leg(state, event.id, interpretation, source, UnitKind::Currency)?;
        let to = known_leg(
            state,
            event.id,
            interpretation,
            destination,
            UnitKind::Currency,
        )?;
        // Both legs move currency accounts.
        let paid = Money::from(source.leg.movement);
        let received = Money::from(destination.leg.movement);
        if from == to {
            return Err(EngineError::refused("destination").naming(destination.leg.id));
        }
        if paid.unit_id() == received.unit_id() {
            return Err(EngineError::refused("destination.leg.movement").naming(destination.leg.id));
        }
        if paid.signum() >= 0 {
            return Err(EngineError::refused("source.leg.movement").naming(source.leg.id));
        }
        if received.signum() <= 0 {
            return Err(EngineError::refused("destination.leg.movement").naming(destination.leg.id));
        }
        let control = ControlRoleV1::ExchangeControl;
        check_role(
            state,
            "source_control",
            request.source_control,
            control,
            paid.unit_id(),
        )?;
        check_role(
            state,
            "destination_control",
            request.destination_control,
            control,
            received.unit_id(),
        )?;
        let source_fee = fee(state, &request.fees, FxSideV1::Source, paid)?;
        let destination_fee = fee(state, &request.fees, FxSideV1::Destination, received)?;
        // The converted amounts: the source movement less its fee, and the
        // destination movement plus its fee, each in its own currency.
        let outflow = source_fee.map_or(Ok(paid), |f| paid.checked_add(&f, "fees"))?;
        let posted = destination_fee
            .map_or(Ok(received), |f| received.checked_add(&f, "fees"))?
            .normalized()?;

        let status = match &request.basis {
            FxBasisV1::Validated(terms) => {
                check_quote(&terms.quote, paid.unit_id(), received.unit_id())?;
                // The increment is a positive multiple of the destination
                // unit's smallest step.
                let increment = terms.increment;
                let unit = crate::catalog::unit(state, received.unit_id())?;
                if increment.unit_id() != received.unit_id() || increment.signum() <= 0 {
                    return Err(EngineError::refused("basis.increment"));
                }
                increment.checked_rescale(unit.exponent)?;
                let exact = outflow
                    .checked_neg()?
                    .convert(&terms.quote.rate, "basis.quote.rate")?;
                if quantize(exact, increment)? != posted {
                    return Err(
                        EngineError::refused("destination.leg.movement").naming(destination.leg.id)
                    );
                }
                let remainder = exact
                    .checked_sub(&posted, "destination.leg.movement")?
                    .normalized()?;
                FxStatusV1::Validated(FxValidatedV1 {
                    quote: terms.quote.clone(),
                    increment,
                    exact,
                    remainder,
                })
            }
            FxBasisV1::Unresolved(terms) => {
                check_explanation(&terms.explanation)?;
                let stated = match &terms.quote {
                    Some(quote) => {
                        check_quote(quote, paid.unit_id(), received.unit_id())?;
                        let implied = outflow
                            .checked_neg()?
                            .convert(&quote.rate, "basis.quote.rate")?;
                        let difference = posted
                            .checked_sub(&implied, "destination.leg.movement")?
                            .normalized()?;
                        Some(FxStatedQuoteV1 {
                            quote: quote.clone(),
                            implied,
                            difference,
                        })
                    }
                    None => None,
                };
                FxStatusV1::Unresolved(FxUnresolvedV1 {
                    stated,
                    explanation: terms.explanation.clone(),
                })
            }
        };

        let mut ids = BTreeSet::new();
        let fresh = [
            ("id", RecordId::from(request.id)),
            ("event.id", event.id.into()),
            ("source.leg.id", source.leg.id.into()),
            ("destination.leg.id", destination.leg.id.into()),
        ];
        for (field, id) in fresh {
            if !fresh_id(state, &mut ids, id.uuid()) {
                return Err(EngineError::refused(field).naming(id));
            }
        }
        let (se, sp) = (&source.leg.effective, &source.leg.posting);
        let (de, dp) = (&destination.leg.effective, &destination.leg.posting);
        let mut required = BTreeMap::from([
            (Slot::Source, (paid.amount(), se, sp)),
            (
                Slot::SourceControl,
                (outflow.checked_neg()?.amount(), se, sp),
            ),
            (Slot::Destination, (received.amount(), de, dp)),
            (
                Slot::DestinationControl,
                (posted.checked_neg()?.amount(), de, dp),
            ),
        ]);
        if let Some(f) = source_fee {
            required.insert(Slot::SourceFee, (f.amount(), se, sp));
        }
        if let Some(f) = destination_fee {
            required.insert(Slot::DestinationFee, (f.amount(), de, dp));
        }
        let slot = |account_id: AccountId| match account_id {
            a if a == source.leg.account_id => Ok(Slot::Source),
            a if a == request.source_control => Ok(Slot::SourceControl),
            a if a == destination.leg.account_id => Ok(Slot::Destination),
            a if a == request.destination_control => Ok(Slot::DestinationControl),
            a => match request.fees.iter().find(|f| f.account == a).map(|f| f.side) {
                Some(FxSideV1::Source) => Ok(Slot::SourceFee),
                Some(FxSideV1::Destination) => Ok(Slot::DestinationFee),
                None => Err(EngineError::refused("fees")),
            },
        };
        let recognition = slotted_entry(
            state,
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
            fees: request.fees.clone(),
            posted,
            status: Box::new(status),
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
            accounting: AccountingIntent::Recognitions(vec![recognition]),
        })
    }
}

/// Why a rates plan has no accounting effect.
pub(crate) const RATES_ONLY: &str = "FX rate evidence only; no conversion.";

/// `id` is a declared currency whose native code is `code`.
fn currency(
    state: &DomainState,
    field: &'static str,
    id: UnitId,
    code: &str,
) -> Result<UnitDefinition, EngineError> {
    let unit = unit(state, id)?;
    if unit.kind != UnitKind::Currency || unit.native_code != code {
        return Err(EngineError::refused(field));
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
    if state.records().contains_key(&draft.id.into()) {
        return Err(EngineError::refused("id").naming(draft.id));
    }
    if draft.rates.is_empty() || rows.len() != draft.rates.len() {
        return Err(EngineError::refused("rates").naming(draft.id));
    }
    let mut pairs = BTreeSet::new();
    for rate in &draft.rates {
        let (observation, facet) = rows
            .get(&rate.observation)
            .ok_or_else(|| EngineError::refused("rates.observation").naming(rate.observation))?;
        let row: SyntheticRateRowV1 =
            serde_json::from_str(&observation.sanitized_representation)
                .map_err(|_| EngineError::refused("rates.observation").naming(rate.observation))?;
        let base = currency(state, "rates.rate.per", rate.rate.per, &row.base)?;
        let quote = currency(
            state,
            "rates.rate.price",
            rate.rate.price.unit_id(),
            &row.quote,
        )?;
        if base.id == quote.id {
            return Err(EngineError::refused("rates.rate.per").naming(rate.observation));
        }
        if row.precision > 18 {
            return Err(EngineError::refused("rates.precision").naming(rate.observation));
        }
        if row.venue.trim().is_empty() {
            return Err(EngineError::refused("rates.venue").naming(rate.observation));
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
            return Err(EngineError::refused("rates.observed").naming(rate.observation));
        };
        let price = decimal("rate", &row.rate, &quoted)?.normalized()?;
        let expected = FxRateV1 {
            observation: observation.id,
            rate: Rate {
                per: base.id,
                price: price.into(),
            },
            observed: observed.clone(),
            venue: row.venue.clone(),
            precision: row.precision,
        };
        if *original_text != row.observed || civil.to_string() != row.observed {
            return Err(EngineError::refused("rates.observed").naming(rate.observation));
        }
        if price.coefficient <= 0 {
            return Err(EngineError::refused("rates.rate.price").naming(rate.observation));
        }
        if observation.semantic_kind != ObservationKind::Valuation
            || observation.reported_fields != row.reported_fields()
            || facet.kind != ObservationKind::Valuation
        {
            return Err(EngineError::refused("rates.observation").naming(rate.observation));
        }
        if facet.temporal != observed {
            return Err(EngineError::refused("rates.observed").naming(rate.observation));
        }
        let stated = FxRateV1 {
            rate: Rate {
                per: rate.rate.per,
                price: rate.rate.price.normalized()?,
            },
            ..rate.clone()
        };
        if normalized(&facet.amount)? != SourceValue::Known(price) || stated != expected {
            return Err(EngineError::refused("rates.rate").naming(rate.observation));
        }
        if !pairs.insert((base.id, quoted.id, *civil)) {
            return Err(EngineError::refused("rates.rate.per").naming(rate.observation));
        }
    }
    Ok(draft.clone())
}

/// The plan replay derives again for `record`: its receipt and each rate's
/// observation are new in the next projection, and the record is the one
/// `rates` gives from the prior prefix.
pub(crate) fn readmit_rates(
    transition: &mut Transition,
    record: &FxRatesV1,
) -> Result<DecisionPlan, EngineError> {
    let wanted = record.rates.iter().map(|r| r.observation).collect();
    let published = readmitted(transition, record.receipt, &wanted, |prior, rows| {
        rates(prior, rows, record)
    })?;
    Ok(DecisionPlan {
        records: vec![AuthoritativeRecordV1::FxRates(published)],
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
        for published in state.records().of::<FxRatesV1>() {
            let commit = state.receipt_commits().get(&published.receipt).copied();
            for rate in &published.rates {
                let TemporalValue::Date { civil, .. } = &rate.observed else {
                    return Err(EngineError::refused("rates.observed").naming(rate.observation));
                };
                let key = (*civil, commit);
                if rate.rate.per == base
                    && rate.rate.price.unit_id() == quote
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
