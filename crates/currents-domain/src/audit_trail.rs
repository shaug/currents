//! Incremental replay audits. A full recognition and identity audit of a
//! verified projection records what it established. After a commit that only
//! adds evidence, adoptions, pending expiries, trades, exchanges, their
//! recognitions and new openings' first segments, the next audit checks the
//! new records against that record instead of revalidating every earlier
//! adoption. Any other commit, and any new record the record cannot clear,
//! gets the full audit, so every result, error included, is the one the full
//! audit gives.
use crate::recognition::{
    Fact, Ownership, Pending, RecognitionEngine, audit_adoption, facet_of, fact,
};
use currents_types::{
    accounting::AccountingIndexV1,
    commands::DomainCommitV1,
    errors::EngineError,
    ids::{
        AccountId, AdoptionId, CommitSeq, Digest, LegId, LineageId, ObservationId, PostingId,
        RecognitionId, RecordId,
    },
    ledger::RecognitionV1,
    recognition::{ActivityAdoptionV1, ActivityRequestV1, AdoptedFacetV1},
    records::AuthoritativeRecordV1,
    state::DomainState,
};
use std::collections::BTreeSet;

/// What the last full or incremental audit established about a verified
/// projection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AuditTrail {
    /// The prefix the audits passed for.
    at: Option<(CommitSeq, Digest)>,
    /// The last commit `ReplayEngine::apply_traced` applied wrote only new IDs.
    fresh: Option<CommitSeq>,
    /// The prefix holds a correction revision, so adoptions may be retired,
    /// split or replaced; every check then runs in full.
    corrected: bool,
    /// The prefix holds an association revision or a segment re-emission.
    associated: bool,
    /// The accounting index's declarations: calendar, units, accounts, date
    /// policies and reversed recognitions.
    declarations: (bool, usize, usize, usize, usize),
    /// What the adoptions own, and the pending adoptions nothing consumed.
    owned: Ownership,
    /// The lineages of adopted recognitions.
    adopted_lineages: BTreeSet<LineageId>,
    /// Every recognition's IDs, legs, lineages, postings and allocated facts.
    recognitions: BTreeSet<RecognitionId>,
    legs: BTreeSet<LegId>,
    lineages: BTreeSet<LineageId>,
    postings: BTreeSet<PostingId>,
    allocations: BTreeSet<Fact>,
    /// An allocation's observation has no valid source root.
    allocation_failed: bool,
}

fn declarations(index: &AccountingIndexV1) -> (bool, usize, usize, usize, usize) {
    (
        index.calendar_declared,
        index.units.len(),
        index.accounts.len(),
        index.date_policies.len(),
        index.reversed.len(),
    )
}

impl AuditTrail {
    /// Audit `state` in full, as `RecognitionEngine::audit` and
    /// `IdentityEngine::audit` do, and record what the audits established.
    pub fn verified(state: &DomainState) -> Result<Self, EngineError> {
        let (adoptions, owned) = RecognitionEngine::audit_detail(state)?;
        crate::associations::IdentityEngine::audit(state)?;
        let mut trail = Self {
            at: Some((state.through(), state.domain_digest())),
            owned,
            ..Self::default()
        };
        for record in state.records().values() {
            match record {
                AuthoritativeRecordV1::RecognitionCorrectionRevision(_) => trail.corrected = true,
                AuthoritativeRecordV1::AssociationRevision(_)
                | AuthoritativeRecordV1::SegmentReemission(_) => trail.associated = true,
                AuthoritativeRecordV1::Recognition(r) => trail.add_recognition(state, r),
                _ => {}
            }
        }
        for adoption in &adoptions {
            if let Some(id) = adoption.recognition()
                && let Some(r) = state.records().find(id)
            {
                trail.adopted_lineages.insert(r.lineage);
            }
        }
        trail.declarations = state.accounting().map(declarations).unwrap_or_default();
        Ok(trail)
    }

    /// The audits after `commit` moved the projection the trail describes to
    /// `state` through `ReplayEngine::apply_traced` and the accounting index:
    /// the result of `RecognitionEngine::audit` and then
    /// `IdentityEngine::audit` on `state`.
    pub fn audit(
        &mut self,
        state: &DomainState,
        commit: &DomainCommitV1,
    ) -> Result<(), EngineError> {
        if !self.extend(state, commit) {
            *self = Self::verified(state)?;
        }
        Ok(())
    }

    /// The trail describes `state`, which holds no correction revision.
    pub(crate) fn simple_at(&self, state: &DomainState) -> bool {
        !self.corrected && self.at == Some((state.through(), state.domain_digest()))
    }

    pub(crate) fn applied(&mut self, commit: &DomainCommitV1, fresh: bool) {
        self.fresh = fresh.then_some(commit.seq);
    }

