//! Dataset definitions and effective-dated dataset policy.
use crate::schema::Schema;
use crate::{
    dto,
    ids::{
        AccountId, CommitSeq, ComponentId, ConnectionId, DatasetId, DatasetPolicyId, DatePolicyId,
        Fraction, PerimeterId, PolicyRevisionId, Seconds, UnitCatalogId, UnitId,
    },
    records::RevisionV1,
    time::{DateScope, ReadBasis, SourceValue},
};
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
    share: Fraction
});
// One version of a dataset policy, by the policy's identity and the version.
dto!(PolicyReferenceV1 {
    identity: DatasetPolicyId,
    version: u32
});
// One revision of a date conversion policy, by the policy's identity and the
// revision's version.
dto!(DatePolicyReferenceV1 {
    identity: DatePolicyId,
    version: u32
});
dto!(DatasetDefinitionV1 { id:DatasetId, format_versions:FormatVersionsV1, household_timezone:SourceValue<String>, reporting_currency:UnitId, unit_catalog:UnitCatalogId, ownership_perimeter:Vec<OwnershipV1>, commit_head:CommitSeq, policy_versions:PolicyVersionsV1 });
// Each version has its own ID; `revision` names the policy's identity, the
// version and the revision it replaces. `opening_policy` and
// `withholding_policy` name policy identities.
dto!(DatasetPolicyV1 { id:DatasetPolicyId, revision:RevisionV1<DatasetPolicyId>, policies:PolicyVersionsV1, source_precedence:Vec<ConnectionId>, freshness_seconds:Seconds, opening_policy:DatasetPolicyId, withholding_policy:DatasetPolicyId });
// One owner-adopted, effective-dated revision of a dataset policy family.
// Each changed field is exactly as the request states it; a null field is
// one this revision does not set.
dto!(DatasetPolicyRevisionV1 { id:PolicyRevisionId, policy_id:DatasetPolicyId, version:u32, prior_version:Option<u32>, effective_scope:DateScope, ownership_perimeter:Option<PolicyChangeV1<Vec<OwnershipV1>>>, source_priority:Option<PolicyChangeV1<Vec<ConnectionId>>>, freshness_thresholds:Option<PolicyChangeV1<Vec<FreshnessThresholdV1>>>, timezone:Option<PolicyChangeV1<TimezonePolicyV1>>, reporting_currency:Option<PolicyChangeV1<UnitId>> });
dto!(OwnershipPerimeterV1 { id:PerimeterId, ownership:Vec<OwnershipV1> });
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
    seconds: Seconds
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
