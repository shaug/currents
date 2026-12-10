//! Encrypted staging uses the same initialized database, never a plaintext file.
use currents_cipher::Rejection;
use currents_types::{errors::EngineError, ids::Digest};
use sha2::{Digest as _, Sha256};
use sqlx::{Row, SqlitePool};

pub(crate) const CHUNK: usize = 1_048_576;
pub(crate) const MAX_FILE: usize = 100 * CHUNK;
/// Opaque capability tied to one store; no path, SQL or caller-selected token.
pub struct StagedBatchHandle {
    pub(crate) token: uuid::Uuid,
    pub(crate) digest: Digest,
    pub(crate) size: usize,
}
impl StagedBatchHandle {
    pub fn digest(&self) -> Digest {
        self.digest
    }
}
pub(crate) async fn stage(
    pool: &SqlitePool,
    rejection: &Rejection,
    bytes: &[u8],
) -> Result<StagedBatchHandle, EngineError> {
    if bytes.len() > MAX_FILE {
        return Err(EngineError::invalid());
    }
    let failure = |error| crate::schema::pool_failure(rejection, error);
    let token = uuid::Uuid::new_v4();
    let digest = Digest(Sha256::digest(bytes).into());
    let mut tx = pool.begin().await.map_err(failure)?;
    sqlx::query("INSERT INTO currents_staging(token,digest,byte_count) VALUES(?,?,?)")
        .bind(token.as_bytes().as_slice())
        .bind(digest.0.as_slice())
        .bind(bytes.len() as i64)
        .execute(&mut *tx)
        .await
        .map_err(failure)?;
    for (position, chunk) in bytes.chunks(CHUNK).enumerate() {
        let hash: [u8; 32] = Sha256::digest(chunk).into();
        sqlx::query("INSERT INTO currents_staging_chunks(token,position,bytes,chunk_digest) VALUES(?,?,?,?)").bind(token.as_bytes().as_slice()).bind(position as i64).bind(chunk).bind(hash.as_slice()).execute(&mut *tx).await.map_err(failure)?;
    }
    tx.commit().await.map_err(failure)?;
    Ok(StagedBatchHandle {
        token,
        digest,
        size: bytes.len(),
    })
}
/// Check bounded chunks before they can become authoritative, including resumed files.
pub(crate) async fn verify(
    pool: &SqlitePool,
    rejection: &Rejection,
    staged: &StagedBatchHandle,
) -> Result<(), EngineError> {
    checked(pool, rejection, staged, |_| {}).await
}
/// The staged bytes, after `verify`'s checks.
pub(crate) async fn read(
    pool: &SqlitePool,
    rejection: &Rejection,
    staged: &StagedBatchHandle,
) -> Result<Vec<u8>, EngineError> {
    let mut out = Vec::with_capacity(staged.size);
    checked(pool, rejection, staged, |bytes| {
        out.extend_from_slice(bytes)
    })
    .await?;
    Ok(out)
}
/// Checks each chunk of `staged` and hands it to `keep` in order.
async fn checked(
    pool: &SqlitePool,
    rejection: &Rejection,
    staged: &StagedBatchHandle,
    mut keep: impl FnMut(&[u8]),
) -> Result<(), EngineError> {
    let failure = |error| crate::schema::pool_failure(rejection, error);
    let mut hash = Sha256::new();
    let mut length = 0usize;
    let mut index = 0i64;
    loop {
        let row = sqlx::query(
            "SELECT bytes,chunk_digest FROM currents_staging_chunks WHERE token=? AND position=?",
        )
        .bind(staged.token.as_bytes().as_slice())
        .bind(index)
        .fetch_optional(pool)
        .await
        .map_err(failure)?;
        let Some(row) = row else { break };
        let bytes: Vec<u8> = row.try_get("bytes").map_err(|_| crate::schema::failure())?;
        let digest: Vec<u8> = row
            .try_get("chunk_digest")
            .map_err(|_| crate::schema::failure())?;
        if bytes.len() > CHUNK
            || Sha256::digest(&bytes).as_slice() != digest
            || length.saturating_add(bytes.len()) > MAX_FILE
        {
            return Err(crate::schema::failure());
        }
        hash.update(&bytes);
        keep(&bytes);
        length = length.saturating_add(bytes.len());
        index = index.saturating_add(1);
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM currents_staging_chunks WHERE token=?")
            .bind(staged.token.as_bytes().as_slice())
            .fetch_one(pool)
            .await
            .map_err(failure)?;
    if count != index
        || length != staged.size
        || <[u8; 32]>::from(hash.finalize()) != staged.digest.0
    {
        return Err(crate::schema::failure());
    }
    Ok(())
}

/// Discard only tokens created by this writer operation, never another intake.
pub(crate) async fn discard(
    pool: &SqlitePool,
    rejection: &Rejection,
    tokens: &[uuid::Uuid],
) -> Result<(), EngineError> {
    if tokens.is_empty() {
        return Ok(());
    }
    #[cfg(test)]
    if tests::cleanup_fails() {
        return Err(crate::schema::failure());
    }
    let failure = |error| crate::schema::pool_failure(rejection, error);
    let mut tx = pool.begin().await.map_err(failure)?;
    for token in tokens {
        sqlx::query("DELETE FROM currents_staging_chunks WHERE token=?")
            .bind(token.as_bytes().as_slice())
            .execute(&mut *tx)
            .await
            .map_err(failure)?;
        sqlx::query("DELETE FROM currents_staging WHERE token=?")
            .bind(token.as_bytes().as_slice())
            .execute(&mut *tx)
            .await
            .map_err(failure)?;
    }
    tx.commit().await.map_err(failure)
}

/// Remove staging rows an earlier session left behind. Every handle dies with
/// the store that made it, so nothing can still publish these rows.
pub(crate) async fn sweep(pool: &SqlitePool) -> Result<(), EngineError> {
    let leftover: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM currents_staging)")
        .fetch_one(pool)
        .await
        .map_err(crate::schema::sql_failure)?;
    if !leftover {
        return Ok(());
    }
    let mut tx = pool.begin().await.map_err(crate::schema::sql_failure)?;
    sqlx::query("DELETE FROM currents_staging_chunks")
        .execute(&mut *tx)
        .await
        .map_err(crate::schema::sql_failure)?;
    sqlx::query("DELETE FROM currents_staging")
        .execute(&mut *tx)
        .await
        .map_err(crate::schema::sql_failure)?;
    tx.commit().await.map_err(crate::schema::sql_failure)
}

#[cfg(test)]
mod tests;
