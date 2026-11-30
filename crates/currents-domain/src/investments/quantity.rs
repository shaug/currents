//! Security identity, security units, positions and trades. Source
//! identifiers and explicit local mappings identify a security; a display
//! symbol never does.
use crate::catalog::{CatalogEngine, incomplete, known_time, version};
use crate::lookup::Lookup;
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub struct InvestmentEngine;

const MAX_IDENTIFIERS: usize = 256;

/// The ordinary activity and association routes refuse a security unit;
/// only the investment engine moves quantities.
pub(crate) fn ordinary_unit(unit: &UnitDefinition) -> Result<(), EngineError> {
    if unit.kind == UnitKind::Security {
        Err(EngineError::refused("kind"))
    } else {
        Ok(())
    }
}

fn text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max
}

fn valid_identifier(identifier: &SecuritySourceIdV1) -> bool {
    text(&identifier.source, 128) && text(&identifier.identifier, 1024)
}

/// Every identifier a revision names: its source identifiers, then its
/// mapped identifiers.
fn identifiers(security: &SecurityV1) -> impl Iterator<Item = &SecuritySourceIdV1> {
    security
        .source_identifiers
        .iter()
        .chain(security.local_mappings.iter().map(|m| &m.identifier))
}

fn revisions(state: &DomainState) -> impl Iterator<Item = &SecurityV1> {
    state.records.values().filter_map(|record| match record {
        AuthoritativeRecordV1::Security(security) => Some(security),
        _ => None,
    })
}

/// The root of every declared security.
fn roots(state: &DomainState) -> Vec<SecurityId> {
    revisions(state)
        .filter(|s| s.prior_revision.is_none())
        .map(|s| s.root)
        .collect()
}

/// A revision keeps every identifier and mapping of the revision it replaces.
fn extends(old: &SecurityV1, new: &SecurityV1) -> bool {
    old.source_identifiers
        .iter()
        .all(|i| new.source_identifiers.contains(i))
        && old
            .local_mappings
            .iter()
            .all(|m| new.local_mappings.contains(m))
}

/// A new revision's own terms, and that no other security already holds any
/// of its identifiers.
fn validate(state: &DomainState, security: &SecurityV1) -> Result<(), EngineError> {
    version(security.schema_version)?;
    if state.records.contains_key(&security.id.into()) {
        return Err(EngineError::refused("id").naming(security.id));
    }
    if security.source_identifiers.is_empty()
        || identifiers(security).count() > MAX_IDENTIFIERS
        || !security.source_identifiers.iter().all(valid_identifier)
    {
        return Err(EngineError::refused("source_identifiers"));
    }
    if !security
        .local_mappings
        .iter()
        .all(|m| valid_identifier(&m.identifier) && text(&m.reason, 4096))
    {
        return Err(EngineError::refused("local_mappings"));
    }
    if security
        .display_symbol
        .as_deref()
        .is_some_and(|symbol| !text(symbol, 64))
    {
        return Err(EngineError::refused("display_symbol"));
    }
    let mut named = BTreeSet::new();
    for identifier in identifiers(security) {
        if !named.insert((identifier.source.as_str(), identifier.identifier.as_str())) {
            return Err(EngineError::refused("source_identifiers"));
        }
    }
    for root in roots(state) {
        if root == security.root {
            continue;
        }
        let other = InvestmentEngine::current(state, root)?;
        if identifiers(&other).any(|i| named.contains(&(i.source.as_str(), i.identifier.as_str())))
        {
            return Err(EngineError::refused("source_identifiers").naming(other.id));
        }
    }
    Ok(())
}

/// The root of the security whose unit is `unit`.
pub(crate) fn security_of(state: &DomainState, unit: UnitId) -> Result<SecurityId, EngineError> {
    let mut found = None;
    for root in roots(state) {
        if InvestmentEngine::current(state, root)?.unit_id == unit {
            if found.is_some() {
                return Err(EngineError::refused("unit_id").naming(root));
            }
            found = Some(root);
        }
    }
    found.ok_or_else(incomplete)
}

/// The one component of `account` and its current catalog revision.
pub(crate) fn account(
    state: &DomainState,
    account: AccountId,
) -> Result<(AccountComponentV1, AccountCatalogRevisionV1), EngineError> {
    let mut found = state.records.values().filter_map(|record| match record {
        AuthoritativeRecordV1::AccountComponent(c) if c.account_id == account => Some(c),
        _ => None,
    });
    let component = found.next().ok_or_else(incomplete)?;
    if let Some(second) = found.next() {
        return Err(EngineError::refused("account_id").naming(second.id));
    }
    let current = CatalogEngine::current(state, component.id)?;
    Ok((component.clone(), current))
}

/// The declaration replay derives again for `security`, the first revision
/// of a security: the one unit catalog in `next` that declares its unit.
pub(crate) fn declaration_in(
    next: &DomainState,
    security: &SecurityV1,
) -> Result<SecurityDeclarationV1, EngineError> {
    let mut found = next.records.values().filter_map(|record| match record {
        AuthoritativeRecordV1::UnitCatalog(catalog) => catalog
            .units
            .iter()
            .find(|unit| unit.id == security.unit_id)
            .map(|unit| (catalog.id, unit)),
        _ => None,
    });
    let (unit_catalog, unit) = found.next().ok_or_else(incomplete)?;
    if let Some((second, _)) = found.next() {
        return Err(EngineError::refused("unit_id").naming(second));
    }
    Ok(SecurityDeclarationV1 {
        security: security.clone(),
        unit: unit.clone(),
        unit_catalog,
    })
}

