//! C03 evidence staging: a client sends an import file in chunks, and a
//! `PublishImport` preview parses the staged file it names.
use crate::{ImportEvidence, Service, admission::error};
use currents_acquisition::{capture::BoundedEvidence, parse::FileParser};
use currents_protocol::{EvidenceChunkV1, RequestContext, StagedEvidenceV1};
use currents_storage::StagedBatchHandle;
use currents_types::{
    errors::{EngineError, ErrorClass},
    evidence::{
        HoldingsProfile, HoldingsSecurity, ImportContext, ImportFormat, ImportRowIds,
        ParserProfile, RatesProfile,
    },
    ids::{Count, Digest, Id},
    investments::SecurityV1,
    ledger::UnitDefinition,
    requests::{ImportProfileV1, PublishImportV1, RowProfileV1, StagedImportV1},
    state::DomainState,
    time::{OffsetDateTime, RecordedInstant},
};
use sha2::{Digest as _, Sha256};

/// The most bytes one staged file holds.
const MAX_FILE: u64 = currents_acquisition::capture::MAX_FILE_BYTES as u64;

/// The owner's staged files: at most one partly received file, in memory,
/// and one completed file, in the encrypted database.
#[derive(Default)]
pub(crate) struct Files {
    partial: Option<Partial>,
    complete: Option<(Digest, Count, StagedBatchHandle)>,
}
struct Partial {
    file: Digest,
    length: Count,
    bytes: Vec<u8>,
}

impl Service {
    /// Stages `chunk` of an import file and answers how many of its bytes
    /// the owner holds. Every refusal names the field at fault.
    pub async fn stage_evidence(
        &self,
        ctx: RequestContext,
        chunk: EvidenceChunkV1,
    ) -> Result<StagedEvidenceV1, EngineError> {
        self.authenticate(&ctx, None)?;
        self.host().authorize_staging(&ctx)?;
        if chunk.dataset_id != self.dataset() {
            return Err(error(ErrorClass::Unauthorized));
        }
        let EvidenceChunkV1 {
            file,
            length,
            offset,
            bytes,
            ..
        } = chunk;
        let staged = |received| Ok(StagedEvidenceV1 { file, received });
        if length.0 > MAX_FILE {
            return Err(EngineError::refused("length"));
        }
        let mut files = self.staged_files().lock().await;
        if let Some((complete, complete_length, _)) = &files.complete
            && *complete == file
            && *complete_length == length
        {
            return staged(length);
        }
        let end = offset.0.saturating_add(bytes.as_bytes().len() as u64);
        let received = match &files.partial {
            Some(partial) if partial.file == file => {
                if partial.length != length {
                    return Err(EngineError::refused("length"));
                }
                partial.bytes.len() as u64
            }
            _ => 0,
        };
        if received > 0 && end <= received {
            return staged(Count(received));
        }
        if offset.0 != received || end > length.0 {
            return Err(EngineError::refused("offset"));
        }
        let partial = match &mut files.partial {
            Some(partial) if received > 0 => partial,
            slot => slot.insert(Partial {
                file,
                length,
                bytes: vec![],
            }),
        };
        partial.bytes.extend_from_slice(bytes.as_bytes());
        if end < length.0 {
            return staged(Count(end));
        }
        let Some(Partial { bytes, .. }) = files.partial.take() else {
            return Err(error(ErrorClass::IntegrityFailure));
        };
        if Digest(Sha256::digest(&bytes).into()) != file {
            return Err(EngineError::refused("file"));
        }
        let store = self.store().await;
        let store = store.as_ref().ok_or_else(|| error(ErrorClass::Locked))?;
        let handle = store.stage(&bytes).await?;
        if let Some((_, _, earlier)) = files.complete.replace((file, length, handle)) {
            store.discard_staged(earlier).await?;
        }
        staged(length)
    }

