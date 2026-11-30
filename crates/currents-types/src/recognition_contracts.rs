//! C08 catalog and activity commands.
use crate::*;
choices!(ControlRoleV1 {
    UnresolvedEquity,
    OpeningEquity,
    IncomeFlow,
    ExpenseFlow,
    Clearing,
    TaxPrepayment,
    QuantityControl,
    InvestmentCarrying,
    DisposalClearing,
    ExchangeControl,
    RealizedGain
});
dto!(InternalAccountV1 {
    role: ControlRoleV1,
    created_at: TemporalValue
});
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum AccountOriginV1 {
    External,
    Internal(InternalAccountV1),
}
impl schema::Schema for AccountOriginV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[{"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"External"}}},{"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Internal"},"value":<InternalAccountV1 as schema::Schema>::schema()}}]})
    }
}
// A complete catalog request. `overlaps` names the declared components that
// a new total component, such as a brokerage total, contains.
dto!(CatalogRequestV1 { schema_version:u32, revision_id:CatalogRevisionId, prior_revision:Option<CatalogRevisionId>, catalog:SetAccountCatalogV1, ownership:OwnershipV1, origin:AccountOriginV1, overlaps:Vec<ComponentId> });
dto!(AccountCatalogRevisionV1 { id:CatalogRevisionId, schema_version:u32, component_id:ComponentId, account_id:AccountId, prior_revision:Option<CatalogRevisionId>, catalog:SetAccountCatalogV1, origin:AccountOriginV1 });
dto!(SourceFacetBindingV1 {
    observation: ObservationId,
    parse_product: ParseProductId,
    facet: FacetId,
    amount: Amount
});
dto!(AdoptedLegV1 { leg:FinancialLegV1, sources:Vec<SourceFacetBindingV1> });
dto!(AdoptedFacetV1 {
    leg_id: LegId,
    source: SourceFacetBindingV1
});
choices!(ActivityStatusV1 { Pending, Posted });
dto!(OpeningBasisV1 { segment_id:SegmentId, component_id:ComponentId, amount:Amount, cutoff:TemporalValue, evidence:SourceFacetBindingV1, included_activity:Vec<SourceFacetBindingV1> });
dto!(RecognitionTermsV1 { recognition_id:RecognitionId, lineage:LineageId, postings:Vec<PostingV1>, bookkeeping_date:TemporalValue, date_policy:DatePolicyReferenceV1, unresolved_account:Option<AccountId>, opening:Option<OpeningBasisV1> });
dto!(ActivityRequestV1 { schema_version:u32, adoption_id:AdoptionId, event:FinancialEventV1, legs:Vec<AdoptedLegV1>, status:ActivityStatusV1, prior_pending:Option<AdoptionId>, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1, financial:Option<RecognitionTermsV1> });
dto!(ActivityAdoptionV1 { id:AdoptionId, schema_version:u32, event_id:EventId, legs:Vec<LegId>, facets:Vec<AdoptedFacetV1>, status:ActivityStatusV1, prior_pending:Option<AdoptionId>, recognition:Option<RecognitionId>, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1, opening:Option<OpeningBasisV1>, unresolved_account:Option<AccountId> });

// Explicit owner disposition. Historic pending evidence remains immutable.
dto!(PendingExpiryV1 {
    id: ExpiryId,
    schema_version: u32,
    pending_adoption: AdoptionId,
    interpretation: InterpretationV1,
    governing_policy: PolicyReferenceV1
});
