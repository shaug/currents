//! Starts the workspace xtask from tests that run at the same time.
//!
//! On macOS, Cargo copies a built binary to `target/debug/xtask` instead of
//! hard-linking it, so every `cargo run -p xtask` deletes and re-copies that
//! file, even when nothing changed. Cargo replaces the file while it holds its
//! build lock but starts the file after it releases that lock, so one
//! `cargo xtask` can start the file while another one replaces it. That start
//! fails before xtask prints anything. Tests build xtask and start it under
//! one lock instead, and release the lock only after the process has started.
use std::{
    env,
    fs::{self, File},
    path::Path,
    process::{Child, Command, Stdio},
};

/// Builds xtask with `cargo` and starts it from the workspace root with
/// `configure` applied. Stdin is null and stdout and stderr are piped unless
/// `configure` changes them. Callers pass `Command::new("cargo")` so that the
/// nested-cargo check sees which tests start cargo.
pub fn spawn(mut cargo: Command, configure: impl FnOnce(&mut Command)) -> Child {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = env::var_os("CARGO_TARGET_DIR")
        .map(|dir| root.join(dir))
        .unwrap_or_else(|| root.join("target"));
    fs::create_dir_all(&target).unwrap();
    let lock = File::create(target.join("xtask-start.lock")).unwrap();
    lock.lock().unwrap();
    let built = cargo
        .current_dir(&root)
        .args(["build", "--locked", "--quiet", "--package", "xtask"])
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let mut xtask = Command::new(target.join("debug/xtask"));
    xtask
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure(&mut xtask);
    // `spawn` returns once the new process runs the file, so a later copy
    // cannot affect it.
    let child = xtask.spawn().unwrap();
    drop(lock);
    child
}
