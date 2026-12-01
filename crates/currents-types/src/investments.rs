//! C11 security and position records. CUR-021 owns their validation.
use crate::{
    choices, dto,
    evidence::CoverageStatus,
    ids::{
        AccountId, AdoptionId, AssociationId, CorporateActionId, DisposalBasisId, EventId, LegId,
        LotTransferId, ObservationId, PositionId, ReceiptId, RecognitionId, ReinvestmentId,
        SecurityId, SnapshotId, SplitCorrectionId, TradeId, UnitCatalogId, UnitId,
    },
    ledger::{FinancialEventV1, InterpretationV1, UnitDefinition},
    measure::{Money, Price, Quantity},
    policy::PolicyReferenceV1,
    recognition::{ActivityRequestV1, AdoptedFacetV1, AdoptedLegV1, RecognitionTermsV1},
    tagged,
    time::{SourceValue, TemporalValue},
};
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
    numerator: i64,
    denominator: i64,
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
// An exact fraction of a currency's minor unit, `numerator / denominator`,
// in lowest terms with a positive denominator.
dto!(RemainderV1 {
    numerator: i64,
    denominator: i64
});
impl RemainderV1 {
    pub const ZERO: Self = Self {
        numerator: 0,
        denominator: 1,
    };
}
// The part of one lot a disposal takes: the lot's recognition, the quantity
// taken, the cost taken in the carrying currency or `Unknown` for a lot of
// unknown cost, and the rounding remainder of a partly consumed lot.
dto!(LotShareV1 {
    lot: RecognitionId,
    quantity: Quantity,
    cost: SourceValue<Money>,
    remainder: RemainderV1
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
