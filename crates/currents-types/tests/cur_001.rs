//! Public command-contract tests. Fixtures contain no user data or credentials.
#[path = "support/xtask.rs"]
mod xtask;
use std::{env, fs, path::PathBuf, process::Command};

fn root() -> PathBuf {
    env::var_os("CURRENTS_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            option_env!("CARGO_MANIFEST_DIR")
                .map(|path| {
                    PathBuf::from(path)
                        .parent()
                        .unwrap()
                        .parent()
                        .unwrap()
                        .to_path_buf()
                })
                .unwrap_or_else(|| PathBuf::from(env!("PWD")))
        })
}
fn xtask(args: &[&str]) -> std::process::Output {
    xtask::spawn(Command::new("cargo"), |command| {
        command.args(args);
    })
    .wait_with_output()
    .unwrap()
}
#[test]
fn cur_001_1() {
    let output = xtask(&["qualify", "workspace"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("\"status\": \"Passed\""));
    for field in [
        "gate",
        "inputs",
        "platform",
        "versions",
        "tests",
        "evidence",
        "status",
        "limitations",
    ] {
        assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("\"{field}\":")));
    }
    let malformed = xtask(&["qualify", "dependency-direction", "--manifest-path"]);
    assert!(!malformed.status.success());
    assert!(String::from_utf8_lossy(&malformed.stdout).contains("\"status\": \"Blocked\""));
}
#[test]
fn cur_001_2() {
    let dir = env::temp_dir().join(format!("currents-direction-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for dependency in ["reqwest", "objc2-foundation"] {
        for name in ["currents-domain", dependency] {
            fs::create_dir_all(dir.join(name).join("src")).unwrap();
            fs::write(dir.join(name).join("src/lib.rs"), "").unwrap();
            fs::write(dir.join(name).join("Cargo.toml"), format!(
                "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n")).unwrap();
        }
        fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[workspace]\nmembers = [\"currents-domain\", \"{dependency}\"]\nresolver = \"3\"\n"
            ),
        )
        .unwrap();
        let manifest = dir.join("currents-domain/Cargo.toml");
        let mut text = fs::read_to_string(&manifest).unwrap();
        text.push_str(&format!(
            "[dependencies]\n{dependency} = {{ path = \"../{dependency}\" }}\n"
        ));
        fs::write(manifest, text).unwrap();
        let output = xtask(&[
            "qualify",
            "dependency-direction",
            "--manifest-path",
            dir.join("Cargo.toml").to_str().unwrap(),
        ]);
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("forbidden dependency"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn cur_001_3() {
    let output = xtask(&["qualify", "msrv", "--probe"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("rustc 1.94.0"));
    let dir = env::temp_dir().join(format!("currents-msrv-incompatible-{}", std::process::id()));
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("new-rust/src")).unwrap();
    fs::write(dir.join("src/lib.rs"), "").unwrap();
    fs::write(dir.join("new-rust/src/lib.rs"), "").unwrap();
    fs::write(dir.join("Cargo.toml"), "[package]\nname=\"msrv-fixture\"\nversion=\"0.0.0\"\nedition=\"2024\"\npublish=false\n[workspace]\nresolver=\"3\"\n[dependencies]\nrequires-new-rust={path=\"new-rust\"}\n").unwrap();
    fs::write(dir.join("new-rust/Cargo.toml"), "[package]\nname=\"requires-new-rust\"\nversion=\"0.0.0\"\nedition=\"2024\"\nrust-version=\"1.99\"\npublish=false\n").unwrap();
    let manifest = dir.join("Cargo.toml");
    let locked = Command::new("cargo")
        .current_dir(root())
        .args(["generate-lockfile", "--offline", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(
        locked.status.success(),
        "{}",
        String::from_utf8_lossy(&locked.stderr)
    );
    assert!(dir.join("Cargo.lock").is_file());
    let incompatible = xtask(&[
        "qualify",
        "msrv",
        "--manifest-path",
        manifest.to_str().unwrap(),
    ]);
    assert!(!incompatible.status.success());
    for diagnostic in ["requires-new-rust", "requires rustc 1.99"] {
        assert!(
            String::from_utf8_lossy(&incompatible.stderr).contains(diagnostic),
            "{}",
            String::from_utf8_lossy(&incompatible.stderr)
        );
        assert!(String::from_utf8_lossy(&incompatible.stdout).contains(diagnostic));
    }
    assert!(String::from_utf8_lossy(&incompatible.stdout).contains("\"status\": \"Blocked\""));
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn cur_001_4() {
    let dir = env::temp_dir().join(format!("currents-pins-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let inventory = dir.join("inventory.json");
    let artifact = dir.join("tool");
    fs::write(&artifact, "abc").unwrap();
    let good = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let write = |checksum: &str| {
        fs::write(&inventory, format!(
        "{{\"schema_version\":1,\"artifacts\":[{{\"name\":\"synthetic-tool\",\"version\":\"1.0.0\",\"source\":\"https://example.invalid/synthetic\",\"sha256\":\"{checksum}\",\"path\":\"tool\"}}]}}"
    )).unwrap()
    };
    write(good);
    let check = || {
        xtask(&[
            "qualify",
            "pin-inventory",
            "--inventory",
            inventory.to_str().unwrap(),
        ])
    };
    let output = check();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    write(&"0".repeat(64));
    let output = check();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("checksum mismatch"));
    write(good);
    fs::remove_file(&artifact).unwrap();
    let output = check();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing artifact"));
    let missing_tool = xtask::spawn(Command::new("cargo"), |command| {
        command
            .args(["qualify", "msrv", "--probe"])
            .env("CURRENTS_MSRV_BIN", &dir);
    })
    .wait_with_output()
    .unwrap();
    assert!(!missing_tool.status.success());
    assert!(String::from_utf8_lossy(&missing_tool.stderr).contains("BLOCKED"));
    for key in [
        "OPENSSL_NO_VENDOR",
        "X86_64_UNKNOWN_LINUX_GNU_OPENSSL_NO_VENDOR",
    ] {
        let output = xtask::spawn(Command::new("cargo"), |command| {
            command.args(["check", "core"]).env(key, "1");
        })
        .wait_with_output()
        .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains(&format!("clear native provider override {key}"))
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("\"status\": \"Blocked\""));
    }
    fs::remove_dir_all(dir).unwrap();
}
