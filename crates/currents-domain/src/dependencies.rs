//! What a reconciliation claim read from the state, and the digest of it.
//!
//! The digest covers the current version of each named observation, each
//! recognized leg the claim compared, the scope account's catalog terms
//! except its display name, the coverage report an Activity claim used and
//! the later reports from the same source that contradict it, and the
//! account's opening anchor where it decides the claim. A Holdings claim's digest covers, in place of legs, the recognitions and
//! corporate actions its journal quantity read; no anchor enters it. A Relationship claim's digest
//! covers only the association's identity and current revision. Legs are keyed
//! by their stable identity, so an identity-only correction, which replaces
//! recognition and posting IDs and keeps the legs, leaves the digest
//! unchanged. A claim whose recorded digest differs from the digest at a
//! later state no longer applies there.
use crate::activity_predicate::civil_date;
use crate::catalog::{CatalogEngine, incomplete};
use crate::investments::InvestmentEngine;
use crate::investments::quantity::PositionHoldingsV1;
use crate::replay::Overlay;
use currents_types::{
    accounting::AccountingIndex,
    associations::AssociationRevisionV1,
    errors::{EngineError, ErrorClass, SafeNextAction},
    evidence::{CoverageStatus, CoverageV1, ObservationVersionV1},
    ids::{
        AccountId, CommitSeq, Digest, LegId, ObservationId, ReceiptId, RecognitionId, RecordId,
        SegmentId,
    },
    ledger::{AccountComponentV1, AccountingSegmentV1, FinancialLegV1, RecognitionKind, UnitKind},
    recognition::OpeningBasisV1,
    reconciliation::{
        ClaimReasonV1, EvidenceLineV1, InvalidationReasonV1, ReconciliationClaimV1,
        ReconciliationKindV1,
    },
    records::AuthoritativeRecordV1,
    requests::SetAccountCatalogV1,
    state::DomainState,
    time::{Date, DateBasis, DateScope, TemporalValue},
};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// The scope of a claim: one account, its dates by one basis, and the named
/// evidence. An Activity claim's interval has a start. A Balance or Holdings
/// claim's interval has none, because the position at its boundary, the
/// interval's end, depends on every date through it.
#[derive(Clone, Copy)]
pub(crate) struct ClaimScope<'a> {
    pub(crate) kind: ReconciliationKindV1,
    pub(crate) account: AccountId,
    pub(crate) start: Option<Date>,
    pub(crate) end: Date,
    pub(crate) basis: DateBasis,
    pub(crate) evidence: &'a [RecordId],
}

impl<'a> ClaimScope<'a> {
    /// The scope of a `kind` claim on `accounts` over `cutoffs`. It must name
    /// one account and an end. An Activity interval also needs a start no
    /// later than its end; a Balance or Holdings interval must have no start.
    pub(crate) fn new(
        kind: ReconciliationKindV1,
        accounts: &[AccountId],
        cutoffs: &DateScope,
        evidence: &'a [RecordId],
    ) -> Result<Self, EngineError> {
        let [account] = accounts else {
            return Err(EngineError::version());
        };
        let start = match (kind, cutoffs.start, cutoffs.end) {
            (ReconciliationKindV1::Activity, Some(start), Some(end)) if start <= end => Some(start),
            (ReconciliationKindV1::Balance | ReconciliationKindV1::Holdings, None, Some(_)) => None,
            (
                ReconciliationKindV1::Activity
                | ReconciliationKindV1::Balance
                | ReconciliationKindV1::Holdings,
                ..,
            ) => {
                return Err(EngineError::refused("cutoffs"));
            }
            _ => return Err(EngineError::version()),
        };
        Ok(Self {
            kind,
            account: *account,
            start,
            end: cutoffs
                .end
                .ok_or_else(|| EngineError::refused("cutoffs.end"))?,
            basis: cutoffs.basis,
            evidence,
        })
    }

