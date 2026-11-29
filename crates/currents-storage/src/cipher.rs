//! C04 trusted storage construction. Host key errors never enter a file opener.
use crate::{
    Writer,
    schema::{self, SchemaAttestation},
};
use currents_accounting::AtomicStore;
use currents_cipher::{CipherPool, CipherProfileV1, DatasetKey, open_pool};
use currents_types::{EngineError, ErrorClass, SafeNextAction};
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
            creating = objects == 0;
            // Do not repair or add schema objects to an existing dataset before
            // checking it. The native foreign-schema guard still owns creation.
            if objects > 0 {
                schema::attest(pool.pool()).await?;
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
            let attestation = schema::attest(pool.pool()).await?;
            accounting.audit_history().await?;
            crate::HistoryReader::new(&pool).audit().await?;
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
                let error = schema::checked(pool.rejection(), error);
                pool.close().await;
                // A timeout while creating a new dataset leaves part of its
                // schema, and a retry would read that as damage. The file
                // held no schema when this open began, so empty it again.
                if creating && error == EngineError::unavailable() && empty(path).is_err() {
                    return Err(EngineError {
                        class: ErrorClass::StorageFailure,
                        affected_scope: vec![],
                        next_action: SafeNextAction::Recover,
                    });
                }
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
        crate::staging::stage(self.pool.pool(), bytes).await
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

/// Returns a closed dataset file to the empty state a new dataset starts from.
fn empty(path: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .set_len(0)?;
    for suffix in ["-wal", "-shm"] {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        match std::fs::remove_file(&side) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
