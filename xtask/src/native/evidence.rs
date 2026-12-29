//! Local command receipts, not signed attestations. Never execute imported receipts.
use crate::checks::{read_json, sha};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

type Result<T> = std::result::Result<T, String>;
const ROLES: [&str; 5] = ["macos-minimum", "macos-current", "ios", "linux", "clt"];
const STATUS_ARGS: &[&str] = &["status", "--porcelain", "--untracked-files=all"];
const BUILD_ARGS: &[&str] = &["build", "--locked", "--workspace", "--all-targets"];

/// The CLT role's one test, which the CUR-004 inventory names, and the
/// `cargo test` arguments that run it alone.
fn clt_test() -> Result<(&'static str, Vec<&'static str>)> {
    let suite = crate::inventory::suite("CUR-004", "currents-ffi", "native_platform")?;
    let &[test] = suite.tests else {
        return Err("BLOCKED: the CUR-004 inventory must name one CLT test".into());
    };
    let args = vec![
        "test",
        "--locked",
        "-p",
        suite.package,
        "--test",
        suite.target,
        test,
        "--",
        "--exact",
        "--nocapture",
    ];
    Ok((test, args))
}

/// The one unoptimized `cargo build` that writes the Rust staticlib both
/// macOS configurations link into `CurrentsEngine`.
pub(super) const RUST_BUILD_ARGS: &[&str] = &[
    "build",
    "--locked",
    "-p",
    "currents-ffi",
    "--target",
    "aarch64-apple-darwin",
    "--features",
    "synthetic-test-fixtures",
];

/// The Swift tests both platforms run.
pub(super) const SHARED_TESTS: &[&str] = &["cur_004_4()", "cur_004_actor_c_roundtrip()"];

/// The Swift tests only macOS runs: the bundle launch, the Rust engine and
/// the owner host's key custody and backups, and the owner process, its XPC
/// peer checks, its session binds, its LaunchAgent registration, and the
/// authorization helper's approvals and bundled executable.
pub(super) const MACOS_TESTS: &[&str] = &[
    "cur_004_1()",
    "cur_034_engine_opens_and_closes()",
    "cur_034_engine_off_main_actor()",
    "cur_034_engine_cancel_after_dispatch()",
    "cur_034_engine_swift_faults()",
    "cur_034_engine_release_once()",
    "cur_034_engine_close_waits()",
    "cur_034_engine_maintain()",
    "cur_032_native_create()",
    "cur_032_native_denied()",
    "cur_032_native_lock_reasons()",
    "cur_032_native_lock_drops_key()",
    "cur_032_native_scheduler()",
    "cur_032_native_lock_cancels_check()",
    "cur_033_native_setup()",
    "cur_033_native_consent()",
    "cur_033_native_schedule()",
    "cur_033_native_lock_race()",
    "cur_033_native_typed_key_check()",
    "cur_033_native_typed_key_setup_again()",
    "cur_033_native_restore_failure()",
    "cur_035_single_owner()",
    "cur_035_owner_shutdown()",
    "cur_035_owner_shutdown_race()",
    "cur_035_owner_bundle()",
    "cur_035_impersonation()",
    "cur_035_host_binding()",
    "cur_035_lock_disconnects()",
    "cur_035_name_squatting()",
    "cur_035_endpoint_change()",
    "cur_035_registration_adapter()",
    "cur_035_client_create()",
    "cur_035_client_unlock()",
    "cur_035_client_unlock_kind()",
    "cur_036_bind_after_check()",
    "cur_036_lock_before_handshake()",
    "cur_036_client_scopes()",
    "cur_036_host_session_renewal()",
    "cur_036_helper_approval()",
    "cur_036_helper_refusals()",
    "cur_036_helper_bundle()",
    "cur_037_owner_states()",
    "cur_037_app_bundle()",
    "cur_037_directory_wire()",
    "cur_037_directory_engine()",
    "cur_037_read_parity()",
    "cur_037_4()",
    "cur_037_capability_renewal()",
    "cur_037_3()",
    "cur_037_helper_launch()",
    "cur_037_1()",
    "cur_037_1_evidence()",
    "cur_037_2()",
    "cur_037_2_mark()",
    "cur_037_history_register()",
    "cur_037_history_reports()",
    "cur_037_report_paging()",
    "cur_037_history_trends()",
    "cur_038_setup()",
    "cur_038_accounts()",
    "cur_038_internal_accounts()",
    "cur_038_account_revisions()",
    "cur_038_organization()",
    "cur_038_rules()",
    "cur_038_import()",
    "cur_038_adoption()",
    "cur_038_loan_payment()",
    "cur_038_manual_values()",
    "cur_038_forecast()",
    "cur_038_planning()",
    "cur_038_reconciliation()",
    "cur_038_investments()",
    "cur_038_backup_host()",
    "cur_038_backup_helper()",
    "cur_038_backup_status()",
    "cur_039_4()",
    "cur_039_3()",
    "cur_039_1()",
    "cur_039_exit_statuses()",
    "cur_039_app_quit()",
    "cur_039_cli_bundle()",
    "cur_040_agent_scope()",
    "cur_040_mcp_tools()",
    "cur_040_3()",
    "cur_040_4()",
    "cur_040_mcp_bundle()",
    "cur_040_mcp_end_to_end()",
];

