//! Route A of C13 verification: an archive's history copied into an empty
//! store, where `ReplayCoordinator::rebuild` reads it as it reads a dataset.
use super::ValidatedArchiveSource;
use crate::{EncryptedStore, rebuild, schema, staging::MAX_FILE};
use currents_accounting::AccountingAdapter;
use currents_types::{
    errors::EngineError,
    ids::{CommitSeq, Digest},
};

impl ValidatedArchiveSource {
    /// Appends each archived commit not yet read to the empty `destination`,
    /// with the evidence its records name and its frozen native closure, and
    /// requires each stored commit to equal the archived one. It runs no
    /// domain check; replay does. A failure leaves `destination` untrusted.
    pub async fn load_into(&mut self, destination: &EncryptedStore) -> Result<(), EngineError> {
        if destination.writer().audited_prefix().await?.through != CommitSeq(0) {
            return Err(EngineError::refused("destination"));
        }
        while let Some(commit) = self.next_record().await? {
            let mut staged = Vec::new();
            for digest in rebuild::content_digests(&commit)? {
                staged.push(destination.stage(&self.content(digest).await?).await?);
            }
            let manifest = rebuild::frozen_manifest(&commit)?;
            let instructions = self.content(manifest.instructions.digest).await?;
            let batch = AccountingAdapter::from_manifest(manifest, &instructions)?;
            let prior = CommitSeq(commit.seq.0.saturating_sub(1));
            rebuild::append_copy(destination, &commit, prior, &batch, staged).await?;
        }
        Ok(())
    }
    /// The bytes of evidence object `digest`, which the archive must hold.
    async fn content(&self, digest: Digest) -> Result<Vec<u8>, EngineError> {
        let mut archive = (self.pool.pool().acquire().await).map_err(schema::sql_failure)?;
        let size: i64 = sqlx::query_scalar("SELECT byte_count FROM archive_blobs WHERE digest=?")
            .bind(digest.0.as_slice())
            .fetch_optional(&mut *archive)
            .await
            .map_err(schema::sql_failure)?
            .ok_or_else(schema::failure)?;
        if !usize::try_from(size).is_ok_and(|size| size <= MAX_FILE) {
            return Err(schema::failure());
        }
        let chunks: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT bytes FROM archive_chunks WHERE digest=? ORDER BY position")
                .bind(digest.0.as_slice())
                .fetch_all(&mut *archive)
                .await
                .map_err(schema::sql_failure)?;
        let bytes = chunks.concat();
        if i64::try_from(bytes.len()).ok() != Some(size) {
            return Err(schema::failure());
        }
        Ok(bytes)
    }
}
