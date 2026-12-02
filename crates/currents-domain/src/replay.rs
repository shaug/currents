//! Deterministic typed domain projection. No clocks, entropy, network or storage.
use currents_types::{
    commands::{CommandState, DecisionPlan, DomainCommitV1},
    errors::EngineError,
    evidence::ObservationVersionV1,
    ids::{DatasetPolicyId, ObservationId, RecordId},
    policy::DatasetPolicyV1,
    records::AuthoritativeRecordV1,
    state::{DomainState, KindId, RecordKind, Records},
};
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
    /// Check a commit that one record owns whole against `plan`, the plan
    /// derived again from the prior prefix: the commit holds the plan's
    /// records and then the manifest, and records the plan's invalidations.
    pub fn check_plan(commit: &DomainCommitV1, plan: &DecisionPlan) -> Result<(), EngineError> {
        let [
            records @ ..,
            AuthoritativeRecordV1::FrozenAccountingManifest(_),
        ] = commit.records.as_slice()
        else {
            return Err(EngineError::refused("records"));
        };
        if records != plan.records.as_slice() {
            return Err(EngineError::refused("records"));
        }
        if commit.command_result.effects.invalidations != plan.invalidations {
            return Err(EngineError::refused("command_result.effects.invalidations"));
        }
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
            .through()
            .0
            .checked_add(1)
            .ok_or_else(|| EngineError::refused("seq"))?
    {
        return Err(EngineError::refused("seq"));
    }
    if commit.previous_digest != state.domain_digest() {
        return Err(EngineError::refused("previous_digest"));
    }
    if commit.command_result.commit != Some(commit.seq)
        || commit.command_result.state != CommandState::Committed
    {
        return Err(EngineError::refused("command_result"));
    }
    let mut written = Vec::new();
    let mut organized = false;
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
            // These owners have not delivered semantic validation yet. Full
            // structural closure alone must never certify financial trust.
            AuthoritativeRecordV1::OccurrenceMatch(_)
            | AuthoritativeRecordV1::Scenario(_)
            | AuthoritativeRecordV1::ForecastRun(_) => return Err(EngineError::version()),
            // Service replay derives a commitment again with
            // `CommitmentEngine` and the calendar bytes history retains,
            // which the domain cannot read.
            AuthoritativeRecordV1::Commitment(_) => {}
            AuthoritativeRecordV1::AddressedParseProduct(v) => v.validate()?,
            // `validate` checks organization records, assignments,
            // proposals, rules and grants below.
            AuthoritativeRecordV1::Organization(_)
            | AuthoritativeRecordV1::OrganizationAssignment(_)
            | AuthoritativeRecordV1::OrganizationProposal(_)
            | AuthoritativeRecordV1::RuleDefinition(_)
            | AuthoritativeRecordV1::RuleGrant(_) => organized = true,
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
            | AuthoritativeRecordV1::Review(_) => {}
        }
        written.push((record.id(), record));
    }
    // The organization, proposal and rule checks read no dataset policies
    // and refuse a commit before its policies do, so a commit whose policies
    // fail keeps the prior ones until those checks have run.
    let (policies, projected) =
        match crate::policy_history::PolicyHistory::project(state, &commit.records) {
            Ok(policies) => (policies, Ok(())),
            Err(error) => (state.dataset_policies().clone(), Err(error)),
        };
    let mut transition = Transition::write(state, written, policies);
    let checked = validate(&mut transition, commit, organized, projected, trail);
    let fresh = transition.fresh;
    transition.turn(checked.is_ok());
    checked?;
    // At the next projection, `other` holds the value each write replaced.
    let written = std::mem::take(&mut transition.other);
    state.advance(commit, written);
    Ok(fresh)
}

/// Check `commit` against the prior projection. Organization, proposal and
/// rule records, when it holds any, are checked against both projections
/// first, and then `projected`, the projection of its dataset policies.
fn validate(
    transition: &mut Transition,
    commit: &DomainCommitV1,
    organized: bool,
    projected: Result<(), EngineError>,
    trail: Option<&crate::audit_trail::AuditTrail>,
) -> Result<(), EngineError> {
    if organized {
        crate::organization::replayed(transition, &commit.records)?;
        let (prior, next) = transition.both();
        crate::proposals::validate(prior, next.records().into(), &commit.records)?;
        crate::rules::validate(transition, &commit.records)?;
    }
    projected?;
    crate::recognition_replay::validate_transition(transition, commit, trail)
}

