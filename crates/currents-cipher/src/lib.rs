//! Private, shared SQLCipher initialization. No owner, domain or accounting dependencies.
use sqlx::{
    AssertSqlSafe, ConnectOptions, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::{
    fmt,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use zeroize::Zeroizing;

/// Host-supplied raw 256-bit secret. It is neither serializable, Debug nor Clone.
/// Clearing is best effort: this cannot erase caller copies, swap or crash memory.
/// ```compile_fail,E0277
/// let key = currents_cipher::DatasetKey::new([0; 32]);
/// println!("{key:?}");
/// ```
pub struct DatasetKey(Zeroizing<[u8; 32]>);
impl DatasetKey {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }
}

/// Host-supplied raw 256-bit archive secret and the nonsecret 16-byte ID the
/// host names it by. Like `DatasetKey`, it is neither serializable, Debug nor
/// Clone, and clearing is best effort. Only the archive opens take one:
/// ```compile_fail,E0308
/// # use currents_cipher::{CipherProfileV1, DatasetKey, open_archive_pool};
/// let key = DatasetKey::new([0; 32]);
/// let _ = open_archive_pool(std::path::Path::new("/a"), &key, CipherProfileV1, 1);
/// ```
pub struct RecoveryKey {
    id: [u8; 16],
    secret: Zeroizing<[u8; 32]>,
}
impl RecoveryKey {
    pub fn new(id: [u8; 16], bytes: [u8; 32]) -> Self {
        Self {
            id,
            secret: Zeroizing::new(bytes),
        }
    }
    pub fn id(&self) -> [u8; 16] {
        self.id
    }
}

/// The only supported profile. Public fields cannot select weaker parameters.
#[derive(Clone, Copy, Default)]
pub struct CipherProfileV1;
impl CipherProfileV1 {
    pub fn crypto_provider(self) -> Result<&'static str, CipherError> {
        if cfg!(target_os = "macos") {
            Ok("commoncrypto")
        } else if cfg!(target_os = "linux") {
            Ok("openssl")
        } else {
            Err(CipherError::Rejected)
        }
    }
}

/// Sanitized boundary error: no path, SQL, key or database error string escapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CipherError {
    /// The key, the profile or the file failed a check. Retrying cannot help.
    Rejected,
    /// The store did not finish: it ran out of time, the file was locked,
    /// the disk was full or a read or write failed. Nothing failed a check,
    /// so a later retry can succeed.
    Unavailable,
}
impl CipherError {
    /// Sorts a driver error without exposing it. A pool timeout, a lock, a
    /// full disk and an I/O error are `Unavailable`; every other error,
    /// including a corrupt page or a wrong key, stays `Rejected`. SQLCipher
    /// reports a page that fails its HMAC as an error or a corrupt page, not
    /// as an I/O error, so tampering stays `Rejected`.
    pub fn of(error: &sqlx::Error) -> Self {
        // Primary result codes: SQLITE_BUSY, SQLITE_LOCKED, SQLITE_IOERR and
        // SQLITE_FULL.
        const BUSY: i32 = 5;
        const LOCKED: i32 = 6;
        const IOERR: i32 = 10;
        const FULL: i32 = 13;
        let unavailable = match error {
            sqlx::Error::PoolTimedOut => true,
            sqlx::Error::Database(error) => error
                .code()
                .and_then(|code| code.parse::<i32>().ok())
                .is_some_and(|code| matches!(code & 0xff, BUSY | LOCKED | IOERR | FULL)),
            _ => false,
        };
        if unavailable {
            Self::Unavailable
        } else {
            Self::Rejected
        }
    }
}
impl fmt::Display for CipherError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("encrypted storage unavailable")
    }
}
impl std::error::Error for CipherError {}

/// Nonsecret connection options. Key pragmas never enter this Debug-able value.
/// Default SQLx initialization only enables FK; it does not read database schema.
pub fn connection_options(path: &Path) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .join_worker_on_drop(true)
        .disable_statement_logging()
}

type RetainedKey = Arc<Mutex<Option<DatasetKey>>>;
/// Trusted adapter plumbing only. Never a client, importer or wire API.
/// Close consumes the owner, awaits every shared connection, then clears the key.
pub struct CipherPool {
    pool: SqlitePool,
    key: RetainedKey,
    read_only: bool,
    rejection: Rejection,
}
/// Records that a connection of one pool failed its checks. SQLx retries such
/// a connection until the acquisition deadline and then reports only the
/// timeout, so a reader checks this before it calls a timeout unavailable.
#[derive(Clone, Default)]
pub struct Rejection(Arc<AtomicBool>);
impl Rejection {
    pub fn happened(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    fn record(&self) {
        self.0.store(true, Ordering::Release);
    }
}
impl CipherPool {
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }
    /// Whether any connection of this pool, at open or later, failed its
    /// checks. Every reader of the pool shares it.
    pub fn rejection(&self) -> &Rejection {
        &self.rejection
    }
    /// A writable pool empties the WAL before it closes. Connections that close
    /// at the same time can each miss SQLite's last-connection checkpoint and
    /// leave committed frames behind; any later opener, even one with a
    /// rejected key, would then copy them into the database file.
    pub async fn close(self) {
        if !self.read_only
            && let Ok(mut connection) = self.pool.acquire().await
        {
            let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(&mut *connection)
                .await;
        }
        self.pool.close().await;
        if let Ok(mut key) = self.key.lock() {
            *key = None;
        }
    }
}

