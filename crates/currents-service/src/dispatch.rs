//! The service's byte interface: one `RequestV1` in, one `ResponseV1` out.
use crate::{Service, admission::error};
use currents_protocol::{RequestContext, RequestV1, ResponseV1, canonical_bytes, decode};
use currents_types::errors::{EngineError, ErrorClass};
use serde_json::Value;

impl Service {
    /// Answers the `RequestV1` in `request` with the canonical bytes of a
    /// `ResponseV1`. Every refusal answers `Error`, and an answer past the
    /// message limits answers `Error` with `ResponseTooLarge`.
    pub async fn dispatch(&self, ctx: RequestContext, request: &[u8]) -> Vec<u8> {
        let response = self
            .answer(ctx, request)
            .await
            .unwrap_or_else(ResponseV1::Error);
        canonical_bytes(&response)
            .or_else(|_| canonical_bytes(&ResponseV1::Error(EngineError::too_large())))
            // The refusal is a few hundred bytes, so it always encodes.
            .unwrap_or_default()
    }

    async fn answer(&self, ctx: RequestContext, request: &[u8]) -> Result<ResponseV1, EngineError> {
        if !speaks_version_1(&decode(request)?) {
            return Err(EngineError::version());
        }
        Ok(match decode(request)? {
            RequestV1::Preview(body) => ResponseV1::Preview(self.preview(ctx, body).await?),
            RequestV1::Submit {
                body,
                authorization,
            } => ResponseV1::Result(self.submit(ctx, body, authorization).await?),
            RequestV1::Query(query) => ResponseV1::Query(self.query(ctx, query).await?),
            RequestV1::GetCommandResult {
                dataset_id,
                command_id,
                digest,
            } => {
                self.holds(dataset_id)?;
                ResponseV1::Result(self.command_result(ctx, command_id, digest).await?)
            }
            RequestV1::Cancel {
                dataset_id,
                command_id,
                digest,
            } => {
                self.holds(dataset_id)?;
                ResponseV1::Result(self.cancel(ctx, command_id, digest).await?)
            }
            RequestV1::StageEvidence(chunk) => {
                ResponseV1::Staged(self.stage_evidence(ctx, chunk).await?)
            }
            RequestV1::Directory(request) => {
                ResponseV1::Directory(self.directory(ctx, request).await?)
            }
        })
    }

    fn holds(&self, dataset: currents_types::ids::DatasetId) -> Result<(), EngineError> {
        if dataset == self.dataset() {
            Ok(())
        } else {
            Err(error(ErrorClass::Unauthorized))
        }
    }
}

/// False only when a `Preview` or `Submit` body names an integer protocol
/// version other than 1. A later version's body need not decode as version
/// 1, so this reads the version before the typed decode does.
fn speaks_version_1(request: &Value) -> bool {
    let body = match request["kind"].as_str() {
        Some("Preview") => &request["value"],
        Some("Submit") => &request["value"]["body"],
        _ => return true,
    };
    match &body["protocol_version"] {
        Value::Number(version) if version.is_i64() || version.is_u64() => {
            version.as_u64() == Some(1)
        }
        _ => true,
    }
}
