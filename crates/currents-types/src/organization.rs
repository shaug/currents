//! Owner organization: parties, categories, tags, assignments, proposals and rules.
use crate::schema::Schema;
use crate::{
    amount::Amount,
    choices, dto,
    evidence::{EvidenceAllocationV1, ReportedFieldV1},
    ids::{
        AccountId, AssignmentId, GrantId, LegId, ObservationId, OrganizationId, ProposalId,
        RecordId, RuleGrantId, RuleId,
    },
    tagged,
};
choices!(OrganizationKind {
    Party,
    Alias,
    Category,
    Tag,
    Note,
    ReportingAllocation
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
/// A leg's current owner value: the assignment version that holds it and the
/// value it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerValueV1 {
    pub record: AssignmentId,
    pub version: u32,
    pub value: AssignedValueV1,
}
choices!(OverrideActionV1 {
    Preserve,
    Replace,
    Clear
});
tagged!(OrganizationValueV1 { Reference(OrganizationId), Text(String) });
