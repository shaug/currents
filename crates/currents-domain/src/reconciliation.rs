//! Reconciliation claim evaluation, and the bounded comparison of
//! caller-selected Activity lines it uses. The holdings comparison is in
//! `crate::holdings`.
use crate::activity_predicate::ActivityPredicateV1;
use crate::catalog::{incomplete, journal_sign, unit};
use crate::dependencies::{self, Anchor, ClaimInputs, ClaimScope};
use crate::history::{catalog, paged};
use crate::holdings::{HoldingDifferenceV1, HoldingPositionV1, compare_holdings};
use crate::investments::{actions, quantity::security_of};
use crate::paging::{Listing, Pager};
use currents_types::{
    amount::Amount,
    associations::FacetAllocationModeV1,
    errors::EngineError,
    evidence::{
        BalanceKindV1, EvidenceAllocationV1, MovementFacetV1, ObservationKind, RelationshipKind,
    },
    ids::{AccountId, AssociationId, ClaimId, Digest, FacetId, Id, ObservationId, RecordId},
    ledger::{DecisionKind, FinancialLegV1},
    measure::Quantity,
    queries::AccountScope,
    reconciliation::{
        ClaimApplicabilityV1, ClaimDispositionV1, ClaimReadV1, ClaimReasonV1, ClaimsPageV1,
        InvalidationReasonV1, ReconciliationClaimV1, ReconciliationDispositionV1,
        ReconciliationKindV1, ReconciliationRequestV1, ReconciliationStatus,
    },
    records::AuthoritativeRecordV1,
    results::{AccountingIntent, DecisionPlan, DomainCommitV1, NoEffectV1},
    state::DomainState,
    time::{Date, DateBasis, DateScope, ReadBasis, SourceValue, TemporalValue},
};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// One source line: a facet of one observation version.
pub type EvidenceLineIdV1 = currents_types::reconciliation::EvidenceLineV1;

#[derive(Clone, Debug)]
pub struct ActivityLineV1 {
    pub identity: EvidenceLineIdV1,
    pub account: AccountId,
    pub amount: Amount,
    pub effective: TemporalValue,
    pub posting: TemporalValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityDifferenceV1 {
    MissingAllocation(EvidenceLineIdV1),
    UnexpectedAllocation(EvidenceLineIdV1),
    UnsupportedMultiplicity(EvidenceLineIdV1),
    DifferentTerms(EvidenceLineIdV1),
}

type Terms = (AccountId, Date, Amount);

#[derive(Default)]
struct LineGroup {
    in_scope: Option<Terms>,
    seen: bool,
    repeated: bool,
}

fn group_lines(
    predicate: &ActivityPredicateV1<'_>,
    rows: &[ActivityLineV1],
) -> Result<BTreeMap<EvidenceLineIdV1, LineGroup>, EngineError> {
    let mut groups = BTreeMap::<_, LineGroup>::new();
    for row in rows {
        let group = groups.entry(row.identity).or_default();
        group.repeated |= group.seen;
        group.seen = true;
        if let Some(date) =
            predicate.posting_date_in_scope(row.account, &row.effective, &row.posting)?
        {
            group.in_scope = Some((row.account, date, row.amount));
        }
    }
    Ok(groups)
}

/// Compare exact source identities and signed terms for a bounded one-to-one
/// candidate. Repeat identities touching the comparison (including split
/// allocations straddling its bounds) are unsupported, never netted. Callers
/// must include all sibling rows for relevant identities; do not filter these
/// rows by date or account before comparison.
///
/// An empty difference list is not a reconciliation claim: independent source
/// completeness, active recognized-leg selection, reference qualification,
/// exact retained basis, and independent boundary agreement are all outside
/// this pure function. Neither input is authenticated by the comparison.
pub fn compare_activity_allocations(
    accounts: &[AccountId],
    basis: DateBasis,
    start: Date,
    end: Date,
    sources: &[ActivityLineV1],
    allocations: &[ActivityLineV1],
) -> Result<Vec<ActivityDifferenceV1>, EngineError> {
    use ActivityDifferenceV1::*;
    let predicate = ActivityPredicateV1::new(accounts, basis, start, end)?;
    let sources = group_lines(&predicate, sources)?;
    let allocations = group_lines(&predicate, allocations)?;
    let mut differences = Vec::new();
    for id in sources
        .keys()
        .chain(allocations.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        let source = sources.get(&id);
        let allocation = allocations.get(&id);
        let expected = source.and_then(|g| g.in_scope);
        let actual = allocation.and_then(|g| g.in_scope);
        if expected.is_none() && actual.is_none() {
            continue;
        }
        if source.is_some_and(|g| g.repeated) || allocation.is_some_and(|g| g.repeated) {
            differences.push(UnsupportedMultiplicity(id));
            continue;
        }
        match (expected, actual) {
            (Some(_), None) => differences.push(MissingAllocation(id)),
            (None, Some(_)) => differences.push(UnexpectedAllocation(id)),
            (Some(expected), Some(actual)) if expected != actual => {
                differences.push(DifferentTerms(id))
            }
            _ => {}
        }
    }
    Ok(differences)
}

pub struct ReconciliationEngine;

impl ReconciliationEngine {
    /// Evaluate `request` at `state` into a claim that is `Proposed` or
    /// `PartiallySupported`. The request's basis must name the state's
    /// commit.
    pub fn evaluate(
        state: &DomainState,
        request: &ReconciliationRequestV1,
    ) -> Result<ReconciliationClaimV1, EngineError> {
        if request.basis.through_commit != state.through() {
            return Err(dependencies::stale());
        }
        match request.kind {
            ReconciliationKindV1::Activity => activity(state, request),
            ReconciliationKindV1::Balance => balance(state, request, None),
            ReconciliationKindV1::Holdings => holdings(state, request),
            ReconciliationKindV1::Relationship => relationship(state, request),
        }
    }

