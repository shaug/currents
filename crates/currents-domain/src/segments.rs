//! Evidence-supported openings and one-component segment replacement.
use crate::{
    associations::IdentityEngine,
    catalog::{incomplete, journal_sign},
    dependents::{self, Change, Dependents, OrganizationQuestionV1},
    investments::replay::trade_request,
    lookup::Lookup,
    recognition::{adopt_drafts, fact_in, restore},
};
use currents_types::*;
use std::collections::{BTreeMap, BTreeSet};
fn civil(value: &TemporalValue) -> Result<Date, EngineError> {
    match value {
        TemporalValue::Date { civil, .. } => Ok(*civil),
        _ => Err(incomplete()),
    }
}
fn source_time(
    lookup: &Lookup,
    binding: &SourceFacetBindingV1,
    kind: ObservationKind,
) -> Result<Date, EngineError> {
    fact_in(lookup, binding)?;
    let Some(AuthoritativeRecordV1::AddressedParseProduct(p)) =
        lookup.state.records.get(&binding.parse_product.into())
    else {
        return Err(incomplete());
    };
    let f = p
        .product
        .facets
        .iter()
        .find(|f| f.lineage_key == binding.facet)
        .ok_or_else(incomplete)?;
    if f.kind != kind {
        return Err(EngineError::refused("facet").naming(binding.parse_product));
    }
    civil(&f.temporal)
}
type Basis<'s, 'r> = (
    &'s AccountComponentV1,
    &'r RecognitionTermsV1,
    &'r OpeningBasisV1,
    Date,
);
/// The supported opening terms that initial adoption and replacement share.
fn opening_basis<'s, 'r>(
    lookup: &Lookup<'s>,
    request: &'r ActivityRequestV1,
) -> Result<Option<Basis<'s, 'r>>, EngineError> {
    let state = lookup.state;
    let Some(PostedActivityV1 {
        terms,
        kind: ActivityKindV1::Opening(opening),
    }) = request.posted()
    else {
        return Ok(None);
    };
    if request.legs.len() != 1 {
        return Err(EngineError::refused("legs"));
    }
    if opening.included_activity.len() > 4096 {
        return Err(EngineError::refused("status.kind.included_activity"));
    }
    let leg = &request.legs[0];
    let Some(AuthoritativeRecordV1::AccountComponent(c)) =
        state.records.get(&opening.component_id.into())
    else {
        return Err(incomplete());
    };
    if c.id != opening.component_id {
        return Err(EngineError::refused("status.kind.component_id").naming(c.id));
    }
    if c.account_id != leg.leg.account_id {
        return Err(EngineError::refused("legs").naming(leg.leg.id));
    }
    if c.unit_id != opening.amount.unit_id {
        return Err(EngineError::refused("status.kind.amount").naming(c.id));
    }
    if !matches!(c.opening_boundary, SourceValue::Unknown)
        || lookup.current(c.id)?.origin != AccountOriginV1::External
    {
        return Err(EngineError::refused("status.kind.component_id").naming(c.id));
    }
    if journal_sign(c.normal_sign, opening.amount)?.normalized()?
        != leg.leg.movement.normalized()?
    {
        return Err(EngineError::refused("status.kind.amount").naming(c.id));
    }
    if opening.evidence.amount.normalized()? != opening.amount.normalized()? {
        return Err(EngineError::refused("status.kind.evidence"));
    }
    if leg.sources != vec![opening.evidence.clone()] {
        return Err(EngineError::refused("legs").naming(leg.leg.id));
    }
    let cutoff = civil(&opening.cutoff)?;
    // A security quantity opens from the holding a snapshot lists for its
    // position on the cutoff; every other account from a balance.
    let evidence = if lookup.unit(c.unit_id)?.kind == UnitKind::Security {
        crate::investments::holdings::opening_evidence(state, c, &opening.evidence, cutoff)?;
        ObservationKind::Holding
    } else {
        ObservationKind::Balance
    };
    if source_time(lookup, &opening.evidence, evidence)? != cutoff {
        return Err(EngineError::refused("status.kind.evidence"));
    }
    if civil(&leg.leg.effective)? != cutoff {
        return Err(EngineError::refused("legs").naming(leg.leg.id));
    }
    if civil(&terms.bookkeeping_date)? != cutoff {
        return Err(EngineError::refused("status.terms.bookkeeping_date"));
    }
    // C05 freezes posting.effective as the native value date, independently of
    // the adopted leg date. Initial anchors support explicit civil boundaries;
    // an instant needing policy conversion is not silently compared as a date.
    for posting in &terms.postings {
        if civil(&posting.effective)? != cutoff {
            return Err(EngineError::refused("status.terms.postings"));
        }
    }
    let mut facts = BTreeSet::new();
    for source in &opening.included_activity {
        if source.amount.unit_id != c.unit_id
            || source_time(lookup, source, ObservationKind::Movement)? > cutoff
            || !facts.insert(fact_in(lookup, source)?)
        {
            return Err(EngineError::refused("status.kind.included_activity"));
        }
    }
    Ok(Some((c, terms, opening, cutoff)))
}
pub(crate) fn initial(
    lookup: &Lookup,
    request: &ActivityRequestV1,
    admission: bool,
) -> Result<Option<AccountingSegmentV1>, EngineError> {
    let state = lookup.state;
    let Some((c, terms, opening, _)) = opening_basis(lookup, request)? else {
        return Ok(None);
    };
    if admission
        && state.records.values().any(|r| match r {
            AuthoritativeRecordV1::AccountingSegment(s) => s.component == c.id,
            AuthoritativeRecordV1::Recognition(r) => {
                r.postings.iter().any(|p| p.account_id == c.account_id)
            }
            _ => false,
        })
    {
        return Err(incomplete());
    }
    // Like a trade's quantity, a new quantity opening dated before the
    // security's latest split is refused. A split after a retained opening
    // already counted its quantity.
    if admission && lookup.unit(c.unit_id)?.kind == UnitKind::Security {
        let position = crate::investments::holdings::position_of(state, c.account_id)?;
        crate::investments::actions::after_splits(state, position.security, &opening.cutoff)?;
    }
    if !admission {
        // Retained history must still hold one linear chain per component.
        active(state, c.id)?;
        let Some(AuthoritativeRecordV1::AccountingSegment(anchor)) =
            state.records.get(&opening.segment_id.into())
        else {
            return Err(incomplete());
        };
        if anchor.component != c.id || anchor.opening != terms.recognition_id {
            return Err(EngineError::refused("status.kind.segment_id").naming(anchor.id));
        }
        if let Some(prior) = anchor.prior_segment {
            // Replay admitted this successor by deriving its whole plan again.
            // The native index proves that the opening it replaced is reversed.
            let Some(AuthoritativeRecordV1::AccountingSegment(prior)) =
                state.records.get(&prior.into())
            else {
                return Err(incomplete());
            };
            let index = state.accounting.as_ref().ok_or_else(incomplete)?;
            if anchor.replacement_closure.first() != Some(&prior.opening)
                || !index.reversed.contains(&prior.opening)
            {
                return Err(EngineError::refused("status.kind.segment_id").naming(anchor.id));
            }
            return Ok(Some(anchor.clone()));
        }
    }
    Ok(Some(AccountingSegmentV1 {
        id: opening.segment_id,
        component: c.id,
        prior_segment: None,
        opening: terms.recognition_id,
        included_activity: vec![],
        replacement_closure: vec![],
        approved_accounts: terms.postings.iter().map(|p| p.account_id).collect(),
        residual_disposition: SourceValue::Absent,
    }))
}
/// One component's segments form one chain back to its root, with no forks
/// or self links. The only active segment is the tip that no successor names.
pub(crate) fn active(
    state: &DomainState,
    component: ComponentId,
) -> Result<Option<&AccountingSegmentV1>, EngineError> {
    let mut segments = BTreeMap::new();
    let mut named = BTreeSet::new();
    for (id, record) in &state.records {
        let AuthoritativeRecordV1::AccountingSegment(s) = record else {
            continue;
        };
        if s.component != component {
            continue;
        }
        if RecordId::from(s.id) != *id {
            return Err(EngineError::refused("id").naming(s.id));
        }
        if s.prior_segment == Some(s.id)
            || s.prior_segment.is_some_and(|prior| !named.insert(prior))
        {
            return Err(EngineError::refused("prior_segment").naming(s.id));
        }
        segments.insert(s.id, s);
    }
    let mut tips = segments.values().filter(|s| !named.contains(&s.id));
    let tip = match (tips.next(), tips.next()) {
        (None, _) if segments.is_empty() => return Ok(None),
        (Some(tip), None) => *tip,
        _ => return Err(EngineError::refused("prior_segment")),
    };
    let mut current = tip;
    let mut chain = BTreeSet::from([tip.id]);
    while let Some(prior) = current.prior_segment {
        current = segments
            .get(&prior)
            .ok_or_else(|| EngineError::refused("prior_segment").naming(prior))?;
        if !chain.insert(current.id) {
            return Err(EngineError::refused("prior_segment").naming(current.id));
        }
    }
    if chain.len() != segments.len() {
        return Err(EngineError::refused("prior_segment"));
    }
    Ok(Some(tip))
}
/// Activity at/before a supported opening needs explicit reconciliation, not a
/// second monetary entry. The exact included facts are also ownership checked.
pub(crate) fn activity_boundary(
    state: &DomainState,
    request: &ActivityRequestV1,
) -> Result<(), EngineError> {
    if request.opening().is_some() {
        return Ok(());
    }
    movement_boundary(
        state,
        request
            .terms()
            .into_iter()
            .flat_map(|terms| &terms.postings)
            .map(|p| (p.account_id, &p.effective))
            .chain(
                request
                    .legs
                    .iter()
                    .map(|l| (l.leg.account_id, &l.leg.effective)),
            ),
    )
}
/// Check new movements against the exact prior prefix. Association remaps do
/// not replace opening segments and must obey the same strict cutoff.
pub(crate) fn movement_boundary<'a>(
    state: &DomainState,
    movements: impl Iterator<Item = (AccountId, &'a TemporalValue)> + Clone,
) -> Result<(), EngineError> {
    for record in state.records.values() {
        let AuthoritativeRecordV1::ActivityAdoption(a) = record else {
            continue;
        };
        let Some(opening) = a.opening() else {
            continue;
        };
        let Some(AuthoritativeRecordV1::AccountComponent(c)) =
            state.records.get(&opening.component_id.into())
        else {
            return Err(incomplete());
        };
        let cutoff = civil(&opening.cutoff)?;
        for (account, effective) in movements.clone() {
            if account == c.account_id && civil(effective)? <= cutoff {
                return Err(incomplete());
            }
        }
    }
    Ok(())
}