impl InvestmentEngine {
    /// Declare a new security and its own security unit. The plan is
    /// metadata only, so it commits before any financial preview that uses
    /// the unit.
    pub fn declare_security(
        state: &DomainState,
        request: &SecurityDeclarationV1,
    ) -> Result<DecisionPlan, EngineError> {
        let security = &request.security;
        let unit = &request.unit;
        validate(state, security)?;
        unit.validate()?;
        if security.prior_revision.is_some() {
            return Err(EngineError::refused("security.prior_revision"));
        }
        if security.id != security.root {
            return Err(EngineError::refused("security.id").naming(security.id));
        }
        if unit.kind != UnitKind::Security {
            return Err(EngineError::refused("unit.kind"));
        }
        if security.unit_id != unit.id {
            return Err(EngineError::refused("security.unit_id"));
        }
        if RecordId::from(request.unit_catalog) == security.id.into()
            || state.records.contains_key(&request.unit_catalog.into())
        {
            return Err(EngineError::refused("unit_catalog").naming(request.unit_catalog));
        }
        for record in state.records.values() {
            if let AuthoritativeRecordV1::UnitCatalog(catalog) = record
                && catalog
                    .units
                    .iter()
                    .any(|old| old.id == unit.id || old.native_code == unit.native_code)
            {
                return Err(EngineError::refused("unit").naming(catalog.id));
            }
        }
        Ok(DecisionPlan {
            records: vec![
                AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
                    id: request.unit_catalog,
                    version: 1,
                    units: vec![unit.clone()],
                }),
                AuthoritativeRecordV1::Security(security.clone()),
            ],
            invalidations: vec![],
            accounting: AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
                accounts: vec![],
                units: vec![unit.clone()],
            }),
        })
    }

    /// Replace a security's head with a revision that keeps its unit,
    /// identifiers and mappings, and may add identifiers and mappings.
    pub fn revise_security(
        state: &DomainState,
        security: &SecurityV1,
    ) -> Result<DecisionPlan, EngineError> {
        validate(state, security)?;
        let head = Self::current(state, security.root)?;
        if security.prior_revision != Some(head.id) {
            return Err(EngineError::refused("prior_revision").naming(head.id));
        }
        if security.id == security.root {
            return Err(EngineError::refused("id").naming(security.id));
        }
        if security.unit_id != head.unit_id {
            return Err(EngineError::refused("unit_id").naming(head.id));
        }
        if !extends(&head, security) {
            return Err(EngineError::refused("source_identifiers").naming(head.id));
        }
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::Security(security.clone())],
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Security identity revision only".into(),
            }),
        })
    }

    /// The head of the security whose first revision is `root`. Its chain
    /// cannot fork, change unit or drop an identifier or mapping.
    pub fn current(state: &DomainState, root: SecurityId) -> Result<SecurityV1, EngineError> {
        let chain: Vec<&SecurityV1> = revisions(state).filter(|s| s.root == root).collect();
        let mut head: Option<&SecurityV1> = None;
        let mut seen = BTreeSet::new();
        loop {
            let prior = head.map(|s| s.id);
            let mut next = chain.iter().filter(|s| s.prior_revision == prior);
            let Some(revision) = next.next() else {
                break;
            };
            if next.next().is_some()
                || !seen.insert(revision.id)
                || prior.is_none() != (revision.id == root)
            {
                return Err(EngineError::refused("prior_revision").naming(revision.id));
            }
            if head.is_some_and(|old| old.unit_id != revision.unit_id) {
                return Err(EngineError::refused("unit_id").naming(revision.id));
            }
            if head.is_some_and(|old| !extends(old, revision)) {
                return Err(EngineError::refused("source_identifiers").naming(revision.id));
            }
            version(revision.schema_version)?;
            head = Some(revision);
        }
        if seen.len() != chain.len() {
            return Err(EngineError::refused("root").naming(root));
        }
        head.map(|s| (*s).clone()).ok_or_else(incomplete)
    }

    /// The security a source identifier names, by its source identifiers or
    /// an explicit local mapping. A display symbol resolves nothing.
    pub fn resolve(
        state: &DomainState,
        identifier: &SecuritySourceIdV1,
    ) -> Result<Option<SecurityV1>, EngineError> {
        let mut found = None;
        for root in roots(state) {
            let head = Self::current(state, root)?;
            if identifiers(&head).any(|i| i == identifier) {
                if found.is_some() {
                    return Err(EngineError::refused("identifier").naming(head.id));
                }
                found = Some(head);
            }
        }
        Ok(found)
    }

    /// Link one security to the external account that holds its quantity,
    /// in its unit, and to one carrying-amount control account. Each account
    /// belongs to at most one position.
    pub fn declare_position(
        state: &DomainState,
        position: &PositionV1,
    ) -> Result<DecisionPlan, EngineError> {
        version(position.schema_version)?;
        if state.records.contains_key(&position.id.into()) {
            return Err(EngineError::refused("id").naming(position.id));
        }
        if position.quantity_account == position.carrying_account {
            return Err(EngineError::refused("carrying_account"));
        }
        let security = Self::current(state, position.security)?;
        let (quantity, quantity_catalog) = account(state, position.quantity_account)?;
        let (carrying, carrying_catalog) = account(state, position.carrying_account)?;
        let carrying_unit = crate::catalog::unit(state, carrying.unit_id)?;
        if quantity.unit_id != security.unit_id
            || quantity_catalog.origin != AccountOriginV1::External
        {
            return Err(EngineError::refused("quantity_account"));
        }
        if carrying_unit.kind != UnitKind::Currency
            || !matches!(carrying_catalog.origin, AccountOriginV1::Internal(control)
                if control.role == ControlRoleV1::InvestmentCarrying)
        {
            return Err(EngineError::refused("carrying_account"));
        }
        for record in state.records.values() {
            if let AuthoritativeRecordV1::Position(other) = record {
                if other.quantity_account == position.quantity_account {
                    return Err(EngineError::refused("quantity_account").naming(other.id));
                }
                if other.carrying_account == position.carrying_account {
                    return Err(EngineError::refused("carrying_account").naming(other.id));
                }
            }
        }
        Ok(DecisionPlan {
            records: vec![AuthoritativeRecordV1::Position(position.clone())],
            invalidations: vec![],
            accounting: AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Position metadata only".into(),
            }),
        })
    }
}