    /// Evaluate `request` at `state` and record the claim, with no
    /// accounting effect.
    pub fn record(
        state: &DomainState,
        request: &ReconciliationRequestV1,
    ) -> Result<DecisionPlan, EngineError> {
        let claim = Self::evaluate(state, request)?;
        Ok(no_effect(
            AuthoritativeRecordV1::ReconciliationClaim(claim),
            "Record a reconciliation claim",
        ))
    }

    /// Confirm a `Proposed` claim for its scope. `digest` must be the digest
    /// the claim recorded, and the claim must still apply at `state`.
    pub fn confirm(
        state: &DomainState,
        claim: ClaimId,
        digest: Digest,
    ) -> Result<DecisionPlan, EngineError> {
        let recorded = Self::claim(state, claim)?;
        if Self::lifecycle(state, claim)? != ReconciliationStatus::Proposed {
            return Err(EngineError::refused("claim").naming(claim));
        }
        if digest != recorded.dependency_digest
            || Self::applicability(state, claim)? != ClaimApplicabilityV1::Current
        {
            return Err(dependencies::stale());
        }
        disposition(
            claim,
            digest,
            ClaimDispositionV1::ConfirmedForScope,
            "Confirmed for the claim's scope at its dependency digest",
        )
    }

    /// Dispute a `Proposed` or `PartiallySupported` claim. `digest` must be
    /// the digest the claim recorded.
    pub fn dispute(
        state: &DomainState,
        claim: ClaimId,
        digest: Digest,
        reason: &str,
    ) -> Result<DecisionPlan, EngineError> {
        let recorded = Self::claim(state, claim)?;
        if !matches!(
            Self::lifecycle(state, claim)?,
            ReconciliationStatus::Proposed | ReconciliationStatus::PartiallySupported
        ) {
            return Err(EngineError::refused("claim").naming(claim));
        }
        if reason.trim().is_empty() {
            return Err(EngineError::refused("reason").naming(claim));
        }
        if digest != recorded.dependency_digest {
            return Err(dependencies::stale());
        }
        disposition(claim, digest, ClaimDispositionV1::Disputed, reason)
    }

    /// The claim's lifecycle status at `state`. A newer claim with the same
    /// kind, accounts, unit and interval, and for a Relationship claim the
    /// same association, makes it `Superseded`. Otherwise an
    /// owner's confirmation or dispute decides it, and before either the
    /// claim's own recorded status does. A claim's commit follows its basis
    /// commit, so the claim with the later basis is the newer one.
    pub fn lifecycle(
        state: &DomainState,
        claim: ClaimId,
    ) -> Result<ReconciliationStatus, EngineError> {
        let recorded = Self::claim(state, claim)?;
        let association = association_identity(state, recorded);
        // The first later claim for the same scope supersedes this one. A
        // second disposition before it refuses the read.
        let superseding = state
            .records()
            .entries::<ReconciliationClaimV1>()
            .find(|(_, other)| {
                other.id != recorded.id
                    && other.kind == recorded.kind
                    && other.scope == recorded.scope
                    && other.unit == recorded.unit
                    && other.cutoffs == recorded.cutoffs
                    && other.basis.through_commit > recorded.basis.through_commit
                    && association_identity(state, other) == association
            })
            .map(|(id, _)| id);
        let mut decided = None;
        for (id, d) in state.records().entries::<ReconciliationDispositionV1>() {
            if superseding.is_some_and(|first| first < id) {
                break;
            }
            if d.claim != claim {
                continue;
            }
            if decided.is_some() {
                return Err(EngineError::refused("claim").naming(claim));
            }
            decided = Some(match d.disposition {
                ClaimDispositionV1::ConfirmedForScope => ReconciliationStatus::ConfirmedForScope,
                ClaimDispositionV1::Disputed => ReconciliationStatus::Disputed,
            });
        }
        if superseding.is_some() {
            return Ok(ReconciliationStatus::Superseded);
        }
        Ok(decided.unwrap_or(recorded.status))
    }

    /// Whether the claim still applies at `state`. It stops applying from
    /// the commit whose result invalidated it, and wherever the dependency
    /// digest computed at `state` differs from the one it recorded. Neither
    /// changes the claim record or its lifecycle status.
    pub fn applicability(
        state: &DomainState,
        claim: ClaimId,
    ) -> Result<ClaimApplicabilityV1, EngineError> {
        let recorded = Self::claim(state, claim)?;
        let mut reasons = if recorded.kind == ReconciliationKindV1::Relationship {
            let [named] = recorded.accounting_dependencies.as_slice() else {
                return Err(EngineError::refused("accounting_dependencies").naming(claim));
            };
            let current = dependencies::association(state, *named)?;
            let digest = dependencies::relationship_digest(&current)?;
            if digest == recorded.dependency_digest {
                vec![]
            } else {
                vec![InvalidationReasonV1::Relationship]
            }
        } else {
            let scope = ClaimScope::new(
                recorded.kind,
                &recorded.scope,
                &recorded.cutoffs,
                &recorded.evidence_dependencies,
            )?;
            let legs = match recorded.kind {
                ReconciliationKindV1::Holdings => Vec::new(),
                ReconciliationKindV1::Balance => {
                    let on_account = dependencies::live_legs_on(state, scope.account)?;
                    dependencies::balance_legs(state, &scope, &on_account)?
                }
                _ => {
                    let on_account = dependencies::live_legs_on(state, scope.account)?;
                    dependencies::relevant_legs(state, &scope, &on_account)?
                }
            };
            ClaimInputs::read(state, &scope, &legs)?.changes(state, &scope, recorded)?
        };
        if state.claim_invalidated(claim) {
            reasons.push(InvalidationReasonV1::RetiredDependency);
        }
        Ok(if reasons.is_empty() {
            ClaimApplicabilityV1::Current
        } else {
            ClaimApplicabilityV1::Invalidated(reasons)
        })
    }

