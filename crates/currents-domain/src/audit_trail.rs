//! Incremental replay audits. A full recognition and identity audit of a
//! verified projection records what it established. After a commit that
//! writes only new IDs, the next audit checks the new records against that
//! record instead of revalidating every earlier adoption, when each new
//! record is of a kind that cannot change an earlier adoption's audit.
//! `AuditTrail::extend` names every record kind with the reason it clears
//! or gets the full audit. Any other commit, such as a correction, an
//! association revision, a split correction or a second component on an
//! account, and any new record the record cannot clear, gets the full audit,
//! so every result, error included, is the one the full audit gives.
use crate::recognition::{
    Fact, Ownership, Pending, RecognitionEngine, audit_adoption, facet_of, fact,
};
use currents_types::state::snapshot;
use currents_types::{
    associations::AssociationRevisionV1,
    errors::EngineError,
    ids::{
        AccountId, AdoptionId, CommitSeq, Digest, LegId, LineageId, ObservationId, PostingId,
        RecognitionId,
    },
    ledger::{RecognitionCorrectionRevisionV1, RecognitionV1, SegmentReemissionV1},
    recognition::{ActivityAdoptionV1, ActivityRequestV1, AdoptedFacetV1, PendingExpiryV1},
    records::AuthoritativeRecordV1,
    results::DomainCommitV1,
    state::DomainState,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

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
    /// The trail describes an earlier commit and holds only its pending
    /// adoptions, so planning never uses it.
    earlier: bool,
    /// The prefix holds an association revision or a segment re-emission.
    associated: bool,
    /// What the adoptions own, and the pending adoptions nothing consumed.
    owned: Ownership,
    /// The commit that consumed each consumed pending adoption.
    consumed_at: BTreeMap<AdoptionId, CommitSeq>,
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
        let records = state.records();
        trail.corrected = records
            .of::<RecognitionCorrectionRevisionV1>()
            .next()
            .is_some();
        trail.associated = records.of::<AssociationRevisionV1>().next().is_some()
            || records.of::<SegmentReemissionV1>().next().is_some();
        for r in records.of::<RecognitionV1>() {
            trail.add_recognition(state, r);
        }
        for adoption in &adoptions {
            if let Some(id) = adoption.recognition()
                && let Some(r) = state.records().find(id)
            {
                trail.adopted_lineages.insert(r.lineage);
            }
        }
        // A pending adoption is consumed from the first commit that holds an
        // adoption or expiry naming it.
        let consumers = adoptions
            .iter()
            .filter_map(|a| Some((a.prior_pending()?, state.first_commit(a.id)?)))
            .chain(
                records
                    .of::<PendingExpiryV1>()
                    .filter_map(|e| Some((e.pending_adoption, state.first_commit(e.id)?))),
            );
        for (pending, commit) in consumers {
            trail
                .consumed_at
                .entry(pending)
                .and_modify(|at| *at = (*at).min(commit))
                .or_insert(commit);
        }
        Ok(trail)
    }

    /// A trail that describes `earlier`, when this trail describes `head`,
    /// the prefix holds no correction revision, and `earlier` is `head` as
    /// it was at an earlier commit. It holds only the pending adoptions that
    /// nothing had consumed by then, so `RecognitionEngine::pending_traced`
    /// reads them from it, and planning never uses it.
    pub fn at(&self, head: &DomainState, earlier: &DomainState) -> Option<AuditTrail> {
        let through = earlier.through();
        let index = head.accounting()?;
        if !self.simple_at(head) || index.prefix.through != head.through() {
            return None;
        }
        // Each step of the index records the prefix before its commit.
        let digest = match index
            .steps
            .iter()
            .rev()
            .find(|s| s.prior.through == through)
        {
            Some(step) => step.prior.domain_digest,
            None if through == head.through() => head.domain_digest(),
            None => return None,
        };
        if digest != earlier.domain_digest() {
            return None;
        }
        // A pending adoption written by `through` was pending then unless a
        // commit by then consumed it.
        let mut pending = BTreeMap::new();
        for id in self.owned.pending.keys().chain(self.owned.consumed.iter()) {
            if earlier.records().find(*id).is_none() {
                continue;
            }
            let consumed = match self.consumed_at.get(id) {
                Some(commit) => commit.0 <= through.0,
                None if self.owned.pending.contains_key(id) => false,
                None => return None,
            };
            if !consumed {
                pending.insert(*id, Pending::default());
            }
        }
        Some(AuditTrail {
            at: Some((through, earlier.domain_digest())),
            earlier: true,
            owned: Ownership {
                pending,
                ..Ownership::default()
            },
            ..AuditTrail::default()
        })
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
        !self.corrected && !self.earlier && self.describes(state)
    }

    /// The trail records the audits of `state`. Its unconsumed pending
    /// adoptions are then the full audit's, even after a correction
    /// revision, because such a prefix gets a full audit at every commit.
    fn describes(&self, state: &DomainState) -> bool {
        self.at == Some((state.through(), state.domain_digest()))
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
        self.describes(state)
            .then(|| self.owned.pending.contains_key(&adoption))
    }

    /// Each pending adoption that nothing consumed, in ID order, when the
    /// trail describes `state`.
    pub(crate) fn pending(
        &self,
        state: &DomainState,
    ) -> Option<impl Iterator<Item = AdoptionId> + '_> {
        self.describes(state)
            .then(|| self.owned.pending.keys().copied())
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
        // and the prefix holds no correction revision. The native index adds
        // declarations but never changes one, so an earlier adoption's audit
        // reads the same calendar, units, accounts and date policies.
        if self.at != Some((CommitSeq(prior), commit.previous_digest))
            || self.fresh != Some(commit.seq)
            || self.corrected
            || self.earlier
            || index.prefix.through != state.through()
            || index.prefix.domain_digest != state.domain_digest()
        {
            return false;
        }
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
            use AuthoritativeRecordV1 as R;
            match record {
                // An earlier adoption's audit reads these kinds only through
                // IDs its own records name, and these IDs are new.
                R::ImportReceipt(_)
                | R::ObservationVersion(_)
                | R::FinancialEvent(_)
                | R::FinancialLeg(_)
                | R::FrozenAccountingManifest(_) => {}
                // A parse product of a new observation version joins no
                // earlier version's products.
                R::AddressedParseProduct(p) if versions.contains(&p.product.source_version_id) => {}
                // A product of an earlier observation version, such as a
                // reparse, can change what an earlier adoption's audit reads
                // of that version.
                R::AddressedParseProduct(_) => return false,
                // No audit reads these kinds. A policy revision changes no
                // dataset policy, an agent grant changes no accounting, and an audit checks splits only when it
                // admits a new opening. Their recognitions are checked below.
                R::Trade(_)
                | R::FxExchange(_)
                | R::FxRates(_)
                | R::ManualObservation(_)
                | R::LoanPayment(_)
                | R::DatasetPolicyRevision(_)
                | R::AgentAccess(_)
                | R::Security(_)
                | R::Reinvestment(_)
                | R::CorporateAction(_)
                | R::DisposalBasis(_)
                | R::LotTransfer(_)
                | R::Organization(_)
                | R::OrganizationAssignment(_)
                | R::OrganizationProposal(_)
                | R::RuleDefinition(_)
                | R::RuleGrant(_)
                | R::ReconciliationClaim(_)
                | R::ReconciliationDisposition(_)
                | R::Review(_) => {}
                // An audit reads a catalog's origin, which a revision keeps;
                // the lifecycle matters only to a new adoption.
                R::AccountCatalogRevision(_) => {}
                // No recognition or identity audit reads a commitment, an
                // occurrence match, a scenario, a forecast assumption or a
                // saved forecast run, and domain replay leaves them to service
                // replay.
                R::Commitment(_)
                | R::OccurrenceMatch(_)
                | R::Scenario(_)
                | R::ForecastAssumption(_)
                | R::ForecastRun(_) => {}
                // An earlier adoption's audit finds components only by its
                // legs' accounts, through `catalog::components`. Each of
                // those accounts had exactly one component, because that
                // audit passed, so a component that is the only one on its
                // account changes none of them.
                R::AccountComponent(c)
                    if crate::catalog::components(state, c.account_id).len() == 1 => {}
                // A second component on an account changes what
                // `catalog::components` gives an earlier adoption's audit.
                R::AccountComponent(_) => return false,
                // Only association revisions and the transfer joins of
                // segment backfills read relationship evidence, through
                // `IdentityEngine::captured_facet`,
                // `IdentityEngine::retained_facet` and
                // `relationship_parse::require_current`. A prefix with
                // neither has no such read to change.
                R::RelationshipCapture(_) | R::RelationshipParseRevision(_) if !self.associated => {
                }
                // After an association revision or a segment re-emission, new
                // relationship evidence can change those reads. #322 clears
                // it.
                R::RelationshipCapture(_) | R::RelationshipParseRevision(_) => return false,
                // An earlier quantity opening's audit reads the one position
                // on its account and the one snapshot that lists its
                // evidence. Replay refuses a second position on a quantity
                // account, and a snapshot lists only observations new in its
                // commit.
                R::Position(_) | R::HoldingsSnapshot(_) => {}
                // Replay admits a unit catalog only when the native index
                // holds each of its units as the catalog defines it, so every
                // catalog defines a unit as an earlier adoption's audit reads it.
                R::UnitCatalog(_) => {}
                R::Recognition(r) => recognitions.push(r),
                R::ActivityAdoption(a) => adoptions.push(a),
                R::PendingExpiry(e) => expiries.push(e),
                // An earlier opening's audit reads its component's segments,
                // and a new opening's audit reads the same chain.
                R::AccountingSegment(s) if s.prior_segment.is_none() => segments.push(s.id),
                // A segment that follows another changes the chain an earlier
                // opening's audit reads.
                R::AccountingSegment(_) => return false,
                // A correction can retire, split or replace an earlier
                // adoption, and an association revision or a segment
                // re-emission can supersede adoptions and re-emit their
                // segments. #322 clears these kinds.
                R::RecognitionCorrectionRevision(_)
                | R::AssociationRevision(_)
                | R::SegmentReemission(_) => return false,
                // A split correction reverses the retired action's
                // recognitions and the disposal bases and lot transfers after
                // it, which the trail does not record.
                R::SplitCorrection(_) => return false,
                // Only the first commit declares the dataset, its policy and
                // its date conversion policies, and the audits read them. No
                // adoption precedes the first commit.
                R::Dataset(_) | R::DatasetPolicy(_) | R::DateConversionPolicy(_) if prior == 0 => {}
                R::Dataset(_) | R::DatasetPolicy(_) | R::DateConversionPolicy(_) => return false,
                // The domain planner writes no alias record, so the trail
                // does not decide whether one can change an earlier
                // adoption's audit.
                R::AccountAlias(_) => return false,
                // A commit carries its decisions beside its records, and the
                // service refuses a plan whose records hold one.
                R::Decision(_) => return false,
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
            if audit_adoption(state, a, false, sole).is_err() {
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
            self.consumed_at.insert(*id, commit.seq);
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

/// The version of a trail's snapshot-only encoding.
const SNAPSHOT_VERSION: u32 = 1;

/// A trail's fields, as its snapshot-only encoding holds them.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TrailV1<'a> {
    at: Option<(CommitSeq, Digest)>,
    fresh: Option<CommitSeq>,
    corrected: bool,
    earlier: bool,
    associated: bool,
    owned: Cow<'a, Ownership>,
    consumed_at: Cow<'a, BTreeMap<AdoptionId, CommitSeq>>,
    adopted_lineages: Cow<'a, BTreeSet<LineageId>>,
    recognitions: Cow<'a, BTreeSet<RecognitionId>>,
    legs: Cow<'a, BTreeSet<LegId>>,
    lineages: Cow<'a, BTreeSet<LineageId>>,
    postings: Cow<'a, BTreeSet<PostingId>>,
    allocations: Cow<'a, BTreeSet<Fact>>,
    allocation_failed: bool,
}

impl AuditTrail {
    /// This trail's snapshot-only encoding, which no wire schema or history
    /// record holds. One trail always gives the same bytes. Only the
    /// service's replay snapshots call it.
    #[doc(hidden)]
    pub fn encode_snapshot(&self) -> Result<Vec<u8>, EngineError> {
        snapshot::encode(
            SNAPSHOT_VERSION,
            &TrailV1 {
                at: self.at,
                fresh: self.fresh,
                corrected: self.corrected,
                earlier: self.earlier,
                associated: self.associated,
                owned: Cow::Borrowed(&self.owned),
                consumed_at: Cow::Borrowed(&self.consumed_at),
                adopted_lineages: Cow::Borrowed(&self.adopted_lineages),
                recognitions: Cow::Borrowed(&self.recognitions),
                legs: Cow::Borrowed(&self.legs),
                lineages: Cow::Borrowed(&self.lineages),
                postings: Cow::Borrowed(&self.postings),
                allocations: Cow::Borrowed(&self.allocations),
                allocation_failed: self.allocation_failed,
            },
        )
    }

    /// The trail `encode_snapshot` encoded.
    #[doc(hidden)]
    pub fn decode_snapshot(bytes: &[u8]) -> Result<Self, EngineError> {
        let trail: TrailV1<'static> = snapshot::decode(SNAPSHOT_VERSION, bytes)?;
        Ok(Self {
            at: trail.at,
            fresh: trail.fresh,
            corrected: trail.corrected,
            earlier: trail.earlier,
            associated: trail.associated,
            owned: trail.owned.into_owned(),
            consumed_at: trail.consumed_at.into_owned(),
            adopted_lineages: trail.adopted_lineages.into_owned(),
            recognitions: trail.recognitions.into_owned(),
            legs: trail.legs.into_owned(),
            lineages: trail.lineages.into_owned(),
            postings: trail.postings.into_owned(),
            allocations: trail.allocations.into_owned(),
            allocation_failed: trail.allocation_failed,
        })
    }
}
