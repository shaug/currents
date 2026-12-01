//! C11 security and position records, which CUR-021 validates, and the
//! valuation and basis results that reads return.
use crate::{
    choices, dto,
    evidence::CoverageStatus,
    ids::{
        AccountId, AdoptionId, AssociationId, CorporateActionId, DisposalBasisId, EventId,
        Fraction, LegId, LotTransferId, ObservationId, PositionId, ReceiptId, RecognitionId,
        ReinvestmentId, SecurityId, SnapshotId, SplitCorrectionId, TradeId, UnitCatalogId, UnitId,
    },
    ledger::{FinancialEventV1, InterpretationV1, UnitDefinition},
    measure::{Money, Price, Quantity},
    planning::CivilDateV1,
    policy::PolicyReferenceV1,
    recognition::{ActivityRequestV1, AdoptedFacetV1, AdoptedLegV1, RecognitionTermsV1},
    schema::{Schema, bare, fields, variant},
    tagged,
    time::{SourceValue, TemporalValue},
};
use serde_json::{Value, json};
// One identifier a source assigns to a security, scoped by that source.
dto!(SecuritySourceIdV1 {
    source: String,
    identifier: String
});
// An owner's decision that another source's identifier names this security.
dto!(SecurityMappingV1 {
    identifier: SecuritySourceIdV1,
    reason: String
});
// One immutable revision of a security. The first revision's `id` is the
// security's `root`; each later revision names the head it replaces. The
// display symbol is never identity.
dto!(SecurityV1 { id:SecurityId, schema_version:u32, root:SecurityId, prior_revision:Option<SecurityId>, unit_id:UnitId, source_identifiers:Vec<SecuritySourceIdV1>, display_symbol:Option<String>, local_mappings:Vec<SecurityMappingV1> });
// A new security, its own security unit and the unit catalog record that
// declares that unit.
dto!(SecurityDeclarationV1 {
    security: SecurityV1,
    unit: UnitDefinition,
    unit_catalog: UnitCatalogId
});
// Links one security to the external account that holds its quantity and
// the internal account that holds its carrying amount.
dto!(PositionV1 {
    id: PositionId,
    schema_version: u32,
    security: SecurityId,
    quantity_account: AccountId,
    carrying_account: AccountId
});
// Whether a trade adds to a position or takes from it.
choices!(TradeSideV1 { Buy, Sell });
// A buy or sale of one position's security. Each side is `Known`, one leg
// bound to one movement fact, or explicitly `Missing`: `cash` moves an
// external currency account and `quantity` moves the position's quantity
// account. `fee` is in the cash side's unit and is zero when there is none.
// `terms` carries the recognition's identities, postings and dates.
dto!(TradeRequestV1 { schema_version:u32, id:TradeId, position:PositionId, side:TradeSideV1, event:FinancialEventV1, cash:SourceValue<AdoptedLegV1>, quantity:SourceValue<AdoptedLegV1>, fee:Money, terms:RecognitionTermsV1, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
// One recognized trade: its position and side, each side's leg and source
// or its explicit absence, the fee and the recognition of the known sides.
dto!(TradeV1 { id:TradeId, schema_version:u32, position:PositionId, side:TradeSideV1, event_id:EventId, cash:SourceValue<AdoptedFacetV1>, quantity:SourceValue<AdoptedFacetV1>, fee:Money, recognition:RecognitionId, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
// One position a holdings snapshot lists: its observation, and the security
// its identifier names with the quantity in that security's unit, or none
// when the identifier names no declared security.
dto!(SnapshotHoldingV1 { observation:ObservationId, security:Option<SecurityId>, quantity:Option<Quantity>, market_value:Option<Money> });
// A complete snapshot's assertion that a position in its scope holds none
// of its security. Each later assertion for the position is the next
// version and names the snapshot that holds the one before.
dto!(HoldingAbsenceV1 { position:PositionId, security:SecurityId, version:u32, prior:Option<SnapshotId> });
// A price a holdings file reports: its observation, the security its
// identifier names or none, the venue that quotes it, the price of one unit
// of quantity on quantity basis `basis` in the snapshot's currency, the day
// observed and the decimal places the source quotes it to.
dto!(SnapshotPriceV1 { observation:ObservationId, security:Option<SecurityId>, venue:String, price:Price, observed:TemporalValue, precision:u8, basis:u32 });
// A source's holdings for an account scope as of one day, and the prices it
// reports. It records no quantity change.
dto!(HoldingsSnapshotV1 { id:SnapshotId, schema_version:u32, receipt:ReceiptId, as_of:TemporalValue, scope:Vec<AccountId>, completeness:CoverageStatus, currency:UnitId, holdings:Vec<SnapshotHoldingV1>, market_value:Option<Money>, absences:Vec<HoldingAbsenceV1>, prices:Vec<SnapshotPriceV1> });
// A reinvested dividend: the ordinary posted adoption of the dividend row
// against an income account, and the buy of the position's security that
// the dividend pays for. They plan and commit together.
dto!(ReinvestmentRequestV1 {
    schema_version: u32,
    id: ReinvestmentId,
    dividend: ActivityRequestV1,
    purchase: TradeRequestV1
});
// Links a dividend's income adoption to the trade it reinvests in.
dto!(ReinvestmentV1 {
    id: ReinvestmentId,
    schema_version: u32,
    adoption: AdoptionId,
    trade: TradeId
});
// The ratio a split applies to every quantity of its security, and the
// quantity basis it ends and the one it starts. A security's first basis is 1.
dto!(SplitV1 {
    ratio: Fraction,
    prior_basis: u32,
    resulting_basis: u32
});
// The recognition that posts one position's split quantity change.
dto!(SplitAdjustmentV1 {
    position: PositionId,
    recognition: RecognitionId
});
// Cash a source pays for the fraction of a share a split leaves one
// position: its leg and source, that fraction in the security's unit and the
// recognition that posts the cash.
dto!(CashInLieuV1 {
    position: PositionId,
    event_id: EventId,
    cash: AdoptedFacetV1,
    fraction: Quantity,
    recognition: RecognitionId
});
// A recorded split: its terms, each position's quantity change and each
// position's cash in lieu.
dto!(SplitActionV1 {
    split: SplitV1,
    adjustments: Vec<SplitAdjustmentV1>,
    cash_in_lieu: Vec<CashInLieuV1>
});
// What a corporate action states: a complete split, or another kind of action
// the engine cannot apply, kept as evidence and unresolved.
tagged!(CorporateActionTermsV1 { Split(SplitActionV1), Unsupported(String) });
// One corporate action on a security, effective on one day.
dto!(CorporateActionV1 {
    id: CorporateActionId,
    schema_version: u32,
    security: SecurityId,
    effective: TemporalValue,
    terms: CorporateActionTermsV1,
    interpretation: InterpretationV1
});
// The postings of one position's split quantity change.
dto!(SplitAdjustmentRequestV1 {
    position: PositionId,
    terms: RecognitionTermsV1
});
// One position's cash in lieu: its own event and cash leg, the fraction it
// pays for and the postings of the cash.
dto!(CashInLieuRequestV1 {
    position: PositionId,
    event: FinancialEventV1,
    cash: AdoptedLegV1,
    fraction: Quantity,
    terms: RecognitionTermsV1
});
// A split to record: its terms, each position's quantity change and each
// position's cash in lieu.
dto!(SplitRequestV1 {
    split: SplitV1,
    adjustments: Vec<SplitAdjustmentRequestV1>,
    cash_in_lieu: Vec<CashInLieuRequestV1>
});
// What a corporate action request states: a complete split, or another kind
// of action, which names no quantity change or cash in lieu.
tagged!(CorporateActionRequestTermsV1 { Split(SplitRequestV1), Unsupported(String) });
// A corporate action to record.
dto!(CorporateActionRequestV1 {
    schema_version: u32,
    id: CorporateActionId,
    security: SecurityId,
    effective: TemporalValue,
    terms: CorporateActionRequestTermsV1,
    interpretation: InterpretationV1
});
// A correction of a security's latest split: the action it retires, the
// corrected split request for the same security and basis numbers, and why.
dto!(SplitCorrectionRequestV1 {
    schema_version: u32,
    id: SplitCorrectionId,
    action: CorporateActionId,
    corrected: CorporateActionRequestV1,
    reason: String
});
// One split correction: the action it retires and the action that replaces
// it, the retired action's adjustment and cash in lieu recognitions, and the
// disposal bases and lot transfers it reverses, each in plan order.
dto!(SplitCorrectionV1 { id:SplitCorrectionId, schema_version:u32, retired_action:CorporateActionId, replacement_action:CorporateActionId, retired_recognitions:Vec<RecognitionId>, retired_disposal_bases:Vec<DisposalBasisId>, retired_lot_transfers:Vec<LotTransferId>, reason:String });
// One lot an explicit selection takes from: the lot's recognition and the
// quantity taken, in the security's unit.
dto!(SelectedLotV1 {
    lot: RecognitionId,
    quantity: Quantity
});
/// How a sale selects the lots it consumes. `Fifo` takes lots by acquisition
/// date and then by stable ID, with each lot of unknown acquisition date
/// first. `Explicit` takes the quantity it names from each lot it names, in
/// that order, and `attributed_choice` records the owner's decision and
/// reason. An explicit selection is analytical cost attribution, not a
/// tax-lot election.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum LotSelectionV1 {
    Fifo,
    Explicit {
        acquisitions: Vec<SelectedLotV1>,
        attributed_choice: InterpretationV1,
    },
}
impl crate::schema::Schema for LotSelectionV1 {
    fn schema() -> serde_json::Value {
        use serde_json::json;
        let fifo = json!({"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"Fifo"}}});
        let value = json!({"type":"object","additionalProperties":false,"required":["acquisitions","attributed_choice"],"properties":{"acquisitions":<Vec<SelectedLotV1>>::schema(),"attributed_choice":InterpretationV1::schema()}});
        let explicit = json!({"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Explicit"},"value":value}});
        json!({ "oneOf": [fifo, explicit] })
    }
}
// The part of one lot a disposal takes: the lot's recognition, the quantity
// taken, the cost taken in the carrying currency or `Unknown` for a lot of
// unknown cost, and the rounding remainder of a partly consumed lot, an
// exact fraction of the carrying currency's minor unit in lowest terms.
dto!(LotShareV1 {
    lot: RecognitionId,
    quantity: Quantity,
    cost: SourceValue<Money>,
    remainder: Fraction
});
// A disposal whose lots all have a known cost: the cost, the gross gain
// (gross proceeds minus cost), the trade's fees and the net result (gross
// gain minus fees).
dto!(KnownDisposalV1 {
    carrying_cost: Money,
    gross_gain: Money,
    fees: Money,
    net_result: Money
});
// A disposal that takes lots of known and unknown cost: the quantity and
// cost the known lots cover, and the quantity of unknown cost. It has no
// gain.
dto!(PartialDisposalV1 {
    quantity: Quantity,
    carrying_cost: Money,
    unknown_quantity: Quantity
});
// The basis result an adoption records.
tagged!(DisposalResultV1 {
    Known(KnownDisposalV1),
    Partial(PartialDisposalV1)
});
// The adoption of one disposal's previewed basis. `disposal` is a sale's
// quantity leg or a split's cash in lieu cash leg, and `gain_account` a
// realized-gain account in the carrying currency. `terms` carries the
// recognition's identities, postings and dates.
dto!(DisposalBasisRequestV1 {
    schema_version: u32,
    id: DisposalBasisId,
    disposal: LegId,
    selection: LotSelectionV1,
    gain_account: AccountId,
    terms: RecognitionTermsV1
});
// The disposal a basis adopts: a sale, by its trade, or a split's cash in
// lieu, by its event.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum DisposalV1 {
    Sale(TradeId),
    CashInLieu(EventId),
}
impl crate::schema::Schema for DisposalV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Sale"},"value":TradeId::schema()}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"CashInLieu"},"value":EventId::schema()}}
        ]})
    }
}