    /// The claim at `state` with its lifecycle status, its applicability and
    /// the owner's confirmation or dispute, if any. `basis` must name the
    /// state's commit.
    pub fn read(
        state: &DomainState,
        basis: &ReadBasis,
        claim: ClaimId,
    ) -> Result<ClaimReadV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(dependencies::stale());
        }
        Ok(ClaimReadV1 {
            claim: Self::claim(state, claim)?.clone(),
            status: Self::lifecycle(state, claim)?,
            applicability: Self::applicability(state, claim)?,
            disposition: state
                .records()
                .of::<ReconciliationDispositionV1>()
                .find(|d| d.claim == claim)
                .cloned(),
        })
    }

    /// One page of the claims at `state` whose accounts include one of
    /// `accounts`, in claim ID order, each as `read` gives it, starting
    /// after `cursor`. A claim lists once however many of its accounts
    /// `accounts` names. An empty `accounts`, or one the catalog does not
    /// name, is refused on `accounts`. `basis` must name the state's
    /// commit, and a cursor that another basis or account list issued is
    /// refused on `page_cursor`.
    pub fn list(
        state: &DomainState,
        basis: &ReadBasis,
        accounts: &[AccountId],
        cursor: Option<&str>,
    ) -> Result<ClaimsPageV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(dependencies::stale());
        }
        if accounts.is_empty() {
            return Err(EngineError::refused("accounts"));
        }
        catalog(state, None, accounts)?;
        let pager = Pager::new(Listing::Claims, basis, &serde_json::json!(accounts))?;
        let mut found = Vec::new();
        for claim in state.records().of::<ReconciliationClaimV1>() {
            if Self::accounts(state, claim)?
                .iter()
                .any(|account| accounts.contains(account))
            {
                found.push((claim.id, Self::read(state, basis, claim.id)?));
            }
        }
        let (claims, next_cursor) = paged(&pager, cursor, found)?;
        Ok(ClaimsPageV1 {
            claims,
            next_cursor,
        })
    }

    /// The accounts `claim` compares: its scope, or for a Relationship
    /// claim, whose scope is empty, the account of each leg of the
    /// association revision its accounting dependencies list.
    pub fn accounts(
        state: &DomainState,
        claim: &ReconciliationClaimV1,
    ) -> Result<Vec<AccountId>, EngineError> {
        let mut accounts = claim.scope.clone();
        for id in &claim.accounting_dependencies {
            let Some(AuthoritativeRecordV1::AssociationRevision(revision)) =
                state.records().get(id)
            else {
                continue;
            };
            for leg in &revision.legs {
                let Some(leg) = state.records().find(*leg) else {
                    return Err(EngineError::refused("legs").naming(*leg));
                };
                accounts.push(leg.account_id);
            }
        }
        Ok(accounts)
    }

    fn claim(state: &DomainState, id: ClaimId) -> Result<&ReconciliationClaimV1, EngineError> {
        state
            .records()
            .find(id)
            .filter(|claim| claim.id == id)
            .ok_or_else(|| EngineError::refused("claim").naming(id))
    }
}

/// The plan a C06 claim, confirmation or dispute commit records, derived
/// again from the prior history. The commit holds one `Reconciliation`
/// decision.
pub(crate) fn replayed(
    prior: &DomainState,
    commit: &DomainCommitV1,
) -> Result<DecisionPlan, EngineError> {
    let [decision] = commit.decisions.as_slice() else {
        return Err(EngineError::refused("decisions"));
    };
    if decision.decision_type != DecisionKind::Reconciliation {
        return Err(EngineError::refused("decisions").naming(decision.id));
    }
    match commit.records.as_slice() {
        [
            AuthoritativeRecordV1::ReconciliationClaim(claim),
            AuthoritativeRecordV1::FrozenAccountingManifest(_),
        ] => ReconciliationEngine::record(prior, &request_of(claim)),
        [
            AuthoritativeRecordV1::ReconciliationDisposition(d),
            AuthoritativeRecordV1::FrozenAccountingManifest(_),
        ] => match d.disposition {
            ClaimDispositionV1::ConfirmedForScope => {
                ReconciliationEngine::confirm(prior, d.claim, d.dependency_digest)
            }
            ClaimDispositionV1::Disputed => {
                ReconciliationEngine::dispute(prior, d.claim, d.dependency_digest, &d.reason)
            }
        },
        _ => Err(EngineError::refused("records")),
    }
}

fn no_effect(record: AuthoritativeRecordV1, reason: &str) -> DecisionPlan {
    DecisionPlan {
        records: vec![record],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: reason.into(),
        }),
    }
}

fn disposition(
    claim: ClaimId,
    digest: Digest,
    disposition: ClaimDispositionV1,
    reason: &str,
) -> Result<DecisionPlan, EngineError> {
    // A claim takes at most one confirmation or dispute.
    let bytes = serde_json::to_vec(&(claim, disposition))
        .map_err(|_| EngineError::refused("claim").naming(claim))?;
    let record = ReconciliationDispositionV1 {
        id: derived_id(b"currents/reconciliation-disposition/v1\0", &bytes)?,
        claim,
        dependency_digest: digest,
        disposition,
        reason: reason.into(),
    };
    Ok(no_effect(
        AuthoritativeRecordV1::ReconciliationDisposition(record),
        "Decide a reconciliation claim",
    ))
}

/// A named statement: its movement lines and its reported balances.
struct Statement<'a> {
    lines: Vec<(EvidenceLineIdV1, Amount, &'a TemporalValue)>,
    balances: Vec<SourceBalance<'a>>,
}

/// One reported balance: its line, amount, as-of date and kind.
struct SourceBalance<'a> {
    line: EvidenceLineIdV1,
    amount: Amount,
    temporal: &'a TemporalValue,
    kind: BalanceKindV1,
}