/// Replace one component's active segment with an earlier or same-date opening
/// and the movements between the two cutoffs. This is a C08 preview input, not
/// a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentReplacementV1 {
    /// The active segment whose opening is retired.
    pub prior_segment: SegmentId,
    /// A posted opening draft backed by balance evidence. Its `segment_id`
    /// names the successor segment.
    pub opening: ActivityRequestV1,
    /// Exactly the accounts the plan touches.
    pub approved_accounts: Vec<AccountId>,
    /// What happened after the new cutoff and through the old one.
    pub backfill: SegmentBackfillV1,
}
/// A replacement's backfill. A security quantity account's backfill is
/// trades; every other account's is posted movements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SegmentBackfillV1 {
    Movements(MovementBackfillV1),
    /// Buys and sells of the account's position whose quantity leg falls
    /// after the new cutoff and through the old one, in plan order.
    Trades(Vec<TradeRequestV1>),
}
/// Posted movements after the new cutoff and through the old one, and the
/// transfer families they join.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovementBackfillV1 {
    /// Posted movement drafts, in plan order.
    pub movements: Vec<ActivityRequestV1>,
    /// Transfer families that a backfilled leg joins, one new revision each.
    pub transfers: Vec<TransferJoinV1>,
    /// One re-emission for each current recognition of each joined family.
    /// With the old opening, their originals are the closure the request names.
    pub reemissions: Vec<ReemissionV1>,
}
/// A backfilled leg that joins an existing transfer family.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferJoinV1 {
    /// The fresh ID of the family's new revision.
    pub revision: AssociationId,
    /// The family's current revision, which the new one follows.
    pub prior_revision: AssociationId,
    /// The backfilled leg that the new revision adds.
    pub leg: LegId,
    /// The relationship fact that places the leg in this family: a posted
    /// movement in the family's own capture source and group.
    pub source: CapturedFacetBindingV1,
}
/// A transfer recognition reversed once and issued again with fresh
/// recognition and posting IDs and unchanged economics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReemissionV1 {
    /// The fresh ID of the history record that links the two.
    pub id: ReemissionId,
    pub original: RecognitionId,
    pub replacement: RecognitionV1,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SegmentPreviewV1 {
    Ready(Box<DecisionPlan>),
    /// The new opening plus backfill at the old cutoff, minus the old opening.
    /// No plan exists: the owner must resolve the difference.
    UnresolvedResidual(Amount),
    /// Current organization records or owner values target a leg the
    /// replacement retires. No plan exists: the owner must decide what each
    /// one now organizes.
    NeedsOrganizationDecision(Vec<OrganizationQuestionV1>),
    /// The closure needs more native operations than one atomic C05 closure
    /// may hold. No plan exists, and the limit does not change.
    TooLarge {
        operations: usize,
        limit: usize,
    },
    /// The commit would hold more records, its frozen manifest included, than
    /// one C04 commit may hold. No plan exists, and the limit does not change.
    TooManyRecords {
        records: usize,
        limit: usize,
    },
}
fn clearing(lookup: &Lookup, account: AccountId) -> Result<bool, EngineError> {
    let component = lookup.components(account).first().ok_or_else(incomplete)?;
    Ok(matches!(
        lookup.current(component.id)?.origin,
        AccountOriginV1::Internal(control) if control.role == ControlRoleV1::Clearing
    ))
}
/// The joined leg's relationship evidence decides its family. The fact is a
/// posted movement with the leg's date and amount, from the same capture
/// source and group as every fact the family already holds, and no current
/// family revision allocates it.
fn join_evidence<K>(
    state: &DomainState,
    heads: &BTreeMap<K, AssociationRevisionV1>,
    head: &AssociationRevisionV1,
    join: &TransferJoinV1,
    leg: &FinancialLegV1,
) -> Result<(), EngineError> {
    let unit = leg.movement.unit_id;
    let fact = IdentityEngine::captured_facet(state, &join.source, unit)?;
    if fact.status != RelationshipSourceStatusV1::Posted
        || fact.role != RelationshipFacetRoleV1::Movement
        || fact.effective != leg.effective
        || fact.amount != leg.movement.normalized()?
        || head.captured_allocations.is_empty()
    {
        return Err(EngineError::refused("transfers").naming(join.revision));
    }
    let source = |capture: CaptureId| match state.records.get(&capture.into()) {
        Some(AuthoritativeRecordV1::RelationshipCapture(c)) => Ok(&c.source),
        _ => Err(EngineError::refused("transfers").naming(capture)),
    };
    let joined_source = source(join.source.capture)?;
    for edge in &head.captured_allocations {
        let held = IdentityEngine::retained_facet(state, &edge.source, edge.allocated.unit_id)?;
        if source(edge.source.capture)? != joined_source || held.group != fact.group {
            return Err(EngineError::refused("transfers").naming(join.revision));
        }
    }
    if crate::associations::held_facts(state, heads.values())?.contains(&fact.fact_key) {
        return Err(EngineError::refused("transfers").naming(join.revision));
    }
    Ok(())
}
/// The new revision of a joined family: the backfilled leg, its evidence and
/// its recognition added, every current recognition replaced by its
/// re-emission.
fn joined_revision(
    head: &AssociationRevisionV1,
    join: &TransferJoinV1,
    leg: &FinancialLegV1,
    recognition: RecognitionId,
    reemissions: &[ReemissionV1],
) -> Result<AssociationRevisionV1, EngineError> {
    let mut residuals = BTreeMap::new();
    for amount in &head.residuals {
        if residuals.insert(amount.unit_id, *amount).is_some() {
            return Err(EngineError::refused("transfers").naming(head.id));
        }
    }
    let unit = leg.movement.unit_id;
    let residual = residuals.entry(unit).or_insert(Amount::new(0, 0, unit)?);
    *residual = residual.checked_add(&leg.movement)?;
    let again = |id: &RecognitionId| {
        reemissions
            .iter()
            .find(|r| r.original == *id)
            .map(|r| r.replacement.id)
            .ok_or_else(|| EngineError::refused("reemissions").naming(*id))
    };
    Ok(AssociationRevisionV1 {
        id: join.revision,
        schema_version: 1,
        root: head.root,
        prior_revision: Some(head.id),
        kind: head.kind,
        legs: head.legs.iter().copied().chain([join.leg]).collect(),
        allocations: head.allocations.clone(),
        captured_allocations: head
            .captured_allocations
            .iter()
            .cloned()
            .chain([CapturedFacetAllocationV1 {
                source: join.source.clone(),
                leg: join.leg,
                allocated: leg.movement,
                mode: FacetAllocationModeV1::Additive,
            }])
            .collect(),
        recognitions: head
            .recognitions
            .iter()
            .map(again)
            .chain([Ok(recognition)])
            .collect::<Result<_, _>>()?,
        residuals: residuals
            .values()
            .map(|a| a.normalized())
            .collect::<Result<_, _>>()?,
        superseded_adoptions: head.superseded_adoptions.clone(),
        survivor: head.survivor,
        retired_recognitions: head.recognitions.clone(),
        interpretation: head.interpretation.clone(),
        governing_policy: head.governing_policy.clone(),
    })
}
pub struct SegmentEngine;
impl SegmentEngine {
    /// Preview a replacement against an exact validated prefix. The engine
    /// derives the closure: the old opening, and the current recognitions of
    /// each transfer family that a backfilled leg joins. A ready plan reverses
    /// the old opening, adds the new opening and each backfill, then reverses
    /// each transfer recognition once and issues it again.
    pub fn replace(
        state: &DomainState,
        request: &SegmentReplacementV1,
    ) -> Result<SegmentPreviewV1, EngineError> {
        // Every draft is planned against this one prefix, so its lookups are
        // shared rather than repeated per draft.
        let lookup = Lookup::new(state);
        let index = state.accounting.as_ref().ok_or_else(incomplete)?;
        if index.prefix.through != state.through
            || index.prefix.domain_digest != state.domain_digest
            || index.prefix.native_head.semantics_version != 1
        {
            return Err(EngineError::refused("prior_segment").naming(request.prior_segment));
        }
        if let SegmentBackfillV1::Movements(backfill) = &request.backfill {
            if backfill.transfers.len() > 1024 {
                return Err(EngineError::refused("backfill.transfers"));
            }
            if backfill.reemissions.len() > 4096 {
                return Err(EngineError::refused("backfill.reemissions"));
            }
            // CUR-022 (#31) defines how a trade's quantity and a disposal
            // basis are replaced, so a closure that holds either is refused
            // until then. A closure that holds either half of a reinvested
            // dividend is refused as corrections refuse it. No ticket replaces
            // a currency exchange or a loan payment yet.
            for again in &backfill.reemissions {
                if let Some(AuthoritativeRecordV1::Recognition(original)) =
                    state.records.get(&again.original.into())
                    && (crate::investments::quantity::holds_quantity(state, original)?
                        || crate::investments::actions::reinvested(state, original.id)
                        || crate::fx::exchanges(state, original)
                        || crate::investments::basis::allocates(state, original)
                        || crate::loans::pays(state, original))
                {
                    return Err(EngineError::version());
                }
            }
        }
        let Some(AuthoritativeRecordV1::AccountingSegment(prior)) =
            state.records.get(&request.prior_segment.into())
        else {
            return Err(incomplete());
        };
        // A replaced segment is no longer active, so it cannot be replaced again.
        if active(state, prior.component)? != Some(prior) {
            return Err(EngineError::refused("prior_segment").naming(prior.id));
        }
        let Some(AuthoritativeRecordV1::AccountComponent(c)) =
            state.records.get(&prior.component.into())
        else {
            return Err(incomplete());
        };
        let mut owners = state.records.values().filter_map(|r| match r {
            AuthoritativeRecordV1::ActivityAdoption(a)
                if a.recognition() == Some(prior.opening) =>
            {
                Some(a)
            }
            _ => None,
        });
        let (Some(old), None) = (owners.next(), owners.next()) else {
            return Err(EngineError::refused("prior_segment").naming(prior.id));
        };
        let Some(old_basis) = old.opening().filter(|o| o.segment_id == prior.id) else {
            return Err(EngineError::refused("prior_segment").naming(prior.id));
        };
        let old_cutoff = civil(&old_basis.cutoff)?;
        let Some(AuthoritativeRecordV1::Recognition(old_opening)) =
            state.records.get(&prior.opening.into())
        else {
            return Err(incomplete());
        };
        if index.reversed.contains(&prior.opening)
            || !index.recognitions.contains_key(&prior.opening)
        {
            return Err(EngineError::refused("prior_segment").naming(prior.id));
        }
        // A quantity account's backfill is trades, and it reorders the lots
        // that disposal bases and lot transfers read.
        if lookup.unit(c.unit_id)?.kind == UnitKind::Security {
            let retired = Retired {
                prior,
                component: c,
                adoption: old,
                basis: old_basis,
                cutoff: old_cutoff,
                opening: old_opening,
            };
            return replace_quantity(&lookup, request, &retired);
        }
        let SegmentBackfillV1::Movements(backfill) = &request.backfill else {
            return Err(EngineError::refused("backfill"));
        };
        // C05 reverses each native entry of a retired recognition and adds
        // one entry per replacement: the old opening for the new opening and
        // each backfill, then each re-emitted original for its re-emission.
        let entries = |id| index.recognitions.get(id).map_or(0, Vec::len);
        let operations = backfill.reemissions.iter().fold(
            entries(&prior.opening)
                .saturating_add(1)
                .saturating_add(backfill.movements.len()),
            |n, again| n.saturating_add(entries(&again.original)).saturating_add(1),
        );
        if operations > MAX_CLOSURE_OPERATIONS {
            return Ok(SegmentPreviewV1::TooLarge {
                operations,
                limit: MAX_CLOSURE_OPERATIONS,
            });
        }
        let Some((component, _, basis, new_cutoff)) = opening_basis(&lookup, &request.opening)?
        else {
            return Err(EngineError::refused("opening"));
        };
        if component.id != c.id {
            return Err(
                EngineError::refused("opening.status.kind.component_id").naming(component.id)
            );
        }
        if new_cutoff > old_cutoff {
            return Err(EngineError::refused("opening.status.kind.cutoff"));
        }
        if state.records.contains_key(&basis.segment_id.into()) {
            return Err(
                EngineError::refused("opening.status.kind.segment_id").naming(basis.segment_id)
            );
        }
        let within = |day: Date| {
            if day <= new_cutoff || day > old_cutoff {
                Err(EngineError::refused("backfill"))
            } else {
                Ok(())
            }
        };
        for draft in &backfill.movements {
            let terms = draft
                .terms()
                .ok_or_else(|| EngineError::refused("backfill.movements"))?;
            // A backfill's legs are on the anchored account. Its money reaches
            // another external account only by joining a transfer family.
            if draft.legs.iter().any(|l| l.leg.account_id != c.account_id) {
                return Err(EngineError::version());
            }
            if draft.opening().is_some() {
                return Err(EngineError::refused("backfill.movements"));
            }
            for day in draft
                .legs
                .iter()
                .map(|l| &l.leg.effective)
                .chain(terms.postings.iter().map(|p| &p.effective))
            {
                within(civil(day)?)?;
            }
            for source in draft.legs.iter().flat_map(|l| &l.sources) {
                within(source_time(&lookup, source, ObservationKind::Movement)?)?;
            }
        }
        only_opening(index, prior.opening, c.account_id, old_cutoff)?;
        // Each joined family adds its current recognitions to the closure.
        let heads = crate::associations::current_heads(state)?;
        let mut joined = Vec::new();
        let mut derived = BTreeSet::new();
        let mut roots = BTreeSet::new();
        for join in &backfill.transfers {
            let head = heads
                .values()
                .find(|h| h.id == join.prior_revision)
                .ok_or_else(|| EngineError::refused("transfers").naming(join.prior_revision))?;
            // Payroll and duplicate families are outside this replacement.
            if head.kind != RelationshipKind::Transfer {
                return Err(EngineError::version());
            }
            let mut drafts = backfill
                .movements
                .iter()
                .filter(|d| d.legs.iter().any(|l| l.leg.id == join.leg));
            let (Some(draft), None) = (drafts.next(), drafts.next()) else {
                return Err(EngineError::refused("transfers").naming(join.revision));
            };
            let [leg] = draft.legs.as_slice() else {
                return Err(EngineError::refused("backfill"));
            };
            if !roots.insert(head.root) || joined.iter().any(|(_, l, _)| *l == &leg.leg) {
                return Err(EngineError::refused("transfers").naming(join.revision));
            }
            derived.extend(head.recognitions.iter().copied());
            join_evidence(state, &heads, head, join, &leg.leg)?;
            joined.push((join, &leg.leg, head));
        }
        // The request names exactly the derived closure, each recognition once.
        let mut named = BTreeSet::new();
        for again in &backfill.reemissions {
            if !named.insert(again.original) {
                return Err(EngineError::refused("reemissions").naming(again.original));
            }
        }
        if named != derived {
            return Err(EngineError::refused("reemissions"));
        }
        // Each re-emission is an identity-only correction of its original.
        let mut originals = Vec::new();
        let mut reissues = Vec::new();
        for again in &backfill.reemissions {
            let Some(AuthoritativeRecordV1::Recognition(original)) =
                state.records.get(&again.original.into())
            else {
                return Err(incomplete());
            };
            // Activity on the account after the old cutoff keeps its IDs.
            if original
                .postings
                .iter()
                .any(|p| p.account_id == c.account_id)
            {
                return Err(EngineError::version());
            }
            let reissue = CorrectionV1 {
                active_recognition: again.original,
                replacement: vec![again.replacement.clone()],
                remapping: vec![],
                reason: "Issue a transfer recognition again for a replaced segment".into(),
            };
            crate::correction::CorrectionEngine::correct(state, &reissue)?;
            originals.push(original);
            reissues.push(reissue);
        }
        // Each fact the old opening included moves exactly once: to a
        // backfill's sources or to the new opening's inclusion map.
        let mut moved = BTreeMap::<_, usize>::new();
        for source in basis.included_activity.iter().chain(
            backfill
                .movements
                .iter()
                .flat_map(|d| d.legs.iter().flat_map(|l| &l.sources)),
        ) {
            let count = moved.entry(fact_in(&lookup, source)?).or_default();
            *count = count.saturating_add(1);
        }
        for source in &old_basis.included_activity {
            let key = fact_in(&lookup, source)?;
            if moved.get(&key) != Some(&1) {
                return Err(EngineError::refused("backfill"));
            }
        }
        // Every identity the plan adds beyond the drafts is fresh.
        let added: Vec<uuid::Uuid> = backfill
            .transfers
            .iter()
            .map(|j| j.revision.uuid())
            .chain(backfill.reemissions.iter().flat_map(|r| {
                [r.id.uuid(), r.replacement.id.uuid()]
                    .into_iter()
                    .chain(r.replacement.postings.iter().map(|p| p.id.uuid()))
            }))
            .collect();
        let taken: BTreeSet<uuid::Uuid> = state
            .records
            .keys()
            .map(|id| id.uuid())
            .chain(index.recognitions.keys().map(|id| id.uuid()))
            .chain(
                index
                    .recognitions
                    .values()
                    .flatten()
                    .flat_map(|e| &e.postings)
                    .map(|p| p.original.id.uuid()),
            )
            .collect();
        if added.iter().any(|id| taken.contains(id)) {
            return Err(EngineError::refused("reemissions"));
        }
        let drafts = adopt_drafts(
            &lookup,
            std::iter::once(&request.opening).chain(&backfill.movements),
            old.id,
            &added,
        )?;
        // A draft posts to clearing exactly when its leg joins a transfer
        // family, against a clearing account that family already uses.
        let mut revisions = Vec::new();
        for (_, recognition) in &drafts {
            let mut cleared = false;
            for p in &recognition.postings {
                cleared |= clearing(&lookup, p.account_id)?;
            }
            let join = joined
                .iter()
                .find(|(_, leg, _)| recognition.leg_ids.contains(&leg.id));
            match (join, recognition.postings.as_slice()) {
                (None, _) if !cleared => {}
                (Some((join, leg, head)), [anchor, counter])
                    if anchor.account_id == c.account_id
                        && clearing(&lookup, counter.account_id)?
                        && originals.iter().any(|r| {
                            head.recognitions.contains(&r.id)
                                && r.postings
                                    .iter()
                                    .any(|p| p.account_id == counter.account_id)
                        }) =>
                {
                    revisions.push(joined_revision(
                        head,
                        join,
                        leg,
                        recognition.id,
                        &backfill.reemissions,
                    )?);
                }
                _ => return Err(EngineError::refused("backfill")),
            }
        }
        let mut touched: BTreeSet<_> = old_opening.postings.iter().map(|p| p.account_id).collect();
        touched.extend(
            drafts
                .iter()
                .map(|(_, r)| r)
                .chain(backfill.reemissions.iter().map(|r| &r.replacement))
                .flat_map(|r| &r.postings)
                .map(|p| p.account_id),
        );
        let approved: BTreeSet<_> = request.approved_accounts.iter().copied().collect();
        if approved.len() != request.approved_accounts.len() || approved != touched {
            return Err(EngineError::refused("approved_accounts"));
        }
        let residual = residual(c, old_opening, drafts.iter().map(|(_, r)| r))?;
        if residual.coefficient != 0 {
            return Ok(SegmentPreviewV1::UnresolvedResidual(residual));
        }
        let (records, replacement): (Vec<_>, Vec<_>) = drafts.into_iter().unzip();
        let Some((opening, included)) = replacement.split_first() else {
            return Err(EngineError::refused("opening"));
        };
        let successor = AccountingSegmentV1 {
            id: basis.segment_id,
            component: c.id,
            prior_segment: Some(prior.id),
            opening: opening.id,
            included_activity: included.iter().map(|r| r.id).collect(),
            replacement_closure: std::iter::once(prior.opening)
                .chain(backfill.reemissions.iter().map(|r| r.original))
                .collect(),
            approved_accounts: request.approved_accounts.clone(),
            residual_disposition: SourceValue::Absent,
        };
        let retire = CorrectionV1 {
            active_recognition: prior.opening,
            replacement,
            remapping: vec![],
            reason: "Replace the segment opening at an earlier proven boundary".into(),
        };
        let corrections: Vec<_> = std::iter::once(retire).chain(reissues).collect();
        // Claims in the changed scope are invalidated in this commit.
        // Organization on the old opening's legs needs the owner's decision.
        let retired_revisions = joined.iter().map(|(join, _, _)| join.prior_revision);
        let change = Change::new(
            state,
            &corrections,
            old.legs.iter().copied(),
            [prior.id.into(), old.id.into(), old.event_id.into()]
                .into_iter()
                .chain(retired_revisions.clone().map(RecordId::from)),
        )?;
        let Dependents { claims, questions } = dependents::assess(state, &change)?;
        if !questions.is_empty() {
            return Ok(SegmentPreviewV1::NeedsOrganizationDecision(questions));
        }
        let invalidations = [prior.id.into(), prior.opening.into()]
            .into_iter()
            .chain(old.legs.iter().map(|l| RecordId::from(*l)))
            .chain(retired_revisions.map(RecordId::from))
            .chain(backfill.reemissions.iter().map(|r| r.original.into()))
            .chain(claims)
            .collect();
        let mut records: Vec<_> = records.into_iter().flatten().collect();
        records.extend(
            backfill
                .reemissions
                .iter()
                .map(|r| AuthoritativeRecordV1::Recognition(r.replacement.clone())),
        );
        records.extend(
            revisions
                .into_iter()
                .map(AuthoritativeRecordV1::AssociationRevision),
        );
        records.push(AuthoritativeRecordV1::AccountingSegment(successor));
        records.extend(backfill.reemissions.iter().map(|r| {
            AuthoritativeRecordV1::SegmentReemission(SegmentReemissionV1 {
                id: r.id,
                schema_version: 1,
                segment: basis.segment_id,
                original: r.original,
                replacement: r.replacement.id,
            })
        }));
        Ok(ready(records, invalidations, corrections))
    }
}
/// Ordinary adoption refuses activity at or before an opening's cutoff, so
/// the old opening is the only recognition through it that the closure takes.
fn only_opening(
    index: &AccountingIndexV1,
    opening: RecognitionId,
    account: AccountId,
    cutoff: Date,
) -> Result<(), EngineError> {
    for (id, entries) in &index.recognitions {
        if *id == opening || index.reversed.contains(id) {
            continue;
        }
        for posting in entries.iter().flat_map(|e| &e.postings) {
            let posting = &posting.original;
            if posting.account_id == account
                && civil(&posting.effective).is_ok_and(|day| day <= cutoff)
            {
                return Err(EngineError::version());
            }
        }
    }
    Ok(())
}
/// The new opening plus the backfill on the anchored account, minus the old
/// opening, in the account's unit.
fn residual<'r>(
    c: &AccountComponentV1,
    old: &RecognitionV1,
    added: impl Iterator<Item = &'r RecognitionV1>,
) -> Result<Amount, EngineError> {
    let on_account = |r: &RecognitionV1| {
        r.postings
            .iter()
            .filter(|p| p.account_id == c.account_id)
            .try_fold(Amount::new(0, 0, c.unit_id)?, |total, p| {
                total.checked_add(&p.amount)
            })
    };
    let mut residual = on_account(old)?.checked_neg()?;
    for r in added {
        residual = residual.checked_add(&on_account(r)?)?;
    }
    residual.normalized()
}
/// The ready preview of `records`, unless C04 cannot commit them with the
/// plan's frozen manifest.
fn ready(
    records: Vec<AuthoritativeRecordV1>,
    invalidations: Vec<RecordId>,
    corrections: Vec<CorrectionV1>,
) -> SegmentPreviewV1 {
    let commit_records = records.len().saturating_add(1);
    if commit_records > MAX_COMMIT_ITEMS {
        return SegmentPreviewV1::TooManyRecords {
            records: commit_records,
            limit: MAX_COMMIT_ITEMS,
        };
    }
    SegmentPreviewV1::Ready(Box::new(DecisionPlan {
        records,
        invalidations,
        accounting: AccountingIntent::Corrections(corrections),
    }))
}
/// The active segment a replacement retires, its opening's adoption, basis
/// and cutoff, and its opening.
struct Retired<'s> {
    prior: &'s AccountingSegmentV1,
    component: &'s AccountComponentV1,
    adoption: &'s ActivityAdoptionV1,
    basis: &'s OpeningBasisV1,
    cutoff: Date,
    opening: &'s RecognitionV1,
}
/// Replace a quantity account's segment with an earlier holdings-based
/// opening and backfilled trades of its position. The plan reverses the old
/// opening and adds the new opening and each trade, then reverses each live
/// allocation that read the position's lots from the new cutoff: disposal
/// bases in disposal order, then lot transfers by departure (ruling G4 on
/// #31). The owner adopts fresh previews afterwards.
fn replace_quantity(
    lookup: &Lookup,
    request: &SegmentReplacementV1,
    old: &Retired,
) -> Result<SegmentPreviewV1, EngineError> {
    let state = lookup.state;
    let index = state.accounting.as_ref().ok_or_else(incomplete)?;
    let (prior, c) = (old.prior, old.component);
    // Only trades move a security quantity.
    let SegmentBackfillV1::Trades(requested) = &request.backfill else {
        return Err(EngineError::refused("backfill"));
    };
    if requested.len() > 4096 {
        return Err(EngineError::refused("backfill"));
    }
    let Some((component, _, basis, new_cutoff)) = opening_basis(lookup, &request.opening)? else {
        return Err(EngineError::refused("opening"));
    };
    if component.id != c.id {
        return Err(EngineError::refused("opening.status.kind.component_id").naming(component.id));
    }
    if new_cutoff > old.cutoff {
        return Err(EngineError::refused("opening.status.kind.cutoff"));
    }
    if state.records.contains_key(&basis.segment_id.into()) {
        return Err(EngineError::refused("opening.status.kind.segment_id").naming(basis.segment_id));
    }
    // Like an initial opening, a new cutoff before the security's latest
    // split is refused: that split already posted the quantity held then.
    let position = crate::investments::holdings::position_of(state, c.account_id)?;
    crate::investments::actions::after_splits(state, position.security, &basis.cutoff)?;
    only_opening(index, prior.opening, c.account_id, old.cutoff)?;
    let reached = crate::investments::basis::dependent(state, position.id, new_cutoff)?;
    let allocations: Vec<RecognitionId> = reached
        .bases
        .iter()
        .map(|b| b.recognition)
        .chain(reached.transfers.iter().filter_map(|t| t.recognition))
        .collect();
    // C05 reverses each native entry of a retired recognition and adds one
    // entry for the new opening and one for each trade.
    let entries = |id| index.recognitions.get(id).map_or(0, Vec::len);
    let operations = allocations.iter().fold(
        entries(&prior.opening)
            .saturating_add(1)
            .saturating_add(requested.len()),
        |n, id| n.saturating_add(entries(id)),
    );
    if operations > MAX_CLOSURE_OPERATIONS {
        return Ok(SegmentPreviewV1::TooLarge {
            operations,
            limit: MAX_CLOSURE_OPERATIONS,
        });
    }
    // Each trade is planned as a new trade against the prior prefix, except
    // that the old opening no longer bounds it or owns what it included.
    let released = crate::investments::quantity::released(state, old.adoption.id);
    let within = |day: Date| day > new_cutoff && day <= old.cutoff;
    let mut trades = Vec::new();
    let mut added: Vec<uuid::Uuid> = Vec::new();
    for trade in requested {
        let SourceValue::Known(quantity) = &trade.quantity else {
            return Err(EngineError::refused("trades"));
        };
        if trade.position != position.id || !within(civil(&quantity.leg.effective)?) {
            return Err(EngineError::refused("trades"));
        }
        for source in &quantity.sources {
            if !within(source_time(lookup, source, ObservationKind::Movement)?) {
                return Err(EngineError::refused("trades"));
            }
        }
        let plan = crate::investments::InvestmentEngine::recognize(&released, trade)?;
        let AccountingIntent::Recognitions(recognitions) = plan.accounting else {
            return Err(EngineError::refused("trades"));
        };
        let Ok([recognition]) = <[_; 1]>::try_from(recognitions) else {
            return Err(EngineError::refused("trades"));
        };
        for record in &plan.records {
            added.push(
                crate::correction::record_id(record)
                    .ok_or_else(|| EngineError::refused("trades"))?
                    .uuid(),
            );
        }
        added.push(recognition.lineage.uuid());
        added.extend(recognition.postings.iter().map(|p| p.id.uuid()));
        trades.push((plan.records, recognition));
    }
    // Each fact the old opening included moves exactly once: to a trade's
    // sources or to the new opening's inclusion map. No fact moves twice.
    let mut moved = BTreeMap::<_, usize>::new();
    let sources = requested.iter().flat_map(|t| {
        let sides = [&t.cash, &t.quantity];
        sides.into_iter().filter_map(|side| match side {
            SourceValue::Known(leg) => Some(&leg.sources),
            _ => None,
        })
    });
    for source in basis.included_activity.iter().chain(sources.flatten()) {
        let count = moved.entry(fact_in(lookup, source)?).or_default();
        *count = count.saturating_add(1);
    }
    for source in &old.basis.included_activity {
        if !moved.contains_key(&fact_in(lookup, source)?) {
            return Err(EngineError::refused("trades"));
        }
    }
    if moved.values().any(|count| *count != 1) {
        return Err(EngineError::refused("trades"));
    }
    let [(opening_records, opening)] = adopt_drafts(
        lookup,
        std::iter::once(&request.opening),
        old.adoption.id,
        &added,
    )?
    .try_into()
    .map_err(|_| EngineError::refused("opening"))?;
    let mut touched: BTreeSet<_> = old.opening.postings.iter().map(|p| p.account_id).collect();
    for r in std::iter::once(&opening).chain(trades.iter().map(|(_, r)| r)) {
        touched.extend(r.postings.iter().map(|p| p.account_id));
    }
    for id in &allocations {
        let Some(AuthoritativeRecordV1::Recognition(r)) = state.records.get(&(*id).into()) else {
            return Err(incomplete());
        };
        touched.extend(r.postings.iter().map(|p| p.account_id));
    }
    let approved: BTreeSet<_> = request.approved_accounts.iter().copied().collect();
    if approved.len() != request.approved_accounts.len() || approved != touched {
        return Err(EngineError::refused("approved_accounts"));
    }
    let residual = residual(
        c,
        old.opening,
        std::iter::once(&opening).chain(trades.iter().map(|(_, r)| r)),
    )?;
    if residual.coefficient != 0 {
        return Ok(SegmentPreviewV1::UnresolvedResidual(residual));
    }
    let successor = AccountingSegmentV1 {
        id: basis.segment_id,
        component: c.id,
        prior_segment: Some(prior.id),
        opening: opening.id,
        included_activity: trades.iter().map(|(_, r)| r.id).collect(),
        replacement_closure: std::iter::once(prior.opening)
            .chain(allocations.iter().copied())
            .collect(),
        approved_accounts: request.approved_accounts.clone(),
        residual_disposition: SourceValue::Absent,
    };
    let (records, recognitions): (Vec<_>, Vec<_>) = std::iter::once((opening_records, opening))
        .chain(trades)
        .unzip();
    let retire = CorrectionV1 {
        active_recognition: prior.opening,
        replacement: recognitions,
        remapping: vec![],
        reason: "Replace the segment opening at an earlier proven boundary".into(),
    };
    let corrections: Vec<_> = std::iter::once(retire)
        .chain(allocations.iter().map(|&active_recognition| CorrectionV1 {
            active_recognition,
            replacement: vec![],
            remapping: vec![],
            reason: "Reverse an allocation that read the replaced opening's lots".into(),
        }))
        .collect();
    // The old opening's records and each reversed allocation retire with the
    // reversed recognitions. Claims in the changed scope are invalidated in
    // this commit; organization on the old opening's legs needs the owner's
    // decision.
    let retired_allocations = reached
        .bases
        .iter()
        .map(|b| RecordId::from(b.id))
        .chain(reached.transfers.iter().map(|t| RecordId::from(t.id)));
    let change = Change::new(
        state,
        &corrections,
        old.adoption.legs.iter().copied(),
        [
            prior.id.into(),
            old.adoption.id.into(),
            old.adoption.event_id.into(),
        ]
        .into_iter()
        .chain(retired_allocations),
    )?;
    let Dependents { claims, questions } = dependents::assess(state, &change)?;
    if !questions.is_empty() {
        return Ok(SegmentPreviewV1::NeedsOrganizationDecision(questions));
    }
    // A reversed lot transfer is invalidated, so it no longer moves lots
    // even when it posted nothing.
    let invalidations = [prior.id.into(), prior.opening.into()]
        .into_iter()
        .chain(old.adoption.legs.iter().map(|l| RecordId::from(*l)))
        .chain(allocations.iter().map(|id| RecordId::from(*id)))
        .chain(reached.transfers.iter().map(|t| RecordId::from(t.id)))
        .chain(claims)
        .collect();
    let mut records: Vec<_> = records.into_iter().flatten().collect();
    records.push(AuthoritativeRecordV1::AccountingSegment(successor));
    Ok(ready(records, invalidations, corrections))
}
/// Replay re-admits a successor segment only by deriving the same plan again
/// from the prior prefix. The commit holds exactly that plan, then its manifest.
pub(crate) fn readmit(
    prior: &DomainState,
    next: &DomainState,
    commit: &DomainCommitV1,
    successor: &AccountingSegmentV1,
) -> Result<(), EngineError> {
    let mut owners = BTreeMap::<RecognitionId, Vec<&ActivityAdoptionV1>>::new();
    let mut traded = BTreeMap::<RecognitionId, Vec<&TradeV1>>::new();
    for record in next.records.values() {
        match record {
            AuthoritativeRecordV1::ActivityAdoption(a) => {
                if let Some(id) = a.recognition() {
                    owners.entry(id).or_default().push(a);
                }
            }
            AuthoritativeRecordV1::Trade(t) => traded.entry(t.recognition).or_default().push(t),
            _ => {}
        }
    }
    let draft = |id: RecognitionId, field: &'static str| match owners.get(&id).map(Vec::as_slice) {
        Some([owner]) => restore(next, owner),
        _ => Err(EngineError::refused(field).naming(id)),
    };
    // A quantity successor's included activity is its backfilled trades.
    let mut movements = Vec::new();
    let mut trades = Vec::new();
    for id in &successor.included_activity {
        match traded.get(id).map(Vec::as_slice) {
            Some([trade]) => trades.push(trade_request(next, trade)?),
            None => movements.push(draft(*id, "included_activity")?),
            _ => return Err(EngineError::refused("included_activity").naming(*id)),
        }
    }
    // Each joined family's new revision adds the backfilled leg and its
    // relationship evidence last.
    let mut transfers = Vec::new();
    let mut reemissions = Vec::new();
    for record in &commit.records {
        match record {
            AuthoritativeRecordV1::AssociationRevision(r) => {
                let leg = *r
                    .legs
                    .last()
                    .ok_or_else(|| EngineError::refused("legs").naming(r.id))?;
                let edge = r.captured_allocations.last().filter(|e| e.leg == leg);
                transfers.push(TransferJoinV1 {
                    revision: r.id,
                    prior_revision: r
                        .prior_revision
                        .ok_or_else(|| EngineError::refused("prior_revision").naming(r.id))?,
                    leg,
                    source: edge
                        .ok_or_else(|| EngineError::refused("captured_allocations").naming(r.id))?
                        .source
                        .clone(),
                });
            }
            AuthoritativeRecordV1::SegmentReemission(link) => {
                let Some(AuthoritativeRecordV1::Recognition(again)) =
                    next.records.get(&link.replacement.into())
                else {
                    return Err(EngineError::refused("replacement").naming(link.id));
                };
                reemissions.push(ReemissionV1 {
                    id: link.id,
                    original: link.original,
                    replacement: again.clone(),
                });
            }
            _ => {}
        }
    }
    let Some(AuthoritativeRecordV1::AccountComponent(component)) =
        prior.records.get(&successor.component.into())
    else {
        return Err(incomplete());
    };
    let backfill = if Lookup::new(prior).unit(component.unit_id)?.kind == UnitKind::Security {
        if !movements.is_empty() {
            return Err(EngineError::refused("included_activity").naming(successor.id));
        }
        if !transfers.is_empty() || !reemissions.is_empty() {
            return Err(EngineError::refused("records").naming(successor.id));
        }
        SegmentBackfillV1::Trades(trades)
    } else {
        if !trades.is_empty() {
            return Err(EngineError::refused("included_activity").naming(successor.id));
        }
        SegmentBackfillV1::Movements(MovementBackfillV1 {
            movements,
            transfers,
            reemissions,
        })
    };
    let request = SegmentReplacementV1 {
        prior_segment: successor
            .prior_segment
            .ok_or_else(|| EngineError::refused("prior_segment").naming(successor.id))?,
        opening: draft(successor.opening, "opening")?,
        approved_accounts: successor.approved_accounts.clone(),
        backfill,
    };
    let SegmentPreviewV1::Ready(plan) = SegmentEngine::replace(prior, &request)? else {
        return Err(EngineError::refused("id").naming(successor.id));
    };
    let [
        records @ ..,
        AuthoritativeRecordV1::FrozenAccountingManifest(_),
    ] = commit.records.as_slice()
    else {
        return Err(EngineError::refused("id").naming(successor.id));
    };
    if records != plan.records.as_slice() {
        return Err(EngineError::refused("records").naming(successor.id));
    }
    if commit.command_result.effects.invalidations != plan.invalidations {
        return Err(
            EngineError::refused("command_result.effects.invalidations").naming(successor.id)
        );
    }
    Ok(())
}
