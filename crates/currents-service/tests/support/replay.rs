//! Test-side replay of retained history into a witness encrypted store, with
//! recovery's per-commit checks, without opening a service.
use currents_domain::audit_trail::AuditTrail;
use currents_service::synthetic_replay_commit;
use currents_storage::{EncryptedStore, HistoryReader};
use currents_types::{
    accounting::AccountingIndexV1, commands::DomainCommitV1, ids::CommitSeq, state::DomainState,
};

/// Replays retained history through `through` into an empty encrypted
/// destination, as recovery does, and returns the replayed state.
pub(super) async fn replay_through(
    source: &HistoryReader,
    through: CommitSeq,
    destination: &EncryptedStore,
) -> DomainState {
    let empty = destination.writer().audited_prefix().await.unwrap();
    assert_eq!(empty.through, CommitSeq(0));
    let mut state = DomainState::new(AccountingIndexV1::empty(empty.native_head));
    let mut trail = AuditTrail::verified(&state).unwrap();
    let mut stream = source.stream_prefix(through).await.unwrap();
    while let Some(commit) = stream.next().await.unwrap() {
        synthetic_replay_commit(source, &mut state, &mut trail, &commit, destination)
            .await
            .unwrap();
    }
    assert_eq!(state.through(), through);
    assert_eq!(
        &destination.writer().audited_prefix().await.unwrap(),
        &state.accounting().unwrap().prefix
    );
    state
}

/// Replays `commit` onto `state` and into `destination`, which holds the
/// replay of every earlier commit.
pub(super) async fn replay_commit(
    source: &HistoryReader,
    state: &mut DomainState,
    commit: &DomainCommitV1,
    destination: &EncryptedStore,
) {
    let mut trail = AuditTrail::verified(state).unwrap();
    synthetic_replay_commit(source, state, &mut trail, commit, destination)
        .await
        .unwrap();
}