impl<'a> Statement<'a> {
    fn read(state: &'a DomainState, evidence: &[RecordId]) -> Result<Self, EngineError> {
        let mut statement = Self {
            lines: Vec::new(),
            balances: Vec::new(),
        };
        for id in evidence {
            match state.records().get(id) {
                Some(AuthoritativeRecordV1::ImportReceipt(_)) => {}
                Some(AuthoritativeRecordV1::ObservationVersion(o)) => {
                    // A claim compares current evidence only, so a later
                    // revision always means the evidence changed after it.
                    if RecordId::from(dependencies::current_version(state, o)) != *id {
                        return Err(dependencies::stale());
                    }
                    for (facet, kind) in facets(state, o.id)? {
                        let SourceValue::Known(amount) = facet.amount else {
                            return Err(incomplete());
                        };
                        let line = EvidenceLineIdV1 {
                            observation: o.id,
                            facet: facet.lineage_key,
                        };
                        match facet.kind {
                            ObservationKind::Movement => {
                                statement.lines.push((line, amount, &facet.temporal))
                            }
                            ObservationKind::Balance => statement.balances.push(SourceBalance {
                                line,
                                amount,
                                temporal: &facet.temporal,
                                kind,
                            }),
                            _ => return Err(EngineError::refused("evidence").naming(o.id)),
                        }
                    }
                }
                _ => return Err(EngineError::refused("evidence").naming(*id)),
            }
        }
        Ok(statement)
    }

    /// The one balance reported at the end of `day`, if the statement
    /// reports exactly one amount there.
    fn balance(&self, day: Option<Date>) -> Result<Option<Amount>, EngineError> {
        let mut found: Option<Amount> = None;
        for SourceBalance {
            amount, temporal, ..
        } in &self.balances
        {
            let TemporalValue::Date { civil, .. } = temporal else {
                continue;
            };
            if Some(*civil) != day {
                continue;
            }
            if found.is_some_and(|old| old != *amount) {
                return Ok(None);
            }
            found = Some(*amount);
        }
        Ok(found)
    }

    fn unmapped(&self) -> bool {
        let civil = |t: &TemporalValue| matches!(t, TemporalValue::Date { .. });
        self.lines.iter().any(|(_, _, t)| !civil(t))
            || self.balances.iter().any(|b| !civil(b.temporal))
    }
}

