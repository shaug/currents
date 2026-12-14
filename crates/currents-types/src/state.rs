//! The in-memory projection of an accepted prefix. It deliberately has no
//! wire or history serialization. Its only encoding is the snapshot-only one
//! in `snapshot`, which the service's replay snapshots use.
use crate::{
    accounting::{AccountingIndex, DateConversionPolicyV1, FrozenAccountingManifestV1},
    associations::{AssociationRevisionV1, RelationshipCaptureV1, RelationshipParseRevisionV1},
    errors::EngineError,
    evidence::{
        AddressedParseProductV1, ImportReceiptV1, ObservationVersionV1, ReportedFieldV1,
        SourceIdentityV1,
    },
    fx::{FxExchangeV1, FxRatesV1},
    ids::{
        AccountAliasId, AccountId, AdoptionId, AgentAccessId, AssignmentId, AssociationId,
        AssumptionId, CaptureId, CatalogRevisionId, ClaimDispositionId, ClaimId, CommitSeq,
        CommitmentId, ComponentId, CorporateActionId, CorrectionRevisionId, DatasetId,
        DatasetPolicyId, DatePolicyId, DecisionId, Digest, DisposalBasisId, EventId, ExpiryId,
        FacetId, ForecastRunId, FxExchangeId, FxRatesId, Id, LegId, LoanPaymentId, LotTransferId,
        ManifestId, ManualObservationId, ObservationId, OccurrenceMatchId, OrganizationId,
        ParseProductId, PolicyRevisionId, PositionId, ProposalId, ReceiptId, RecognitionId,
        RecordId, ReemissionId, ReinvestmentId, RelationshipParseId, ReviewId, RuleGrantId, RuleId,
        ScenarioId, SecurityId, SegmentId, SnapshotId, SplitCorrectionId, TradeId, UnitCatalogId,
    },
    investments::{
        CorporateActionV1, DisposalBasisV1, HoldingsSnapshotV1, LotTransferV1, PositionV1,
        ReinvestmentV1, SecurityV1, SplitCorrectionV1, TradeV1,
    },
    ledger::{
        AccountAliasV1, AccountComponentV1, AccountingSegmentV1, FinancialEventV1, FinancialLegV1,
        RecognitionCorrectionRevisionV1, RecognitionV1, SegmentReemissionV1, UnitCatalogV1,
    },
    loans::LoanPaymentRecordV1,
    manual::ManualObservationV1,
    organization::{
        OrganizationAssignmentV1, OrganizationProposalV1, OrganizationRecordV1, RuleDefinitionV1,
        RuleGrantV1,
    },
    planning::{CommitmentV1, ForecastAssumptionV1, ForecastRunV1, OccurrenceMatchV1, ScenarioV1},
    policy::{AgentAccessV1, DatasetDefinitionV1, DatasetPolicyRevisionV1, DatasetPolicyV1},
    recognition::{AccountCatalogRevisionV1, ActivityAdoptionV1, PendingExpiryV1},
    reconciliation::{ReconciliationClaimV1, ReconciliationDispositionV1, ReconciliationStatus},
    records::{AuthoritativeRecordV1, DecisionEnvelopeV1, ReviewRecordV1, RevisionV1},
    results::DomainCommitV1,
    time::SourceValue,
};
use std::collections::{BTreeMap, BTreeSet, btree_map};
use std::sync::OnceLock;
#[doc(hidden)]
pub mod snapshot;

