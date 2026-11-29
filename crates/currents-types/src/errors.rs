//! Safe typed errors: no arbitrary diagnostic string crosses this boundary.
use crate::RecordId;
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    Unauthorized,
    Locked,
    UnsupportedVersion,
    StaleBasis,
    InvalidReference,
    DuplicateRecognition,
    AllocationConflict,
    Unbalanced,
    PrecisionOrOverflow,
    IncompleteBasis,
    IntegrityFailure,
    StorageFailure,
    Canceled,
    ResultUnknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeNextAction {
    Authenticate,
    Unlock,
    Upgrade,
    RefreshBasis,
    CorrectInput,
    InspectEvidence,
    RetrySameCommand,
    Recover,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{class:?}; {next_action:?}")]
#[serde(deny_unknown_fields)]
pub struct EngineError {
    pub class: ErrorClass,
    pub affected_scope: Vec<RecordId>,
    pub next_action: SafeNextAction,
}
impl EngineError {
    pub fn invalid() -> Self {
        Self {
            class: ErrorClass::InvalidReference,
            affected_scope: vec![],
            next_action: SafeNextAction::CorrectInput,
        }
    }
    /// The store did not finish in time, for example because another
    /// connection held the file. Nothing failed a check, so a retry can work.
    pub fn unavailable() -> Self {
        Self {
            class: ErrorClass::StorageFailure,
            affected_scope: vec![],
            next_action: SafeNextAction::RetrySameCommand,
        }
    }
    pub fn precision() -> Self {
        Self {
            class: ErrorClass::PrecisionOrOverflow,
            ..Self::invalid()
        }
    }
    pub fn version() -> Self {
        Self {
            class: ErrorClass::UnsupportedVersion,
            next_action: SafeNextAction::Upgrade,
            affected_scope: vec![],
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Healthy,
    SourcePartial,
    SourceStale,
    Locked,
    ProjectionLagging,
    IntegrityFailed,
    MigrationRequired,
    RecoveryInProgress,
}

impl crate::schema::Schema for ErrorClass {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","enum":["unauthorized","locked","unsupported_version","stale_basis","invalid_reference","duplicate_recognition","allocation_conflict","unbalanced","precision_or_overflow","incomplete_basis","integrity_failure","storage_failure","canceled","result_unknown"]})
    }
}

impl crate::schema::Schema for SafeNextAction {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","enum":["authenticate","unlock","upgrade","refresh_basis","correct_input","inspect_evidence","retry_same_command","recover"]})
    }
}

impl crate::schema::Schema for EngineError {
    fn schema() -> serde_json::Value {
        serde_json::json!({
            "type":"object",
            "additionalProperties":false,
            "required":["class","affected_scope","next_action"],
            "properties":{
                "class":ErrorClass::schema(),
                "affected_scope":Vec::<RecordId>::schema(),
                "next_action":SafeNextAction::schema()
            }
        })
    }
}
