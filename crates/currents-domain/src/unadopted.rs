//! The imported rows that no record cites yet (C09), one page at a time
//! under the C09 paging rules, with the IDs an adoption's source binding
//! names.
use crate::dependencies::{self, current_version};
use crate::history::paged;
use crate::paging::{Listing, Pager};
use currents_types::{
    errors::EngineError,
    evidence::ObservationVersionV1,
    ids::{FacetId, ObservationId},
    queries::{UnadoptedPageV1, UnadoptedRowV1},
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::ReadBasis,
};
use serde_json::Value;
use std::collections::BTreeMap;

pub struct UnadoptedEngine;

/// A row's sort key: its observation, then its facet.
type Key = (ObservationId, FacetId);

impl UnadoptedEngine {
    /// One page of the rows of `state` that no record cites, starting after
    /// `cursor`: one row per facet of an observation that is its row's
    /// current version and not a tombstone, when `Records::binding` finds no
    /// record for the facet that still binds it. An adoption that a
    /// correction retired no longer binds its facets, and neither does a
    /// recognition whose legs are all such an adoption's. A reparse adds a parse product with the same
    /// facets, so each row names the facet's parse product with the greatest
    /// ID and holds that product's facet. Rows sort by observation ID, then
    /// facet ID. A basis other than `state`'s commit is stale, and a cursor
    /// that another basis or listing issued is refused on `page_cursor`.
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
        let replaced = crate::correction::replaced_adoptions(state);
        let released = replaced.released_legs(state);
        let binds = |record: &AuthoritativeRecordV1| match record {
            AuthoritativeRecordV1::ActivityAdoption(a) => !replaced.retired.contains(&a.id),
            AuthoritativeRecordV1::Recognition(r) => {
                r.leg_ids.is_empty() || !r.leg_ids.iter().all(|l| released.contains(l))
            }
            _ => true,
        };
        let current = records
            .of::<ObservationVersionV1>()
            .filter(|o| o.tombstone_of.is_none() && current_version(state, o) == o.id);
        // Parse products arrive in ID order, so a later one replaces an
        // earlier one's row for the same facet.
        let mut found: BTreeMap<Key, UnadoptedRowV1> = BTreeMap::new();
        for observation in current {
            for product in records.parse_products(observation.id) {
                for facet in &product.product.facets {
                    if records.binding(facet.lineage_key).any(binds) {
                        continue;
                    }
                    found.insert(
                        (observation.id, facet.lineage_key),
                        UnadoptedRowV1 {
                            observation: observation.id,
                            parse_product: product.id,
                            source: observation.source.clone(),
                            reported_fields: observation.reported_fields.clone(),
                            facet: facet.clone(),
                        },
                    );
                }
            }
        }
        let (rows, next_cursor) = paged(&pager, cursor, found.into_iter().collect())?;
        Ok(UnadoptedPageV1 { rows, next_cursor })
    }
}
