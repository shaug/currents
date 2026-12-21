//! The staged import formats a client can name (C09): each format's
//! `ImportProfileV1` tag, the parser versions its parser reads and the kind
//! of values its profile holds.
use crate::dependencies::stale;
use currents_types::{
    errors::EngineError,
    evidence::ImportFormat,
    requests::{ImportFormatV1, ImportFormatsV1, ImportParametersV1},
    state::DomainState,
    time::ReadBasis,
};

/// Each staged format in `ImportProfileV1`'s order, with the tag that names
/// its profile and the kind of values that profile holds.
const FORMATS: [(ImportFormat, &str, ImportParametersV1); 5] = [
    (
        ImportFormat::SyntheticCsv,
        "SyntheticCsv",
        ImportParametersV1::Unit,
    ),
    (
        ImportFormat::SyntheticManual,
        "SyntheticManual",
        ImportParametersV1::Unit,
    ),
    (
        ImportFormat::InertText,
        "InertText",
        ImportParametersV1::Unit,
    ),
    (
        ImportFormat::SyntheticHoldings,
        "SyntheticHoldings",
        ImportParametersV1::Holdings,
    ),
    (
        ImportFormat::SyntheticRates,
        "SyntheticRates",
        ImportParametersV1::Rates,
    ),
];

pub struct ImportFormatsEngine;

impl ImportFormatsEngine {
    /// Every format a staged `PublishImport` can name, with the parser
    /// versions `ImportFormat::parser_versions` gives. A basis other than
    /// `state`'s commit is stale.
    pub fn query(state: &DomainState, basis: &ReadBasis) -> Result<ImportFormatsV1, EngineError> {
        if basis.through_commit != state.through() {
            return Err(stale());
        }
        let formats = (FORMATS.iter())
            .map(|&(format, kind, parameters)| ImportFormatV1 {
                kind: kind.to_owned(),
                parser_versions: (format.parser_versions().iter())
                    .map(|version| (*version).to_owned())
                    .collect(),
                parameters,
            })
            .collect();
        Ok(ImportFormatsV1 { formats })
    }
}