    /// No recognition of the prefix shares a leg, ID, lineage, posting or
    /// allocated fact with the draft, so the draft's scan of every earlier
    /// recognition would find nothing. `roots` are the facets' fact roots.
    pub(crate) fn clear_of(
        &self,
        state: &DomainState,
        request: &ActivityRequestV1,
        recognition: Option<&RecognitionV1>,
        facets: &[AdoptedFacetV1],
        roots: &[Result<ObservationId, EngineError>],
    ) -> bool {
        self.simple_at(state)
            && !request.event.legs.iter().any(|l| self.legs.contains(l))
            && recognition.is_none_or(|r| {
                !self.recognitions.contains(&r.id)
                    && !self.lineages.contains(&r.lineage)
                    && !r.postings.iter().any(|p| self.postings.contains(&p.id))
            })
            && (facets.is_empty()
                || (!self.allocation_failed
                    && facets.iter().zip(roots).all(|(binding, root)| {
                        root.as_ref().is_ok_and(|root| {
                            !self.allocations.contains(&(*root, binding.source.facet))
                        })
                    })))
    }

    /// The prefix's adoptions pass the ownership check with `adoption`, whose
    /// legs are on `accounts`, as one more owner.
    pub(crate) fn admits(
        &self,
        state: &DomainState,
        adoption: &ActivityAdoptionV1,
        accounts: BTreeSet<AccountId>,
    ) -> bool {
        self.owner(state, adoption, accounts, &mut Ownership::default())
    }

    /// Whether `adoption` is a pending adoption that nothing consumed, when
    /// the trail describes `state`.
    pub(crate) fn unconsumed(&self, state: &DomainState, adoption: AdoptionId) -> Option<bool> {
        self.simple_at(state)
            .then(|| self.owned.pending.contains_key(&adoption))
    }

    /// Whether the prefix's adoptions and the commit's `added` owners pass
    /// the ownership check with `adoption`, whose legs are on `accounts`, as
    /// one more owner; if so, add it to `added`. It may share facts only with
    /// the pending adoption it consumes, which nothing consumed yet and whose
    /// legs are on the same accounts. An opening also owns its included facts.
    fn owner(
        &self,
        state: &DomainState,
        adoption: &ActivityAdoptionV1,
        accounts: BTreeSet<AccountId>,
        added: &mut Ownership,
    ) -> bool {
        let owned = &self.owned;
        let mut legs = BTreeSet::new();
        if !adoption
            .legs
            .iter()
            .all(|leg| !owned.legs.contains(leg) && !added.legs.contains(leg) && legs.insert(*leg))
        {
            return false;
        }
        let recognition = adoption.recognition();
        if recognition
            .is_some_and(|r| owned.recognitions.contains(&r) || added.recognitions.contains(&r))
        {
            return false;
        }
        let consumes = match adoption.prior_pending() {
            None => None,
            Some(prior) => match owned.pending.get(&prior) {
                Some(pending)
                    if !added.consumed.contains(&prior) && pending.accounts == accounts =>
                {
                    Some((prior, pending))
                }
                _ => return false,
            },
        };
        let mut facts = BTreeSet::new();
        for facet in &adoption.facets {
            match facet_of(state, &facet.source, false) {
                Ok((fact, _))
                    if !added.facts.contains(&fact)
                        && (!owned.facts.contains(&fact)
                            || consumes.is_some_and(|(_, p)| p.facts.contains(&fact))) =>
                {
                    facts.insert(fact);
                }
                _ => return false,
            }
        }
        let mut included = BTreeSet::new();
        for source in adoption.opening().iter().flat_map(|o| &o.included_activity) {
            match fact(state, source) {
                Ok(fact)
                    if !owned.facts.contains(&fact)
                        && !added.facts.contains(&fact)
                        && !facts.contains(&fact)
                        && included.insert(fact) => {}
                _ => return false,
            }
        }
        added.legs.append(&mut legs);
        added.recognitions.extend(recognition);
        added.consumed.extend(consumes.map(|(prior, _)| prior));
        if adoption.status.is_pending() {
            let facts = facts.clone();
            added
                .pending
                .insert(adoption.id, Pending { facts, accounts });
        }
        added.facts.append(&mut facts);
        added.facts.append(&mut included);
        true
    }

    fn add_recognition(&mut self, state: &DomainState, r: &RecognitionV1) {
        self.recognitions.insert(r.id);
        self.legs.extend(r.leg_ids.iter().copied());
        self.lineages.insert(r.lineage);
        self.postings.extend(r.postings.iter().map(|p| p.id));
        for allocation in &r.evidence_allocations {
            match crate::recognition::source_root(state, allocation.observation) {
                Ok((root, _)) => {
                    self.allocations.insert((root, allocation.facet));
                }
                Err(_) => self.allocation_failed = true,
            }
        }
    }