/// Activity coverage: every source line in a complete interval is allocated
/// exactly once to a recognized leg, every recognized leg in scope is
/// supported or excluded, and the source opening plus its lines in the
/// interval equals its closing. An interval that starts on or before the
/// account's anchor reaches into history the journal does not hold, so its
/// opening is unknown whatever the source reports there.
fn activity(
    state: &DomainState,
    request: &ReconciliationRequestV1,
) -> Result<ReconciliationClaimV1, EngineError> {
    let evidence = sorted(&request.evidence);
    let exclusions = sorted(&request.exclusions);
    let scope = ClaimScope::new(
        ReconciliationKindV1::Activity,
        &request.scope.accounts,
        &request.cutoffs,
        &evidence,
    )?;
    let start = scope
        .start
        .ok_or_else(|| EngineError::refused("cutoffs.start"))?;
    let on_account = dependencies::live_legs_on(state, scope.account)?;
    let relevant = dependencies::relevant_legs(state, &scope, &on_account)?;
    let inputs = ClaimInputs::read(state, &scope, &relevant)?;
    let catalog = dependencies::catalog(state, scope.account)?;
    let unit = catalog.unit_id;
    let statement = Statement::read(state, &evidence)?;
    for id in &exclusions {
        let names_line = statement
            .lines
            .iter()
            .any(|(l, ..)| RecordId::from(l.observation) == *id);
        if !names_line && dependencies::live_leg(state, *id)?.is_none() {
            return Err(EngineError::refused("exclusions").naming(*id));
        }
    }
    let excluded = |id: RecordId| exclusions.binary_search(&id).is_ok();
    let excluded_line = |observation: ObservationId| excluded(observation.into());

    // Every source line with a civil date, and the source's movement in the
    // interval, exclusions included.
    let mut sources = Vec::new();
    let mut movement = Amount::zero(unit);
    for (line, amount, temporal) in &statement.lines {
        let TemporalValue::Date { civil, .. } = temporal else {
            continue;
        };
        if scope.contains(*civil) {
            movement = movement.checked_add(amount, "lines")?;
        }
        if !excluded_line(line.observation) {
            sources.push(ActivityLineV1 {
                identity: *line,
                account: scope.account,
                amount: *amount,
                effective: (*temporal).clone(),
                posting: (*temporal).clone(),
            });
        }
    }
    // Every allocation of a relevant leg, and of each live leg that
    // allocates the same observation. The comparison selects the ones in
    // scope; it needs the others to find repeated identities.
    let legs = dependencies::with_siblings(state, &relevant)?;
    let mut allocations = Vec::new();
    // The claim names legs, not recognitions: an identity-only correction
    // replaces a recognition and keeps its legs, so the claim still applies.
    // It also names the segment of an anchor that decides it.
    let mut accounting: BTreeSet<RecordId> =
        inputs.anchor.iter().map(|a| a.segment.into()).collect();
    let mut unmapped = statement.unmapped();
    let mut unsupported = Vec::new();
    for &leg in &legs {
        if scope.relevant(leg) {
            accounting.insert(leg.id.into());
        }
        if excluded(leg.id.into()) {
            continue;
        }
        if scope.unmapped(leg) {
            unmapped = true;
            continue;
        }
        // A leg without allocations, such as one an association admitted,
        // gives the comparison no row, so it is reported here.
        if leg.allocations.is_empty() && scope.inside(leg) {
            unsupported.push(leg.id);
        }
        for allocation in leg.allocations.iter() {
            if excluded_line(allocation.observation) {
                continue;
            }
            allocations.push(ActivityLineV1 {
                identity: EvidenceLineIdV1 {
                    observation: allocation.observation,
                    facet: allocation.facet,
                },
                account: leg.account_id,
                amount: allocation.amount,
                effective: leg.effective.clone(),
                posting: leg.posting.clone(),
            });
        }
    }

    let mut reasons = Vec::new();
    let mut differences = Vec::new();
    if !inputs.complete() {
        reasons.push(ClaimReasonV1::IncompleteInterval);
    }
    // A reported balance holds at the end of its day: the opening is the
    // day before the interval and the closing its last day.
    let opening = match inputs.anchor {
        Some(_) => None,
        None => statement.balance(start.previous_day())?,
    };
    let closing = statement.balance(Some(scope.end))?;
    if opening.is_none() {
        reasons.push(ClaimReasonV1::UnknownOpening);
    }
    if closing.is_none() {
        reasons.push(ClaimReasonV1::UnknownClosing);
    }
    if let (Some(opening), Some(closing)) = (opening, closing) {
        // The balances are in the source's convention and the lines in
        // journal sign. The residual is reported in the source's convention.
        let sign = catalog.normal_sign;
        let expected = journal_sign(sign, opening)?.checked_add(&movement, "lines")?;
        let residual = journal_sign(
            sign,
            journal_sign(sign, closing)?.checked_add(&expected.checked_neg()?, "lines")?,
        )?;
        if residual.coefficient() != 0 {
            reasons.push(ClaimReasonV1::UnexplainedResidual);
            differences.push(residual);
        }
    }
    if unmapped {
        reasons.push(ClaimReasonV1::MissingDateMapping);
    }
    let mut unmatched = BTreeSet::new();
    for difference in compare_activity_allocations(
        &[scope.account],
        scope.basis,
        start,
        scope.end,
        &sources,
        &allocations,
    )? {
        use ActivityDifferenceV1 as D;
        let (line, reason) = match difference {
            D::MissingAllocation(l) => (l, ClaimReasonV1::MissingAllocation(l)),
            D::UnexpectedAllocation(l) => (l, ClaimReasonV1::UnexpectedAllocation(l)),
            D::UnsupportedMultiplicity(l) => (l, ClaimReasonV1::RepeatedIdentity(l)),
            D::DifferentTerms(l) => (l, ClaimReasonV1::DifferentTerms(l)),
        };
        unmatched.insert(line);
        reasons.push(reason);
    }
    reasons.extend(unsupported.into_iter().map(ClaimReasonV1::UnsupportedLeg));
    let matched_allocations = sources
        .iter()
        .filter(|s| {
            !unmatched.contains(&s.identity)
                && matches!(&s.posting, TemporalValue::Date { civil, .. } if scope.contains(*civil))
        })
        .map(|s| EvidenceAllocationV1 {
            observation: s.identity.observation,
            facet: s.identity.facet,
            amount: s.amount,
        })
        .collect();

    let (status, reason) = if reasons.is_empty() {
        (
            ReconciliationStatus::Proposed,
            "Every source line in the interval is allocated once, and the source balances.",
        )
    } else {
        (
            ReconciliationStatus::PartiallySupported,
            "Activity coverage is partial for the listed reasons.",
        )
    };
    let dependency_digest = inputs.digest(&scope)?;
    let recorded = recorded_request(
        ReconciliationKindV1::Activity,
        vec![scope.account],
        &request.cutoffs,
        evidence,
        exclusions,
        &request.basis,
    );
    Ok(ReconciliationClaimV1 {
        id: claim_id(&recorded)?,
        kind: ReconciliationKindV1::Activity,
        basis: recorded.basis,
        scope: recorded.scope.accounts,
        unit,
        cutoffs: recorded.cutoffs,
        dependency_digest,
        evidence_dependencies: recorded.evidence,
        decision_dependencies: vec![],
        accounting_dependencies: accounting.into_iter().collect(),
        matched_allocations,
        differences,
        exclusions: recorded.exclusions,
        status,
        reasons,
        reason: reason.into(),
    })
}