// One adopted disposal basis: the disposal, the selection, the result, each
// lot share in the order the disposal takes them, the gain account and the
// recognition that moves the cost out of the carrying amount.
dto!(DisposalBasisV1 { id:DisposalBasisId, schema_version:u32, disposal:DisposalV1, selection:LotSelectionV1, result:DisposalResultV1, shares:Vec<LotShareV1>, gain_account:AccountId, recognition:RecognitionId });
// The adoption of the lots one committed security transfer family moves
// between two positions: the family's root, the selection dated by its
// departure, the destination position, and the terms of the recognition
// that moves the known cost from the source's carrying account to the
// destination's. `terms` is absent when no moved lot has a known cost.
dto!(LotTransferRequestV1 {
    schema_version: u32,
    id: LotTransferId,
    family: AssociationId,
    selection: LotSelectionV1,
    destination: PositionId,
    terms: Option<RecognitionTermsV1>
});
// One adopted lot transfer: the family, the source and destination
// positions, the departure and arrival recognitions, the selection, each lot
// share in the order the departure takes them, and the recognition that
// moves their known cost, absent when every moved lot has an unknown cost.
dto!(LotTransferV1 { id:LotTransferId, schema_version:u32, family:AssociationId, source:PositionId, destination:PositionId, departure:RecognitionId, arrival:RecognitionId, selection:LotSelectionV1, shares:Vec<LotShareV1>, recognition:Option<RecognitionId> });

