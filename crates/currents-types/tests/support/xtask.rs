//! Starts the workspace xtask from tests that run at the same time.
//!
//! On macOS, Cargo copies a built binary to `target/debug/xtask` instead of
//! hard-linking it, so every `cargo run -p xtask` deletes and re-copies that
//! file, even when nothing changed. When one test's `cargo xtask` replaces the
//! file while another test's xtask is starting, the start fails or macOS kills
//! the new process, and xtask prints nothing. Tests therefore run a copy of the
//! binary that nothing replaces.
use std::{
    env,
    fs::{self, File},
    path::Path,
    process::{Child, Command, Stdio},
    time::UNIX_EPOCH,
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
    let copies = target.join("xtask-start");
    fs::create_dir_all(&copies).unwrap();
    // Building replaces target/debug/xtask, and copying reads it, so tests
    // do both under one lock.
    let lock = File::create(copies.join("lock")).unwrap();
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
    let binary = target.join("debug/xtask");
    let metadata = fs::metadata(&binary).unwrap();
    let modified = metadata
        .modified()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // A rebuilt binary gets a new name, so no test ever replaces a copy.
    let copy = copies.join(format!("xtask-{}-{modified}", metadata.len()));
    if !copy.exists() {
        fs::copy(&binary, &copy).unwrap();
    }
    drop(lock);
    let mut xtask = Command::new(copy);
    xtask
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure(&mut xtask);
    xtask.spawn().unwrap()
}