/// One kind of [`AuthoritativeRecordV1`] and the identifier that names its
/// records.
pub trait RecordKind: 'static {
    /// The identifier that names a record of this kind.
    type Id: KindId<Record = Self>;
    /// The variant's name, as [`AuthoritativeRecordV1::kind`] gives it.
    const KIND: &'static str;
    /// The record as this kind, or `None` when it is another kind.
    fn of(record: &AuthoritativeRecordV1) -> Option<&Self>;
}
/// A record kind, named by its type: `Kind::of::<RecognitionV1>()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind(&'static str);
impl Kind {
    pub const fn of<K: RecordKind>() -> Self {
        Self(K::KIND)
    }
}
/// An identifier that names records of exactly one kind.
pub trait KindId: Id + Into<RecordId> {
    type Record: RecordKind<Id = Self>;
}
/// A kind that keeps every revision of a record, each under its own ID, on
/// the shared [`RevisionV1`] shape.
pub trait Revised: RecordKind {
    fn revision(&self) -> &RevisionV1<Self::Id>;
}
impl Revised for CommitmentV1 {
    fn revision(&self) -> &RevisionV1<CommitmentId> {
        &self.revision
    }
}
impl Revised for DateConversionPolicyV1 {
    fn revision(&self) -> &RevisionV1<DatePolicyId> {
        &self.revision
    }
}
impl Revised for DatasetPolicyV1 {
    fn revision(&self) -> &RevisionV1<DatasetPolicyId> {
        &self.revision
    }
}
impl Revised for UnitCatalogV1 {
    fn revision(&self) -> &RevisionV1<UnitCatalogId> {
        &self.revision
    }
}
impl Revised for ScenarioV1 {
    fn revision(&self) -> &RevisionV1<ScenarioId> {
        &self.revision
    }
}
impl Revised for ForecastAssumptionV1 {
    fn revision(&self) -> &RevisionV1<AssumptionId> {
        &self.revision
    }
}
impl Revised for OrganizationRecordV1 {
    fn revision(&self) -> &RevisionV1<OrganizationId> {
        &self.revision
    }
}
impl Revised for OrganizationAssignmentV1 {
    fn revision(&self) -> &RevisionV1<AssignmentId> {
        &self.revision
    }
}
impl Revised for RuleDefinitionV1 {
    fn revision(&self) -> &RevisionV1<RuleId> {
        &self.revision
    }
}
impl Revised for RuleGrantV1 {
    fn revision(&self) -> &RevisionV1<RuleGrantId> {
        &self.revision
    }
}
impl Revised for SecurityV1 {
    fn revision(&self) -> &RevisionV1<SecurityId> {
        &self.revision
    }
}
impl Revised for AssociationRevisionV1 {
    fn revision(&self) -> &RevisionV1<AssociationId> {
        &self.revision
    }
}
impl Revised for ObservationVersionV1 {
    fn revision(&self) -> &RevisionV1<ObservationId> {
        &self.revision
    }
}
impl Revised for ManualObservationV1 {
    fn revision(&self) -> &RevisionV1<ManualObservationId> {
        &self.revision
    }
}
impl Revised for AccountCatalogRevisionV1 {
    fn revision(&self) -> &RevisionV1<CatalogRevisionId> {
        &self.revision
    }
}
macro_rules! kinds { ($($variant:ident($ty:ty, $id:ty)),+ $(,)?) => {
/// Each kind's [`RecordKind::KIND`].
pub const KINDS: &[&str] = &[$(stringify!($variant)),+];
$(
    impl RecordKind for $ty {
        type Id = $id;
        const KIND: &'static str = stringify!($variant);
        fn of(record: &AuthoritativeRecordV1) -> Option<&Self> {
            match record {
                AuthoritativeRecordV1::$variant(value) => Some(value),
                _ => None,
            }
        }
    }
    impl KindId for $id {
        type Record = $ty;
    }
    impl crate::walk::Walk for $id {
        fn walk(&self, walker: &mut dyn crate::walk::Walker) {
            walker.record((*self).into(), Some(<$ty as RecordKind>::KIND));
        }
    }
)+
}; }
kinds!(
    DateConversionPolicy(DateConversionPolicyV1, DatePolicyId),
    FrozenAccountingManifest(FrozenAccountingManifestV1, ManifestId),
    Dataset(DatasetDefinitionV1, DatasetId),
    DatasetPolicy(DatasetPolicyV1, DatasetPolicyId),
    UnitCatalog(UnitCatalogV1, UnitCatalogId),
    AccountComponent(AccountComponentV1, ComponentId),
    AccountAlias(AccountAliasV1, AccountAliasId),
    ImportReceipt(ImportReceiptV1, ReceiptId),
    ObservationVersion(ObservationVersionV1, ObservationId),
    AddressedParseProduct(AddressedParseProductV1, ParseProductId),
    FinancialEvent(FinancialEventV1, EventId),
    FinancialLeg(FinancialLegV1, LegId),
    Decision(DecisionEnvelopeV1, DecisionId),
    Recognition(RecognitionV1, RecognitionId),
    RecognitionCorrectionRevision(RecognitionCorrectionRevisionV1, CorrectionRevisionId),
    AccountingSegment(AccountingSegmentV1, SegmentId),
    SegmentReemission(SegmentReemissionV1, ReemissionId),
    ReconciliationClaim(ReconciliationClaimV1, ClaimId),
    ReconciliationDisposition(ReconciliationDispositionV1, ClaimDispositionId),
    Organization(OrganizationRecordV1, OrganizationId),
    Review(ReviewRecordV1, ReviewId),
    Commitment(CommitmentV1, CommitmentId),
    OccurrenceMatch(OccurrenceMatchV1, OccurrenceMatchId),
    Scenario(ScenarioV1, ScenarioId),
    ForecastAssumption(ForecastAssumptionV1, AssumptionId),
    ForecastRun(ForecastRunV1, ForecastRunId),
    AccountCatalogRevision(AccountCatalogRevisionV1, CatalogRevisionId),
    ActivityAdoption(ActivityAdoptionV1, AdoptionId),
    PendingExpiry(PendingExpiryV1, ExpiryId),
    AssociationRevision(AssociationRevisionV1, AssociationId),
    RelationshipCapture(RelationshipCaptureV1, CaptureId),
    RelationshipParseRevision(RelationshipParseRevisionV1, RelationshipParseId),
    Security(SecurityV1, SecurityId),
    Position(PositionV1, PositionId),
    Trade(TradeV1, TradeId),
    DatasetPolicyRevision(DatasetPolicyRevisionV1, PolicyRevisionId),
    HoldingsSnapshot(HoldingsSnapshotV1, SnapshotId),
    OrganizationAssignment(OrganizationAssignmentV1, AssignmentId),
    Reinvestment(ReinvestmentV1, ReinvestmentId),
    CorporateAction(CorporateActionV1, CorporateActionId),
    OrganizationProposal(OrganizationProposalV1, ProposalId),
    RuleDefinition(RuleDefinitionV1, RuleId),
    ManualObservation(ManualObservationV1, ManualObservationId),
    FxExchange(FxExchangeV1, FxExchangeId),
    RuleGrant(RuleGrantV1, RuleGrantId),
    FxRates(FxRatesV1, FxRatesId),
    DisposalBasis(DisposalBasisV1, DisposalBasisId),
    LoanPayment(LoanPaymentRecordV1, LoanPaymentId),
    LotTransfer(LotTransferV1, LotTransferId),
    SplitCorrection(SplitCorrectionV1, SplitCorrectionId),
    AgentAccess(AgentAccessV1, AgentAccessId),
);

