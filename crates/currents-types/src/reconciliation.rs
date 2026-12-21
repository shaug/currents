//! Reconciliation claims, their requests and the owner's dispositions.
use crate::schema::{Schema, bare, variant};
use crate::{
    amount::Amount,
    choices, dto,
    evidence::EvidenceAllocationV1,
    ids::{
        AccountId, ClaimDispositionId, ClaimId, DecisionId, Digest, FacetId, LegId, ObservationId,
        RecordId, UnitId,
    },
    measure::Quantity,
    queries::AccountScope,
    time::{DateScope, ReadBasis},
};
// A claim's lifecycle (technical design section 6).
choices!(ReconciliationStatus {
    Proposed,
    PartiallySupported,
    ConfirmedForScope,
    Disputed,
    Superseded
});
/// One source line: a facet of one observation version.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct EvidenceLineV1 {
    pub observation: ObservationId,
    pub facet: FacetId,
}
impl Schema for EvidenceLineV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"object","additionalProperties":false,"required":["observation","facet"],"properties":{"observation":ObservationId::schema(),"facet":FacetId::schema()}})
    }
}
/// One security's quantities that a holdings comparison found unequal: the
/// source's and the journal's, both in the security's own unit, so the unit
/// names the security. A side that does not hold the security states zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuantityMismatchV1 {
    pub source: Quantity,
    pub journal: Quantity,
}
impl Schema for QuantityMismatchV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"object","additionalProperties":false,"required":["source","journal"],"properties":{"source":Quantity::schema(),"journal":Quantity::schema()}})
    }
}
/// Why a claim is only partially supported (technical design section 6).
/// A line reason names the exact source line it concerns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ClaimReasonV1 {
    UnknownOpening,
    IncompleteInterval,
    IncompatibleBalanceKinds,
    MissingDateMapping,
    UnexplainedResidual,
    UnknownClosing,
    /// The source balance is the evidence the account's opening adopted, so
    /// it cannot corroborate that opening.
    CircularAnchor,
    /// The source balance reports no balance kind.
    UnknownBalanceKind,
    /// The source balance is not in the account's unit.
    IncompatibleUnits,
    /// The source balance's or holding's as-of date is not the claim's
    /// boundary.
    IncompatibleBoundary,
    /// A source line that no recognized leg allocates.
    MissingAllocation(EvidenceLineV1),
    /// A recognized leg in scope allocates a line the source does not report.
    UnexpectedAllocation(EvidenceLineV1),
    /// A line that the source reports, or legs allocate, more than once.
    RepeatedIdentity(EvidenceLineV1),
    /// A line whose account, date or amount differs from its allocation.
    DifferentTerms(EvidenceLineV1),
    /// A recognized leg its source allocations do not fully support: in an
    /// Activity claim, a leg in scope that allocates no source line, such as
    /// a leg an association admitted; in a Relationship claim, a leg whose
    /// allocations differ from its amount.
    UnsupportedLeg(LegId),
    /// A trade of the holdings claim's position by its boundary has no known
    /// quantity, or an unsupported corporate action on its security is in
    /// effect by then, so the journal quantity there is unknown.
    JournalQuantityUnavailable,
    /// The source and journal quantities of one security differ at the
    /// holdings claim's boundary.
    QuantityMismatch(QuantityMismatchV1),
}
impl Schema for ClaimReasonV1 {
    fn schema() -> serde_json::Value {
        let variant = |name: &str, value: serde_json::Value| serde_json::json!({"type":"object","additionalProperties":false,"required":[name],"properties":{name:value}});
        let line = |name: &str| variant(name, EvidenceLineV1::schema());
        serde_json::json!({"oneOf":[
            {"type":"string","enum":["UnknownOpening","IncompleteInterval","IncompatibleBalanceKinds","MissingDateMapping","UnexplainedResidual","UnknownClosing","CircularAnchor","UnknownBalanceKind","IncompatibleUnits","IncompatibleBoundary","JournalQuantityUnavailable"]},
            line("MissingAllocation"),
            line("UnexpectedAllocation"),
            line("RepeatedIdentity"),
            line("DifferentTerms"),
            variant("UnsupportedLeg", LegId::schema()),
            variant("QuantityMismatch", QuantityMismatchV1::schema())
        ]})
    }
}
// `accounting_dependencies` names the recognitions, legs, association
// revisions and segments the claim compared.
dto!(ReconciliationClaimV1 { id:ClaimId, kind:ReconciliationKindV1, basis:ReadBasis, scope:Vec<AccountId>, unit:UnitId, cutoffs:DateScope, evidence_dependencies:Vec<RecordId>, decision_dependencies:Vec<DecisionId>, accounting_dependencies:Vec<RecordId>, dependency_digest:Digest, matched_allocations:Vec<EvidenceAllocationV1>, differences:Vec<Amount>, exclusions:Vec<RecordId>, status:ReconciliationStatus, reasons:Vec<ClaimReasonV1>, reason:String });
// An owner's confirmation or dispute of one claim at the dependency digest
// the claim recorded. The claim record itself is never rewritten.
choices!(ClaimDispositionV1 {
    ConfirmedForScope,
    Disputed
});
dto!(ReconciliationDispositionV1 {
    id: ClaimDispositionId,
    claim: ClaimId,
    dependency_digest: Digest,
    disposition: ClaimDispositionV1,
    reason: String
});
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
// An owner's dispute of one claim at the digest the claim recorded, with the
// owner's reason.
dto!(DisputeReconciliationV1 {
    claim: ClaimId,
    digest: Digest,
    reason: String
});
/// Whether a recorded claim still applies at a state.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum ClaimApplicabilityV1 {
    Current,
    /// The claim no longer applies, for each listed reason.
    Invalidated(Vec<InvalidationReasonV1>),
}
impl Schema for ClaimApplicabilityV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[
            bare("Current"),
            variant("Invalidated", Vec::<InvalidationReasonV1>::schema()),
        ]})
    }
}
/// An input of a claim that changed after the claim recorded it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum InvalidationReasonV1 {
    /// A live recognized leg in the claim's accounts and dates was added or
    /// removed, or for a Holdings claim, a recognition or corporate action
    /// its journal quantity reads.
    ScopeActivity,
    /// A named observation has a later explicit revision.
    EvidenceRevision,
    /// The account's catalog terms, other than its display name, changed.
    AccountMapping,
    /// Whether the named receipts report the interval complete changed.
    Coverage,
    /// The account's opening anchor that decides the claim changed: the
    /// anchor a Balance claim compares with, or one an Activity interval
    /// starts on or before.
    Anchor,
    /// The association a Relationship claim compared has a later revision.
    Relationship,
    /// A segment replacement or correction invalidated the claim when it
    /// committed (CUR-016).
    RetiredDependency,
}
impl Schema for InvalidationReasonV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","enum":["ScopeActivity","EvidenceRevision","AccountMapping","Coverage","Anchor","Relationship","RetiredDependency"]})
    }
}
// A query for one claim, read at `basis`.
dto!(ClaimQueryV1 {
    basis: ReadBasis,
    claim: ClaimId
});
// One claim at the query's basis: its record, its lifecycle status, whether
// it still applies, and the owner's confirmation or dispute, if any.
// `claim.dependency_digest` is the digest a confirmation or dispute names.
dto!(ClaimReadV1 { claim:ReconciliationClaimV1, status:ReconciliationStatus, applicability:ClaimApplicabilityV1, disposition:Option<ReconciliationDispositionV1> });
// A query for the claims whose accounts include one of `accounts`, read at
// `basis`, one page at a time (C09). `page_cursor` is the `next_cursor` of
// the page before.
dto!(ClaimsQueryV1 {
    basis: ReadBasis,
    accounts: Vec<AccountId>,
    page_cursor: Option<String>
});
// One page of claims in claim ID order, each as a claim query reads it, and
// the cursor of the next page, absent on the last (C09).
dto!(ClaimsPageV1 { claims:Vec<ClaimReadV1>, next_cursor:Option<String> });
