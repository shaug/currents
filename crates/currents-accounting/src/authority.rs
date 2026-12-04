//! Narrow C04 authority transaction; C05 operation freezing is not implemented here.
use crate::{AtomicFailure, AtomicStore, PreparedNativeOperation, atomic::failure, cipher_failure};
use currents_cipher::CipherError;
use currents_types::{
    errors::EngineError,
    ids::{CommandId, Digest},
    results::NativeHead,
};
use doubleentry::{
    LedgerId,
    store::{CurrentsAuthorityTransaction, StoreError, StoreErrorKind},
    transparency::{Checkpoint, KeyName},
};
use sha2::{Digest as _, Sha256};

/// Checkpoint codec v1 binds the pinned native unsigned checkpoint text exactly.
pub fn verify_native_checkpoint(head: &NativeHead, text: &str) -> Result<(), EngineError> {
    if head.semantics_version != 1 {
        return Err(EngineError::version());
    }
    let checkpoint = Checkpoint::parse_text(text).map_err(|_| EngineError::invalid())?;
    let id = LedgerId::new("currents/dataset-v1").map_err(|_| EngineError::invalid())?;
    if head.semantics_version != 1
        || checkpoint.origin() != &KeyName::from(&id)
        || !checkpoint.extensions().is_empty()
        || checkpoint.text() != text
        || head.checkpoint.0 != <[u8; 32]>::from(Sha256::digest(text.as_bytes()))
    {
        return Err(EngineError::invalid());
    }
    Ok(())
}
/// Sorts a failure inside the writer transaction as every read is sorted: a
/// driver error goes through `CipherError::of`. Without one, doubleentry
/// judged the failure itself: a lock it stopped waiting for can pass on
/// retry, stored data that fails its checks is damage, and a native
/// operation it refused is the command's to correct.
fn sorted(error: StoreError) -> EngineError {
    use std::error::Error as _;
    let driver = error
        .source()
        .and_then(|source| source.downcast_ref::<sqlx::Error>());
    if let Some(driver) = driver {
        cipher_failure(CipherError::of(driver))
    } else if error.is_transient() {
        EngineError::unavailable()
    } else if matches!(error.kind(), StoreErrorKind::Integrity) {
        failure()
    } else {
        EngineError::invalid()
    }
}
/// Private trusted storage component. It exposes neither native commands nor SQL.
pub struct AuthorityTransaction<'a> {
    inner: CurrentsAuthorityTransaction<'a>,
    /// The command the transaction writes. An audit writes none.
    command: Option<CommandId>,
}
impl AtomicStore {
    pub async fn begin_authority(
        &self,
        command: CommandId,
    ) -> Result<AuthorityTransaction<'_>, AtomicFailure> {
        self.begin(Some(command)).await
    }
    /// A transaction that only reads the authority tip and native head.
    pub async fn begin_audit(&self) -> Result<AuthorityTransaction<'_>, AtomicFailure> {
        self.begin(None).await
    }
    async fn begin(
        &self,
        command: Option<CommandId>,
    ) -> Result<AuthorityTransaction<'_>, AtomicFailure> {
        self.store
            .currents_begin_authority(None)
            .await
            .map(|inner| AuthorityTransaction { inner, command })
            .map_err(|e| match command {
                Some(command) if e.may_have_applied() => AtomicFailure::Unknown(command),
                _ => AtomicFailure::RolledBack(sorted(e)),
            })
    }
}
impl AuthorityTransaction<'_> {
    pub async fn command(&mut self, command: CommandId) -> Result<Option<Vec<u8>>, EngineError> {
        self.inner
            .command(command.uuid().as_bytes())
            .await
            .map_err(sorted)
    }
    pub async fn apply_native(
        &mut self,
        operation: &PreparedNativeOperation,
    ) -> Result<(), EngineError> {
        self.inner
            .apply_native(&operation.operation)
            .await
            .map_err(sorted)
    }
    pub async fn apply_closure(
        &mut self,
        batch: &crate::PreparedNativeOperations,
        control: &crate::ClosureControl,
    ) -> Result<(), EngineError> {
        batch.validate_limits()?;
        #[cfg(feature = "synthetic-test-fixtures")]
        if control.test_fault.load(std::sync::atomic::Ordering::SeqCst) == 6 {
            // Test C04 outer transaction rollback after an actual persisted
            // reversal and before the replacement. Production grouping is
            // unchanged; this does not inject inside a native Op::Batch.
            use doubleentry::{BatchItem, store::Op};
            let [prepared] = batch.operations.as_slice() else {
                return Err(EngineError::invalid());
            };
            let Op::Batch(items) = &prepared.operation else {
                return Err(EngineError::invalid());
            };
            let [BatchItem::Record(reversal), BatchItem::Record(replacement)] = items.as_slice()
            else {
                return Err(EngineError::invalid());
            };
            if reversal.get_reverses().is_none() || replacement.get_reverses().is_some() {
                return Err(EngineError::invalid());
            }
            for (offset, item) in items.iter().enumerate() {
                control.check_cancelled()?;
                self.apply_native(&crate::PreparedNativeOperation {
                    operation: Op::Batch(vec![item.clone()]),
                })
                .await?;
                control.advance(1);
                if offset == 0 {
                    control.test_pause().await;
                }
            }
            return control.check_cancelled();
        }
        for operation in &batch.operations {
            control.check_cancelled()?;
            self.inner
                .apply_native(&operation.operation)
                .await
                .map_err(|error| {
                    #[cfg(feature = "synthetic-test-fixtures")]
                    {
                        use std::error::Error;
                        if error
                            .source()
                            .and_then(|source| source.downcast_ref::<sqlx::Error>())
                            .and_then(sqlx::Error::as_database_error)
                            .and_then(|error| error.code())
                            .is_some_and(|code| code == "13")
                        {
                            control
                                .observed_full
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                    sorted(error)
                })?;
            control.advance(match &operation.operation {
                doubleentry::store::Op::Batch(items) => items.len(),
                _ => 1,
            });
            #[cfg(feature = "synthetic-test-fixtures")]
            {
                let fault = control.test_fault.load(std::sync::atomic::Ordering::SeqCst);
                let count = control.completed_operations();
                if fault == 1 && count == 600 {
                    self.inner.test_exhaust_pages().await.map_err(sorted)?;
                }
                if (fault == 2 && count == 600) || (fault == 3 && count == 1200) {
                    control.test_pause().await;
                }
            }
        }
        control.check_cancelled()
    }
    pub fn native_head(&self) -> NativeHead {
        NativeHead {
            semantics_version: 1,
            checkpoint: Digest(Sha256::digest(self.inner.checkpoint().as_bytes()).into()),
        }
    }
    pub fn checkpoint(&self) -> &str {
        self.inner.checkpoint()
    }
    pub async fn tip(&mut self) -> Result<Option<Vec<u8>>, EngineError> {
        self.inner.tip().await.map_err(sorted)
    }
    pub async fn insert_commit(
        &mut self,
        seq: i64,
        previous: &[u8],
        digest: &[u8],
        canonical: &[u8],
        command: &[u8],
    ) -> Result<(), EngineError> {
        self.inner
            .insert_commit(seq, previous, digest, canonical, command)
            .await
            .map_err(sorted)
    }
    pub async fn insert_item(
        &mut self,
        seq: i64,
        position: i64,
        kind: &str,
        digest: &[u8],
    ) -> Result<(), EngineError> {
        self.inner
            .insert_item(seq, position, kind, digest)
            .await
            .map_err(sorted)
    }
    pub async fn insert_definition(
        &mut self,
        kind: &str,
        id: &str,
        version: i64,
        seq: i64,
        position: i64,
    ) -> Result<(), EngineError> {
        self.inner
            .insert_definition(kind, id, version, seq, position)
            .await
            .map_err(sorted)
    }
    pub async fn definition(
        &mut self,
        kind: &str,
        id: &str,
        version: Option<i64>,
    ) -> Result<Option<i64>, EngineError> {
        self.inner
            .definition(kind, id, version)
            .await
            .map_err(sorted)
    }
    /// Many `definition` lookups in one statement, answered in probe order.
    pub async fn definitions(
        &mut self,
        probes: &[(&str, &str, Option<i64>)],
    ) -> Result<Vec<Option<i64>>, EngineError> {
        self.inner.definitions(probes).await.map_err(sorted)
    }
    /// For each ID: how many of `kinds` define it at or before commit
    /// `through`, the least of those kinds and the lowest version among
    /// them, in one statement.
    pub async fn record_definitions(
        &mut self,
        ids: &[&str],
        kinds: &[&str],
        through: i64,
    ) -> Result<Vec<(i64, Option<String>, Option<i64>)>, EngineError> {
        self.inner
            .record_definitions(ids, kinds, through)
            .await
            .map_err(sorted)
    }
    pub async fn dataset_commit(
        &mut self,
        id: &str,
    ) -> Result<Option<(Vec<u8>, i64)>, EngineError> {
        self.inner.dataset_commit(id).await.map_err(sorted)
    }
    pub async fn insert_reference(
        &mut self,
        seq: i64,
        position: i64,
        kind: &str,
        id: &str,
        version: i64,
    ) -> Result<(), EngineError> {
        self.inner
            .insert_reference(seq, position, kind, id, version)
            .await
            .map_err(sorted)
    }
    pub async fn promote_content(
        &mut self,
        token: &[u8],
        digest: &[u8],
        size: i64,
        seq: i64,
    ) -> Result<(), EngineError> {
        self.inner
            .promote_content(token, digest, size, seq)
            .await
            .map_err(sorted)
    }
    pub async fn content_size(&mut self, digest: &[u8]) -> Result<Option<i64>, EngineError> {
        self.inner.content_size(digest).await.map_err(sorted)
    }
    pub async fn insert_content_reference(
        &mut self,
        seq: i64,
        position: i64,
        digest: &[u8],
    ) -> Result<(), EngineError> {
        self.inner
            .insert_content_reference(seq, position, digest)
            .await
            .map_err(sorted)
    }
    pub async fn commit_controlled(
        self,
        control: &crate::ClosureControl,
    ) -> Result<(), AtomicFailure> {
        #[cfg(feature = "synthetic-test-fixtures")]
        if control.test_fault.load(std::sync::atomic::Ordering::SeqCst) == 4 {
            control.test_pause().await;
        }
        let command = self.command;
        self.commit().await?;
        #[cfg(feature = "synthetic-test-fixtures")]
        if let (4, Some(command)) = (
            control.test_fault.load(std::sync::atomic::Ordering::SeqCst),
            command,
        ) {
            return Err(AtomicFailure::Unknown(command));
        }
        let _ = (control, command);
        Ok(())
    }
    pub async fn commit(self) -> Result<(), AtomicFailure> {
        let command = self.command;
        self.inner
            .commit()
            .await
            .map_err(|error| unfinished(command, error))
    }
    pub async fn rollback(self) -> Result<(), AtomicFailure> {
        let command = self.command;
        self.inner
            .rollback()
            .await
            .map_err(|error| unfinished(command, error))
    }
}
/// A failure to finish leaves a command's outcome unknown. An audit wrote
/// nothing, so its failure is sorted like any other.
fn unfinished(command: Option<CommandId>, error: StoreError) -> AtomicFailure {
    command.map_or_else(
        || AtomicFailure::RolledBack(sorted(error)),
        AtomicFailure::Unknown,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use currents_cipher::{CipherProfileV1, DatasetKey, open_pool};
    use doubleentry::{AccountKind, Amount, Entry, Ledger, currency::USD, date, store::Op};
    #[tokio::test]
    async fn native_head_mapping() {
        let dir = tempfile::tempdir().unwrap();
        let pool = open_pool(
            &dir.path().join("synthetic.db"),
            DatasetKey::new([0x47; 32]),
            CipherProfileV1,
            4,
        )
        .await
        .unwrap();
        let adapter = AtomicStore::from_initialized_pool(pool.pool().clone(), true)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../currents-storage/migrations/0001_authority.sql"
        ))
        .execute(pool.pool())
        .await
        .unwrap();
        let books = Ledger::<_, 18>::with_precision(
            adapter.store.clone(),
            LedgerId::new("currents/dataset-v1").unwrap(),
        )
        .await
        .unwrap();
        let command =
            CommandId::new("00000000-0000-0000-0000-000000000001".parse().unwrap()).unwrap();
        let genesis = adapter.begin_authority(command).await.unwrap();
        let empty = genesis.checkpoint().to_owned();
        verify_native_checkpoint(&genesis.native_head(), &empty).unwrap();
        genesis.rollback().await.unwrap();
        books
            .declare_currency(USD, 2, date!("0001-01-01"))
            .await
            .unwrap();
        books
            .open("Assets:Checking", AccountKind::Asset, date!("0001-01-01"))
            .await
            .unwrap();
        books
            .open(
                "Expenses:Purchase",
                AccountKind::Expense,
                date!("0001-01-01"),
            )
            .await
            .unwrap();
        books
            .define_period("all", date!("0001-01-01"), date!("9999-12-31"))
            .await
            .unwrap();
        let before = books.head().await.unwrap();
        let operation = PreparedNativeOperation {
            operation: Op::Record(Box::new(
                Entry::new("synthetic.purchase", date!("2026-01-01"))
                    .debit(
                        "Expenses:Purchase",
                        "96.00".parse::<Amount<18>>().unwrap(),
                        USD,
                    )
                    .credit(
                        "Assets:Checking",
                        "96.00".parse::<Amount<18>>().unwrap(),
                        USD,
                    ),
            )),
        };
        let mut tx = adapter.begin_authority(command).await.unwrap();
        tx.apply_native(&operation).await.unwrap();
        let text = tx.checkpoint().to_owned();
        let head = tx.native_head();
        assert_ne!(Checkpoint::parse_text(&text).unwrap().head(), before);
        assert_eq!(books.head().await.unwrap(), before);
        // The named publication and money share the same native-owned transaction.
        tx.insert_commit(
            1,
            &[0; 32],
            &[1; 32],
            b"synthetic authority",
            command.uuid().as_bytes(),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            books.head().await.unwrap(),
            Checkpoint::parse_text(&text).unwrap().head()
        );
        let no_effect = adapter.begin_authority(command).await.unwrap();
        assert_eq!(no_effect.native_head(), head);
        no_effect.rollback().await.unwrap();
        let saved: String =
            sqlx::query_scalar("SELECT checkpoint FROM currents_commits WHERE seq=1")
                .fetch_one(pool.pool())
                .await
                .unwrap();
        assert_eq!(saved, text);
        verify_native_checkpoint(&head, &saved).unwrap();
        let mut unsupported = head.clone();
        unsupported.semantics_version = 2;
        assert!(verify_native_checkpoint(&unsupported, &saved).is_err());
        let golden = serde_json::json!({"empty":empty,"monetary":text,"digest":head.checkpoint});
        assert_eq!(
            golden,
            serde_json::from_str::<serde_json::Value>(include_str!(
                "../../../fixtures/contracts/v1/native-checkpoint.json"
            ))
            .unwrap()
        );
        books.audit().await.unwrap();
        pool.close().await;
    }
}