    /// The leg's date by the scope's basis, when it is a civil date.
    fn day(&self, leg: &FinancialLegV1) -> Option<Date> {
        civil_date(self.basis, &leg.effective, &leg.posting)
    }

    /// `day` falls inside the claim's interval.
    pub(crate) fn contains(&self, day: Date) -> bool {
        self.start.is_none_or(|start| start <= day) && day <= self.end
    }

    /// The leg affects the claim: it is on the scope account inside the
    /// interval, or on it with a date that is not a civil date, or it
    /// allocates a named observation.
    pub(crate) fn relevant(&self, leg: &FinancialLegV1) -> bool {
        let on_account =
            leg.account_id == self.account && self.day(leg).is_none_or(|day| self.contains(day));
        on_account
            || leg
                .allocations
                .iter()
                .any(|a| self.evidence.contains(&a.observation.into()))
    }

    /// The leg is on the scope account with a civil date inside the interval.
    pub(crate) fn inside(&self, leg: &FinancialLegV1) -> bool {
        leg.account_id == self.account && self.day(leg).is_some_and(|day| self.contains(day))
    }

    /// The leg is on the scope account and has no civil date by the basis.
    pub(crate) fn unmapped(&self, leg: &FinancialLegV1) -> bool {
        leg.account_id == self.account && self.day(leg).is_none()
    }

    /// The anchor decides the claim. A Balance claim compares with it when
    /// its cutoff is on or before the boundary. An Activity interval that
    /// starts on or before its cutoff reaches into history the journal does
    /// not hold.
    fn decided_by(&self, anchor: &Anchor) -> bool {
        match self.kind {
            ReconciliationKindV1::Balance => anchor.cutoff <= self.end,
            _ => self.start.is_none_or(|start| start <= anchor.cutoff),
        }
    }
}

/// An account's opening anchor (C08): its segment, the opening's cutoff and
/// the opening terms, including the balance evidence the opening adopted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Anchor {
    pub(crate) segment: SegmentId,
    pub(crate) cutoff: Date,
    pub(crate) opening: OpeningBasisV1,
}

impl Anchor {
    /// The anchor of the account's active segment, if it has one. A quantity
    /// account's opening anchors no journal balance: split adjustments move
    /// its quantity with no leg, so only C11's holdings read reports it.
    pub(crate) fn active(
        state: &DomainState,
        account: AccountId,
    ) -> Result<Option<Self>, EngineError> {
        let catalog = catalog(state, account)?;
        if crate::catalog::unit(state, catalog.unit_id)?.kind == UnitKind::Security {
            return Ok(None);
        }
        crate::segments::active(state, catalog.component_id)?
            .map(|segment| Self::of(state, segment))
            .transpose()
    }

    /// The anchor of the segment `claim` names, if it names one.
    fn named(
        state: &DomainState,
        claim: &ReconciliationClaimV1,
    ) -> Result<Option<Self>, EngineError> {
        claim
            .accounting_dependencies
            .iter()
            .find_map(|id| match state.records().get(id) {
                Some(AuthoritativeRecordV1::AccountingSegment(segment)) => Some(segment),
                _ => None,
            })
            .map(|segment| Self::of(state, segment))
            .transpose()
    }

    fn of(state: &DomainState, segment: &AccountingSegmentV1) -> Result<Self, EngineError> {
        let opening = state
            .records()
            .openings()
            .filter(|a| a.recognition() == Some(segment.opening))
            .find_map(|a| a.opening())
            .ok_or_else(incomplete)?;
        let TemporalValue::Date { civil, .. } = opening.cutoff else {
            return Err(incomplete());
        };
        Ok(Self {
            segment: segment.id,
            cutoff: civil,
            opening: opening.clone(),
        })
    }

    /// `line` is the balance evidence the opening adopted, or a later
    /// revision of it.
    pub(crate) fn adopted(
        &self,
        state: &DomainState,
        line: EvidenceLineV1,
    ) -> Result<bool, EngineError> {
        let evidence = &self.opening.evidence;
        Ok(line.facet == evidence.facet
            && crate::recognition::revises(state, line.observation, evidence.observation)?)
    }
}

