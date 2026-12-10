//! C04 trusted storage construction. Host key errors never enter a file opener.
use crate::{
    Writer,
    schema::{self, SchemaAttestation},
};
use currents_accounting::AtomicStore;
use currents_cipher::{CipherPool, CipherProfileV1, DatasetKey, open_pool};
use currents_types::errors::{EngineError, SafeNextAction};
use std::path::Path;

pub struct EncryptedStore {
    pool: CipherPool,
    writer: Writer,
    attestation: SchemaAttestation,
}
impl EncryptedStore {
    pub async fn open(
        path: &Path,
        key: DatasetKey,
        profile: CipherProfileV1,
    ) -> Result<Self, EngineError> {
        let pool = open_pool(path, key, profile, 4)
            .await
            .map_err(schema::cipher_failure)?;
        let mut creating = false;
        let initialize = async {
            let objects: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_schema")
                .fetch_one(pool.pool())
                .await
                .map_err(schema::sql_failure)?;
            // Do not repair or add schema objects to an existing dataset before
            // checking it. The native foreign-schema guard still owns creation.
            if objects > 0 {
                schema::attest(pool.pool()).await?;
            }
            creating = objects == 0;
            #[cfg(test)]
            if creating && tests::creation_fills_disk(path) {
                fill_disk(pool.pool()).await;
            }
            let accounting =
                AtomicStore::from_initialized_pool(pool.pool().clone(), objects == 0).await?;
            #[cfg(test)]
            if tests::creation_times_out(path) {
                return Err(EngineError::unavailable());
            }
            if objects == 0 {
                schema::initialize_authority(pool.pool()).await?;
            }
            // The schema is complete, so a retry after a later timeout works.
            creating = false;
            // Open reads no history. Full replay audits the native ledger
            // and every commit; a launch checks the commits after its snapshot.
            let attestation = schema::attest(pool.pool()).await?;
            crate::staging::sweep(pool.pool()).await?;
            Ok::<_, EngineError>((
                Writer::new(accounting, pool.pool().clone(), pool.rejection().clone()),
                attestation,
            ))
        }
        .await;
        match initialize {
            Ok((writer, attestation)) => Ok(Self {
                pool,
                writer,
                attestation,
            }),
            Err(error) => {
                let mut error = schema::checked(pool.rejection(), error);
                // A timeout once creation of a new dataset has begun can
                // leave part of its schema, which a retry would read as
                // damage. It is not damage, but the file must be recreated.
                if creating && error == EngineError::unavailable() {
                    error.next_action = SafeNextAction::Recover;
                }
                pool.close().await;
                Err(error)
            }
        }
    }
    /// The host may supply its Keychain result without a plaintext fallback.
    pub async fn open_with_key_result(
        path: &Path,
        key: Result<DatasetKey, EngineError>,
        profile: CipherProfileV1,
    ) -> Result<Self, EngineError> {
        Self::open(path, key?, profile).await
    }
    pub fn history(&self) -> crate::HistoryReader {
        crate::HistoryReader::new(&self.pool)
    }
    pub async fn stage(&self, bytes: &[u8]) -> Result<crate::StagedBatchHandle, EngineError> {
        crate::staging::stage(self.pool.pool(), self.pool.rejection(), bytes).await
    }
    /// The bytes `staged` holds, after the checks a commit makes.
    pub async fn read_staged(
        &self,
        staged: &crate::StagedBatchHandle,
    ) -> Result<Vec<u8>, EngineError> {
        crate::staging::read(self.pool.pool(), self.pool.rejection(), staged).await
    }
    /// Deletes the bytes `staged` holds.
    pub async fn discard_staged(
        &self,
        staged: crate::StagedBatchHandle,
    ) -> Result<(), EngineError> {
        crate::staging::discard(self.pool.pool(), self.pool.rejection(), &[staged.token]).await
    }
    pub fn writer(&self) -> &Writer {
        &self.writer
    }
    pub fn attestation(&self) -> &SchemaAttestation {
        &self.attestation
    }
    pub async fn close(self) -> Result<(), EngineError> {
        self.pool.close().await;
        Ok(())
    }
}

/// Caps every connection of the pool at the file's current page count, so
/// the next write that needs a page fails with `SQLITE_FULL`.
#[cfg(test)]
async fn fill_disk(pool: &sqlx::SqlitePool) {
    let mut held = vec![];
    while held.len() < pool.options().get_max_connections() as usize {
        held.push(pool.acquire().await.unwrap());
    }
    for connection in &mut held {
        let pages: i64 = sqlx::query_scalar("PRAGMA page_count")
            .fetch_one(&mut **connection)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA max_page_count={pages}"
        )))
        .execute(&mut **connection)
        .await
        .unwrap();
    }
}

#[cfg(test)]
mod tests;
