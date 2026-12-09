//! Owner-only temporary directories for disposable encrypted stores.
use crate::EncryptedStore;
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_types::errors::EngineError;
use std::{
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

/// A new directory under the system temporary directory that only its owner
/// can open, named `currents-scratch-<process ID>-<random>` so a test can
/// tell its own. Dropping it removes the directory and everything in it.
pub struct ScratchDirectory(PathBuf);
impl ScratchDirectory {
    pub fn create() -> Result<Self, EngineError> {
        let name = format!(
            "currents-scratch-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        );
        let path = std::env::temp_dir().join(name);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| EngineError::unavailable())?;
        Ok(Self(path))
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    /// A new store named `name` in this directory, under a random key that
    /// nothing keeps, so files a crash leaves behind cannot be read. Two
    /// version-4 UUIDs give the key 244 random bits.
    pub async fn store(&self, name: &str) -> Result<EncryptedStore, EngineError> {
        let mut key = [0; 32];
        key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        EncryptedStore::open(&self.0.join(name), DatasetKey::new(key), CipherProfileV1).await
    }
}
impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
