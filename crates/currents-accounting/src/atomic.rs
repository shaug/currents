//! Private native composition adapter. CUR-009 supplies frozen operation construction.
use currents_cipher::CipherError;
use currents_types::{
    errors::{EngineError, ErrorClass, SafeNextAction},
    ids::CommandId,
};
use doubleentry::store::{Op, SqlStore, Sqlite};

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
/// doubleentry marks a timeout or a locked file transient: nothing was
/// judged, so a retry can work. Any other failure keeps its own class.
pub(crate) fn unavailable_or(transient: bool, other: EngineError) -> EngineError {
    if transient {
        EngineError::unavailable()
    } else {
        other
    }
}
impl AtomicStore {
    /// Existing-ledger reader construction never creates schema/genesis or closes
    /// the caller's shared pool when damaged native state cannot be opened.
    pub async fn from_existing_pool(pool: sqlx::SqlitePool) -> Result<Self, EngineError> {
        use doubleentry::store::Store;
        let store = SqlStore::<Sqlite, 18>::currents_from_initialized_pool(pool);
        store.open().await.map_err(|_| failure())?;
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
                .map_err(|error| unavailable_or(error.is_transient(), EngineError::invalid()))?;
            if new_dataset {
                store.currents_initialize().await.map_err(|error| {
                    unavailable_or(error.is_transient(), EngineError::invalid())
                })?;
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