/// Balance agreement: one source-reported balance and the account's
/// anchored journal balance agree exactly at the same boundary, unit and
/// kind. The journal balance is the active anchor's opening plus the live
/// legs on the account that `added_legs` takes through the boundary by the
/// request's basis, and it counts as `Posted`. A balance of another kind,
/// unit or as-of date is never compared, and the balance the anchor adopted
/// cannot corroborate it. `on_account` holds the live legs on the claim's
/// account when the caller has read them, as a position query has.
pub(crate) fn balance<'s>(
    state: &'s DomainState,
    request: &ReconciliationRequestV1,
    on_account: Option<&[&'s FinancialLegV1]>,
) -> Result<ReconciliationClaimV1, EngineError> {
    let evidence = sorted(&request.evidence);
    let scope = ClaimScope::new(
        ReconciliationKindV1::Balance,
        &request.scope.accounts,
        &request.cutoffs,
        &evidence,
    )?;
    let statement = Statement::read(state, &evidence)?;
    let ([source], []) = (statement.balances.as_slice(), statement.lines.as_slice()) else {
        return Err(EngineError::refused("evidence"));
    };
    if !request.exclusions.is_empty() {
        return Err(EngineError::refused("exclusions"));
    }
    let catalog = dependencies::catalog(state, scope.account)?;
    let unit = catalog.unit_id;
    let read;
    let on_account = match on_account {
        Some(legs) => legs,
        None => {
            read = dependencies::live_legs_on(state, scope.account)?;
            &read
        }
    };
    let legs = dependencies::balance_legs(state, &scope, on_account)?;
    let inputs = ClaimInputs::read(state, &scope, &legs)?;

    let mut reasons = Vec::new();
    let mut reason = |reason: ClaimReasonV1| {
        if !reasons.contains(&reason) {
            reasons.push(reason);
        }
    };
    // The journal holds no balance before its anchor, so only an anchor
    // whose cutoff is on or before the boundary decides the claim.
    let anchor = inputs.anchor.as_ref();
    if anchor.is_none() {
        reason(ClaimReasonV1::UnknownOpening);
    }
    if let Some(active) = Anchor::active(state, scope.account)?
        && active.adopted(state, source.line)?
    {
        reason(ClaimReasonV1::CircularAnchor);
    }
    match source.temporal {
        TemporalValue::Date { civil, .. } if *civil == scope.end => {}
        TemporalValue::Date { .. } => reason(ClaimReasonV1::IncompatibleBoundary),
        _ => reason(ClaimReasonV1::MissingDateMapping),
    }
    match source.kind {
        BalanceKindV1::Posted => {}
        BalanceKindV1::Unknown => reason(ClaimReasonV1::UnknownBalanceKind),
        BalanceKindV1::Available
        | BalanceKindV1::Statement
        | BalanceKindV1::Payoff
        | BalanceKindV1::AccruedInterest => reason(ClaimReasonV1::IncompatibleBalanceKinds),
    }
    if source.amount.unit_id() != unit {
        reason(ClaimReasonV1::IncompatibleUnits);
    }

    // The claim names the anchor's segment and every leg it read: those the
    // journal adds, those with no civil date, and those that allocate the
    // named balance.
    let mut accounting: BTreeSet<RecordId> =
        inputs.anchor.iter().map(|a| a.segment.into()).collect();
    for leg in legs {
        accounting.insert(leg.id.into());
        if scope.unmapped(leg) {
            reason(ClaimReasonV1::MissingDateMapping);
        }
    }
    let journal = match anchor {
        Some(anchor) => {
            let mut journal = journal_sign(catalog.normal_sign, anchor.opening.amount)?;
            for leg in dependencies::added_legs(on_account, Some(anchor), scope.basis, scope.end) {
                journal = journal.checked_add(&leg.movement, "movement")?;
            }
            Some(journal)
        }
        None => None,
    };

    // Only a comparable balance yields a difference; the anchor's own
    // evidence compares but stays partial.
    let mut differences = Vec::new();
    let mut matched_allocations = Vec::new();
    let comparable = reasons.iter().all(|r| *r == ClaimReasonV1::CircularAnchor);
    if let (true, Some(journal)) = (comparable, journal) {
        // The source balance in journal sign, minus the journal, reported
        // back in the source's convention.
        let posted = journal_sign(catalog.normal_sign, source.amount)?;
        let difference = journal_sign(
            catalog.normal_sign,
            posted.checked_add(&journal.checked_neg()?, "movement")?,
        )?;
        if difference.coefficient() != 0 {
            reasons.push(ClaimReasonV1::UnexplainedResidual);
            differences.push(difference);
        } else {
            matched_allocations.push(EvidenceAllocationV1 {
                observation: source.line.observation,
                facet: source.line.facet,
                amount: source.amount,
            });
        }
    }

    let (status, reason) = if reasons.is_empty() {
        (
            ReconciliationStatus::Proposed,
            "The source balance equals the anchored journal balance.",
        )
    } else {
        (
            ReconciliationStatus::PartiallySupported,
            "Balance agreement is partial for the listed reasons.",
        )
    };
    let dependency_digest = inputs.digest(&scope)?;
    let recorded = recorded_request(
        ReconciliationKindV1::Balance,
        vec![scope.account],
        &request.cutoffs,
        evidence,
        vec![],
        &request.basis,
    );
    Ok(ReconciliationClaimV1 {
        id: claim_id(&recorded)?,
        kind: ReconciliationKindV1::Balance,
        basis: recorded.basis,
        scope: recorded.scope.accounts,
        unit,
        cutoffs: recorded.cutoffs,
        dependency_digest,
        evidence_dependencies: recorded.evidence,
        decision_dependencies: vec![],
        accounting_dependencies: accounting.into_iter().collect(),
        matched_allocations,
        differences,
        exclusions: recorded.exclusions,
        status,
        reasons,
        reason: reason.into(),
    })
}

