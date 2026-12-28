//! Owner organization: parties, categories, tags, assignments, proposals and rules.
use crate::schema::Schema;
use crate::{
    amount::Amount,
    choices, dto,
    evidence::ReportedFieldV1,
    ids::{
        AccountId, AssignmentId, Fraction, LegId, ObservationId, OrganizationId, ProposalId,
        RecordId, RuleGrantId, RuleId,
    },
    records::RevisionV1,
    tagged,
    time::SourceValue,
};
/// What one organization record is, with the fields its kind holds: a party;
/// an alias, whose text names `party`, a party's first version; a category
/// or tag, under `parent`, the first version of another of its kind, or at
/// the top; or a note on `targets`, one or more legs.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum OrganizationKindV1 {
    Party,
    Alias {
        party: OrganizationId,
    },
    Category {
        #[serde(deserialize_with = "crate::schema::required")]
        parent: Option<OrganizationId>,
    },
    Tag {
        #[serde(deserialize_with = "crate::schema::required")]
        parent: Option<OrganizationId>,
    },
    Note {
        targets: Vec<LegId>,
    },
}
impl Schema for OrganizationKindV1 {
    fn schema() -> serde_json::Value {
        let parent = serde_json::json!({"type":"object","additionalProperties":false,"required":["parent"],"properties":{"parent":Option::<OrganizationId>::schema()}});
        serde_json::json!({"oneOf":[
            {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"Party"}}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Alias"},"value":{"type":"object","additionalProperties":false,"required":["party"],"properties":{"party":OrganizationId::schema()}}}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Category"},"value":parent}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Tag"},"value":parent}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Note"},"value":{"type":"object","additionalProperties":false,"required":["targets"],"properties":{"targets":Vec::<LegId>::schema()}}}}
        ]})
    }
}
impl OrganizationKindV1 {
    /// The field whose values name a definition of this kind: a party, a
    /// category or a tag.
    pub fn field(&self) -> Option<OrganizationFieldV1> {
        match self {
            Self::Party => Some(OrganizationFieldV1::Party),
            Self::Category { .. } => Some(OrganizationFieldV1::Category),
            Self::Tag { .. } => Some(OrganizationFieldV1::Tag),
            Self::Alias { .. } | Self::Note { .. } => None,
        }
    }
    /// The definition this one sits under: an alias's party, or a category's
    /// or tag's parent.
    pub fn parent(&self) -> Option<OrganizationId> {
        match self {
            Self::Alias { party } => Some(*party),
            Self::Category { parent } | Self::Tag { parent } => *parent,
            Self::Party | Self::Note { .. } => None,
        }
    }
    /// The legs a note is on. Every other kind is on none.
    pub fn targets(&self) -> &[LegId] {
        match self {
            Self::Note { targets } => targets,
            _ => &[],
        }
    }
}
// One revision of a party, alias, category, tag or note. `text` is the
// definition's name, the alias's exact source text or the note.
dto!(OrganizationRecordV1 { id:OrganizationId, revision:RevisionV1<OrganizationId>, kind:OrganizationKindV1, text:String });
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
    grant: Option<RuleGrantId>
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
// One category's exact share in a split by ratio. A split's shares are
// positive and sum to exactly one.
dto!(CategoryRatioV1 {
    category: OrganizationId,
    share: Fraction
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
/// What a value change does on its legs: set `value`, where `action` decides
/// whether it replaces a value the leg holds, or clear the value.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum ValueChangeV1<T> {
    Set { value: T, action: OverrideActionV1 },
    Clear,
}
impl<T: Schema> Schema for ValueChangeV1<T> {
    fn schema() -> serde_json::Value {
        serde_json::json!({"oneOf":[
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Set"},"value":{"type":"object","additionalProperties":false,"required":["value","action"],"properties":{"value":T::schema(),"action":OverrideActionV1::schema()}}}},
            {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"Clear"}}}
        ]})
    }
}
impl<T> ValueChangeV1<T> {
    /// The value a `Set` holds, or `None` for `Clear`.
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Set { value, .. } => Some(value),
            Self::Clear => None,
        }
    }
}
// One revision of a field's value on legs: it sets a value or clears it.
dto!(OrganizationAssignmentV1 { id:AssignmentId, revision:RevisionV1<AssignmentId>, field:OrganizationFieldV1, legs:Vec<LegId>, change:ValueChangeV1<AssignedValueV1>, source:OrganizationSourceV1 });
impl OrganizationSourceV1 {
    /// The owner set the value, directly or by adopting a proposal.
    pub fn is_owner(&self) -> bool {
        matches!(self, Self::Owner | Self::Proposal(_))
    }
}
// One owner change: definitions and notes to create or revise, then values
// to set, replace or clear on legs. It names no authority or grant: the
// command route passes both to `OrganizationEngine::set`.
dto!(OrganizationChangeV1 {
    records: Vec<OrganizationRecordV1>,
    values: Vec<LegValueRequestV1>
});
// The owner's value for one field on listed legs: a value to set, or a
// clear. `adopts` names the proposal the owner adopts, which suggested the
// set value on every listed leg; the assignments' source then names it.
dto!(LegValueRequestV1 { field:OrganizationFieldV1, legs:Vec<LegId>, change:ValueChangeV1<LegValueV1>, adopts:Option<ProposalId> });
// A value the owner asks each listed leg to hold: a party's or category's
// first version, tag first versions in any order, each category's exact
// portion of the leg's signed amount, or each category's share. The engine
// finds a split's portions from each leg's own amount, and portions by
// share round to the unit's scale by the largest remainder.
tagged!(LegValueV1 {
    Definition(OrganizationId),
    Tags(Vec<OrganizationId>),
    Amounts(Vec<CategoryPortionV1>),
    Ratios(Vec<CategoryRatioV1>)
});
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
dto!(OrganizationProposalV1 { id:ProposalId, legs:Vec<LegId>, inputs:Vec<ProposalInputFieldV1>, model:String, model_version:String, context:Vec<RecordId>, outputs:Vec<ProposedValueV1>, confidence:u32, note:String });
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
// One revision of an owner's organization rule. A leg in `scope` matches
// when one observation it binds reports every `predicate` field exactly. The
// rule sets `field` to `adopted_value`, a definition's first version, and a
// higher `priority` wins within the scope's tier.
dto!(RuleDefinitionV1 { id:RuleId, revision:RevisionV1<RuleId>, scope:RuleScopeV1, priority:u32, predicate:Vec<ReportedFieldV1>, field:OrganizationFieldV1, adopted_value:OrganizationId });
// One revision of an owner's standing grant for version `rule_version` of
// rule `rule_id`, the rule's identity. Until a later revision revokes it, the
// internal rule evaluator may adopt that rule version's value on a leg of one
// of `accounts`, for a field in `operation_kinds`, when one observation the
// leg binds reports every `conditions` field exactly. A rule source names the
// grant by its identity. The second revision revokes the grant and changes
// nothing else.
dto!(RuleGrantV1 { id:RuleGrantId, revision:RevisionV1<RuleGrantId>, rule_id:RuleId, rule_version:u32, accounts:Vec<AccountId>, conditions:Vec<ReportedFieldV1>, operation_kinds:Vec<OrganizationFieldV1> });
// The organization records a rules query lists (C09).
choices!(RulesListingV1 { Rules, Grants });
// One page of a rules listing and the cursor of the next page, absent on the
// last (C09). Only the vector of the listing the query names holds items.
dto!(RulesPageV1 { rules:Vec<RuleDefinitionV1>, grants:Vec<RuleGrantV1>, next_cursor:Option<String> });
// The internal rule evaluator's adoption of rule `rule`, a rule's identity,
// on `legs`, the new legs of one owner commit, in ID order. Only the service
// sends it.
dto!(RuleAdoptionRequestV1 { rule:RuleId, legs:Vec<LegId> });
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
pub struct OwnerValue {
    pub record: AssignmentId,
    pub version: u32,
    pub value: AssignedValueV1,
}
// Whether a set value replaces one the leg holds: `Preserve` sets only a leg
// without one, and `Replace` supersedes it.
choices!(OverrideActionV1 { Preserve, Replace });
tagged!(OrganizationValueV1 { Reference(OrganizationId), Text(String) });
// Where a leg's value for one field comes from, in precedence order.
choices!(OrganizationTierV1 {
    Owner,
    AccountRule,
    DatasetRule,
    Provider
});
/// A leg's value for one field: the first tier's answer, or unknown when no
/// tier has one. A conflict means the tier holds different values. Tags are
/// a set sorted by ID, and a split's portions are sorted by category.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum ResolvedValueV1 {
    Known {
        tier: OrganizationTierV1,
        value: OrganizationValueV1,
    },
    Conflict {
        tier: OrganizationTierV1,
    },
    Tags {
        tier: OrganizationTierV1,
        tags: Vec<OrganizationId>,
    },
    Split {
        tier: OrganizationTierV1,
        portions: Vec<CategoryPortionV1>,
    },
    Unknown,
}
impl Schema for ResolvedValueV1 {
    fn schema() -> serde_json::Value {
        let tier = OrganizationTierV1::schema();
        serde_json::json!({"oneOf":[
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Known"},"value":{"type":"object","additionalProperties":false,"required":["tier","value"],"properties":{"tier":tier,"value":OrganizationValueV1::schema()}}}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Conflict"},"value":{"type":"object","additionalProperties":false,"required":["tier"],"properties":{"tier":tier}}}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Tags"},"value":{"type":"object","additionalProperties":false,"required":["tier","tags"],"properties":{"tier":tier,"tags":Vec::<OrganizationId>::schema()}}}},
            {"type":"object","additionalProperties":false,"required":["kind","value"],"properties":{"kind":{"const":"Split"},"value":{"type":"object","additionalProperties":false,"required":["tier","portions"],"properties":{"tier":tier,"portions":Vec::<CategoryPortionV1>::schema()}}}},
            {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"Unknown"}}}
        ]})
    }
}
// A leg's resolved party, category and tags, and the description its
// source reported (C09).
dto!(LegValuesV1 { party:ResolvedValueV1, category:ResolvedValueV1, tags:ResolvedValueV1, description:SourceValue<String> });
