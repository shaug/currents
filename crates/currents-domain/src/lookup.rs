//! Record lookups that one plan repeats against a single prior prefix.
use crate::catalog::{CatalogEngine, incomplete, unit};
use crate::correction::{ReplacedAdoptions, replaced_adoptions};
use currents_types::*;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

type Memo<K, V> = RefCell<BTreeMap<K, Result<V, EngineError>>>;

/// Each lookup here would otherwise scan every record of `state`. A plan that
/// checks many drafts against the same prefix shares one `Lookup`, so each
/// table is built once instead of once per draft. Tables are built on first
/// use and keep the record map's order, so every answer, error included, is
/// the one the scan would give.
pub(crate) struct Lookup<'a> {
    pub(crate) state: &'a DomainState,
    /// Tables already built for this exact prefix.
    seed: Option<&'a LookupSeed>,
    components: OnceCell<BTreeMap<AccountId, Vec<&'a AccountComponentV1>>>,
    parsed: OnceCell<BTreeMap<ObservationId, Vec<&'a AddressedParseProductV1>>>,
    recognitions: OnceCell<Vec<&'a RecognitionV1>>,
    openings: OnceCell<Vec<&'a ActivityAdoptionV1>>,
    replaced: OnceCell<ReplacedAdoptions>,
    catalogs: Memo<ComponentId, Option<AccountCatalogRevisionV1>>,
    units: Memo<UnitId, UnitDefinition>,
    roots: Memo<ObservationId, (ObservationId, ObservationKind)>,
}

/// The tables of a `Lookup` that change only with record kinds a commit of
/// new evidence, posted adoptions, trades and exchanges never writes, plus
/// the parse products by observation version, which such a commit extends.
/// An audit trail keeps them for the prefix it describes, so each plan and
/// audit of a new adoption reads them instead of scanning every record.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LookupSeed {
    components: BTreeMap<AccountId, Vec<RecordId>>,
    parsed: BTreeMap<ObservationId, BTreeSet<RecordId>>,
    openings: Vec<RecordId>,
    replaced: ReplacedAdoptions,
    catalogs: BTreeMap<ComponentId, Result<Option<AccountCatalogRevisionV1>, EngineError>>,
    units: BTreeMap<UnitId, Result<UnitDefinition, EngineError>>,
}
impl LookupSeed {
    /// Every table, built by the scans `Lookup` makes.
    pub(crate) fn of(state: &DomainState) -> Self {
        let lookup = Lookup::new(state);
        let mut seed = Self {
            replaced: lookup.replaced().clone(),
            openings: lookup
                .openings()
                .iter()
                .map(|a| RecordId::from(a.id))
                .collect(),
            ..Self::default()
        };
        for record in state.records.values() {
            match record {
                AuthoritativeRecordV1::AccountComponent(c) => {
                    seed.components
                        .entry(c.account_id)
                        .or_default()
                        .push(RecordId::from(c.id));
                    seed.catalogs.insert(c.id, lookup.latest(c.id));
                }
                AuthoritativeRecordV1::AddressedParseProduct(p) => {
                    seed.add_product(p);
                }
                AuthoritativeRecordV1::UnitCatalog(catalog) => {
                    for unit in &catalog.units {
                        seed.units.insert(unit.id, lookup.unit(unit.id));
                    }
                }
                _ => {}
            }
        }
        seed
    }
    /// A parse product a commit added.
    pub(crate) fn add_product(&mut self, product: &AddressedParseProductV1) {
        self.parsed
            .entry(product.product.source_version_id)
            .or_default()
            .insert(RecordId::from(product.id));
    }
}

fn memo<K: Ord + Copy, V: Clone>(
    table: &Memo<K, V>,
    key: K,
    compute: impl FnOnce() -> Result<V, EngineError>,
) -> Result<V, EngineError> {
    if let Some(found) = table.borrow().get(&key) {
        return found.clone();
    }
    let found = compute();
    table.borrow_mut().insert(key, found.clone());
    found
}

