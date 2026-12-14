//! Authoritative records: the union of every record kind, the revision chain
//! that revised records share, and the decision and review records, which
//! belong to no domain module. Domain validation and replay belong to their
//! owners.
use crate::{
    accounting::{DateConversionPolicyV1, FrozenAccountingManifestV1},
    associations::{AssociationRevisionV1, RelationshipCaptureV1, RelationshipParseRevisionV1},
    choices, dto,
    evidence::{AddressedParseProductV1, ImportReceiptV1, ObservationVersionV1},
    fx::{FxExchangeV1, FxRatesV1},
    ids::{ClientId, CommandId, CommitSeq, DecisionId, Digest, GrantId, RecordId, ReviewId},
    investments::{
        CorporateActionV1, DisposalBasisV1, HoldingsSnapshotV1, LotTransferV1, PositionV1,
        ReinvestmentV1, SecurityV1, SplitCorrectionV1, TradeV1,
    },
    ledger::{
        AccountAliasV1, AccountComponentV1, AccountingSegmentV1, AuthorityKind, DecisionKind,
        FinancialEventV1, FinancialLegV1, RecognitionCorrectionRevisionV1, RecognitionV1,
        SegmentReemissionV1, UnitCatalogV1,
    },
    loans::LoanPaymentRecordV1,
    manual::ManualObservationV1,
    organization::{
        OrganizationAssignmentV1, OrganizationProposalV1, OrganizationRecordV1, RuleDefinitionV1,
        RuleGrantV1,
    },
    planning::{CommitmentV1, ForecastAssumptionV1, ForecastRunV1, OccurrenceMatchV1, ScenarioV1},
    policy::{
        AgentAccessV1, DatasetDefinitionV1, DatasetPolicyRevisionV1, DatasetPolicyV1,
        PolicyReferenceV1,
    },
    recognition::{AccountCatalogRevisionV1, ActivityAdoptionV1, PendingExpiryV1},
    reconciliation::{ReconciliationClaimV1, ReconciliationDispositionV1},
    schema::Schema,
    tagged,
    time::RecordedInstant,
    walk::{Walk, Walker},
};
use serde::{Deserialize, Serialize};

/// One revision of a record that keeps every revision. The first revision's
/// ID is the record's identity, which every revision names; the first has
/// version 1 and no prior, and each later one names the revision one version
/// before it as its prior.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "I: Deserialize<'de>"))]
pub struct RevisionV1<I> {
    #[serde(deserialize_with = "crate::schema::required")]
    pub identity: I,
    #[serde(deserialize_with = "crate::schema::required")]
    pub version: u32,
    #[serde(deserialize_with = "crate::schema::required")]
    pub prior: Option<I>,
}
impl<I: Copy> RevisionV1<I> {
    /// The first revision of the record `identity` names: its own identity
    /// at version 1, with no prior.
    pub fn first(identity: I) -> Self {
        Self {
            identity,
            version: 1,
            prior: None,
        }
    }
    /// The revision after this one, which names `prior`, the ID of this
    /// revision's record, as its prior. `None` when the version would
    /// overflow.
    pub fn after(&self, prior: I) -> Option<Self> {
        Some(Self {
            identity: self.identity,
            version: self.version.checked_add(1)?,
            prior: Some(prior),
        })
    }
}
impl<I: Schema> Schema for RevisionV1<I> {
    fn schema() -> serde_json::Value {
        crate::schema::fields(&[
            ("identity", I::schema()),
            ("version", u32::schema()),
            ("prior", Option::<I>::schema()),
        ])
    }
}
impl<I: Walk> Walk for RevisionV1<I> {
    fn walk(&self, walker: &mut dyn Walker) {
        self.identity.walk(walker);
        self.prior.walk(walker);
    }
}

