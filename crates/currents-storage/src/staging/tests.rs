//! Staging cleanup runs after COMMIT, so its failure never changes a commit's
//! outcome. Leftover rows are removed when the store next opens.
use crate::{CommitControl, CommitFailure, EncryptedStore, PreparedCommit, UncheckedBasis};
use currents_accounting::AccountingAdapter;
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_types::{
    accounting::AccountingIndex,
    errors::ErrorClass,
    evidence::{
        ContentReferenceV1, EvidenceContent, ImportReceiptV1, ImportResult, SourceIdentityV1,
    },
    ids::{CommandId, CommitSeq, Count, Digest, Id},
    records::AuthoritativeRecordV1,
    results::{
        AccountingIntent, CommandResultV1, CommandState, DecisionPlan, EffectsV1, NoEffectV1,
    },
    state::DomainState,
    time::SourceValue,
};
use sha2::{Digest as _, Sha256};
use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;

thread_local! {
    static CLEANUP_FAILS: Cell<bool> = const { Cell::new(false) };
}
/// Whether staging cleanup on this test's thread must fail before it starts a
/// transaction.
pub(super) fn cleanup_fails() -> bool {
    CLEANUP_FAILS.with(Cell::get)
}
fn fail_cleanup() {
    CLEANUP_FAILS.with(|fails| fails.set(true));
}

fn id<T: Id>(n: u128) -> T {
    T::new(uuid::Uuid::from_u128(n)).unwrap()
}
async fn open(path: &Path) -> EncryptedStore {
    EncryptedStore::open(path, DatasetKey::new([0x64; 32]), CipherProfileV1)
        .await
        .unwrap()
}
async fn staging_rows(store: &EncryptedStore) -> (i64, i64) {
    let pool = &store.writer().pool;
    (
        sqlx::query_scalar("SELECT count(*) FROM currents_staging")
            .fetch_one(pool)
            .await
            .unwrap(),
        sqlx::query_scalar("SELECT count(*) FROM currents_staging_chunks")
            .fetch_one(pool)
            .await
            .unwrap(),
    )
}

/// The state of a store with no commits.
async fn empty_state(store: &EncryptedStore) -> DomainState {
    let tx = store
        .writer()
        .accounting
        .begin_authority(id::<CommandId>(1))
        .await
        .unwrap();
    let state = DomainState::new(AccountingIndex::empty(tx.native_head()));
    tx.rollback().await.unwrap();
    state
}
/// Import receipt `n` for `bytes`, to commit on `prior` with them as evidence.
fn import(prior: &DomainState, n: u128, bytes: &[u8]) -> PreparedCommit {
    let digest = Digest(Sha256::digest(bytes).into());
    let decision_plan = DecisionPlan {
        records: vec![AuthoritativeRecordV1::ImportReceipt(ImportReceiptV1 {
            id: id(10 * n),
            source: SourceIdentityV1 {
                source: "synthetic".into(),
                connection_id: id(10 * n + 1),
                device_id: None,
            },
            adapter_version: "1".into(),
            parser_version: "1".into(),
            requested_coverage: vec![],
            reported_coverage: vec![],
            received_time: serde_json::from_str("\"2026-01-01T00:00:00Z\"").unwrap(),
            result: ImportResult::Complete,
            cursor: SourceValue::Known("cursor".into()),
            contents: vec![ContentReferenceV1 {
                digest,
                byte_count: Count(bytes.len() as u64),
                media_type: "text/plain".into(),
            }],
        })],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Synthetic import".into(),
        }),
    };
    PreparedCommit {
        evidence: vec![EvidenceContent {
            digest,
            bytes: bytes.to_vec(),
        }],
        frozen_batch: AccountingAdapter::freeze(&decision_plan.accounting, prior).unwrap(),
        decision_plan,
        prior_head: prior.through(),
        result: CommandResultV1 {
            command_id: id::<CommandId>(100 + n),
            digest: Digest([n as u8; 32]),
            state: CommandState::Committed,
            commit: None,
            effects: EffectsV1 {
                records: vec![],
                accounts: vec![],
                amounts: vec![],
                invalidations: vec![],
            },
            health: vec![],
            rule_runs: vec![],
        },
        decisions: vec![],
        manifest_id: id(10 * n + 2),
        control: Arc::new(CommitControl::default()),
    }
}

#[tokio::test]
async fn a_failed_cleanup_after_commit_returns_the_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cleanup.db");
    let store = open(&path).await;
    let bytes = b"synthetic evidence";
    let prior = empty_state(&store).await;
    let prepared = import(&prior, 1, bytes);
    fail_cleanup();
    let receipt = store
        .writer()
        .commit(UncheckedBasis(&prior), prepared)
        .await
        .unwrap_or_else(|_| panic!("a committed import must return its receipt"));
    assert_eq!(receipt.commit, CommitSeq(1));
    let commits = store.history().read_prefix(CommitSeq(1)).await.unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].digest, receipt.domain_digest);
    let evidence_left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM currents_staging WHERE digest=?")
            .bind(Sha256::digest(bytes).as_slice())
            .fetch_one(&store.writer().pool)
            .await
            .unwrap();
    assert_eq!(
        evidence_left, 1,
        "the failed cleanup left the evidence staged"
    );
    store.close().await.unwrap();

    let store = open(&path).await;
    assert_eq!(staging_rows(&store).await, (0, 0));
    let commits = store.history().read_prefix(CommitSeq(1)).await.unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].digest, receipt.domain_digest);
    let mut content = store
        .history()
        .stream_content(CommitSeq(1), Digest(Sha256::digest(bytes).into()))
        .await
        .unwrap();
    assert_eq!(content.next().await.unwrap().as_deref(), Some(&bytes[..]));
    drop(content);
    store.close().await.unwrap();
}