/// The legs a journal balance on `day` adds to its opening, of `legs`, the
/// live legs on one account, in their order: each whose date by `basis` is a
/// civil date on or before `day` and, when the account has an `anchor`,
/// whose effective date is a civil date after its cutoff. The anchor's
/// opening holds the legs on or before its cutoff (C08).
pub(crate) fn added_legs<'s>(
    legs: &[&'s FinancialLegV1],
    anchor: Option<&Anchor>,
    basis: DateBasis,
    day: Date,
) -> Vec<&'s FinancialLegV1> {
    let dated = |basis, leg: &FinancialLegV1| civil_date(basis, &leg.effective, &leg.posting);
    legs.iter()
        .copied()
        .filter(|leg| {
            dated(basis, leg).is_some_and(|d| d <= day)
                && anchor
                    .is_none_or(|a| dated(DateBasis::Effective, leg).is_some_and(|d| d > a.cutoff))
        })
        .collect()
}

/// The state's accounting index, which must be current with the state.
pub(crate) fn current_index(state: &DomainState) -> Result<&AccountingIndex, EngineError> {
    let index = state.accounting().ok_or_else(incomplete)?;
    if index.prefix.through != state.through()
        || index.prefix.domain_digest != state.domain_digest()
    {
        return Err(stale());
    }
    Ok(index)
}

/// Whether `leg` is live: a live Activity recognition lists it. A
/// recognition is live until the accounting index records its reversal.
/// `reversed` holds the recognitions the current index records as reversed.
pub(crate) fn live(
    state: &DomainState,
    reversed: &BTreeSet<RecognitionId>,
    leg: &FinancialLegV1,
) -> bool {
    state
        .records()
        .listing(leg.id)
        .any(|r| r.kind == RecognitionKind::Activity && !reversed.contains(&r.id))
}

/// The live legs on `account`, in leg order, read through the legs on the
/// account alone. The index must be current with the state.
pub(crate) fn live_legs_on(
    state: &DomainState,
    account: AccountId,
) -> Result<Vec<&FinancialLegV1>, EngineError> {
    let reversed = &current_index(state)?.reversed;
    let mut legs = Vec::new();
    for leg in state.records().legs_on(account) {
        if live(state, reversed, leg) {
            legs.push(leg);
        }
    }
    Ok(legs)
}

/// The live legs an Activity claim on `scope` reads, given `on_account`, the
/// live legs on its account: those that affect it there, and every live leg
/// that allocates a record it names, in leg order. They are the live legs
/// that `scope.relevant` accepts.
pub(crate) fn relevant_legs<'s>(
    state: &'s DomainState,
    scope: &ClaimScope<'_>,
    on_account: &[&'s FinancialLegV1],
) -> Result<Vec<&'s FinancialLegV1>, EngineError> {
    let legs = on_account.iter().copied().filter(|leg| scope.relevant(leg));
    with_allocating(state, scope, legs)
}

/// The live legs a Balance claim on `scope` reads, given `on_account`, the
/// live legs on its account, in leg order: with an active anchor whose
/// cutoff is on or before the boundary, the legs `added_legs` takes for it
/// by the scope's basis; each leg on the account with no civil date by that
/// basis; and every live leg that allocates a record it names.
pub(crate) fn balance_legs<'s>(
    state: &'s DomainState,
    scope: &ClaimScope<'_>,
    on_account: &[&'s FinancialLegV1],
) -> Result<Vec<&'s FinancialLegV1>, EngineError> {
    let anchor = Anchor::active(state, scope.account)?.filter(|a| scope.decided_by(a));
    let added = match &anchor {
        Some(anchor) => added_legs(on_account, Some(anchor), scope.basis, scope.end),
        None => Vec::new(),
    };
    let unmapped = on_account.iter().copied().filter(|leg| scope.unmapped(leg));
    with_allocating(state, scope, added.into_iter().chain(unmapped))
}