tagged!(AuthoritativeRecordV1 {
 DateConversionPolicy(DateConversionPolicyV1), FrozenAccountingManifest(FrozenAccountingManifestV1), Dataset(DatasetDefinitionV1), DatasetPolicy(DatasetPolicyV1), UnitCatalog(UnitCatalogV1), AccountComponent(AccountComponentV1), AccountAlias(AccountAliasV1), ImportReceipt(ImportReceiptV1), ObservationVersion(ObservationVersionV1), AddressedParseProduct(AddressedParseProductV1), FinancialEvent(FinancialEventV1), FinancialLeg(FinancialLegV1), Decision(DecisionEnvelopeV1), Recognition(RecognitionV1), RecognitionCorrectionRevision(RecognitionCorrectionRevisionV1), AccountingSegment(AccountingSegmentV1), SegmentReemission(SegmentReemissionV1), ReconciliationClaim(ReconciliationClaimV1), ReconciliationDisposition(ReconciliationDispositionV1), Organization(OrganizationRecordV1), Review(ReviewRecordV1), Commitment(CommitmentV1), OccurrenceMatch(OccurrenceMatchV1), Scenario(ScenarioV1), ForecastAssumption(ForecastAssumptionV1), ForecastRun(ForecastRunV1), AccountCatalogRevision(AccountCatalogRevisionV1), ActivityAdoption(ActivityAdoptionV1), PendingExpiry(PendingExpiryV1), AssociationRevision(AssociationRevisionV1), RelationshipCapture(RelationshipCaptureV1), RelationshipParseRevision(RelationshipParseRevisionV1), Security(SecurityV1), Position(PositionV1), Trade(TradeV1), DatasetPolicyRevision(DatasetPolicyRevisionV1), HoldingsSnapshot(HoldingsSnapshotV1), OrganizationAssignment(OrganizationAssignmentV1), Reinvestment(ReinvestmentV1), CorporateAction(CorporateActionV1), OrganizationProposal(OrganizationProposalV1), RuleDefinition(RuleDefinitionV1), ManualObservation(ManualObservationV1), FxExchange(FxExchangeV1), RuleGrant(RuleGrantV1), FxRates(FxRatesV1), DisposalBasis(DisposalBasisV1), LoanPayment(LoanPaymentRecordV1), LotTransfer(LotTransferV1), SplitCorrection(SplitCorrectionV1), AgentAccess(AgentAccessV1)
});
impl AuthoritativeRecordV1 {
    /// The record's ID.
    pub fn id(&self) -> RecordId {
        use AuthoritativeRecordV1 as R;
        match self {
            R::DateConversionPolicy(v) => v.id.into(),
            R::FrozenAccountingManifest(v) => v.id.into(),
            R::Dataset(v) => v.id.into(),
            R::DatasetPolicy(v) => v.id.into(),
            R::UnitCatalog(v) => v.id.into(),
            R::AccountComponent(v) => v.id.into(),
            R::AccountAlias(v) => v.id.into(),
            R::ImportReceipt(v) => v.id.into(),
            R::ObservationVersion(v) => v.id.into(),
            R::AddressedParseProduct(v) => v.id.into(),
            R::FinancialEvent(v) => v.id.into(),
            R::FinancialLeg(v) => v.id.into(),
            R::Decision(v) => v.id.into(),
            R::Recognition(v) => v.id.into(),
            R::RecognitionCorrectionRevision(v) => v.id.into(),
            R::AccountingSegment(v) => v.id.into(),
            R::SegmentReemission(v) => v.id.into(),
            R::ReconciliationClaim(v) => v.id.into(),
            R::ReconciliationDisposition(v) => v.id.into(),
            R::Organization(v) => v.id.into(),
            R::Review(v) => v.id.into(),
            R::Commitment(v) => v.id.into(),
            R::OccurrenceMatch(v) => v.id.into(),
            R::Scenario(v) => v.id.into(),
            R::ForecastAssumption(v) => v.id.into(),
            R::ForecastRun(v) => v.id.into(),
            R::AccountCatalogRevision(v) => v.id.into(),
            R::ActivityAdoption(v) => v.id.into(),
            R::PendingExpiry(v) => v.id.into(),
            R::AssociationRevision(v) => v.id.into(),
            R::RelationshipCapture(v) => v.id.into(),
            R::RelationshipParseRevision(v) => v.id.into(),
            R::Security(v) => v.id.into(),
            R::Position(v) => v.id.into(),
            R::Trade(v) => v.id.into(),
            R::DatasetPolicyRevision(v) => v.id.into(),
            R::HoldingsSnapshot(v) => v.id.into(),
            R::OrganizationAssignment(v) => v.id.into(),
            R::Reinvestment(v) => v.id.into(),
            R::CorporateAction(v) => v.id.into(),
            R::OrganizationProposal(v) => v.id.into(),
            R::RuleDefinition(v) => v.id.into(),
            R::ManualObservation(v) => v.id.into(),
            R::FxExchange(v) => v.id.into(),
            R::RuleGrant(v) => v.id.into(),
            R::FxRates(v) => v.id.into(),
            R::DisposalBasis(v) => v.id.into(),
            R::LoanPayment(v) => v.id.into(),
            R::LotTransfer(v) => v.id.into(),
            R::SplitCorrection(v) => v.id.into(),
            R::AgentAccess(v) => v.id.into(),
        }
    }
    /// The record's own version, for a kind whose records are versioned.
    pub fn version(&self) -> Option<u32> {
        use AuthoritativeRecordV1 as R;
        Some(match self {
            R::DateConversionPolicy(v) => v.revision.version,
            R::DatasetPolicy(v) => v.revision.version,
            R::UnitCatalog(v) => v.revision.version,
            R::Organization(v) => v.revision.version,
            R::Commitment(v) => v.revision.version,
            R::ObservationVersion(v) => v.revision.version,
            R::AccountCatalogRevision(v) => v.revision.version,
            R::ManualObservation(v) => v.revision.version,
            R::Scenario(v) => v.revision.version,
            R::ForecastAssumption(v) => v.revision.version,
            R::DatasetPolicyRevision(v) => v.version,
            R::AgentAccess(v) => v.version,
            R::OrganizationAssignment(v) => v.revision.version,
            R::RuleDefinition(v) => v.revision.version,
            R::RuleGrant(v) => v.revision.version,
            R::AssociationRevision(v) => v.revision.version,
            R::Security(v) => v.revision.version,
            R::FrozenAccountingManifest(_)
            | R::Dataset(_)
            | R::AccountComponent(_)
            | R::AccountAlias(_)
            | R::ImportReceipt(_)
            | R::AddressedParseProduct(_)
            | R::FinancialEvent(_)
            | R::FinancialLeg(_)
            | R::Decision(_)
            | R::Recognition(_)
            | R::RecognitionCorrectionRevision(_)
            | R::AccountingSegment(_)
            | R::SegmentReemission(_)
            | R::ReconciliationClaim(_)
            | R::ReconciliationDisposition(_)
            | R::Review(_)
            | R::OccurrenceMatch(_)
            | R::ForecastRun(_)
            | R::ActivityAdoption(_)
            | R::PendingExpiry(_)
            | R::RelationshipCapture(_)
            | R::RelationshipParseRevision(_)
            | R::Position(_)
            | R::Trade(_)
            | R::HoldingsSnapshot(_)
            | R::Reinvestment(_)
            | R::CorporateAction(_)
            | R::OrganizationProposal(_)
            | R::FxExchange(_)
            | R::FxRates(_)
            | R::DisposalBasis(_)
            | R::LoanPayment(_)
            | R::LotTransfer(_)
            | R::SplitCorrection(_) => return None,
        })
    }
}

choices!(ReviewDisposition {
    Unreviewed,
    Reviewed,
    Flagged,
    Resolved
});
dto!(ReviewRecordV1 { id:ReviewId, targets:Vec<RecordId>, disposition:ReviewDisposition, reason:String });
dto!(DecisionEnvelopeV1 { id:DecisionId, commit:CommitSeq, item_position:u32, decision_type:DecisionKind, schema_version:u32, actor:ClientId, authority:AuthorityKind, grant_id:Option<GrantId>, command_id:CommandId, command_digest:Digest, references:Vec<RecordId>, recorded_time:RecordedInstant, adopted_result:Vec<RecordId>, policy:Option<PolicyReferenceV1>, corrections:Vec<DecisionId>, supersedes:Vec<DecisionId> });
