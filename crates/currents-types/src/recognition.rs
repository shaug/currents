//! C08 account catalog and activity recognition: the catalog and activity
//! requests, the catalog revision, activity adoption and pending expiry
//! records, and the account origins, source facet bindings and recognition
//! terms they share.
use crate::{
    amount::Amount,
    choices, dto,
    ids::{
        AccountId, AdoptionId, CatalogRevisionId, ComponentId, EventId, ExpiryId, FacetId, LegId,
        LineageId, ObservationId, ParseProductId, RecognitionId, SegmentId,
    },
    ledger::{FinancialEventV1, FinancialLegV1, InterpretationV1, PostingV1, RecognitionV1},
    policy::{DatePolicyReferenceV1, OwnershipV1, PolicyReferenceV1},
    records::RevisionV1,
    requests::SetAccountCatalogV1,
    schema, tagged,
    time::TemporalValue,
};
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
// A catalog request. `overlaps` names the declared components that
// a new total component, such as a brokerage total, contains.
dto!(CatalogRequestV1 { revision_id:CatalogRevisionId, prior_revision:Option<CatalogRevisionId>, catalog:SetAccountCatalogV1, ownership:OwnershipV1, origin:AccountOriginV1, overlaps:Vec<ComponentId> });
dto!(AccountCatalogRevisionV1 { id:CatalogRevisionId, revision:RevisionV1<CatalogRevisionId>, component_id:ComponentId, account_id:AccountId, catalog:SetAccountCatalogV1, origin:AccountOriginV1 });
// One account component's current catalog entry (C08): what a revision
// must name and keep. `revision` and `catalog` are the latest catalog
// revision's, and `origin` is its origin. A component a genesis record
// declared with no revision has neither a revision nor an origin, and its
// `catalog` holds the component's own fields.
dto!(CatalogEntryV1 { component:ComponentId, revision:Option<CatalogRevisionId>, catalog:SetAccountCatalogV1, ownership:OwnershipV1, origin:Option<AccountOriginV1> });
// One page of catalog entries in component ID order and the cursor of the
// next page, absent on the last (C09).
dto!(CatalogPageV1 { entries:Vec<CatalogEntryV1>, next_cursor:Option<String> });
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
dto!(OpeningBasisV1 { segment_id:SegmentId, component_id:ComponentId, amount:Amount, cutoff:TemporalValue, evidence:SourceFacetBindingV1, included_activity:Vec<SourceFacetBindingV1> });
// One recognition's identities, postings and dates.
dto!(RecognitionTermsV1 { recognition_id:RecognitionId, lineage:LineageId, postings:Vec<PostingV1>, bookkeeping_date:TemporalValue, date_policy:DatePolicyReferenceV1 });
impl From<&RecognitionV1> for RecognitionTermsV1 {
    /// The terms that post `recognition`.
    fn from(recognition: &RecognitionV1) -> Self {
        Self {
            recognition_id: recognition.id,
            lineage: recognition.lineage,
            postings: recognition.postings.clone(),
            bookkeeping_date: recognition.bookkeeping_date.clone(),
            date_policy: recognition.date_policy.clone(),
        }
    }
}
// Posted movements. They may consume one pending adoption, and they name the
// unresolved-equity account when a posting uses it.
dto!(MovementActivityV1 {
    prior_pending: Option<AdoptionId>,
    unresolved_account: Option<AccountId>
});
// What a posted activity recognizes: movements, or an opening balance backed
// by balance or holding evidence.
tagged!(ActivityKindV1 { Movement(MovementActivityV1), Opening(Box<OpeningBasisV1>) });
impl ActivityKindV1 {
    pub fn prior_pending(&self) -> Option<AdoptionId> {
        match self {
            Self::Movement(m) => m.prior_pending,
            Self::Opening(_) => None,
        }
    }
    pub fn unresolved_account(&self) -> Option<AccountId> {
        match self {
            Self::Movement(m) => m.unresolved_account,
            Self::Opening(_) => None,
        }
    }
    pub fn opening(&self) -> Option<&OpeningBasisV1> {
        match self {
            Self::Movement(_) => None,
            Self::Opening(o) => Some(o.as_ref()),
        }
    }
}
/// A pending activity has no recognition. A posted one carries `T`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum ActivityStatusV1<T> {
    Pending,
    Posted(T),
}
impl<T> ActivityStatusV1<T> {
    pub fn posted(&self) -> Option<&T> {
        match self {
            Self::Pending => None,
            Self::Posted(posted) => Some(posted),
        }
    }
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending)
    }
}
impl<T: schema::Schema> schema::Schema for ActivityStatusV1<T> {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[{"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"Pending"}}},{"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Posted"},"value":T::schema()}}]})
    }
}
// A posted activity request: the recognition's terms and what it recognizes.
dto!(PostedActivityV1 {
    terms: RecognitionTermsV1,
    kind: ActivityKindV1
});
dto!(ActivityRequestV1 { adoption_id:AdoptionId, event:FinancialEventV1, legs:Vec<AdoptedLegV1>, status:ActivityStatusV1<PostedActivityV1>, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
impl ActivityRequestV1 {
    pub fn posted(&self) -> Option<&PostedActivityV1> {
        self.status.posted()
    }
    pub fn terms(&self) -> Option<&RecognitionTermsV1> {
        self.posted().map(|p| &p.terms)
    }
    pub fn prior_pending(&self) -> Option<AdoptionId> {
        self.posted().and_then(|p| p.kind.prior_pending())
    }
    pub fn opening(&self) -> Option<&OpeningBasisV1> {
        self.posted().and_then(|p| p.kind.opening())
    }
}
// A posted adoption: the recognition it adopts and what that recognizes.
dto!(PostedAdoptionV1 {
    recognition: RecognitionId,
    kind: ActivityKindV1
});
dto!(ActivityAdoptionV1 { id:AdoptionId, event_id:EventId, legs:Vec<LegId>, facets:Vec<AdoptedFacetV1>, status:ActivityStatusV1<PostedAdoptionV1>, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
impl ActivityAdoptionV1 {
    pub fn posted(&self) -> Option<&PostedAdoptionV1> {
        self.status.posted()
    }
    pub fn recognition(&self) -> Option<RecognitionId> {
        self.posted().map(|p| p.recognition)
    }
    pub fn prior_pending(&self) -> Option<AdoptionId> {
        self.posted().and_then(|p| p.kind.prior_pending())
    }
    pub fn opening(&self) -> Option<&OpeningBasisV1> {
        self.posted().and_then(|p| p.kind.opening())
    }
}

// Explicit owner disposition. Historic pending evidence remains immutable.
dto!(PendingExpiryV1 {
    id: ExpiryId,
    pending_adoption: AdoptionId,
    interpretation: InterpretationV1,
    governing_policy: PolicyReferenceV1
});
