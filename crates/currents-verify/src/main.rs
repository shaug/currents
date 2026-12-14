//! Offline verifier for an owner's full archive. It reads the recovery key's
//! 64 hex digits from standard input, never from an argument, a file or the
//! environment, and replays the archive in a scratch store under a random key.
use currents_cipher::RecoveryKey;
use currents_service::{ArchiveCoordinator, ArchiveReport};
use currents_storage::ArchiveContainer;
use currents_types::errors::{EngineError, ErrorClass, SafeNextAction};
use rustix::termios::{LocalModes, OptionalActions, Termios, isatty, tcgetattr, tcsetattr};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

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

/// Checks that the one argument names a readable regular file that is not a
/// symlink.
fn read(args: &[OsString]) -> Result<PathBuf, EngineError> {
    let [archive] = args else {
        return Err(EngineError::invalid());
    };
    let archive = Path::new(archive);
    let metadata = std::fs::symlink_metadata(archive).map_err(|_| EngineError::invalid())?;
    if !metadata.is_file() {
        return Err(EngineError::invalid());
    }
    std::fs::File::open(archive).map_err(|_| EngineError::invalid())?;
    Ok(archive.to_owned())
}

/// Turns echo off on a terminal until it drops, keeping the newline's echo.
struct NoEcho {
    saved: Termios,
}
impl NoEcho {
    fn start() -> Option<Self> {
        let saved = tcgetattr(std::io::stdin()).ok()?;
        let mut quiet = saved.clone();
        quiet.local_modes.remove(LocalModes::ECHO);
        quiet.local_modes.insert(LocalModes::ECHONL);
        tcsetattr(std::io::stdin(), OptionalActions::Flush, &quiet).ok()?;
        Some(Self { saved })
    }
}
impl Drop for NoEcho {
    fn drop(&mut self) {
        let _ = tcsetattr(std::io::stdin(), OptionalActions::Flush, &self.saved);
    }
}

#[expect(
    clippy::print_stderr,
    reason = "the verifier asks for the recovery key on stderr"
)]
fn prompt() {
    eprint!("Recovery key: ");
}

/// Reads one line from standard input, one byte at a time so that no buffer
/// keeps the bytes after it. It ignores ASCII spaces and requires 64 hex
/// digits in either case, and it decodes them straight into the secret.
fn key() -> Result<Zeroizing<[u8; 32]>, EngineError> {
    let stdin = std::io::stdin();
    let _quiet = if isatty(&stdin) {
        prompt();
        NoEcho::start()
    } else {
        None
    };
    let mut secret = Zeroizing::new([0u8; 32]);
    let mut byte = Zeroizing::new([0u8; 1]);
    let mut high: Option<u8> = None;
    let mut slots = secret.iter_mut();
    loop {
        match rustix::io::read(&stdin, &mut byte[..]) {
            Ok(0) => break,
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return Err(EngineError::invalid()),
        }
        let nibble = match byte[0] {
            b'\n' => break,
            b' ' => continue,
            other => char::from(other)
                .to_digit(16)
                .and_then(|digit| u8::try_from(digit).ok())
                .ok_or_else(EngineError::invalid)?,
        };
        match high.take() {
            None => high = Some(nibble),
            Some(high) => {
                *slots.next().ok_or_else(EngineError::invalid)? = high.wrapping_shl(4) | nibble;
            }
        }
    }
    if high.is_some() || slots.next().is_some() {
        return Err(EngineError::invalid());
    }
    Ok(secret)
}

/// Reads the key ID from the archive's manifest with the typed secret, and
/// returns the key that the verify step uses.
async fn decrypt(archive: &Path, secret: &[u8; 32]) -> Result<RecoveryKey, EngineError> {
    let id = ArchiveContainer::key_id(archive, &RecoveryKey::new([0; 16], *secret)).await?;
    Ok(RecoveryKey::new(id, *secret))
}

/// Replays the archive in a scratch store that `verify_full` removes.
async fn verify(archive: &Path, key: &RecoveryKey) -> Result<ArchiveReport, EngineError> {
    let verified = ArchiveCoordinator::verify_full(archive, key).await?;
    let report = verified.report().clone();
    verified.close().await;
    Ok(report)
}

/// Runs the four steps. The secret and the key drop before it returns, so
/// before the result prints.
async fn run() -> Result<ArchiveReport, Failure> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let archive = read(&args).map_err(at("read"))?;
    let secret = key().map_err(at("key"))?;
    let key = decrypt(&archive, &secret).await.map_err(at("decrypt"))?;
    drop(secret);
    verify(&archive, &key).await.map_err(at("verify"))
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
