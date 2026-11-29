//! Staging cleanup runs after COMMIT, so its failure never changes a commit's
//! outcome. Leftover rows are removed when the store next opens.
use crate::{CommitControl, EncryptedStore, PreparedCommit};
use currents_accounting::AccountingAdapter;
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_types::*;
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

fn id(n: u128) -> RecordId {
    RecordId(uuid::Uuid::from_u128(n))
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

/// The empty prior state, and an import receipt for `bytes` to commit on it
/// with them as evidence.
async fn import(store: &EncryptedStore, bytes: &[u8]) -> (DomainState, PreparedCommit) {
    let tx = store
        .writer()
        .accounting
        .begin_authority(CommandId(id(1).0), None)
        .await
        .unwrap();
    let state = DomainState {
        accounting: Some(AccountingIndexV1::empty(tx.native_head())),
        ..DomainState::default()
    };
    tx.rollback().await.unwrap();
    let digest = Digest(Sha256::digest(bytes).into());
    let decision_plan = DecisionPlan {
        records: vec![AuthoritativeRecordV1::ImportReceipt(ImportReceiptV1 {
            id: id(10),
            source: SourceIdentityV1 {
                source: "synthetic".into(),
                connection_id: id(11),
                device_id: None,
            },
            adapter_version: "1".into(),
            parser_version: "1".into(),
            requested_coverage: vec![],
            reported_coverage: vec![],
            received_time: serde_json::from_str("\"2026-01-01T00:00:00Z\"").unwrap(),
            result: ImportResult::Complete,
            cursor: SourceValue::Known("cursor".into()),
            truncated: false,
            complete: true,
            contents: vec![ContentReferenceV1 {
                digest,
                byte_count: CommitSeq(bytes.len() as u64),
                media_type: "text/plain".into(),
            }],
        })],
        invalidations: vec![],
        accounting: AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Synthetic import".into(),
        }),
    };
    let prepared = PreparedCommit {
        evidence: vec![EvidenceContentV1 {
            digest,
            bytes: bytes.to_vec(),
        }],
        frozen_batch: AccountingAdapter::freeze(&decision_plan.accounting, &state).unwrap(),
        decision_plan,
        prior_head: CommitSeq(0),
        result: CommandResultV1 {
            command_id: CommandId(id(20).0),
            digest: Digest([20; 32]),
            state: CommandState::Committed,
            commit: None,
            effects: EffectsV1 {
                records: vec![],
                accounts: vec![],
                amounts: vec![],
                invalidations: vec![],
            },
            health: vec![],
        },
        decisions: vec![],
        manifest_id: id(30),
        control: Arc::new(CommitControl::default()),
    };
    (state, prepared)
}

#[tokio::test]
async fn a_failed_cleanup_after_commit_returns_the_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cleanup.db");
    let store = open(&path).await;
    let bytes = b"synthetic evidence";
    let (prior, prepared) = import(&store, bytes).await;
    fail_cleanup();
    let receipt = store
        .writer()
        .commit(&prior, prepared)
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
