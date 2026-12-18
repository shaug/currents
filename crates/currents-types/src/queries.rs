//! Position, history, explanation, review, report and unadopted-row query
//! outputs, and the history and review filters and the report request.
use crate::schema::Schema;
use crate::{
    amount::Amount,
    choices, codes, dto,
    errors::Health,
    evidence::{BalanceKindV1, CoverageV1, MovementFacetV1, ReportedFieldV1, SourceIdentityV1},
    ids::{
        AccountId, AssociationId, ClaimId, CommitSeq, ComponentId, DatasetId, Fraction, LegId,
        ManualObservationId, ObservationId, OrganizationId, ParseProductId, PositionId, ReceiptId,
        RecognitionId, RecordId, Seconds, UnitId,
    },
    ledger::{AccountClass, Lifecycle, UnitKind},
    measure::{Money, Quantity, Rate},
    organization::{LegValuesV1, OrganizationFieldV1},
    planning::CivilDateV1,
    reconciliation::ClaimReasonV1,
    records::{ReviewDisposition, ReviewRecordV1},
    tagged,
    time::{DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};

// C09 outputs preserve known movements, anchoring and uncertainty independently.
dto!(AccountScope { accounts:Vec<AccountId>, components:Vec<ComponentId> });
dto!(AccountMovementV1 { account:AccountId, component:ComponentId, amount:Amount, effective:TemporalValue, posting:TemporalValue, evidence:Vec<RecordId> });
// The live legs a component's position reads from its account (C09): how
// many there are and their sum in journal sign. The sum is a change from
// the anchor's opening or from an unknown one, and never a balance. The
// history query lists the legs.
dto!(MovementSummaryV1 { account:AccountId, component:ComponentId, count:u32, net_movement:SourceValue<Amount> });
dto!(PositionAssertionV1 {
    id: ObservationId,
    component: ComponentId,
    amount: Amount,
    kind: BalanceKindV1,
    as_of: TemporalValue,
    source: SourceIdentityV1
});
// One current manual observation (C11) the position query lists for a
// component: its amount in the source's convention, its as-of date, its
// method and the owner's stated share.
dto!(ManualAssertionV1 { id:ManualObservationId, component:ComponentId, amount:Amount, as_of:TemporalValue, method:String, ownership_share:SourceValue<Fraction> });
dto!(AnchoredBalanceV1 { component:ComponentId, opening:RecognitionId, amount:SourceValue<Amount>, through:TemporalValue, dependencies:Vec<RecordId> });
choices!(FreshnessStatus {
    Fresh,
    Stale,
    Unknown,
    NotAssessed
});
dto!(FreshnessV1 {
    source: RecordId,
    status: FreshnessStatus,
    as_of: TemporalValue,
    threshold_seconds: Seconds
});
dto!(AggregateComponentV1 { component:ComponentId, amount:SourceValue<Amount>, evidence:Vec<RecordId> });
// Why the household aggregate omits a component (C09), and what keeps it
// from one known total: each omission reason, and `transfer_membership`
// when a transfer leaves the total without one amount or range.
macro_rules! omissions { ($($variant:ident = $code:literal),* $(,)?) => {
    codes!(OmissionReasonV1 { $($variant = $code),* });
    codes!(AggregateObstructionV1 { $($variant = $code,)* TransferMembership = "transfer_membership" });
    impl From<OmissionReasonV1> for AggregateObstructionV1 {
        fn from(reason: OmissionReasonV1) -> Self {
            match reason { $(OmissionReasonV1::$variant => Self::$variant),* }
        }
    }
}; }
omissions!(
    UnknownOwnership = "unknown_ownership",
    UnknownReportingCurrency = "unknown_reporting_currency",
    UnsupportedClass = "unsupported_class",
    Conflict = "conflict",
    ManualConflict = "manual_conflict",
    UnknownOpening = "unknown_opening",
    MissingDateMapping = "missing_date_mapping",
    UnresolvedLoanPayment = "unresolved_loan_payment",
    UnknownQuantity = "unknown_quantity",
    MissingValue = "missing_value",
    PriceBasisMismatch = "price_basis_mismatch",
    MissingRate = "missing_rate",
    StaleRate = "stale_rate",
    InexactConversion = "inexact_conversion",
    InexactShare = "inexact_share",
    OverlapUnresolved = "overlap_unresolved",
);
// One in-perimeter component a known subtotal leaves out, with the one code
// that names why (C09).
dto!(AggregateOmissionV1 { component:ComponentId, amount:SourceValue<Amount>, evidence:Vec<RecordId>, reason:OmissionReasonV1 });
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum AggregateV1 {
    Exact(Money),
    KnownSubtotal {
        known: Money,
        omitted: Vec<AggregateOmissionV1>,
        obstructions: Vec<AggregateObstructionV1>,
    },
    Range {
        low: Money,
        high: Money,
    },
    Indeterminate {
        components: Vec<AggregateComponentV1>,
        obstructions: Vec<AggregateObstructionV1>,
    },
}
impl Schema for AggregateV1 {
    fn schema() -> serde_json::Value {
        use serde_json::json;
        let v = |kind: &str, value: serde_json::Value| json!({"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":kind},"value":value}});
        json!({"oneOf":[v("Exact",Money::schema()),v("KnownSubtotal",json!({"type":"object","additionalProperties":false,"required":["known","omitted","obstructions"],"properties":{"known":Money::schema(),"omitted":Vec::<AggregateOmissionV1>::schema(),"obstructions":Vec::<AggregateObstructionV1>::schema()}})),v("Range",json!({"type":"object","additionalProperties":false,"required":["low","high"],"properties":{"low":Money::schema(),"high":Money::schema()}})),v("Indeterminate",json!({"type":"object","additionalProperties":false,"required":["components","obstructions"],"properties":{"components":Vec::<AggregateComponentV1>::schema(),"obstructions":Vec::<AggregateObstructionV1>::schema()}}))]})
    }
}
// One component amount in another currency that the household aggregate
// converts, or would convert, to the reporting currency with a dated rate
// (C09): the amount in its own unit, the rate's observation version, rate
// and observed day, the rate's freshness status and threshold, and the
// exact product before the ownership share. `converted` is absent when the
// rate is stale or unknown or the product is inexact.
dto!(ConversionV1 { component:ComponentId, amount:Money, observation:ObservationId, rate:Rate, observed:TemporalValue, status:FreshnessStatus, threshold_seconds:Seconds, converted:Option<Money> });
// A transfer between two counted components held at different shares, with
// what it moved into or out of the household: the receiving share times the
// amount less the sending share times the amount (C09, ruling G5 on #33).
dto!(OwnershipEffectV1 { association:AssociationId, sending:ComponentId, receiving:ComponentId, amount:Amount, sending_share:Fraction, receiving_share:Fraction, household_change:SourceValue<Amount> });
// Where a valued holding's quantity comes from: the component's selected
// balance, or the quantity its position's recognitions post after the
// quantity account's live opening.
choices!(HoldingQuantitySourceV1 {
    Selected,
    Recognized
});
// One holding the household aggregate values (C09): the component, the
// position whose quantity account it is, its quantity and where it comes
// from, and the price that values it, or the latest price on another
// quantity basis. `value` is the quantity times a compatible price, rounded
// half to even to the price currency's exponent, and `remainder` the exact
// product less that value; both are absent without a compatible price.
// `reported` is the market value the latest snapshot listing the position
// reports. It is shown and never counted.
dto!(HoldingValuationV1 { component:ComponentId, position:PositionId, quantity:Quantity, source:HoldingQuantitySourceV1, price:Option<ObservationId>, value:Option<Money>, remainder:Option<Money>, reported:Option<Money> });
// An input a position or history query lacks (C09).
codes!(MissingInputV1 {
    AmbiguousAlias = "ambiguous_alias",
    IncompatibleBalanceKind = "incompatible_balance_kind",
    UnknownBalanceKind = "unknown_balance_kind",
    IncompatibleUnit = "incompatible_unit",
    UnknownAsOf = "unknown_as_of",
    UnknownAmount = "unknown_amount",
    Conflict = "conflict",
    ManualConflict = "manual_conflict",
    UnknownOpening = "unknown_opening",
    MissingDateMapping = "missing_date_mapping",
    UnresolvedLoanPayment = "unresolved_loan_payment",
    IncompleteCoverage = "incomplete_coverage",
});
// How many of a component's balances, current manual observations on or
// before the requested date, and ownership effects it sends the position
// response does not list (C09).
dto!(UnlistedEvidenceV1 {
    component: ComponentId,
    assertions: u32,
    manual_assertions: u32,
    ownership_effects: u32
});
// The coverage entries of one receipt that contain a selected balance's
// as-of (C09).
dto!(BalanceCoverageV1 { observation:ObservationId, receipt:ReceiptId, entries:Vec<CoverageV1> });
// A Balance claim on a selected balance that reports a difference (C09):
// the claim's ID, differences and reasons. `ReconciliationEngine::evaluate`
// gives the whole claim.
dto!(PositionDiscrepancyV1 { component:ComponentId, observation:ObservationId, claim:ClaimId, differences:Vec<Amount>, reasons:Vec<ClaimReasonV1> });
dto!(PositionResponseV1 { basis:ReadBasis, scope:AccountScope, assertions:Vec<PositionAssertionV1>, manual_assertions:Vec<ManualAssertionV1>, unlisted:Vec<UnlistedEvidenceV1>, movements:Vec<MovementSummaryV1>, anchored_balance:Vec<AnchoredBalanceV1>, selected_basis:Vec<RecordId>, pending:Vec<AccountMovementV1>, freshness:Vec<FreshnessV1>, coverage:Vec<BalanceCoverageV1>, discrepancies:Vec<PositionDiscrepancyV1>, missing_inputs:Vec<MissingInputV1>, aggregate:AggregateV1, conversions:Vec<ConversionV1>, ownership_effects:Vec<OwnershipEffectV1>, valuations:Vec<HoldingValuationV1> });
// What a history query lists (C09): the register's legs, or the balances,
// manual observations or ownership effects the position response counts.
choices!(HistoryListingV1 {
    Legs,
    Balances,
    ManualObservations,
    OwnershipEffects
});
dto!(HistoryFilterV1 { listing:HistoryListingV1, accounts:Vec<AccountId>, components:Vec<ComponentId>, parties:Vec<OrganizationId>, categories:Vec<OrganizationId>, tags:Vec<OrganizationId>, dates:DateScope, page_cursor:Option<String> });
// The inbox items a review query selects: those whose target is in
// `targets` with a disposition in `dispositions`. An empty list leaves its
// field open. `new_counterparty`, `min_amount` and `suspected_duplicate`,
// when set, keep only items with a live leg that passes each test.
// `page_cursor` is the `next_cursor` of the page before (C09).
dto!(ReviewFilterV1 { targets:Vec<RecordId>, dispositions:Vec<ReviewDisposition>, new_counterparty:bool, min_amount:Option<Amount>, suspected_duplicate:bool, page_cursor:Option<String> });
// A live leg that no review record names, with the leg's own account,
// amount and dates, and its resolved values (C09).
dto!(UnreviewedActivityV1 {
    leg: LegId,
    account: AccountId,
    amount: Amount,
    effective: TemporalValue,
    posting: TemporalValue,
    values: LegValuesV1
});
// One review inbox item: a governing review record, or a live leg no review
// record names (C09).
tagged!(ReviewItemV1 { Recorded(ReviewRecordV1), Unreviewed(Box<UnreviewedActivityV1>) });
// One page of the inbox items a review query selects, and the cursor of the
// next page, absent on the last (C09).
dto!(ReviewResponseV1 { items:Vec<ReviewItemV1>, next_cursor:Option<String> });
// One imported row that no record cites (C09): a facet of a parse product
// of the current version of an observation, with the IDs and amount an
// adoption's `SourceFacetBindingV1` names. `facet` is the facet as stored,
// so its `lineage_key` is the facet ID and its amount may be unknown.
dto!(UnadoptedRowV1 { observation:ObservationId, parse_product:ParseProductId, source:SourceIdentityV1, reported_fields:Vec<ReportedFieldV1>, facet:MovementFacetV1 });
// One page of the unadopted rows, and the cursor of the next page, absent
// on the last (C09).
dto!(UnadoptedPageV1 { rows:Vec<UnadoptedRowV1>, next_cursor:Option<String> });
dto!(HistoryItemV1 { leg:LegId, account:AccountId, amount:SourceValue<Amount>, effective:TemporalValue, posting:TemporalValue, organization:Vec<RecordId>, evidence:Vec<RecordId>, values:LegValuesV1 });
dto!(IncompleteBucketV1 { accounts:Vec<AccountId>, scope:DateScope, missing_inputs:Vec<MissingInputV1> });
// One page of a history query: the lists its listing names are filled and
// every other list is empty (C09).
dto!(HistoryResponseV1 { basis:ReadBasis, items:Vec<HistoryItemV1>, unknown_date_bucket:Vec<HistoryItemV1>, incomplete_buckets:Vec<IncompleteBucketV1>, balances:Vec<PositionAssertionV1>, manual_observations:Vec<ManualAssertionV1>, ownership_effects:Vec<OwnershipEffectV1>, next_cursor:Option<String> });
// What a monthly trend groups by.
choices!(ReportGroupingV1 {
    Party,
    Category,
    Account
});
/// What a report sums: spending and income by party or by category, cash
/// flow by account, or one of those month by month (C09, CUR-020 reports).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum ReportKindV1 {
    SpendingByParty,
    SpendingByCategory,
    CashFlowByAccount,
    MonthlyTrend(ReportGroupingV1),
}
impl Schema for ReportKindV1 {
    fn schema() -> serde_json::Value {
        let bare = |kind: &str| serde_json::json!({"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":kind}}});
        serde_json::json!({"oneOf":[
            bare("SpendingByParty"),
            bare("SpendingByCategory"),
            bare("CashFlowByAccount"),
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"MonthlyTrend"},"value":ReportGroupingV1::schema()}},
        ]})
    }
}
// Where a report counts a refund leg that the owner linked to its purchase:
// at its own date in its own group, or restated to the purchase's.
choices!(RefundDatingV1 {
    ActualDate,
    Restated
});
// A report of `kind` over `accounts`, every account when empty, for the
// legs whose civil date on `dates.basis` falls inside `dates`, which needs
// both bounds, with linked refunds dated as `refunds` says. `page_cursor`
// is the `next_cursor` of the page before.
dto!(ReportRequestV1 { kind:ReportKindV1, accounts:Vec<AccountId>, dates:DateScope, refunds:RefundDatingV1, page_cursor:Option<String> });
// How a report counts amounts. `WholeLegPerUnit` sums each leg's whole
// amount in its own unit, with no currency conversion and no ownership
// share.
choices!(ReportAmountBasisV1 { WholeLegPerUnit });
// What a report read: its accounts in ID order, the date basis of its range,
// how it counts amounts and how it dates linked refunds.
dto!(ReportDisclosureV1 { accounts:Vec<AccountId>, date_basis:DateBasis, amounts:ReportAmountBasisV1, refunds:RefundDatingV1 });
/// The group of a report row: a resolved party or category, an account, a
/// value that names no definition, or no value.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum ReportGroupV1 {
    Party(OrganizationId),
    Category(OrganizationId),
    Account(AccountId),
    Unresolved,
    Unknown,
}
impl Schema for ReportGroupV1 {
    fn schema() -> serde_json::Value {
        let held = |kind: &str, value: serde_json::Value| serde_json::json!({"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":kind},"value":value}});
        let bare = |kind: &str| serde_json::json!({"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":kind}}});
        serde_json::json!({"oneOf":[
            held("Party", OrganizationId::schema()),
            held("Category", OrganizationId::schema()),
            held("Account", AccountId::schema()),
            bare("Unresolved"),
            bare("Unknown"),
        ]})
    }
}
// One group's legs in one unit, and in a trend one month, named by its
// first day: the sum of their negative amounts, of their positive amounts,
// of both, and how many legs add to the row.
dto!(ReportRowV1 {
    group: ReportGroupV1,
    month: Option<CivilDateV1>,
    outflow: Amount,
    inflow: Amount,
    net: Amount,
    legs: u32
});
// One month of a trend's range, named by its first day, and whether every
// read account's sources cover all of it.
dto!(ReportMonthV1 {
    month: CivilDateV1,
    complete: bool
});
// One group's net in one unit over a trend's complete months: how many
// there are, and the median and mean of the group's monthly net, where a
// complete month with no row counts as zero. Both are absent when no month
// is complete.
dto!(TrendSummaryV1 { group:ReportGroupV1, unit:UnitId, complete_months:u32, median_net:Option<Amount>, mean_net:Option<Amount> });
dto!(ReportResponseV1 { basis:ReadBasis, disclosure:ReportDisclosureV1, months:Vec<ReportMonthV1>, rows:Vec<ReportRowV1>, unknown_date:Vec<ReportRowV1>, summaries:Vec<TrendSummaryV1>, incomplete_buckets:Vec<IncompleteBucketV1>, next_cursor:Option<String> });
choices!(ExplanationNodeKindV1 {
    Evidence,
    Decision,
    Policy
});
dto!(ExplanationNodeV1 {
    id: RecordId,
    kind: ExplanationNodeKindV1,
    summary: String
});
// How one explanation node leads to another (C09).
codes!(ExplanationRelationshipV1 {
    Selected = "selected",
    ConflictsWith = "conflicts_with",
    Anchors = "anchors",
    Governs = "governs",
    Labels = "labels",
    Converts = "converts",
});
dto!(ExplanationEdgeV1 {
    from: RecordId,
    to: RecordId,
    relationship: ExplanationRelationshipV1
});
dto!(ExplanationV1 { basis:ReadBasis, roots:Vec<RecordId>, nodes:Vec<ExplanationNodeV1>, edges:Vec<ExplanationEdgeV1> });
// A `Directory` request (C03): the first page, or the page after the one
// whose `next_cursor` is `page_cursor`.
dto!(DirectoryRequestV1 { page_cursor:Option<String> });
dto!(DirectoryUnitV1 {
    unit_id: UnitId,
    native_code: String,
    exponent: u8,
    kind: UnitKind
});
// An account component at its current catalog revision.
dto!(DirectoryComponentV1 {
    component_id: ComponentId,
    account_id: AccountId,
    display_name: String,
    account_class: AccountClass,
    unit_id: UnitId,
    lifecycle: Lifecycle
});
// A party, category or tag at its current revision. `id` and `parent` name
// first versions, as leg values and filters do.
dto!(DirectoryOrganizationV1 { id:OrganizationId, field:OrganizationFieldV1, text:String, parent:Option<OrganizationId> });
tagged!(DirectoryEntryV1 { Unit(DirectoryUnitV1), Component(DirectoryComponentV1), Organization(DirectoryOrganizationV1) });
// One page of the directory (C03): what a client needs to build a
// `ReadBasis` and to show names. `through_commit` is the commit the page
// read and `processed_head` the service's head. Units come first, then
// components, then organization definitions, each in ID order (C09).
dto!(DirectoryV1 { dataset_id:DatasetId, processed_head:CommitSeq, through_commit:CommitSeq, query_semantics_version:u32, selection_policy_version:u32, unit_catalog_version:u32, health:Vec<Health>, entries:Vec<DirectoryEntryV1>, next_cursor:Option<String> });
