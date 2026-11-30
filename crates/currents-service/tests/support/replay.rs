//! Test-side replay of retained history into a witness encrypted store, as
//! recovery does, without opening a service.
use currents_storage::{EncryptedStore, EvidenceHashes, HistoryReader};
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
    let mut stream = source.stream_prefix(through).await.unwrap();
    while let Some(commit) = stream.next().await.unwrap() {
        state = replay_commit(source, &state, &commit, destination).await;
    }
    assert_eq!(state.through(), through);
    assert_eq!(
        &destination.writer().audited_prefix().await.unwrap(),
        &state.accounting().unwrap().prefix
    );
    state
}

/// Replays `commit` onto `state` and into `destination`, which holds the
/// replay of every earlier commit, and returns the next state.
pub(super) async fn replay_commit(
    source: &HistoryReader,
    state: &DomainState,
    commit: &DomainCommitV1,
    destination: &EncryptedStore,
) -> DomainState {
    let mut next = state.clone();
    currents_domain::ReplayEngine::apply(&mut next, commit).unwrap();
    next.set_accounting(
        source
            .rebuild_commit(destination, state, commit, &mut EvidenceHashes::new())
            .await
            .unwrap(),
    );
    currents_domain::recognition::RecognitionEngine::audit(&next).unwrap();
    currents_domain::associations::IdentityEngine::audit(&next).unwrap();
    next
}
