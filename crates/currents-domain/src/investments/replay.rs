//! Replay derives each trade commit again from the prior prefix, from the
//! request its records restore.
use crate::catalog::incomplete;
use currents_types::{
    errors::EngineError,
    investments::{TradeRequestV1, TradeV1},
    recognition::{AdoptedFacetV1, AdoptedLegV1, RecognitionTermsV1},
    state::DomainState,
    time::SourceValue,
};

/// The request whose plan holds `trade` and the records `next` holds for it:
/// its event, each known side's leg and its recognition.
pub(crate) fn trade_request(
    next: &DomainState,
    trade: &TradeV1,
) -> Result<TradeRequestV1, EngineError> {
    let Some(event) = next.records().find(trade.event_id) else {
        return Err(incomplete());
    };
    let side = |field: &'static str, facet: &SourceValue<AdoptedFacetV1>| match facet {
        SourceValue::Known(facet) => {
            let Some(leg) = next.records().find(facet.leg_id) else {
                return Err(incomplete());
            };
            Ok(SourceValue::Known(AdoptedLegV1 {
                leg: leg.clone(),
                sources: vec![facet.source.clone()],
            }))
        }
        SourceValue::Missing => Ok(SourceValue::Missing),
        _ => Err(EngineError::refused(field).naming(trade.id)),
    };
    let Some(recognition) = next.records().find(trade.recognition) else {
        return Err(incomplete());
    };
    Ok(TradeRequestV1 {
        schema_version: trade.schema_version,
        id: trade.id,
        position: trade.position,
        side: trade.side,
        event: event.clone(),
        cash: side("cash", &trade.cash)?,
        quantity: side("quantity", &trade.quantity)?,
        fee: trade.fee,
        terms: RecognitionTermsV1 {
            recognition_id: trade.recognition,
            lineage: recognition.lineage,
            postings: recognition.postings.clone(),
            bookkeeping_date: recognition.bookkeeping_date.clone(),
            date_policy: recognition.date_policy.clone(),
        },
        interpretation: trade.interpretation.clone(),
        governing_policy: trade.governing_policy.clone(),
    })
}