/// Keys one connection. The statement is not persistent, so the statement
/// cache never holds it, and statement logging is off for every connection.
async fn apply_key(
    connection: &mut SqliteConnection,
    key: &RetainedKey,
) -> Result<(), CipherError> {
    let mut sql = Zeroizing::new(String::from("PRAGMA key = \"x'"));
    {
        use std::fmt::Write;
        let retained = key.lock().map_err(|_| CipherError::Rejected)?;
        let secret = retained.as_ref().ok_or(CipherError::Rejected)?;
        for byte in secret.0.iter() {
            write!(&mut *sql, "{byte:02x}").map_err(|_| CipherError::Rejected)?;
        }
    }
    sql.push_str("'\"");
    sqlx::query(AssertSqlSafe(sql.as_str()))
        .persistent(false)
        .execute(&mut *connection)
        .await
        .map_err(|error| CipherError::of(&error))?;
    drop(sql);
    Ok(())
}

/// How a pool's connections open their file. A dataset uses WAL. An archive
/// uses a rollback journal, so a finished archive is one file, and SQLite's
/// defensive settings, because its contents come from outside the dataset.
#[derive(Clone, Copy)]
struct Mode {
    archive: bool,
    read_only: bool,
}
impl Mode {
    const DATASET: Self = Self {
        archive: false,
        read_only: false,
    };
    const ARCHIVE: Self = Self {
        archive: true,
        read_only: false,
    };
    /// A read-only connection to the same kind of file.
    fn reader(self) -> Self {
        Self {
            read_only: true,
            ..self
        }
    }
}

async fn initialize(
    connection: &mut SqliteConnection,
    key: &RetainedKey,
    profile: CipherProfileV1,
    mode: Mode,
) -> Result<(), CipherError> {
    // SQLCipher's own log writes failure detail to stderr on Linux and to the
    // system log on macOS. Errors leave only through `CipherError`, so the
    // log stays off for the whole process.
    let log: String = sqlx::query_scalar("PRAGMA cipher_log = off")
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| CipherError::of(&error))?;
    if log != "0" {
        return Err(CipherError::Rejected);
    }
    let version: String = sqlx::query_scalar("PRAGMA cipher_version")
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| CipherError::of(&error))?;
    if version.split_whitespace().next() != Some("4.20.0") {
        return Err(CipherError::Rejected);
    }
    apply_key(connection, key).await?;
    // The connection keeps its last non-persistent statement until the next
    // one replaces it, so this one replaces the key statement at once.
    let provider: String = sqlx::query_scalar("PRAGMA cipher_provider")
        .persistent(false)
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| CipherError::of(&error))?;
    if provider.to_ascii_lowercase() != profile.crypto_provider()? {
        return Err(CipherError::Rejected);
    }

    sqlx::raw_sql("PRAGMA cipher_compatibility=4; PRAGMA cipher_page_size=4096; PRAGMA cipher_use_hmac=ON; PRAGMA cipher_hmac_algorithm=HMAC_SHA512; PRAGMA cipher_plaintext_header_size=0; PRAGMA cipher_memory_security=ON; PRAGMA temp_store=MEMORY;")
        .execute(&mut *connection).await.map_err(|error| CipherError::of(&error))?;
    // First schema access authenticates an existing file before mutable pragmas.
    let _: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_schema")
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| CipherError::of(&error))?;
    let access = match (mode.read_only, mode.archive) {
        (true, _) => "PRAGMA query_only=ON;",
        (false, false) => "PRAGMA journal_mode=WAL;",
        (false, true) => "PRAGMA journal_mode=DELETE;",
    };
    let defensive = if mode.archive {
        "PRAGMA trusted_schema=OFF; PRAGMA cell_size_check=ON;"
    } else {
        ""
    };
    sqlx::raw_sql(AssertSqlSafe(format!("{access} {defensive} PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;")))
        .execute(&mut *connection).await.map_err(|error| CipherError::of(&error))?;
    let flags: (i64, i64, i64, i64) = sqlx::query_as("SELECT foreign_keys, recursive_triggers, synchronous, temp_store FROM pragma_foreign_keys, pragma_recursive_triggers, pragma_synchronous, pragma_temp_store")
        .fetch_one(&mut *connection).await.map_err(|error| CipherError::of(&error))?;
    let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| CipherError::of(&error))?;
    if flags != (1, 1, 2, 2) || journal != if mode.archive { "delete" } else { "wal" } {
        return Err(CipherError::Rejected);
    }
    if mode.archive {
        let defensive: (i64, i64) = sqlx::query_as(
            "SELECT trusted_schema, cell_size_check FROM pragma_trusted_schema, pragma_cell_size_check",
        )
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| CipherError::of(&error))?;
        if defensive != (0, 1) {
            return Err(CipherError::Rejected);
        }
    }
    Ok(())
}

