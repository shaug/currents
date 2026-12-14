//! The directory (C03): the units, account components and party, category
//! and tag definitions a client names before it reads, one page at a time
//! under the C09 paging rules.
use crate::{
    catalog::CatalogEngine,
    paging::{Listing, Pager},
};
use currents_types::{
    errors::EngineError,
    ledger::{AccountComponentV1, UnitCatalogV1},
    organization::OrganizationRecordV1,
    policy::DatasetDefinitionV1,
    queries::{DirectoryComponentV1, DirectoryEntryV1, DirectoryOrganizationV1, DirectoryUnitV1},
    state::DomainState,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

pub struct DirectoryEngine;

/// An entry's sort key: its group (units, then components, then
/// organization definitions) and its ID.
type Key = (u8, Uuid);

impl DirectoryEngine {
    /// One page of the directory of `state`, starting after `cursor`, and
    /// the next page's cursor. A cursor that another listing or commit
    /// issued is refused on `page_cursor`.
    pub fn page(
        state: &DomainState,
        cursor: Option<&str>,
    ) -> Result<(Vec<DirectoryEntryV1>, Option<String>), EngineError> {
        let pager = Pager::at(Listing::Directory, state.through(), &Value::Null)?;
        let after: Option<Key> = pager
            .after(cursor)?
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| EngineError::refused("page_cursor"))?;
        let mut entries = Self::entries(state)?;
        entries.retain(|(key, _)| after.is_none_or(|after| *key > after));
        let (page, next) = pager.page(
            entries,
            |(key, _)| json!(key),
            |(_, entry)| serde_json::to_vec(entry).map_or(usize::MAX, |bytes| bytes.len()),
            |_| true,
        )?;
        Ok((page.into_iter().map(|(_, entry)| entry).collect(), next))
    }

    /// The current version of the unit catalog the dataset names, or 1
    /// before `state` defines the dataset.
    pub fn unit_catalog_version(state: &DomainState) -> u32 {
        let records = state.records();
        (records.of::<DatasetDefinitionV1>().next())
            .and_then(|dataset| records.current(dataset.unit_catalog))
            .map_or(1, |catalog| catalog.revision.version)
    }

    /// Every entry with its key, in key order: each unit once, each
    /// component at its current catalog revision, and each party, category
    /// and tag at its current revision.
    fn entries(state: &DomainState) -> Result<Vec<(Key, DirectoryEntryV1)>, EngineError> {
        let records = state.records();
        let mut units = BTreeMap::new();
        for unit in records.of::<UnitCatalogV1>().flat_map(|c| &c.units) {
            units.entry(unit.id).or_insert_with(|| DirectoryUnitV1 {
                unit_id: unit.id,
                native_code: unit.native_code.clone(),
                exponent: unit.exponent,
                kind: unit.kind,
            });
        }
        let mut entries: Vec<(Key, DirectoryEntryV1)> = units
            .into_iter()
            .map(|(id, unit)| ((0, id.uuid()), DirectoryEntryV1::Unit(unit)))
            .collect();
        for root in records.of::<AccountComponentV1>() {
            let component = match CatalogEngine::latest(state, root.id)? {
                Some(revision) => DirectoryComponentV1 {
                    component_id: root.id,
                    account_id: root.account_id,
                    display_name: revision.catalog.display_name,
                    account_class: revision.catalog.account_class,
                    unit_id: revision.catalog.unit_id,
                    lifecycle: revision.catalog.lifecycle,
                },
                None => DirectoryComponentV1 {
                    component_id: root.id,
                    account_id: root.account_id,
                    display_name: root.display_name.clone(),
                    account_class: root.account_class,
                    unit_id: root.unit_id,
                    lifecycle: root.lifecycle,
                },
            };
            let key = (1, root.id.uuid());
            entries.push((key, DirectoryEntryV1::Component(component)));
        }
        let first_versions =
            (records.of::<OrganizationRecordV1>()).filter(|o| o.revision.prior.is_none());
        for first in first_versions {
            let Some(current) = records.current(first.id) else {
                continue;
            };
            let Some(field) = current.kind.field() else {
                continue;
            };
            let definition = DirectoryOrganizationV1 {
                id: first.id,
                field,
                text: current.text.clone(),
                parent: current.kind.parent(),
            };
            let key = (2, first.id.uuid());
            entries.push((key, DirectoryEntryV1::Organization(definition)));
        }
        entries.sort_by_key(|(key, _)| *key);
        Ok(entries)
    }
}
