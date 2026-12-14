//! C13 full archive container. `docs/formats/archive-v1.md` defines the file.
use crate::{HistoryReader, HistoryStream, ReplayReport, schema};
use currents_cipher::{CipherError, CipherPool, CipherProfileV1, RecoveryKey};
#[cfg(feature = "synthetic-test-fixtures")]
use currents_types::ids::RecordId;
use currents_types::{
    errors::EngineError,
    ids::{CommitSeq, Count, DatasetId, Digest},
    records::AuthoritativeRecordV1,
    results::{DomainCommitV1, NativeHead},
};
use sha2::{Digest as _, Sha256};
use sqlx::{Connection, SqliteConnection};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
};

mod load;
pub use currents_types::archive::ArchiveKindV1;

const SCHEMA: &str = include_str!("../../../schemas/archive/v1/archive.sql");
const FORMAT_VERSION: u32 = 1;
const MAX_CHUNK: u64 = 1_048_576;
const MAX_MANIFEST: i64 = 65_536;
/// The `sqlite_schema` rows SQLite adds for the primary keys of `SCHEMA`.
const AUTOINDEXES: [(&str, &str); 2] = [
    ("sqlite_autoindex_archive_blobs_1", "archive_blobs"),
    ("sqlite_autoindex_archive_chunks_1", "archive_chunks"),
];
const PAGE: u64 = 4096;
/// The size estimate's allowance for each row, beside 1/32 of its bytes.
const ROW_ALLOWANCE: u64 = 512;
/// The size estimate's allowance for the schema and manifest.
const FIXED_ALLOWANCE: u64 = 65_536;

/// The bounds of one full archive. The owner may pass larger byte or record
/// limits; `chunk_bytes` may be smaller than 1 MiB, never larger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArchiveLimits {
    pub encrypted_bytes: u64,
    pub records: u64,
    pub chunk_bytes: u64,
}
impl Default for ArchiveLimits {
    fn default() -> Self {
        Self {
            encrypted_bytes: 64 << 30,
            records: 10_000_000,
            chunk_bytes: MAX_CHUNK,
        }
    }
}

currents_types::choices!(ArchiveCipherV1 { SqlCipher4 });
currents_types::choices!(ArchiveProfileV1 { CipherProfileV1 });
currents_types::choices!(ArchiveContentV1 { Records, Evidence });
currents_types::dto!(ArchiveSetV1 {
    count: Count,
    digest: Digest
});
currents_types::dto!(ArchiveManifestV1 {
    format_version: u32,
    kind: ArchiveKindV1,
    cipher: ArchiveCipherV1,
    profile: ArchiveProfileV1,
    key_id: ArchiveKeyIdV1,
    dataset_id: Option<DatasetId>,
    cutoff: CommitSeq,
    coverage: Vec<ArchiveContentV1>,
    records: ArchiveSetV1,
    blobs: ArchiveSetV1,
    chunks: Count,
    chunk_bytes: Count,
    evidence_bytes: Count,
    definitions: ArchiveSetV1,
    references: ArchiveSetV1,
    journal_hash: Digest,
    domain_hash: Digest,
    posting_hash: Digest,
    identity_map_hash: Digest,
    native_head: NativeHead,
    native_leaf_hash: Digest
});

/// The recovery key's nonsecret ID, as 32 lowercase hex digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArchiveKeyIdV1(pub [u8; 16]);
impl serde::Serialize for ArchiveKeyIdV1 {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{:032x}", u128::from_be_bytes(self.0)))
    }
}
impl<'de> serde::Deserialize<'de> for ArchiveKeyIdV1 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text.len() != 32 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(serde::de::Error::custom("invalid key ID"));
        }
        u128::from_str_radix(&text, 16)
            .map(|id| Self(id.to_be_bytes()))
            .map_err(serde::de::Error::custom)
    }
}
impl currents_types::schema::Schema for ArchiveKeyIdV1 {
    fn schema() -> serde_json::Value {
        serde_json::json!({"type":"string","pattern":"^[0-9a-f]{32}$"})
    }
}
impl currents_types::walk::Walk for ArchiveKeyIdV1 {
    fn walk(&self, _: &mut dyn currents_types::walk::Walker) {}
}

/// What `write_full` wrote. The archive digest is the SHA-256 of the finished
/// file's bytes, which the file cannot hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerReport {
    pub encrypted_bytes: u64,
    pub records: u64,
    pub manifest: ArchiveManifestV1,
    pub archive_digest: Digest,
}