/// The quantity a supported opening of a position's quantity account posts
/// on its cutoff. The opening records no purchase, so the cohort's cost and
/// acquisition date are unknown. A read result, not a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpeningCohortV1 {
    pub recognition: RecognitionId,
    pub cutoff: Date,
    pub quantity: Amount,
    pub cost: SourceValue<Amount>,
    pub acquired: SourceValue<Date>,
}

/// One transfer leg that moves a position's quantity account in or out: a
/// recognition of a current transfer family. Its cost is unknown here; the
/// carrying amount moves only when the owner adopts a lot transfer, and
/// `BasisEngine::lots` reads the moved lots' cost. A read result, not a
/// record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionTransferV1 {
    /// The transfer family's root.
    pub family: AssociationId,
    pub recognition: RecognitionId,
    pub effective: Date,
    /// Positive when the shares arrive, negative when they leave.
    pub quantity: Amount,
    pub cost: SourceValue<Amount>,
}

/// What one position holds through a date: its recognized quantity and
/// carrying amount, its opening cohort, the trades by then whose quantity
/// or cash side is missing, the transfers in and out by then, the latest
/// snapshot quantity, any current absence assertion, the unmapped positions
/// of the latest snapshot that covers it, the security's quantity basis and
/// its unresolved corporate actions. A snapshot never changes the recognized
/// quantity. A read result, not a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionHoldingsV1 {
    pub position: PositionId,
    pub through: Date,
    pub quantity: Amount,
    pub carrying: Amount,
    /// The live opening of the quantity account, when its cutoff is by
    /// `through`.
    pub opening: Option<OpeningCohortV1>,
    pub missing_quantity: Vec<TradeId>,
    pub missing_cash: Vec<TradeId>,
    /// In date order.
    pub transfers: Vec<PositionTransferV1>,
    pub snapshot: Option<super::holdings::SnapshotQuantityV1>,
    pub absence: Option<super::holdings::SnapshotAbsenceV1>,
    pub unmapped: Option<super::holdings::SnapshotUnmappedV1>,
    /// The security's quantity basis on `through`.
    pub basis: u32,
    /// Each unsupported corporate action on the security effective by then.
    pub unresolved: Vec<CorporateActionId>,
}

/// What the recognitions not reversed post to `account`, in `unit`, on or
/// before `through`.
pub(crate) fn posted(
    state: &DomainState,
    account: AccountId,
    unit: UnitId,
    through: Date,
) -> Result<Amount, EngineError> {
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let mut total = Amount::new(0, 0, unit)?;
    for (id, entries) in &index.recognitions {
        if index.reversed.contains(id) {
            continue;
        }
        for posting in entries.iter().flat_map(|e| &e.postings) {
            let posting = &posting.original;
            if posting.account_id == account && day(&posting.effective)? <= through {
                total = total.checked_add(&posting.amount)?;
            }
        }
    }
    total.normalized()
}

/// Each recognition not reversed that posts to `account` on or before
/// `through`.
pub(crate) fn posting(
    state: &DomainState,
    account: AccountId,
    through: Date,
) -> Result<BTreeSet<RecordId>, EngineError> {
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let mut found = BTreeSet::new();
    for (id, entries) in &index.recognitions {
        if index.reversed.contains(id) {
            continue;
        }
        for posting in entries.iter().flat_map(|e| &e.postings) {
            let posting = &posting.original;
            if posting.account_id == account && day(&posting.effective)? <= through {
                found.insert((*id).into());
            }
        }
    }
    Ok(found)
}