    /// The evidence of the completed staged file `request` names, parsed as
    /// `staged` says, with record IDs allocated now for each row the
    /// profile's parser counts in the file.
    pub(crate) async fn staged_evidence(
        &self,
        request: &PublishImportV1,
        staged: &StagedImportV1,
        now: OffsetDateTime,
    ) -> Result<ImportEvidence, EngineError> {
        let files = self.staged_files().lock().await;
        let Some((file, _, handle)) = files
            .complete
            .as_ref()
            .filter(|(file, _, _)| *file == request.staged_batch_digest)
        else {
            return Err(EngineError::refused("staged_batch_digest"));
        };
        let profile = self
            .with_verified_projection(|v| Profile::resolve(&v.state, &staged.profile))
            .await??;
        let bytes = {
            let store = self.store().await;
            let store = store.as_ref().ok_or_else(|| error(ErrorClass::Locked))?;
            store.read_staged(handle).await?
        };
        let rows = FileParser::count(&bytes, profile.format())?;
        let context = ImportContext {
            receipt_id: request.receipt,
            source: staged.context.source.clone(),
            captured_at: staged.context.captured_at.clone(),
            received_at: RecordedInstant(now),
            coverage: staged.context.coverage.clone(),
            row_ids: (0..rows)
                .map(|_| {
                    Ok(ImportRowIds {
                        observation: fresh()?,
                        product: fresh()?,
                        facet: fresh()?,
                    })
                })
                .collect::<Result<_, EngineError>>()?,
        };
        let name: String = file.0.iter().map(|b| format!("{b:02x}")).collect();
        let input = BoundedEvidence::new(&name, bytes, context)?;
        let capture = match profile {
            Profile::Rows(profile) => FileParser::parse(input, profile),
            Profile::Holdings(profile) => FileParser::parse_holdings(input, profile),
            Profile::Rates(profile) => FileParser::parse_rates(input, profile),
        }?;
        ImportEvidence::staged(capture, *file, staged.clone())
    }
}

/// A random ID of kind `T`.
fn fresh<T: Id>() -> Result<T, EngineError> {
    T::new(uuid::Uuid::new_v4()).ok_or_else(EngineError::unavailable)
}

/// The in-process parser profile a wire profile names.
enum Profile {
    Rows(ParserProfile),
    Holdings(HoldingsProfile),
    Rates(RatesProfile),
}
impl Profile {
    /// The format whose rows this profile's parser reads.
    fn format(&self) -> ImportFormat {
        match self {
            Self::Rows(profile) => profile.format,
            Self::Holdings(_) => ImportFormat::SyntheticHoldings,
            Self::Rates(_) => ImportFormat::SyntheticRates,
        }
    }
    /// Resolves each unit and security `profile` names in `state`, or
    /// refuses naming `profile`.
    fn resolve(state: &DomainState, profile: &ImportProfileV1) -> Result<Self, EngineError> {
        let unit = |id| {
            currents_domain::catalog::unit(state, id).map_err(|_| EngineError::refused("profile"))
        };
        let rows = |format, profile: &RowProfileV1| {
            Ok(Self::Rows(ParserProfile {
                format,
                parser_version: profile.parser_version.clone(),
                unit: unit(profile.unit)?,
            }))
        };
        match profile {
            ImportProfileV1::SyntheticCsv(p) => rows(ImportFormat::SyntheticCsv, p),
            ImportProfileV1::SyntheticManual(p) => rows(ImportFormat::SyntheticManual, p),
            ImportProfileV1::InertText(p) => rows(ImportFormat::InertText, p),
            ImportProfileV1::SyntheticHoldings(p) => Ok(Self::Holdings(HoldingsProfile {
                parser_version: "1".into(),
                currency: unit(p.currency)?,
                securities: (p.securities.iter())
                    .map(|s| {
                        let declared: &SecurityV1 = state
                            .records()
                            .current(s.security)
                            .ok_or_else(|| EngineError::refused("profile"))?;
                        Ok(HoldingsSecurity {
                            identifier: s.identifier.clone(),
                            security: s.security,
                            unit: unit(declared.unit_id)?,
                        })
                    })
                    .collect::<Result<_, EngineError>>()?,
                snapshot: fresh()?,
            })),
            ImportProfileV1::SyntheticRates(p) => Ok(Self::Rates(RatesProfile {
                parser_version: "1".into(),
                currencies: (p.currencies.iter())
                    .map(|id| unit(*id))
                    .collect::<Result<Vec<UnitDefinition>, _>>()?,
                rates: fresh()?,
            })),
        }
    }
}
