//! Dataset definitions and effective-dated dataset policy.
use crate::schema::Schema;
use crate::{
    dto,
    ids::{
        AccountId, AgentAccessId, ComponentId, ConnectionId, DatasetId, DatasetPolicyId,
        DatePolicyId, Fraction, PolicyRevisionId, Seconds, UnitCatalogId, UnitId,
    },
    planning::ForecastCalendarDataV1,
    records::RevisionV1,
    time::{DateScope, ReadBasis, SourceValue},
};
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
// `household_calendar` describes the household zone's TZif bytes from the
// engine's bundled timezone database, which the definition's commit carries.
dto!(DatasetDefinitionV1 { id:DatasetId, household_timezone:SourceValue<String>, household_calendar:ForecastCalendarDataV1, reporting_currency:UnitId, unit_catalog:UnitCatalogId });
// A dataset's setup at a basis: its definition, the identity and latest
// version of its dataset policy and of its date conversion policy, which an
// adoption's `governing_policy` and `date_policy` name, and the reporting
// currency that governs on the basis's effective end day, which valuation
// reads.
dto!(DatasetV1 {
    definition: DatasetDefinitionV1,
    dataset_policy: PolicyReferenceV1,
    date_conversion_policy: DatePolicyReferenceV1,
    reporting_currency: SourceValue<UnitId>
});
// Each version has its own ID; `revision` names the policy's identity, the
// version and the revision it replaces.
dto!(DatasetPolicyV1 { id:DatasetPolicyId, revision:RevisionV1<DatasetPolicyId> });
// One owner-adopted, effective-dated revision of a dataset policy family.
// Each changed field is exactly as the request states it; a null field is
// one this revision does not set.
dto!(DatasetPolicyRevisionV1 { id:PolicyRevisionId, policy_id:DatasetPolicyId, version:u32, prior_version:Option<u32>, effective_scope:DateScope, ownership_perimeter:Option<PolicyChangeV1<Vec<OwnershipV1>>>, source_priority:Option<PolicyChangeV1<Vec<ConnectionId>>>, freshness_thresholds:Option<PolicyChangeV1<Vec<FreshnessThresholdV1>>>, reporting_currency:Option<PolicyChangeV1<UnitId>> });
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
dto!(SetDatasetPolicyV1 { policy_id:DatasetPolicyId, prior_version:Option<u32>, effective_scope:DateScope, ownership_perimeter:Option<PolicyChangeV1<Vec<OwnershipV1>>>, source_priority:Option<PolicyChangeV1<Vec<ConnectionId>>>, freshness_thresholds:Option<PolicyChangeV1<Vec<FreshnessThresholdV1>>>, reporting_currency:Option<PolicyChangeV1<UnitId>> });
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
dto!(GoverningPolicyV1 { ownership_perimeter:PolicySettingV1<Vec<OwnershipV1>>, source_priority:PolicySettingV1<Vec<ConnectionId>>, freshness_thresholds:PolicySettingV1<Vec<FreshnessThresholdV1>>, reporting_currency:PolicySettingV1<UnitId> });
/// The accounts the owner lets the MCP bridge read: none, or the accounts
/// the list names.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum AgentReadsV1 {
    Off,
    Accounts(Vec<AccountId>),
}
impl Schema for AgentReadsV1 {
    fn schema() -> serde_json::Value {
        use crate::schema::{bare, variant};
        serde_json::json!({"oneOf":[bare("Off"), variant("Accounts", Vec::<AccountId>::schema())]})
    }
}
impl crate::walk::Walk for AgentReadsV1 {
    fn walk(&self, walker: &mut dyn crate::walk::Walker) {
        if let Self::Accounts(accounts) = self {
            accounts.walk(walker);
        }
    }
}
// The owner's grant to the MCP bridge: the accounts it reads and whether it
// records organization proposals. A dataset holds one grant at a time; each
// version replaces the one `prior_version` names.
dto!(AgentAccessV1 { id:AgentAccessId, version:u32, prior_version:Option<u32>, reads:AgentReadsV1, proposals:bool });
// The owner's request for the grant after version `prior_version`, or the
// first grant when it is null.
dto!(SetAgentAccessV1 { prior_version:Option<u32>, reads:AgentReadsV1, proposals:bool });
// The owner's setup of a new dataset: its household timezone, an IANA name;
// its reporting currency; the currencies it uses, which include the reporting
// currency; and the IDs of the unit catalog, dataset policy and date
// conversion policy the setup writes.
dto!(DefineDatasetV1 { household_timezone:String, reporting_currency:UnitId, unit_catalog:UnitCatalogId, currencies:Vec<crate::ledger::UnitDefinition>, dataset_policy:DatasetPolicyId, date_conversion_policy:DatePolicyId });
// One more currency, in a new unit catalog of its own.
dto!(DeclareCurrencyV1 {
    unit_catalog: UnitCatalogId,
    unit: crate::ledger::UnitDefinition
});