// The results of the C11 valuation and basis reads. Each is what a read
// returns and is never stored as a record.

// A value a source reports as of one day. It is an assertion: valuation
// never computes it and never adds it to a computed value.
dto!(ReportedValueV1 {
    snapshot: SnapshotId,
    as_of: CivilDateV1,
    value: Money
});
// An amount in another currency times a dated rate, rounded half to even to
// the valuation currency's exponent, and the exact product minus that value.
// `rate` is the rate's observation and `observed` its day.
dto!(ConvertedValueV1 {
    value: Money,
    remainder: Money,
    rate: ObservationId,
    observed: CivilDateV1
});
// Quantity times price, rounded half to even to the price currency's
// exponent, and the exact product minus that value. `price` is the price's
// observation. A price in another currency than the valuation's also has
// `converted`, that rounded value in the valuation currency.
dto!(ComputedValueV1 { value:Money, remainder:Money, price:ObservationId, observed:CivilDateV1, converted:Option<ConvertedValueV1> });
impl ComputedValueV1 {
    /// The value in the valuation currency.
    pub fn valued(&self) -> Money {
        self.converted.as_ref().map_or(self.value, |c| c.value)
    }
}
/// Why a position has no computed value.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum UnknownValueV1 {
    /// No price for the security on or before the day.
    NoPrice,
    /// Prices exist by then, but none on the position's quantity basis.
    /// `price` is the latest of them, on basis `price_basis`.
    BasisMismatch {
        price: ObservationId,
        price_basis: u32,
        position_basis: u32,
    },
    /// The chosen price is in another currency, with no rate from it to the
    /// valuation currency on or before the day.
    MissingRate { price: ObservationId },
}
impl Schema for UnknownValueV1 {
    fn schema() -> Value {
        let price = ("price", ObservationId::schema());
        let mismatch = [
            price.clone(),
            ("price_basis", u32::schema()),
            ("position_basis", u32::schema()),
        ];
        json!({"oneOf":[
            bare("NoPrice"),
            variant("BasisMismatch", fields(&mismatch)),
            variant("MissingRate", fields(&[price])),
        ]})
    }
}
// A position's computed value, or why it has none.
tagged!(HoldingValueV1 { Computed(Box<ComputedValueV1>), Unknown(UnknownValueV1) });
// One position on a day: its quantity and quantity basis, its computed or
// unknown value, and the value the latest snapshot that lists it reports.
dto!(PositionValueV1 { position:PositionId, security:SecurityId, quantity:Quantity, basis:u32, value:HoldingValueV1, reported:Option<ReportedValueV1> });
// One cash account's balance in its own currency. A balance in another
// currency than the valuation's also has `converted`, or none when no rate
// converts it.
dto!(CashValueV1 { account:AccountId, balance:Money, converted:Option<ConvertedValueV1> });
// An account scope on a day: each cash balance and position, the known
// subtotal of the cash and computed values in the valuation currency, the
// positions with no computed value, the cash accounts with no rate, and the
// latest source total for exactly this scope as a separate assertion.
dto!(AccountValuationV1 { on:CivilDateV1, currency:UnitId, cash:Vec<CashValueV1>, positions:Vec<PositionValueV1>, known:Money, unknown:Vec<PositionId>, unconverted:Vec<AccountId>, source_total:Option<ReportedValueV1> });
// One security's computed value in the valuation currency and its share of
// the known subtotal: hundredths of a percent, rounded half to even, over
// 10,000.
dto!(ShareV1 {
    security: SecurityId,
    value: Money,
    share: Fraction
});
// Allocation by known value, with the securities that have no computed
// value listed apart.
dto!(AllocationV1 { shares:Vec<ShareV1>, unknown:Vec<SecurityId> });
// One acquisition lot on a day. `recognition` is the buy's or the opening's
// recognition. `quantity` and `cost` are what it acquired; `remaining` is in
// the security's quantity basis on the read's day. A known buy's cost is the
// cash it paid, fee included. A buy whose cash side is missing has an
// unknown cost, and the opening cohort an unknown cost and acquisition date.
// A lot a transfer moved in keeps its recognition and acquisition date, and
// its `quantity` and `cost` are what moved.
dto!(LotV1 { recognition:RecognitionId, acquired:SourceValue<CivilDateV1>, quantity:Quantity, remaining:Quantity, cost:SourceValue<Money>, remaining_cost:SourceValue<Money> });
// The part of a sale that known lots cover: its quantity, their cost and the
// remainder of that cost's rounding.
dto!(KnownPartV1 {
    quantity: Quantity,
    carrying_cost: Money,
    remainder: Fraction
});
/// Why a sale has no known basis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum UnknownBasisV1 {
    /// FIFO takes only lots of unknown cost.
    UnknownCost,
    /// The lots acquired by the sale's date do not cover its quantity, or
    /// an earlier sale's lots did not cover that sale.
    NoLot,
    /// The sale's cash side is missing.
    MissingCash,
    /// A trade of the position by the sale's date has a missing quantity
    /// side.
    MissingQuantity,
    /// A split by the disposal's date leaves a lot's remaining quantity
    /// with no decimal form within 18 places.
    Split,
    /// An unsupported corporate action on the security, such as a merger,
    /// is effective on or before the sale's date.
    UnresolvedAction(CorporateActionId),
    /// A recognition other than the position's trades, opening and live lot
    /// transfers, such as a transfer whose lots are not yet adopted, posts to
    /// the quantity account by the sale's date.
    Transfer,
}
impl Schema for UnknownBasisV1 {
    fn schema() -> Value {
        json!({"oneOf":[
            bare("UnknownCost"),
            bare("NoLot"),
            bare("MissingCash"),
            bare("MissingQuantity"),
            bare("Split"),
            variant("UnresolvedAction", CorporateActionId::schema()),
            bare("Transfer"),
        ]})
    }
}
/// The basis of one sale. `gross_gain` is gross proceeds minus
/// `carrying_cost`, `fees` the trade's fee, and `net_result` the gross gain
/// minus fees. A partly known sale reports no gain.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum BasisResultV1 {
    Known {
        carrying_cost: Money,
        gross_gain: Money,
        fees: Money,
        net_result: Money,
        remainder: Fraction,
    },
    Partial {
        known: KnownPartV1,
        unknown_quantity: Quantity,
    },
    Unknown {
        reason: UnknownBasisV1,
    },
}
impl Schema for BasisResultV1 {
    fn schema() -> Value {
        let known = [
            ("carrying_cost", Money::schema()),
            ("gross_gain", Money::schema()),
            ("fees", Money::schema()),
            ("net_result", Money::schema()),
            ("remainder", Fraction::schema()),
        ];
        let partial = [
            ("known", KnownPartV1::schema()),
            ("unknown_quantity", Quantity::schema()),
        ];
        json!({"oneOf":[
            variant("Known", fields(&known)),
            variant("Partial", fields(&partial)),
            variant("Unknown", fields(&[("reason", UnknownBasisV1::schema())])),
        ]})
    }
}
/// Why a position has no unrealized difference.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum UnrealizedGapV1 {
    /// The position has no computed value.
    NoValue(UnknownValueV1),
    /// The lots do not account for the quantity the position holds.
    UntracedQuantity,
    /// A remaining lot has an unknown cost.
    UnknownCost,
}
impl Schema for UnrealizedGapV1 {
    fn schema() -> Value {
        json!({"oneOf":[
            variant("NoValue", UnknownValueV1::schema()),
            bare("UntracedQuantity"),
            bare("UnknownCost"),
        ]})
    }
}
/// A position's computed value, the remaining known cost of its lots and
/// their difference.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum UnrealizedV1 {
    Known {
        value: Money,
        remaining_cost: Money,
        difference: Money,
    },
    Unavailable {
        reason: UnrealizedGapV1,
    },
}
impl Schema for UnrealizedV1 {
    fn schema() -> Value {
        let known = [
            ("value", Money::schema()),
            ("remaining_cost", Money::schema()),
            ("difference", Money::schema()),
        ];
        json!({"oneOf":[
            variant("Known", fields(&known)),
            variant("Unavailable", fields(&[("reason", UnrealizedGapV1::schema())])),
        ]})
    }
}