/// Records, each under its own ID, with the IDs of each kind, the revisions
/// of each record on the shared revision shape, the parse products of each
/// observation version, the adoptions with an opening, the records that bind
/// each facet, the observation versions with each source and original ID,
/// the observation versions that report each known field, the import
/// receipts from each source, the legs on each account, the legs that
/// allocate each observation, the recognitions that list each leg, the
/// organization assignments that hold each leg, the adoptions and trades
/// that post each recognition, and the occurrence matches on each leg and of
/// each commitment. Every read keeps ID order, so the records of one kind
/// come in the order a scan of every record gives them.
///
/// `insert` and `remove` keep the index current. A record borrowed for
/// change must keep its ID but may change its kind, so `get_mut` and
/// `values_mut` drop the index and the next read builds it again, which
/// costs one pass over the records. Replay writes only through `insert` and
/// `remove`; the planners that edit a record in place do so on a copy of the
/// whole state, which already costs a pass.
#[derive(Clone, Debug, Default)]
pub struct Records {
    all: BTreeMap<RecordId, AuthoritativeRecordV1>,
    index: OnceLock<Index>,
}
#[derive(Clone, Debug, Default)]
struct Index {
    kinds: BTreeMap<&'static str, BTreeSet<RecordId>>,
    /// Each revision's version and ID, by the identity it names.
    revised: BTreeMap<RecordId, BTreeSet<(u32, RecordId)>>,
    parsed: BTreeMap<ObservationId, BTreeSet<RecordId>>,
    openings: BTreeSet<RecordId>,
    bindings: BTreeMap<FacetId, BTreeSet<RecordId>>,
    aliased: BTreeMap<(SourceIdentityV1, String), BTreeSet<RecordId>>,
    /// Each observation version, by the name and text of every field it
    /// reports with a known value. Only a rule preview reads it, so its first
    /// read builds it, and other reads of a rebuilt index never pay for it.
    reporting: OnceLock<BTreeMap<(String, String), BTreeSet<RecordId>>>,
    receipts: BTreeMap<SourceIdentityV1, BTreeSet<RecordId>>,
    legs: BTreeMap<AccountId, BTreeSet<RecordId>>,
    allocating: BTreeMap<RecordId, BTreeSet<RecordId>>,
    listing: BTreeMap<LegId, BTreeSet<RecordId>>,
    assignments: BTreeMap<LegId, BTreeSet<RecordId>>,
    /// Each activity adoption, by every leg it lists.
    adopting: BTreeMap<LegId, BTreeSet<RecordId>>,
    /// Each posted activity adoption and each trade, by the recognition it
    /// posts.
    owning: BTreeMap<RecognitionId, BTreeSet<RecordId>>,
    /// Each posted adoption that names a pending adoption as its prior, and
    /// each expiry of a pending adoption, by that pending adoption.
    consuming: BTreeMap<RecordId, BTreeSet<RecordId>>,
    /// Each occurrence match, by the economic leg it names.
    matching: BTreeMap<LegId, BTreeSet<RecordId>>,
    /// Each occurrence match, by the commitment its occurrence key names.
    matches_of: BTreeMap<CommitmentId, BTreeSet<RecordId>>,
}
/// The identity and version of a record on the shared revision shape.
fn revision(record: &AuthoritativeRecordV1) -> Option<(RecordId, u32)> {
    fn of<K: Revised>(record: &AuthoritativeRecordV1) -> Option<(RecordId, u32)> {
        let revision = K::of(record)?.revision();
        Some((revision.identity.into(), revision.version))
    }
    of::<CommitmentV1>(record)
        .or_else(|| of::<DateConversionPolicyV1>(record))
        .or_else(|| of::<DatasetPolicyV1>(record))
        .or_else(|| of::<UnitCatalogV1>(record))
        .or_else(|| of::<ScenarioV1>(record))
        .or_else(|| of::<ForecastAssumptionV1>(record))
        .or_else(|| of::<OrganizationRecordV1>(record))
        .or_else(|| of::<OrganizationAssignmentV1>(record))
        .or_else(|| of::<RuleDefinitionV1>(record))
        .or_else(|| of::<RuleGrantV1>(record))
        .or_else(|| of::<SecurityV1>(record))
        .or_else(|| of::<AssociationRevisionV1>(record))
        .or_else(|| of::<ObservationVersionV1>(record))
        .or_else(|| of::<ManualObservationV1>(record))
        .or_else(|| of::<AccountCatalogRevisionV1>(record))
}
fn parsed_version(record: &AuthoritativeRecordV1) -> Option<ObservationId> {
    match record {
        AuthoritativeRecordV1::AddressedParseProduct(p) => Some(p.product.source_version_id),
        _ => None,
    }
}
fn opens(record: &AuthoritativeRecordV1) -> bool {
    matches!(record, AuthoritativeRecordV1::ActivityAdoption(a) if a.opening().is_some())
}
/// The observation and facet of each source `record` binds, in record
/// order: an adoption's facets and then its opening's inclusion map, a
/// recognition's evidence allocations, or an association revision's
/// allocations. Other kinds bind none.
pub fn bound_sources(record: &AuthoritativeRecordV1) -> Vec<(ObservationId, FacetId)> {
    match record {
        AuthoritativeRecordV1::ActivityAdoption(a) => {
            let opening = a.opening().into_iter().flat_map(|o| &o.included_activity);
            a.facets
                .iter()
                .map(|f| &f.source)
                .chain(opening)
                .map(|source| (source.observation, source.facet))
                .collect()
        }
        AuthoritativeRecordV1::Recognition(r) => r
            .evidence_allocations
            .iter()
            .map(|a| (a.observation, a.facet))
            .collect(),
        AuthoritativeRecordV1::AssociationRevision(r) => r
            .allocations
            .iter()
            .map(|edge| (edge.source.observation, edge.source.facet))
            .collect(),
        _ => Vec::new(),
    }
}
/// The source and each original ID of an observation version, the keys an
/// account alias binds it by.
fn alias_keys(record: &AuthoritativeRecordV1) -> Vec<(SourceIdentityV1, String)> {
    match record {
        AuthoritativeRecordV1::ObservationVersion(o) => o
            .original_ids
            .iter()
            .map(|id| (o.source.clone(), id.clone()))
            .collect(),
        _ => Vec::new(),
    }
}
/// The name and text of each field an observation version reports with a
/// known value.
fn known_fields(record: &AuthoritativeRecordV1) -> Vec<(String, String)> {
    match record {
        AuthoritativeRecordV1::ObservationVersion(o) => {
            o.reported_fields.iter().filter_map(known_field).collect()
        }
        _ => Vec::new(),
    }
}
fn known_field(field: &ReportedFieldV1) -> Option<(String, String)> {
    match &field.value {
        SourceValue::Known(text) => Some((field.name.clone(), text.clone())),
        _ => None,
    }
}
fn receipt_source(record: &AuthoritativeRecordV1) -> Option<&SourceIdentityV1> {
    match record {
        AuthoritativeRecordV1::ImportReceipt(r) => Some(&r.source),
        _ => None,
    }
}
fn leg(record: &AuthoritativeRecordV1) -> Option<&FinancialLegV1> {
    match record {
        AuthoritativeRecordV1::FinancialLeg(leg) => Some(leg),
        _ => None,
    }
}
fn listed_legs(record: &AuthoritativeRecordV1) -> &[LegId] {
    match record {
        AuthoritativeRecordV1::Recognition(r) => &r.leg_ids,
        _ => &[],
    }
}
fn adopted_legs(record: &AuthoritativeRecordV1) -> &[LegId] {
    match record {
        AuthoritativeRecordV1::ActivityAdoption(a) => &a.legs,
        _ => &[],
    }
}
/// The recognition a posted adoption or a trade posts.
fn posted_recognition(record: &AuthoritativeRecordV1) -> Option<RecognitionId> {
    match record {
        AuthoritativeRecordV1::ActivityAdoption(a) => a.recognition(),
        AuthoritativeRecordV1::Trade(t) => Some(t.recognition),
        _ => None,
    }
}
/// The pending adoption a posted adoption or an expiry consumes.
fn consumed_pending(record: &AuthoritativeRecordV1) -> Option<RecordId> {
    match record {
        AuthoritativeRecordV1::ActivityAdoption(a) => a.prior_pending().map(Into::into),
        AuthoritativeRecordV1::PendingExpiry(e) => Some(e.pending_adoption.into()),
        _ => None,
    }
}
fn occurrence_match(record: &AuthoritativeRecordV1) -> Option<&OccurrenceMatchV1> {
    match record {
        AuthoritativeRecordV1::OccurrenceMatch(m) => Some(m),
        _ => None,
    }
}
fn assigned_legs(record: &AuthoritativeRecordV1) -> &[LegId] {
    match record {
        AuthoritativeRecordV1::OrganizationAssignment(a) => &a.legs,
        _ => &[],
    }
}
fn drop_id<K: Ord>(index: &mut BTreeMap<K, BTreeSet<RecordId>>, key: K, id: RecordId) {
    if let btree_map::Entry::Occupied(mut ids) = index.entry(key) {
        ids.get_mut().remove(&id);
        if ids.get().is_empty() {
            ids.remove();
        }
    }
}
impl Index {
    fn add(&mut self, id: RecordId, record: &AuthoritativeRecordV1) {
        self.kinds.entry(record.kind()).or_default().insert(id);
        if let Some((identity, version)) = revision(record) {
            self.revised
                .entry(identity)
                .or_default()
                .insert((version, id));
        }
        if let Some(version) = parsed_version(record) {
            self.parsed.entry(version).or_default().insert(id);
        }
        if opens(record) {
            self.openings.insert(id);
        }
        for (_, facet) in bound_sources(record) {
            self.bindings.entry(facet).or_default().insert(id);
        }
        for key in alias_keys(record) {
            self.aliased.entry(key).or_default().insert(id);
        }
        if let Some(reporting) = self.reporting.get_mut() {
            for key in known_fields(record) {
                reporting.entry(key).or_default().insert(id);
            }
        }
        if let Some(source) = receipt_source(record) {
            self.receipts.entry(source.clone()).or_default().insert(id);
        }
        if let Some(leg) = leg(record) {
            self.legs.entry(leg.account_id).or_default().insert(id);
            for allocation in &leg.allocations {
                let observation = allocation.observation.into();
                self.allocating.entry(observation).or_default().insert(id);
            }
        }
        for leg in listed_legs(record) {
            self.listing.entry(*leg).or_default().insert(id);
        }
        for leg in assigned_legs(record) {
            self.assignments.entry(*leg).or_default().insert(id);
        }
        for leg in adopted_legs(record) {
            self.adopting.entry(*leg).or_default().insert(id);
        }
        if let Some(recognition) = posted_recognition(record) {
            self.owning.entry(recognition).or_default().insert(id);
        }
        if let Some(pending) = consumed_pending(record) {
            self.consuming.entry(pending).or_default().insert(id);
        }
        if let Some(m) = occurrence_match(record) {
            self.matching.entry(m.economic_leg).or_default().insert(id);
            let commitment = m.occurrence.commitment_id;
            self.matches_of.entry(commitment).or_default().insert(id);
        }
    }
    fn remove(&mut self, id: RecordId, record: &AuthoritativeRecordV1) {
        drop_id(&mut self.kinds, record.kind(), id);
        if let Some((identity, version)) = revision(record)
            && let btree_map::Entry::Occupied(mut revisions) = self.revised.entry(identity)
        {
            revisions.get_mut().remove(&(version, id));
            if revisions.get().is_empty() {
                revisions.remove();
            }
        }
        if let Some(version) = parsed_version(record) {
            drop_id(&mut self.parsed, version, id);
        }
        self.openings.remove(&id);
        for (_, facet) in bound_sources(record) {
            drop_id(&mut self.bindings, facet, id);
        }
        for key in alias_keys(record) {
            drop_id(&mut self.aliased, key, id);
        }
        if let Some(reporting) = self.reporting.get_mut() {
            for key in known_fields(record) {
                drop_id(reporting, key, id);
            }
        }
        if let Some(source) = receipt_source(record) {
            drop_id(&mut self.receipts, source.clone(), id);
        }
        if let Some(leg) = leg(record) {
            drop_id(&mut self.legs, leg.account_id, id);
            for allocation in &leg.allocations {
                drop_id(&mut self.allocating, allocation.observation.into(), id);
            }
        }
        for leg in listed_legs(record) {
            drop_id(&mut self.listing, *leg, id);
        }
        for leg in assigned_legs(record) {
            drop_id(&mut self.assignments, *leg, id);
        }
        for leg in adopted_legs(record) {
            drop_id(&mut self.adopting, *leg, id);
        }
        if let Some(recognition) = posted_recognition(record) {
            drop_id(&mut self.owning, recognition, id);
        }
        if let Some(pending) = consumed_pending(record) {
            drop_id(&mut self.consuming, pending, id);
        }
        if let Some(m) = occurrence_match(record) {
            drop_id(&mut self.matching, m.economic_leg, id);
            drop_id(&mut self.matches_of, m.occurrence.commitment_id, id);
        }
    }
}
/// Two record sets are equal when they hold the same records; the indexes
/// follow from those.
impl PartialEq for Records {
    fn eq(&self, other: &Self) -> bool {
        self.all == other.all
    }
}
impl Eq for Records {}
impl Records {
    pub fn get(&self, id: &RecordId) -> Option<&AuthoritativeRecordV1> {
        self.all.get(id)
    }
    pub fn contains_key(&self, id: &RecordId) -> bool {
        self.all.contains_key(id)
    }
    pub fn len(&self) -> usize {
        self.all.len()
    }
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }
    pub fn keys(&self) -> btree_map::Keys<'_, RecordId, AuthoritativeRecordV1> {
        self.all.keys()
    }
    pub fn values(&self) -> btree_map::Values<'_, RecordId, AuthoritativeRecordV1> {
        self.all.values()
    }
    pub fn iter(&self) -> btree_map::Iter<'_, RecordId, AuthoritativeRecordV1> {
        self.all.iter()
    }
    /// The record `id` names, when it is of the kind its identifier names.
    pub fn find<I: KindId>(&self, id: I) -> Option<&I::Record> {
        self.all.get(&id.into()).and_then(I::Record::of)
    }
    fn index(&self) -> &Index {
        self.index.get_or_init(|| {
            let mut index = Index::default();
            for (id, record) in &self.all {
                index.add(*id, record);
            }
            index
        })
    }
    /// Every record of kind `K`, in ID order.
    pub fn of<K: RecordKind>(&self) -> impl DoubleEndedIterator<Item = &K> + Clone {
        self.entries::<K>().map(|(_, record)| record)
    }
    /// Every record of kind `K` with the ID it is stored under, in ID order.
    pub fn entries<K: RecordKind>(
        &self,
    ) -> impl DoubleEndedIterator<Item = (RecordId, &K)> + Clone {
        self.listed(self.index().kinds.get(K::KIND))
            .filter_map(|(id, record)| Some((id, K::of(record)?)))
    }
    /// Every record of `kinds` with its ID, in ID order across them.
    pub fn of_kinds<'a>(
        &'a self,
        kinds: &[Kind],
    ) -> impl Iterator<Item = (RecordId, &'a AuthoritativeRecordV1)> + use<'a> {
        let index = self.index();
        let ids: BTreeSet<RecordId> = kinds
            .iter()
            .filter_map(|kind| index.kinds.get(kind.0))
            .flatten()
            .copied()
            .collect();
        ids.into_iter()
            .filter_map(|id| Some((id, self.all.get(&id)?)))
    }
    /// The parse products of one observation version, in ID order.
    pub fn parse_products(
        &self,
        version: ObservationId,
    ) -> impl DoubleEndedIterator<Item = &AddressedParseProductV1> + Clone {
        self.listed(self.index().parsed.get(&version))
            .filter_map(|(_, record)| AddressedParseProductV1::of(record))
    }
    /// Every activity adoption with an opening, in ID order.
    pub fn openings(&self) -> impl DoubleEndedIterator<Item = &ActivityAdoptionV1> + Clone {
        self.listed(Some(&self.index().openings))
            .filter_map(|(_, record)| ActivityAdoptionV1::of(record))
    }
    /// Every record that binds `facet`, in ID order: an adoption through its
    /// facets or its opening's inclusion map, a recognition through its
    /// evidence allocations, or an association revision through its
    /// allocations.
    pub fn binding(
        &self,
        facet: FacetId,
    ) -> impl DoubleEndedIterator<Item = &AuthoritativeRecordV1> + Clone {
        self.listed(self.index().bindings.get(&facet))
            .map(|(_, record)| record)
    }
    /// Every revision of the record `identity` names, oldest version first.
    pub fn revisions<I: KindId>(
        &self,
        identity: I,
    ) -> impl DoubleEndedIterator<Item = &I::Record> + Clone
    where
        I::Record: Revised,
    {
        self.revision_entries(identity).map(|(_, record)| record)
    }
    /// Every revision of the record `identity` names with the ID it is
    /// stored under, oldest version first.
    pub fn revision_entries<I: KindId>(
        &self,
        identity: I,
    ) -> impl DoubleEndedIterator<Item = (RecordId, &I::Record)> + Clone
    where
        I::Record: Revised,
    {
        let revisions = self.index().revised.get(&identity.into());
        revisions
            .into_iter()
            .flatten()
            .filter_map(|(_, id)| Some((*id, I::Record::of(self.all.get(id)?)?)))
    }
    /// The latest revision of the record `identity` names.
    pub fn current<I: KindId>(&self, identity: I) -> Option<&I::Record>
    where
        I::Record: Revised,
    {
        self.revisions(identity).next_back()
    }
    /// The records under `ids`, each with its ID, in ID order.
    fn listed(
        &self,
        ids: Option<&BTreeSet<RecordId>>,
    ) -> impl DoubleEndedIterator<Item = (RecordId, &AuthoritativeRecordV1)> + Clone {
        ids.into_iter()
            .flatten()
            .filter_map(|id| Some((*id, self.all.get(id)?)))
    }
    /// Every observation version from `source` whose original IDs include
    /// `original_id`, the versions an account alias with both binds, in ID
    /// order.
    pub fn aliased(
        &self,
        source: &SourceIdentityV1,
        original_id: &str,
    ) -> impl DoubleEndedIterator<Item = &ObservationVersionV1> + Clone {
        let key = (source.clone(), original_id.to_owned());
        self.listed(self.index().aliased.get(&key))
            .filter_map(|(_, record)| ObservationVersionV1::of(record))
    }
    /// Every observation version that reports each of `fields` exactly, in
    /// ID order. A field without a known value matches no version, and no
    /// fields match none.
    pub fn reporting<'a>(
        &'a self,
        fields: &'a [ReportedFieldV1],
    ) -> impl Iterator<Item = &'a ObservationVersionV1> + Clone {
        let reporting = self.index().reporting.get_or_init(|| {
            let mut reporting: BTreeMap<_, BTreeSet<RecordId>> = BTreeMap::new();
            let versions = self.listed(self.index().kinds.get(ObservationVersionV1::KIND));
            for (id, record) in versions {
                for key in known_fields(record) {
                    reporting.entry(key).or_default().insert(id);
                }
            }
            reporting
        });
        // The versions that report the rarest field, each tested for the
        // others.
        let rarest = fields
            .iter()
            .map(|field| known_field(field).and_then(|key| reporting.get(&key)))
            .min_by_key(|ids| ids.map_or(0, BTreeSet::len))
            .flatten();
        self.listed(rarest)
            .filter_map(|(_, record)| ObservationVersionV1::of(record))
            .filter(move |o| fields.iter().all(|f| o.reported_fields.contains(f)))
    }
    /// Every import receipt from `source`, in ID order.
    pub fn receipts_from(
        &self,
        source: &SourceIdentityV1,
    ) -> impl DoubleEndedIterator<Item = &ImportReceiptV1> + Clone {
        self.listed(self.index().receipts.get(source))
            .filter_map(|(_, record)| ImportReceiptV1::of(record))
    }
    /// Every leg on `account`, in ID order.
    pub fn legs_on(
        &self,
        account: AccountId,
    ) -> impl DoubleEndedIterator<Item = &FinancialLegV1> + Clone {
        self.listed(self.index().legs.get(&account))
            .filter_map(|(_, record)| leg(record))
    }
    /// Every leg that allocates the observation `observation` names, in ID
    /// order.
    pub fn allocating(
        &self,
        observation: impl Into<RecordId>,
    ) -> impl DoubleEndedIterator<Item = &FinancialLegV1> + Clone {
        self.listed(self.index().allocating.get(&observation.into()))
            .filter_map(|(_, record)| leg(record))
    }
    /// Every recognition that lists `leg`, in ID order.
    pub fn listing(&self, leg: LegId) -> impl DoubleEndedIterator<Item = &RecognitionV1> + Clone {
        self.listed(self.index().listing.get(&leg))
            .filter_map(|(_, record)| RecognitionV1::of(record))
    }
    /// Every activity adoption that lists `leg`, in ID order.
    pub fn adopting(
        &self,
        leg: LegId,
    ) -> impl DoubleEndedIterator<Item = &ActivityAdoptionV1> + Clone {
        self.listed(self.index().adopting.get(&leg))
            .filter_map(|(_, record)| ActivityAdoptionV1::of(record))
    }
    /// Every posted activity adoption and every trade that posts
    /// `recognition`, in ID order.
    pub fn owning(
        &self,
        recognition: RecognitionId,
    ) -> impl DoubleEndedIterator<Item = &AuthoritativeRecordV1> + Clone {
        self.listed(self.index().owning.get(&recognition))
            .map(|(_, record)| record)
    }
    /// Every posted adoption that names pending adoption `pending` as its
    /// prior, and every expiry of it, in ID order.
    pub fn consuming(
        &self,
        pending: AdoptionId,
    ) -> impl DoubleEndedIterator<Item = &AuthoritativeRecordV1> + Clone {
        self.listed(self.index().consuming.get(&pending.into()))
            .map(|(_, record)| record)
    }
    /// Every occurrence match that names `leg` as its economic leg, in ID
    /// order, including invalidated ones.
    pub fn matching(
        &self,
        leg: LegId,
    ) -> impl DoubleEndedIterator<Item = &OccurrenceMatchV1> + Clone {
        self.listed(self.index().matching.get(&leg))
            .filter_map(|(_, record)| OccurrenceMatchV1::of(record))
    }
    /// Every occurrence match whose occurrence key names `commitment`, in ID
    /// order, including invalidated ones.
    pub fn matches_of(
        &self,
        commitment: CommitmentId,
    ) -> impl DoubleEndedIterator<Item = &OccurrenceMatchV1> + Clone {
        self.listed(self.index().matches_of.get(&commitment))
            .filter_map(|(_, record)| OccurrenceMatchV1::of(record))
    }
    /// Every organization assignment that holds `leg`, with the ID it is
    /// stored under, in ID order.
    pub fn assignments_on(
        &self,
        leg: LegId,
    ) -> impl DoubleEndedIterator<Item = (RecordId, &OrganizationAssignmentV1)> + Clone {
        self.listed(self.index().assignments.get(&leg))
            .filter_map(|(id, record)| Some((id, OrganizationAssignmentV1::of(record)?)))
    }
    /// Store `record` under its own ID and return the record it replaces.
    pub fn insert(&mut self, record: AuthoritativeRecordV1) -> Option<AuthoritativeRecordV1> {
        let id = record.id();
        let prior = self.all.insert(id, record);
        if let Some(index) = self.index.get_mut() {
            if let Some(prior) = &prior {
                index.remove(id, prior);
            }
            if let Some(record) = self.all.get(&id) {
                index.add(id, record);
            }
        }
        prior
    }
    pub fn remove(&mut self, id: &RecordId) -> Option<AuthoritativeRecordV1> {
        let prior = self.all.remove(id)?;
        if let Some(index) = self.index.get_mut() {
            index.remove(*id, &prior);
        }
        Some(prior)
    }
    pub fn get_mut(&mut self, id: &RecordId) -> Option<&mut AuthoritativeRecordV1> {
        self.index.take();
        self.all.get_mut(id)
    }
    pub fn values_mut(&mut self) -> btree_map::ValuesMut<'_, RecordId, AuthoritativeRecordV1> {
        self.index.take();
        self.all.values_mut()
    }
    /// Keep only the records `keep` accepts.
    pub fn retain(&mut self, mut keep: impl FnMut(&RecordId, &AuthoritativeRecordV1) -> bool) {
        let dropped: Vec<RecordId> = self
            .all
            .iter()
            .filter(|(id, record)| !keep(id, record))
            .map(|(id, _)| *id)
            .collect();
        for id in dropped {
            self.remove(&id);
        }
    }
}
impl std::ops::Index<&RecordId> for Records {
    type Output = AuthoritativeRecordV1;
    fn index(&self, id: &RecordId) -> &AuthoritativeRecordV1 {
        &self.all[id]
    }
}
impl Extend<AuthoritativeRecordV1> for Records {
    fn extend<T: IntoIterator<Item = AuthoritativeRecordV1>>(&mut self, records: T) {
        for record in records {
            self.insert(record);
        }
    }
}
impl FromIterator<AuthoritativeRecordV1> for Records {
    fn from_iter<T: IntoIterator<Item = AuthoritativeRecordV1>>(records: T) -> Self {
        let mut all = Self::default();
        all.extend(records);
        all
    }
}
impl IntoIterator for Records {
    type Item = (RecordId, AuthoritativeRecordV1);
    type IntoIter = btree_map::IntoIter<RecordId, AuthoritativeRecordV1>;
    fn into_iter(self) -> Self::IntoIter {
        self.all.into_iter()
    }
}
impl<'a> IntoIterator for &'a Records {
    type Item = (&'a RecordId, &'a AuthoritativeRecordV1);
    type IntoIter = btree_map::Iter<'a, RecordId, AuthoritativeRecordV1>;
    fn into_iter(self) -> Self::IntoIter {
        self.all.iter()
    }
}

