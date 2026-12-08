//! Safe typed errors: no arbitrary diagnostic string crosses this boundary.
use crate::{
    amount::Amount,
    dto,
    ids::{Count, RecordId},
    schema::Schema,
    tagged,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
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
    ResponseTooLarge,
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
/// The field a refusal rejected: struct field names joined by dots, such as
/// `basis.quote`, from the request or record the check reads. An enum adds
/// no segment, so a tagged enum's `kind` and `value` keys do not appear.
/// Code names every field, so no caller text crosses the boundary here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldPath(Cow<'static, str>);
impl FieldPath {
    const MAX_BYTES: usize = 128;
    pub fn as_str(&self) -> &str {
        &self.0
    }
    fn valid(path: &str) -> bool {
        path.len() <= Self::MAX_BYTES
            && path.split('.').all(|name| {
                name.starts_with(|c: char| c.is_ascii_lowercase())
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            })
    }
}
impl Serialize for FieldPath {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}
impl<'de> Deserialize<'de> for FieldPath {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let path = String::deserialize(d)?;
        if Self::valid(&path) {
            Ok(Self(Cow::Owned(path)))
        } else {
            Err(serde::de::Error::custom("invalid field path"))
        }
    }
}
// How far a closure passes the native operations one atomic C05 closure may
// hold, and how far a plan passes the records one C04 commit may hold.
dto!(ClosureSizeV1 {
    operations: Count,
    limit: Count
});
dto!(CommitSizeV1 {
    records: Count,
    limit: Count
});
// What a refused preview found, when a refusal states more than its record
// scope: the residual a segment replacement leaves at its old boundary, or
// the closure or commit size that passes its limit.
tagged!(ErrorDetailV1 { Residual(Amount), TooLarge(ClosureSizeV1), TooManyRecords(CommitSizeV1) });
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{class:?}; {next_action:?}")]
#[serde(deny_unknown_fields)]
pub struct EngineError {
    pub class: ErrorClass,
    pub affected_scope: Vec<RecordId>,
    /// The field a refusal rejected, when it rejected one.
    #[serde(deserialize_with = "crate::schema::required")]
    pub field: Option<FieldPath>,
    pub next_action: SafeNextAction,
    /// What the refusal found, when it states more than its scope.
    #[serde(deserialize_with = "crate::schema::required")]
    pub detail: Option<Box<ErrorDetailV1>>,
}
impl EngineError {
    /// An error of `class` that the caller fixes by correcting its input.
    fn correct_input(class: ErrorClass) -> Self {
        Self {
            class,
            affected_scope: vec![],
            field: None,
            next_action: SafeNextAction::CorrectInput,
            detail: None,
        }
    }
    pub fn invalid() -> Self {
        Self::correct_input(ErrorClass::InvalidReference)
    }
    /// The refusal of the input in `field`: JSON field names joined by dots.
    /// [`Self::naming`] adds the record it rejected.
    pub fn refused(field: &'static str) -> Self {
        Self::correct_input(ErrorClass::InvalidReference).at(field)
    }
    /// The refusal of a message as a whole: it passes a size, depth or
    /// collection limit, repeats a key, or does not decode. It names no
    /// field, because none can be read from such a message.
    pub fn malformed() -> Self {
        Self::correct_input(ErrorClass::InvalidReference)
    }
    /// This error, naming `field`. Arithmetic takes that path from its
    /// caller, so an overflow names the value that overflowed.
    pub(crate) fn at(mut self, field: &'static str) -> Self {
        debug_assert!(FieldPath::valid(field), "field path {field:?}");
        self.field = Some(FieldPath(Cow::Borrowed(field)));
        self
    }
    /// This error, stating `detail`.
    #[must_use]
    pub fn with_detail(mut self, detail: ErrorDetailV1) -> Self {
        self.detail = Some(Box::new(detail));
        self
    }
    /// This error, with `record` added to its scope.
    #[must_use]
    pub fn naming(mut self, record: impl Into<RecordId>) -> Self {
        self.affected_scope.push(record.into());
        self
    }
    /// The work could not start in time: the store was busy, for example
    /// because another connection held the file, or unfinished commands
    /// filled the service's admission limits. Nothing failed a check, so a
    /// retry can work.
    pub fn unavailable() -> Self {
        Self {
            class: ErrorClass::StorageFailure,
            affected_scope: vec![],
            field: None,
            next_action: SafeNextAction::RetrySameCommand,
            detail: None,
        }
    }
    /// A query's or preview's answer would pass its limits: the message
    /// limits of 1 MiB or 16,384 items in one array or object, or a plan
    /// closure's 65 MiB or 65,536 items. The request itself was valid, and a
    /// narrower one can be answered.
    pub fn too_large() -> Self {
        Self::correct_input(ErrorClass::ResponseTooLarge)
    }
    pub fn precision() -> Self {
        Self::correct_input(ErrorClass::PrecisionOrOverflow)
    }
    pub fn version() -> Self {
        Self {
            class: ErrorClass::UnsupportedVersion,
            next_action: SafeNextAction::Upgrade,
            affected_scope: vec![],
            field: None,
            detail: None,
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
    ReopenRequired,
}

impl crate::schema::Schema for ErrorClass {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","enum":["unauthorized","locked","unsupported_version","stale_basis","invalid_reference","duplicate_recognition","allocation_conflict","unbalanced","precision_or_overflow","incomplete_basis","integrity_failure","storage_failure","canceled","result_unknown","response_too_large"]})
    }
}

impl crate::schema::Schema for SafeNextAction {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","enum":["authenticate","unlock","upgrade","refresh_basis","correct_input","inspect_evidence","retry_same_command","recover"]})
    }
}

impl crate::schema::Schema for FieldPath {
    fn schema() -> serde_json::Value {
        serde_json::json!({
            "type":"string",
            "pattern":"^[a-z][a-z0-9_]*(\\.[a-z][a-z0-9_]*)*$",
            "maxLength":FieldPath::MAX_BYTES
        })
    }
}

impl crate::schema::Schema for EngineError {
    fn schema() -> serde_json::Value {
        serde_json::json!({
            "type":"object",
            "additionalProperties":false,
            "required":["class","affected_scope","field","next_action","detail"],
            "properties":{
                "class":ErrorClass::schema(),
                "affected_scope":Vec::<RecordId>::schema(),
                "field":Option::<FieldPath>::schema(),
                "next_action":SafeNextAction::schema(),
                "detail":Option::<Box<ErrorDetailV1>>::schema()
            }
        })
    }
}
impl Schema for Health {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","enum":["healthy","source_partial","source_stale","locked","projection_lagging","integrity_failed","migration_required","recovery_in_progress","reopen_required"]})
    }
}