pub(super) fn linux_build_args(target: &str) -> Vec<&str> {
    let mut args = BUILD_ARGS.to_vec();
    args.extend(["--target", target]);
    args
}

fn linux_target(commands: &Value) -> Result<&str> {
    let arch = receipt(&commands["arch"], "uname", &["-m"])?.trim();
    let compiler = receipt(&commands["rustc"], "rustc", &["-vV"])?;
    require(
        compiler.starts_with("rustc ")
            && compiler.lines().any(|line| {
                line.strip_prefix("release: ")
                    .is_some_and(|v| !v.is_empty())
            }),
        "missing Rust toolchain identity",
    )?;
    let hosts: Vec<_> = compiler
        .lines()
        .filter_map(|line| line.strip_prefix("host: "))
        .collect();
    require(hosts.len() == 1, "missing or ambiguous Rust host triple")?;
    let host = hosts[0];
    let parts: Vec<_> = host.split('-').collect();
    require(
        parts.len() >= 3
            && parts[2] == "linux"
            && parts[0] == if arch == "arm64" { "aarch64" } else { arch },
        "Rust target is not the native Linux host",
    )?;
    Ok(host)
}

fn require(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(format!("BLOCKED: native evidence: {message}"))
    }
}
fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("BLOCKED: missing native evidence {key}"))
}
fn receipt<'a>(value: &'a Value, program: &str, args: &[&str]) -> Result<&'a str> {
    require(
        value["program"] == program && value["args"] == json!(args),
        "unexpected command or arguments",
    )?;
    require(
        value["exit"].as_i64() == Some(0),
        "command failed or exit status missing",
    )?;
    let stdout = string(value, "stdout")?;
    let stderr = string(value, "stderr")?;
    require(
        value["stdout_sha256"] == sha(stdout.as_bytes())
            && value["stderr_sha256"] == sha(stderr.as_bytes()),
        "raw output hash mismatch",
    )?;
    Ok(stdout)
}
fn keys(value: &Value, expected: &[&str]) -> Result<()> {
    let actual: BTreeSet<_> = value
        .as_object()
        .ok_or("BLOCKED: expected evidence object")?
        .keys()
        .map(String::as_str)
        .collect();
    require(
        actual == expected.iter().copied().collect(),
        "missing or unexpected evidence fields",
    )
}
fn simulator_runtime(lock: &Value) -> Result<Option<&str>> {
    let pin = &lock["native_platform"]["requested_ios_simulator_runtime"];
    if pin.is_null() {
        return Ok(None);
    }
    let version = pin
        .as_str()
        .ok_or("BLOCKED: malformed requested simulator runtime")?;
    require(
        ios_18_runtime(version),
        "requested simulator runtime must be canonical iOS 18.x",
    )?;
    require(
        lock["native_platform"]["qualified_ios_destination"].is_null(),
        "fixed and runtime-pinned iOS modes conflict",
    )?;
    Ok(Some(version))
}
fn destination(lock: &Value, commands: &Value) -> Result<(String, String, String)> {
    if let Some(version) = simulator_runtime(lock)? {
        let runtimes: Value = serde_json::from_str(receipt(
            &commands["simulator_runtimes"],
            "/usr/bin/xcrun",
            &["simctl", "list", "runtimes", "-j"],
        )?)
        .map_err(|e| format!("BLOCKED: malformed runtime inventory: {e}"))?;
        let devices: Value = serde_json::from_str(receipt(
            &commands["simulator_devices"],
            "/usr/bin/xcrun",
            &["simctl", "list", "devices", "-j"],
        )?)
        .map_err(|e| format!("BLOCKED: malformed device inventory: {e}"))?;
        let id = super::simulator::select(version, &runtimes, &devices)?;
        return Ok((
            format!("platform=iOS Simulator,id={id}"),
            "iOS Simulator".into(),
            id,
        ));
    }

    let text = lock["native_platform"]["qualified_ios_destination"]
        .as_str()
        .ok_or("BLOCKED: tools/versions.lock.json has no qualified iOS 18.x destination")?;
    for platform in ["iOS Simulator", "iOS"] {
        if let Some(id) = text.strip_prefix(&format!("platform={platform},id=")) {
            require(
                !id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
                "invalid locked iOS identifier",
            )?;
            return Ok((text.into(), platform.into(), id.into()));
        }
    }
    Err("BLOCKED: qualified_ios_destination must be exactly platform=iOS Simulator,id=<qualified ID> or platform=iOS,id=<qualified ID>".into())
}
fn minimum_os(lock: &Value) -> Result<&str> {
    let value = lock["native_platform"]["requested_macos_runtime_baseline"]
        .as_str()
        .ok_or("BLOCKED: missing requested macOS runtime baseline")?;
    let parts: Vec<_> = value.split('.').collect();
    require(
        parts.len() == 3
            && parts[0] == "15"
            && parts.iter().all(|part| {
                part.parse::<u32>()
                    .is_ok_and(|number| number.to_string() == *part)
            }),
        "requested macOS runtime baseline must be a canonical 15.minor.patch version",
    )?;
    Ok(value)
}
fn current_os(lock: &Value) -> Result<&str> {
    lock["native_platform"]["observed"]["runner_os"]
        .as_str()
        .and_then(|s| s.strip_prefix("macOS "))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "BLOCKED: missing current macOS inventory version".into())
}
fn snapshot_valid(snapshot: &Value, candidate: &str, tree: &str, linux: bool) -> Result<()> {
    require(
        receipt(&snapshot["head"], "git", &["rev-parse", "HEAD"])?.trim() == candidate,
        "stale or changed candidate",
    )?;
    require(
        receipt(&snapshot["tree"], "git", &["rev-parse", "HEAD^{tree}"])?.trim() == tree,
        "candidate tree mismatch",
    )?;
    let status = receipt(&snapshot["status"], "git", STATUS_ARGS)?;
    if linux {
        receipt(
            &snapshot["native_absent"],
            "/bin/test",
            &["!", "-e", "native"],
        )?;
        require(
            !status.is_empty()
                && status.lines().all(|line| {
                    line.strip_prefix(" D native/")
                        .is_some_and(|p| !p.is_empty() && !p.contains(".."))
                }),
            "Linux permits only unstaged native removals",
        )?;
    } else {
        require(status.is_empty(), "dirty candidate")?;
        let manifest = receipt(
            &snapshot["native_manifest"],
            "git",
            &["ls-tree", "-r", "--name-only", "HEAD", "--", "native"],
        )?;
        let names: Vec<_> = manifest.lines().collect();
        let files = snapshot["native_files"]
            .as_array()
            .ok_or("BLOCKED: missing native input hashes")?;
        require(
            !names.is_empty() && names.len() == files.len(),
            "incomplete native input manifest",
        )?;
        let mut seen = BTreeSet::new();
        for (name, file) in names.iter().zip(files) {
            require(
                name.starts_with("native/")
                    && !name.contains("..")
                    && seen.insert(*name)
                    && file["path"] == *name,
                "invalid or duplicated native input",
            )?;
            let source = receipt(&file["expected"], "git", &["show", &format!("HEAD:{name}")])?;
            require(
                file["actual_sha256"] == sha(source.as_bytes()),
                "modified native fixture bytes",
            )?;
        }
    }
    Ok(())
}
pub(super) fn native_names(report: &Value, ios: bool) -> Result<BTreeSet<String>> {
    fn visit(nodes: &[Value], names: &mut BTreeSet<String>) -> Result<()> {
        for node in nodes {
            if node["nodeType"] == "Test Case" {
                require(
                    node["result"] == "Passed",
                    "native assertion failed, skipped or ignored",
                )?;
                require(
                    names.insert(string(node, "name")?.to_owned()),
                    "duplicate native assertion",
                )?;
            }
            if let Some(children) = node.get("children") {
                visit(
                    children
                        .as_array()
                        .ok_or("BLOCKED: malformed native test children")?,
                    names,
                )?;
            }
        }
        Ok(())
    }
    let mut names = BTreeSet::new();
    visit(
        report["testNodes"]
            .as_array()
            .ok_or("BLOCKED: missing native testNodes")?,
        &mut names,
    )?;
    let mut expected: BTreeSet<String> = SHARED_TESTS.iter().map(|&name| name.to_owned()).collect();
    if !ios {
        expected.extend(MACOS_TESTS.iter().map(|&name| name.to_owned()));
    }
    require(
        names == expected,
        "zero, missing or unexpected native assertions",
    )?;
    Ok(names)
}
fn ios_18_runtime(version: &str) -> bool {
    let parts: Vec<_> = version.split('.').collect();
    (2..=3).contains(&parts.len())
        && parts[0] == "18"
        && parts.iter().all(|part| {
            !part.is_empty()
                && (part.len() == 1 || !part.starts_with('0'))
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u32>().is_ok()
        })
}

