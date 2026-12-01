use crate::{
    ImportEvidence,
    commands::{ApprovalChallenge, CommandPlan, ResultAccess},
};
use currents_storage::CommitControl;
use currents_types::{
    commands::{CommandResultV1, CommandState, EffectsV1},
    errors::{EngineError, ErrorClass, Health, SafeNextAction},
    ids::{ClientId, CommandId, Digest, GrantId},
    time::OffsetDateTime,
};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) const MAX_ADMISSIONS: usize = 1024;
pub(crate) const MAX_PREVIEWS: usize = 1024;
pub(crate) const MAX_RETAINED_BYTES: usize = 128 * 1_048_576;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Queued,
    Running,
    CommitSubmitted,
    Settled,
    Unknown,
}
pub(crate) struct Admission {
    pub digest: Digest,
    pub actor: ClientId,
    pub grant_id: GrantId,
    pub preview: currents_protocol::PreviewV1,
    pub control: Arc<CommitControl>,
    pub phase: Phase,
    pub result: Option<CommandResultV1>,
    pub retained_bytes: usize,
    /// A later admission has a larger order.
    pub order: u64,
}
impl Admission {
    pub fn phase(&self) -> Phase {
        if self.phase == Phase::Running && self.control.commit_submitted() {
            Phase::CommitSubmitted
        } else {
            self.phase
        }
    }
    /// The command settled without a commit, and no writer can change that.
    pub fn finished(&self) -> bool {
        self.phase() == Phase::Settled
    }
    pub fn access(&self) -> ResultAccess<'_> {
        ResultAccess::Admitted {
            actor: self.actor,
            grant_id: self.grant_id,
            preview: &self.preview,
        }
    }
    pub fn status(&self, id: CommandId) -> CommandResultV1 {
        if let Some(result) = &self.result {
            return result.clone();
        }
        status(
            id,
            self.digest,
            match self.phase() {
                Phase::Queued | Phase::Running | Phase::CommitSubmitted => CommandState::Pending,
                Phase::Settled => CommandState::DefinitelyNotCommitted,
                Phase::Unknown => CommandState::ResultUnknown,
            },
        )
    }
}
/// The order of an admission after every entry in `admissions`.
pub(crate) fn next_order(admissions: &BTreeMap<CommandId, Admission>) -> u64 {
    admissions
        .values()
        .map(|entry| entry.order.saturating_add(1))
        .max()
        .unwrap_or(0)
}
/// The finished entries to drop, oldest first, so that one more admission
/// retaining `bytes` fits within the entry and byte limits. Refuses when the
/// unfinished entries alone leave no room: an uncertain command is never
/// dropped.
pub(crate) fn room(
    admissions: &BTreeMap<CommandId, Admission>,
    bytes: usize,
) -> Result<Vec<CommandId>, EngineError> {
    let mut finished: Vec<_> = admissions
        .iter()
        .filter(|(_, entry)| entry.finished())
        .map(|(id, entry)| (entry.order, *id, entry.retained_bytes))
        .collect();
    finished.sort_unstable();
    let mut entries = admissions.len();
    let mut retained = admissions
        .values()
        .fold(bytes, |n, entry| n.saturating_add(entry.retained_bytes));
    let mut dropped = vec![];
    for (_, id, entry_bytes) in finished {
        if entries < MAX_ADMISSIONS && retained <= MAX_RETAINED_BYTES {
            break;
        }
        entries = entries.saturating_sub(1);
        retained = retained.saturating_sub(entry_bytes);
        dropped.push(id);
    }
    if entries >= MAX_ADMISSIONS || retained > MAX_RETAINED_BYTES {
        return Err(EngineError::invalid());
    }
    Ok(dropped)
}
pub(crate) struct PreviewEntry {
    pub challenge: ApprovalChallenge,
    pub plan: CommandPlan,
    /// The evidence a previewed `PublishImport` publishes.
    pub import: Option<ImportEvidence>,
    pub bytes: usize,
}
pub(crate) fn status(id: CommandId, digest: Digest, state: CommandState) -> CommandResultV1 {
    let uncertain = state == CommandState::ResultUnknown;
    CommandResultV1 {
        command_id: id,
        digest,
        state,
        commit: None,
        effects: EffectsV1 {
            records: vec![],
            accounts: vec![],
            amounts: vec![],
            invalidations: vec![],
        },
        health: if uncertain {
            vec![Health::RecoveryInProgress]
        } else {
            vec![]
        },
    }
}
pub(crate) fn error(class: ErrorClass) -> EngineError {
    EngineError {
        class,
        affected_scope: vec![],
        field: None,
        next_action: match class {
            ErrorClass::Unauthorized => SafeNextAction::Authenticate,
            ErrorClass::Locked => SafeNextAction::Unlock,
            ErrorClass::StaleBasis => SafeNextAction::RefreshBasis,
            ErrorClass::ResultUnknown => SafeNextAction::RetrySameCommand,
            _ => SafeNextAction::Recover,
        },
    }
}
pub(crate) fn fresh(challenge: &ApprovalChallenge, now: OffsetDateTime) -> Result<(), EngineError> {
    let elapsed = now
        .unix_timestamp_nanos()
        .checked_sub(challenge.issued_at.unix_timestamp_nanos());
    if elapsed.is_none_or(|n| !(0..300_000_000_000).contains(&n)) {
        return Err(error(ErrorClass::Unauthorized));
    }
    Ok(())
}
