//! Explicit evidence adoption and recognition, with no ambient clock or identity generation.
use crate::catalog::{incomplete, journal_sign, known_time, version};
use currents_types::{
    accounting::MAX_POSTINGS,
    amount::Amount,
    associations::AssociationRevisionV1,
    commands::{AccountingIntent, DecisionPlan, NoEffectV1},
    errors::{EngineError, ErrorClass},
    evidence::{EvidenceAllocationV1, ObservationKind},
    ids::{
        AccountId, AdoptionId, FacetId, LegId, LineageId, ObservationId, RecognitionId, RecordId,
        SegmentId, UnitId,
    },
    ledger::{
        AccountComponentV1, AccountingSegmentV1, AuthorityKind, DecisionKind, InterpretationV1,
        Lifecycle, PostingV1, RecognitionKind, RecognitionV1, UnitKind,
    },
    recognition::{
        AccountOriginV1, ActivityAdoptionV1, ActivityKindV1, ActivityRequestV1, ActivityStatusV1,
        AdoptedFacetV1, AdoptedLegV1, ControlRoleV1, PendingExpiryV1, PostedActivityV1,
        PostedAdoptionV1, RecognitionTermsV1, SourceFacetBindingV1,
    },
    records::AuthoritativeRecordV1,
    state::DomainState,
    time::{DateBasis, DateScope, SourceValue, TemporalValue},
};
use std::collections::{BTreeMap, BTreeSet};

pub struct RecognitionEngine;
fn duplicate(field: &'static str) -> EngineError {
    EngineError {
        class: ErrorClass::DuplicateRecognition,
        ..EngineError::refused(field)
    }
}
fn equal(a: Amount, b: Amount) -> Result<bool, EngineError> {
    Ok(a.normalized()? == b.normalized()?)
}
/// One source fact: its observation's first version and its facet.
pub(crate) type Fact = (ObservationId, FacetId);
/// An explicit source revision preserves fact identity. Similar provider strings
/// across independent observations are deliberately not an equivalence relation.
pub(crate) fn fact(
    state: &DomainState,
    source: &SourceFacetBindingV1,
) -> Result<Fact, EngineError> {
    Ok(facet_of(state, source, true)?.0)
}
/// The fact `source` binds and the known amount of its facet version. When
/// `whole` holds, the binding must carry that whole amount.
pub(crate) fn facet_of(
    state: &DomainState,
    source: &SourceFacetBindingV1,
    whole: bool,
) -> Result<(Fact, Amount), EngineError> {
    let Some(product) = state.records().find(source.parse_product) else {
        return Err(incomplete());
    };
    product.validate()?;
    if product.id != source.parse_product || product.product.source_version_id != source.observation
    {
        return Err(EngineError::refused("parse_product").naming(source.parse_product));
    }
    let mut facets = product
        .product
        .facets
        .iter()
        .filter(|f| f.lineage_key == source.facet);
    let facet = facets.next().ok_or_else(incomplete)?;
    if facets.next().is_some()
        || !matches!(
            facet.kind,
            ObservationKind::Movement | ObservationKind::Balance | ObservationKind::Holding
        )
    {
        return Err(EngineError::refused("facet").naming(source.parse_product));
    }
    let SourceValue::Known(value) = facet.amount else {
        return Err(incomplete());
    };
    if whole && !equal(value, source.amount)? {
        return Err(EngineError::refused("amount").naming(source.parse_product));
    }
    let (root, kind) = crate::recognition::source_root(state, source.observation)?;
    if kind != facet.kind {
        return Err(EngineError::refused("observation").naming(source.observation));
    }
    // Delivered C07 admits one stable facet per observation. A reparse or
    // explicit source revision cannot invent a fresh ownership key for the
    // same fact; ambiguous decomposition belongs to a future owner contract.
    let mut current = source.observation;
    loop {
        let mut products = state.records().parse_products(current);
        for product in products.clone() {
            product.validate()?;
            let facets = &product.product.facets;
            if facets.len() != 1 {
                return Err(EngineError::version());
            }
            if facets
                .first()
                .is_none_or(|f| f.lineage_key != source.facet || f.kind != kind)
            {
                return Err(EngineError::refused("facet").naming(current));
            }
        }
        if products.next().is_none() {
            return Err(incomplete());
        }
        let Some(observation) = state.records().find(current) else {
            return Err(incomplete());
        };
        match observation.prior_version {
            Some(prior) => current = prior,
            None => break,
        }
    }
    Ok(((root, source.facet), value))
}
/// Each fact's first binding, its facet version's known amount and the
/// total its bindings carry.
pub(crate) type Portions<'a> = BTreeMap<Fact, (&'a SourceFacetBindingV1, Amount, Amount)>;
/// Total `sources` by the fact each binds. Every binding of one fact must
/// name the same facet version as its first.
pub(crate) fn portions<'a>(
    state: &DomainState,
    sources: impl IntoIterator<Item = &'a SourceFacetBindingV1>,
) -> Result<Portions<'a>, EngineError> {
    let mut portions = Portions::new();
    for source in sources {
        let (key, value) = facet_of(state, source, false)?;
        let zero = Amount::new(0, 0, value.unit_id())?;
        let (first, _, total) = portions.entry(key).or_insert((source, value, zero));
        if (first.observation, first.parse_product) != (source.observation, source.parse_product) {
            return Err(EngineError::refused("parse_product").naming(source.parse_product));
        }
        *total = total.checked_add(&source.amount, "amount")?;
    }
    Ok(portions)
}
/// `later` is `earlier` or one of its explicit source revisions.
pub(crate) fn revises(
    state: &DomainState,
    later: ObservationId,
    earlier: ObservationId,
) -> Result<bool, EngineError> {
    let mut current = later;
    let mut seen = BTreeSet::new();
    while current != earlier {
        let Some(observation) = state.records().find(current) else {
            return Err(incomplete());
        };
        match observation.prior_version {
            Some(prior) if seen.insert(current) => current = prior,
            Some(_) => return Err(EngineError::refused("prior_version").naming(current)),
            None => return Ok(false),
        }
    }
    Ok(true)
}
pub(crate) fn source_root(
    state: &DomainState,
    id: ObservationId,
) -> Result<(ObservationId, ObservationKind), EngineError> {
    let mut current = id;
    let mut seen = BTreeSet::new();
    let mut identity = None;
    let mut kind = None;
    loop {
        if !seen.insert(current) {
            return Err(EngineError::refused("prior_version").naming(current));
        }
        let Some(observation) = state.records().find(current) else {
            return Err(incomplete());
        };
        if observation.id != current
            || observation.tombstone_of.is_some()
            || !matches!(
                observation.semantic_kind,
                ObservationKind::Movement | ObservationKind::Balance | ObservationKind::Holding
            )
            || kind.is_some_and(|k| k != observation.semantic_kind)
            || identity.as_ref().is_some_and(|s| s != &observation.source)
        {
            return Err(EngineError::refused("semantic_kind").naming(current));
        }
        identity = Some(observation.source.clone());
        kind = Some(observation.semantic_kind);
        match observation.prior_version {
            Some(prior) => current = prior,
            None => return Ok((current, observation.semantic_kind)),
        }
    }
}