/// Test faults for `write_full_with_faults`.
#[derive(Clone, Copy, Default)]
pub struct ArchiveFaults {
    /// After this many evidence chunks, calls the function and waits forever.
    pub pause_after_chunk: Option<(u64, fn())>,
    /// Caps the archive's pages, so a write past the cap fails with `SQLITE_FULL`.
    pub max_page_count: Option<u64>,
    /// The free bytes the preflight reads in place of the filesystem's.
    pub free_bytes: Option<u64>,
    /// One item the archive leaves out. Its manifest's counts and digests
    /// cover what it holds. An omitted record that names no blob passes
    /// `open_full`'s checks, so only replay finds the gap. An omitted blob,
    /// or a blob only an omitted record names, fails its relation checks,
    /// so `write_full` refuses the archive.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub omit: Option<ArchiveOmission>,
    /// The domain hash the manifest records in place of the source's, so
    /// only replay can find the archive wrong.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub domain_hash: Option<Digest>,
}
/// Test support: one item an archive leaves out, by ID or digest.
#[cfg(feature = "synthetic-test-fixtures")]
#[derive(Clone, Copy, Debug)]
pub enum ArchiveOmission {
    Blob(Digest),
    Record(RecordId),
}
impl ArchiveFaults {
    fn keeps_record(self, record: &AuthoritativeRecordV1) -> bool {
        #[cfg(feature = "synthetic-test-fixtures")]
        if let Some(ArchiveOmission::Record(id)) = self.omit {
            return record.id() != id;
        }
        let _ = record;
        true
    }
    fn domain_hash(self, source: Digest) -> Digest {
        #[cfg(feature = "synthetic-test-fixtures")]
        if let Some(hash) = self.domain_hash {
            return hash;
        }
        source
    }
    fn keeps_blob(self, digest: &[u8]) -> bool {
        #[cfg(feature = "synthetic-test-fixtures")]
        if let Some(ArchiveOmission::Blob(omitted)) = self.omit {
            return digest != omitted.0;
        }
        let _ = digest;
        true
    }
}

/// A full archive opened read-only whose counts and digests match its manifest.
pub struct ValidatedArchiveSource {
    pool: CipherPool,
    path: PathBuf,
    manifest: ArchiveManifestV1,
    next: u64,
}
impl ValidatedArchiveSource {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn manifest(&self) -> &ArchiveManifestV1 {
        &self.manifest
    }
    /// The next record in commit order, checked against its stored digest.
    pub async fn next_record(&mut self) -> Result<Option<DomainCommitV1>, EngineError> {
        if self.next > self.manifest.cutoff.0 {
            return Ok(None);
        }
        let mut connection = self
            .pool
            .pool()
            .acquire()
            .await
            .map_err(schema::sql_failure)?;
        let (_, bytes) = read_record(&mut connection, self.next).await?;
        let commit: DomainCommitV1 =
            serde_json::from_slice(&bytes).map_err(|_| schema::failure())?;
        if canonical(&commit)? != bytes || commit.seq.0 != self.next {
            return Err(schema::failure());
        }
        self.next = self.next.saturating_add(1);
        Ok(Some(commit))
    }
    pub async fn close(self) {
        self.pool.close().await;
    }
}

