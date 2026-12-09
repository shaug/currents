//! Private native composition adapter. CUR-009 supplies frozen operation construction.
use currents_cipher::CipherError;
use currents_types::{
    errors::{EngineError, ErrorClass, SafeNextAction},
    ids::CommandId,
};
use doubleentry::store::{Op, SqlStore, Sqlite, StoreError, StoreErrorKind};

/// Opaque prepared native input; no public raw native constructor or import decoder.
/// Frozen C05 construction belongs to CUR-009, not this storage seam.
pub struct PreparedNativeOperation {
    pub(crate) operation: Op<18>,
}

/// The one native store used by the private writer. Encrypted construction belongs
/// to CUR-006; intentionally no plaintext application opener is exported here.
pub struct AtomicStore {
    pub(crate) store: SqlStore<Sqlite, 18>,
}

/// Sanitized failure classification, independent of SQL/native diagnostic strings.
#[derive(Debug)]
pub enum AtomicFailure {
    RolledBack(EngineError),
    Unknown(CommandId),
}
/// Stored data that fails a check: retrying cannot help.
pub(crate) fn failure() -> EngineError {
    EngineError {
        class: ErrorClass::IntegrityFailure,
        affected_scope: vec![],
        field: None,
        next_action: SafeNextAction::Recover,
        detail: None,
    }
}
/// How the store reports a driver error. A pool timeout, a lock, a full
/// disk or an I/O error never showed the data to be damaged, so a retry can
/// work. Every other failure is damage.
pub fn cipher_failure(error: CipherError) -> EngineError {
    match error {
        CipherError::Unavailable => EngineError::unavailable(),
        CipherError::Rejected => failure(),
    }
}
/// Sorts a native failure, inside the writer transaction or while a dataset
/// opens. The first rule that matches wins:
/// 1. a driver error anywhere in the source chain goes through
///    `CipherError::of`;
/// 2. a failure doubleentry marks transient, such as a lock it stopped
///    waiting for, can pass on retry;
/// 3. stored data that fails its checks is damage;
/// 4. anything else, such as a native operation doubleentry refused or a
///    foreign schema, is the command's to correct.
pub(crate) fn native_failure(
    error: &(dyn std::error::Error + 'static),
    transient: bool,
    integrity: bool,
) -> EngineError {
    let mut source = error.source();
    while let Some(error) = source {
        if let Some(driver) = error.downcast_ref::<sqlx::Error>() {
            return cipher_failure(CipherError::of(driver));
        }
        source = error.source();
    }
    if transient {
        EngineError::unavailable()
    } else if integrity {
        failure()
    } else {
        EngineError::invalid()
    }
}
/// A native store failure, sorted by [`native_failure`].
pub(crate) fn sorted(error: StoreError) -> EngineError {
    let integrity = matches!(error.kind(), StoreErrorKind::Integrity);
    native_failure(&error, error.is_transient(), integrity)
}
/// Sorts a failure while the native audit or an existing ledger's open
/// reads stored data, by [`native_failure`]. Both only read, so a failure
/// that is neither a driver error nor transient means the stored ledger
/// failed its checks.
pub(crate) fn audit_failure(
    error: &(dyn std::error::Error + 'static),
    transient: bool,
) -> EngineError {
    native_failure(error, transient, true)
}
impl AtomicStore {
    /// Existing-ledger reader construction never creates schema/genesis or closes
    /// the caller's shared pool when damaged native state cannot be opened.
    pub async fn from_existing_pool(pool: sqlx::SqlitePool) -> Result<Self, EngineError> {
        use doubleentry::store::Store;
        let store = SqlStore::<Sqlite, 18>::currents_from_initialized_pool(pool);
        store
            .open()
            .await
            .map_err(|error| audit_failure(&error, error.is_transient()))?;
        Ok(Self { store })
    }

    /// Trusted storage construction only. Receives an already keyed private pool;
    /// no URL, key, SQL, native handle or callback is exposed to clients.
    pub async fn from_initialized_pool(
        pool: sqlx::SqlitePool,
        new_dataset: bool,
    ) -> Result<Self, EngineError> {
        let store = SqlStore::<Sqlite, 18>::currents_from_initialized_pool(pool);
        let initialize = async {
            let id = doubleentry::LedgerId::new("currents/dataset-v1")
                .map_err(|_| EngineError::invalid())?;
            let _ledger = doubleentry::Ledger::<_, 18>::with_precision(store.clone(), id)
                .await
                .map_err(|error| {
                    let integrity = matches!(error, doubleentry::Error::Integrity(_));
                    native_failure(&error, error.is_transient(), integrity)
                })?;
            if new_dataset {
                store.currents_initialize().await.map_err(sorted)?;
            }
            Ok::<(), EngineError>(())
        }
        .await;
        if let Err(error) = initialize {
            store.close().await;
            return Err(error);
        }
        Ok(Self { store })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt;

    /// A driver error that carries only a SQLite result code.
    #[derive(Debug)]
    struct Code(&'static str);
    impl fmt::Display for Code {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for Code {}
    impl sqlx::error::DatabaseError for Code {
        fn message(&self) -> &str {
            self.0
        }
        fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some(self.0.into())
        }
        fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
            self
        }
        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
    }

    /// A store failure of `operation` whose source is a driver error with
    /// SQLite result `code`, as doubleentry reports a failed read.
    fn driver(operation: &'static str, code: &'static str) -> StoreError {
        StoreError::backend(operation, sqlx::Error::Database(Box::new(Code(code))))
    }

    fn class(error: &EngineError) -> (ErrorClass, SafeNextAction) {
        (error.class, error.next_action)
    }

    #[test]
    fn an_audit_driver_failure_is_a_storage_failure() {
        let storage = (ErrorClass::StorageFailure, SafeNextAction::RetrySameCommand);
        let damage = (ErrorClass::IntegrityFailure, SafeNextAction::Recover);
        // An I/O error and a full disk, from the store and through the ledger.
        for code in ["10", "13"] {
            let error = driver("read_leaves", code);
            assert!(!error.is_transient());
            assert_eq!(class(&audit_failure(&error, false)), storage, "{code}");
            let error = doubleentry::Error::from(driver("read_leaves", code));
            assert!(!error.is_transient());
            assert_eq!(class(&audit_failure(&error, false)), storage, "{code}");
        }
        // A lock doubleentry stopped waiting for can pass on retry.
        assert_eq!(class(&audit_failure(&driver("open", "5"), true)), storage);
        let wait = std::io::Error::other("lock wait");
        assert_eq!(class(&audit_failure(&wait, true)), storage);
        // A corrupt page and stored rows that fail their checks are damage.
        let corrupt = driver("read_leaves", "11");
        assert_eq!(class(&audit_failure(&corrupt, false)), damage);
        let rows = doubleentry::Error::from(StoreError::integrity("read_leaves", "a leaf", None));
        assert_eq!(class(&audit_failure(&rows, rows.is_transient())), damage);
        let missing = StoreError::not_created("open");
        assert_eq!(class(&audit_failure(&missing, false)), damage);
    }
}