/// Holdings agreement: the holding facets of the named observations against
/// the journal quantity of the position whose quantity account the claim
/// names, compared by `crate::holdings::compare_holdings`. Each source
/// holding states a known quantity in a security's unit at the end of its
/// civil date; one as of another day than the boundary is not compared. The
/// journal side is what `InvestmentEngine::holdings` reads through the
/// boundary, and both sides take the security's quantity basis there. As in
/// the household aggregate, that quantity is known only with a live opening
/// of the account by then, no trade by then of unknown quantity and no
/// unsupported corporate action in effect by then; otherwise the claim
/// compares nothing.
fn holdings(
    state: &DomainState,
    request: &ReconciliationRequestV1,
) -> Result<ReconciliationClaimV1, EngineError> {
    let evidence = sorted(&request.evidence);
    let scope = ClaimScope::new(
        ReconciliationKindV1::Holdings,
        &request.scope.accounts,
        &request.cutoffs,
        &evidence,
    )?;
    if !request.exclusions.is_empty() {
        return Err(EngineError::refused("exclusions"));
    }
    let mut lines = Vec::new();
    for id in &evidence {
        match state.records().get(id) {
            Some(AuthoritativeRecordV1::ImportReceipt(_)) => {}
            Some(AuthoritativeRecordV1::ObservationVersion(o)) => {
                if RecordId::from(dependencies::current_version(state, o)) != *id {
                    return Err(dependencies::stale());
                }
                for (facet, _) in facets(state, o.id)? {
                    let TemporalValue::Date { civil, .. } = facet.temporal else {
                        return Err(EngineError::refused("evidence").naming(o.id));
                    };
                    if facet.kind != ObservationKind::Holding {
                        return Err(EngineError::refused("evidence").naming(o.id));
                    }
                    let SourceValue::Known(quantity) = facet.amount else {
                        return Err(incomplete());
                    };
                    let line = EvidenceLineIdV1 {
                        observation: o.id,
                        facet: facet.lineage_key,
                    };
                    lines.push((line, quantity, civil));
                }
            }
            _ => return Err(EngineError::refused("evidence").naming(*id)),
        }
    }
    if lines.is_empty() {
        return Err(EngineError::refused("evidence"));
    }
    let inputs = ClaimInputs::read(state, &scope, &[])?;
    let (read, accounting) = dependencies::quantity_read(state, &scope)?;

    let mut reasons = Vec::new();
    let mut differences = Vec::new();
    let mut matched_allocations = Vec::new();
    // A holding as of another day is not compared.
    let named = lines.len();
    lines.retain(|(_, _, day)| *day == scope.end);
    if lines.len() < named {
        reasons.push(ClaimReasonV1::IncompatibleBoundary);
    }
    if read.opening.is_none() {
        reasons.push(ClaimReasonV1::UnknownOpening);
    } else if !read.missing_quantity.is_empty() || !read.unresolved.is_empty() {
        reasons.push(ClaimReasonV1::JournalQuantityUnavailable);
    } else if !lines.is_empty() {
        let mut source = Vec::new();
        for (_, quantity, day) in &lines {
            let security = security_of(state, quantity.unit_id())?;
            let defined = unit(state, quantity.unit_id())?;
            source.push(HoldingPositionV1 {
                quantity: Quantity::of(*quantity, &defined, "evidence")?,
                basis: actions::basis(state, security, *day)?,
                boundary: *day,
            });
        }
        // An omission asserts nothing, so the position's security is compared
        // only when a holding lists it.
        let listed = source
            .iter()
            .any(|p| p.quantity.unit_id() == read.quantity.unit_id());
        let journal: Vec<_> = listed
            .then_some(HoldingPositionV1 {
                quantity: read.quantity,
                basis: read.basis,
                boundary: scope.end,
            })
            .into_iter()
            .collect();
        let mut unmatched = BTreeSet::new();
        for difference in compare_holdings(&source, &journal)? {
            // Both sides are at the boundary, under the security's basis
            // there, so only quantities can differ.
            let HoldingDifferenceV1::Quantity(mismatch) = difference else {
                return Err(EngineError::refused("evidence"));
            };
            unmatched.insert(mismatch.source.unit_id());
            let difference = mismatch.source.checked_sub(&mismatch.journal, "evidence")?;
            differences.push(difference.amount());
            reasons.push(ClaimReasonV1::QuantityMismatch(mismatch));
        }
        matched_allocations = lines
            .iter()
            .filter(|(_, quantity, _)| !unmatched.contains(&quantity.unit_id()))
            .map(|(line, quantity, _)| EvidenceAllocationV1 {
                observation: line.observation,
                facet: line.facet,
                amount: *quantity,
            })
            .collect();
    }

    let (status, reason) = if reasons.is_empty() {
        (
            ReconciliationStatus::Proposed,
            "The source holdings equal the journal quantities at the boundary.",
        )
    } else {
        (
            ReconciliationStatus::PartiallySupported,
            "Holdings agreement is partial for the listed reasons.",
        )
    };
    let unit = dependencies::catalog(state, scope.account)?.unit_id;
    let dependency_digest = inputs.digest(&scope)?;
    let recorded = recorded_request(
        ReconciliationKindV1::Holdings,
        vec![scope.account],
        &request.cutoffs,
        evidence,
        vec![],
        &request.basis,
    );
    Ok(ReconciliationClaimV1 {
        id: claim_id(&recorded)?,
        kind: ReconciliationKindV1::Holdings,
        basis: recorded.basis,
        scope: recorded.scope.accounts,
        unit,
        cutoffs: recorded.cutoffs,
        dependency_digest,
        evidence_dependencies: recorded.evidence,
        decision_dependencies: vec![],
        accounting_dependencies: accounting,
        matched_allocations,
        differences,
        exclusions: recorded.exclusions,
        status,
        reasons,
        reason: reason.into(),
    })
}

