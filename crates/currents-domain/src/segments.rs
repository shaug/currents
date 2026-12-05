//! Evidence-supported openings and one-component segment replacement.
use crate::{
    associations::IdentityEngine,
    catalog::{incomplete, journal_sign},
    dependents::{self, Change, Dependents, OrganizationQuestionV1},
    investments::replay::trade_request,
    recognition::{Admission, adopt_drafts, fact, restore},
};
use currents_types::{
    accounting::{AccountingIndex, MAX_CLOSURE_OPERATIONS, MAX_COMMIT_ITEMS},
    amount::Amount,
    associations::{
        AssociationRevisionV1, CapturedFacetAllocationV1, FacetAllocationModeV1,
        RelationshipFacetRoleV1, RelationshipSourceStatusV1,
    },
    errors::{ClosureSizeV1, CommitSizeV1, EngineError, ErrorClass, ErrorDetailV1},
    evidence::{ObservationKind, RelationshipKind},
    ids::{AccountId, CaptureId, ComponentId, Count, RecognitionId, RecordId},
    investments::TradeV1,
    ledger::{
        AccountComponentV1, AccountingSegmentV1, CorrectionV1, FinancialLegV1, RecognitionV1,
        SegmentReemissionV1, UnitKind,
    },
    recognition::{
        AccountOriginV1, ActivityAdoptionV1, ActivityKindV1, ActivityRequestV1, ControlRoleV1,
        OpeningBasisV1, PostedActivityV1, RecognitionTermsV1, SourceFacetBindingV1,
    },
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, DomainCommitV1},
    segments::{
        MovementBackfillV1, ReemissionV1, SegmentBackfillV1, SegmentReplacementV1, TransferJoinV1,
    },
    state::{DomainState, Transition},
    time::{Date, SourceValue, TemporalValue},
};
use std::collections::{BTreeMap, BTreeSet};
fn civil(value: &TemporalValue) -> Result<Date, EngineError> {
    match value {
        TemporalValue::Date { civil, .. } => Ok(*civil),
        _ => Err(incomplete()),
    }
}
fn source_time(
    state: &DomainState,
    binding: &SourceFacetBindingV1,
    kind: ObservationKind,
) -> Result<Date, EngineError> {
    fact(state, binding)?;
    let Some(p) = state.records().find(binding.parse_product) else {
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
    state: &'s DomainState,
    request: &'r ActivityRequestV1,
) -> Result<Option<Basis<'s, 'r>>, EngineError> {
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
    let Some(c) = state.records().find(opening.component_id) else {
        return Err(incomplete());
    };
    if c.account_id != leg.leg.account_id {
        return Err(EngineError::refused("legs").naming(leg.leg.id));
    }
    if c.unit_id != opening.amount.unit_id() {
        return Err(EngineError::refused("status.kind.amount").naming(c.id));
    }
    if !matches!(c.opening_boundary, SourceValue::Unknown)
        || crate::catalog::CatalogEngine::current(state, c.id)?.origin != AccountOriginV1::External
    {
        return Err(EngineError::refused("status.kind.component_id").naming(c.id));
    }
    if journal_sign(c.normal_sign, opening.amount)? != leg.leg.movement {
        return Err(EngineError::refused("status.kind.amount").naming(c.id));
    }
    if opening.evidence.amount != opening.amount {
        return Err(EngineError::refused("status.kind.evidence"));
    }
    if leg.sources != vec![opening.evidence.clone()] {
        return Err(EngineError::refused("legs").naming(leg.leg.id));
    }
    let cutoff = civil(&opening.cutoff)?;
    // A security quantity opens from the holding a snapshot lists for its
    // position on the cutoff; every other account from a balance.
    let evidence = if crate::catalog::unit(state, c.unit_id)?.kind == UnitKind::Security {
        crate::investments::holdings::opening_evidence(state, c, &opening.evidence, cutoff)?;
        ObservationKind::Holding
    } else {
        ObservationKind::Balance
    };
    if source_time(state, &opening.evidence, evidence)? != cutoff {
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
        if source.amount.unit_id() != c.unit_id
            || source_time(state, source, ObservationKind::Movement)? > cutoff
            || !facts.insert(fact(state, source)?)
        {
            return Err(EngineError::refused("status.kind.included_activity"));
        }
    }
    Ok(Some((c, terms, opening, cutoff)))
}
/// The segment an opening adoption anchors: a new one when `mode` admits
/// the adoption, which then is its component's first activity, or the one
/// retained history already holds when `mode` audits it.
pub(crate) fn initial(
    state: &DomainState,
    request: &ActivityRequestV1,
    mode: Admission,
) -> Result<Option<AccountingSegmentV1>, EngineError> {
    let Some((c, terms, opening, _)) = opening_basis(state, request)? else {
        return Ok(None);
    };
    if mode != Admission::Audit
        && (state
            .records()
            .of::<AccountingSegmentV1>()
            .any(|s| s.component == c.id)
            || state
                .records()
                .of::<RecognitionV1>()
                .any(|r| r.postings.iter().any(|p| p.account_id == c.account_id)))
    {
        return Err(incomplete());
    }
    // Like a trade's quantity, a new quantity opening dated before the
    // security's latest split is refused. A split after a retained opening
    // already counted its quantity.
    if mode != Admission::Audit
        && crate::catalog::unit(state, c.unit_id)?.kind == UnitKind::Security
    {
        let position = crate::investments::holdings::position_of(state, c.account_id)?;
        crate::investments::actions::after_splits(state, position.security, &opening.cutoff)?;
    }
    if mode == Admission::Audit {
        // Retained history must still hold one linear chain per component.
        active(state, c.id)?;
        let Some(anchor) = state.records().find(opening.segment_id) else {
            return Err(incomplete());
        };
        if anchor.component != c.id || anchor.opening != terms.recognition_id {
            return Err(EngineError::refused("status.kind.segment_id").naming(anchor.id));
        }
        if let Some(prior) = anchor.prior_segment {
            // Replay admitted this successor by deriving its whole plan again.
            // The native index proves that the opening it replaced is reversed.
            let Some(prior) = state.records().find(prior) else {
                return Err(incomplete());
            };
            let index = state.accounting().ok_or_else(incomplete)?;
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
    for s in state.records().of::<AccountingSegmentV1>() {
        if s.component != component {
            continue;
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
    for a in state.records().openings() {
        let Some(opening) = a.opening() else {
            continue;
        };
        let Some(c) = state.records().find(opening.component_id) else {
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
impl SegmentPreviewV1 {
    /// The ready plan, or the refusal that states why there is none: the
    /// residual, the records and legs the owner must decide on first, or the
    /// size that passes its limit.
    pub fn into_plan(self) -> Result<DecisionPlan, EngineError> {
        let size = |n: usize| Count(u64::try_from(n).unwrap_or(u64::MAX));
        Err(match self {
            Self::Ready(plan) => return Ok(*plan),
            Self::UnresolvedResidual(amount) => EngineError {
                class: ErrorClass::Unbalanced,
                ..EngineError::refused("opening")
            }
            .with_detail(ErrorDetailV1::Residual(amount)),
            Self::NeedsOrganizationDecision(questions) => {
                dependents::organized(&questions, "prior_segment")
            }
            Self::TooLarge { operations, limit } => EngineError::refused("backfill").with_detail(
                ErrorDetailV1::TooLarge(ClosureSizeV1 {
                    operations: size(operations),
                    limit: size(limit),
                }),
            ),
            Self::TooManyRecords { records, limit } => EngineError::refused("backfill")
                .with_detail(ErrorDetailV1::TooManyRecords(CommitSizeV1 {
                    records: size(records),
                    limit: size(limit),
                })),
        })
    }
}
fn clearing(state: &DomainState, account: AccountId) -> Result<bool, EngineError> {
    let component = state
        .records()
        .of::<AccountComponentV1>()
        .find(|c| c.account_id == account)
        .ok_or_else(incomplete)?;
    Ok(matches!(
        crate::catalog::CatalogEngine::current(state, component.id)?.origin,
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
    let unit = leg.movement.unit_id();
    let fact = IdentityEngine::captured_facet(state, &join.source, unit)?;
    if fact.status != RelationshipSourceStatusV1::Posted
        || fact.role != RelationshipFacetRoleV1::Movement
        || fact.effective != leg.effective
        || fact.amount != leg.movement
        || head.captured_allocations.is_empty()
    {
        return Err(EngineError::refused("backfill.transfers").naming(join.revision));
    }
    let source = |capture: CaptureId| {
        state
            .records()
            .find(capture)
            .map(|c| &c.source)
            .ok_or_else(|| EngineError::refused("backfill.transfers").naming(capture))
    };
    let joined_source = source(join.source.capture)?;
    for edge in &head.captured_allocations {
        let held = IdentityEngine::retained_facet(state, &edge.source, edge.allocated.unit_id())?;
        if source(edge.source.capture)? != joined_source || held.group != fact.group {
            return Err(EngineError::refused("backfill.transfers").naming(join.revision));
        }
    }
    if crate::associations::held_facts(state, heads.values())?.contains(&fact.fact_key) {
        return Err(EngineError::refused("backfill.transfers").naming(join.revision));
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
        if residuals.insert(amount.unit_id(), *amount).is_some() {
            return Err(EngineError::refused("backfill.transfers").naming(head.id));
        }
    }
    let unit = leg.movement.unit_id();
    let residual = residuals.entry(unit).or_insert(Amount::zero(unit));
    *residual = residual.checked_add(&leg.movement, "backfill.transfers")?;
    let again = |id: &RecognitionId| {
        reemissions
            .iter()
            .find(|r| r.original == *id)
            .map(|r| r.replacement.id)
            .ok_or_else(|| EngineError::refused("backfill.reemissions").naming(*id))
    };
    Ok(AssociationRevisionV1 {
        id: join.revision,
        revision: crate::organization::next_revision(
            join.revision,
            Some((head.id, &head.revision)),
        )?,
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
        residuals: residuals.values().copied().collect(),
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
        let index = state.accounting().ok_or_else(incomplete)?;
        if index.prefix.through != state.through()
            || index.prefix.domain_digest != state.domain_digest()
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
                if let Some(original) = state.records().find(again.original)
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
        let Some(prior) = state.records().find(request.prior_segment) else {
            return Err(incomplete());
        };
        // A replaced segment is no longer active, so it cannot be replaced again.
        if active(state, prior.component)? != Some(prior) {
            return Err(EngineError::refused("prior_segment").naming(prior.id));
        }
        let Some(c) = state.records().find(prior.component) else {
            return Err(incomplete());
        };
        let mut owners = state
            .records()
            .of::<ActivityAdoptionV1>()
            .filter(|a| a.recognition() == Some(prior.opening));
        let (Some(old), None) = (owners.next(), owners.next()) else {
            return Err(EngineError::refused("prior_segment").naming(prior.id));
        };
        let Some(old_basis) = old.opening().filter(|o| o.segment_id == prior.id) else {
            return Err(EngineError::refused("prior_segment").naming(prior.id));
        };
        let old_cutoff = civil(&old_basis.cutoff)?;
        let Some(old_opening) = state.records().find(prior.opening) else {
            return Err(incomplete());
        };
        if index.reversed.contains(&prior.opening)
            || !index.recognitions.contains_key(&prior.opening)
        {
            return Err(EngineError::refused("prior_segment").naming(prior.id));
        }
        let retired = Retired {
            prior,
            component: c,
            adoption: old,
            basis: old_basis,
            cutoff: old_cutoff,
            opening: old_opening,
        };
        // A quantity account's backfill is trades, and it reorders the lots
        // that disposal bases and lot transfers read.
        if crate::catalog::unit(state, c.unit_id)?.kind == UnitKind::Security {
            return replace_quantity(state, request, &retired);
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
        let (basis, new_cutoff) = new_opening(state, request, &retired)?;
        let within = |day: Date| {
            if day <= new_cutoff || day > old_cutoff {
                Err(EngineError::refused("backfill.movements"))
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
                within(source_time(state, source, ObservationKind::Movement)?)?;
            }
        }
        only_opening(index, prior.opening, c.account_id, old_cutoff)?;
        // Each joined family adds its current recognitions to the closure.
        let heads = crate::associations::current_heads(state);
        let mut joined = Vec::new();
        let mut derived = BTreeSet::new();
        let mut families = BTreeSet::new();
        for join in &backfill.transfers {
            let head = heads
                .values()
                .find(|h| h.id == join.prior_revision)
                .ok_or_else(|| {
                    EngineError::refused("backfill.transfers").naming(join.prior_revision)
                })?;
            // Payroll and duplicate families are outside this replacement.
            if head.kind != RelationshipKind::Transfer {
                return Err(EngineError::version());
            }
            let mut drafts = backfill
                .movements
                .iter()
                .filter(|d| d.legs.iter().any(|l| l.leg.id == join.leg));
            let (Some(draft), None) = (drafts.next(), drafts.next()) else {
                return Err(EngineError::refused("backfill.transfers").naming(join.revision));
            };
            let [leg] = draft.legs.as_slice() else {
                return Err(EngineError::refused("backfill.movements"));
            };
            if !families.insert(head.revision.identity)
                || joined.iter().any(|(_, l, _)| *l == &leg.leg)
            {
                return Err(EngineError::refused("backfill.transfers").naming(join.revision));
            }
            derived.extend(head.recognitions.iter().copied());
            join_evidence(state, &heads, head, join, &leg.leg)?;
            joined.push((join, &leg.leg, head));
        }
        // The request names exactly the derived closure, each recognition once.
        let mut named = BTreeSet::new();
        for again in &backfill.reemissions {
            if !named.insert(again.original) {
                return Err(EngineError::refused("backfill.reemissions").naming(again.original));
            }
        }
        if named != derived {
            return Err(EngineError::refused("backfill.reemissions"));
        }
        // Each re-emission is an identity-only correction of its original.
        let mut originals = Vec::new();
        let mut reissues = Vec::new();
        for again in &backfill.reemissions {
            let Some(original) = state.records().find(again.original) else {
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
        let sources = backfill
            .movements
            .iter()
            .flat_map(|d| d.legs.iter().flat_map(|l| &l.sources));
        moved_once(state, &retired, basis, sources, "backfill.movements")?;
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
            .records()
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
            return Err(EngineError::refused("backfill.reemissions"));
        }
        let drafts = adopt_drafts(
            state,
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
                cleared |= clearing(state, p.account_id)?;
            }
            let join = joined
                .iter()
                .find(|(_, leg, _)| recognition.leg_ids.contains(&leg.id));
            match (join, recognition.postings.as_slice()) {
                (None, _) if !cleared => {}
                (Some((join, leg, head)), [anchor, counter])
                    if anchor.account_id == c.account_id
                        && clearing(state, counter.account_id)?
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
                _ => return Err(EngineError::refused("backfill.movements")),
            }
        }
        // Each joined family's prior revision retires.
        let retired_revisions: Vec<RecordId> = joined
            .iter()
            .map(|(join, _, _)| join.prior_revision.into())
            .collect();
        let closure = Closure {
            corrections: reissues,
            retired: retired_revisions.clone(),
            invalidated: retired_revisions
                .into_iter()
                .chain(backfill.reemissions.iter().map(|r| r.original.into()))
                .collect(),
            records: backfill
                .reemissions
                .iter()
                .map(|r| AuthoritativeRecordV1::Recognition(r.replacement.clone()))
                .chain(
                    revisions
                        .into_iter()
                        .map(AuthoritativeRecordV1::AssociationRevision),
                )
                .collect(),
            links: backfill
                .reemissions
                .iter()
                .map(|r| {
                    AuthoritativeRecordV1::SegmentReemission(SegmentReemissionV1 {
                        id: r.id,
                        segment: basis.segment_id,
                        original: r.original,
                        replacement: r.replacement.id,
                    })
                })
                .collect(),
        };
        successor_plan(state, request, &retired, basis, drafts, closure)
    }
}
/// The new opening of a replacement and its cutoff: an opening of the
/// retired segment's component, at a cutoff no later than the old one,
/// under a segment ID no record holds.
fn new_opening<'r>(
    state: &DomainState,
    request: &'r SegmentReplacementV1,
    old: &Retired,
) -> Result<(&'r OpeningBasisV1, Date), EngineError> {
    let Some((component, _, basis, cutoff)) = opening_basis(state, &request.opening)? else {
        return Err(EngineError::refused("opening"));
    };
    if component.id != old.component.id {
        return Err(EngineError::refused("opening.status.kind.component_id").naming(component.id));
    }
    if cutoff > old.cutoff {
        return Err(EngineError::refused("opening.status.kind.cutoff"));
    }
    if state.records().contains_key(&basis.segment_id.into()) {
        return Err(EngineError::refused("opening.status.kind.segment_id").naming(basis.segment_id));
    }
    Ok((basis, cutoff))
}
/// Each fact the old opening included moves exactly once: to the
/// backfill's `sources` or to the new opening's inclusion map. No fact
/// moves twice. A refusal names `field`, the backfill.
fn moved_once<'a>(
    state: &DomainState,
    old: &Retired,
    new: &'a OpeningBasisV1,
    sources: impl Iterator<Item = &'a SourceFacetBindingV1>,
    field: &'static str,
) -> Result<(), EngineError> {
    let mut moved = BTreeSet::new();
    for source in new.included_activity.iter().chain(sources) {
        if !moved.insert(fact(state, source)?) {
            return Err(EngineError::refused(field));
        }
    }
    for source in &old.basis.included_activity {
        if !moved.contains(&fact(state, source)?) {
            return Err(EngineError::refused(field));
        }
    }
    Ok(())
}
/// Ordinary adoption refuses activity at or before an opening's cutoff, so
/// the old opening is the only recognition through it that the closure takes.
fn only_opening(
    index: &AccountingIndex,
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
            .try_fold(Amount::zero(c.unit_id), |total, p| {
                total.checked_add(&p.amount, "opening")
            })
    };
    let mut residual = on_account(old)?.checked_neg()?;
    for r in added {
        residual = residual.checked_add(&on_account(r)?, "opening")?;
    }
    Ok(residual)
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
    state: &DomainState,
    request: &SegmentReplacementV1,
    old: &Retired,
) -> Result<SegmentPreviewV1, EngineError> {
    let index = state.accounting().ok_or_else(incomplete)?;
    let (prior, c) = (old.prior, old.component);
    // Only trades move a security quantity.
    let SegmentBackfillV1::Trades(requested) = &request.backfill else {
        return Err(EngineError::refused("backfill"));
    };
    if requested.len() > 4096 {
        return Err(EngineError::refused("backfill"));
    }
    let (basis, new_cutoff) = new_opening(state, request, old)?;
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
        let Some(quantity) = &trade.quantity else {
            return Err(EngineError::refused("backfill"));
        };
        if trade.position != position.id || !within(civil(&quantity.leg.effective)?) {
            return Err(EngineError::refused("backfill"));
        }
        for source in &quantity.sources {
            if !within(source_time(state, source, ObservationKind::Movement)?) {
                return Err(EngineError::refused("backfill"));
            }
        }
        let plan = crate::investments::InvestmentEngine::recognize(&released, trade)?;
        let AccountingIntent::Recognitions(recognitions) = plan.accounting else {
            return Err(EngineError::refused("backfill"));
        };
        let Ok([recognition]) = <[_; 1]>::try_from(recognitions) else {
            return Err(EngineError::refused("backfill"));
        };
        for record in &plan.records {
            added.push(
                crate::correction::record_id(record)
                    .ok_or_else(|| EngineError::refused("backfill"))?
                    .uuid(),
            );
        }
        added.push(recognition.lineage.uuid());
        added.extend(recognition.postings.iter().map(|p| p.id.uuid()));
        trades.push((plan.records, recognition));
    }
    let sources = requested
        .iter()
        .flat_map(|t| [&t.cash, &t.quantity].into_iter().flatten())
        .flat_map(|leg| &leg.sources);
    moved_once(state, old, basis, sources, "backfill")?;
    let [(opening_records, opening)] = adopt_drafts(
        state,
        std::iter::once(&request.opening),
        old.adoption.id,
        &added,
    )?
    .try_into()
    .map_err(|_| EngineError::refused("opening"))?;
    // Each reversed allocation's record retires with its recognition. A
    // reversed lot transfer is invalidated, so it no longer moves lots even
    // when it posted nothing.
    let closure = Closure {
        corrections: allocations
            .iter()
            .map(|&active_recognition| CorrectionV1 {
                active_recognition,
                replacement: vec![],
                remapping: vec![],
                reason: "Reverse an allocation that read the replaced opening's lots".into(),
            })
            .collect(),
        retired: reached
            .bases
            .iter()
            .map(|b| RecordId::from(b.id))
            .chain(reached.transfers.iter().map(|t| RecordId::from(t.id)))
            .collect(),
        invalidated: allocations
            .iter()
            .map(|id| RecordId::from(*id))
            .chain(reached.transfers.iter().map(|t| RecordId::from(t.id)))
            .collect(),
        ..Closure::default()
    };
    let adopted = std::iter::once((opening_records, opening))
        .chain(trades)
        .collect();
    successor_plan(state, request, old, basis, adopted, closure)
}
/// What a replacement reverses and adds besides its old opening, new
/// opening and backfill.
#[derive(Default)]
struct Closure {
    /// One correction per other recognition the closure reverses: a
    /// transfer recognition issued again, or a reversed allocation.
    corrections: Vec<CorrectionV1>,
    /// The records that retire besides the old segment and its adoption.
    retired: Vec<RecordId>,
    /// The records the plan invalidates besides the old segment, its
    /// opening and its legs.
    invalidated: Vec<RecordId>,
    /// The records the plan adds before the successor segment, then after it.
    records: Vec<AuthoritativeRecordV1>,
    links: Vec<AuthoritativeRecordV1>,
}
/// The plan that replaces `old` with a successor segment. `adopted` holds
/// the new opening, then each backfilled recognition, each with the records
/// it adds. The approved accounts are exactly the accounts the plan posts
/// to, and the new recognitions leave no residual on the anchored account.
/// One correction retires the old opening for the new recognitions, before
/// `closure`'s corrections. Claims in the changed scope are invalidated in
/// this commit; organization on the old opening's legs needs the owner's
/// decision.
fn successor_plan(
    state: &DomainState,
    request: &SegmentReplacementV1,
    old: &Retired,
    basis: &OpeningBasisV1,
    adopted: Vec<(Vec<AuthoritativeRecordV1>, RecognitionV1)>,
    closure: Closure,
) -> Result<SegmentPreviewV1, EngineError> {
    let mut touched: BTreeSet<_> = old.opening.postings.iter().map(|p| p.account_id).collect();
    for (_, r) in &adopted {
        touched.extend(r.postings.iter().map(|p| p.account_id));
    }
    for correction in &closure.corrections {
        let Some(reversed) = state.records().find(correction.active_recognition) else {
            return Err(incomplete());
        };
        for r in std::iter::once(reversed).chain(&correction.replacement) {
            touched.extend(r.postings.iter().map(|p| p.account_id));
        }
    }
    let approved: BTreeSet<_> = request.approved_accounts.iter().copied().collect();
    if approved.len() != request.approved_accounts.len() || approved != touched {
        return Err(EngineError::refused("approved_accounts"));
    }
    let residual = residual(old.component, old.opening, adopted.iter().map(|(_, r)| r))?;
    if residual.coefficient() != 0 {
        return Ok(SegmentPreviewV1::UnresolvedResidual(residual));
    }
    let (records, recognitions): (Vec<_>, Vec<_>) = adopted.into_iter().unzip();
    let Some((opening, backfill)) = recognitions.split_first() else {
        return Err(EngineError::refused("opening"));
    };
    let successor = AccountingSegmentV1 {
        id: basis.segment_id,
        component: old.component.id,
        prior_segment: Some(old.prior.id),
        opening: opening.id,
        included_activity: backfill.iter().map(|r| r.id).collect(),
        replacement_closure: std::iter::once(old.prior.opening)
            .chain(closure.corrections.iter().map(|c| c.active_recognition))
            .collect(),
        approved_accounts: request.approved_accounts.clone(),
    };
    let retire = CorrectionV1 {
        active_recognition: old.prior.opening,
        replacement: recognitions,
        remapping: vec![],
        reason: "Replace the segment opening at an earlier proven boundary".into(),
    };
    let corrections: Vec<_> = std::iter::once(retire).chain(closure.corrections).collect();
    let change = Change::new(
        state,
        &corrections,
        old.adoption.legs.iter().copied(),
        [
            old.prior.id.into(),
            old.adoption.id.into(),
            old.adoption.event_id.into(),
        ]
        .into_iter()
        .chain(closure.retired),
    )?;
    let Dependents { claims, questions } = dependents::assess(state, &change)?;
    if !questions.is_empty() {
        return Ok(SegmentPreviewV1::NeedsOrganizationDecision(questions));
    }
    let invalidations = [old.prior.id.into(), old.prior.opening.into()]
        .into_iter()
        .chain(old.adoption.legs.iter().map(|l| RecordId::from(*l)))
        .chain(closure.invalidated)
        .chain(claims)
        .collect();
    let mut records: Vec<_> = records.into_iter().flatten().collect();
    records.extend(closure.records);
    records.push(AuthoritativeRecordV1::AccountingSegment(successor));
    records.extend(closure.links);
    Ok(ready(records, invalidations, corrections))
}
/// The plan a successor segment's commit records, derived again from the
/// prior prefix with the request the commit's records restore from the next
/// projection.
pub(crate) fn replayed(
    transition: &mut Transition,
    commit: &DomainCommitV1,
    successor: &AccountingSegmentV1,
) -> Result<DecisionPlan, EngineError> {
    let next = transition.after();
    let mut owners = BTreeMap::<RecognitionId, Vec<&ActivityAdoptionV1>>::new();
    let mut traded = BTreeMap::<RecognitionId, Vec<&TradeV1>>::new();
    for a in next.records().of::<ActivityAdoptionV1>() {
        if let Some(id) = a.recognition() {
            owners.entry(id).or_default().push(a);
        }
    }
    for t in next.records().of::<TradeV1>() {
        traded.entry(t.recognition).or_default().push(t);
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
                        .revision
                        .prior
                        .ok_or_else(|| EngineError::refused("revision").naming(r.id))?,
                    leg,
                    source: edge
                        .ok_or_else(|| EngineError::refused("captured_allocations").naming(r.id))?
                        .source
                        .clone(),
                });
            }
            AuthoritativeRecordV1::SegmentReemission(link) => {
                let Some(again) = next.records().find(link.replacement) else {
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
    // The opening's request, refused in its place below if it fails.
    let opening = draft(successor.opening, "opening");
    let prior = transition.prior();
    let Some(component) = prior.records().find(successor.component) else {
        return Err(incomplete());
    };
    let backfill = if crate::catalog::unit(prior, component.unit_id)?.kind == UnitKind::Security {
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
        opening: opening?,
        approved_accounts: successor.approved_accounts.clone(),
        backfill,
    };
    match SegmentEngine::replace(prior, &request)? {
        SegmentPreviewV1::Ready(plan) => Ok(*plan),
        _ => Err(EngineError::refused("id").naming(successor.id)),
    }
}
