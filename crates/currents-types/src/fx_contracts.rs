//! C11 currency exchange records. CUR-023 owns their validation.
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
    id: FxExchangeId,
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
// One recognized exchange: each side's leg and source, its fees, the
// converted destination amount `posted` (the destination movement plus any
// destination fee), its status and the recognition of both sides. `status`
// is boxed so the record enum stays small.
dto!(FxExchangeV1 {
    id: FxExchangeId,
    schema_version: u32,
    event_id: EventId,
    source: AdoptedFacetV1,
    destination: AdoptedFacetV1,
    fees: Vec<FxFeeV1>,
    posted: Amount,
    status: Box<FxStatusV1>,
    recognition: RecognitionId,
    interpretation: InterpretationV1,
    governing_policy: PolicyReferenceV1
});
// One dated rate: the price of one unit of `base` as an amount in the quote
// currency, which is `rate`'s unit. `venue` quoted it on `observed` to
// `precision` decimal places, and `observation` is its evidence.
dto!(FxRateV1 {
    observation: ObservationId,
    base: UnitId,
    rate: Amount,
    observed: TemporalValue,
    venue: String,
    precision: u8
});
// The rates one receipt publishes, in file order.
dto!(FxRatesV1 {
    id: FxRatesId,
    schema_version: u32,
    receipt: ReceiptId,
    rates: Vec<FxRateV1>
});