fn summary_valid(
    summary: &Value,
    count: usize,
    platform: &str,
    exact_runtime_version: Option<&str>,
    id: Option<&str>,
    build: Option<&str>,
) -> Result<()> {
    require(
        summary["result"] == "Passed"
            && summary["totalTestCount"] == count
            && summary["passedTests"] == count,
        "native summary has zero or inconsistent test counts",
    )?;
    for key in ["failedTests", "skippedTests", "expectedFailures"] {
        require(
            summary[key].as_u64() == Some(0),
            "native summary contains failed/skipped/expected failures",
        )?;
    }
    require(
        summary["testFailures"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "native failure details missing or nonempty",
    )?;
    let devices = summary["devicesAndConfigurations"]
        .as_array()
        .ok_or("BLOCKED: missing native destination observation")?;
    require(devices.len() == 1, "ambiguous native destination")?;
    let run = &devices[0];
    require(
        run["passedTests"] == count,
        "destination test count differs",
    )?;
    for key in ["failedTests", "skippedTests", "expectedFailures"] {
        require(
            run[key].as_u64() == Some(0),
            "destination contains unsuccessful tests",
        )?;
    }
    let device = &run["device"];
    let actual_version = string(device, "osVersion")?;
    let version_matches = match exact_runtime_version {
        Some(expected) => actual_version == expected,
        None => ios_18_runtime(actual_version),
    };
    require(
        device["platform"] == platform && device["architecture"] == "arm64" && version_matches,
        "wrong actual OS, version or architecture",
    )?;
    require(
        !string(device, "deviceId")?.is_empty() && !string(device, "osBuildNumber")?.is_empty(),
        "missing actual runtime identifier/build",
    )?;
    if let Some(id) = id {
        require(device["deviceId"] == id, "wrong qualified iOS destination")?;
    }
    if let Some(build) = build {
        require(
            device["osBuildNumber"] == build,
            "host/runtime build mismatch",
        )?;
    }
    Ok(())
}
fn apple_args<'a>(
    scheme: &'a str,
    plan: &'a str,
    dest: &'a str,
    configuration: &'a str,
    derived: &'a str,
    bundle: &'a str,
) -> Vec<&'a str> {
    vec![
        "test",
        "-project",
        "native/Currents.xcodeproj",
        "-scheme",
        scheme,
        "-testPlan",
        plan,
        "-destination",
        dest,
        "-configuration",
        configuration,
        "-derivedDataPath",
        derived,
        "-resultBundlePath",
        bundle,
        "CODE_SIGNING_ALLOWED=NO",
    ]
}
fn result_args<'a>(section: &'a str, bundle: &'a str) -> Vec<&'a str> {
    vec![
        "xcresulttool",
        "get",
        "test-results",
        section,
        "--path",
        bundle,
        "--compact",
    ]
}
fn apple_environment(commands: &Value, role: &str, lock: &Value) -> Result<()> {
    require(
        receipt(&commands["arch"], "uname", &["-m"])?.trim() == "arm64",
        "unsupported native host architecture",
    )?;
    let os = receipt(&commands["os"], "/usr/bin/sw_vers", &["-productVersion"])?.trim();
    if role != "ios" {
        require(
            os == if role == "macos-minimum" {
                minimum_os(lock)?
            } else {
                current_os(lock)?
            },
            "wrong macOS host version",
        )?;
    }
    require(
        !receipt(
            &commands["os_build"],
            "/usr/bin/sw_vers",
            &["-buildVersion"],
        )?
        .trim()
        .is_empty(),
        "missing host build",
    )?;
    let xcode = receipt(&commands["xcode"], "/usr/bin/xcodebuild", &["-version"])?;
    let mut lines = xcode.lines();
    require(
        lines.next().is_some_and(|s| {
            s.strip_prefix("Xcode ").is_some_and(|v| {
                v.split('.')
                    .next()
                    .and_then(|v| v.parse::<u32>().ok())
                    .is_some_and(|v| v >= 16)
            })
        }) && lines.next().is_some_and(|s| {
            s.strip_prefix("Build version ")
                .is_some_and(|v| !v.is_empty())
        }),
        "missing full Xcode version/build",
    )?;
    let swift = receipt(
        &commands["swift"],
        "/usr/bin/xcrun",
        &["swift", "--version"],
    )?;
    let major = swift
        .split("Swift version ")
        .nth(1)
        .and_then(|s| s.split('.').next())
        .and_then(|s| s.parse::<u32>().ok());
    require(major.is_some_and(|n| n >= 6), "Swift 6 or newer required")?;
    let sdk = if role == "ios" && destination(lock, commands)?.1 == "iOS Simulator" {
        "iphonesimulator"
    } else if role == "ios" {
        "iphoneos"
    } else {
        "macosx"
    };
    let sdk_version = receipt(
        &commands["sdk"],
        "/usr/bin/xcrun",
        &["--sdk", sdk, "--show-sdk-version"],
    )?
    .trim();
    require(
        !sdk_version.is_empty()
            && sdk_version
                .split('.')
                .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())),
        "missing SDK version",
    )
}
fn evaluate_entry(entry: &Value, candidate: &str, tree: &str, lock: &Value) -> Result<Vec<Value>> {
    require(entry["schema_version"] == 1, "unsupported evidence version")?;
    let role = string(entry, "role")?;
    require(ROLES.contains(&role), "unknown matrix role")?;
    for phase in ["before", "after"] {
        snapshot_valid(&entry[phase], candidate, tree, role == "linux")?;
    }
    let c = &entry["commands"];
    let kernel = receipt(&c["kernel"], "uname", &["-s"])?.trim();
    require(
        kernel == if role == "linux" { "Linux" } else { "Darwin" },
        "wrong host OS",
    )?;
    if role == "linux" {
        keys(c, &["kernel", "arch", "rustc", "build"])?;
        let target = linux_target(c)?;
        receipt(&c["build"], "cargo", &linux_build_args(target))?;
        return Ok(vec![
            json!({"source":"native-evidence-receipt","role":role,"criterion":"cur_004_2","observation":"Linux locked workspace all-targets build with native unavailable","outcome":"Passed"}),
        ]);
    }
    if role == "clt" {
        keys(c, &["kernel", "clt", "test"])?;
        receipt(
            &c["clt"],
            "/bin/test",
            &["-d", "/Library/Developer/CommandLineTools"],
        )?;
        let (test, args) = clt_test()?;
        let out = receipt(&c["test"], "cargo", &args)?;
        let passed = format!("test {test} ... ok");
        require(
            out.lines().filter(|line| *line == passed).count() == 1
                && out
                    .lines()
                    .filter(|line| {
                        line.starts_with(
                            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;",
                        )
                    })
                    .count()
                    == 1,
            "CLT counterexample missing, zero or unsuccessful",
        )?;
        return Ok(vec![
            json!({"source":"native-evidence-receipt","role":role,"test":{"name":test,"outcome":"Passed"}}),
        ]);
    }
    let mut command_keys = vec!["kernel", "os", "os_build", "arch", "xcode", "swift", "sdk"];
    let ios = role == "ios";
    if ios && simulator_runtime(lock)?.is_some() {
        command_keys.extend(["simulator_runtimes", "simulator_devices"]);
    }
    if !ios {
        command_keys.push("rust_build");
    }
    keys(c, &command_keys)?;
    apple_environment(c, role, lock)?;
    if !ios {
        receipt(&c["rust_build"], "cargo", RUST_BUILD_ARGS)?;
    }
    let (dest, platform, id) = if ios {
        destination(lock, c)?
    } else {
        (
            "platform=macOS,arch=arm64".into(),
            "macOS".into(),
            String::new(),
        )
    };
    let (scheme, plan) = if ios {
        ("CurrentsCapture", "CurrentsCaptureSynthetic")
    } else {
        ("CurrentsPlatformTests", "CurrentsSynthetic")
    };
    let directory = string(entry, "directory")?;
    require(!directory.is_empty(), "missing native evidence directory")?;
    let runs = entry["runs"]
        .as_array()
        .ok_or("BLOCKED: missing configuration runs")?;
    require(runs.len() == 2, "Debug and Release observations required")?;
    let mut observations = Vec::new();
    for (configuration, run) in ["Debug", "Release"].into_iter().zip(runs) {
        require(
            run["configuration"] == configuration,
            "missing or duplicate native configuration",
        )?;
        require(
            run.get("rust_build").is_none(),
            "a configuration run carries its own Rust build",
        )?;
        let bundle = format!("{directory}/{configuration}.xcresult");
        let derived = format!("{directory}/DerivedData");
        receipt(
            &run["build"],
            "/usr/bin/xcodebuild",
            &apple_args(scheme, plan, &dest, configuration, &derived, &bundle),
        )?;
        let tests: Value = serde_json::from_str(receipt(
            &run["tests"],
            "/usr/bin/xcrun",
            &result_args("tests", &bundle),
        )?)
        .map_err(|e| e.to_string())?;
        let summary: Value = serde_json::from_str(receipt(
            &run["summary"],
            "/usr/bin/xcrun",
            &result_args("summary", &bundle),
        )?)
        .map_err(|e| e.to_string())?;
        let names = native_names(&tests, ios)?;
        let exact_macos_version = (!ios).then_some(c["os"]["stdout"].as_str().unwrap_or("").trim());
        summary_valid(
            &summary,
            names.len(),
            &platform,
            exact_macos_version.or(if ios { simulator_runtime(lock)? } else { None }),
            ios.then_some(id.as_str()),
            (!ios).then_some(c["os_build"]["stdout"].as_str().unwrap_or("").trim()),
        )?;
        observations.extend(names.into_iter().map(|name| json!({"source":"native-evidence-receipt","role":role,"configuration":configuration,"test":{"name":name,"outcome":"Passed"},"runtime":summary["devicesAndConfigurations"][0]["device"],"tests_stdout_sha256":run["tests"]["stdout_sha256"]})));
    }
    Ok(observations)
}
pub(super) fn evaluate_matrix(
    candidate: &str,
    tree: &str,
    lock: &Value,
    evidence: &[Value],
) -> Result<Value> {
    require(
        candidate.len() == 40
            && candidate.bytes().all(|c| c.is_ascii_hexdigit())
            && tree.len() == 40
            && tree.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid candidate/tree identity",
    )?;
    require(
        evidence.len() == ROLES.len(),
        "exactly five matrix roles required",
    )?;
    let mut seen = BTreeSet::new();
    let mut observations = Vec::new();
    for entry in evidence {
        require(seen.insert(string(entry, "role")?), "duplicate matrix role")?;
        observations.extend(evaluate_entry(entry, candidate, tree, lock)?);
    }
    require(seen == ROLES.into_iter().collect(), "incomplete matrix")?;
    Ok(
        json!({"candidate_sha":candidate,"tree":tree,"scope":"CUR-004 synthetic native platform matrix only","observed_tests":observations,"production_status":"Blocked","evidence":evidence}),
    )
}

