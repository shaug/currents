//! The host's timer rules. The host asks `HostSchedule::next` on a timer
//! with durations it measures on a monotonic clock, and acts on the answer:
//! it calls `Service::close` to lock and sends `Rebuild` to start the replay
//! check. `docs/technical-design.md` section 11 states the rules.
use std::time::Duration;

/// Client inactivity that locks the dataset.
pub const INACTIVITY_LOCK: Duration = Duration::from_secs(15 * 60);
/// Client inactivity after which a due replay check may start.
pub const REPLAY_CHECK_IDLE: Duration = Duration::from_secs(60);
/// Time from the last completed replay check until the next falls due.
pub const REPLAY_CHECK_INTERVAL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// What the host knows when its timer fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleInputs {
    pub unlocked: bool,
    /// Time since the last client request. The host's own maintenance is
    /// not a client request.
    pub idle: Duration,
    /// Time since the last completed replay check, or `None` when none is
    /// recorded.
    pub since_replay_check: Option<Duration>,
    pub replay_check_running: bool,
}

/// What the host does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAction {
    Wait,
    /// Close the service. A lock cancels a running replay check, which
    /// stays due.
    Lock,
    StartReplayCheck,
}

/// The rule the host's timer follows.
#[derive(Clone, Copy, Debug)]
pub struct HostSchedule;
impl HostSchedule {
    /// A locked dataset waits. An unlocked one locks after
    /// `INACTIVITY_LOCK` idle, even while a check runs. Otherwise it starts
    /// a replay check after `REPLAY_CHECK_IDLE` idle when none runs and none
    /// completed within `REPLAY_CHECK_INTERVAL`.
    pub fn next(inputs: &ScheduleInputs) -> HostAction {
        if !inputs.unlocked {
            return HostAction::Wait;
        }
        if inputs.idle >= INACTIVITY_LOCK {
            return HostAction::Lock;
        }
        let due = inputs
            .since_replay_check
            .is_none_or(|since| since >= REPLAY_CHECK_INTERVAL);
        if !inputs.replay_check_running && inputs.idle >= REPLAY_CHECK_IDLE && due {
            return HostAction::StartReplayCheck;
        }
        HostAction::Wait
    }
}
