//! Command request payloads: an account's catalog entry, an import to publish,
//! an interpretation to adopt and a review disposition to set, and the staged
//! import formats a client can name. Requests that belong to one domain area
//! sit in that area's module.
use crate::{
    choices, dto,
    evidence::{CoverageV1, SourceAliasV1, SourceIdentityV1},
    ids::{AccountId, ComponentId, Digest, ReceiptId, RecordId, SecurityId, UnitId},
    investments::SecuritySourceIdV1,
    ledger::{AccountClass, InterpretationV1, Lifecycle, NormalSign},
    records::ReviewDisposition,
    tagged,
    time::{RecordedInstant, SourceValue},
};
dto!(SetAccountCatalogV1 { account_id:AccountId, component_id:ComponentId, account_class:AccountClass, unit_id:UnitId, normal_sign:NormalSign, aliases:Vec<SourceAliasV1>, lifecycle:Lifecycle, display_name:String });
// `staged` names how the owner parses a staged file, whose `file` digest is
// `staged_batch_digest`. It is null when the trusted host supplies the capture.
dto!(PublishImportV1 { staged_batch_digest:Digest, receipt:ReceiptId, checkpoint:SourceValue<String>, staged:Option<StagedImportV1> });
dto!(StagedImportV1 {
    profile: ImportProfileV1,
    context: ImportContextV1
});
tagged!(ImportProfileV1 { SyntheticCsv(RowProfileV1), SyntheticManual(RowProfileV1), InertText(RowProfileV1), SyntheticHoldings(HoldingsProfileV1), SyntheticRates(RatesProfileV1) });
// A row profile's parser version and the unit its amounts are in.
dto!(RowProfileV1 {
    parser_version: String,
    unit: UnitId
});
dto!(HoldingsProfileV1 { currency:UnitId, securities:Vec<HoldingsSecurityV1> });
dto!(HoldingsSecurityV1 {
    identifier: SecuritySourceIdV1,
    security: SecurityId
});
dto!(RatesProfileV1 { currencies:Vec<UnitId> });
// The staged import formats a client can name, in `ImportProfileV1`'s order.
dto!(ImportFormatsV1 { formats:Vec<ImportFormatV1> });
// One staged import format: `kind` is the `ImportProfileV1` tag that names
// it, `parser_versions` the versions its parser reads, and `parameters` the
// kind of values its profile holds.
dto!(ImportFormatV1 { kind:String, parser_versions:Vec<String>, parameters:ImportParametersV1 });
// The values a profile holds, all of which the client supplies: `Unit` a
// parser version and one unit (`RowProfileV1`), `Holdings` a currency and
// the securities (`HoldingsProfileV1`), and `Rates` the currencies
// (`RatesProfileV1`).
choices!(ImportParametersV1 {
    Unit,
    Holdings,
    Rates
});
// The owner counts the file's rows, sets the receipt time and allocates
// each row's record IDs.
dto!(ImportContextV1 { source:SourceIdentityV1, captured_at:RecordedInstant, coverage:Vec<CoverageV1> });
dto!(AdoptInterpretationV1 { targets:Vec<RecordId>, interpretation:InterpretationV1 });
dto!(ReviewDispositionV1 { targets:Vec<RecordId>, disposition:ReviewDisposition, reason:String });
