//! Private C03 service. Production signed-host and domain semantics remain gated.
mod admission;
mod commands;
mod dispatch;
mod service;
mod staging;
pub use commands::{ApprovalChallenge, CommandPlan, CommandPlanner, HostGrants, ResultAccess};
pub use service::{Service, ServiceProfile};

#[cfg(test)]
use crate as service_api;
// Shared synthetic helpers are public only in the unit-test harness.
#[cfg(test)]
#[path = "../tests/support/lifecycle.rs"]
pub mod test_support;

mod replay;
pub use replay::ReplayCoordinator;
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub use replay::synthetic_replay_commit;

mod import;
pub use import::ImportEvidence;

mod forecast_inputs;
mod planner;
pub use planner::DomainPlanner;

mod correction_preflight;
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub use correction_preflight::synthetic_commit_verified_correction;
pub use correction_preflight::verify_correction_preflight;

mod segment_preflight;
#[cfg(feature = "synthetic-test-fixtures")]
#[doc(hidden)]
pub use segment_preflight::synthetic_commit_verified_segment;
pub use segment_preflight::verify_segment_preflight;

mod snapshot;
mod verified_prefix;
pub use snapshot::{PROJECTOR_VERSION, SCHEMA_VERSION, SnapshotV1};

mod archive;
pub use archive::{ArchiveCoordinator, ArchiveReport, VerifiedFullArchive};

mod lifecycle;
pub use lifecycle::{ActivationReport, DeletionReport, GenerationCoordinator, StagedGeneration};

mod backup;
pub use backup::BackupCoordinator;

mod owner;
pub use owner::{OpenMode, OwnerDataset, OwnerOpenV1, SystemClock};

mod lock;
pub use lock::{
    HostAction, HostSchedule, INACTIVITY_LOCK, REPLAY_CHECK_IDLE, REPLAY_CHECK_INTERVAL,
    ScheduleInputs,
};
