//! The imported rows that no record cites yet (C09), one page at a time
//! under the C09 paging rules, with the IDs an adoption's source binding
//! names.
use crate::dependencies::{self, current_version};
use crate::history::paged;
use crate::paging::{Listing, Pager};
use currents_types::{
    errors::EngineError,
    evidence::ObservationVersionV1,
    ids::{FacetId, ObservationId, ParseProductId},
    queries::{UnadoptedPageV1, UnadoptedRowV1},
    state::DomainState,
    time::ReadBasis,
};
use serde_json::Value;

pub struct UnadoptedEngine;

/// A row's sort key: its observation, its facet, then its parse product.
type Key = (ObservationId, FacetId, ParseProductId);

impl UnadoptedEngine {
    /// One page of the rows of `state` that no record cites, starting after
    /// `cursor`: one row per facet of each parse product of an observation
    /// that is its row's current version and not a tombstone, when
    /// `Records::binding` finds no record for the facet. Rows sort by
    /// observation ID, then facet ID, then parse product ID. A basis other
    /// than `state`'s commit is stale, and a cursor that another basis or
    /// listing issued is refused on `page_cursor`.
    pub fn query(
        state: &DomainState,
        basis: &ReadBasis,
        cursor: Option<&str>,
    ) -> Result<UnadoptedPageV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(dependencies::stale());
        }
        let pager = Pager::new(Listing::Unadopted, basis, &Value::Null)?;
        let records = state.records();
        let current = records
            .of::<ObservationVersionV1>()
            .filter(|o| o.tombstone_of.is_none() && current_version(state, o) == o.id);
        let mut found: Vec<(Key, UnadoptedRowV1)> = Vec::new();
        for observation in current {
            for product in records.parse_products(observation.id) {
                for facet in &product.product.facets {
                    if records.binding(facet.lineage_key).next().is_some() {
                        continue;
                    }
                    let key = (observation.id, facet.lineage_key, product.id);
                    found.push((
                        key,
                        UnadoptedRowV1 {
                            observation: observation.id,
                            parse_product: product.id,
                            source: observation.source.clone(),
                            reported_fields: observation.reported_fields.clone(),
                            facet: facet.clone(),
                        },
                    ));
                }
            }
        }
        let (rows, next_cursor) = paged(&pager, cursor, found)?;
        Ok(UnadoptedPageV1 { rows, next_cursor })
    }
}