    /// Check `commit`'s new records against the trail and record them.
    /// Returns false, leaving the trail to be rebuilt, unless the full audit
    /// of `state` is known to pass.
    fn extend(&mut self, state: &DomainState, commit: &DomainCommitV1) -> bool {
        let Some(prior) = commit.seq.0.checked_sub(1) else {
            return false;
        };
        let Some(index) = state.accounting() else {
            return false;
        };
        // The commit wrote only new IDs over a prefix the trail describes,
        // and changed no correction or index declaration that an earlier
        // adoption's audit reads.
        if self.at != Some((CommitSeq(prior), commit.previous_digest))
            || self.fresh != Some(commit.seq)
            || self.corrected
            || declarations(index) != self.declarations
            || index.prefix.through != state.through()
            || index.prefix.domain_digest != state.domain_digest()
        {
            return false;
        }
        // Each kind below is read by an earlier adoption's audit only through
        // its own ID, which is new here. A parse product of a new observation
        // version joins no earlier version's products. An earlier opening's
        // audit reads its component's segments, and a new opening's audit
        // reads the same chain.
        let versions: BTreeSet<ObservationId> = commit
            .records
            .iter()
            .filter_map(|record| match record {
                AuthoritativeRecordV1::ObservationVersion(o) => Some(o.id),
                _ => None,
            })
            .collect();
        let mut recognitions = Vec::new();
        let mut adoptions = Vec::new();
        let mut expiries = Vec::new();
        let mut segments = Vec::new();
        for record in &commit.records {
            match record {
                AuthoritativeRecordV1::ImportReceipt(_)
                | AuthoritativeRecordV1::ObservationVersion(_)
                | AuthoritativeRecordV1::FinancialEvent(_)
                | AuthoritativeRecordV1::FinancialLeg(_)
                | AuthoritativeRecordV1::FrozenAccountingManifest(_)
                | AuthoritativeRecordV1::Trade(_)
                | AuthoritativeRecordV1::FxExchange(_) => {}
                AuthoritativeRecordV1::AddressedParseProduct(p)
                    if versions.contains(&p.product.source_version_id) => {}
                AuthoritativeRecordV1::Recognition(r) => recognitions.push(r),
                AuthoritativeRecordV1::ActivityAdoption(a) => adoptions.push(a),
                AuthoritativeRecordV1::PendingExpiry(e) => expiries.push(e),
                AuthoritativeRecordV1::AccountingSegment(s) if s.prior_segment.is_none() => {
                    segments.push(s.id);
                }
                _ => return false,
            }
        }
        // Each first segment is a new opening's.
        if !segments.iter().all(|id| {
            adoptions
                .iter()
                .any(|a| a.opening().is_some_and(|o| o.segment_id == *id))
        }) {
            return false;
        }
        // A new recognition of an adopted lineage would fail that adoption's
        // audit.
        if recognitions
            .iter()
            .any(|r| self.adopted_lineages.contains(&r.lineage))
        {
            return false;
        }
        let mut added = Ownership::default();
        let mut lineages = Vec::new();
        for a in adoptions {
            // A posted adoption's recognition is new here.
            let own = match a.recognition() {
                None => None,
                Some(id) => match recognitions.iter().find(|r| r.id == id) {
                    Some(r) => Some(*r),
                    None => return false,
                },
            };
            // Its recognition is the only one of its lineage when no earlier
            // recognition and no other new one shares it.
            let sole = |r: &RecognitionV1| {
                !self.lineages.contains(&r.lineage)
                    && recognitions
                        .iter()
                        .filter(|n| n.lineage == r.lineage)
                        .count()
                        == 1
            };
            if audit_adoption(state, RecordId::from(a.id), a, false, sole).is_err() {
                return false;
            }
            let Ok(accounts) = crate::recognition::accounts(state, &a.legs) else {
                return false;
            };
            if !self.owner(state, a, accounts, &mut added) {
                return false;
            }
            lineages.extend(own.map(|r| r.lineage));
        }
        // An expiry consumes a pending adoption that nothing consumed.
        for e in expiries {
            if crate::expiry::validate(state, e).is_err()
                || !self.owned.pending.contains_key(&e.pending_adoption)
                || !added.consumed.insert(e.pending_adoption)
            {
                return false;
            }
        }
        for id in &added.consumed {
            self.owned.pending.remove(id);
        }
        self.owned.consumed.append(&mut added.consumed);
        self.owned.legs.append(&mut added.legs);
        self.owned.recognitions.append(&mut added.recognitions);
        self.owned.facts.append(&mut added.facts);
        self.owned.pending.append(&mut added.pending);
        self.adopted_lineages.extend(lineages);
        for r in recognitions {
            self.add_recognition(state, r);
        }
        self.at = Some((commit.seq, commit.digest));
        self.fresh = None;
        // The identity audit finds nothing to check without an association
        // revision or a segment re-emission, and the commit adds neither.
        if self.associated {
            return crate::associations::IdentityEngine::audit(state).is_ok();
        }
        true
    }
}