/// Every initial, lazy, expired or replacement connection passes initialization
/// before pool acquisition can return it or native code can inspect schema.
pub async fn open_pool(
    path: &Path,
    key: DatasetKey,
    profile: CipherProfileV1,
    max_connections: u32,
) -> Result<CipherPool, CipherError> {
    open_pool_mode(path, key, profile, max_connections, Mode::DATASET).await
}
/// Existing-file evidence access. SQLite enforces read-only and query-only on
/// every connection; no database creation or journal-mode mutation is requested.
pub async fn open_pool_read_only(
    path: &Path,
    key: DatasetKey,
    profile: CipherProfileV1,
    max_connections: u32,
) -> Result<CipherPool, CipherError> {
    open_pool_mode(path, key, profile, max_connections, Mode::DATASET.reader()).await
}
/// Creates or opens an archive for writing. The pool keeps its own copy of
/// the secret and clears it at close, so the caller can reuse `key`.
pub async fn open_archive_pool(
    path: &Path,
    key: &RecoveryKey,
    profile: CipherProfileV1,
    max_connections: u32,
) -> Result<CipherPool, CipherError> {
    let secret = DatasetKey(key.secret.clone());
    open_pool_mode(path, secret, profile, max_connections, Mode::ARCHIVE).await
}
/// Opens an existing archive read-only and query-only.
pub async fn open_archive_pool_read_only(
    path: &Path,
    key: &RecoveryKey,
    profile: CipherProfileV1,
    max_connections: u32,
) -> Result<CipherPool, CipherError> {
    let secret = DatasetKey(key.secret.clone());
    open_pool_mode(
        path,
        secret,
        profile,
        max_connections,
        Mode::ARCHIVE.reader(),
    )
    .await
}
async fn open_pool_mode(
    path: &Path,
    key: DatasetKey,
    profile: CipherProfileV1,
    max_connections: u32,
    mode: Mode,
) -> Result<CipherPool, CipherError> {
    let read_only = mode.read_only;
    profile.crypto_provider()?;
    if !(1..=16).contains(&max_connections) {
        return Err(CipherError::Rejected);
    }
    let key = Arc::new(Mutex::new(Some(key)));
    let opened = async {
        // A writable connection that rejects the key still checkpoints an
        // existing WAL, such as one left by a crash, when it closes last.
        // Check the key on a read-only connection first, which cannot write.
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        if !read_only
            && Path::new(&wal)
                .try_exists()
                .map_err(|_| CipherError::Rejected)?
        {
            connect(path, &key, profile, 1, mode.reader())
                .await?
                .0
                .close()
                .await;
        }
        connect(path, &key, profile, max_connections, mode).await
    }
    .await;
    match opened {
        Ok((pool, rejection)) => Ok(CipherPool {
            pool,
            key,
            read_only,
            rejection,
        }),
        Err(error) => {
            if let Ok(mut retained) = key.lock() {
                *retained = None;
            }
            Err(error)
        }
    }
}
/// Opens a pool and its first connection, or closes the pool and fails.
async fn connect(
    path: &Path,
    key: &RetainedKey,
    profile: CipherProfileV1,
    max_connections: u32,
    mode: Mode,
) -> Result<(SqlitePool, Rejection), CipherError> {
    let retained = key.clone();
    let rejection = Rejection::default();
    let seen = rejection.clone();
    let pool = SqlitePoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(2))
        .after_connect(move |connection, _| {
            let key = retained.clone();
            let seen = seen.clone();
            Box::pin(async move {
                initialize(connection, &key, profile, mode)
                    .await
                    .map_err(|error| {
                        if error == CipherError::Rejected {
                            seen.record();
                        }
                        sqlx::Error::Protocol("encrypted initialization rejected".into())
                    })
            })
        })
        .connect_lazy_with(
            connection_options(path)
                .create_if_missing(!mode.read_only)
                .read_only(mode.read_only),
        );
    match pool.acquire().await {
        Ok(connection) => {
            drop(connection);
            Ok((pool, rejection))
        }
        Err(error) => {
            pool.close().await;
            if rejection.happened() {
                Err(CipherError::Rejected)
            } else {
                Err(CipherError::of(&error))
            }
        }
    }
}

#[cfg(test)]
mod tests;