#[tokio::test]
async fn cleanup_with_no_tokens_starts_no_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("empty.db")).await;
    // The control fails any cleanup that would begin a transaction.
    fail_cleanup();
    let writer = store.writer();
    super::discard(&writer.pool, &writer.rejection, &[])
        .await
        .unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn a_changed_staged_chunk_is_damage() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("changed.db")).await;
    let writer = store.writer();
    let staged = store.stage(b"synthetic evidence").await.unwrap();
    super::verify(&writer.pool, &writer.rejection, &staged)
        .await
        .unwrap();
    sqlx::query("UPDATE currents_staging_chunks SET bytes=? WHERE token=?")
        .bind(b"synthetic evidencf".as_slice())
        .bind(staged.token.as_bytes().as_slice())
        .execute(&writer.pool)
        .await
        .unwrap();
    let error = super::verify(&writer.pool, &writer.rejection, &staged)
        .await
        .expect_err("a changed chunk must fail verification");
    assert_eq!(error.class, ErrorClass::IntegrityFailure);
    store.close().await.unwrap();
}

#[tokio::test]
async fn read_staged_returns_the_staged_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("read.db")).await;
    // Three chunks, the last one short.
    let bytes: Vec<u8> = (0..2 * super::CHUNK + 37)
        .map(|i| (i % 251) as u8)
        .collect();
    let staged = store.stage(&bytes).await.unwrap();
    assert!(store.read_staged(&staged).await.unwrap() == bytes);
    store.close().await.unwrap();
}

#[tokio::test]
async fn discard_staged_removes_them() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("discard.db")).await;
    let kept = store.stage(b"synthetic kept").await.unwrap();
    let discarded = store.stage(b"synthetic discarded").await.unwrap();
    store.discard_staged(discarded).await.unwrap();
    assert_eq!(staging_rows(&store).await, (1, 1));
    assert_eq!(
        store.read_staged(&kept).await.unwrap(),
        b"synthetic kept".to_vec()
    );
    store.close().await.unwrap();
}

/// `prior` advanced by commit `seq`, as replay verifies it.
async fn advance(store: &EncryptedStore, mut prior: DomainState, seq: CommitSeq) -> DomainState {
    let commit = store
        .history()
        .read_prefix(seq)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let frozen = store.history().frozen(&prior, &commit).await.unwrap();
    frozen.advance(&mut prior, &commit).unwrap();
    prior
}

#[tokio::test]
async fn each_commit_in_a_session_leaves_staging_empty() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("session.db")).await;
    let mut prior = empty_state(&store).await;
    for n in 1..=3 {
        let bytes = format!("synthetic evidence {n}");
        let receipt = store
            .writer()
            .commit(UncheckedBasis(&prior), import(&prior, n, bytes.as_bytes()))
            .await
            .unwrap_or_else(|_| panic!("commit {n} must succeed"));
        assert_eq!(receipt.commit, CommitSeq(n as u64));
        assert_eq!(
            staging_rows(&store).await,
            (0, 0),
            "commit {n} left staging rows"
        );
        prior = advance(&store, prior, receipt.commit).await;
    }
    store.close().await.unwrap();
}

#[tokio::test]
async fn a_refused_commit_leaves_staging_empty() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("refused.db")).await;
    let prior = empty_state(&store).await;
    let first = import(&prior, 1, b"synthetic evidence 1");
    if store
        .writer()
        .commit(UncheckedBasis(&prior), first)
        .await
        .is_err()
    {
        panic!("the first commit must succeed");
    }
    // The second command still names the empty history as its prior head.
    let stale = import(&prior, 2, b"synthetic evidence 2");
    let Err(CommitFailure::DefinitelyRolledBack(_)) =
        store.writer().commit(UncheckedBasis(&prior), stale).await
    else {
        panic!("a commit on a stale head must be refused");
    };
    assert_eq!(staging_rows(&store).await, (0, 0));
    store.close().await.unwrap();
}

#[tokio::test]
async fn replay_leaves_staging_empty() {
    let dir = tempfile::tempdir().unwrap();
    let source = open(&dir.path().join("source.db")).await;
    let prior = empty_state(&source).await;
    let receipt = match source
        .writer()
        .commit(
            UncheckedBasis(&prior),
            import(&prior, 1, b"synthetic evidence"),
        )
        .await
    {
        Ok(receipt) => receipt,
        Err(_) => panic!("the source commit must succeed"),
    };
    let commit = source
        .history()
        .read_prefix(receipt.commit)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let destination = open(&dir.path().join("destination.db")).await;
    let empty = empty_state(&destination).await;
    source
        .history()
        .rebuild_commit(
            &destination,
            &empty,
            &commit,
            &mut crate::EvidenceHashes::new(),
        )
        .await
        .unwrap();
    assert_eq!(staging_rows(&destination).await, (0, 0));
    destination.close().await.unwrap();
    source.close().await.unwrap();
}
