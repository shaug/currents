//! Reproducible schema inventory: cargo run --locked -p currents-protocol --example contracts
use currents_protocol::{
    ArchiveReportV1, CommandBodyV1, MaintenanceRequestV1, MaintenanceResponseV1, PreviewV1,
    QueryResponseV1, QueryV1, RebuildReportV1, RequestV1, ResponseV1,
};
use currents_types::{
    accounting::{AccountingBatchV1, DateConversionPolicyV1, FrozenAccountingManifestV1},
    amount::Amount,
    associations::{
        AssociationRequestV1, AssociationRevisionV1, RelationshipCaptureV1,
        RelationshipCorrectionProfileV1, RelationshipParseRevisionV1,
    },
    errors::EngineError,
    investments::{
        AccountValuationV1, AllocationV1, BasisResultV1, LotV1, ReportedValueV1, UnrealizedV1,
    },
    loans::LoanPaymentV1,
    manual::ManualPositionV1,
    organization::OrganizationChangeV1,
    queries::{AggregateV1, ExplanationV1, HistoryResponseV1},
    recognition::{
        AccountCatalogRevisionV1, ActivityAdoptionV1, ActivityRequestV1, CatalogRequestV1,
        PendingExpiryV1,
    },
    records::AuthoritativeRecordV1,
    results::{CommandResultV1, DecisionPlan, DomainCommitV1},
    schema::Schema,
    segments::SegmentReplacementV1,
    time::{ReadBasis, SourceValue, TemporalValue},
};
fn main() {
    // Each entry is its own expression, so one `json!` call does not nest a
    // macro level per entry and pass the recursion limit.
    let defs: serde_json::Map<String, serde_json::Value> = [
        ("CatalogRequestV1", CatalogRequestV1::schema()),
        ("ActivityRequestV1", ActivityRequestV1::schema()),
        (
            "AccountCatalogRevisionV1",
            AccountCatalogRevisionV1::schema(),
        ),
        ("ActivityAdoptionV1", ActivityAdoptionV1::schema()),
        ("PendingExpiryV1", PendingExpiryV1::schema()),
        ("AssociationRequestV1", AssociationRequestV1::schema()),
        ("ManualPositionV1", ManualPositionV1::schema()),
        ("LoanPaymentV1", LoanPaymentV1::schema()),
        ("SegmentReplacementV1", SegmentReplacementV1::schema()),
        ("OrganizationChangeV1", OrganizationChangeV1::schema()),
        ("AssociationRevisionV1", AssociationRevisionV1::schema()),
        ("RelationshipCaptureV1", RelationshipCaptureV1::schema()),
        (
            "RelationshipParseRevisionV1",
            RelationshipParseRevisionV1::schema(),
        ),
        (
            "RelationshipCorrectionProfileV1",
            RelationshipCorrectionProfileV1::schema(),
        ),
        ("AccountingBatchV1", AccountingBatchV1::schema()),
        (
            "FrozenAccountingManifestV1",
            FrozenAccountingManifestV1::schema(),
        ),
        ("DateConversionPolicyV1", DateConversionPolicyV1::schema()),
        ("AggregateV1", AggregateV1::schema()),
        ("HistoryResponseV1", HistoryResponseV1::schema()),
        ("ExplanationV1", ExplanationV1::schema()),
        ("RequestV1", RequestV1::schema()),
        ("ResponseV1", ResponseV1::schema()),
        ("MaintenanceRequestV1", MaintenanceRequestV1::schema()),
        ("MaintenanceResponseV1", MaintenanceResponseV1::schema()),
        ("ArchiveReportV1", ArchiveReportV1::schema()),
        ("RebuildReportV1", RebuildReportV1::schema()),
        ("Amount", Amount::schema()),
        ("TemporalValue", TemporalValue::schema()),
        ("AccountValuationV1", AccountValuationV1::schema()),
        ("AllocationV1", AllocationV1::schema()),
        ("ReportedValueV1", ReportedValueV1::schema()),
        ("LotV1", LotV1::schema()),
        ("BasisResultV1", BasisResultV1::schema()),
        ("UnrealizedV1", UnrealizedV1::schema()),
        ("SourceValue", SourceValue::<String>::schema()),
        ("ReadBasis", ReadBasis::schema()),
        ("AuthoritativeRecordV1", AuthoritativeRecordV1::schema()),
        ("DomainCommitV1", DomainCommitV1::schema()),
        ("CommandBodyV1", CommandBodyV1::schema()),
        ("CommandResultV1", CommandResultV1::schema()),
        ("PreviewV1", PreviewV1::schema()),
        ("QueryV1", QueryV1::schema()),
        ("QueryResponseV1", QueryResponseV1::schema()),
        ("DecisionPlan", DecisionPlan::schema()),
        ("EngineError", EngineError::schema()),
    ]
    .into_iter()
    .map(|(name, schema)| (name.to_owned(), schema))
    .collect();
    let schemas = serde_json::json!({
     "$schema":"https://json-schema.org/draft/2020-12/schema",
     "$id":"https://github.com/shaug/currents/schemas/v1/contracts.json",
     "$defs":defs
    });
    println!("{}", serde_json::to_string_pretty(&schemas).unwrap());
}