/// One commit's prior and next projections in one state. The commit's
/// records are written into the state and the values they replace are kept,
/// so the state turns back to the prior projection and forward again
/// without a copy. While the state holds the next projection, those values
/// also read as the prior records: see `both`.
pub(crate) struct Transition<'a> {
    state: &'a mut DomainState,
    /// The value the other projection holds under each ID the commit wrote,
    /// or `None` when it holds none.
    other: BTreeMap<RecordId, Option<AuthoritativeRecordV1>>,
    policies: BTreeMap<(DatasetPolicyId, u32), DatasetPolicyV1>,
    at_next: bool,
    /// The commit wrote only IDs the prior projection lacked, each once.
    fresh: bool,
}
impl<'a> Transition<'a> {
    /// Write `records` in order and install the next policies.
    fn write(
        state: &'a mut DomainState,
        records: Vec<(RecordId, AuthoritativeRecordV1)>,
        policies: BTreeMap<(DatasetPolicyId, u32), DatasetPolicyV1>,
    ) -> Self {
        let mut other = BTreeMap::new();
        let mut fresh = true;
        for (id, record) in records {
            // A second write of one ID replaces the first write's value,
            // which neither projection holds, so the entry keeps the value
            // from before the first.
            let prior = state.records_mut().insert(id, record);
            fresh &= prior.is_none();
            other.entry(id).or_insert(prior);
        }
        let policies = state.replace_dataset_policies(policies);
        Self {
            state,
            other,
            policies,
            at_next: true,
            fresh,
        }
    }
    /// Hold the next projection when `next` is true, and the prior one
    /// otherwise.
    fn turn(&mut self, next: bool) {
        if self.at_next != next {
            for (id, slot) in &mut self.other {
                let records = self.state.records_mut();
                *slot = match slot.take() {
                    Some(record) => records.insert(*id, record),
                    None => records.remove(id),
                };
            }
            self.policies = self
                .state
                .replace_dataset_policies(std::mem::take(&mut self.policies));
            self.at_next = next;
        }
    }
    /// The next projection.
    pub(crate) fn next(&mut self) -> &DomainState {
        self.turn(true);
        &*self.state
    }
    /// The prior projection.
    pub(crate) fn prior(&mut self) -> &DomainState {
        self.turn(false);
        &*self.state
    }
    /// The prior records and the next projection, read together. Each
    /// record the commit wrote reads in the prior records as the value it
    /// replaced.
    pub(crate) fn both(&mut self) -> (Overlay<'_>, &DomainState) {
        self.turn(true);
        (
            Overlay::new(self.state.records(), &self.other),
            &*self.state,
        )
    }
    /// What `read` gives on the next projection without the records
    /// `hidden` names.
    pub(crate) fn without<T>(
        &mut self,
        hidden: &[RecordId],
        read: impl FnOnce(&DomainState) -> T,
    ) -> T {
        self.turn(true);
        let records = self.state.records_mut();
        let removed: Vec<_> = hidden
            .iter()
            .filter_map(|id| Some((*id, records.remove(id)?)))
            .collect();
        let read = read(&*self.state);
        self.state.records_mut().extend(removed);
        read
    }
}

/// One set of records read through another. An ID `over` holds reads as its
/// value there, which is absent when it is `None`, and every other ID as
/// `base` holds it. `Transition::both` reads the prior records this way: the
/// next records under the values the commit replaced. A planner reads the
/// records after its plan this way: the state's records under `written`.
#[derive(Clone, Copy)]
pub(crate) struct Overlay<'a> {
    base: &'a Records,
    over: &'a BTreeMap<RecordId, Option<AuthoritativeRecordV1>>,
}
static NOTHING: BTreeMap<RecordId, Option<AuthoritativeRecordV1>> = BTreeMap::new();
impl<'a> Overlay<'a> {
    pub(crate) fn new(
        base: &'a Records,
        over: &'a BTreeMap<RecordId, Option<AuthoritativeRecordV1>>,
    ) -> Self {
        Self { base, over }
    }
    pub(crate) fn get(&self, id: &RecordId) -> Option<&'a AuthoritativeRecordV1> {
        match self.over.get(id) {
            Some(record) => record.as_ref(),
            None => self.base.get(id),
        }
    }
    pub(crate) fn contains_key(&self, id: &RecordId) -> bool {
        self.get(id).is_some()
    }
    /// The record `id` names, when it is of the kind its identifier names.
    pub(crate) fn find<I: KindId>(&self, id: I) -> Option<&'a I::Record> {
        self.get(&id.into()).and_then(I::Record::of)
    }
    /// Every record of kind `K` with the ID it reads under, in ID order.
    pub(crate) fn entries<K: RecordKind>(self) -> impl Iterator<Item = (RecordId, &'a K)> + Clone {
        let over = self.over;
        let mut base = self
            .base
            .entries::<K>()
            .filter(move |(id, _)| !over.contains_key(id))
            .peekable();
        let mut written = over
            .iter()
            .filter_map(|(id, record)| Some((*id, K::of(record.as_ref()?)?)))
            .peekable();
        std::iter::from_fn(move || {
            let from_written = match (base.peek(), written.peek()) {
                (Some((b, _)), Some((w, _))) => w < b,
                (Some(_), None) => false,
                (None, _) => true,
            };
            if from_written {
                written.next()
            } else {
                base.next()
            }
        })
    }
    /// Every record of kind `K`, in ID order.
    pub(crate) fn of<K: RecordKind>(self) -> impl Iterator<Item = &'a K> + Clone {
        self.entries::<K>().map(|(_, record)| record)
    }
    /// The observation versions that name `version` as their prior: the
    /// base's that the written records leave in place, then the written ones.
    pub(crate) fn revisions(
        self,
        version: ObservationId,
    ) -> impl Iterator<Item = &'a ObservationVersionV1> {
        let over = self.over;
        let written = over.values().filter_map(move |record| match record {
            Some(AuthoritativeRecordV1::ObservationVersion(o))
                if o.prior_version == Some(version) =>
            {
                Some(o)
            }
            _ => None,
        });
        self.base
            .revisions(version)
            .filter(move |o| !over.contains_key(&o.id.into()))
            .chain(written)
    }
}
/// The records a plan writes, by ID, to read over the state's records with
/// an `Overlay`. A later record with an ID replaces an earlier one.
pub(crate) fn written(
    records: &[AuthoritativeRecordV1],
) -> BTreeMap<RecordId, Option<AuthoritativeRecordV1>> {
    records
        .iter()
        .map(|record| (record.id(), Some(record.clone())))
        .collect()
}
/// `records` with nothing over them.
impl<'a> From<&'a Records> for Overlay<'a> {
    fn from(records: &'a Records) -> Self {
        Self::new(records, &NOTHING)
    }
}