pub struct ArchiveContainer;
impl ArchiveContainer {
    /// Writes the source's whole retained history to `<destination>.partial`
    /// and leaves it unpublished; `publish` gives it its final name.
    pub async fn write_full(
        source: &HistoryReader,
        destination: &Path,
        key: &RecoveryKey,
        limits: ArchiveLimits,
    ) -> Result<ContainerReport, EngineError> {
        Self::write(source, destination, key, limits, ArchiveFaults::default()).await
    }
    /// Test support: `write_full` with `faults`.
    #[cfg(feature = "synthetic-test-fixtures")]
    pub async fn write_full_with_faults(
        source: &HistoryReader,
        destination: &Path,
        key: &RecoveryKey,
        limits: ArchiveLimits,
        faults: ArchiveFaults,
    ) -> Result<ContainerReport, EngineError> {
        Self::write(source, destination, key, limits, faults).await
    }
    async fn write(
        source: &HistoryReader,
        destination: &Path,
        key: &RecoveryKey,
        limits: ArchiveLimits,
        faults: ArchiveFaults,
    ) -> Result<ContainerReport, EngineError> {
        if exists(destination)? {
            return Err(EngineError::refused("destination"));
        }
        if !(1..=MAX_CHUNK).contains(&limits.chunk_bytes) {
            return Err(EngineError::refused("chunk_bytes"));
        }
        let partial = sibling(destination, ".partial");
        remove(&partial)?;
        let report = source.audit_report().await?;
        let mut stream = source.stream_prefix(report.through).await?;
        let free = match faults.free_bytes {
            Some(free) => free,
            None => free_bytes(destination)?,
        };
        preflight(stream.transaction(), report.through.0, limits, free).await?;
        let mut export = Export {
            stream: &mut stream,
            report,
            key_id: ArchiveKeyIdV1(key.id()),
            limits,
            faults,
        };
        let written = export.create(&partial, key).await;
        if written.is_err() {
            let _ = remove(&partial);
        }
        written
    }
    /// The unpublished archive `write_full` writes for `destination`.
    pub fn partial(destination: &Path) -> PathBuf {
        sibling(destination, ".partial")
    }
    /// Removes the unpublished archive for `destination` and its rollback
    /// journal, if they exist.
    pub fn discard(destination: &Path) -> Result<(), EngineError> {
        remove(&sibling(destination, ".partial"))
    }
    /// The byte count and SHA-256 of the file at `path`.
    pub fn file_digest(path: &Path) -> Result<(u64, Digest), EngineError> {
        let mut file = std::fs::File::open(path).map_err(|_| EngineError::unavailable())?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; MAX_CHUNK as usize];
        let mut bytes = 0u64;
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|_| EngineError::unavailable())?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
            bytes = bytes.saturating_add(read as u64);
        }
        Ok((bytes, Digest(hash.finalize().into())))
    }
    /// Renames `<destination>.partial` to `destination` without replacing an
    /// existing file, then flushes the directory.
    pub fn publish(destination: &Path) -> Result<(), EngineError> {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        let partial = sibling(destination, ".partial");
        renameat_with(CWD, &partial, CWD, destination, RenameFlags::NOREPLACE).map_err(
            |error| match error {
                rustix::io::Errno::EXIST => EngineError::refused("destination"),
                _ => EngineError::unavailable(),
            },
        )?;
        std::fs::File::open(directory(destination))
            .and_then(|directory| directory.sync_all())
            .map_err(|_| EngineError::unavailable())
    }
    /// Opens the archive at `path` read-only under `key` and closes it. A
    /// file it cannot open answers `StorageFailure`, and a key SQLCipher
    /// rejects answers `InvalidReference` naming `key`. The open reads only
    /// the first page, so a damaged first page answers like a wrong key.
    pub async fn check_key(path: &Path, key: &RecoveryKey) -> Result<(), EngineError> {
        std::fs::File::open(path).map_err(|_| EngineError::unavailable())?;
        match currents_cipher::open_archive_pool_read_only(path, key, CipherProfileV1, 1).await {
            Ok(pool) => {
                pool.close().await;
                Ok(())
            }
            Err(CipherError::Rejected) => Err(EngineError::refused("key")),
            Err(CipherError::Unavailable) => Err(EngineError::unavailable()),
        }
    }
    /// The key ID that the manifest of the archive at `path` records. It
    /// opens the archive read-only with `key`'s secret, ignores `key`'s own
    /// ID, and closes the archive. A key SQLCipher rejects, or a manifest it
    /// cannot read, answers `IntegrityFailure`, as in `open_full`.
    pub async fn key_id(path: &Path, key: &RecoveryKey) -> Result<[u8; 16], EngineError> {
        let pool = currents_cipher::open_archive_pool_read_only(path, key, CipherProfileV1, 1)
            .await
            .map_err(schema::cipher_failure)?;
        let read = async {
            let mut archive = pool.pool().acquire().await.map_err(schema::sql_failure)?;
            read_manifest(&mut archive).await
        }
        .await
        .map_err(|error| schema::checked(pool.rejection(), error));
        pool.close().await;
        read.map(|(_, manifest)| manifest.key_id.0)
    }
    /// Opens an archive read-only and checks its manifest, counts and digests.
    pub async fn open_full(
        path: &Path,
        key: &RecoveryKey,
    ) -> Result<ValidatedArchiveSource, EngineError> {
        let pool = currents_cipher::open_archive_pool_read_only(path, key, CipherProfileV1, 1)
            .await
            .map_err(schema::cipher_failure)?;
        match verify(&pool, key).await {
            Ok(manifest) => Ok(ValidatedArchiveSource {
                pool,
                path: path.to_owned(),
                manifest,
                next: 1,
            }),
            Err(error) => {
                let error = schema::checked(pool.rejection(), error);
                pool.close().await;
                Err(error)
            }
        }
    }
}

