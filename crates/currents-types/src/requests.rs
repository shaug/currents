//! Command request payloads: an account's catalog entry, an import to publish,
//! an interpretation to adopt and a review disposition to set. Requests that
//! belong to one domain area sit in that area's module.
use crate::{
    dto,
    evidence::SourceAliasV1,
    ids::{AccountId, ComponentId, Digest, ReceiptId, RecordId, UnitId},
    ledger::{AccountClass, InterpretationV1, Lifecycle, NormalSign},
    records::ReviewDisposition,
    time::SourceValue,
};
dto!(SetAccountCatalogV1 { account_id:AccountId, component_id:ComponentId, account_class:AccountClass, unit_id:UnitId, normal_sign:NormalSign, aliases:Vec<SourceAliasV1>, lifecycle:Lifecycle, display_name:String });
dto!(PublishImportV1 { staged_batch_digest:Digest, receipt:ReceiptId, checkpoint:SourceValue<String> });
dto!(AdoptInterpretationV1 { targets:Vec<RecordId>, interpretation:InterpretationV1 });
dto!(ReviewDispositionV1 { targets:Vec<RecordId>, disposition:ReviewDisposition, reason:String });