/// The live leg `id` names, if it names one.
pub(crate) fn live_leg(
    state: &DomainState,
    id: RecordId,
) -> Result<Option<&FinancialLegV1>, EngineError> {
    let reversed = &current_index(state)?.reversed;
    Ok(match state.records().get(&id) {
        Some(AuthoritativeRecordV1::FinancialLeg(leg)) if live(state, reversed, leg) => Some(leg),
        _ => None,
    })
}

/// `legs` and every live leg that allocates an observation one of them
/// allocates, in leg order. An Activity comparison reads these siblings to
/// find a line identity allocated more than once.
pub(crate) fn with_siblings<'s>(
    state: &'s DomainState,
    legs: &[&'s FinancialLegV1],
) -> Result<Vec<&'s FinancialLegV1>, EngineError> {
    let reversed = &current_index(state)?.reversed;
    let mut all: BTreeMap<LegId, &FinancialLegV1> = legs.iter().map(|leg| (leg.id, *leg)).collect();
    for leg in legs {
        for allocation in &leg.allocations {
            for sibling in state.records().allocating(allocation.observation) {
                if live(state, reversed, sibling) {
                    all.insert(sibling.id, sibling);
                }
            }
        }
    }
    Ok(all.into_values().collect())
}

/// `legs` and every live leg that allocates a record `scope` names, in leg
/// order.
fn with_allocating<'s>(
    state: &'s DomainState,
    scope: &ClaimScope<'_>,
    legs: impl Iterator<Item = &'s FinancialLegV1>,
) -> Result<Vec<&'s FinancialLegV1>, EngineError> {
    let reversed = &current_index(state)?.reversed;
    let mut legs: BTreeMap<LegId, &FinancialLegV1> = legs.map(|leg| (leg.id, leg)).collect();
    for named in scope.evidence {
        for leg in state.records().allocating(*named) {
            if live(state, reversed, leg) {
                legs.insert(leg.id, leg);
            }
        }
    }
    Ok(legs.into_values().collect())
}

pub(crate) fn stale() -> EngineError {
    EngineError {
        class: ErrorClass::StaleBasis,
        affected_scope: vec![],
        field: None,
        next_action: SafeNextAction::RefreshBasis,
        detail: None,
    }
}

/// The named receipt and coverage that report the whole interval complete by
/// the scope's basis, if any. When several named receipts do, the one
/// committed last.
fn coverage<'a>(
    state: &'a DomainState,
    scope: &ClaimScope<'_>,
) -> Option<(ReceiptId, &'a CoverageV1)> {
    let mut used: Option<(ReceiptId, &CoverageV1)> = None;
    for id in scope.evidence {
        let Some(AuthoritativeRecordV1::ImportReceipt(receipt)) = state.records().get(id) else {
            continue;
        };
        let complete = receipt.reported_coverage.iter().find(|c| {
            c.status == CoverageStatus::Complete
                && c.scope.basis == scope.basis
                && c.scope
                    .start
                    .is_none_or(|start| scope.start.is_some_and(|s| start <= s))
                && c.scope.end.is_none_or(|end| scope.end <= end)
        });
        if let Some(c) = complete
            && used.is_none_or(|(prior, _)| committed(state, receipt.id) > committed(state, prior))
        {
            used = Some((receipt.id, c));
        }
    }
    used
}

/// Whether a receipt `scope` names reports its whole interval complete by
/// its basis, and no later receipt from that receipt's source contradicts
/// it: the Activity claim's `IncompleteInterval` rule.
pub(crate) fn covered(state: &DomainState, scope: &ClaimScope<'_>) -> bool {
    coverage(state, scope).is_some_and(|(named, _)| contradictions(state, scope, named).is_empty())
}

/// The commit that recorded receipt `id`, if replay recorded it.
fn committed(state: &DomainState, id: ReceiptId) -> Option<CommitSeq> {
    state.first_commit(id)
}