/// One export: the source stream and what the manifest records.
struct Export<'a> {
    stream: &'a mut HistoryStream,
    report: ReplayReport,
    key_id: ArchiveKeyIdV1,
    limits: ArchiveLimits,
    faults: ArchiveFaults,
}
impl Export<'_> {
    /// Writes the archive, closes it, checks that nothing beside it remains,
    /// flushes it and reopens it.
    async fn create(
        &mut self,
        partial: &Path,
        key: &RecoveryKey,
    ) -> Result<ContainerReport, EngineError> {
        let pool = currents_cipher::open_archive_pool(partial, key, CipherProfileV1, 1)
            .await
            .map_err(schema::cipher_failure)?;
        let filled = self.fill(&pool).await;
        pool.close().await;
        let manifest = filled?;
        for suffix in ["-wal", "-shm", "-journal"] {
            if exists(&sibling(partial, suffix))? {
                return Err(schema::failure());
            }
        }
        (std::fs::File::open(partial).and_then(|file| file.sync_all()))
            .map_err(|_| EngineError::unavailable())?;
        let reopened = ArchiveContainer::open_full(partial, key).await?;
        let same = *reopened.manifest() == manifest;
        reopened.close().await;
        if !same {
            return Err(schema::failure());
        }
        let (encrypted_bytes, archive_digest) = ArchiveContainer::file_digest(partial)?;
        Ok(ContainerReport {
            encrypted_bytes,
            records: manifest.records.count.0,
            manifest,
            archive_digest,
        })
    }
    async fn fill(&mut self, pool: &CipherPool) -> Result<ArchiveManifestV1, EngineError> {
        let mut archive = pool.pool().acquire().await.map_err(schema::sql_failure)?;
        if let Some(pages) = self.faults.max_page_count {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "PRAGMA max_page_count={pages}"
            )))
            .execute(&mut *archive)
            .await
            .map_err(schema::sql_failure)?;
        }
        sqlx::raw_sql(SCHEMA)
            .execute(&mut *archive)
            .await
            .map_err(schema::sql_failure)?;
        let mut records = Set::new(b"records");
        let mut definitions = Set::new(b"definitions");
        let mut references = Set::new(b"references");
        let mut journal_hash = Digest::default();
        let mut tx = archive.begin().await.map_err(schema::sql_failure)?;
        while let Some(mut commit) = self.stream.next().await? {
            let faults = self.faults;
            commit.records.retain(|record| faults.keeps_record(record));
            let bytes = canonical(&commit)?;
            let digest = Sha256::digest(&bytes);
            sqlx::query("INSERT INTO archive_records(seq,digest,canonical) VALUES(?,?,?)")
                .bind(sql_seq(commit.seq.0)?)
                .bind(digest.as_slice())
                .bind(&bytes)
                .execute(&mut *tx)
                .await
                .map_err(schema::sql_failure)?;
            records.add(&digest);
            if records.count > self.limits.records {
                return Err(EngineError::refused("records"));
            }
            check_size(&mut tx, self.limits).await?;
            let seq = sql_seq(commit.seq.0)?;
            let index = self.stream.transaction();
            for (row, sql) in [
                (
                    &mut definitions,
                    "SELECT position,kind,id,version FROM currents_definitions WHERE seq=? ORDER BY position,kind,id,version",
                ),
                (
                    &mut references,
                    "SELECT position,target_kind,target_id,target_version FROM currents_references WHERE seq=? ORDER BY position,target_kind,target_id,target_version",
                ),
            ] {
                let rows: Vec<(i64, String, String, i64)> = sqlx::query_as(sql)
                    .bind(seq)
                    .fetch_all(&mut *index)
                    .await
                    .map_err(schema::sql_failure)?;
                for found in rows {
                    row.add(&canonical(&(seq, found))?);
                }
            }
            journal_hash = commit.digest;
        }
        tx.commit().await.map_err(schema::sql_failure)?;
        let (blobs, chunks, evidence_bytes) = self.copy_evidence(&mut archive).await?;
        let through = self.report.through;
        let dataset: Option<String> = sqlx::query_scalar(
            "SELECT id FROM currents_definitions WHERE kind='Dataset' AND seq<=?",
        )
        .bind(sql_seq(through.0)?)
        .fetch_optional(&mut *self.stream.transaction())
        .await
        .map_err(schema::sql_failure)?;
        let dataset_id = dataset
            .map(|id| serde_json::from_value(serde_json::Value::String(id)))
            .transpose()
            .map_err(|_| schema::failure())?;
        let manifest = ArchiveManifestV1 {
            format_version: FORMAT_VERSION,
            kind: ArchiveKindV1::Full,
            cipher: ArchiveCipherV1::SqlCipher4,
            profile: ArchiveProfileV1::CipherProfileV1,
            key_id: self.key_id,
            dataset_id,
            cutoff: through,
            coverage: vec![ArchiveContentV1::Records, ArchiveContentV1::Evidence],
            records: records.finish(),
            blobs,
            chunks: Count(chunks),
            chunk_bytes: Count(self.limits.chunk_bytes),
            evidence_bytes: Count(evidence_bytes),
            definitions: definitions.finish(),
            references: references.finish(),
            journal_hash,
            domain_hash: self.faults.domain_hash(self.report.domain_hash),
            posting_hash: self.report.posting_hash,
            identity_map_hash: self.report.identity_map_hash,
            native_head: self.report.native_head.clone(),
            native_leaf_hash: self.report.native_leaf_hash,
        };
        sqlx::query("INSERT INTO archive_manifest(slot,canonical) VALUES(0,?)")
            .bind(canonical(&manifest)?)
            .execute(&mut *archive)
            .await
            .map_err(schema::sql_failure)?;
        Ok(manifest)
    }
    /// Copies each retained evidence object in digest order, in chunks of at
    /// most `chunk_bytes`, and checks its bytes against its digest. Returns
    /// the blob set, the chunk count and the evidence bytes.
    async fn copy_evidence(
        &mut self,
        archive: &mut SqliteConnection,
    ) -> Result<(ArchiveSetV1, u64, u64), EngineError> {
        let through = sql_seq(self.report.through.0)?;
        let chunk_bytes = self.limits.chunk_bytes as usize;
        let mut blobs = Set::new(b"blobs");
        let (mut chunks, mut total) = (0u64, 0u64);
        let mut after = Vec::new();
        loop {
            let blob: Option<(Vec<u8>, i64)> = sqlx::query_as("SELECT digest,byte_count FROM currents_blobs WHERE first_seq<=? AND digest>? ORDER BY digest LIMIT 1")
                .bind(through)
                .bind(&after)
                .fetch_optional(&mut *self.stream.transaction())
                .await
                .map_err(schema::sql_failure)?;
            let Some((digest, byte_count)) = blob else {
                break;
            };
            if !self.faults.keeps_blob(&digest) {
                after = digest;
                continue;
            }
            sqlx::query("INSERT INTO archive_blobs(digest,byte_count) VALUES(?,?)")
                .bind(&digest)
                .bind(byte_count)
                .execute(&mut *archive)
                .await
                .map_err(schema::sql_failure)?;
            let mut hash = Sha256::new();
            let mut pending = Vec::new();
            let (mut source, mut written, mut read) = (0i64, 0i64, 0u64);
            loop {
                let bytes: Option<Vec<u8>> = sqlx::query_scalar(
                    "SELECT bytes FROM currents_chunks WHERE digest=? AND position=?",
                )
                .bind(&digest)
                .bind(source)
                .fetch_optional(&mut *self.stream.transaction())
                .await
                .map_err(schema::sql_failure)?;
                let done = bytes.is_none();
                if let Some(bytes) = bytes {
                    hash.update(&bytes);
                    read = read.saturating_add(bytes.len() as u64);
                    pending.extend(bytes);
                    source = source.saturating_add(1);
                }
                while pending.len() >= chunk_bytes || (done && !pending.is_empty()) {
                    let rest = pending.split_off(chunk_bytes.min(pending.len()));
                    sqlx::query("INSERT INTO archive_chunks(digest,position,bytes) VALUES(?,?,?)")
                        .bind(&digest)
                        .bind(written)
                        .bind(&pending)
                        .execute(&mut *archive)
                        .await
                        .map_err(schema::sql_failure)?;
                    pending = rest;
                    written = written.saturating_add(1);
                    chunks = chunks.saturating_add(1);
                    check_size(&mut *archive, self.limits).await?;
                    if let Some((after, signal)) = self.faults.pause_after_chunk
                        && chunks == after
                    {
                        signal();
                        std::future::pending::<()>().await;
                    }
                }
                if done {
                    break;
                }
            }
            if hash.finalize().as_slice() != digest || i64::try_from(read).ok() != Some(byte_count)
            {
                return Err(schema::failure());
            }
            blobs.add(&[digest.as_slice(), &read.to_be_bytes()].concat());
            total = total.saturating_add(read);
            after = digest;
        }
        Ok((blobs.finish(), chunks, total))
    }
}

