//! The owner's grant to the MCP bridge (CUR-040): the accounts it reads and
//! whether it records organization proposals. A dataset holds one grant at a
//! time, and each version follows the latest.
use crate::{policy::declared_accounts, reconciliation::derived_id};
use currents_types::{
    errors::EngineError,
    policy::{AgentAccessV1, AgentReadsV1, SetAgentAccessV1},
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, NoEffectV1},
    state::DomainState,
};
use std::collections::BTreeSet;

pub struct AgentAccessEngine;

impl AgentAccessEngine {
    /// The grant with the highest version, or none.
    pub fn current(state: &DomainState) -> Option<&AgentAccessV1> {
        (state.records().of::<AgentAccessV1>()).max_by_key(|grant| grant.version)
    }

    /// Records the owner's grant as the version after the latest. Refuses a
    /// `prior_version` other than the latest's, and a read list that names
    /// an account twice or an account the catalog does not declare. The ID
    /// derives from the version, so replay derives it again.
    pub fn set(
        state: &DomainState,
        request: &SetAgentAccessV1,
    ) -> Result<DecisionPlan, EngineError> {
        let latest = Self::current(state).map(|grant| grant.version);
        if request.prior_version != latest {
            return Err(EngineError::refused("prior_version"));
        }
        let version = latest.map_or(Some(1), |latest| latest.checked_add(1));
        let version = version.ok_or_else(|| EngineError::refused("prior_version"))?;
        if let AgentReadsV1::Accounts(accounts) = &request.reads {
            let declared = declared_accounts(state);
            let mut seen = BTreeSet::new();
            if (accounts.iter()).any(|a| !declared.contains(a) || !seen.insert(*a)) {
                return Err(EngineError::refused("reads"));
            }
        }
        let bytes =
            serde_json::to_vec(&version).map_err(|_| EngineError::refused("prior_version"))?;
        let grant = AgentAccessV1 {
            id: derived_id(b"currents/agent-access/v1\0", &bytes)?,
            version,
            prior_version: request.prior_version,
            reads: request.reads.clone(),
            proposals: request.proposals,
        };
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::AgentAccess(grant)],
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Agent access grant".into(),
            }),
        })
    }
}

/// The request a committed grant records.
pub(crate) fn request_of(grant: &AgentAccessV1) -> SetAgentAccessV1 {
    SetAgentAccessV1 {
        prior_version: grant.prior_version,
        reads: grant.reads.clone(),
        proposals: grant.proposals,
    }
}
