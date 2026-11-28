//! Partial CUR-004 public counterexample. Native launch qualification is separate.
#[path = "../../currents-types/tests/support/xtask.rs"]
mod xtask;
use std::process::Command;

#[test]
fn cur_004_3() {
    // A CLT-only selection must not become a native app PASS, even when a full
    // Xcode is installed elsewhere. This fixture changes only the child process.
    let out = xtask::spawn(Command::new("cargo"), |command| {
        command
            .env("DEVELOPER_DIR", "/Library/Developer/CommandLineTools")
            .args(["qualify", "native-platform"]);
    })
    .wait_with_output()
    .unwrap();
    assert!(!out.status.success());
    let report = String::from_utf8_lossy(&out.stdout);
    assert!(report.contains("\"status\": \"Blocked\""));
    assert!(report.contains("full Xcode"), "{report}");
    assert!(
        report.contains("locked macOS runtime baseline arm64"),
        "{report}"
    );
    assert!(
        report.contains("CLT Swift/C synthetic probes do not qualify a native app."),
        "{report}"
    );
}

#[test]
fn cur_004_ticket_dispatches_native_qualification() {
    let out = xtask::spawn(Command::new("cargo"), |command| {
        command
            .env("DEVELOPER_DIR", "/Library/Developer/CommandLineTools")
            .args(["ticket", "CUR-004"]);
    })
    .wait_with_output()
    .unwrap();
    assert!(!out.status.success());
    let report = String::from_utf8_lossy(&out.stdout);
    assert!(report.contains("full Xcode"), "{report}");
    assert!(!report.contains("no registered test suite"), "{report}");
}
