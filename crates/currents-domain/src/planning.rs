//! The planning records a client lists (C09): the current revision of each
//! commitment, forecast assumption and scenario, and each saved forecast
//! run's ID and request, one listing and one page at a time under the C09
//! paging rules.
use crate::dependencies::stale;
use crate::history::paged;
use crate::paging::{Listing, Pager};
use currents_types::{
    errors::EngineError,
    planning::{
        CommitmentV1, ForecastAssumptionV1, ForecastRunV1, PlanningListingV1, PlanningPageV1,
        SavedRunV1, ScenarioV1,
    },
    state::{DomainState, Revised},
    time::ReadBasis,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeSet;

pub struct PlanningEngine;

impl PlanningEngine {
    /// One page of what `listing` lists in `state`, starting after `cursor`.
    /// A commitment, assumption or scenario lists its latest revision, and
    /// the listing sorts them by identity. A saved run lists its ID and
    /// request, and the listing sorts runs by ID. Only the vector `listing`
    /// names holds items. A basis other than `state`'s commit is stale, and
    /// a cursor that another basis or listing issued is refused on
    /// `page_cursor`.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        listing: PlanningListingV1,
        cursor: Option<&str>,
    ) -> Result<PlanningPageV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(stale());
        }
        let pager = |listing| Pager::new(listing, basis, &Value::Null);
        let mut page = PlanningPageV1 {
            commitments: vec![],
            assumptions: vec![],
            scenarios: vec![],
            runs: vec![],
            next_cursor: None,
        };
        page.next_cursor = match listing {
            PlanningListingV1::Commitments => {
                let found = current::<CommitmentV1>(state);
                let (items, next) = paged(&pager(Listing::Commitments)?, cursor, found)?;
                page.commitments = items;
                next
            }
            PlanningListingV1::Assumptions => {
                let found = current::<ForecastAssumptionV1>(state);
                let (items, next) = paged(&pager(Listing::Assumptions)?, cursor, found)?;
                page.assumptions = items;
                next
            }
            PlanningListingV1::Scenarios => {
                let found = current::<ScenarioV1>(state);
                let (items, next) = paged(&pager(Listing::Scenarios)?, cursor, found)?;
                page.scenarios = items;
                next
            }
            PlanningListingV1::Runs => {
                let found = (state.records().of::<ForecastRunV1>())
                    .map(|run| {
                        let saved = SavedRunV1 {
                            id: run.id,
                            request: run.request.clone(),
                        };
                        (run.id, saved)
                    })
                    .collect();
                let (items, next) = paged(&pager(Listing::Runs)?, cursor, found)?;
                page.runs = items;
                next
            }
        };
        Ok(page)
    }
}

/// The latest revision of each record of kind `K` in `state`, keyed by its
/// identity.
pub(crate) fn current<K>(state: &DomainState) -> Vec<(K::Id, K)>
where
    K: Revised + Clone,
    K::Id: Ord + Serialize + DeserializeOwned,
{
    let records = state.records();
    let identities: BTreeSet<K::Id> = (records.of::<K>())
        .map(|record| record.revision().identity)
        .collect();
    identities
        .into_iter()
        .filter_map(|identity| Some((identity, records.current(identity)?.clone())))
        .collect()
}
