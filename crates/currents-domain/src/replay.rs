//! Deterministic typed domain projection. No clocks, entropy, network or storage.
use currents_types::*;
use std::collections::BTreeMap;
pub struct ReplayEngine;
impl ReplayEngine {
    /// Applies an already authenticated commit without reinterpreting its decisions.
    /// Anonymous rows remain in ordered authority; this is only the latest-ID index.
    pub fn apply(state: &mut DomainState, commit: &DomainCommitV1) -> Result<(), EngineError> {
        apply_with(state, commit, None).map(|_| ())
    }
    /// `apply`, with a `trail` of the audits that passed for `state`. An
    /// adoption's plan then skips the audit of every earlier adoption, and
    /// the trail learns whether the commit wrote only new IDs. Follow it
    /// with the accounting index and `AuditTrail::audit`.
    pub fn apply_traced(
        state: &mut DomainState,
        commit: &DomainCommitV1,
        trail: &mut crate::audit_trail::AuditTrail,
    ) -> Result<(), EngineError> {
        let fresh = apply_with(state, commit, Some(trail))?;
        trail.applied(commit, fresh);
        Ok(())
    }
}

/// Apply `commit` to `state`, and say whether it wrote only new IDs. On error
/// `state` is unchanged.
fn apply_with(
    state: &mut DomainState,
    commit: &DomainCommitV1,
    trail: Option<&crate::audit_trail::AuditTrail>,
) -> Result<bool, EngineError> {
    if commit.native_head_after.semantics_version != 1 {
        return Err(EngineError::version());
    }
    if commit.seq.0
        != state
            .through
            .0
            .checked_add(1)
            .ok_or_else(|| EngineError::refused("seq"))?
    {
        return Err(EngineError::refused("seq"));
    }
    if commit.previous_digest != state.domain_digest {
        return Err(EngineError::refused("previous_digest"));
    }
    if commit.command_result.commit != Some(commit.seq)
        || commit.command_result.state != CommandState::Committed
    {
        return Err(EngineError::refused("command_result"));
    }
    let mut written = Vec::new();
    for record in commit.records.iter().cloned().chain(
        commit
            .decisions
            .iter()
            .cloned()
            .map(AuthoritativeRecordV1::Decision),
    ) {
        let version_one = |version: u32| {
            if version == 1 {
                Ok(())
            } else {
                Err(EngineError::version())
            }
        };
        match &record {
            AuthoritativeRecordV1::Dataset(v) => {
                if v.format_versions.records != 1
                    || v.format_versions.canonical != 1
                    || v.format_versions.protocol != 1
                {
                    return Err(EngineError::version());
                }
            }
            AuthoritativeRecordV1::FrozenAccountingManifest(v) => {
                if v.schema_version != 1 || v.native_semantics != 1 {
                    return Err(EngineError::version());
                }
            }
            AuthoritativeRecordV1::Decision(v) => {
                version_one(v.schema_version)?;
                if v.commit != commit.seq {
                    return Err(EngineError::refused("decisions").naming(v.id));
                }
                if v.command_id != commit.command_result.command_id
                    || v.command_digest != commit.command_result.digest
                {
                    return Err(EngineError::refused("decisions").naming(v.id));
                }
            }
            AuthoritativeRecordV1::RecognitionCorrectionRevision(v) => {
                if v.schema_version != v.remap_disposition.schema_version() {
                    return Err(EngineError::version());
                }
            }
            AuthoritativeRecordV1::Security(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::Position(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::Trade(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::HoldingsSnapshot(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::Reinvestment(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::CorporateAction(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::FxExchange(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::DisposalBasis(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::LotTransfer(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::FxRates(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::ManualObservation(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::LoanPayment(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::SplitCorrection(v) => version_one(v.schema_version)?,
            AuthoritativeRecordV1::SegmentReemission(v) => version_one(v.schema_version)?,
            // This owner has not delivered semantic validation yet. Full
            // structural closure alone must never certify financial trust.
            AuthoritativeRecordV1::OccurrenceMatch(_) => return Err(EngineError::version()),
            AuthoritativeRecordV1::AddressedParseProduct(v) => v.validate()?,
            // `organization::validate`, `proposals::validate` and
            // `rules::validate` check organization records, assignments,
            // proposals, rules and grants below.
            AuthoritativeRecordV1::Organization(_)
            | AuthoritativeRecordV1::OrganizationAssignment(_)
            | AuthoritativeRecordV1::OrganizationProposal(_)
            | AuthoritativeRecordV1::RuleDefinition(_)
            | AuthoritativeRecordV1::RuleGrant(_) => {}
            // These kinds carry no version beyond the record format.
            AuthoritativeRecordV1::DateConversionPolicy(_)
            | AuthoritativeRecordV1::DatasetPolicy(_)
            | AuthoritativeRecordV1::DatasetPolicyRevision(_)
            | AuthoritativeRecordV1::UnitCatalog(_)
            | AuthoritativeRecordV1::AccountComponent(_)
            | AuthoritativeRecordV1::AccountAlias(_)
            | AuthoritativeRecordV1::OwnershipPerimeter(_)
            | AuthoritativeRecordV1::ImportReceipt(_)
            | AuthoritativeRecordV1::ObservationVersion(_)
            | AuthoritativeRecordV1::FinancialEvent(_)
            | AuthoritativeRecordV1::FinancialLeg(_)
            | AuthoritativeRecordV1::Recognition(_)
            | AuthoritativeRecordV1::AccountCatalogRevision(_)
            | AuthoritativeRecordV1::ActivityAdoption(_)
            | AuthoritativeRecordV1::PendingExpiry(_)
            | AuthoritativeRecordV1::AssociationRevision(_)
            | AuthoritativeRecordV1::RelationshipCapture(_)
            | AuthoritativeRecordV1::RelationshipParseRevision(_)
            | AuthoritativeRecordV1::AccountingSegment(_)
            | AuthoritativeRecordV1::ReconciliationClaim(_)
            | AuthoritativeRecordV1::ReconciliationDisposition(_)
            | AuthoritativeRecordV1::Review(_)
            | AuthoritativeRecordV1::Commitment(_)
            | AuthoritativeRecordV1::Scenario(_)
            | AuthoritativeRecordV1::ForecastRun(_) => {}
        }
        if let Some(id) = record.id() {
            written.push((id, record));
        }
    }
    if commit
        .records
        .iter()
        .any(crate::recognition_replay::needs_both)
    {
        return apply_copied(state, commit, written, trail).map(|()| false);
    }
    // Organization, proposal and rule records need both projections, so
    // their checks have nothing to do here. The commit's records go into
    // the one state, and `Delta` turns it back for each prior check.
    let policies = crate::policy_history::PolicyHistory::project(state, &commit.records)?;
    let mut delta = Delta::write(state, written, policies);
    let checked = crate::recognition_replay::validate_transition(
        &mut crate::recognition_replay::Transition::Turning {
            state,
            delta: &mut delta,
        },
        commit,
        trail,
    );
    if let Err(error) = checked {
        delta.turn_to_prior(state);
        return Err(error);
    }
    delta.turn_to_next(state);
    finish(state, commit);
    Ok(delta.fresh())
}

/// Apply a commit whose checks read both projections at once, on a copy.
fn apply_copied(
    state: &mut DomainState,
    commit: &DomainCommitV1,
    written: Vec<(RecordId, AuthoritativeRecordV1)>,
    trail: Option<&crate::audit_trail::AuditTrail>,
) -> Result<(), EngineError> {
    let mut records = state.records.clone();
    records.extend(written);
    crate::organization::validate(state, &records, &commit.records)?;
    crate::proposals::validate(&state.records, &records, &commit.records)?;
    crate::rules::validate(state, &records, &commit.records)?;
    let mut projection = state.clone();
    projection.records = records;
    projection.dataset_policies =
        crate::policy_history::PolicyHistory::project(state, &commit.records)?;
    crate::recognition_replay::validate_transition(
        &mut crate::recognition_replay::Transition::Separate {
            prior: state,
            next: &projection,
        },
        commit,
        trail,
    )?;
    state.records = projection.records;
    state.dataset_policies = projection.dataset_policies;
    finish(state, commit);
    Ok(())
}

/// Advance a state that holds the commit's records past the commit.
fn finish(state: &mut DomainState, commit: &DomainCommitV1) {
    state.through = commit.seq;
    state.domain_digest = commit.digest;
    state
        .invalidated
        .extend(commit.command_result.effects.invalidations.iter().copied());
    for record in &commit.records {
        if let AuthoritativeRecordV1::ImportReceipt(receipt) = record {
            state
                .receipt_commits
                .entry(receipt.id)
                .or_insert(commit.seq);
        }
    }
}

/// The records one commit wrote over the prior projection, so one state
/// can turn between the prior and next projections. Each entry holds the
/// value the other side has under that ID, or `None` when it has none.
pub(crate) struct Delta {
    other: Vec<(RecordId, Option<AuthoritativeRecordV1>)>,
    policies: BTreeMap<(DatasetPolicyId, u32), DatasetPolicyV1>,
    at_next: bool,
}
impl Delta {
    /// Write `records` in order and install the next policies.
    fn write(
        state: &mut DomainState,
        records: Vec<(RecordId, AuthoritativeRecordV1)>,
        mut policies: BTreeMap<(DatasetPolicyId, u32), DatasetPolicyV1>,
    ) -> Self {
        let other = records
            .into_iter()
            .map(|(id, record)| (id, state.records.insert(id, record)))
            .collect();
        std::mem::swap(&mut state.dataset_policies, &mut policies);
        Self {
            other,
            policies,
            at_next: true,
        }
    }
    /// The commit wrote only IDs the prior projection lacked, each once.
    fn fresh(&self) -> bool {
        self.other.iter().all(|(_, prior)| prior.is_none())
    }
    pub(crate) fn turn_to_next(&mut self, state: &mut DomainState) {
        if !self.at_next {
            for (id, slot) in &mut self.other {
                swap(&mut state.records, *id, slot);
            }
            std::mem::swap(&mut state.dataset_policies, &mut self.policies);
            self.at_next = true;
        }
    }
    /// Undo the writes in reverse order, so an ID the commit wrote twice
    /// gets back its prior value.
    pub(crate) fn turn_to_prior(&mut self, state: &mut DomainState) {
        if self.at_next {
            for (id, slot) in self.other.iter_mut().rev() {
                swap(&mut state.records, *id, slot);
            }
            std::mem::swap(&mut state.dataset_policies, &mut self.policies);
            self.at_next = false;
        }
    }
}
fn swap(
    records: &mut BTreeMap<RecordId, AuthoritativeRecordV1>,
    id: RecordId,
    slot: &mut Option<AuthoritativeRecordV1>,
) {
    *slot = match slot.take() {
        Some(record) => records.insert(id, record),
        None => records.remove(&id),
    };
}
