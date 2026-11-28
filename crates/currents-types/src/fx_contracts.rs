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
// One currency exchange. `source` moves an external account out of one
// currency and `destination` moves another external account into a
// different currency, each one leg bound to one movement fact. `increment`
// is the destination's declared cash increment. Each side posts against the
// exchange-control account in its currency. `terms` carries the
// recognition's identities, postings and dates, and has no unresolved
// account or opening.
dto!(FxRequestV1 {
    schema_version: u32,
    id: RecordId,
    event: FinancialEventV1,
    source: AdoptedLegV1,
    destination: AdoptedLegV1,
    quote: FxQuoteV1,
    increment: Amount,
    source_control: AccountId,
    destination_control: AccountId,
    terms: RecognitionTermsV1,
    interpretation: InterpretationV1,
    governing_policy: PolicyReferenceV1
});
// One recognized exchange: each side's leg and source, the quote and
// increment, `exact` (the source amount times the quote), the destination
// amount `posted`, the `remainder` (`exact` minus `posted`) and the
// recognition of both sides.
dto!(FxExchangeV1 {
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
