//! Exact schema-object attestation, including native indexes and triggers.
use currents_cipher::{CipherError, Rejection};
use currents_types::errors::{EngineError, ErrorClass, SafeNextAction};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};

// Generated from the reviewed native/Currents schema, not from the opened file.
const EXPECTED_SCHEMA_SHA256: &str =
    "bbadeb721ee266f07a0effe2c7f711d6763bfbcfa09a57f785188aab21462912";

pub struct SchemaAttestation {
    pub schema_sha256: String,
    pub migration_sha256: String,
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub(crate) fn failure() -> EngineError {
    EngineError {
        class: ErrorClass::IntegrityFailure,
        affected_scope: vec![],
        field: None,
        next_action: SafeNextAction::Recover,
    }
}
/// A pool timeout or a locked file never reached the data, so it is not
/// evidence of damage. Every other failure is.
pub(crate) fn cipher_failure(error: CipherError) -> EngineError {
    match error {
        CipherError::Unavailable => EngineError::unavailable(),
        CipherError::Rejected => failure(),
    }
}
/// A statement on a connection the caller already holds cannot time out on
/// the pool, so it needs no rejection check.
pub(crate) fn sql_failure(error: sqlx::Error) -> EngineError {
    cipher_failure(CipherError::of(&error))
}
/// A connection that failed its checks also ends in a pool timeout, so once a
/// pool has one, a timeout from it stays damage.
pub(crate) fn checked(rejection: &Rejection, error: EngineError) -> EngineError {
    if rejection.happened() && error == EngineError::unavailable() {
        failure()
    } else {
        error
    }
}
/// An error from a query or transaction that takes a connection from the
/// pool. A pool timeout or a lock is retryable unless a connection of this
/// pool has failed its checks.
pub(crate) fn pool_failure(rejection: &Rejection, error: sqlx::Error) -> EngineError {
    checked(rejection, sql_failure(error))
}
pub(crate) async fn attest(pool: &SqlitePool) -> Result<SchemaAttestation, EngineError> {
    let rows = sqlx::query("SELECT type, name, tbl_name, coalesce(sql,'') AS definition FROM sqlite_schema ORDER BY type, name")
        .fetch_all(pool).await.map_err(sql_failure)?;
    let mut schema = Sha256::new();
    for row in rows {
        for field in ["type", "name", "tbl_name", "definition"] {
            let value: String = row.try_get(field).map_err(|_| failure())?;
            schema.update((value.len() as u64).to_be_bytes());
            schema.update(value.as_bytes());
        }
    }
    let schema_sha256 = hex(&schema.finalize());
    if schema_sha256 != EXPECTED_SCHEMA_SHA256 {
        return Err(failure());
    }
    let mut migration = Sha256::new();
    for source in [
        include_bytes!("../migrations/0001_authority.sql").as_slice(),
        include_bytes!("../../../vendor/doubleentry/src/store/sql/write/authority.rs").as_slice(),
        include_bytes!("../../../vendor/doubleentry/src/store/sql/schema.sql").as_slice(),
        include_bytes!("../../../vendor/doubleentry/src/store/sql/schema.rs").as_slice(),
        include_bytes!("../../../vendor/doubleentry/src/store/sql/sqlite.rs").as_slice(),
        include_bytes!("../../../vendor/doubleentry/src/store/sql/triggers_sqlite.sql").as_slice(),
        include_bytes!("../../../vendor/doubleentry/src/store/sql/no_replace_sqlite.sql")
            .as_slice(),
        include_bytes!("../../../vendor/doubleentry/src/store/sql/write/currents.rs").as_slice(),
    ] {
        migration.update((source.len() as u64).to_be_bytes());
        migration.update(source);
    }
    Ok(SchemaAttestation {
        schema_sha256,
        migration_sha256: hex(&migration.finalize()),
    })
}

pub(crate) async fn initialize_authority(pool: &SqlitePool) -> Result<(), EngineError> {
    sqlx::raw_sql(include_str!("../migrations/0001_authority.sql"))
        .execute(pool)
        .await
        .map_err(sql_failure)?;
    Ok(())
}

#[cfg(test)]
mod tests;