/// Refuses an export that passes a limit or the destination's free space,
/// before any file exists. The estimate is in `docs/formats/archive-v1.md`.
async fn preflight(
    source: &mut SqliteConnection,
    through: u64,
    limits: ArchiveLimits,
    free: u64,
) -> Result<(), EngineError> {
    let (record_bytes, blobs, evidence_bytes): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT coalesce(sum(length(canonical)),0) FROM currents_commits WHERE seq<=?1),
         (SELECT count(*) FROM currents_blobs WHERE first_seq<=?1),
         (SELECT coalesce(sum(length(c.bytes)),0) FROM currents_chunks c JOIN currents_blobs b ON b.digest=c.digest WHERE b.first_seq<=?1)",
    )
    .bind(sql_seq(through)?)
    .fetch_one(&mut *source)
    .await
    .map_err(schema::sql_failure)?;
    let [record_bytes, blobs, evidence_bytes] =
        [record_bytes, blobs, evidence_bytes].map(|n| u64::try_from(n).unwrap_or(u64::MAX));
    let bytes = record_bytes.saturating_add(evidence_bytes);
    let chunks = evidence_bytes
        .checked_div(limits.chunk_bytes)
        .unwrap_or(evidence_bytes)
        .saturating_add(blobs);
    let rows = through.saturating_add(blobs).saturating_add(chunks);
    let estimate = bytes
        .saturating_add(bytes / 32)
        .saturating_add(rows.saturating_mul(ROW_ALLOWANCE))
        .saturating_add(FIXED_ALLOWANCE);
    if through > limits.records {
        return Err(EngineError::refused("records"));
    }
    if estimate > limits.encrypted_bytes {
        return Err(EngineError::refused("encrypted_bytes"));
    }
    if estimate > free {
        return Err(EngineError::unavailable());
    }
    Ok(())
}
/// Refuses an archive that has grown past `limits.encrypted_bytes`.
async fn check_size(
    archive: &mut SqliteConnection,
    limits: ArchiveLimits,
) -> Result<(), EngineError> {
    let pages: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(&mut *archive)
        .await
        .map_err(schema::sql_failure)?;
    if u64::try_from(pages)
        .unwrap_or(u64::MAX)
        .saturating_mul(PAGE)
        > limits.encrypted_bytes
    {
        return Err(EngineError::refused("encrypted_bytes"));
    }
    Ok(())
}

