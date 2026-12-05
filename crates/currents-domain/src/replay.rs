//! Deterministic typed domain projection. No clocks, entropy, network or storage.
use currents_types::{
    errors::EngineError,
    ids::{LegId, RecordId},
    organization::OrganizationAssignmentV1,
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1},
    results::{CommandState, DecisionPlan, DomainCommitV1},
    state::{DomainState, KindId, RecordKind, Records, Revised, Transition},
};
use std::collections::{BTreeMap, BTreeSet};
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
    let mut organized = false;
    // The targets the commit's review records name. Each governs its
    // targets from this commit, so it names each at most once.
    let mut reviewed = BTreeSet::new();
    for record in &commit.records {
        match record {
            AuthoritativeRecordV1::Decision(v) => decision(commit, v)?,
            AuthoritativeRecordV1::Review(review) => {
                for target in &review.targets {
                    if !reviewed.insert(target) {
                        return Err(EngineError::refused("targets").naming(*target));
                    }
                }
            }
            // These owners have not delivered semantic validation yet. Full
            // structural closure alone must never certify financial trust.
            AuthoritativeRecordV1::ForecastRun(_) => {
                return Err(EngineError::version());
            }
            // Service replay derives a commitment again with
            // `CommitmentEngine` and the calendar bytes history retains,
            // which the domain cannot read, and checks each occurrence match,
            // scenario and forecast assumption again with its engine.
            AuthoritativeRecordV1::Commitment(_)
            | AuthoritativeRecordV1::OccurrenceMatch(_)
            | AuthoritativeRecordV1::Scenario(_)
            | AuthoritativeRecordV1::ForecastAssumption(_) => {}
            AuthoritativeRecordV1::AddressedParseProduct(v) => v.validate()?,
            // `validate` checks organization records, assignments,
            // proposals, rules and grants below.
            AuthoritativeRecordV1::Organization(_)
            | AuthoritativeRecordV1::OrganizationAssignment(_)
            | AuthoritativeRecordV1::OrganizationProposal(_)
            | AuthoritativeRecordV1::RuleDefinition(_)
            | AuthoritativeRecordV1::RuleGrant(_) => organized = true,
            // These kinds carry no version beyond the record format.
            AuthoritativeRecordV1::Dataset(_)
            | AuthoritativeRecordV1::FrozenAccountingManifest(_)
            | AuthoritativeRecordV1::DateConversionPolicy(_)
            | AuthoritativeRecordV1::DatasetPolicy(_)
            | AuthoritativeRecordV1::DatasetPolicyRevision(_)
            | AuthoritativeRecordV1::UnitCatalog(_)
            | AuthoritativeRecordV1::AccountComponent(_)
            | AuthoritativeRecordV1::AccountAlias(_)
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
            | AuthoritativeRecordV1::RecognitionCorrectionRevision(_)
            | AuthoritativeRecordV1::SegmentReemission(_)
            | AuthoritativeRecordV1::Security(_)
            | AuthoritativeRecordV1::Position(_)
            | AuthoritativeRecordV1::Trade(_)
            | AuthoritativeRecordV1::HoldingsSnapshot(_)
            | AuthoritativeRecordV1::Reinvestment(_)
            | AuthoritativeRecordV1::CorporateAction(_)
            | AuthoritativeRecordV1::FxExchange(_)
            | AuthoritativeRecordV1::FxRates(_)
            | AuthoritativeRecordV1::DisposalBasis(_)
            | AuthoritativeRecordV1::LotTransfer(_)
            | AuthoritativeRecordV1::SplitCorrection(_)
            | AuthoritativeRecordV1::ManualObservation(_)
            | AuthoritativeRecordV1::LoanPayment(_) => {}
        }
    }
    for v in &commit.decisions {
        decision(commit, v)?;
    }
    state.apply(commit, |transition| {
        validate(transition, commit, organized, trail)?;
        Ok(transition.fresh())
    })
}

/// Check that decision `v` belongs to `commit`.
fn decision(commit: &DomainCommitV1, v: &DecisionEnvelopeV1) -> Result<(), EngineError> {
    if v.schema_version != 1 {
        return Err(EngineError::version());
    }
    if v.commit != commit.seq
        || v.command_id != commit.command_result.command_id
        || v.command_digest != commit.command_result.digest
    {
        return Err(EngineError::refused("decisions").naming(v.id));
    }
    Ok(())
}

/// Check `commit` against the prior projection. Organization, proposal and
/// rule records, when it holds any, are checked against both projections
/// first.
fn validate(
    transition: &mut Transition,
    commit: &DomainCommitV1,
    organized: bool,
    trail: Option<&crate::audit_trail::AuditTrail>,
) -> Result<(), EngineError> {
    if organized {
        crate::organization::replayed(transition, &commit.records)?;
        let (prior, next) = both(transition);
        crate::proposals::validate(prior, next.records().into(), &commit.records)?;
        crate::rules::validate(transition, &commit.records)?;
    }
    crate::recognition_replay::validate_transition(transition, commit, trail)
}

/// The prior records and the next projection of `transition`, read
/// together. Each record the commit wrote reads in the prior records as the
/// value it replaced.
pub(crate) fn both<'t>(transition: &'t mut Transition<'_>) -> (Overlay<'t>, &'t DomainState) {
    let (replaced, next) = transition.replaced();
    (Overlay::new(next.records(), replaced), next)
}

/// One set of records read through another. An ID `over` holds reads as its
/// value there, which is absent when it is `None`, and every other ID as
/// `base` holds it. `both` reads a transition's prior records this way: the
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
    /// The latest revision of the record `identity` names: the latest of
    /// the base's revisions that the written records leave in place and the
    /// written ones.
    pub(crate) fn current<I: KindId>(self, identity: I) -> Option<&'a I::Record>
    where
        I::Record: Revised,
    {
        let written = self
            .written::<I::Record>()
            .filter(|record| record.revision().identity == identity);
        self.kept_revisions(identity)
            .chain(written)
            .max_by_key(|record| record.revision().version)
    }
    /// Every written record of kind `K`. With `kept_revisions` and
    /// `kept_assignments_on`, a caller that reads many identities or legs
    /// groups these once instead of scanning them on each read.
    pub(crate) fn written<K: RecordKind>(self) -> impl Iterator<Item = &'a K> + Clone {
        self.over
            .values()
            .filter_map(|record| K::of(record.as_ref()?))
    }
    /// The base's revisions of the record `identity` names that the written
    /// records leave in place, oldest version first.
    pub(crate) fn kept_revisions<I: KindId>(
        self,
        identity: I,
    ) -> impl Iterator<Item = &'a I::Record> + Clone
    where
        I::Record: Revised,
    {
        let over = self.over;
        self.base
            .revision_entries(identity)
            .filter(move |(id, _)| !over.contains_key(id))
            .map(|(_, record)| record)
    }
    /// The base's organization assignments that hold `leg` and that the
    /// written records leave in place, in ID order.
    pub(crate) fn kept_assignments_on(
        self,
        leg: LegId,
    ) -> impl Iterator<Item = &'a OrganizationAssignmentV1> + Clone {
        let over = self.over;
        self.base
            .assignments_on(leg)
            .filter(move |(id, _)| !over.contains_key(id))
            .map(|(_, record)| record)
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