/// A nonauthoritative in-memory replay index.
#[derive(Clone, Debug, Default)]
pub struct DomainState {
    /// Exact accepted ordered prefix, not a hash of the lossy latest-ID index.
    domain_digest: Digest,
    accounting: Option<AccountingIndex>,
    records: Records,
    through: CommitSeq,
    /// Every record a committed result invalidated through this prefix,
    /// with the commit whose result first listed it.
    invalidated: BTreeMap<RecordId, CommitSeq>,
    /// The commit that first wrote each record through this prefix. Import
    /// receipts compare in this order, never by their received time.
    first_commits: BTreeMap<RecordId, CommitSeq>,
}
impl DomainState {
    /// A state with no records at `accounting`'s prefix.
    pub fn new(accounting: AccountingIndex) -> Self {
        let mut state = Self::default();
        state.set_accounting(accounting);
        state
    }
    pub fn domain_digest(&self) -> Digest {
        self.domain_digest
    }
    pub fn through(&self) -> CommitSeq {
        self.through
    }
    pub fn accounting(&self) -> Option<&AccountingIndex> {
        self.accounting.as_ref()
    }
    pub fn records(&self) -> &Records {
        &self.records
    }
    pub fn invalidated(&self) -> &BTreeMap<RecordId, CommitSeq> {
        &self.invalidated
    }
    /// The commit that first wrote the record `id` names.
    pub fn first_commit(&self, id: impl Into<RecordId>) -> Option<CommitSeq> {
        self.first_commits.get(&id.into()).copied()
    }
    /// Install `index` and move the head to the prefix it describes.
    pub fn set_accounting(&mut self, index: AccountingIndex) {
        self.through = index.prefix.through;
        self.domain_digest = index.prefix.domain_digest;
        self.accounting = Some(index);
    }
    /// Move the accounting index with `advance`, which may read this
    /// state's records, and then move the head to the index's prefix.
    pub fn advance_accounting<T>(
        &mut self,
        advance: impl FnOnce(Option<&mut AccountingIndex>, &Records) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        let moved = advance(self.accounting.as_mut(), &self.records)?;
        if let Some(index) = &self.accounting {
            self.through = index.prefix.through;
            self.domain_digest = index.prefix.domain_digest;
        }
        Ok(moved)
    }
    /// Apply `commit`: write its records and then its decisions, let `check`
    /// read the projections before and after them, and move the head past
    /// `commit` when `check` passes. When `check` fails, the state is
    /// unchanged.
    pub fn apply<T>(
        &mut self,
        commit: &DomainCommitV1,
        check: impl FnOnce(&mut Transition<'_>) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        let records = commit.records.iter().cloned().chain(
            commit
                .decisions
                .iter()
                .cloned()
                .map(AuthoritativeRecordV1::Decision),
        );
        let mut transition = Transition::write(self, records);
        let checked = check(&mut transition);
        transition.turn(checked.is_ok());
        let Transition { other: written, .. } = transition;
        if checked.is_ok() {
            self.advance(commit, written.into_keys());
        }
        checked
    }
    /// A copy of this state that also holds `records`, each under its own ID
    /// in place of any record there: the prefix a plan reads as though
    /// `records` were written. The copy keeps this state's head, as the
    /// state that `apply` lends its check does until the commit passes.
    pub fn assuming(&self, records: impl IntoIterator<Item = AuthoritativeRecordV1>) -> Self {
        let mut copy = self.clone();
        copy.records.extend(records);
        copy
    }
    /// This state with `reversed` added to its accounting index's
    /// reversals, or `None` when it has no index: the index a plan reads as
    /// though those recognitions were reversed. The head stays where it is.
    pub fn reversing(mut self, reversed: impl IntoIterator<Item = RecognitionId>) -> Option<Self> {
        self.accounting.as_mut()?.reversed.extend(reversed);
        Some(self)
    }
    /// Move the head past `commit`, whose records this state already holds:
    /// take its sequence and digest, and record the commit of its
    /// invalidations and of each record it writes first. `written` names
    /// each ID the commit wrote.
    fn advance(&mut self, commit: &DomainCommitV1, written: impl IntoIterator<Item = RecordId>) {
        let seq = commit.seq;
        self.through = seq;
        self.domain_digest = commit.digest;
        for id in &commit.command_result.effects.invalidations {
            self.invalidated.entry(*id).or_insert(seq);
        }
        for id in written {
            self.first_commits.entry(id).or_insert(seq);
        }
    }
    /// The state as it was at commit `through` of this prefix: the records
    /// written by then, the invalidations recorded by then, and the
    /// accounting index at that commit. One commit writes each record ID,
    /// so each record held its one value then. `None` when `through` is past
    /// this prefix or the state has no accounting index that reaches back to
    /// it.
    pub fn at(&self, through: CommitSeq) -> Option<Self> {
        let accounting = self.accounting.as_ref()?.at(through)?;
        let first_commits = until(&self.first_commits, through);
        let records = self
            .records
            .iter()
            .filter(|(id, _)| first_commits.contains_key(id))
            .map(|(_, record)| record.clone())
            .collect();
        Some(Self {
            domain_digest: accounting.prefix.domain_digest,
            accounting: Some(accounting),
            records,
            through,
            invalidated: until(&self.invalidated, through),
            first_commits,
        })
    }
    /// Whether some record's ID is `uuid`. Record, lineage, posting and facet
    /// IDs share one UUID space, so a new ID of any kind names no record.
    pub fn names_record(&self, uuid: uuid::Uuid) -> bool {
        RecordId::new(uuid).is_some_and(|id| self.records.contains_key(&id))
    }
    /// The lifecycle status a claim's record holds at this prefix.
    pub fn claim_status(&self, id: ClaimId) -> Option<ReconciliationStatus> {
        self.records.find(id).map(|claim| claim.status)
    }
    /// A claim is invalidated from the commit whose result lists it.
    pub fn claim_invalidated(&self, id: ClaimId) -> bool {
        self.claim_status(id).is_some() && self.invalidated.contains_key(&id.into())
    }
}
/// One commit's prior and next projections in one state, which
/// `DomainState::apply` lends its check. The commit's records are written
/// into the state and the values they replace are kept, so the state turns
/// back to the prior projection and forward again without a copy. The head
/// stays the prior projection's until the check passes.
pub struct Transition<'a> {
    state: &'a mut DomainState,
    /// The value the other projection holds under each ID the commit wrote,
    /// or `None` when it holds none.
    other: BTreeMap<RecordId, Option<AuthoritativeRecordV1>>,
    at_next: bool,
    /// The commit wrote only IDs the prior projection lacked, each once.
    fresh: bool,
}
impl<'a> Transition<'a> {
    /// Write `records` in order.
    fn write(
        state: &'a mut DomainState,
        records: impl IntoIterator<Item = AuthoritativeRecordV1>,
    ) -> Self {
        let mut other = BTreeMap::new();
        let mut fresh = true;
        for record in records {
            let id = record.id();
            // A second write of one ID replaces the first write's value,
            // which neither projection holds, so the entry keeps the value
            // from before the first.
            let prior = state.records.insert(record);
            fresh &= prior.is_none();
            other.entry(id).or_insert(prior);
        }
        Self {
            state,
            other,
            at_next: true,
            fresh,
        }
    }
    /// Hold the next projection when `next` is true, and the prior one
    /// otherwise.
    fn turn(&mut self, next: bool) {
        if self.at_next != next {
            let records = &mut self.state.records;
            for (id, slot) in &mut self.other {
                *slot = match slot.take() {
                    Some(record) => records.insert(record),
                    None => records.remove(id),
                };
            }
            self.at_next = next;
        }
    }
    /// The next projection, after the commit.
    pub fn after(&mut self) -> &DomainState {
        self.turn(true);
        &*self.state
    }
    /// The prior projection.
    pub fn prior(&mut self) -> &DomainState {
        self.turn(false);
        &*self.state
    }
    /// The next projection, with the value the prior projection holds under
    /// each ID the commit wrote, or `None` when it holds none.
    pub fn replaced(
        &mut self,
    ) -> (
        &BTreeMap<RecordId, Option<AuthoritativeRecordV1>>,
        &DomainState,
    ) {
        self.turn(true);
        (&self.other, &*self.state)
    }
    /// What `read` gives on the next projection without the records
    /// `hidden` names.
    pub fn without<T>(&mut self, hidden: &[RecordId], read: impl FnOnce(&DomainState) -> T) -> T {
        self.turn(true);
        let records = &mut self.state.records;
        let removed: Vec<_> = hidden.iter().filter_map(|id| records.remove(id)).collect();
        let read = read(&*self.state);
        self.state.records.extend(removed);
        read
    }
    /// The commit writes only IDs the prior projection lacks, each once.
    pub fn fresh(&self) -> bool {
        self.fresh
    }
}
/// The entries of `commits` whose commit is at or before `through`.
fn until<K: Ord + Copy>(
    commits: &BTreeMap<K, CommitSeq>,
    through: CommitSeq,
) -> BTreeMap<K, CommitSeq> {
    commits
        .iter()
        .filter(|(_, commit)| commit.0 <= through.0)
        .map(|(key, commit)| (*key, *commit))
        .collect()
}
/// Hand-built states for tests, which move parts of the head that only a
/// commit moves otherwise, or change records and the accounting index
/// without moving the head.
#[cfg(feature = "synthetic-test-fixtures")]
impl DomainState {
    pub fn records_mut(&mut self) -> &mut Records {
        &mut self.records
    }
    pub fn accounting_mut(&mut self) -> Option<&mut AccountingIndex> {
        self.accounting.as_mut()
    }
    pub fn set_through(&mut self, through: CommitSeq) {
        self.through = through;
    }
    pub fn clear_accounting(&mut self) {
        self.accounting = None;
    }
    pub fn first_commits_mut(&mut self) -> &mut BTreeMap<RecordId, CommitSeq> {
        &mut self.first_commits
    }
}
