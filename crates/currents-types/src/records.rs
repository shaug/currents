//! Foundational record shapes. Domain validation and replay belong to their owners.
use crate::{
    accounting::{DateConversionPolicyV1, FrozenAccountingManifestV1},
    associations::{AssociationRevisionV1, RelationshipCaptureV1, RelationshipParseRevisionV1},
    commands::{DecisionEnvelopeV1, ReviewRecordV1},
    evidence::{AddressedParseProductV1, ImportReceiptV1, ObservationVersionV1},
    fx::{FxExchangeV1, FxRatesV1},
    ids::RecordId,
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
    planning::{CommitmentV1, ForecastRunV1, OccurrenceMatchV1, ScenarioV1},
    policy::{DatasetDefinitionV1, DatasetPolicyRevisionV1, DatasetPolicyV1, OwnershipPerimeterV1},
    recognition::{AccountCatalogRevisionV1, ActivityAdoptionV1, PendingExpiryV1},
    reconciliation::{ReconciliationClaimV1, ReconciliationDispositionV1},
    tagged,
};

tagged!(AuthoritativeRecordV1 {
 DateConversionPolicy(DateConversionPolicyV1), FrozenAccountingManifest(FrozenAccountingManifestV1), Dataset(DatasetDefinitionV1), DatasetPolicy(DatasetPolicyV1), UnitCatalog(UnitCatalogV1), AccountComponent(AccountComponentV1), AccountAlias(AccountAliasV1), OwnershipPerimeter(OwnershipPerimeterV1), ImportReceipt(ImportReceiptV1), ObservationVersion(ObservationVersionV1), AddressedParseProduct(AddressedParseProductV1), FinancialEvent(FinancialEventV1), FinancialLeg(FinancialLegV1), Decision(DecisionEnvelopeV1), Recognition(RecognitionV1), RecognitionCorrectionRevision(RecognitionCorrectionRevisionV1), AccountingSegment(AccountingSegmentV1), SegmentReemission(SegmentReemissionV1), ReconciliationClaim(ReconciliationClaimV1), ReconciliationDisposition(ReconciliationDispositionV1), Organization(OrganizationRecordV1), Review(ReviewRecordV1), Commitment(CommitmentV1), OccurrenceMatch(OccurrenceMatchV1), Scenario(ScenarioV1), ForecastRun(ForecastRunV1), AccountCatalogRevision(AccountCatalogRevisionV1), ActivityAdoption(ActivityAdoptionV1), PendingExpiry(PendingExpiryV1), AssociationRevision(AssociationRevisionV1), RelationshipCapture(RelationshipCaptureV1), RelationshipParseRevision(RelationshipParseRevisionV1), Security(SecurityV1), Position(PositionV1), Trade(TradeV1), DatasetPolicyRevision(DatasetPolicyRevisionV1), HoldingsSnapshot(HoldingsSnapshotV1), OrganizationAssignment(OrganizationAssignmentV1), Reinvestment(ReinvestmentV1), CorporateAction(CorporateActionV1), OrganizationProposal(OrganizationProposalV1), RuleDefinition(RuleDefinitionV1), ManualObservation(ManualObservationV1), FxExchange(FxExchangeV1), RuleGrant(RuleGrantV1), FxRates(FxRatesV1), DisposalBasis(DisposalBasisV1), LoanPayment(LoanPaymentRecordV1), LotTransfer(LotTransferV1), SplitCorrection(SplitCorrectionV1)
});
impl AuthoritativeRecordV1 {
    /// The record's ID. An occurrence match has none of its own.
    pub fn id(&self) -> Option<RecordId> {
        use AuthoritativeRecordV1 as R;
        Some(match self {
            R::DateConversionPolicy(v) => v.id.into(),
            R::FrozenAccountingManifest(v) => v.id.into(),
            R::Dataset(v) => v.id.into(),
            R::DatasetPolicy(v) => v.id.into(),
            R::UnitCatalog(v) => v.id.into(),
            R::AccountComponent(v) => v.id.into(),
            R::AccountAlias(v) => v.id.into(),
            R::OwnershipPerimeter(v) => v.id.into(),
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
            R::OccurrenceMatch(_) => return None,
            R::Scenario(v) => v.id.into(),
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
        })
    }
    /// The record's own version, for a kind whose records are versioned.
    pub fn version(&self) -> Option<u32> {
        use AuthoritativeRecordV1 as R;
        Some(match self {
            R::DateConversionPolicy(v) => v.version,
            R::DatasetPolicy(v) => v.version,
            R::UnitCatalog(v) => v.version,
            R::OwnershipPerimeter(v) => v.version,
            R::Organization(v) => v.version,
            R::Commitment(v) => v.version,
            R::Scenario(v) => v.version,
            R::DatasetPolicyRevision(v) => v.version,
            R::OrganizationAssignment(v) => v.version,
            R::RuleDefinition(v) => v.version,
            R::RuleGrant(v) => v.version,
            R::FrozenAccountingManifest(_)
            | R::Dataset(_)
            | R::AccountComponent(_)
            | R::AccountAlias(_)
            | R::ImportReceipt(_)
            | R::ObservationVersion(_)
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
            | R::AccountCatalogRevision(_)
            | R::ActivityAdoption(_)
            | R::PendingExpiry(_)
            | R::AssociationRevision(_)
            | R::RelationshipCapture(_)
            | R::RelationshipParseRevision(_)
            | R::Security(_)
            | R::Position(_)
            | R::Trade(_)
            | R::HoldingsSnapshot(_)
            | R::Reinvestment(_)
            | R::CorporateAction(_)
            | R::OrganizationProposal(_)
            | R::ManualObservation(_)
            | R::FxExchange(_)
            | R::FxRates(_)
            | R::DisposalBasis(_)
            | R::LoanPayment(_)
            | R::LotTransfer(_)
            | R::SplitCorrection(_) => return None,
        })
    }
    /// The record's schema version, for a kind whose records state one.
    pub fn schema_version(&self) -> Option<u32> {
        use AuthoritativeRecordV1 as R;
        Some(match self {
            R::FrozenAccountingManifest(v) => v.schema_version,
            R::AddressedParseProduct(v) => v.schema_version,
            R::Decision(v) => v.schema_version,
            R::RecognitionCorrectionRevision(v) => v.schema_version,
            R::SegmentReemission(v) => v.schema_version,
            R::AccountCatalogRevision(v) => v.schema_version,
            R::ActivityAdoption(v) => v.schema_version,
            R::PendingExpiry(v) => v.schema_version,
            R::AssociationRevision(v) => v.schema_version,
            R::RelationshipCapture(v) => v.schema_version,
            R::RelationshipParseRevision(v) => v.schema_version,
            R::Security(v) => v.schema_version,
            R::Position(v) => v.schema_version,
            R::Trade(v) => v.schema_version,
            R::HoldingsSnapshot(v) => v.schema_version,
            R::OrganizationAssignment(v) => v.schema_version,
            R::Reinvestment(v) => v.schema_version,
            R::CorporateAction(v) => v.schema_version,
            R::OrganizationProposal(v) => v.schema_version,
            R::ManualObservation(v) => v.schema_version,
            R::FxExchange(v) => v.schema_version,
            R::FxRates(v) => v.schema_version,
            R::DisposalBasis(v) => v.schema_version,
            R::LoanPayment(v) => v.schema_version,
            R::LotTransfer(v) => v.schema_version,
            R::SplitCorrection(v) => v.schema_version,
            R::DateConversionPolicy(_)
            | R::Dataset(_)
            | R::DatasetPolicy(_)
            | R::UnitCatalog(_)
            | R::AccountComponent(_)
            | R::AccountAlias(_)
            | R::OwnershipPerimeter(_)
            | R::ImportReceipt(_)
            | R::ObservationVersion(_)
            | R::FinancialEvent(_)
            | R::FinancialLeg(_)
            | R::Recognition(_)
            | R::AccountingSegment(_)
            | R::ReconciliationClaim(_)
            | R::ReconciliationDisposition(_)
            | R::Organization(_)
            | R::Review(_)
            | R::Commitment(_)
            | R::OccurrenceMatch(_)
            | R::Scenario(_)
            | R::ForecastRun(_)
            | R::DatasetPolicyRevision(_)
            | R::RuleDefinition(_)
            | R::RuleGrant(_) => return None,
        })
    }
}
