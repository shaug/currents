//! C11 currency exchange records. CUR-023 owns their validation.
use crate::schema::Schema;
use crate::*;
// The price of one unit of `per`, the source currency, as an amount in the
// destination currency, which `source` quoted at `quoted_at`. Its direction
// is destination per source.
dto!(FxQuoteV1 {
    price: Amount,
    per: UnitId,
    quoted_at: TemporalValue,
    source: String
});
// The side of an exchange a fee belongs to.
choices!(FxSideV1 {
    Source,
    Destination
});
// A fee charged on one side of an exchange: a positive `amount` in that
// side's currency, posted once to `account`, an expense-flow account in the
// same currency.
dto!(FxFeeV1 {
    side: FxSideV1,
    amount: Amount,
    account: AccountId
});
// A validated exchange's terms: the quote and the destination's declared cash
// increment.
dto!(FxRateTermsV1 {
    quote: FxQuoteV1,
    increment: Amount
});
// An unresolved exchange's terms: the quote the source stated, if any, and
// the owner's explanation.
dto!(FxUnresolvedTermsV1 {
    quote: Option<FxQuoteV1>,
    explanation: String
});
// How the owner asks the engine to recognize an exchange. The engine never
// picks `Unresolved` on its own.
tagged!(FxBasisV1 {
    Validated(FxRateTermsV1),
    Unresolved(FxUnresolvedTermsV1)
});
// One currency exchange. `source` moves an external account out of one
// currency and `destination` moves another external account into a
// different currency, each one leg bound to one movement fact. `fees` holds
// at most one fee per side. Each side posts against the exchange-control
// account in its currency. `terms` carries the recognition's identities,
// postings and dates, and has no unresolved account or opening.
dto!(FxRequestV1 {
    schema_version: u32,
    id: RecordId,
    event: FinancialEventV1,
    source: AdoptedLegV1,
    destination: AdoptedLegV1,
    fees: Vec<FxFeeV1>,
    basis: FxBasisV1,
    source_control: AccountId,
    destination_control: AccountId,
    terms: RecognitionTermsV1,
    interpretation: InterpretationV1,
    governing_policy: PolicyReferenceV1
});
// A validated exchange: the quote and increment, `exact` (the converted
// source amount times the quote) and the `remainder` (`exact` minus the
// posted destination amount).
dto!(FxValidatedV1 {
    quote: FxQuoteV1,
    increment: Amount,
    exact: Amount,
    remainder: Amount
});
// The quote an unresolved exchange's source stated, kept as a source
// assertion: the destination amount it `implied` (the converted source amount
// times the quote) and the `difference` (the posted destination amount minus
// `implied`).
dto!(FxStatedQuoteV1 {
    quote: FxQuoteV1,
    implied: Amount,
    difference: Amount
});
// An unresolved exchange claims no validated rate. Without a stated quote its
// difference is unknown.
dto!(FxUnresolvedV1 {
    stated: Option<FxStatedQuoteV1>,
    explanation: String
});
tagged!(FxStatusV1 {
    Validated(FxValidatedV1),
    Unresolved(FxUnresolvedV1)
});
/// One recognized exchange: each side's leg and source, its fees, the
/// converted destination amount `posted` (the destination movement plus any
/// destination fee), its status and the recognition of both sides.
///
/// Schema version 2 adds `fees` and `status`. A version-1 record is a
/// validated exchange without fees: it keeps the quote, increment, `exact`
/// and `remainder` at the top level, and its bytes are unchanged. `status`
/// is boxed so the record enum stays small.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FxExchangeV1 {
    pub id: RecordId,
    pub schema_version: u32,
    pub event_id: RecordId,
    pub source: AdoptedFacetV1,
    pub destination: AdoptedFacetV1,
    pub fees: Vec<FxFeeV1>,
    pub posted: Amount,
    pub status: Box<FxStatusV1>,
    pub recognition: RecognitionId,
    pub interpretation: InterpretationV1,
    pub governing_policy: PolicyReferenceV1,
}
dto!(FxExchangeWireV1 {
    id: RecordId,
    schema_version: u32,
    event_id: RecordId,
    source: AdoptedFacetV1,
    destination: AdoptedFacetV1,
    quote: FxQuoteV1,
    increment: Amount,
    exact: Amount,
    posted: Amount,
    remainder: Amount,
    recognition: RecognitionId,
    interpretation: InterpretationV1,
    governing_policy: PolicyReferenceV1
});
dto!(FxExchangeWireV2 {
    id: RecordId,
    schema_version: u32,
    event_id: RecordId,
    source: AdoptedFacetV1,
    destination: AdoptedFacetV1,
    fees: Vec<FxFeeV1>,
    posted: Amount,
    status: FxStatusV1,
    recognition: RecognitionId,
    interpretation: InterpretationV1,
    governing_policy: PolicyReferenceV1
});
impl serde::Serialize for FxExchangeV1 {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.schema_version == 1 {
            let (FxStatusV1::Validated(validated), true) = (&*self.status, self.fees.is_empty())
            else {
                return Err(serde::ser::Error::custom(
                    "a version-1 exchange is validated and has no fees",
                ));
            };
            return FxExchangeWireV1 {
                id: self.id,
                schema_version: self.schema_version,
                event_id: self.event_id,
                source: self.source.clone(),
                destination: self.destination.clone(),
                quote: validated.quote.clone(),
                increment: validated.increment,
                exact: validated.exact,
                posted: self.posted,
                remainder: validated.remainder,
                recognition: self.recognition,
                interpretation: self.interpretation.clone(),
                governing_policy: self.governing_policy.clone(),
            }
            .serialize(serializer);
        }
        FxExchangeWireV2 {
            id: self.id,
            schema_version: self.schema_version,
            event_id: self.event_id,
            source: self.source.clone(),
            destination: self.destination.clone(),
            fees: self.fees.clone(),
            posted: self.posted,
            status: (*self.status).clone(),
            recognition: self.recognition,
            interpretation: self.interpretation.clone(),
            governing_policy: self.governing_policy.clone(),
        }
        .serialize(serializer)
    }
}
impl<'de> serde::Deserialize<'de> for FxExchangeV1 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        // The version decides the shape: only version 1 keeps the quote at
        // the top level.
        let value = serde_json::Value::deserialize(deserializer)?;
        if value.get("schema_version") == Some(&serde_json::json!(1)) {
            let wire = FxExchangeWireV1::deserialize(value).map_err(D::Error::custom)?;
            return Ok(Self {
                id: wire.id,
                schema_version: wire.schema_version,
                event_id: wire.event_id,
                source: wire.source,
                destination: wire.destination,
                fees: vec![],
                posted: wire.posted,
                status: Box::new(FxStatusV1::Validated(FxValidatedV1 {
                    quote: wire.quote,
                    increment: wire.increment,
                    exact: wire.exact,
                    remainder: wire.remainder,
                })),
                recognition: wire.recognition,
                interpretation: wire.interpretation,
                governing_policy: wire.governing_policy,
            });
        }
        let wire = FxExchangeWireV2::deserialize(value).map_err(D::Error::custom)?;
        Ok(Self {
            id: wire.id,
            schema_version: wire.schema_version,
            event_id: wire.event_id,
            source: wire.source,
            destination: wire.destination,
            fees: wire.fees,
            posted: wire.posted,
            status: Box::new(wire.status),
            recognition: wire.recognition,
            interpretation: wire.interpretation,
            governing_policy: wire.governing_policy,
        })
    }
}
impl Schema for FxExchangeV1 {
    fn schema() -> serde_json::Value {
        let mut first = FxExchangeWireV1::schema();
        first["properties"]["schema_version"] = serde_json::json!({"const":1});
        let mut second = FxExchangeWireV2::schema();
        second["properties"]["schema_version"] = serde_json::json!({"const":2});
        serde_json::json!({"oneOf":[first, second]})
    }
}
// One dated rate: the price of one unit of `base` as an amount in the quote
// currency, which is `rate`'s unit. `venue` quoted it on `observed` to
// `precision` decimal places, and `observation` is its evidence.
dto!(FxRateV1 {
    observation: RecordId,
    base: UnitId,
    rate: Amount,
    observed: TemporalValue,
    venue: String,
    precision: u8
});
// The rates one receipt publishes, in file order.
dto!(FxRatesV1 {
    id: RecordId,
    schema_version: u32,
    receipt: RecordId,
    rates: Vec<FxRateV1>
});