impl<'a> Lookup<'a> {
    pub(crate) fn new(state: &'a DomainState) -> Self {
        Self {
            state,
            seed: None,
            components: OnceCell::new(),
            parsed: OnceCell::new(),
            recognitions: OnceCell::new(),
            openings: OnceCell::new(),
            replaced: OnceCell::new(),
            catalogs: RefCell::default(),
            units: RefCell::default(),
            roots: RefCell::default(),
        }
    }
    /// A lookup of `state` that reads `seed`, which must hold the tables of
    /// exactly this prefix.
    pub(crate) fn seeded(state: &'a DomainState, seed: &'a LookupSeed) -> Self {
        Self {
            seed: Some(seed),
            ..Self::new(state)
        }
    }
    /// The account's components, in record order.
    pub(crate) fn components(&self, account: AccountId) -> &[&'a AccountComponentV1] {
        let state = self.state;
        self.components
            .get_or_init(|| {
                if let Some(seed) = self.seed {
                    return seed
                        .components
                        .iter()
                        .map(|(account, ids)| {
                            (
                                *account,
                                ids.iter()
                                    .filter_map(|id| match state.records.get(id) {
                                        Some(AuthoritativeRecordV1::AccountComponent(c)) => Some(c),
                                        _ => None,
                                    })
                                    .collect(),
                            )
                        })
                        .collect();
                }
                let mut all = BTreeMap::<_, Vec<_>>::new();
                for record in state.records.values() {
                    if let AuthoritativeRecordV1::AccountComponent(c) = record {
                        all.entry(c.account_id).or_default().push(c);
                    }
                }
                all
            })
            .get(&account)
            .map_or(&[], Vec::as_slice)
    }
    /// The parse products of one observation version, in record order.
    pub(crate) fn parsed(&self, version: ObservationId) -> Vec<&'a AddressedParseProductV1> {
        let state = self.state;
        if let Some(seed) = self.seed {
            return seed
                .parsed
                .get(&version)
                .into_iter()
                .flatten()
                .filter_map(|id| match state.records.get(id) {
                    Some(AuthoritativeRecordV1::AddressedParseProduct(p)) => Some(p),
                    _ => None,
                })
                .collect();
        }
        self.parsed
            .get_or_init(|| {
                let mut all = BTreeMap::<_, Vec<_>>::new();
                for record in state.records.values() {
                    if let AuthoritativeRecordV1::AddressedParseProduct(p) = record {
                        all.entry(p.product.source_version_id).or_default().push(p);
                    }
                }
                all
            })
            .get(&version)
            .cloned()
            .unwrap_or_default()
    }
    /// Every adoption with an opening, in record order.
    pub(crate) fn openings(&self) -> &[&'a ActivityAdoptionV1] {
        let state = self.state;
        self.openings.get_or_init(|| {
            let adoption = |record: Option<&'a AuthoritativeRecordV1>| match record {
                Some(AuthoritativeRecordV1::ActivityAdoption(a)) if a.opening().is_some() => {
                    Some(a)
                }
                _ => None,
            };
            match self.seed {
                Some(seed) => seed
                    .openings
                    .iter()
                    .filter_map(|id| adoption(state.records.get(id)))
                    .collect(),
                None => state
                    .records
                    .values()
                    .filter_map(|r| adoption(Some(r)))
                    .collect(),
            }
        })
    }
    /// Every recognition record, in record order.
    pub(crate) fn recognitions(&self) -> &[&'a RecognitionV1] {
        let state = self.state;
        self.recognitions.get_or_init(|| {
            state
                .records
                .values()
                .filter_map(|r| match r {
                    AuthoritativeRecordV1::Recognition(r) => Some(r),
                    _ => None,
                })
                .collect()
        })
    }
    pub(crate) fn replaced(&self) -> &ReplacedAdoptions {
        self.replaced.get_or_init(|| match self.seed {
            Some(seed) => seed.replaced.clone(),
            None => replaced_adoptions(self.state),
        })
    }
    /// The current catalog revision of `component`. A component with no
    /// revision yet has an incomplete basis.
    pub(crate) fn current(
        &self,
        component: ComponentId,
    ) -> Result<AccountCatalogRevisionV1, EngineError> {
        self.latest(component)?.ok_or_else(incomplete)
    }
    /// The current catalog revision of `component`, or `None` when it has
    /// no revision yet.
    pub(crate) fn latest(
        &self,
        component: ComponentId,
    ) -> Result<Option<AccountCatalogRevisionV1>, EngineError> {
        memo(&self.catalogs, component, || {
            match self.seed.and_then(|seed| seed.catalogs.get(&component)) {
                Some(found) => found.clone(),
                None => CatalogEngine::latest(self.state, component),
            }
        })
    }
    pub(crate) fn unit(&self, id: UnitId) -> Result<UnitDefinition, EngineError> {
        memo(&self.units, id, || {
            match self.seed.and_then(|seed| seed.units.get(&id)) {
                Some(found) => found.clone(),
                None => unit(self.state, id),
            }
        })
    }
    pub(crate) fn root(
        &self,
        id: ObservationId,
    ) -> Result<(ObservationId, ObservationKind), EngineError> {
        memo(&self.roots, id, || {
            crate::recognition::source_root(self.state, id)
        })
    }
}