/// An owner's interpretation decision whose reason holds text, at most
/// 4,096 bytes of it.
pub(crate) fn owner_decision(interpretation: &InterpretationV1) -> bool {
    interpretation.authority == AuthorityKind::Owner
        && interpretation.kind == DecisionKind::Interpretation
        && !interpretation.reason.trim().is_empty()
        && interpretation.reason.len() <= 4096
}
/// Check the owner's interpretation at `field`: an owner decision (see
/// [`owner_decision`]) that cites at most 16,384 records, each retained
/// source evidence: an observation version, an import receipt or a parse
/// product. A refusal names `field`, and the cited record it refuses.
pub(crate) fn owner_interpretation(
    state: &DomainState,
    interpretation: &InterpretationV1,
    field: &'static str,
) -> Result<(), EngineError> {
    if !owner_decision(interpretation) || interpretation.evidence.len() > 16384 {
        return Err(EngineError::refused(field));
    }
    for id in &interpretation.evidence {
        if !matches!(
            state.records().get(id),
            Some(
                AuthoritativeRecordV1::ObservationVersion(_)
                    | AuthoritativeRecordV1::ImportReceipt(_)
                    | AuthoritativeRecordV1::AddressedParseProduct(_)
            )
        ) {
            return Err(EngineError::refused(field).naming(*id));
        }
    }
    Ok(())
}
/// Check `request` and return its facet bindings. A `split` adoption, which
/// replaces the legs of a retired one, may bind portions of one facet
/// version to several legs, and those portions must total its amount.
fn validate(
    state: &DomainState,
    request: &ActivityRequestV1,
    mode: Admission,
    split: bool,
) -> Result<Vec<AdoptedFacetV1>, EngineError> {
    version(request.schema_version)?;
    crate::policy::governing_policy(state, &request.governing_policy).ok_or_else(incomplete)?;
    if request.legs.is_empty() || request.legs.len() > 1024 {
        return Err(EngineError::refused("legs"));
    }
    owner_interpretation(state, &request.interpretation, "interpretation")?;
    if request.event.interpretation != SourceValue::Known(request.interpretation.clone()) {
        return Err(EngineError::refused("event.interpretation"));
    }
    let mut ids = BTreeSet::new();
    for id in [request.adoption_id.into(), request.event.id.into()] {
        if !ids.insert(id) {
            return Err(EngineError::refused("event.id"));
        }
    }
    if request.event.legs != request.legs.iter().map(|l| l.leg.id).collect::<Vec<_>>() {
        return Err(EngineError::refused("event.legs"));
    }
    let mut facts = BTreeSet::new();
    let mut adopted = Vec::new();
    for item in &request.legs {
        let leg = &item.leg;
        if !ids.insert(RecordId::from(leg.id)) {
            return Err(EngineError::refused("legs.leg.id").naming(leg.id));
        }
        if leg.event_id != request.event.id {
            return Err(EngineError::refused("legs.leg.event_id").naming(leg.id));
        }
        if !matches!(leg.unresolved_residual, SourceValue::Absent) {
            return Err(EngineError::refused("legs.leg.unresolved_residual").naming(leg.id));
        }
        if leg.interpretation != SourceValue::Known(request.interpretation.clone()) {
            return Err(EngineError::refused("legs.leg.interpretation").naming(leg.id));
        }
        if item.sources.is_empty() || item.sources.len() > 256 {
            return Err(EngineError::refused("legs.sources").naming(leg.id));
        }
        let component = component(state, leg.account_id)?;
        if component.unit_id != leg.movement.unit_id() {
            return Err(EngineError::refused("legs.leg.movement").naming(leg.id));
        }
        let current = crate::catalog::CatalogEngine::current(state, component.id)?;
        if (mode != Admission::Audit && current.catalog.lifecycle != Lifecycle::Open)
            || current.origin != AccountOriginV1::External
        {
            return Err(EngineError::refused("legs.leg.account_id").naming(component.id));
        }
        let opening = request.opening().is_some();
        let definition = crate::catalog::unit(state, leg.movement.unit_id())?;
        // Only an opening moves a security quantity on this route, and its
        // evidence is a holding a snapshot lists.
        let quantity = opening && definition.kind == UnitKind::Security;
        if !quantity {
            crate::investments::quantity::ordinary_unit(&definition)?;
        }
        leg.movement.checked_rescale(definition.exponent)?;
        if leg.movement.coefficient() == 0 {
            return Err(EngineError::refused("legs.leg.movement").naming(leg.id));
        }
        let expected = item
            .sources
            .iter()
            .map(|s| EvidenceAllocationV1 {
                observation: s.observation,
                facet: s.facet,
                amount: s.amount,
            })
            .collect::<Vec<_>>();
        if leg.allocations != expected {
            return Err(EngineError::refused("legs.leg.allocations").naming(leg.id));
        }
        let expected_kind = match (opening, quantity) {
            (true, true) => ObservationKind::Holding,
            (true, false) => ObservationKind::Balance,
            (false, _) => ObservationKind::Movement,
        };
        for source in &item.sources {
            let Some(product) = state.records().find(source.parse_product) else {
                return Err(incomplete());
            };
            if !product
                .product
                .facets
                .iter()
                .any(|f| f.lineage_key == source.facet && f.kind == expected_kind)
            {
                return Err(EngineError::refused("legs.sources.facet").naming(source.parse_product));
            }
            // An opening's balance evidence is in the source's convention.
            let posted = if opening {
                journal_sign(component.normal_sign, source.amount)?
            } else {
                source.amount
            };
            if !equal(posted, leg.movement)? {
                return Err(duplicate("legs.sources.amount"));
            }
            if split {
                let (key, _) = facet_of(state, source, false)?;
                if !facts.insert((key, Some(leg.id))) {
                    return Err(duplicate("legs.sources"));
                }
            } else if !facts.insert((fact(state, source)?, None)) {
                return Err(duplicate("legs.sources"));
            }
            adopted.push(AdoptedFacetV1 {
                leg_id: leg.id,
                source: source.clone(),
            });
        }
    }
    if split {
        for (_, value, total) in portions(state, adopted.iter().map(|a| &a.source))?.values() {
            if !equal(*value, *total)? {
                return Err(EngineError::refused("legs.sources.amount"));
            }
        }
    }
    Ok(adopted)
}
/// The account's one component.
fn component(state: &DomainState, account: AccountId) -> Result<&AccountComponentV1, EngineError> {
    match crate::catalog::components(state, account).as_slice() {
        [] => Err(incomplete()),
        [c] => Ok(c),
        _ => Err(EngineError::refused("account_id")),
    }
}
/// Which rules a decision meets: those of a new decision, of a segment
/// replacement's draft, or of retained history. A new decision or a draft
/// posts only to open accounts; retained history keeps an account it posted
/// to before the account closed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    /// A new adoption: initial-opening and activity-boundary rules apply.
    Ordinary,
    /// A segment replacement draft. The replacement checks its own window.
    Replacement,
    /// Retained history, re-validated against its own prefix.
    Audit,
}
/// Check the rules every recognition's `terms` meet, whichever engine
/// derives them. The native index is current with a declared calendar, the
/// exact date policy exists and the bookkeeping date is known. It has 2
/// to [`MAX_POSTINGS`] postings, each with its own ID, known dates and a
/// nonzero amount in its account's unit and exponent. Each account is mapped
/// and, unless `mode` audits retained history, open. Each unit balances. A
/// refusal names `paths`: the caller's path to the postings, then to their
/// accounts.
pub(crate) fn entry(
    state: &DomainState,
    terms: &RecognitionTermsV1,
    mode: Admission,
    paths: (&'static str, &'static str),
) -> Result<(), EngineError> {
    let index = state.accounting().ok_or_else(incomplete)?;
    if index.prefix.through != state.through() || !index.calendar_declared {
        return Err(incomplete());
    }
    let policy = index
        .date_policies
        .get(&(terms.date_policy.id, terms.date_policy.version))
        .ok_or_else(incomplete)?;
    if policy.id != terms.date_policy.id
        || policy.version != terms.date_policy.version
        || policy.version == 0
        || !known_time(&terms.bookkeeping_date)
    {
        return Err(incomplete());
    }
    if !(2..=MAX_POSTINGS).contains(&terms.postings.len()) {
        return Err(EngineError::refused(paths.0));
    }
    let mut ids = BTreeSet::new();
    let mut sums = BTreeMap::<UnitId, Amount>::new();
    for posting in &terms.postings {
        if !ids.insert(posting.id)
            || posting.amount.coefficient() == 0
            || !known_time(&posting.effective)
            || !known_time(&posting.posting)
        {
            return Err(EngineError::refused(paths.0));
        }
        let c = component(state, posting.account_id)?;
        let mapping = index
            .accounts
            .get(&posting.account_id)
            .ok_or_else(incomplete)?;
        let unit = crate::catalog::unit(state, posting.amount.unit_id())?;
        if (mode != Admission::Audit
            && crate::catalog::CatalogEngine::current(state, c.id)?
                .catalog
                .lifecycle
                != Lifecycle::Open)
            || c.unit_id != unit.id
            || mapping.account_id != c.account_id
            || mapping.unit_id != c.unit_id
            || mapping.account_class != c.account_class
            || index.units.get(&unit.id) != Some(&unit)
        {
            return Err(EngineError::refused(paths.1));
        }
        posting.amount.checked_rescale(unit.exponent)?;
        let sum = sums.entry(unit.id).or_insert(Amount::new(0, 0, unit.id)?);
        *sum = sum.checked_add(&posting.amount, paths.0)?;
    }
    if sums.values().any(|a| a.coefficient() != 0) {
        return Err(EngineError {
            class: ErrorClass::Unbalanced,
            ..EngineError::refused(paths.0)
        });
    }
    Ok(())
}
fn monetary(
    state: &DomainState,
    request: &ActivityRequestV1,
    mode: Admission,
) -> Result<Option<RecognitionV1>, EngineError> {
    let Some(posted) = request.posted() else {
        return Ok(None);
    };
    let terms = &posted.terms;
    let opening = posted.kind.opening();
    let unresolved_account = posted.kind.unresolved_account();
    match mode {
        Admission::Ordinary => {
            crate::segments::initial(state, request, mode)?;
            crate::segments::activity_boundary(state, request)?;
        }
        Admission::Audit => {
            crate::segments::initial(state, request, mode)?;
        }
        Admission::Replacement => {}
    }
    entry(
        state,
        terms,
        mode,
        ("status.terms.postings", "status.terms.postings.account_id"),
    )?;
    let mut identities = BTreeSet::from([request.adoption_id.uuid(), request.event.id.uuid()]);
    identities.extend(request.event.legs.iter().map(|l| l.uuid()));
    for id in [terms.recognition_id.uuid(), terms.lineage.uuid()] {
        if !identities.insert(id) {
            return Err(EngineError::refused("status.terms.recognition_id"));
        }
    }
    if let Some(opening) = opening
        && !identities.insert(opening.segment_id.uuid())
    {
        return Err(EngineError::refused("status.kind.segment_id"));
    }
    // A quantity opening posts only in its security's unit: the quantity
    // account against quantity control, with no currency amount.
    let quantity = match opening {
        Some(opening) => Some(crate::catalog::unit(state, opening.amount.unit_id())?)
            .filter(|u| u.kind == UnitKind::Security)
            .map(|u| u.id),
        None => None,
    };
    let mut external = BTreeMap::<AccountId, Amount>::new();
    let mut unresolved = false;
    for posting in &terms.postings {
        if !identities.insert(posting.id.uuid()) {
            return Err(EngineError::refused("status.terms.postings.id"));
        }
        let c = component(state, posting.account_id)?;
        let catalog = crate::catalog::CatalogEngine::current(state, c.id)?;
        let u = crate::catalog::unit(state, posting.amount.unit_id())?;
        match quantity {
            Some(unit) if unit != u.id => {
                return Err(EngineError::refused("status.terms.postings.amount"));
            }
            Some(_) => {}
            None => crate::investments::quantity::ordinary_unit(&u)?,
        }
        match catalog.origin {
            AccountOriginV1::External => {
                let sum = external
                    .entry(c.account_id)
                    .or_insert(Amount::new(0, 0, c.unit_id)?);
                *sum = sum.checked_add(&posting.amount, "status.terms.postings.amount")?;
            }
            AccountOriginV1::Internal(control) => match control.role {
                ControlRoleV1::UnresolvedEquity => {
                    if unresolved_account != Some(c.account_id) {
                        return Err(incomplete());
                    }
                    unresolved = true;
                }
                ControlRoleV1::IncomeFlow | ControlRoleV1::ExpenseFlow if opening.is_none() => {}
                ControlRoleV1::IncomeFlow | ControlRoleV1::ExpenseFlow => {
                    return Err(EngineError::refused("status.terms.postings.account_id"));
                }
                ControlRoleV1::OpeningEquity if opening.is_some() => {}
                ControlRoleV1::OpeningEquity => {
                    return Err(EngineError::refused("status.terms.postings.account_id"));
                }
                ControlRoleV1::QuantityControl if quantity.is_some() => {}
                ControlRoleV1::Clearing
                    if opening.is_none() && clearing_allowed(state, terms.recognition_id, mode) => {
                }
                // Complete associations own quantified clearing/payroll terms;
                // enabling catalog roles does not relax the old activity route.
                // The investment engine owns every other quantity posting and
                // every carrying posting, the FX engine every
                // exchange-control posting, and an adopted disposal basis
                // every realized-gain posting.
                ControlRoleV1::Clearing
                | ControlRoleV1::TaxPrepayment
                | ControlRoleV1::QuantityControl
                | ControlRoleV1::InvestmentCarrying
                | ControlRoleV1::DisposalClearing
                | ControlRoleV1::ExchangeControl
                | ControlRoleV1::RealizedGain => {
                    return Err(EngineError::version());
                }
            },
        }
    }
    if unresolved_account.is_some() != unresolved {
        return Err(EngineError::refused("status.kind.unresolved_account"));
    }
    let mut legs = BTreeMap::<AccountId, Amount>::new();
    for item in &request.legs {
        let sum = legs.entry(item.leg.account_id).or_insert(Amount::new(
            0,
            0,
            item.leg.movement.unit_id(),
        )?);
        *sum = sum.checked_add(&item.leg.movement, "legs.leg.movement")?;
    }
    if legs.len() != external.len() {
        return Err(EngineError::refused("legs"));
    }
    for (account, value) in legs {
        if !equal(
            value,
            *external
                .get(&account)
                .ok_or_else(|| EngineError::refused("legs"))?,
        )? {
            return Err(EngineError::refused("legs"));
        }
    }
    let dates = terms
        .postings
        .iter()
        .filter_map(|p| match p.effective {
            TemporalValue::Date { civil, .. } => Some(civil),
            _ => None,
        })
        .collect::<Vec<_>>();
    let scope = DateScope {
        start: dates.iter().min().copied(),
        end: dates.iter().max().copied(),
        basis: DateBasis::Effective,
    };
    Ok(Some(RecognitionV1 {
        id: terms.recognition_id,
        lineage: terms.lineage,
        postings: terms.postings.clone(),
        kind: if opening.is_some() {
            RecognitionKind::Opening
        } else {
            RecognitionKind::Activity
        },
        evidence_allocations: request
            .legs
            .iter()
            .flat_map(|l| l.leg.allocations.clone())
            .collect(),
        leg_ids: request.event.legs.clone(),
        scope,
        bookkeeping_date: terms.bookkeeping_date.clone(),
        date_policy: terms.date_policy.clone(),
    }))
}
/// The recognition that `request` adopts again, by the rules `mode` names:
/// those of a new adoption or those for retained history. A correction uses
/// it to check a new interpretation of legs that are already adopted, so
/// their evidence ownership is not checked again.
pub(crate) fn readopt(
    state: &DomainState,
    request: &ActivityRequestV1,
    mode: Admission,
) -> Result<Option<RecognitionV1>, EngineError> {
    // A leg correction's adoption keeps its split legs.
    let split = crate::correction::replaced_adoptions(state)
        .replacements
        .contains(&request.adoption_id);
    validate(state, request, mode, split)?;
    monetary(state, request, mode)
}
/// The external postings are the legs exactly: one posting per leg, with its
/// account, amount, effective date and posting date.
pub(crate) fn postings_are_legs(
    state: &DomainState,
    legs: &[AdoptedLegV1],
    postings: &[PostingV1],
) -> Result<bool, EngineError> {
    let mut unmatched = Vec::new();
    for item in legs {
        let leg = &item.leg;
        let movement = leg.movement.normalized()?;
        unmatched.push((leg.account_id, movement, &leg.effective, &leg.posting));
    }
    for posting in postings {
        let c = component(state, posting.account_id)?;
        if crate::catalog::CatalogEngine::current(state, c.id)?.origin != AccountOriginV1::External
        {
            continue;
        }
        let amount = posting.amount.normalized()?;
        let key = (
            posting.account_id,
            amount,
            &posting.effective,
            &posting.posting,
        );
        let Some(at) = unmatched.iter().position(|leg| *leg == key) else {
            return Ok(false);
        };
        unmatched.swap_remove(at);
    }
    Ok(unmatched.is_empty())
}
/// A backfilled transfer leg posts to clearing. Only a segment replacement,
/// which joins that leg to a transfer family, may add one. Retained history
/// keeps it only while an association revision names its recognition.
fn clearing_allowed(state: &DomainState, recognition: RecognitionId, mode: Admission) -> bool {
    match mode {
        Admission::Ordinary => false,
        Admission::Replacement => true,
        Admission::Audit => state
            .records()
            .of::<AssociationRevisionV1>()
            .any(|a| a.recognitions.contains(&recognition)),
    }
}
pub(crate) fn restore(
    state: &DomainState,
    adoption: &ActivityAdoptionV1,
) -> Result<ActivityRequestV1, EngineError> {
    version(adoption.schema_version)?;
    let Some(event) = state.records().find(adoption.event_id) else {
        return Err(incomplete());
    };
    if event.id != adoption.event_id {
        return Err(EngineError::refused("event_id").naming(adoption.event_id));
    }
    if event.legs != adoption.legs {
        return Err(EngineError::refused("legs").naming(adoption.event_id));
    }
    let mut legs = Vec::new();
    for id in &adoption.legs {
        let Some(leg) = state.records().find(*id) else {
            return Err(incomplete());
        };
        if leg.id != *id {
            return Err(EngineError::refused("legs").naming(*id));
        }
        legs.push(AdoptedLegV1 {
            leg: leg.clone(),
            sources: adoption
                .facets
                .iter()
                .filter(|f| f.leg_id == *id)
                .map(|f| f.source.clone())
                .collect(),
        });
    }
    let status = match &adoption.status {
        ActivityStatusV1::Pending => ActivityStatusV1::Pending,
        ActivityStatusV1::Posted(posted) => {
            let id = posted.recognition;
            let Some(r) = state.records().find(id) else {
                return Err(incomplete());
            };
            if r.id != id {
                return Err(EngineError::refused("status.recognition").naming(id));
            }
            ActivityStatusV1::Posted(PostedActivityV1 {
                terms: RecognitionTermsV1::from(r),
                kind: posted.kind.clone(),
            })
        }
    };
    Ok(ActivityRequestV1 {
        schema_version: adoption.schema_version,
        adoption_id: adoption.id,
        event: event.clone(),
        legs,
        status,
        interpretation: adoption.interpretation.clone(),
        governing_policy: adoption.governing_policy.clone(),
    })
}
/// What one ownership check established over a set of adoptions: the
/// pending adoptions consumed, the legs, recognitions and facts owned, and
/// each pending adoption that nothing consumed.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Ownership {
    pub(crate) consumed: BTreeSet<AdoptionId>,
    pub(crate) legs: BTreeSet<LegId>,
    pub(crate) recognitions: BTreeSet<RecognitionId>,
    pub(crate) facts: BTreeSet<Fact>,
    pub(crate) pending: BTreeMap<AdoptionId, Pending>,
}
/// A pending adoption's facts, which only the posted adoption that consumes
/// it may share, and its legs' accounts, which that adoption's legs match.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Pending {
    pub(crate) facts: BTreeSet<Fact>,
    pub(crate) accounts: BTreeSet<AccountId>,
}
/// The accounts of `legs`.
pub(crate) fn accounts(
    state: &DomainState,
    legs: &[LegId],
) -> Result<BTreeSet<AccountId>, EngineError> {
    legs.iter()
        .map(|id| {
            state
                .records()
                .find(*id)
                .map(|l| l.account_id)
                .ok_or_else(incomplete)
        })
        .collect()
}
/// Each leg, recognition and fact has one owner, except a pending adoption
/// and the posted adoption that consumes it.
pub(crate) fn ownership(
    state: &DomainState,
    adoptions: &[ActivityAdoptionV1],
) -> Result<Ownership, EngineError> {
    let mut consumed = BTreeSet::new();
    let mut owners = BTreeMap::<Fact, Vec<&ActivityAdoptionV1>>::new();
    let mut legs = BTreeSet::new();
    let mut recognitions = BTreeSet::new();
    let mut unconsumed = BTreeMap::new();
    // A replaced opening no longer owns its inclusion map; the replacement
    // moved each of those facts to a backfill or to the new opening.
    let retired: BTreeSet<SegmentId> = state
        .records()
        .of::<AccountingSegmentV1>()
        .filter_map(|s| s.prior_segment)
        .collect();
    // An adoption whose legs a correction replaced no longer owns its facts;
    // its replacement binds them.
    let released = &crate::correction::replaced_adoptions(state).retired;
    // A consuming adoption finds its pending adoption here by ID.
    let by_id: BTreeMap<AdoptionId, &ActivityAdoptionV1> =
        adoptions.iter().map(|a| (a.id, a)).collect();
    for a in adoptions {
        for leg in &a.legs {
            if !legs.insert(*leg) {
                return Err(duplicate("legs").naming(*leg));
            }
        }
        if let Some(r) = a.recognition()
            && !recognitions.insert(r)
        {
            return Err(duplicate("status.recognition").naming(r));
        }
        // A retired adoption released its consumption to its replacement.
        if let Some(prior) = a.prior_pending().filter(|_| !released.contains(&a.id)) {
            if !consumed.insert(prior) {
                return Err(duplicate("status.kind.prior_pending").naming(prior));
            }
            let pending = by_id.get(&prior).ok_or_else(incomplete)?;
            if !pending.status.is_pending() {
                return Err(EngineError::refused("status.kind.prior_pending").naming(prior));
            }
            if accounts(state, &pending.legs)? != accounts(state, &a.legs)? {
                return Err(EngineError::refused("legs").naming(a.id));
            }
        }
        // A split replacement binds one fact to several legs; it owns it once.
        let mut facts = BTreeSet::new();
        for facet in a.facets.iter().filter(|_| !released.contains(&a.id)) {
            facts.insert(facet_of(state, &facet.source, false)?.0);
        }
        if a.status.is_pending() {
            let accounts = accounts(state, &a.legs)?;
            let facts = facts.clone();
            unconsumed.insert(a.id, Pending { facts, accounts });
        }
        for source in a
            .opening()
            .iter()
            .filter(|o| !retired.contains(&o.segment_id))
            .flat_map(|o| o.included_activity.iter())
        {
            owners.entry(fact(state, source)?).or_default().push(a);
        }
        for fact in facts {
            owners.entry(fact).or_default().push(a);
        }
    }
    for expiry in state.records().of::<PendingExpiryV1>() {
        crate::expiry::validate(state, expiry)?;
        if !consumed.insert(expiry.pending_adoption) {
            return Err(duplicate("pending_adoption").naming(expiry.pending_adoption));
        }
    }
    for list in owners.values() {
        if list.len() == 1 {
            continue;
        }
        let pending = list
            .iter()
            .find(|p| p.status.is_pending())
            .ok_or_else(|| duplicate("facets"))?;
        if list.len() != 2 || !list.iter().any(|a| a.prior_pending() == Some(pending.id)) {
            return Err(duplicate("facets"));
        }
    }
    unconsumed.retain(|id, _| !consumed.contains(id));
    Ok(Ownership {
        consumed,
        legs,
        recognitions,
        facts: owners.into_keys().collect(),
        pending: unconsumed,
    })
}
impl RecognitionEngine {
    pub fn adopt(
        state: &DomainState,
        request: &ActivityRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        let draft = Self::draft(state, request, Admission::Ordinary, None, None)?;
        let mut all = Self::audit(state)?;
        all.push(draft.adoption);
        ownership(&prospective(state, &draft.records), &all)?;
        Ok(adoption_plan(request, draft.records, draft.recognition))
    }
    /// Draft one adoption. A draft that replaces the legs of `retiring` may
    /// split its facts and binds facts that `retiring` adopted.
    fn draft(
        state: &DomainState,
        request: &ActivityRequestV1,
        mode: Admission,
        retiring: Option<&ActivityAdoptionV1>,
        trail: Option<&crate::audit_trail::AuditTrail>,
    ) -> Result<Draft, EngineError> {
        let facets = validate(state, request, mode, retiring.is_some())?;
        let recognition = monetary(state, request, mode)?;
        let segment = match mode {
            Admission::Ordinary => crate::segments::initial(state, request, mode)?,
            _ => None,
        };
        let ids = [request.adoption_id.into(), request.event.id.into()]
            .into_iter()
            .chain(request.event.legs.iter().map(|id| RecordId::from(*id)))
            .chain(recognition.iter().map(|r| RecordId::from(r.id)))
            .chain(segment.iter().map(|s| RecordId::from(s.id)));
        let mut new_ids = BTreeSet::new();
        for id in ids {
            if !new_ids.insert(id) || state.records().contains_key(&id) {
                return Err(duplicate("adoption_id").naming(id));
            }
        }
        // Legs whose adoption a correction retired, or this draft retires, no
        // longer own their facts.
        let mut released = BTreeSet::new();
        for id in &crate::correction::replaced_adoptions(state).retired {
            if let Some(a) = state.records().find(*id) {
                released.extend(a.legs.iter().copied());
            }
        }
        released.extend(retiring.iter().flat_map(|a| a.legs.iter().copied()));
        // Every recognition owns its legs and explicit allocations until a
        // retired adoption releases its legs; a new adoption cannot reuse them.
        let roots: Vec<Result<ObservationId, EngineError>> = facets
            .iter()
            .map(|binding| Ok(facet_of(state, &binding.source, false)?.0.0))
            .collect();
        // A trail of the verified prefix shows when no earlier recognition
        // can conflict, without visiting each one.
        let clear = trail.is_some_and(|trail| {
            retiring.is_none()
                && trail.clear_of(state, request, recognition.as_ref(), &facets, &roots)
        });
        let earlier = (!clear).then(|| state.records().of::<RecognitionV1>());
        for old in earlier.into_iter().flatten() {
            if old.leg_ids.iter().any(|l| request.event.legs.contains(l))
                || recognition.as_ref().is_some_and(|r| {
                    r.id == old.id
                        || r.lineage == old.lineage
                        || r.postings
                            .iter()
                            .any(|p| old.postings.iter().any(|q| p.id == q.id))
                })
            {
                return Err(duplicate("event.legs").naming(old.id));
            }
            if !old.leg_ids.is_empty() && old.leg_ids.iter().all(|l| released.contains(l)) {
                continue;
            }
            for allocation in &old.evidence_allocations {
                for (binding, root) in facets.iter().zip(&roots) {
                    if crate::recognition::source_root(state, allocation.observation)?.0
                        == root.clone()?
                        && allocation.facet == binding.source.facet
                    {
                        return Err(duplicate("legs.sources.facet").naming(old.id));
                    }
                }
            }
        }
        let status = match (&request.status, &recognition) {
            (ActivityStatusV1::Pending, None) => ActivityStatusV1::Pending,
            (ActivityStatusV1::Posted(posted), Some(r)) => {
                ActivityStatusV1::Posted(PostedAdoptionV1 {
                    recognition: r.id,
                    kind: posted.kind.clone(),
                })
            }
            _ => return Err(EngineError::refused("status")),
        };
        let adoption = ActivityAdoptionV1 {
            id: request.adoption_id,
            schema_version: 1,
            event_id: request.event.id,
            legs: request.event.legs.clone(),
            facets,
            status,
            interpretation: request.interpretation.clone(),
            governing_policy: request.governing_policy.clone(),
        };
        let mut records = vec![AuthoritativeRecordV1::FinancialEvent(request.event.clone())];
        records.extend(
            request
                .legs
                .iter()
                .map(|l| AuthoritativeRecordV1::FinancialLeg(l.leg.clone())),
        );
        records.push(AuthoritativeRecordV1::ActivityAdoption(adoption.clone()));
        if let Some(segment) = segment {
            records.push(AuthoritativeRecordV1::AccountingSegment(segment));
        }
        if let Some(r) = &recognition {
            records.push(AuthoritativeRecordV1::Recognition(r.clone()));
        }
        Ok(Draft {
            adoption,
            records,
            recognition,
        })
    }
    pub fn audit(state: &DomainState) -> Result<Vec<ActivityAdoptionV1>, EngineError> {
        Self::audit_detail(state).map(|(adoptions, _)| adoptions)
    }
    /// The full audit, with the ownership it established.
    pub(crate) fn audit_detail(
        state: &DomainState,
    ) -> Result<(Vec<ActivityAdoptionV1>, Ownership), EngineError> {
        let mut adoptions = Vec::new();
        // Replay has admitted each immutable correction owner against its exact
        // prior prefix. Keep the original adoption's reconstruction independent
        // of the replacement while binding both to the verified native index.
        let corrections = crate::correction::correction_chains(state)?;
        let split = &crate::correction::replaced_adoptions(state).replacements;
        let mut lineage_owners = BTreeMap::<LineageId, Vec<RecognitionId>>::new();
        for r in state.records().of::<RecognitionV1>() {
            if !corrections.is_replacement(r.id) {
                lineage_owners.entry(r.lineage).or_default().push(r.id);
            }
        }
        for (key, a) in state.records().entries::<ActivityAdoptionV1>() {
            audit_adoption(state, key, a, split.contains(&a.id), |r| {
                lineage_owners.get(&r.lineage).map(Vec::as_slice) == Some([r.id].as_slice())
            })?;
            adoptions.push(a.clone());
        }
        let owned = ownership(state, &adoptions)?;
        Ok((adoptions, owned))
    }
    /// Plan one adoption against a prefix that `trail`, when given,
    /// describes. The trail stands in for the audit of every earlier
    /// adoption, which passed for this prefix, and checks the draft's
    /// ownership against what that audit established. Without a trail, and
    /// for a draft the trail cannot clear, this is `adopt`.
    pub fn adopt_traced(
        state: &DomainState,
        request: &ActivityRequestV1,
        trail: Option<&crate::audit_trail::AuditTrail>,
    ) -> Result<DecisionPlan, EngineError> {
        let Some(trail) = trail.filter(|trail| trail.simple_at(state)) else {
            return Self::adopt(state, request);
        };
        let draft = Self::draft(state, request, Admission::Ordinary, None, Some(trail))?;
        let accounts = request.legs.iter().map(|l| l.leg.account_id).collect();
        if !trail.admits(state, &draft.adoption, accounts) {
            return Self::adopt(state, request);
        }
        Ok(adoption_plan(request, draft.records, draft.recognition))
    }
    /// Clock-free projection; an accepted posted link or explicit expiry consumes pending.
    pub fn pending(state: &DomainState) -> Result<Vec<ActivityAdoptionV1>, EngineError> {
        let (all, owned) = Self::audit_detail(state)?;
        Ok(all
            .into_iter()
            .filter(|a| owned.pending.contains_key(&a.id))
            .collect())
    }
    /// `pending` for a prefix that `trail`, when given, describes. The
    /// trail's unconsumed pending adoptions stand in for the audit of every
    /// adoption, which passed for this prefix.
    pub fn pending_traced(
        state: &DomainState,
        trail: Option<&crate::audit_trail::AuditTrail>,
    ) -> Result<Vec<ActivityAdoptionV1>, EngineError> {
        let Some(ids) = trail.and_then(|trail| trail.pending(state)) else {
            return Self::pending(state);
        };
        ids.map(|id| state.records().find(id).cloned().ok_or_else(incomplete))
            .collect()
    }
}
/// Audit one retained adoption stored under `key` against `state`,
/// except its ownership. `split` marks a correction's split replacement;
/// `sole_owner` says whether a recognition is the only one of its lineage.
pub(crate) fn audit_adoption(
    state: &DomainState,
    key: RecordId,
    a: &ActivityAdoptionV1,
    split: bool,
    sole_owner: impl Fn(&RecognitionV1) -> bool,
) -> Result<(), EngineError> {
    if key != RecordId::from(a.id) {
        return Err(EngineError::refused("id").naming(a.id));
    }
    let request = restore(state, a)?;
    if validate(state, &request, Admission::Audit, split)? != a.facets {
        return Err(EngineError::refused("facets").naming(a.id));
    }
    if let Some(segment) = crate::segments::initial(state, &request, Admission::Audit)?
        && state.records().get(&segment.id.into())
            != Some(&AuthoritativeRecordV1::AccountingSegment(segment))
    {
        return Err(EngineError::refused("status.kind").naming(a.id));
    }
    if let Some(r) = monetary(state, &request, Admission::Audit)? {
        if !sole_owner(&r) {
            return Err(duplicate("status.terms.lineage").naming(r.id));
        }
        if state.records().get(&RecordId::from(r.id))
            != Some(&AuthoritativeRecordV1::Recognition(r))
        {
            return Err(EngineError::refused("status.recognition").naming(a.id));
        }
    }
    Ok(())
}
/// One adoption's records. Its evidence ownership is checked separately,
/// against every other adoption.
struct Draft {
    adoption: ActivityAdoptionV1,
    records: Vec<AuthoritativeRecordV1>,
    recognition: Option<RecognitionV1>,
}
/// The plan that adopts `request` through a draft's records and recognition.
fn adoption_plan(
    request: &ActivityRequestV1,
    records: Vec<AuthoritativeRecordV1>,
    recognition: Option<RecognitionV1>,
) -> DecisionPlan {
    DecisionPlan {
        records,
        invalidations: vec![RecordId::from(request.event.id)],
        accounting: match recognition {
            Some(r) => AccountingIntent::Recognitions(vec![r]),
            None => AccountingIntent::NoEffect(NoEffectV1 {
                reason: "Explicit pending exposure; no native money".into(),
            }),
        },
    }
}
/// Check prospective immutable ownership without mutating the caller state.
fn prospective(state: &DomainState, records: &[AuthoritativeRecordV1]) -> DomainState {
    let mut prospective = state.clone();
    for record in records {
        if let AuthoritativeRecordV1::FinancialLeg(l) = record {
            prospective
                .records_mut()
                .insert(RecordId::from(l.id), record.clone());
        }
    }
    prospective
}
/// Plan the posted drafts of one segment replacement against the same prior
/// prefix. Identities and evidence ownership are checked across the drafts
/// and against retained history; the replacement checks dates and accounts.
/// The `retired` opening adoption no longer owns its inclusion map. The
/// `added` identities the replacement adds beyond its drafts must differ from
/// every draft identity and from each other.
pub(crate) fn adopt_drafts<'a>(
    state: &DomainState,
    requests: impl IntoIterator<Item = &'a ActivityRequestV1>,
    retired: AdoptionId,
    added: &[uuid::Uuid],
) -> Result<Vec<(Vec<AuthoritativeRecordV1>, RecognitionV1)>, EngineError> {
    let mut all = RecognitionEngine::audit(state)?;
    for adoption in all.iter_mut().filter(|a| a.id == retired) {
        if let ActivityStatusV1::Posted(PostedAdoptionV1 {
            kind: ActivityKindV1::Opening(opening),
            ..
        }) = &mut adoption.status
        {
            opening.included_activity.clear();
        }
    }
    let mut records = Vec::new();
    let mut ids = BTreeSet::new();
    let mut planned = Vec::new();
    for request in requests {
        let draft = RecognitionEngine::draft(state, request, Admission::Replacement, None, None)?;
        let Some(recognition) = draft.recognition else {
            return Err(EngineError::refused("status.terms"));
        };
        let segment = request.opening();
        let fresh = [
            request.adoption_id.uuid(),
            request.event.id.uuid(),
            recognition.lineage.uuid(),
            recognition.id.uuid(),
        ]
        .into_iter()
        .chain(request.event.legs.iter().map(|id| id.uuid()))
        .chain(recognition.postings.iter().map(|p| p.id.uuid()))
        .chain(segment.map(|opening| opening.segment_id.uuid()));
        for id in fresh {
            if !ids.insert(id) {
                return Err(duplicate("adoption_id"));
            }
        }
        if request.prior_pending().is_some() {
            return Err(EngineError::refused("status.kind.prior_pending"));
        }
        records.extend(draft.records.iter().cloned());
        all.push(draft.adoption);
        planned.push((draft.records, recognition));
    }
    if added.iter().any(|id| !ids.insert(*id)) {
        return Err(duplicate("adoption_id"));
    }
    ownership(&prospective(state, &records), &all)?;
    Ok(planned)
}
/// Plan `request`, a posted adoption that replaces the legs of `retired`,
/// against the same prior prefix by the rules of a new adoption. It may split
/// a fact across its legs. It names the pending adoption that `retired`
/// consumed, if any, and takes that consumption over. The retired adoption no
/// longer owns its facts or consumes a pending adoption, and every other
/// adoption keeps its own. Returns the adoption's records, its adoption and
/// its recognition.
pub(crate) fn replace_adoption(
    state: &DomainState,
    request: &ActivityRequestV1,
    retired: &ActivityAdoptionV1,
) -> Result<
    (
        Vec<AuthoritativeRecordV1>,
        ActivityAdoptionV1,
        RecognitionV1,
    ),
    EngineError,
> {
    if !matches!(
        request.posted(),
        Some(PostedActivityV1 {
            kind: ActivityKindV1::Movement(_),
            ..
        })
    ) {
        return Err(EngineError::refused("status").naming(retired.id));
    }
    if request.prior_pending() != retired.prior_pending() {
        return Err(EngineError::refused("status.kind.prior_pending").naming(retired.id));
    }
    let draft = RecognitionEngine::draft(state, request, Admission::Ordinary, Some(retired), None)?;
    let recognition = draft
        .recognition
        .ok_or_else(|| EngineError::refused("status.terms"))?;
    let mut all = RecognitionEngine::audit(state)?;
    for adoption in all.iter_mut().filter(|a| a.id == retired.id) {
        adoption.facets.clear();
        if let ActivityStatusV1::Posted(PostedAdoptionV1 {
            kind: ActivityKindV1::Movement(movement),
            ..
        }) = &mut adoption.status
        {
            movement.prior_pending = None;
        }
    }
    all.push(draft.adoption.clone());
    ownership(&prospective(state, &draft.records), &all)?;
    Ok((draft.records, draft.adoption, recognition))
}
