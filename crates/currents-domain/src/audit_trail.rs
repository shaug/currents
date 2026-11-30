//! Incremental replay audits. A full recognition and identity audit of a
//! verified projection records what it established. After a commit that only
//! adds evidence, posted adoptions, trades, exchanges and their recognitions,
//! the next audit checks the new records against that record instead of
//! revalidating every earlier adoption. Any other commit, and any new record
//! the record cannot clear, gets the full audit, so every result, error
//! included, is the one the full audit gives.
use crate::lookup::{Lookup, LookupSeed};
use crate::recognition::{Fact, RecognitionEngine, audit_adoption, facet_of};
use currents_types::*;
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
    /// What the adoptions own.
    owned: crate::recognition::Ownership,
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
    /// The lookup tables of the prefix.
    seed: LookupSeed,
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
        let lookup = Lookup::new(state);
        let (adoptions, owned) = RecognitionEngine::audit_detail(&lookup)?;
        crate::associations::IdentityEngine::audit(state)?;
        let mut trail = Self {
            at: Some((state.through, state.domain_digest)),
            owned,
            seed: LookupSeed::of(state),
            ..Self::default()
        };
        for record in state.records.values() {
            match record {
                AuthoritativeRecordV1::RecognitionCorrectionRevision(_) => trail.corrected = true,
                AuthoritativeRecordV1::AssociationRevision(_)
                | AuthoritativeRecordV1::SegmentReemission(_) => trail.associated = true,
                AuthoritativeRecordV1::Recognition(r) => trail.add_recognition(&lookup, r),
                _ => {}
            }
        }
        for adoption in &adoptions {
            if let Some(id) = adoption.recognition()
                && let Some(AuthoritativeRecordV1::Recognition(r)) =
                    state.records.get(&RecordId::from(id))
            {
                trail.adopted_lineages.insert(r.lineage);
            }
        }
        trail.declarations = state
            .accounting
            .as_ref()
            .map(declarations)
            .unwrap_or_default();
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
        !self.corrected && self.at == Some((state.through, state.domain_digest))
    }

    /// A lookup of `state`, the prefix the trail describes.
    pub(crate) fn lookup<'a>(&'a self, state: &'a DomainState) -> Lookup<'a> {
        Lookup::seeded(state, &self.seed)
    }

    pub(crate) fn applied(&mut self, commit: &DomainCommitV1, fresh: bool) {
        self.fresh = fresh.then_some(commit.seq);
    }

    /// No recognition of the prefix shares a leg, ID, lineage, posting or
    /// allocated fact with the draft, so the draft's scan of every earlier
    /// recognition would find nothing. `roots` are the facets' fact roots.
    pub(crate) fn clear_of(
        &self,
        lookup: &Lookup,
        request: &ActivityRequestV1,
        recognition: Option<&RecognitionV1>,
        facets: &[AdoptedFacetV1],
        roots: &[Result<ObservationId, EngineError>],
    ) -> bool {
        self.simple_at(lookup.state)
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

    /// The prefix's adoptions own none of the adoption's legs, recognition
    /// or facts, and it repeats no leg, so it adds only new owners.
    pub(crate) fn owns_none_of(&self, lookup: &Lookup, adoption: &ActivityAdoptionV1) -> bool {
        let mut legs = BTreeSet::new();
        adoption
            .legs
            .iter()
            .all(|leg| !self.owned.legs.contains(leg) && legs.insert(*leg))
            && adoption
                .recognition()
                .is_none_or(|r| !self.owned.recognitions.contains(&r))
            && adoption.facets.iter().all(|facet| {
                facet_of(lookup, &facet.source, false)
                    .is_ok_and(|(fact, _)| !self.owned.facts.contains(&fact))
            })
    }

    fn add_recognition(&mut self, lookup: &Lookup, r: &RecognitionV1) {
        self.recognitions.insert(r.id);
        self.legs.extend(r.leg_ids.iter().copied());
        self.lineages.insert(r.lineage);
        self.postings.extend(r.postings.iter().map(|p| p.id));
        for allocation in &r.evidence_allocations {
            match lookup.root(allocation.observation) {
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
        let Some(index) = &state.accounting else {
            return false;
        };
        // The commit wrote only new IDs over a prefix the trail describes,
        // and changed no correction or index declaration that an earlier
        // adoption's audit reads.
        if self.at != Some((CommitSeq(prior), commit.previous_digest))
            || self.fresh != Some(commit.seq)
            || self.corrected
            || declarations(index) != self.declarations
            || index.prefix.through != state.through
            || index.prefix.domain_digest != state.domain_digest
        {
            return false;
        }
        // Each kind below is read by an earlier adoption's audit only through
        // its own ID, which is new here. A parse product of a new observation
        // version joins no earlier version's products.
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
        let mut products = Vec::new();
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
                    if versions.contains(&p.product.source_version_id) =>
                {
                    products.push(p);
                }
                AuthoritativeRecordV1::Recognition(r) => recognitions.push(r),
                AuthoritativeRecordV1::ActivityAdoption(a) => adoptions.push(a),
                _ => return false,
            }
        }
        // A new recognition of an adopted lineage would fail that adoption's
        // audit.
        if recognitions
            .iter()
            .any(|r| self.adopted_lineages.contains(&r.lineage))
        {
            return false;
        }
        // The new products join the tables, which then describe `state`.
        for product in products {
            self.seed.add_product(product);
        }
        let lookup = Lookup::seeded(state, &self.seed);
        let mut owned = crate::recognition::Ownership::default();
        let mut lineages = Vec::new();
        for a in adoptions {
            // Only a posted adoption without a pending link or an opening
            // adds owners and nothing else to the ownership check.
            if a.posted().is_none() || a.prior_pending().is_some() || a.opening().is_some() {
                return false;
            }
            let Some(own) = a
                .recognition()
                .and_then(|id| recognitions.iter().find(|r| r.id == id))
            else {
                return false;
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
            if audit_adoption(&lookup, RecordId::from(a.id), a, false, sole).is_err() {
                return false;
            }
            for leg in &a.legs {
                if self.owned.legs.contains(leg) || !owned.legs.insert(*leg) {
                    return false;
                }
            }
            if self.owned.recognitions.contains(&own.id) || !owned.recognitions.insert(own.id) {
                return false;
            }
            let mut facts = BTreeSet::new();
            for facet in &a.facets {
                match facet_of(&lookup, &facet.source, false) {
                    Ok((fact, _)) if !self.owned.facts.contains(&fact) => {
                        facts.insert(fact);
                    }
                    _ => return false,
                }
            }
            // Facts are owned once per adoption; two new adoptions may not
            // share one.
            for fact in facts {
                if !owned.facts.insert(fact) {
                    return false;
                }
            }
            lineages.push(own.lineage);
        }
        self.owned.legs.append(&mut owned.legs);
        self.owned.recognitions.append(&mut owned.recognitions);
        self.owned.facts.append(&mut owned.facts);
        self.adopted_lineages.extend(lineages);
        drop(lookup);
        // Roots follow observation records only, so this lookup scans nothing.
        let roots = Lookup::new(state);
        for r in recognitions {
            self.add_recognition(&roots, r);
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