/// Whether `recognition` posts a security quantity. Until CUR-022 (#31)
/// defines how a trade's quantity is corrected, corrections and segment
/// replacements refuse such a recognition.
pub(crate) fn holds_quantity(
    state: &DomainState,
    recognition: &RecognitionV1,
) -> Result<bool, EngineError> {
    for posting in &recognition.postings {
        if crate::catalog::unit(state, posting.amount.unit_id)?.kind == UnitKind::Security {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The prefix a segment replacement plans its backfilled trades against.
/// `retired`, the opening adoption it replaces, no longer has an opening: its
/// cutoff stops bounding trades and its inclusion map stops owning facts.
/// Every other opening still bounds them, and each trade is otherwise
/// planned as `InvestmentEngine::recognize` plans a new one.
pub(crate) fn released(state: &DomainState, retired: AdoptionId) -> DomainState {
    let mut released = state.clone();
    if let Some(AuthoritativeRecordV1::ActivityAdoption(adoption)) =
        released.records.get_mut(&retired.into())
    {
        adoption.opening = None;
    }
    released
}

/// Where an investment posting goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Slot {
    /// The cash leg's external account.
    Cash,
    /// The position's carrying-amount account.
    Carrying,
    /// A fee expense account.
    Fee,
    /// A disposal-clearing account.
    Disposal,
    /// The position's quantity account.
    Quantity,
    /// A quantity-control account.
    QuantityControl,
}

/// The amount and dates each slot must post.
pub(crate) type Expected<'a> = BTreeMap<Slot, (Amount, &'a TemporalValue, &'a TemporalValue)>;

/// A side's leg when it is known; refused unless known or missing.
fn side<'a>(
    field: &'static str,
    value: &'a SourceValue<AdoptedLegV1>,
) -> Result<Option<&'a AdoptedLegV1>, EngineError> {
    match value {
        SourceValue::Known(leg) => Ok(Some(leg)),
        SourceValue::Missing => Ok(None),
        _ => Err(EngineError::refused(field)),
    }
}

/// The unit of `amount`, which must fit the unit's exponent. The engine
/// never rounds.
pub(crate) fn exact(lookup: &Lookup, amount: &Amount) -> Result<UnitDefinition, EngineError> {
    let unit = lookup.unit(amount.unit_id)?;
    amount.checked_rescale(unit.exponent)?;
    Ok(unit)
}

/// Whether an adoption, an opening's inclusion map, a recognition or the
/// current revision of an association family already binds the fact
/// `(root, facet)`.
fn owned(lookup: &Lookup, fact: (ObservationId, FacetId)) -> Result<bool, EngineError> {
    // A transfer family owns each source line it matched to a leg (#142).
    for head in crate::associations::current_heads(lookup.state)?.values() {
        for edge in &head.allocations {
            if edge.source.facet == fact.1 && lookup.root(edge.source.observation)?.0 == fact.0 {
                return Ok(true);
            }
        }
    }
    bound(lookup, fact)
}

