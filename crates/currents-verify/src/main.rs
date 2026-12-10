//! Offline synthetic-fixture verifier for full archives. The fixed PUBLIC key
//! below is not a private-data encryption facility. No production credential
//! route exists.
use currents_cipher::{CipherError, CipherProfileV1, DatasetKey, RecoveryKey};
use currents_service::{ArchiveCoordinator, ArchiveReport};
use currents_storage::EncryptedStore;
use currents_types::errors::{EngineError, ErrorClass, SafeNextAction};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// The public fixture secret of both the archive key and the rebuilt store.
const SECRET: [u8; 32] = [0x61; 32];
/// The archive key's fixed ID.
const KEY_ID: [u8; 16] = [0x61; 16];

/// The step that failed, and the class and next action of its error.
struct Failure {
    step: &'static str,
    class: ErrorClass,
    action: SafeNextAction,
}
fn at(step: &'static str) -> impl Fn(EngineError) -> Failure {
    move |error| Failure {
        step,
        class: error.class,
        action: error.next_action,
    }
}

/// Checks the arguments and paths, then reserves DESTINATION without
/// replacing or following anything already there. DESTINATION's `-wal` and
/// `-shm` files must not exist either, so a failed run removes only its own.
fn read(args: &[OsString]) -> Result<(PathBuf, PathBuf), EngineError> {
    let [flag, archive, destination] = args else {
        return Err(EngineError::invalid());
    };
    if flag != "--synthetic" {
        return Err(EngineError::invalid());
    }
    let (archive, destination) = (Path::new(archive), Path::new(destination));
    let metadata = std::fs::symlink_metadata(archive).map_err(|_| EngineError::invalid())?;
    if !metadata.is_file() {
        return Err(EngineError::invalid());
    }
    std::fs::File::open(archive).map_err(|_| EngineError::invalid())?;
    let archive = archive.canonicalize().map_err(|_| EngineError::invalid())?;
    let name = destination.file_name().ok_or_else(EngineError::invalid)?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let destination = parent
        .canonicalize()
        .map_err(|_| EngineError::invalid())?
        .join(name);
    if archive == destination
        || FILES
            .iter()
            .any(|suffix| std::fs::symlink_metadata(beside(&destination, suffix)).is_ok())
    {
        return Err(EngineError::invalid());
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&destination)
        .map_err(|_| EngineError::invalid())?;
    Ok((archive, destination))
}

/// Opens the archive in read mode with the fixed key and the v1 profile, which
/// checks only the key and profile, and closes it.
async fn decrypt(archive: &Path, key: &RecoveryKey) -> Result<(), EngineError> {
    let pool = currents_cipher::open_archive_pool_read_only(archive, key, CipherProfileV1, 1)
        .await
        .map_err(|error| match error {
            CipherError::Rejected => EngineError {
                class: ErrorClass::IntegrityFailure,
                affected_scope: vec![],
                field: None,
                next_action: SafeNextAction::Recover,
                detail: None,
            },
            CipherError::Unavailable => EngineError::unavailable(),
        })?;
    pool.close().await;
    Ok(())
}

/// Rebuilds the archive's dataset in a new store at DESTINATION.
async fn verify(
    archive: &Path,
    key: &RecoveryKey,
    destination: &Path,
) -> Result<ArchiveReport, EngineError> {
    let store = EncryptedStore::open(destination, DatasetKey::new(SECRET), CipherProfileV1).await?;
    let verified = ArchiveCoordinator::verify_into(archive, key, store).await?;
    let report = verified.report().clone();
    verified.close().await;
    Ok(report)
}

/// The suffixes of DESTINATION and its `-wal` and `-shm` files.
const FILES: [&str; 3] = ["", "-wal", "-shm"];
fn beside(destination: &Path, suffix: &str) -> PathBuf {
    let mut path = destination.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}
/// Removes DESTINATION and its `-wal` and `-shm` files, which `read` found
/// absent.
fn remove(destination: &Path) {
    for suffix in FILES {
        let _ = std::fs::remove_file(beside(destination, suffix));
    }
}

async fn run() -> Result<ArchiveReport, Failure> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (archive, destination) = read(&args).map_err(at("read"))?;
    let key = RecoveryKey::new(KEY_ID, SECRET);
    let verified = match decrypt(&archive, &key).await.map_err(at("decrypt")) {
        Ok(()) => verify(&archive, &key, &destination)
            .await
            .map_err(at("verify")),
        Err(failure) => Err(failure),
    };
    if verified.is_err() {
        remove(&destination);
    }
    verified
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the verifier reports its result and refusal on stdout and stderr"
)]
#[tokio::main]
async fn main() {
    match run().await {
        Ok(report) => println!(
            "verified archive kind={} records={} cutoff={} journal={} domain={}",
            report.kind.name(),
            report.records,
            report.cutoff.0,
            hex(&report.journal_hash.0),
            hex(&report.domain_hash.0),
        ),
        Err(failure) => {
            // Unit variants print as their names.
            eprintln!(
                "currents-verify: {}: {:?}, next action {:?}",
                failure.step, failure.class, failure.action
            );
            std::process::exit(1);
        }
    }
}