/// The manifest's stored bytes and the manifest they decode to, unchecked.
async fn read_manifest(
    archive: &mut SqliteConnection,
) -> Result<(Vec<u8>, ArchiveManifestV1), EngineError> {
    let bytes: Vec<u8> = sqlx::query_scalar(
        "SELECT canonical FROM archive_manifest WHERE slot=0 AND typeof(canonical)='blob' AND length(canonical)<=?",
    )
    .bind(MAX_MANIFEST)
    .fetch_optional(&mut *archive)
    .await
    .map_err(schema::sql_failure)?
    .ok_or_else(schema::failure)?;
    let manifest = serde_json::from_slice(&bytes).map_err(|_| schema::failure())?;
    Ok((bytes, manifest))
}
/// Checks the schema, the manifest, every field's size and the relations
/// between rows, all before it reads a record or chunk, then recomputes every
/// digest the manifest records.
async fn verify(pool: &CipherPool, key: &RecoveryKey) -> Result<ArchiveManifestV1, EngineError> {
    let mut archive = pool.pool().acquire().await.map_err(schema::sql_failure)?;
    check_schema(&mut archive).await?;
    let (bytes, manifest) = read_manifest(&mut archive).await?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(EngineError::version());
    }
    if canonical(&manifest)? != bytes
        || manifest.kind != ArchiveKindV1::Full
        || manifest.key_id != ArchiveKeyIdV1(key.id())
        || !(1..=MAX_CHUNK).contains(&manifest.chunk_bytes.0)
    {
        return Err(schema::failure());
    }
    check_rows(&mut archive, &manifest).await?;
    let mut records = Set::new(b"records");
    let mut named = BTreeMap::new();
    for seq in 1..=manifest.cutoff.0 {
        let (digest, bytes) = read_record(&mut archive, seq).await?;
        records.add(&digest);
        name_contents(&bytes, &mut named)?;
    }
    let mut blobs = Set::new(b"blobs");
    let mut after = Vec::new();
    while let Some((digest, byte_count)) = sqlx::query_as::<_, (Vec<u8>, i64)>(
        "SELECT digest,byte_count FROM archive_blobs WHERE digest>? ORDER BY digest LIMIT 1",
    )
    .bind(&after)
    .fetch_optional(&mut *archive)
    .await
    .map_err(schema::sql_failure)?
    {
        let size = <[u8; 32]>::try_from(digest.as_slice())
            .ok()
            .and_then(|digest| named.remove(&Digest(digest)))
            .ok_or_else(schema::failure)?;
        if size.is_some_and(|size| size != byte_count) {
            return Err(schema::failure());
        }
        let mut hash = Sha256::new();
        let mut position = 0i64;
        while let Some(bytes) = sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT bytes FROM archive_chunks WHERE digest=? AND position=?",
        )
        .bind(&digest)
        .bind(position)
        .fetch_optional(&mut *archive)
        .await
        .map_err(schema::sql_failure)?
        {
            hash.update(&bytes);
            position = position.saturating_add(1);
        }
        if hash.finalize().as_slice() != digest {
            return Err(schema::failure());
        }
        let byte_count = u64::try_from(byte_count).map_err(|_| schema::failure())?;
        blobs.add(&[digest.as_slice(), &byte_count.to_be_bytes()].concat());
        after = digest;
    }
    if !named.is_empty() || records.finish() != manifest.records || blobs.finish() != manifest.blobs
    {
        return Err(schema::failure());
    }
    Ok(manifest)
}
/// Refuses any `sqlite_schema` row that `SCHEMA` and its primary keys do not
/// create, and any such row that is missing. It reads the rows only, so no
/// trigger, view or virtual table ever runs.
async fn check_schema(archive: &mut SqliteConnection) -> Result<(), EngineError> {
    let mut expected: Vec<(String, String, String, Option<String>)> = AUTOINDEXES
        .iter()
        .map(|(name, table)| ("index".into(), (*name).into(), (*table).into(), None))
        .collect();
    let statements = SCHEMA
        .lines()
        .filter(|line| !line.starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    for statement in statements
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let name = statement
            .strip_prefix("CREATE TABLE ")
            .and_then(|rest| rest.split_whitespace().next())
            .ok_or_else(EngineError::invalid)?;
        expected.push((
            "table".into(),
            name.into(),
            name.into(),
            Some(statement.into()),
        ));
    }
    expected.sort();
    let found: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name,tbl_name,sql",
    )
    .fetch_all(&mut *archive)
    .await
    .map_err(schema::sql_failure)?;
    if found != expected {
        return Err(schema::failure());
    }
    Ok(())
}
/// Measures every field with `length()` before anything reads it, then checks
/// that the rows form the archive the manifest describes: records 1 through
/// the cutoff, each blob's chunks numbered from 0 with every chunk but the last
/// full and their sizes adding up to its byte count, no chunk without its blob,
/// and the counts the manifest records.
async fn check_rows(
    archive: &mut SqliteConnection,
    manifest: &ArchiveManifestV1,
) -> Result<(), EngineError> {
    let bounds: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM archive_manifest WHERE slot!=0)
         + (SELECT count(*) FROM archive_records WHERE typeof(digest)!='blob' OR length(digest)!=32 OR typeof(canonical)!='blob' OR length(canonical)>?1)
         + (SELECT count(*) FROM archive_blobs WHERE typeof(digest)!='blob' OR length(digest)!=32 OR typeof(byte_count)!='integer' OR byte_count NOT BETWEEN 0 AND ?2)
         + (SELECT count(*) FROM archive_chunks WHERE typeof(digest)!='blob' OR length(digest)!=32 OR typeof(position)!='integer' OR typeof(bytes)!='blob' OR length(bytes) NOT BETWEEN 1 AND ?3)",
    )
    .bind(i64::try_from(crate::history::MAX_COMMIT).map_err(|_| EngineError::invalid())?)
    .bind(i64::try_from(crate::staging::MAX_FILE).map_err(|_| EngineError::invalid())?)
    .bind(sql_seq(manifest.chunk_bytes.0)?)
    .fetch_one(&mut *archive)
    .await
    .map_err(schema::sql_failure)?;
    let broken: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM archive_chunks WHERE digest NOT IN (SELECT digest FROM archive_blobs))
         + (SELECT count(*) FROM archive_blobs b LEFT JOIN (SELECT digest, count(*) n, min(position) lo, max(position) hi, sum(length(bytes)) total FROM archive_chunks GROUP BY digest) c USING(digest)
            WHERE coalesce(c.total,0)!=b.byte_count OR c.lo!=0 OR c.hi!=c.n-1)
         + (SELECT count(*) FROM (SELECT position, length(bytes) size, max(position) OVER (PARTITION BY digest) hi FROM archive_chunks) WHERE position<hi AND size!=?1)",
    )
    .bind(sql_seq(manifest.chunk_bytes.0)?)
    .fetch_one(&mut *archive)
    .await
    .map_err(schema::sql_failure)?;
    let counts: (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM archive_records), (SELECT coalesce(min(seq),1) FROM archive_records),
         (SELECT coalesce(max(seq),0) FROM archive_records), (SELECT count(*) FROM archive_blobs),
         (SELECT count(*) FROM archive_chunks), (SELECT coalesce(sum(byte_count),0) FROM archive_blobs)",
    )
    .fetch_one(&mut *archive)
    .await
    .map_err(schema::sql_failure)?;
    // A count no SQLite row count can reach is damage too.
    let stored = |n: u64| i64::try_from(n).map_err(|_| schema::failure());
    let cutoff = stored(manifest.cutoff.0)?;
    let expected = (
        cutoff,
        1,
        cutoff,
        stored(manifest.blobs.count.0)?,
        stored(manifest.chunks.0)?,
        stored(manifest.evidence_bytes.0)?,
    );
    if bounds != 0 || broken != 0 || counts != expected {
        return Err(schema::failure());
    }
    Ok(())
}
/// Adds each blob that a record's items name, with the byte count an item
/// states for it, to `named`. Two items that state different counts for one
/// blob fail.
fn name_contents(
    bytes: &[u8],
    named: &mut BTreeMap<Digest, Option<i64>>,
) -> Result<(), EngineError> {
    let commit: DomainCommitV1 = serde_json::from_slice(bytes).map_err(|_| schema::failure())?;
    let decisions = commit
        .decisions
        .into_iter()
        .map(AuthoritativeRecordV1::Decision);
    for item in commit.records.into_iter().chain(decisions) {
        let described = crate::references::describe(&item).map_err(|_| schema::failure())?;
        for content in described.contents {
            let size = named.entry(content.digest).or_insert(content.size);
            match (*size, content.size) {
                (Some(stated), Some(also)) if stated != also => return Err(schema::failure()),
                (None, Some(also)) => *size = Some(also),
                _ => {}
            }
        }
    }
    Ok(())
}
/// Record `seq` and its stored digest, which must be the SHA-256 of its bytes.
async fn read_record(
    archive: &mut SqliteConnection,
    seq: u64,
) -> Result<(Vec<u8>, Vec<u8>), EngineError> {
    let (digest, bytes): (Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT digest,canonical FROM archive_records WHERE seq=?")
            .bind(sql_seq(seq)?)
            .fetch_optional(&mut *archive)
            .await
            .map_err(schema::sql_failure)?
            .ok_or_else(schema::failure)?;
    if Sha256::digest(&bytes).as_slice() != digest {
        return Err(schema::failure());
    }
    Ok((digest, bytes))
}

/// A count and a SHA-256 over each member's length and bytes, in order.
struct Set {
    hash: Sha256,
    count: u64,
}
impl Set {
    fn new(name: &[u8]) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"currents/archive/");
        hash.update(name);
        hash.update(b"/v1\0");
        Self { hash, count: 0 }
    }
    fn add(&mut self, member: &[u8]) {
        self.hash.update((member.len() as u64).to_be_bytes());
        self.hash.update(member);
        self.count = self.count.saturating_add(1);
    }
    fn finish(self) -> ArchiveSetV1 {
        ArchiveSetV1 {
            count: Count(self.count),
            digest: Digest(self.hash.finalize().into()),
        }
    }
}

fn canonical<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, EngineError> {
    serde_json_canonicalizer::to_vec(value).map_err(|_| EngineError::invalid())
}
fn sql_seq(n: u64) -> Result<i64, EngineError> {
    i64::try_from(n).map_err(|_| EngineError::invalid())
}
/// `path` with `suffix` added to its file name.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}
fn directory(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}
/// Whether anything, even a dangling link, has the name `path`.
fn exists(path: &Path) -> Result<bool, EngineError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(EngineError::unavailable()),
    }
}
/// Removes a stale partial archive and its rollback journal, which only an
/// interrupted export leaves.
fn remove(partial: &Path) -> Result<(), EngineError> {
    for path in [partial.to_owned(), sibling(partial, "-journal")] {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(EngineError::unavailable());
            }
            _ => {}
        }
    }
    Ok(())
}
fn free_bytes(destination: &Path) -> Result<u64, EngineError> {
    let space =
        rustix::fs::statvfs(directory(destination)).map_err(|_| EngineError::unavailable())?;
    Ok(space.f_bavail.saturating_mul(space.f_frsize))
}