/// The receipts that contradict receipt `named`: each comes from the same
/// source, was committed after it, and reports coverage by the scope's basis
/// that overlaps the interval and is not complete. Each comes with those
/// coverage entries, in receipt ID order.
fn contradictions(
    state: &DomainState,
    scope: &ClaimScope<'_>,
    named: ReceiptId,
) -> Vec<(ReceiptId, Vec<CoverageV1>)> {
    let Some(named_receipt) = state.records().find(named) else {
        return Vec::new();
    };
    let after = committed(state, named);
    let mut found = Vec::new();
    for receipt in state.records().receipts_from(&named_receipt.source) {
        let Some(commit) = committed(state, receipt.id) else {
            continue;
        };
        if Some(commit) <= after {
            continue;
        }
        let entries: Vec<_> = receipt
            .reported_coverage
            .iter()
            .filter(|c| {
                c.status != CoverageStatus::Complete
                    && c.scope.basis == scope.basis
                    && c.scope.start.is_none_or(|start| start <= scope.end)
                    && c.scope
                        .end
                        .is_none_or(|end| scope.start.is_none_or(|s| s <= end))
            })
            .cloned()
            .collect();
        if !entries.is_empty() {
            found.push((receipt.id, entries));
        }
    }
    found
}

/// The ID of the latest explicit revision of `observation`.
pub(crate) fn current_version(
    state: &DomainState,
    observation: &ObservationVersionV1,
) -> ObservationId {
    let current = state.records().current(observation.revision.identity);
    current.map_or(observation.id, |o| o.id)
}

/// The latest explicit revision of the observation version `observation`
/// names that `records` hold.
pub(crate) fn latest_version(
    records: Overlay<'_>,
    observation: ObservationId,
) -> Option<&ObservationVersionV1> {
    records.current(records.find(observation)?.revision.identity)
}

/// What a Holdings claim reads of the journal at its boundary: what the one
/// position whose quantity account is the scope account holds by then, and
/// the records that decide it, in ID order. Those are each live recognition
/// that posts the account by then, the recognition of each trade by then
/// whose quantity is missing, and each unsupported corporate action on the
/// security in effect by then. The quantity engine reads by effective date,
/// so another basis is refused.
pub(crate) fn quantity_read(
    state: &DomainState,
    scope: &ClaimScope<'_>,
) -> Result<(PositionHoldingsV1, Vec<RecordId>), EngineError> {
    if scope.basis != DateBasis::Effective {
        return Err(EngineError::refused("cutoffs.basis"));
    }
    let position = crate::investments::holdings::position_of(state, scope.account)?;
    let read = InvestmentEngine::holdings(state, position.id, scope.end)?;
    let mut records = crate::investments::quantity::posting(state, scope.account, scope.end)?;
    for trade in &read.missing_quantity {
        let Some(trade) = state.records().find(*trade) else {
            return Err(incomplete());
        };
        records.insert(trade.recognition.into());
    }
    records.extend(read.unresolved.iter().map(|&action| RecordId::from(action)));
    Ok((read, records.into_iter().collect()))
}

/// The account's current catalog terms.
pub(crate) fn catalog(
    state: &DomainState,
    account: AccountId,
) -> Result<SetAccountCatalogV1, EngineError> {
    let component = state
        .records()
        .of::<AccountComponentV1>()
        .find(|c| c.account_id == account)
        .map(|c| c.id)
        .ok_or_else(|| EngineError::refused("scope"))?;
    Ok(CatalogEngine::current(state, component)?.catalog)
}