/// Whether an adoption, an opening's inclusion map or a recognition already
/// binds the fact `(root, facet)`.
pub(crate) fn bound(lookup: &Lookup, fact: (ObservationId, FacetId)) -> Result<bool, EngineError> {
    let binds = |observation: ObservationId, facet: FacetId| -> Result<bool, EngineError> {
        Ok(facet == fact.1 && lookup.root(observation)?.0 == fact.0)
    };
    for record in lookup.state.records.values() {
        match record {
            AuthoritativeRecordV1::ActivityAdoption(a) => {
                let opening = a.opening.iter().flat_map(|o| &o.included_activity);
                for source in a.facets.iter().map(|f| &f.source).chain(opening) {
                    if binds(source.observation, source.facet)? {
                        return Ok(true);
                    }
                }
            }
            AuthoritativeRecordV1::Recognition(r) => {
                for allocation in &r.evidence_allocations {
                    if binds(allocation.observation, allocation.facet)? {
                        return Ok(true);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(false)
}

/// Check one known leg: it belongs to `event`, carries `interpretation`,
/// moves an open external account in a unit of `kind` by exactly its one
/// movement source, and binds a fact nothing else binds. Returns that fact.
pub(crate) fn known_leg(
    lookup: &Lookup,
    event: EventId,
    interpretation: &InterpretationV1,
    item: &AdoptedLegV1,
    kind: UnitKind,
) -> Result<(ObservationId, FacetId), EngineError> {
    let leg = &item.leg;
    let [source] = item.sources.as_slice() else {
        return Err(EngineError::refused("sources"));
    };
    let allocation = EvidenceAllocationV1 {
        observation: source.observation,
        facet: source.facet,
        amount: source.amount,
    };
    if leg.event_id != event {
        return Err(EngineError::refused("leg.event_id").naming(leg.id));
    }
    if leg.unresolved_residual != SourceValue::Absent {
        return Err(EngineError::refused("leg.unresolved_residual").naming(leg.id));
    }
    if leg.interpretation != SourceValue::Known(interpretation.clone()) {
        return Err(EngineError::refused("leg.interpretation").naming(leg.id));
    }
    if leg.allocations != [allocation] {
        return Err(EngineError::refused("leg.allocations").naming(leg.id));
    }
    if leg.movement.coefficient == 0 || leg.movement.normalized()? != source.amount.normalized()? {
        return Err(EngineError::refused("leg.movement").naming(leg.id));
    }
    if !known_time(&leg.effective) {
        return Err(EngineError::refused("leg.effective").naming(leg.id));
    }
    if !known_time(&leg.posting) {
        return Err(EngineError::refused("leg.posting").naming(leg.id));
    }
    let unit = exact(lookup, &leg.movement)?;
    let (component, catalog) = account(lookup.state, leg.account_id)?;
    if unit.kind != kind {
        return Err(EngineError::refused("leg.movement").naming(leg.id));
    }
    if component.unit_id != unit.id
        || catalog.origin != AccountOriginV1::External
        || catalog.catalog.lifecycle != Lifecycle::Open
    {
        return Err(EngineError::refused("leg.account_id").naming(leg.id));
    }
    let (fact, _) = crate::recognition::facet_of(lookup, source, true)?;
    if lookup.root(source.observation)?.1 != ObservationKind::Movement {
        return Err(EngineError::refused("sources").naming(source.observation));
    }
    if owned(lookup, fact)? {
        return Err(EngineError {
            class: ErrorClass::DuplicateRecognition,
            ..EngineError::refused("sources").naming(source.observation)
        });
    }
    Ok(fact)
}

/// The slot a posting to `account` fills.
fn slot(
    state: &DomainState,
    position: &PositionV1,
    cash: Option<&AdoptedLegV1>,
    account_id: AccountId,
) -> Result<Slot, EngineError> {
    if cash.is_some_and(|c| c.leg.account_id == account_id) {
        return Ok(Slot::Cash);
    }
    if account_id == position.carrying_account {
        return Ok(Slot::Carrying);
    }
    if account_id == position.quantity_account {
        return Ok(Slot::Quantity);
    }
    match account(state, account_id)?.1.origin {
        AccountOriginV1::Internal(control) => match control.role {
            ControlRoleV1::ExpenseFlow => Ok(Slot::Fee),
            ControlRoleV1::DisposalClearing => Ok(Slot::Disposal),
            ControlRoleV1::QuantityControl => Ok(Slot::QuantityControl),
            _ => Err(EngineError::refused("postings")),
        },
        AccountOriginV1::External => Err(EngineError::refused("postings")),
    }
}

/// The postings each known side requires. A buy's cash moves to the
/// carrying amount, fee included. A sale's gross proceeds go to disposal
/// clearing and its fee to expense once. A quantity moves against quantity
/// control.
fn expected<'a>(
    request: &'a TradeRequestV1,
    cash: Option<&'a AdoptedLegV1>,
    quantity: Option<&'a AdoptedLegV1>,
) -> Result<Expected<'a>, EngineError> {
    let buy = request.side == TradeSideV1::Buy;
    let fee = request.fee;
    if fee.coefficient < 0 || (cash.is_none() && fee.coefficient != 0) {
        return Err(EngineError::refused("fee"));
    }
    let mut expected = Expected::new();
    if let Some(cash) = cash {
        let leg = &cash.leg;
        let dates = (&leg.effective, &leg.posting);
        let movement = leg.movement;
        let gross = movement.checked_add(&fee)?;
        if buy {
            // The cost, the cash paid less the fee, is positive.
            if movement.coefficient >= 0 || gross.coefficient >= 0 {
                return Err(EngineError::refused("cash"));
            }
            expected.insert(Slot::Carrying, (movement.checked_neg()?, dates.0, dates.1));
        } else {
            if movement.coefficient <= 0 {
                return Err(EngineError::refused("cash"));
            }
            if fee.coefficient != 0 {
                expected.insert(Slot::Fee, (fee, dates.0, dates.1));
            }
            expected.insert(Slot::Disposal, (gross.checked_neg()?, dates.0, dates.1));
        }
        expected.insert(Slot::Cash, (movement, dates.0, dates.1));
    }
    if let Some(quantity) = quantity {
        let leg = &quantity.leg;
        let movement = leg.movement;
        if (movement.coefficient > 0) != buy {
            return Err(EngineError::refused("quantity"));
        }
        expected.insert(Slot::Quantity, (movement, &leg.effective, &leg.posting));
        expected.insert(
            Slot::QuantityControl,
            (movement.checked_neg()?, &leg.effective, &leg.posting),
        );
    }
    Ok(expected)
}

/// Whether `id` is new to the plan's `ids` and names no record of `state`,
/// adding it to `ids`. Identities of every kind share one UUID space.
pub(crate) fn fresh_id(state: &DomainState, ids: &mut BTreeSet<Uuid>, id: Uuid) -> bool {
    ids.insert(id) && !state.names_record(id)
}

/// The civil day of `value`; an instant or unknown time has none here.
pub(crate) fn day(value: &TemporalValue) -> Result<Date, EngineError> {
    match value {
        TemporalValue::Date { civil, .. } => Ok(*civil),
        _ => Err(incomplete()),
    }
}

/// The recognition `terms` posts for `position`, as `slotted_entry` checks
/// it against the position's slots. `cash`, among `legs`, is the leg whose
/// account is the cash slot.
pub(crate) fn entry(
    lookup: &Lookup,
    position: &PositionV1,
    cash: Option<&AdoptedLegV1>,
    legs: &[&AdoptedLegV1],
    terms: &RecognitionTermsV1,
    required: &Expected,
    ids: &mut BTreeSet<Uuid>,
) -> Result<RecognitionV1, EngineError> {
    let slot = |account_id| slot(lookup.state, position, cash, account_id);
    slotted_entry(lookup, slot, legs, terms, required, ids)
}

/// The recognition `terms` posts, whose postings must fill exactly the
/// `required` slots, each once; `slot` names the slot a posting to an
/// account fills. `legs` are the known legs it recognizes. `ids` holds the
/// identities the caller's plan already uses, of every kind, which share one
/// UUID space; the recognition, its lineage and each posting must be new to
/// it and to the state. Each unit balances
/// on its own; a posting in another unit than its account's, beyond its
/// unit's exponent, to a closed account or at or before a supported
/// opening's cutoff is refused.
pub(crate) fn slotted_entry<K: Copy + Ord>(
    lookup: &Lookup,
    slot: impl Fn(AccountId) -> Result<K, EngineError>,
    legs: &[&AdoptedLegV1],
    terms: &RecognitionTermsV1,
    required: &BTreeMap<K, (Amount, &TemporalValue, &TemporalValue)>,
    ids: &mut BTreeSet<Uuid>,
) -> Result<RecognitionV1, EngineError> {
    let state = lookup.state;
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    if index.prefix.through != state.through || !index.calendar_declared {
        return Err(incomplete());
    }
    let dates = index
        .date_policies
        .get(&(terms.date_policy.id, terms.date_policy.version))
        .ok_or_else(incomplete)?;
    if dates.id != terms.date_policy.id
        || dates.version != terms.date_policy.version
        || !known_time(&terms.bookkeeping_date)
    {
        return Err(incomplete());
    }
    if terms.unresolved_account.is_some() {
        return Err(EngineError::refused("unresolved_account"));
    }
    if terms.opening.is_some() {
        return Err(EngineError::refused("opening"));
    }
    // Every identity is new, and no other recognition holds the lineage or
    // a posting ID.
    let fresh = [
        ("lineage", terms.lineage.uuid()),
        ("recognition_id", terms.recognition_id.uuid()),
    ]
    .into_iter()
    .chain(terms.postings.iter().map(|p| ("postings", p.id.uuid())));
    for (field, id) in fresh {
        if !fresh_id(state, ids, id) {
            return Err(EngineError::refused(field));
        }
    }
    let taken = lookup.recognitions().iter().any(|r| {
        r.lineage == terms.lineage || r.postings.iter().any(|p| ids.contains(&p.id.uuid()))
    }) || index.recognitions.contains_key(&terms.recognition_id)
        || index.recognitions.values().flatten().any(|entry| {
            entry
                .postings
                .iter()
                .any(|p| ids.contains(&p.original.id.uuid()))
        });
    if taken {
        return Err(EngineError::refused("recognition_id").naming(terms.recognition_id));
    }

    // Each posting is in its account's unit and fills one slot once; the
    // slots are exactly those required.
    let mut sums = BTreeMap::<UnitId, Amount>::new();
    let mut actual = BTreeMap::new();
    for posting in &terms.postings {
        let (component, catalog) = account(state, posting.account_id)?;
        let mapping = index
            .accounts
            .get(&posting.account_id)
            .ok_or_else(incomplete)?;
        if posting.amount.coefficient == 0
            || posting.amount.unit_id != component.unit_id
            || mapping.unit_id != component.unit_id
            || catalog.catalog.lifecycle != Lifecycle::Open
            || !known_time(&posting.effective)
            || !known_time(&posting.posting)
        {
            return Err(EngineError::refused("postings"));
        }
        exact(lookup, &posting.amount)?;
        let sum = sums.entry(posting.amount.unit_id).or_insert(Amount::new(
            0,
            0,
            posting.amount.unit_id,
        )?);
        *sum = sum.checked_add(&posting.amount)?;
        let at = slot(posting.account_id)?;
        let filled = (
            posting.amount.normalized()?,
            &posting.effective,
            &posting.posting,
        );
        if actual.insert(at, filled).is_some() {
            return Err(EngineError::refused("postings"));
        }
    }
    if sums.values().any(|sum| sum.coefficient != 0) {
        return Err(EngineError {
            class: ErrorClass::Unbalanced,
            ..EngineError::refused("postings")
        });
    }
    let mut normal = BTreeMap::new();
    for (slot, (amount, effective, posting)) in required {
        normal.insert(*slot, (amount.normalized()?, *effective, *posting));
    }
    if actual != normal {
        return Err(EngineError::refused("postings"));
    }
    // Activity at or before a supported opening is already in it.
    crate::segments::movement_boundary(
        state,
        terms
            .postings
            .iter()
            .map(|p| (p.account_id, &p.effective))
            .chain(legs.iter().map(|l| (l.leg.account_id, &l.leg.effective))),
    )?;

    let days: Vec<Date> = terms
        .postings
        .iter()
        .filter_map(|p| day(&p.effective).ok())
        .collect();
    Ok(RecognitionV1 {
        id: terms.recognition_id,
        lineage: terms.lineage,
        postings: terms.postings.clone(),
        kind: RecognitionKind::Activity,
        evidence_allocations: legs
            .iter()
            .flat_map(|l| l.leg.allocations.clone())
            .collect(),
        leg_ids: legs.iter().map(|l| l.leg.id).collect(),
        scope: DateScope {
            start: days.iter().min().copied(),
            end: days.iter().max().copied(),
            basis: DateBasis::Effective,
        },
        bookkeeping_date: terms.bookkeeping_date.clone(),
        date_policy: terms.date_policy.clone(),
    })
}

/// Check an owner's interpretation: an owner decision with a reason, whose
/// evidence is retained source evidence.
pub(crate) fn owner_interpretation(
    state: &DomainState,
    interpretation: &InterpretationV1,
) -> Result<(), EngineError> {
    if interpretation.authority != AuthorityKind::Owner {
        return Err(EngineError::refused("authority"));
    }
    if interpretation.kind != DecisionKind::Interpretation {
        return Err(EngineError::refused("kind"));
    }
    if interpretation.reason.trim().is_empty() || interpretation.reason.len() > 4096 {
        return Err(EngineError::refused("reason"));
    }
    for id in &interpretation.evidence {
        if !matches!(
            state.records.get(id),
            Some(
                AuthoritativeRecordV1::ObservationVersion(_)
                    | AuthoritativeRecordV1::ImportReceipt(_)
                    | AuthoritativeRecordV1::AddressedParseProduct(_)
            )
        ) {
            return Err(incomplete());
        }
    }
    Ok(())
}

impl InvestmentEngine {
    /// Plan a buy or sale of a position's security. The known sides post in
    /// one recognition, so they freeze as one native entry and commit
    /// together. A missing side posts nothing and stays explicit in the
    /// trade record. Each unit balances on its own; the engine refuses a
    /// posting in another unit than its account's, an amount beyond its
    /// unit's exponent, a request with neither side known and a quantity
    /// dated before the security's latest split.
    pub fn recognize(
        state: &DomainState,
        request: &TradeRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        let lookup = Lookup::new(state);
        version(request.schema_version)?;
        let Some(AuthoritativeRecordV1::Position(position)) =
            state.records.get(&request.position.into())
        else {
            return Err(incomplete());
        };
        let security = Self::current(state, position.security)?;
        let (carrying, _) = account(state, position.carrying_account)?;
        let policy = state
            .dataset_policies
            .get(&(
                request.governing_policy.id,
                request.governing_policy.version,
            ))
            .ok_or_else(incomplete)?;
        if policy.id != request.governing_policy.id
            || policy.version != request.governing_policy.version
        {
            return Err(incomplete());
        }
        let interpretation = &request.interpretation;
        owner_interpretation(state, interpretation)?;
        if request.event.interpretation != SourceValue::Known(interpretation.clone()) {
            return Err(EngineError::refused("event.interpretation"));
        }

        let cash = side("cash", &request.cash)?;
        let quantity = side("quantity", &request.quantity)?;
        let known: Vec<&AdoptedLegV1> = cash.iter().chain(&quantity).copied().collect();
        if known.is_empty() {
            return Err(EngineError::refused("cash"));
        }
        if request.event.legs != known.iter().map(|l| l.leg.id).collect::<Vec<_>>() {
            return Err(EngineError::refused("event.legs"));
        }
        let event = request.event.id;
        let mut facts = BTreeSet::new();
        if let Some(cash) = cash {
            let fact = known_leg(&lookup, event, interpretation, cash, UnitKind::Currency)?;
            if cash.leg.movement.unit_id != carrying.unit_id || !facts.insert(fact) {
                return Err(EngineError::refused("cash"));
            }
        }
        if let Some(quantity) = quantity {
            let fact = known_leg(&lookup, event, interpretation, quantity, UnitKind::Security)?;
            if quantity.leg.account_id != position.quantity_account
                || quantity.leg.movement.unit_id != security.unit_id
                || !facts.insert(fact)
            {
                return Err(EngineError::refused("quantity"));
            }
            // A quantity on an earlier basis than the security's latest
            // split would change what that split posted.
            super::actions::after_splits(state, position.security, &quantity.leg.effective)?;
        }
        if request.fee.unit_id != carrying.unit_id {
            return Err(EngineError::refused("fee"));
        }
        exact(&lookup, &request.fee)?;

        let mut ids = BTreeSet::new();
        let fresh = [("id", request.id.uuid()), ("event.id", event.uuid())]
            .into_iter()
            .chain(known.iter().map(|l| ("event.legs", l.leg.id.uuid())));
        for (field, id) in fresh {
            if !fresh_id(state, &mut ids, id) {
                return Err(EngineError::refused(field));
            }
        }
        let required = expected(request, cash, quantity)?;
        let recognition = entry(
            &lookup,
            position,
            cash,
            &known,
            &request.terms,
            &required,
            &mut ids,
        )?;
        let bound = |leg: Option<&AdoptedLegV1>| match leg {
            Some(item) => SourceValue::Known(AdoptedFacetV1 {
                leg_id: item.leg.id,
                source: item.sources[0].clone(),
            }),
            None => SourceValue::Missing,
        };
        let trade = TradeV1 {
            id: request.id,
            schema_version: 1,
            position: request.position,
            side: request.side,
            event_id: event,
            cash: bound(cash),
            quantity: bound(quantity),
            fee: request.fee,
            recognition: request.terms.recognition_id,
            interpretation: interpretation.clone(),
            governing_policy: request.governing_policy.clone(),
        };
        let mut records = vec![AuthoritativeRecordV1::FinancialEvent(request.event.clone())];
        records.extend(
            known
                .iter()
                .map(|l| AuthoritativeRecordV1::FinancialLeg(l.leg.clone())),
        );
        records.push(AuthoritativeRecordV1::Trade(trade));
        records.push(AuthoritativeRecordV1::Recognition(recognition.clone()));
        Ok(DecisionPlan {
            records,
            invalidations: vec![],
            accounting: AccountingIntent::Recognitions(vec![recognition]),
        })
    }

    /// What `position` holds through `through`: the quantity and carrying
    /// amount its recognitions not reversed post on or before that day, its
    /// opening cohort, the trades by then whose quantity or cash side is
    /// missing, the transfers in and out by then, and what snapshots as of
    /// that day or earlier report for it.
    pub fn holdings(
        state: &DomainState,
        position: PositionId,
        through: Date,
    ) -> Result<PositionHoldingsV1, EngineError> {
        let index = state.accounting.as_ref().ok_or_else(incomplete)?;
        if index.prefix.through != state.through {
            return Err(incomplete());
        }
        let Some(AuthoritativeRecordV1::Position(p)) = state.records.get(&position.into()) else {
            return Err(incomplete());
        };
        let security = Self::current(state, p.security)?;
        let (carrying, _) = account(state, p.carrying_account)?;
        let quantity = posted(state, p.quantity_account, security.unit_id, through)?;
        let carried = posted(state, p.carrying_account, carrying.unit_id, through)?;
        // The active segment of the quantity account names its live opening.
        let (component, _) = account(state, p.quantity_account)?;
        let mut opening = None;
        if let Some(segment) = crate::segments::active(state, component.id)?
            && !index.reversed.contains(&segment.opening)
        {
            let Some(AuthoritativeRecordV1::Recognition(r)) =
                state.records.get(&segment.opening.into())
            else {
                return Err(incomplete());
            };
            let posted: Vec<&PostingV1> = r
                .postings
                .iter()
                .filter(|posting| posting.account_id == p.quantity_account)
                .collect();
            if let [posting] = posted.as_slice()
                && day(&posting.effective)? <= through
            {
                opening = Some(OpeningCohortV1 {
                    recognition: segment.opening,
                    cutoff: day(&posting.effective)?,
                    quantity: posting.amount.normalized()?,
                    cost: SourceValue::Unknown,
                    acquired: SourceValue::Unknown,
                });
            }
        }
        let mut missing_quantity = Vec::new();
        let mut missing_cash = Vec::new();
        for record in state.records.values() {
            let AuthoritativeRecordV1::Trade(trade) = record else {
                continue;
            };
            if trade.position != position || index.reversed.contains(&trade.recognition) {
                continue;
            }
            let Some(AuthoritativeRecordV1::Recognition(r)) =
                state.records.get(&trade.recognition.into())
            else {
                return Err(incomplete());
            };
            let mut by_then = false;
            for posting in &r.postings {
                by_then |= day(&posting.effective)? <= through;
            }
            if !by_then {
                continue;
            }
            if trade.quantity == SourceValue::Missing {
                missing_quantity.push(trade.id);
            }
            if trade.cash == SourceValue::Missing {
                missing_cash.push(trade.id);
            }
        }
        let mut transfers = Vec::new();
        for head in crate::associations::current_heads(state)?.values() {
            if head.kind != RelationshipKind::Transfer {
                continue;
            }
            for id in &head.recognitions {
                if index.reversed.contains(id) {
                    continue;
                }
                let Some(AuthoritativeRecordV1::Recognition(r)) = state.records.get(&(*id).into())
                else {
                    return Err(incomplete());
                };
                for posting in r
                    .postings
                    .iter()
                    .filter(|q| q.account_id == p.quantity_account)
                {
                    let effective = day(&posting.effective)?;
                    if effective <= through {
                        transfers.push(PositionTransferV1 {
                            family: head.root,
                            recognition: *id,
                            effective,
                            quantity: posting.amount.normalized()?,
                            cost: SourceValue::Unknown,
                        });
                    }
                }
            }
        }
        transfers.sort_by_key(|t| (t.effective, t.family, t.recognition));
        let (snapshot, absence, unmapped) = super::holdings::latest(state, p, through)?;
        Ok(PositionHoldingsV1 {
            position,
            through,
            quantity,
            carrying: carried,
            opening,
            missing_quantity,
            missing_cash,
            transfers,
            snapshot,
            absence,
            unmapped,
            basis: super::actions::basis(state, p.security, through)?,
            unresolved: super::actions::unresolved(state, p.security, through)?,
        })
    }
}