/// Relationship settlement: one transfer or payroll association's current
/// revision has no residual, and its evidenced allocations support each of
/// its legs in full, in the leg's unit. It says nothing about the rest of
/// any account. The request names no account and no dates, and its one
/// `evidence` ID names a revision of the association.
fn relationship(
    state: &DomainState,
    request: &ReconciliationRequestV1,
) -> Result<ReconciliationClaimV1, EngineError> {
    let ([], None, None, [named], []) = (
        request.scope.accounts.as_slice(),
        request.cutoffs.start,
        request.cutoffs.end,
        request.evidence.as_slice(),
        request.exclusions.as_slice(),
    ) else {
        return Err(EngineError::refused("evidence"));
    };
    let revision = dependencies::association(state, *named)?;
    if !matches!(
        revision.kind,
        RelationshipKind::Transfer | RelationshipKind::Payroll
    ) {
        return Err(EngineError::refused("evidence").naming(*named));
    }
    let mut reasons = Vec::new();
    let mut differences = Vec::new();
    for residual in &revision.residuals {
        if residual.coefficient() != 0 {
            if !reasons.contains(&ClaimReasonV1::UnexplainedResidual) {
                reasons.push(ClaimReasonV1::UnexplainedResidual);
            }
            differences.push(*residual);
        }
    }
    let edges: Vec<_> = revision
        .allocations
        .iter()
        .map(|a| (a.leg, a.allocated, a.mode))
        .chain(
            revision
                .captured_allocations
                .iter()
                .map(|a| (a.leg, a.allocated, a.mode)),
        )
        .collect();
    let mut unit = None;
    for id in &revision.legs {
        let Some(leg) = state.records().find(*id) else {
            return Err(incomplete());
        };
        let movement = leg.movement;
        unit.get_or_insert(movement.unit_id());
        // Additive allocations sum to the leg; a corroborating one restates
        // it whole.
        let mut additive = Amount::zero(movement.unit_id());
        let mut corroborated = false;
        for (_, allocated, mode) in edges.iter().filter(|(leg, ..)| leg == id) {
            match mode {
                FacetAllocationModeV1::Additive => {
                    additive = additive.checked_add(allocated, "allocated")?
                }
                FacetAllocationModeV1::Corroborating => {
                    corroborated |= *allocated == movement;
                }
            }
        }
        let supported = if additive.coefficient() == 0 && corroborated {
            movement
        } else {
            additive
        };
        let unallocated = movement.checked_add(&supported.checked_neg()?, "movement")?;
        if unallocated.coefficient() != 0 {
            reasons.push(ClaimReasonV1::UnsupportedLeg(*id));
            differences.push(unallocated);
        }
    }
    let (status, reason) = if reasons.is_empty() {
        (
            ReconciliationStatus::Proposed,
            "Every leg is fully allocated and the relationship has no residual.",
        )
    } else {
        (
            ReconciliationStatus::PartiallySupported,
            "Relationship settlement is partial for the listed reasons.",
        )
    };
    let unit = unit.ok_or_else(|| EngineError::refused("evidence").naming(revision.id))?;
    let dependency_digest = dependencies::relationship_digest(&revision)?;
    let recorded = recorded_request(
        ReconciliationKindV1::Relationship,
        vec![],
        &request.cutoffs,
        vec![revision.id.into()],
        vec![],
        &request.basis,
    );
    Ok(ReconciliationClaimV1 {
        id: claim_id(&recorded)?,
        kind: ReconciliationKindV1::Relationship,
        basis: recorded.basis,
        scope: recorded.scope.accounts,
        unit,
        cutoffs: recorded.cutoffs,
        dependency_digest,
        evidence_dependencies: vec![],
        decision_dependencies: vec![],
        accounting_dependencies: recorded.evidence,
        matched_allocations: vec![],
        differences,
        exclusions: recorded.exclusions,
        status,
        reasons,
        reason: reason.into(),
    })
}

/// The identity of the association a Relationship claim compared. Other kinds
/// compare no association.
fn association_identity(
    state: &DomainState,
    claim: &ReconciliationClaimV1,
) -> Option<AssociationId> {
    if claim.kind != ReconciliationKindV1::Relationship {
        return None;
    }
    claim
        .accounting_dependencies
        .iter()
        .find_map(|id| match state.records().get(id) {
            Some(AuthoritativeRecordV1::AssociationRevision(r)) => Some(r.revision.identity),
            _ => None,
        })
}

fn sorted(ids: &[RecordId]) -> Vec<RecordId> {
    let mut ids = ids.to_vec();
    ids.sort();
    ids.dedup();
    ids
}

/// The facets that parse products report for `observation`, one per lineage
/// key, each with the balance kind the products report. Products that
/// disagree about one facet or its kind are refused, so a facet's kind never
/// changes once a product reports it.
pub(crate) fn facets(
    state: &DomainState,
    observation: ObservationId,
) -> Result<Vec<(&MovementFacetV1, BalanceKindV1)>, EngineError> {
    let mut facets = BTreeMap::<FacetId, (&MovementFacetV1, BalanceKindV1)>::new();
    for product in state.records().parse_products(observation) {
        product.validate()?;
        for facet in &product.product.facets {
            let kind = product.balance_kind(facet.lineage_key);
            if facets
                .insert(facet.lineage_key, (facet, kind))
                .is_some_and(|old| old != (facet, kind))
            {
                return Err(EngineError::refused("evidence").naming(observation));
            }
        }
    }
    if facets.is_empty() {
        return Err(incomplete());
    }
    Ok(facets.into_values().collect())
}

/// The request a claim records: its kind, accounts, `cutoffs`, sorted
/// evidence and exclusions, and basis. A Relationship request's evidence is
/// the association revision the claim compared. Replay evaluates it again.
fn request_of(claim: &ReconciliationClaimV1) -> ReconciliationRequestV1 {
    let evidence = match claim.kind {
        ReconciliationKindV1::Relationship => &claim.accounting_dependencies,
        _ => &claim.evidence_dependencies,
    };
    recorded_request(
        claim.kind,
        claim.scope.clone(),
        &claim.cutoffs,
        evidence.clone(),
        claim.exclusions.clone(),
        &claim.basis,
    )
}

/// The request a claim of `kind` records from its parts.
fn recorded_request(
    kind: ReconciliationKindV1,
    accounts: Vec<AccountId>,
    cutoffs: &DateScope,
    evidence: Vec<RecordId>,
    exclusions: Vec<RecordId>,
    basis: &ReadBasis,
) -> ReconciliationRequestV1 {
    ReconciliationRequestV1 {
        kind,
        scope: AccountScope {
            accounts,
            components: vec![],
        },
        cutoffs: cutoffs.clone(),
        evidence,
        exclusions,
        basis: basis.clone(),
    }
}

/// A claim's ID derives from the request it records, so the same request at
/// the same basis yields the same claim, and replay derives the ID again.
fn claim_id(recorded: &ReconciliationRequestV1) -> Result<ClaimId, EngineError> {
    let bytes = serde_json::to_vec(recorded).map_err(|_| EngineError::refused("evidence"))?;
    derived_id(b"currents/reconciliation-claim/v1\0", &bytes)
}

/// An RFC 9562 version 8 (custom) UUID from the SHA-256 of `tag` and `bytes`.
pub(crate) fn derived_id<T: Id>(tag: &[u8], bytes: &[u8]) -> Result<T, EngineError> {
    let mut hash = Sha256::new();
    hash.update(tag);
    hash.update(bytes);
    let digest: [u8; 32] = hash.finalize().into();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    T::new(uuid::Builder::from_custom_bytes(bytes).into_uuid())
        .ok_or_else(|| EngineError::refused("id"))
}