/// What a claim's dependency digest covers, read at one state.
#[derive(Clone)]
pub(crate) struct ClaimInputs {
    /// Each named observation and its latest explicit revision.
    observations: Vec<(ObservationId, ObservationId)>,
    /// Each relevant live leg, in leg order; for a Holdings claim, each
    /// record its journal quantity read, in ID order.
    rows: Vec<serde_json::Value>,
    /// The account's catalog terms with a blank display name.
    catalog: SetAccountCatalogV1,
    /// The coverage an Activity claim used.
    coverage: Option<(ReceiptId, CoverageV1)>,
    /// The later receipts that contradict that coverage, with their
    /// overlapping coverage entries.
    contradictions: Vec<(ReceiptId, Vec<CoverageV1>)>,
    /// The account's active anchor, when it decides the claim.
    pub(crate) anchor: Option<Anchor>,
}

impl ClaimInputs {
    /// What a claim on `scope` reads at `state`. `legs` are the live legs
    /// relevant to the scope; a Holdings claim reads its journal quantity
    /// instead and passes none.
    pub(crate) fn read(
        state: &DomainState,
        scope: &ClaimScope<'_>,
        legs: &[&FinancialLegV1],
    ) -> Result<Self, EngineError> {
        let mut observations = Vec::new();
        for id in scope.evidence {
            if let Some(AuthoritativeRecordV1::ObservationVersion(o)) = state.records().get(id) {
                observations.push((o.id, current_version(state, o)));
            }
        }
        observations.sort();
        observations.dedup();
        let rows = if scope.kind == ReconciliationKindV1::Holdings {
            quantity_read(state, scope)?
                .1
                .iter()
                .map(|id| json!(id))
                .collect()
        } else {
            legs.iter().map(|leg| row(leg)).collect()
        };
        let mut catalog = catalog(state, scope.account)?;
        catalog.display_name = String::new();
        let coverage = match scope.kind {
            ReconciliationKindV1::Activity => coverage(state, scope).map(|(id, c)| (id, c.clone())),
            _ => None,
        };
        let contradictions = coverage
            .as_ref()
            .map_or_else(Vec::new, |(named, _)| contradictions(state, scope, *named));
        Ok(Self {
            observations,
            rows,
            catalog,
            coverage,
            contradictions,
            anchor: Anchor::active(state, scope.account)?.filter(|a| scope.decided_by(a)),
        })
    }

    /// A named receipt reports the whole interval complete, and no later
    /// receipt from its source contradicts it.
    pub(crate) fn complete(&self) -> bool {
        self.coverage.is_some() && self.contradictions.is_empty()
    }

    pub(crate) fn digest(&self, scope: &ClaimScope<'_>) -> Result<Digest, EngineError> {
        let inputs = json!({
            "account": scope.account,
            "cutoffs": DateScope {
                start: scope.start,
                end: Some(scope.end),
                basis: scope.basis,
            },
            "observations": self.observations,
            "rows": self.rows,
            "catalog": self.catalog,
            "coverage": self.coverage,
            "contradictions": self.contradictions,
            "anchor": self
                .anchor
                .as_ref()
                .map(|a| json!({"segment": a.segment, "opening": a.opening})),
        });
        let bytes = serde_json::to_vec(&inputs).map_err(|_| EngineError::refused("scope"))?;
        let mut hash = Sha256::new();
        hash.update(match scope.kind {
            ReconciliationKindV1::Activity => {
                &b"currents/reconciliation-dependencies/activity/v1\0"[..]
            }
            ReconciliationKindV1::Balance => {
                &b"currents/reconciliation-dependencies/balance/v1\0"[..]
            }
            ReconciliationKindV1::Holdings => {
                &b"currents/reconciliation-dependencies/holdings/v1\0"[..]
            }
            ReconciliationKindV1::Relationship => return Err(EngineError::version()),
        });
        hash.update(&bytes);
        Ok(Digest(hash.finalize().into()))
    }

