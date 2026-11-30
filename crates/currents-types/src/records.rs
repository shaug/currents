//! Foundational record shapes. Domain validation and replay belong to their owners.
use crate::{schema::Schema, *};
use std::collections::{BTreeMap, BTreeSet};
choices!(UnitKind {
    Currency,
    Security,
    Analytical
});
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitDefinition {
    pub id: UnitId,
    pub exponent: u8,
    pub native_code: String,
    pub kind: UnitKind,
}
dto!(UnitWire {
    id: UnitId,
    exponent: u8,
    native_code: String,
    kind: UnitKind
});
impl UnitDefinition {
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.exponent > 18
            || self.native_code.is_empty()
            || self.native_code.len() > 16
            || !self
                .native_code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            Err(EngineError::precision())
        } else {
            Ok(())
        }
    }
}
impl serde::Serialize for UnitDefinition {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        UnitWire {
            id: self.id,
            exponent: self.exponent,
            native_code: self.native_code.clone(),
            kind: self.kind,
        }
        .serialize(s)
    }
}
impl<'de> serde::Deserialize<'de> for UnitDefinition {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = UnitWire::deserialize(d)?;
        let v = Self {
            id: w.id,
            exponent: w.exponent,
            native_code: w.native_code,
            kind: w.kind,
        };
        v.validate().map_err(serde::de::Error::custom)?;
        Ok(v)
    }
}
impl Schema for UnitDefinition {
    fn schema() -> serde_json::Value {
        let mut s = UnitWire::schema();
        s["properties"]["exponent"]["maximum"] = serde_json::json!(18);
        s["properties"]["native_code"] =
            serde_json::json!({"type":"string","pattern":"^[A-Z0-9]{1,16}$"});
        s
    }
}
choices!(AccountClass {
    Asset,
    Liability,
    Income,
    Expense,
    Equity
});
choices!(NormalSign { Debit, Credit });
choices!(Lifecycle {
    Open,
    Closed,
    Unknown
});
choices!(CoverageStatus {
    Complete,
    Partial,
    Unknown
});
choices!(ObservationKind {
    Movement,
    Balance,
    Holding,
    Valuation,
    Identity,
    Tombstone
});
choices!(RelationshipKind {
    Lifecycle,
    Transfer,
    Payroll,
    Duplicate,
    Overlap
});
choices!(RecognitionKind {
    Activity,
    Opening,
    Reversal,
    Replacement,
    Quantity
});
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
choices!(AuthorityKind {
    Owner,
    StandingRule,
    Source
});
choices!(DecisionKind {
    Interpretation,
    Recognition,
    Correction,
    Organization,
    Review,
    Reconciliation,
    Planning,
    Catalog,
    Policy
});
choices!(OrganizationKind {
    Party,
    Alias,
    Category,
    Tag,
    Note,
    ReportingAllocation
});
choices!(ReviewDisposition {
    Unreviewed,
    Accepted,
    Rejected,
    NeedsEvidence
});
// How a retrieval ended: complete, partial, cut short by the source, or
// failed. Only a complete receipt is evidence of complete retrieval.
choices!(ImportResult {
    Complete,
    Partial,
    Truncated,
    Failed
});
choices!(MatchKind { Manual, Rule });
dto!(FormatVersionsV1 {
    records: u32,
    protocol: u32,
    canonical: u32
});
dto!(PolicyVersionsV1 {
    selection: u32,
    recognition: u32,
    query: u32,
    calendar: u32,
    timezone_data: String
});
dto!(OwnershipV1 {
    account_id: AccountId,
    numerator: CommitSeq,
    denominator: CommitSeq
});
dto!(CoverageV1 {
    scope: DateScope,
    status: CoverageStatus
});
dto!(SourceIdentityV1 { source:String, connection_id:ConnectionId, device_id:Option<DeviceId> });
dto!(SourceAliasV1 {
    source: SourceIdentityV1,
    original_id: String
});
dto!(ContentReferenceV1 {
    digest: Digest,
    byte_count: CommitSeq,
    media_type: String
});
dto!(PolicyReferenceV1 {
    id: DatasetPolicyId,
    version: u32
});
dto!(DatePolicyReferenceV1 {
    id: DatePolicyId,
    version: u32
});
dto!(DatasetDefinitionV1 { id:DatasetId, format_versions:FormatVersionsV1, household_timezone:SourceValue<String>, reporting_currency:UnitId, unit_catalog:UnitCatalogId, ownership_perimeter:Vec<OwnershipV1>, commit_head:CommitSeq, policy_versions:PolicyVersionsV1 });
dto!(DatasetPolicyV1 { id:DatasetPolicyId, version:u32, policies:PolicyVersionsV1, source_precedence:Vec<ConnectionId>, freshness_seconds:CommitSeq, opening_policy:DatasetPolicyId, withholding_policy:DatasetPolicyId });
// One owner-adopted, effective-dated revision of a dataset policy family.
// Each changed field is exactly as the request states it; a null field is
// one this revision does not set.
dto!(DatasetPolicyRevisionV1 { id:PolicyRevisionId, policy_id:DatasetPolicyId, version:u32, prior_version:Option<u32>, effective_scope:DateScope, ownership_perimeter:Option<PolicyChangeV1<Vec<OwnershipV1>>>, source_priority:Option<PolicyChangeV1<Vec<ConnectionId>>>, freshness_thresholds:Option<PolicyChangeV1<Vec<FreshnessThresholdV1>>>, timezone:Option<PolicyChangeV1<TimezonePolicyV1>>, reporting_currency:Option<PolicyChangeV1<UnitId>> });
dto!(UnitCatalogV1 { id:UnitCatalogId, version:u32, units:Vec<UnitDefinition> });
dto!(AccountComponentV1 { id:ComponentId, account_id:AccountId, account_class:AccountClass, unit_id:UnitId, normal_sign:NormalSign, aliases:Vec<SourceAliasV1>, ownership:OwnershipV1, coverage:Vec<CoverageV1>, opening_boundary:SourceValue<TemporalValue>, overlapping_components:Vec<ComponentId>, lifecycle:Lifecycle, display_name:String });
dto!(AccountAliasV1 {
    id: AccountAliasId,
    account_id: AccountId,
    alias: SourceAliasV1
});
dto!(OwnershipPerimeterV1 { id:PerimeterId, version:u32, ownership:Vec<OwnershipV1> });
dto!(ImportReceiptV1 { id:ReceiptId, source:SourceIdentityV1, adapter_version:String, parser_version:String, requested_coverage:Vec<CoverageV1>, reported_coverage:Vec<CoverageV1>, received_time:RecordedInstant, result:ImportResult, cursor:SourceValue<String>, contents:Vec<ContentReferenceV1> });
dto!(ReportedFieldV1 { name:String, value:SourceValue<String> });
dto!(ObservationVersionV1 { id:ObservationId, source:SourceIdentityV1, original_ids:Vec<String>, sanitized_representation:String, reported_fields:Vec<ReportedFieldV1>, temporal:TemporalValue, semantic_kind:ObservationKind, prior_version:Option<ObservationId>, tombstone_of:Option<ObservationId>, content_digest:Digest });
dto!(MovementFacetV1 { lineage_key:FacetId, kind:ObservationKind, amount:SourceValue<Amount>, temporal:TemporalValue });
dto!(ParseProductV1 { source_version_id:ObservationId, parser_id:String, parser_version:String, facets:Vec<MovementFacetV1> });
// What a source-reported balance measures (technical design section 6).
// Only balances of the same kind compare. A lender's payoff quote and its
// accrued-interest figure are their own kinds, never a posted balance.
choices!(BalanceKindV1 {
    Posted,
    Available,
    Statement,
    Payoff,
    AccruedInterest,
    Unknown
});
dto!(BalanceFacetKindV1 {
    facet: FacetId,
    kind: BalanceKindV1
});
// Addressable immutable product. `balance_kinds` holds one kind for each
// balance facet, in facet ID order.
dto!(AddressedParseProductV1 {
    id: ParseProductId,
    schema_version: u32,
    product: ParseProductV1,
    balance_kinds: Vec<BalanceFacetKindV1>
});
impl AddressedParseProductV1 {
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.schema_version != 1 {
            return Err(EngineError::version());
        }
        if RecordId::from(self.id) == self.product.source_version_id.into()
            || self
                .product
                .facets
                .iter()
                .any(|facet| facet.lineage_key.uuid() == self.id.uuid())
        {
            return Err(EngineError::refused("id").naming(self.id));
        }
        let mut balances: Vec<FacetId> = self
            .product
            .facets
            .iter()
            .filter(|facet| facet.kind == ObservationKind::Balance)
            .map(|facet| facet.lineage_key)
            .collect();
        balances.sort();
        let named: Vec<FacetId> = self.balance_kinds.iter().map(|k| k.facet).collect();
        if named != balances || !named.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err(EngineError::refused("balance_kinds").naming(self.id));
        }
        Ok(())
    }
    /// The kind of balance `facet` reports.
    pub fn balance_kind(&self, facet: FacetId) -> BalanceKindV1 {
        self.balance_kinds
            .iter()
            .find(|k| k.facet == facet)
            .map_or(BalanceKindV1::Unknown, |k| k.kind)
    }
}
dto!(EvidenceAllocationV1 {
    observation: ObservationId,
    facet: FacetId,
    amount: Amount
});
dto!(InterpretationV1 { kind:DecisionKind, authority:AuthorityKind, evidence:Vec<RecordId>, reason:String });
dto!(FinancialEventV1 { id:EventId, legs:Vec<LegId>, interpretation:SourceValue<InterpretationV1> });
dto!(FinancialLegV1 { id:LegId, event_id:EventId, account_id:AccountId, movement:Amount, allocations:Vec<EvidenceAllocationV1>, effective:TemporalValue, posting:TemporalValue, unresolved_residual:SourceValue<Amount>, interpretation:SourceValue<InterpretationV1> });
dto!(PostingV1 {
    id: PostingId,
    account_id: AccountId,
    amount: Amount,
    effective: TemporalValue,
    posting: TemporalValue
});
dto!(RecognitionV1 { id:RecognitionId, lineage:LineageId, postings:Vec<PostingV1>, kind:RecognitionKind, evidence_allocations:Vec<EvidenceAllocationV1>, leg_ids:Vec<LegId>, scope:DateScope, bookkeeping_date:TemporalValue, date_policy:DatePolicyReferenceV1 });
dto!(RecognitionCorrectionRevisionV1 {
    id: CorrectionRevisionId,
    schema_version: u32,
    prior_recognition: RecognitionId,
    replacement_recognition: RecognitionId,
    reason: String,
    remap_disposition: RecognitionCorrectionRemapV1
});
/// What a correction does to its recognition's legs and interpretation. A
/// version-1 revision keeps the legs and interpretation and changes
/// identities only; a version-2 revision keeps the legs and records a new
/// interpretation. A version-3 revision retires the adoption or loan payment
/// that owns the legs and names the fresh one of the same kind that replaces
/// them for the same source facts. A version-4 revision retires a trade,
/// names the fresh trade of the same position and side that replaces it, and
/// lists the recognition of each disposal basis the correction reverses, in
/// disposal order.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub enum RecognitionCorrectionRemapV1 {
    UnchangedStableLegs,
    ReinterpretedStableLegs(StableLegsReinterpretationV1),
    ReplacedLegs(ReplacedLegsV1),
    ReplacedTrade {
        retired_trade: TradeId,
        replacement_trade: TradeId,
        retired_allocations: Vec<RecognitionId>,
    },
}
// The adoption a leg correction retires and the fresh one that replaces it.
dto!(ReplacedAdoptionV1 {
    retired: AdoptionId,
    replacement: AdoptionId
});
// The loan payment a resolution retires and the fresh one that replaces it.
dto!(ReplacedLoanPaymentV1 {
    retired: LoanPaymentId,
    replacement: LoanPaymentId
});
// What owns the legs a version-3 correction replaces: activity adoptions or
// loan payments, never one of each.
tagged!(ReplacedLegsV1 { Adoption(ReplacedAdoptionV1), LoanPayment(ReplacedLoanPaymentV1) });
impl RecognitionCorrectionRemapV1 {
    /// The revision schema version this disposition requires.
    pub fn schema_version(&self) -> u32 {
        match self {
            Self::UnchangedStableLegs => 1,
            Self::ReinterpretedStableLegs(_) => 2,
            Self::ReplacedLegs(_) => 3,
            Self::ReplacedTrade { .. } => 4,
        }
    }
}
impl Schema for RecognitionCorrectionRemapV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf": [
            {"const": "UnchangedStableLegs"},
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["ReinterpretedStableLegs"],
                "properties": {
                    "ReinterpretedStableLegs": StableLegsReinterpretationV1::schema()
                }
            },
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["ReplacedLegs"],
                "properties": {
                    "ReplacedLegs": ReplacedLegsV1::schema()
                }
            },
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["ReplacedTrade"],
                "properties": {
                    "ReplacedTrade": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["retired_trade", "replacement_trade", "retired_allocations"],
                        "properties": {
                            "retired_trade": TradeId::schema(),
                            "replacement_trade": TradeId::schema(),
                            "retired_allocations": Vec::<RecognitionId>::schema()
                        }
                    }
                }
            }
        ]})
    }
}
// The new interpretation of a recognition whose legs stay: the exact
// governing policy, the unresolved-equity account it names, if any, and every
// account whose balance the correction moves on some date.
dto!(StableLegsReinterpretationV1 {
    governing_policy: PolicyReferenceV1,
    unresolved_account: Option<AccountId>,
    changed_accounts: Vec<AccountId>
});
// One transfer recognition that a segment replacement reversed and issued
// again with fresh recognition and posting IDs and unchanged economics.
dto!(SegmentReemissionV1 {
    id: ReemissionId,
    schema_version: u32,
    segment: SegmentId,
    original: RecognitionId,
    replacement: RecognitionId
});
dto!(AccountingSegmentV1 { id:SegmentId, component:ComponentId, prior_segment:Option<SegmentId>, opening:RecognitionId, included_activity:Vec<RecognitionId>, replacement_closure:Vec<RecognitionId>, approved_accounts:Vec<AccountId>, residual_disposition:SourceValue<String> });
// `accounting_dependencies` names the recognitions, legs, association
// revisions and segments the claim compared.
dto!(ReconciliationClaimV1 { id:ClaimId, kind:ReconciliationKindV1, comparison_version:u32, basis:ReadBasis, scope:Vec<AccountId>, unit:UnitId, cutoffs:DateScope, evidence_dependencies:Vec<RecordId>, decision_dependencies:Vec<DecisionId>, accounting_dependencies:Vec<RecordId>, dependency_digest:Digest, matched_allocations:Vec<EvidenceAllocationV1>, differences:Vec<Amount>, exclusions:Vec<RecordId>, status:ReconciliationStatus, reasons:Vec<ClaimReasonV1>, reason:String });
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
dto!(OrganizationRecordV1 { id:OrganizationId, version:u32, kind:OrganizationKind, targets:Vec<LegId>, parent:Option<OrganizationId>, text:String, allocations:Vec<EvidenceAllocationV1>, supersedes:Option<OrganizationId> });
// The field an organization assignment sets on legs.
choices!(OrganizationFieldV1 {
    Party,
    Category,
    Tag
});
// A rule version that produced a value, with the grant it adopted under.
dto!(RuleSourceV1 {
    rule: RuleId,
    version: u32,
    grant: Option<GrantId>
});
/// Where an assignment's value came from: the owner, a rule version, or an
/// adopted proposal.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum OrganizationSourceV1 {
    Owner,
    Rule(RuleSourceV1),
    Proposal(ProposalId),
}
impl Schema for OrganizationSourceV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[
            {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"Owner"}}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Rule"},"value":RuleSourceV1::schema()}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Proposal"},"value":ProposalId::schema()}}
        ]})
    }
}
// One category's portion of a leg's signed amount.
dto!(CategoryPortionV1 {
    category: OrganizationId,
    amount: Amount
});
// One category's exact share in a split by ratio: its weight over the sum of
// the split's weights.
dto!(CategoryRatioV1 {
    category: OrganizationId,
    weight: u32
});
// How a split found its portions.
choices!(SplitRuleV1 {
    ExactAmounts,
    LargestRemainder
});
// A leg's signed amount divided among categories. The portions, sorted by
// category, sum exactly to the leg's amount. A `LargestRemainder` split keeps
// its exact ratios and the remainder that rounding each share down to the
// unit's scale left; the remainder goes one smallest unit at a time to the
// largest fractional remainders, ties to the lower category ID. An
// `ExactAmounts` split has no ratios and a zero remainder.
dto!(CategorySplitV1 { portions:Vec<CategoryPortionV1>, ratios:Vec<CategoryRatioV1>, remainder:Amount, rule:SplitRuleV1 });
// The value an assignment holds: a party's or an unsplit category's first
// version, a set of tag first versions sorted by ID, or a category split.
tagged!(AssignedValueV1 {
    Definition(OrganizationId),
    Tags(Vec<OrganizationId>),
    Split(CategorySplitV1)
});
impl AssignedValueV1 {
    /// Every definition the value names.
    pub fn definitions(&self) -> Vec<OrganizationId> {
        match self {
            Self::Definition(id) => vec![*id],
            Self::Tags(tags) => tags.clone(),
            Self::Split(split) => split.portions.iter().map(|p| p.category).collect(),
        }
    }
}
// One version of a field's value on legs. `value` is null when the version
// clears the value.
dto!(OrganizationAssignmentV1 { id:AssignmentId, schema_version:u32, version:u32, supersedes:Option<AssignmentId>, field:OrganizationFieldV1, legs:Vec<LegId>, value:Option<AssignedValueV1>, override_action:OverrideActionV1, source:OrganizationSourceV1 });
impl OrganizationSourceV1 {
    /// The owner set the value, directly or by adopting a proposal.
    pub fn is_owner(&self) -> bool {
        matches!(self, Self::Owner | Self::Proposal(_))
    }
}
// One source field a proposal producer was given: the leg, the observation
// version that reports the field, the field's name and its exact text.
dto!(ProposalInputFieldV1 {
    leg: LegId,
    observation: ObservationId,
    name: String,
    text: String
});
// One value a proposal suggests: a field on one leg and the first version of
// a definition of that field's kind.
dto!(ProposedValueV1 {
    leg: LegId,
    field: OrganizationFieldV1,
    value: OrganizationId
});
// A local producer's suggestion, kept with the exact input fields, model,
// rule context and outputs. `confidence` is in basis points. It holds no
// grant and sets no value; an owner adopts it with an assignment whose source
// names it.
dto!(OrganizationProposalV1 { id:ProposalId, schema_version:u32, legs:Vec<LegId>, inputs:Vec<ProposalInputFieldV1>, model:String, model_version:String, context:Vec<RecordId>, outputs:Vec<ProposedValueV1>, confidence:u32, note:String });
/// The tier an organization rule answers in: one account's legs, or every
/// leg in the dataset.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum RuleScopeV1 {
    Account(AccountId),
    Dataset,
}
impl Schema for RuleScopeV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Account"},"value":AccountId::schema()}},
            {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"Dataset"}}}
        ]})
    }
}
// One version of an owner's organization rule. A leg in `scope` matches when
// one observation it binds reports every `predicate` field exactly. The rule
// sets `field` to `adopted_value`, a definition's first version, and a higher
// `priority` wins within the scope's tier.
dto!(RuleDefinitionV1 { id:RuleId, version:u32, supersedes:Option<RuleId>, scope:RuleScopeV1, priority:u32, predicate:Vec<ReportedFieldV1>, field:OrganizationFieldV1, adopted_value:OrganizationId });
// One version of an owner's standing grant for version `rule_version` of rule
// `rule_id`. While its latest version is not `revoked`, the internal rule
// evaluator may adopt that rule version's value on a leg of one of
// `accounts`, for a field in `operation_kinds`, when one observation the leg
// binds reports every `conditions` field exactly. `grant_id` is the first
// version's record ID. A revision revokes the grant and changes nothing
// else.
dto!(RuleGrantV1 { id:RuleGrantId, version:u32, supersedes:Option<RuleGrantId>, grant_id:GrantId, rule_id:RuleId, rule_version:u32, accounts:Vec<AccountId>, conditions:Vec<ReportedFieldV1>, operation_kinds:Vec<OrganizationFieldV1>, revoked:bool });
dto!(ReviewRecordV1 { id:ReviewId, targets:Vec<RecordId>, disposition:ReviewDisposition, reason:String });
dto!(ScenarioV1 { id:ScenarioId, version:u32, basis:ReadBasis, commitments:Vec<CommitmentId>, assumptions:Vec<String> });
dto!(ForecastPointV1 { account_id:AccountId, at:TemporalValue, amount:SourceValue<Amount>, uncertainty:Vec<String> });
// One owner observation of a manual asset or liability, exactly as its
// request states it (C11). It posts nothing.
dto!(ManualObservationV1 { id:ManualObservationId, schema_version:u32, prior_observation:Option<ManualObservationId>, component:ComponentId, amount:Amount, as_of:TemporalValue, method:String, evidence:Vec<RecordId>, ownership_share:SourceValue<OwnershipShareV1> });
// The leg that moves a loan by a payment's principal, and the lender's
// movement row it binds when the owner retains one.
dto!(LoanPrincipalLegV1 { leg_id:LegId, source:Option<SourceFacetBindingV1> });
// The part of a loan payment its unknown portions leave unresolved, and the
// `UnresolvedEquity` account it posts to (C11).
dto!(LoanUnresolvedPortionV1 {
    account: AccountId,
    amount: Amount
});
// One adopted loan payment (C11): the loan, the event, the cash leg and its
// row, the principal leg, each portion's class, account and amount, what the
// unknown portions leave unresolved, and the recognition that posts them.
dto!(LoanPaymentRecordV1 { id:LoanPaymentId, schema_version:u32, loan:ComponentId, event_id:EventId, cash:AdoptedFacetV1, principal_leg:Option<LoanPrincipalLegV1>, portions:Vec<LoanPortionV1>, unresolved:Option<LoanUnresolvedPortionV1>, recognition:RecognitionId, interpretation:InterpretationV1, governing_policy:PolicyReferenceV1 });
dto!(DecisionEnvelopeV1 { id:DecisionId, commit:CommitSeq, item_position:u32, decision_type:DecisionKind, schema_version:u32, actor:ClientId, authority:AuthorityKind, grant_id:Option<GrantId>, command_id:CommandId, command_digest:Digest, references:Vec<RecordId>, recorded_time:RecordedInstant, adopted_result:Vec<RecordId>, policy:PolicyReferenceV1, corrections:Vec<DecisionId>, supersedes:Vec<DecisionId> });
tagged!(AuthoritativeRecordV1 {
 DateConversionPolicy(DateConversionPolicyV1), FrozenAccountingManifest(FrozenAccountingManifestV1), Dataset(DatasetDefinitionV1), DatasetPolicy(DatasetPolicyV1), UnitCatalog(UnitCatalogV1), AccountComponent(AccountComponentV1), AccountAlias(AccountAliasV1), OwnershipPerimeter(OwnershipPerimeterV1), ImportReceipt(ImportReceiptV1), ObservationVersion(ObservationVersionV1), AddressedParseProduct(AddressedParseProductV1), FinancialEvent(FinancialEventV1), FinancialLeg(FinancialLegV1), Decision(DecisionEnvelopeV1), Recognition(RecognitionV1), RecognitionCorrectionRevision(RecognitionCorrectionRevisionV1), AccountingSegment(AccountingSegmentV1), SegmentReemission(SegmentReemissionV1), ReconciliationClaim(ReconciliationClaimV1), ReconciliationDisposition(ReconciliationDispositionV1), Organization(OrganizationRecordV1), Review(ReviewRecordV1), Commitment(CommitmentV1), OccurrenceMatch(OccurrenceMatchV1), Scenario(ScenarioV1), ForecastRun(ForecastRunV1), AccountCatalogRevision(AccountCatalogRevisionV1), ActivityAdoption(ActivityAdoptionV1), PendingExpiry(PendingExpiryV1), AssociationRevision(AssociationRevisionV1), RelationshipCapture(RelationshipCaptureV1), RelationshipParseRevision(RelationshipParseRevisionV1), Security(SecurityV1), Position(PositionV1), Trade(TradeV1), DatasetPolicyRevision(DatasetPolicyRevisionV1), HoldingsSnapshot(HoldingsSnapshotV1), OrganizationAssignment(OrganizationAssignmentV1), Reinvestment(ReinvestmentV1), CorporateAction(CorporateActionV1), OrganizationProposal(OrganizationProposalV1), RuleDefinition(RuleDefinitionV1), ManualObservation(ManualObservationV1), FxExchange(FxExchangeV1), RuleGrant(RuleGrantV1), FxRates(FxRatesV1), DisposalBasis(DisposalBasisV1), LoanPayment(LoanPaymentRecordV1), LotTransfer(LotTransferV1), SplitCorrection(SplitCorrectionV1)
});
impl AuthoritativeRecordV1 {
    /// The record's ID. An occurrence match has none of its own.
    pub fn id(&self) -> Option<RecordId> {
        use AuthoritativeRecordV1 as R;
        Some(match self {
            R::DateConversionPolicy(v) => v.id.into(),
            R::FrozenAccountingManifest(v) => v.id.into(),
            R::Dataset(v) => v.id.into(),
            R::DatasetPolicy(v) => v.id.into(),
            R::UnitCatalog(v) => v.id.into(),
            R::AccountComponent(v) => v.id.into(),
            R::AccountAlias(v) => v.id.into(),
            R::OwnershipPerimeter(v) => v.id.into(),
            R::ImportReceipt(v) => v.id.into(),
            R::ObservationVersion(v) => v.id.into(),
            R::AddressedParseProduct(v) => v.id.into(),
            R::FinancialEvent(v) => v.id.into(),
            R::FinancialLeg(v) => v.id.into(),
            R::Decision(v) => v.id.into(),
            R::Recognition(v) => v.id.into(),
            R::RecognitionCorrectionRevision(v) => v.id.into(),
            R::AccountingSegment(v) => v.id.into(),
            R::SegmentReemission(v) => v.id.into(),
            R::ReconciliationClaim(v) => v.id.into(),
            R::ReconciliationDisposition(v) => v.id.into(),
            R::Organization(v) => v.id.into(),
            R::Review(v) => v.id.into(),
            R::Commitment(v) => v.id.into(),
            R::OccurrenceMatch(_) => return None,
            R::Scenario(v) => v.id.into(),
            R::ForecastRun(v) => v.id.into(),
            R::AccountCatalogRevision(v) => v.id.into(),
            R::ActivityAdoption(v) => v.id.into(),
            R::PendingExpiry(v) => v.id.into(),
            R::AssociationRevision(v) => v.id.into(),
            R::RelationshipCapture(v) => v.id.into(),
            R::RelationshipParseRevision(v) => v.id.into(),
            R::Security(v) => v.id.into(),
            R::Position(v) => v.id.into(),
            R::Trade(v) => v.id.into(),
            R::DatasetPolicyRevision(v) => v.id.into(),
            R::HoldingsSnapshot(v) => v.id.into(),
            R::OrganizationAssignment(v) => v.id.into(),
            R::Reinvestment(v) => v.id.into(),
            R::CorporateAction(v) => v.id.into(),
            R::OrganizationProposal(v) => v.id.into(),
            R::RuleDefinition(v) => v.id.into(),
            R::ManualObservation(v) => v.id.into(),
            R::FxExchange(v) => v.id.into(),
            R::RuleGrant(v) => v.id.into(),
            R::FxRates(v) => v.id.into(),
            R::DisposalBasis(v) => v.id.into(),
            R::LoanPayment(v) => v.id.into(),
            R::LotTransfer(v) => v.id.into(),
            R::SplitCorrection(v) => v.id.into(),
        })
    }
    /// The record's own version, for a kind whose records are versioned.
    pub fn version(&self) -> Option<u32> {
        use AuthoritativeRecordV1 as R;
        Some(match self {
            R::DateConversionPolicy(v) => v.version,
            R::DatasetPolicy(v) => v.version,
            R::UnitCatalog(v) => v.version,
            R::OwnershipPerimeter(v) => v.version,
            R::Organization(v) => v.version,
            R::Commitment(v) => v.version,
            R::Scenario(v) => v.version,
            R::DatasetPolicyRevision(v) => v.version,
            R::OrganizationAssignment(v) => v.version,
            R::RuleDefinition(v) => v.version,
            R::RuleGrant(v) => v.version,
            R::FrozenAccountingManifest(_)
            | R::Dataset(_)
            | R::AccountComponent(_)
            | R::AccountAlias(_)
            | R::ImportReceipt(_)
            | R::ObservationVersion(_)
            | R::AddressedParseProduct(_)
            | R::FinancialEvent(_)
            | R::FinancialLeg(_)
            | R::Decision(_)
            | R::Recognition(_)
            | R::RecognitionCorrectionRevision(_)
            | R::AccountingSegment(_)
            | R::SegmentReemission(_)
            | R::ReconciliationClaim(_)
            | R::ReconciliationDisposition(_)
            | R::Review(_)
            | R::OccurrenceMatch(_)
            | R::ForecastRun(_)
            | R::AccountCatalogRevision(_)
            | R::ActivityAdoption(_)
            | R::PendingExpiry(_)
            | R::AssociationRevision(_)
            | R::RelationshipCapture(_)
            | R::RelationshipParseRevision(_)
            | R::Security(_)
            | R::Position(_)
            | R::Trade(_)
            | R::HoldingsSnapshot(_)
            | R::Reinvestment(_)
            | R::CorporateAction(_)
            | R::OrganizationProposal(_)
            | R::ManualObservation(_)
            | R::FxExchange(_)
            | R::FxRates(_)
            | R::DisposalBasis(_)
            | R::LoanPayment(_)
            | R::LotTransfer(_)
            | R::SplitCorrection(_) => return None,
        })
    }
    /// The record's schema version, for a kind whose records state one.
    pub fn schema_version(&self) -> Option<u32> {
        use AuthoritativeRecordV1 as R;
        Some(match self {
            R::FrozenAccountingManifest(v) => v.schema_version,
            R::AddressedParseProduct(v) => v.schema_version,
            R::Decision(v) => v.schema_version,
            R::RecognitionCorrectionRevision(v) => v.schema_version,
            R::SegmentReemission(v) => v.schema_version,
            R::AccountCatalogRevision(v) => v.schema_version,
            R::ActivityAdoption(v) => v.schema_version,
            R::PendingExpiry(v) => v.schema_version,
            R::AssociationRevision(v) => v.schema_version,
            R::RelationshipCapture(v) => v.schema_version,
            R::RelationshipParseRevision(v) => v.schema_version,
            R::Security(v) => v.schema_version,
            R::Position(v) => v.schema_version,
            R::Trade(v) => v.schema_version,
            R::HoldingsSnapshot(v) => v.schema_version,
            R::OrganizationAssignment(v) => v.schema_version,
            R::Reinvestment(v) => v.schema_version,
            R::CorporateAction(v) => v.schema_version,
            R::OrganizationProposal(v) => v.schema_version,
            R::ManualObservation(v) => v.schema_version,
            R::FxExchange(v) => v.schema_version,
            R::FxRates(v) => v.schema_version,
            R::DisposalBasis(v) => v.schema_version,
            R::LoanPayment(v) => v.schema_version,
            R::LotTransfer(v) => v.schema_version,
            R::SplitCorrection(v) => v.schema_version,
            R::DateConversionPolicy(_)
            | R::Dataset(_)
            | R::DatasetPolicy(_)
            | R::UnitCatalog(_)
            | R::AccountComponent(_)
            | R::AccountAlias(_)
            | R::OwnershipPerimeter(_)
            | R::ImportReceipt(_)
            | R::ObservationVersion(_)
            | R::FinancialEvent(_)
            | R::FinancialLeg(_)
            | R::Recognition(_)
            | R::AccountingSegment(_)
            | R::ReconciliationClaim(_)
            | R::ReconciliationDisposition(_)
            | R::Organization(_)
            | R::Review(_)
            | R::Commitment(_)
            | R::OccurrenceMatch(_)
            | R::Scenario(_)
            | R::ForecastRun(_)
            | R::DatasetPolicyRevision(_)
            | R::RuleDefinition(_)
            | R::RuleGrant(_) => return None,
        })
    }
}
choices!(CommandState {
    Committed,
    Pending,
    ResultUnknown,
    DefinitelyNotCommitted
});
dto!(EffectsV1 { records:Vec<RecordId>, accounts:Vec<AccountId>, amounts:Vec<Amount>, invalidations:Vec<RecordId> });
dto!(CommandResultV1 { command_id:CommandId, digest:Digest, state:CommandState, commit:Option<CommitSeq>, effects:EffectsV1, health:Vec<Health> });
// C05 owns the native format. Preserve its stable bytes, never equate its sequence to the domain's.
dto!(NativeHead {
    semantics_version: u32,
    checkpoint: Digest
});
dto!(DomainCommitV1 { seq:CommitSeq, previous_digest:Digest, records:Vec<AuthoritativeRecordV1>, decisions:Vec<DecisionEnvelopeV1>, native_head_after:NativeHead, command_result:CommandResultV1, digest:Digest });
dto!(MetadataDeclarationV1 { accounts:Vec<AccountComponentV1>, units:Vec<UnitDefinition> });
// The value one replacement leg takes when an owner value moves to it.
dto!(LegAssignedValueV1 {
    leg: LegId,
    value: AssignedValueV1
});
// The owner's answer for an assignment on a leg a correction retires: the
// assignment it answers and the value each replacement leg takes, by leg.
dto!(AssignmentRemapV1 {
    supersedes: AssignmentId,
    values: Vec<LegAssignedValueV1>
});
// The owner's answer for one current organization record or assignment on a
// leg a correction retires.
tagged!(OrganizationRemapV1 {
    Record(OrganizationRecordV1),
    Assignment(AssignmentRemapV1)
});
// `remapping` holds the owner's answer for each current organization record
// and assignment on a leg the correction retires.
dto!(CorrectionV1 { active_recognition:RecognitionId, replacement:Vec<RecognitionV1>, remapping:Vec<OrganizationRemapV1>, reason:String });
dto!(NoEffectV1 { reason: String });
tagged!(AccountingIntent { MetadataDeclaration(MetadataDeclarationV1), Recognitions(Vec<RecognitionV1>), Corrections(Vec<CorrectionV1>), NoEffect(NoEffectV1) });
dto!(DecisionPlan { records:Vec<AuthoritativeRecordV1>, invalidations:Vec<RecordId>, accounting:AccountingIntent });
/// A nonauthoritative in-memory replay index. It deliberately has no wire/history serialization.
#[derive(Clone, Debug, Default)]
pub struct DomainState {
    /// Exact accepted ordered prefix, not a hash of the lossy latest-ID index.
    pub domain_digest: Digest,
    /// Reconstructed exact-version governing policies at this processed prefix.
    pub dataset_policies: BTreeMap<(DatasetPolicyId, u32), DatasetPolicyV1>,
    pub accounting: Option<AccountingIndexV1>,
    pub records: BTreeMap<RecordId, AuthoritativeRecordV1>,
    pub through: CommitSeq,
    /// Every record a committed result invalidated through this prefix.
    pub invalidated: BTreeSet<RecordId>,
    /// The commit that first recorded each import receipt through this
    /// prefix. Receipts compare in this order, never by their received time.
    pub receipt_commits: BTreeMap<ReceiptId, CommitSeq>,
}
impl DomainState {
    /// Whether some record's ID is `uuid`. Record, lineage, posting and facet
    /// IDs share one UUID space, so a new ID of any kind names no record.
    pub fn names_record(&self, uuid: uuid::Uuid) -> bool {
        RecordId::new(uuid).is_ok_and(|id| self.records.contains_key(&id))
    }
    /// The lifecycle status a claim's record holds at this prefix.
    pub fn claim_status(&self, id: ClaimId) -> Option<ReconciliationStatus> {
        match self.records.get(&id.into()) {
            Some(AuthoritativeRecordV1::ReconciliationClaim(claim)) => Some(claim.status),
            _ => None,
        }
    }
    /// A claim is invalidated from the commit whose result lists it.
    pub fn claim_invalidated(&self, id: ClaimId) -> bool {
        self.claim_status(id).is_some() && self.invalidated.contains(&id.into())
    }
    /// The latest version of the owner's `field` assignment that holds `leg`
    /// at this prefix, including one that adopts a proposal or clears the
    /// value.
    pub fn owner_assignment(
        &self,
        leg: LegId,
        field: OrganizationFieldV1,
    ) -> Option<&OrganizationAssignmentV1> {
        let assignments = self.records.values().filter_map(|record| match record {
            AuthoritativeRecordV1::OrganizationAssignment(a) => Some(a),
            _ => None,
        });
        let superseded: BTreeSet<AssignmentId> =
            assignments.clone().filter_map(|a| a.supersedes).collect();
        assignments.into_iter().find(|a| {
            a.field == field
                && a.source.is_owner()
                && a.legs.contains(&leg)
                && !superseded.contains(&a.id)
        })
    }
    /// The owner's current value of `field` on `leg` at this prefix: the
    /// latest owner assignment that holds the leg, unless it clears the value.
    pub fn owner_value(&self, leg: LegId, field: OrganizationFieldV1) -> Option<OwnerValueV1> {
        let current = self.owner_assignment(leg, field)?;
        Some(OwnerValueV1 {
            record: current.id,
            version: current.version,
            value: current.value.clone()?,
        })
    }
}
/// A leg's current owner value: the assignment version that holds it and the
/// value it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerValueV1 {
    pub record: AssignmentId,
    pub version: u32,
    pub value: AssignedValueV1,
}
impl Schema for Health {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","enum":["healthy","source_partial","source_stale","locked","projection_lagging","integrity_failed","migration_required","recovery_in_progress"]})
    }
}
