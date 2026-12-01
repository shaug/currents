//! C11 currency exchange records. CUR-023 owns their validation.
use crate::{
    dto,
    ids::{AccountId, EventId, FxExchangeId, FxRatesId, ObservationId, ReceiptId, RecognitionId},
    ledger::{FinancialEventV1, InterpretationV1},
    measure::{Money, Rate},
    policy::PolicyReferenceV1,
    recognition::{AdoptedFacetV1, AdoptedLegV1, RecognitionTermsV1},
    tagged,
    time::TemporalValue,
};
// The rate `source` quoted at `quoted_at`: the price of one unit of the
// source currency in the destination currency. Its direction is destination
// per source.
dto!(FxQuoteV1 {
    rate: Rate,
    quoted_at: TemporalValue,
    source: String
});
// A fee charged on one side of an exchange: a positive `amount` in that
// side's currency, posted once to `account`, an expense-flow account in the
// same currency.
dto!(FxFeeV1 {
    amount: Money,
    account: AccountId
});
// An exchange's fees: the source side's, if any, and the destination side's,
// if any.
dto!(FxFeesV1 {
    source: Option<FxFeeV1>,
    destination: Option<FxFeeV1>
});
// A validated exchange's terms: the quote and the destination's declared cash
// increment.
dto!(FxRateTermsV1 {
    quote: FxQuoteV1,
    increment: Money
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
// each side's fee, if any. Each side posts against the exchange-control
// account in its currency. `terms` carries the recognition's identities,
// postings and dates.
dto!(FxRequestV1 {
    schema_version: u32,
    id: FxExchangeId,
    event: FinancialEventV1,
    source: AdoptedLegV1,
    destination: AdoptedLegV1,
    fees: FxFeesV1,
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
    increment: Money,
    exact: Money,
    remainder: Money
});
// The quote an unresolved exchange's source stated, kept as a source
// assertion: the destination amount it `implied` (the converted source amount
// times the quote) and the `difference` (the posted destination amount minus
// `implied`).
dto!(FxStatedQuoteV1 {
    quote: FxQuoteV1,
    implied: Money,
    difference: Money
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
    fees: FxFeesV1,
    posted: Money,
    status: Box<FxStatusV1>,
    recognition: RecognitionId,
    interpretation: InterpretationV1,
    governing_policy: PolicyReferenceV1
});
// One dated rate. `venue` quoted it on `observed` to `precision` decimal
// places, and `observation` is its evidence.
dto!(FxRateV1 {
    observation: ObservationId,
    rate: Rate,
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