fn capture(root: &Path, program: &str, args: &[&str]) -> Result<Value> {
    capture_with(root, program, args, &[])
}
/// Builds the Rust staticlib into `<root>/target`, where `Package.swift`
/// links it from, whatever target directory the caller's environment names.
fn capture_rust_build(root: &Path) -> Result<Value> {
    let target = root.join("target");
    capture_with(
        root,
        "cargo",
        RUST_BUILD_ARGS,
        &[("CARGO_TARGET_DIR", target.as_path())],
    )
}
fn capture_with(root: &Path, program: &str, args: &[&str], env: &[(&str, &Path)]) -> Result<Value> {
    // All callers supply checked-in command templates, never artifact contents.
    let out = Command::new(program)
        .args(args)
        .envs(env.iter().copied())
        .current_dir(root)
        .output()
        .map_err(|e| format!("BLOCKED: {program}: {e}"))?;
    crate::report::record(Path::new(program), args, root, None, &out);
    let stdout = String::from_utf8(out.stdout).map_err(|e| e.to_string())?;
    let stderr = String::from_utf8(out.stderr).map_err(|e| e.to_string())?;
    Ok(
        json!({"program":program,"args":args,"exit":out.status.code(),"stdout_sha256":sha(stdout.as_bytes()),"stderr_sha256":sha(stderr.as_bytes()),"stdout":stdout,"stderr":stderr}),
    )
}
fn snapshot(root: &Path, linux: bool) -> Result<Value> {
    let mut value = json!({"head":capture(root,"git", &["rev-parse","HEAD"] )?,"tree":capture(root,"git", &["rev-parse","HEAD^{tree}"] )?,"status":capture(root,"git", STATUS_ARGS)?});
    if linux {
        value["native_absent"] = capture(root, "/bin/test", &["!", "-e", "native"])?;
    } else {
        let manifest = capture(
            root,
            "git",
            &["ls-tree", "-r", "--name-only", "HEAD", "--", "native"],
        )?;
        let mut files = Vec::new();
        for name in receipt(
            &manifest,
            "git",
            &["ls-tree", "-r", "--name-only", "HEAD", "--", "native"],
        )?
        .lines()
        {
            require(
                name.starts_with("native/") && !name.contains(".."),
                "invalid native input path",
            )?;
            files.push(json!({"path":name,"expected":capture(root,"git", &["show", &format!("HEAD:{name}")])?,"actual_sha256":sha(&fs::read(root.join(name)).map_err(|e| e.to_string())?)}));
        }
        value["native_manifest"] = manifest;
        value["native_files"] = json!(files);
    }
    Ok(value)
}
fn write_artifact(path: &Path, entry: &Value) -> Result<()> {
    fs::write(
        path,
        serde_json::to_vec_pretty(entry).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
pub(super) fn emit(root: &Path, role: &str) -> Result<PathBuf> {
    require(ROLES.contains(&role), "unknown emit role")?;
    let lock =
        read_json(&root.join("tools/versions.lock.json")).map_err(|e| format!("BLOCKED: {e}"))?;
    if role == "ios" && simulator_runtime(&lock)?.is_none() {
        destination(&lock, &Value::Null)?;
    }
    let before = snapshot(root, role == "linux")?;
    let candidate = receipt(&before["head"], "git", &["rev-parse", "HEAD"])?
        .trim()
        .to_owned();
    let tree = receipt(&before["tree"], "git", &["rev-parse", "HEAD^{tree}"])?
        .trim()
        .to_owned();
    snapshot_valid(&before, &candidate, &tree, role == "linux")?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let directory = format!("target/qualification/native-{nonce}-{}", std::process::id());
    fs::create_dir_all(root.join("target/qualification")).map_err(|e| e.to_string())?;
    fs::create_dir(root.join(&directory)).map_err(|e| e.to_string())?;
    let path = root.join(&directory).join("evidence.json");
    let mut entry = json!({"schema_version":1,"role":role,"directory":directory,"before":before,"commands":{},"runs":[]});
    let outcome: Result<()> = (|| {
        entry["commands"]["kernel"] = capture(root, "uname", &["-s"])?;
        let kernel = receipt(&entry["commands"]["kernel"], "uname", &["-s"])?.trim();
        require(
            kernel == if role == "linux" { "Linux" } else { "Darwin" },
            "wrong collector host OS",
        )?;
        if role == "linux" {
            entry["commands"]["arch"] = capture(root, "uname", &["-m"])?;
            entry["commands"]["rustc"] = capture(root, "rustc", &["-vV"])?;
            let target = linux_target(&entry["commands"])?.to_owned();
            entry["commands"]["build"] = capture(root, "cargo", &linux_build_args(&target))?;
        } else if role == "clt" {
            entry["commands"]["clt"] = capture(
                root,
                "/bin/test",
                &["-d", "/Library/Developer/CommandLineTools"],
            )?;
            receipt(
                &entry["commands"]["clt"],
                "/bin/test",
                &["-d", "/Library/Developer/CommandLineTools"],
            )?;
            entry["commands"]["test"] = capture(root, "cargo", &clt_test()?.1)?;
        } else {
            let c = &mut entry["commands"];
            for (key, program, args) in [
                ("os", "/usr/bin/sw_vers", vec!["-productVersion"]),
                ("os_build", "/usr/bin/sw_vers", vec!["-buildVersion"]),
                ("arch", "uname", vec!["-m"]),
                ("xcode", "/usr/bin/xcodebuild", vec!["-version"]),
                ("swift", "/usr/bin/xcrun", vec!["swift", "--version"]),
            ] {
                c[key] = capture(root, program, &args)?;
            }
            let ios = role == "ios";
            if ios && simulator_runtime(&lock)?.is_some() {
                c["simulator_runtimes"] = capture(
                    root,
                    "/usr/bin/xcrun",
                    &["simctl", "list", "runtimes", "-j"],
                )?;
                c["simulator_devices"] =
                    capture(root, "/usr/bin/xcrun", &["simctl", "list", "devices", "-j"])?;
            }
            let (dest, platform, _) = if ios {
                destination(&lock, c)?
            } else {
                (
                    "platform=macOS,arch=arm64".into(),
                    "macOS".into(),
                    String::new(),
                )
            };
            let sdk = if platform == "iOS Simulator" {
                "iphonesimulator"
            } else if ios {
                "iphoneos"
            } else {
                "macosx"
            };
            c["sdk"] = capture(
                root,
                "/usr/bin/xcrun",
                &["--sdk", sdk, "--show-sdk-version"],
            )?;
            apple_environment(c, role, &lock)?;
            // Both macOS configurations link the staticlib this build writes.
            if !ios {
                c["rust_build"] = capture_rust_build(root)?;
                require(c["rust_build"]["exit"] == 0, "Rust staticlib build failed")?;
            }
            let (scheme, plan) = if ios {
                ("CurrentsCapture", "CurrentsCaptureSynthetic")
            } else {
                ("CurrentsPlatformTests", "CurrentsSynthetic")
            };
            for configuration in ["Debug", "Release"] {
                let bundle = format!("{directory}/{configuration}.xcresult");
                let derived = format!("{directory}/DerivedData");
                let build = capture(
                    root,
                    "/usr/bin/xcodebuild",
                    &apple_args(scheme, plan, &dest, configuration, &derived, &bundle),
                )?;
                let mut run = json!({"configuration":configuration,"build":build});
                let succeeded = run["build"]["exit"] == 0;
                if succeeded {
                    for section in ["tests", "summary"] {
                        run[section] =
                            capture(root, "/usr/bin/xcrun", &result_args(section, &bundle))?;
                    }
                }
                entry["runs"].as_array_mut().unwrap().push(run);
                require(succeeded, "native test command failed")?;
            }
        }
        entry["after"] = snapshot(root, role == "linux")?;
        evaluate_entry(&entry, &candidate, &tree, &lock)?;
        Ok(())
    })();
    // Retain failures as failures. Incomplete artifacts cannot pass aggregation.
    write_artifact(&path, &entry)?;
    outcome.map_err(|e| format!("{e}; raw evidence: {}", path.display()))?;
    Ok(path)
}
pub(super) fn command(root: &Path, args: &[String]) -> Result<Value> {
    match args {
        [flag, role] if flag == "--emit" => {
            let path = emit(root, role)?;
            Err(format!("BLOCKED: collected {role} evidence at {}; complete same-candidate matrix aggregation still required. Production qualification remains Blocked.", path.display()))
        }
        [flag, paths @ ..] if flag == "--aggregate" => {
            require(paths.len() == 5, "--aggregate requires exactly five evidence.json paths")?;
            let before = snapshot(root, false)?;
            let candidate = receipt(&before["head"], "git", &["rev-parse", "HEAD"])?.trim();
            let tree = receipt(&before["tree"], "git", &["rev-parse", "HEAD^{tree}"])?.trim();
            snapshot_valid(&before, candidate, tree, false)?;
            let lock = read_json(&root.join("tools/versions.lock.json")).map_err(|e| format!("BLOCKED: {e}"))?;
            let mut evidence = Vec::new();
            let mut inputs = Vec::new();
            for path in paths {
                let bytes = fs::read(path).map_err(|e| format!("BLOCKED: {path}: {e}"))?;
                inputs.push(json!({"path":path,"sha256":sha(&bytes)}));
                evidence.push(serde_json::from_slice(&bytes).map_err(|e| format!("BLOCKED: {path}: {e}"))?);
            }
            let mut result = evaluate_matrix(candidate, tree, &lock, &evidence)?;
            snapshot_valid(&snapshot(root, false)?, candidate, tree, false)?;
            result["input_artifacts"] = json!(inputs);
            Ok(result)
        }
        _ => Err("BLOCKED: use --emit ROLE or --aggregate <five evidence.json paths>; no production mode".into()),
    }
}