    /// The inputs that differ from the ones `claim` compared, when its
    /// recorded digest is not the digest of these inputs. The claim records
    /// the legs it compared, the anchor's segment where an anchor decided it,
    /// whether its interval was complete and the commit it read through, and
    /// evaluation accepts only named observations without a later revision.
    /// A named receipt never changes, and the contradicting receipts it read
    /// are the ones committed through that commit. So when the interval's
    /// completeness and those receipts are unchanged, a remaining difference
    /// is in the account's catalog terms.
    pub(crate) fn changes(
        &self,
        state: &DomainState,
        scope: &ClaimScope<'_>,
        claim: &ReconciliationClaimV1,
    ) -> Result<Vec<InvalidationReasonV1>, EngineError> {
        let mut reasons = Vec::new();
        if self.digest(scope)? == claim.dependency_digest {
            return Ok(reasons);
        }
        let mut compared = self.clone();
        compared.rows = Vec::new();
        for id in &claim.accounting_dependencies {
            match state.records().get(id) {
                Some(AuthoritativeRecordV1::FinancialLeg(leg)) => compared.rows.push(row(leg)),
                Some(
                    AuthoritativeRecordV1::Recognition(_)
                    | AuthoritativeRecordV1::CorporateAction(_),
                ) if scope.kind == ReconciliationKindV1::Holdings => {
                    compared.rows.push(json!(id));
                }
                _ => {}
            }
        }
        for (named, current) in &mut compared.observations {
            *current = *named;
        }
        compared.anchor = Anchor::named(state, claim)?;
        let through = claim.basis.through_commit;
        compared
            .contradictions
            .retain(|(id, _)| committed(state, *id).is_some_and(|c| c <= through));
        if compared.rows != self.rows {
            reasons.push(InvalidationReasonV1::ScopeActivity);
        }
        if compared.observations != self.observations {
            reasons.push(InvalidationReasonV1::EvidenceRevision);
        }
        if compared.anchor != self.anchor {
            reasons.push(InvalidationReasonV1::Anchor);
        }
        let complete = !claim.reasons.contains(&ClaimReasonV1::IncompleteInterval);
        if scope.kind == ReconciliationKindV1::Activity
            && (complete != self.complete() || compared.contradictions != self.contradictions)
        {
            reasons.push(InvalidationReasonV1::Coverage);
        } else if compared.digest(scope)? != claim.dependency_digest {
            reasons.push(InvalidationReasonV1::AccountMapping);
        }
        Ok(reasons)
    }
}

/// The current revision of the association family that revision `named`
/// belongs to.
pub(crate) fn association(
    state: &DomainState,
    named: RecordId,
) -> Result<AssociationRevisionV1, EngineError> {
    let Some(AuthoritativeRecordV1::AssociationRevision(revision)) = state.records().get(&named)
    else {
        return Err(EngineError::refused("evidence").naming(named));
    };
    state
        .records()
        .current(revision.revision.identity)
        .cloned()
        .ok_or_else(|| EngineError::refused("evidence").naming(named))
}

/// A Relationship claim's dependency digest: the association's identity and
/// the revision the claim compared. Association revisions never change, so a
/// later revision is the only change to what the claim compared.
pub(crate) fn relationship_digest(revision: &AssociationRevisionV1) -> Result<Digest, EngineError> {
    let inputs = json!({
        "identity": revision.revision.identity,
        "revision": revision.id,
    });
    let bytes = serde_json::to_vec(&inputs).map_err(|_| EngineError::refused("evidence"))?;
    let mut hash = Sha256::new();
    hash.update(b"currents/reconciliation-dependencies/relationship/v1\0");
    hash.update(&bytes);
    Ok(Digest(hash.finalize().into()))
}

/// One recognized leg, without posting or recognition IDs.
fn row(leg: &FinancialLegV1) -> serde_json::Value {
    let mut allocations = leg.allocations.clone();
    allocations.sort_by_key(|a| {
        (
            a.observation,
            a.facet,
            a.amount.coefficient(),
            a.amount.scale(),
        )
    });
    json!({
        "leg": leg.id,
        "account": leg.account_id,
        "unit": leg.movement.unit_id(),
        "effective": leg.effective,
        "posting": leg.posting,
        "amount": leg.movement,
        "allocations": allocations,
    })
}
