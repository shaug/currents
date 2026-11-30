//! Shared domain-facing command and query shapes. Execution and validation belong to subsystem owners.
use crate::{schema::Schema, *};

// Null means unchanged; a present change records both its explicit source state and adopted basis.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyChangeV1<T> {
    pub value: SourceValue<T>,
    pub basis: ReadBasis,
}
impl<T: Schema> Schema for PolicyChangeV1<T> {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"object","additionalProperties":false,"required":["value","basis"],"properties":{"value":SourceValue::<T>::schema(),"basis":ReadBasis::schema()}})
    }
}
/// What a freshness threshold labels: a source connection's balances, or a
/// manual asset or liability component's observations (ruling G3 on #33).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum FreshnessSourceV1 {
    Connection(ConnectionId),
    Component(ComponentId),
}
impl Schema for FreshnessSourceV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Connection"},"value":ConnectionId::schema()}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Component"},"value":ComponentId::schema()}}
        ]})
    }
}
dto!(FreshnessThresholdV1 {
    source: FreshnessSourceV1,
    seconds: CommitSeq
});
dto!(TimezonePolicyV1 { zone:SourceValue<String>, timezone_data_version:String, calendar_version:u32 });
dto!(SetDatasetPolicyV1 { policy_id:DatasetPolicyId, prior_version:Option<u32>, effective_scope:DateScope, ownership_perimeter:Option<PolicyChangeV1<Vec<OwnershipV1>>>, source_priority:Option<PolicyChangeV1<Vec<ConnectionId>>>, freshness_thresholds:Option<PolicyChangeV1<Vec<FreshnessThresholdV1>>>, timezone:Option<PolicyChangeV1<TimezonePolicyV1>>, reporting_currency:Option<PolicyChangeV1<UnitId>> });
/// The value one policy field has on a day. `NotSet` means no revision in
/// effect that day sets the field; `Set` names the revision version that does.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", content = "value", deny_unknown_fields)]
pub enum PolicySettingV1<T> {
    NotSet,
    Set { version: u32, value: SourceValue<T> },
}
impl<T: Schema> Schema for PolicySettingV1<T> {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[
         {"type":"object","additionalProperties":false,"required":["state"],"properties":{"state":{"const":"NotSet"}}},
         {"type":"object","additionalProperties":false,"required":["state","value"],"properties":{"state":{"const":"Set"},"value":{"type":"object","additionalProperties":false,"required":["version","value"],"properties":{"version":u32::schema(),"value":SourceValue::<T>::schema()}}}}
        ]})
    }
}
dto!(GoverningPolicyV1 { ownership_perimeter:PolicySettingV1<Vec<OwnershipV1>>, source_priority:PolicySettingV1<Vec<ConnectionId>>, freshness_thresholds:PolicySettingV1<Vec<FreshnessThresholdV1>>, timezone:PolicySettingV1<TimezonePolicyV1>, reporting_currency:PolicySettingV1<UnitId> });
dto!(SetAccountCatalogV1 { account_id:AccountId, component_id:ComponentId, account_class:AccountClass, unit_id:UnitId, normal_sign:NormalSign, aliases:Vec<SourceAliasV1>, lifecycle:Lifecycle, display_name:String });
dto!(OwnershipShareV1 {
    numerator: CommitSeq,
    denominator: CommitSeq
});
// An owner's dated observation of one external asset or liability (C11).
// `amount` is in the source's convention, so a liability's is the positive
// amount owed. `prior_observation` names the observation this one replaces.
dto!(RecordManualPositionV1 { schema_version:u32, id:ManualObservationId, prior_observation:Option<ManualObservationId>, component:ComponentId, amount:Amount, as_of:TemporalValue, method:String, evidence:Vec<RecordId>, ownership_share:SourceValue<OwnershipShareV1> });
// What one portion of a loan payment pays.
choices!(LoanPortionClassV1 {
    Principal,
    Interest,
    Fee
});
// One portion of a loan payment: its class, the account it posts to and its
// amount. The principal posts to the loan; interest and each fee post to an
// `ExpenseFlow` account.
dto!(LoanPortionV1 { class:LoanPortionClassV1, account:AccountId, amount:SourceValue<Amount> });
// An owner's adoption of a loan payment whose split is known (C11). `cash`
// binds the paying account's movement row. `principal_leg` moves the loan by
// a principal that is not zero, and binds the lender's movement row when the
// owner retains one (ruling G6). `portions` lists the principal, then the
// interest, then each fee. `terms` has no unresolved account or opening.
dto!(RecordLoanPaymentV1 { schema_version:u32, id:LoanPaymentId, loan:ComponentId, event:FinancialEventV1, cash:AdoptedLegV1, principal_leg:Option<AdoptedLegV1>, portions:Vec<LoanPortionV1>, terms:RecognitionTermsV1, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
dto!(PublishImportV1 { staged_batch_digest:Digest, receipt:ReceiptId, checkpoint:SourceValue<String> });
dto!(AdoptInterpretationV1 { targets:Vec<RecordId>, interpretation:InterpretationV1 });
dto!(SegmentRequestV1 { component:ComponentId, prior_segment:Option<SegmentId>, opening:RecognitionId, included_activity:Vec<RecognitionId>, replacement_closure:Vec<RecognitionId>, approved_accounts:Vec<AccountId>, residual_disposition:SourceValue<String> });
choices!(OverrideActionV1 {
    Preserve,
    Replace,
    Clear
});
tagged!(OrganizationValueV1 { Reference(OrganizationId), Text(String) });
dto!(OrganizationRequestV1 { economic_ids:Vec<RecordId>, field:OrganizationKind, value:SourceValue<OrganizationValueV1>, allocation:Vec<EvidenceAllocationV1>, provenance:InterpretationV1, override_action:OverrideActionV1 });
dto!(ReviewDispositionV1 { targets:Vec<RecordId>, disposition:ReviewDisposition, reason:String });
choices!(ReconciliationKindV1 {
    Balance,
    Activity,
    Relationship,
    Holdings
});
// `cutoffs` states the interval's start, end and date basis.
dto!(ReconciliationRequestV1 { kind:ReconciliationKindV1, scope:AccountScope, cutoffs:DateScope, evidence:Vec<RecordId>, exclusions:Vec<RecordId>, basis:ReadBasis });
dto!(ConfirmReconciliationV1 {
    claim: ClaimId,
    digest: Digest
});
dto!(MaintenanceV1 { basis:ReadBasis, destination_handle:Option<RecordId>, target_version:Option<u32> });
// C09 outputs preserve known movements, anchoring and uncertainty independently.
dto!(AccountScope { accounts:Vec<AccountId>, components:Vec<ComponentId> });
dto!(AccountMovementV1 { account:AccountId, component:ComponentId, amount:Amount, effective:TemporalValue, posting:TemporalValue, evidence:Vec<RecordId> });
dto!(PositionAssertionV1 {
    id: RecordId,
    component: ComponentId,
    amount: Amount,
    kind: BalanceKindV1,
    as_of: TemporalValue,
    source: SourceIdentityV1,
    coverage: CoverageV1
});
// One current manual observation (C11) the position query lists for a
// component: its amount in the source's convention, its as-of date, its
// method and the owner's stated share.
dto!(ManualAssertionV1 { id:ManualObservationId, component:ComponentId, amount:Amount, as_of:TemporalValue, method:String, ownership_share:SourceValue<OwnershipShareV1> });
dto!(AnchoredBalanceV1 { component:ComponentId, opening:RecordId, amount:SourceValue<Amount>, through:TemporalValue, dependencies:Vec<RecordId> });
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
    threshold_seconds: CommitSeq
});
dto!(AggregateComponentV1 { component:ComponentId, amount:SourceValue<Amount>, evidence:Vec<RecordId> });
// One in-perimeter component a known subtotal leaves out, with the one code
// that names why (C09).
dto!(AggregateOmissionV1 { component:ComponentId, amount:SourceValue<Amount>, evidence:Vec<RecordId>, reason:String });
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum AggregateV1 {
    Exact(Amount),
    KnownSubtotal {
        known: Amount,
        omitted: Vec<AggregateOmissionV1>,
        obstructions: Vec<String>,
    },
    Range {
        low: Amount,
        high: Amount,
    },
    Indeterminate {
        components: Vec<AggregateComponentV1>,
        obstructions: Vec<String>,
    },
}
impl Schema for AggregateV1 {
    fn schema() -> serde_json::Value {
        use serde_json::json;
        let v = |kind: &str, value: serde_json::Value| json!({"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":kind},"value":value}});
        json!({"oneOf":[v("Exact",Amount::schema()),v("KnownSubtotal",json!({"type":"object","additionalProperties":false,"required":["known","omitted","obstructions"],"properties":{"known":Amount::schema(),"omitted":Vec::<AggregateOmissionV1>::schema(),"obstructions":Vec::<String>::schema()}})),v("Range",json!({"type":"object","additionalProperties":false,"required":["low","high"],"properties":{"low":Amount::schema(),"high":Amount::schema()}})),v("Indeterminate",json!({"type":"object","additionalProperties":false,"required":["components","obstructions"],"properties":{"components":Vec::<AggregateComponentV1>::schema(),"obstructions":Vec::<String>::schema()}}))]})
    }
}
// One component amount in another currency that the household aggregate
// converts, or would convert, to the reporting currency with a dated rate
// (C09): the amount in its own unit, the rate's observation version, rate
// and observed day, the rate's freshness status and threshold, and the
// exact product before the ownership share. `converted` is absent when the
// rate is stale or unknown or the product is inexact.
dto!(ConversionV1 { component:ComponentId, amount:Amount, observation:ObservationId, rate:Amount, observed:TemporalValue, status:FreshnessStatus, threshold_seconds:CommitSeq, converted:Option<Amount> });
// A transfer between two counted components held at different shares, with
// what it moved into or out of the household: the receiving share times the
// amount less the sending share times the amount (C09, ruling G5 on #33).
dto!(OwnershipEffectV1 { association:AssociationId, sending:ComponentId, receiving:ComponentId, amount:Amount, sending_share:OwnershipShareV1, receiving_share:OwnershipShareV1, household_change:SourceValue<Amount> });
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
dto!(HoldingValuationV1 { component:ComponentId, position:PositionId, quantity:Amount, source:HoldingQuantitySourceV1, price:Option<ObservationId>, value:Option<Amount>, remainder:Option<Amount>, reported:Option<Amount> });
dto!(PositionResponseV1 { basis:ReadBasis, scope:AccountScope, assertions:Vec<PositionAssertionV1>, manual_assertions:Vec<ManualAssertionV1>, movements:Vec<AccountMovementV1>, anchored_balance:Vec<AnchoredBalanceV1>, selected_basis:Vec<RecordId>, pending:Vec<AccountMovementV1>, freshness:Vec<FreshnessV1>, coverage:Vec<CoverageV1>, discrepancies:Vec<ReconciliationClaimV1>, missing_inputs:Vec<String>, aggregate:AggregateV1, conversions:Vec<ConversionV1>, ownership_effects:Vec<OwnershipEffectV1>, valuations:Vec<HoldingValuationV1> });
dto!(HistoryFilterV1 { accounts:Vec<AccountId>, parties:Vec<OrganizationId>, categories:Vec<OrganizationId>, tags:Vec<OrganizationId>, dates:DateScope, page_cursor:Option<String> });
dto!(HistoryItemV1 { leg:LegId, account:AccountId, amount:SourceValue<Amount>, effective:TemporalValue, posting:TemporalValue, organization:Vec<RecordId>, evidence:Vec<RecordId> });
dto!(IncompleteBucketV1 { accounts:Vec<AccountId>, scope:DateScope, missing_inputs:Vec<String> });
dto!(HistoryResponseV1 { basis:ReadBasis, items:Vec<HistoryItemV1>, unknown_date_bucket:Vec<HistoryItemV1>, incomplete_buckets:Vec<IncompleteBucketV1>, next_cursor:Option<String> });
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
dto!(ExplanationEdgeV1 {
    from: RecordId,
    to: RecordId,
    relationship: String
});
dto!(ExplanationV1 { basis:ReadBasis, roots:Vec<RecordId>, nodes:Vec<ExplanationNodeV1>, edges:Vec<ExplanationEdgeV1> });
