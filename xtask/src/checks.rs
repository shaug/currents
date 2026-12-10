//! Explicit verification registry. An unregistered check can never become green.
use crate::inventory::{self, Run, Suite};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, String>;
const MEMBERS: &[&str] = &[
    "types",
    "protocol",
    "cipher",
    "transfer",
    "domain",
    "accounting",
    "storage",
    "service",
    "planning",
    "acquisition",
    "ffi",
    "cli",
    "mcp",
    "verify",
];

pub(crate) fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .into()
}
/// `program` with `args` in `cwd`, using the given compiler when there is one.
pub(crate) fn command(program: &Path, args: &[&str], cwd: &Path, rustc: Option<&Path>) -> Command {
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd);
    if let Some(rustc) = rustc {
        command
            .env("RUSTC", rustc)
            .env("RUSTDOC", rustc.with_file_name("rustdoc"));
    }
    command
}
pub(crate) fn output(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    rustc: Option<&Path>,
) -> Result<Output> {
    command(program, args, cwd, rustc)
        .output()
        .map_err(|e| format!("BLOCKED: {}: {e}", program.display()))
}
pub(crate) fn checked(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    rustc: Option<&Path>,
) -> Result<String> {
    let out = output(program, args, cwd, rustc)?;
    recorded(program, args, cwd, rustc, &out)
}
/// Records a finished command as evidence. Call it on the thread that builds the
/// report, because the report's command list is thread-local.
pub(crate) fn recorded(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    rustc: Option<&Path>,
    out: &Output,
) -> Result<String> {
    crate::report::record(program, args, cwd, rustc, out);
    let evidence_dir = root().join("target/qualification");
    fs::create_dir_all(&evidence_dir).map_err(|e| e.to_string())?;
    let record = json!({"program":program,"args":args,"cwd":cwd,"rustc":rustc,"exit":out.status.code(),"stdout":String::from_utf8_lossy(&out.stdout),"stderr":String::from_utf8_lossy(&out.stderr)});
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(evidence_dir.join("commands.jsonl"))
        .map_err(|e| e.to_string())?;
    writeln!(log, "{record}").map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "{} {} failed ({}):\n{}\n{}",
            program.display(),
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
pub(crate) fn cargo(args: &[&str]) -> Result<String> {
    checked(Path::new("cargo"), args, &root(), None)
}
pub(crate) fn read_json(path: &Path) -> Result<Value> {
    serde_json::from_slice(&fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?)
        .map_err(|e| format!("{}: {e}", path.display()))
}
pub(crate) fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn metadata(manifest: &Path) -> Result<Value> {
    let text = cargo(&[
        "metadata",
        "--offline",
        "--no-deps",
        "--format-version",
        "1",
        "--manifest-path",
        manifest.to_str().ok_or("invalid path")?,
    ])?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}
fn packages(meta: &Value) -> Result<&Vec<Value>> {
    meta["packages"]
        .as_array()
        .ok_or_else(|| "missing Cargo packages".into())
}
fn workspace() -> Result<Value> {
    let meta = metadata(&root().join("Cargo.toml"))?;
    let found: BTreeSet<_> = packages(&meta)?
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    let mut expected: BTreeSet<String> = MEMBERS.iter().map(|n| format!("currents-{n}")).collect();
    expected.insert("xtask".into());
    if found != expected.iter().map(String::as_str).collect() {
        return Err("workspace membership differs from C01".into());
    }
    for p in packages(&meta)? {
        if p["publish"] != json!([]) {
            return Err(format!("{} must set publish=false", p["name"]));
        }
        if p["edition"] != "2024" {
            return Err(format!("{} must use edition 2024", p["name"]));
        }
    }
    Ok(json!({"members":found,"publish":false,"edition":"2024"}))
}
fn allowed_internal(name: &str) -> &'static [&'static str] {
    match name {
        "currents-types" => &[],
        "currents-protocol" => &["currents-types"],
        // Planning reads the forecast inputs the service gathers with domain
        // engines (C12), so it never reaches domain code itself.
        "currents-domain" | "currents-planning" | "currents-acquisition" => &["currents-types"],
        // Accounting sorts its writer transaction's driver errors with cipher's
        // `CipherError::of`, as storage sorts every read.
        "currents-accounting" => &["currents-types", "currents-cipher"],
        "currents-cipher" => &[],
        "currents-transfer" => &["currents-types", "currents-protocol", "currents-cipher"],
        "currents-storage" => &["currents-types", "currents-accounting", "currents-cipher"],
        "currents-service" => &[
            "currents-types",
            "currents-protocol",
            "currents-domain",
            "currents-planning",
            "currents-storage",
            "currents-acquisition",
        ],
        "currents-ffi" | "currents-cli" | "currents-mcp" => {
            &["currents-service", "currents-protocol"]
        }
        "currents-verify" => &[
            "currents-cipher",
            "currents-service",
            "currents-storage",
            "currents-protocol",
            "currents-types",
        ],
        _ => &[],
    }
}
// C01 gives cipher exclusive key/profile/sys ownership, not exclusive SQLx use.
// Trusted storage/accounting need SQLx for the C04 native-pool/schema bridge.
fn sqlite_dependency_allowed(name: &str, dependency: &str) -> bool {
    if dependency == "libsqlite3-sys" {
        return name == "currents-cipher";
    }
    if dependency.starts_with("sqlx") {
        return name == "currents-cipher"
            || (dependency == "sqlx"
                && matches!(name, "currents-storage" | "currents-accounting"));
    }
    true
}

fn direction(manifest: &Path) -> Result<Value> {
    refuse_forbidden(&metadata(manifest)?)?;
    Ok(json!({"manifest":manifest,"dependency_direction":"accepted"}))
}
/// Fails on the first shipped dependency of a Currents package that the
/// layering rules forbid. `meta` is `cargo metadata` output.
fn refuse_forbidden(meta: &Value) -> Result<()> {
    for p in packages(meta)? {
        let name = p["name"].as_str().ok_or("missing package name")?;
        if !name.starts_with("currents-") {
            continue;
        }
        for dep in p["dependencies"].as_array().ok_or("missing dependencies")? {
            // Dev-only dependencies do not ship; build dependencies still matter.
            if dep["kind"] == "dev" {
                continue;
            }
            let d = dep["name"].as_str().ok_or("missing dependency name")?;
            let pure = matches!(
                name,
                "currents-types" | "currents-domain" | "currents-planning"
            );
            let safe = matches!(
                d,
                "serde"
                    | "serde_json"
                    | "time"
                    | "thiserror"
                    | "uuid"
                    | "num-bigint"
                    | "num-traits"
                    | "sha2"
                    | "jiff"
                    | "jiff-tzdb"
            );
            let network = matches!(d, "reqwest" | "hyper" | "ureq" | "curl" | "isahc" | "surf");
            let forbidden = network
                || (d.starts_with("currents-") && !allowed_internal(name).contains(&d))
                || (pure && !d.starts_with("currents-") && !safe)
                || (d == "doubleentry" && name != "currents-accounting")
                || !sqlite_dependency_allowed(name, d)
                || (name == "currents-cipher"
                    && !matches!(d, "sqlx" | "libsqlite3-sys" | "zeroize"))
                || (name == "currents-verify"
                    && (d.starts_with("objc") || d.starts_with("core-foundation")));
            if forbidden {
                return Err(format!("forbidden dependency: {name} -> {d}"));
            }
        }
    }
    Ok(())
}
fn inventory(path: &Path, artifact_root: Option<&Path>) -> Result<Value> {
    let data = read_json(path)?;
    if data["schema_version"] != 1 {
        return Err("unsupported pin inventory schema".into());
    }
    let entries = data["artifacts"].as_array().ok_or("missing artifacts")?;
    if entries.is_empty() {
        return Err("BLOCKED: zero pinned local artifacts; supply the qualified tool/source cache inventory".into());
    }
    let mut names = BTreeSet::new();
    let mut evidence = vec![];
    for entry in entries {
        let field = |key| {
            entry[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("missing artifact {key}"))
        };
        let name = field("name")?;
        if !names.insert(name) {
            return Err(format!("duplicate artifact: {name}"));
        }
        let version = field("version")?;
        if version == "latest" || version.contains(['*', '^', '~']) {
            return Err(format!("unqualified version: {name}"));
        }
        let source = field("source")?;
        if !source.starts_with("https://") {
            return Err(format!("source must be HTTPS: {name}"));
        }
        let digest = field("sha256")?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(format!("invalid checksum: {name}"));
        }
        let artifact = artifact_root
            .unwrap_or_else(|| path.parent().unwrap_or(Path::new(".")))
            .join(field("path")?);
        let bytes = fs::read(&artifact).map_err(|e| format!("missing artifact {name}: {e}"))?;
        if sha(&bytes) != digest {
            return Err(format!("checksum mismatch: {name}"));
        }
        evidence.push(json!({"name":name,"version":version,"source":source,"sha256":digest}));
    }
    Ok(json!({"artifacts":evidence}))
}
fn msrv_tools() -> Result<(PathBuf, PathBuf, String)> {
    let bin = env::var_os("CURRENTS_MSRV_BIN")
        .ok_or("BLOCKED: set CURRENTS_MSRV_BIN to the verified Rust 1.94.0 bin directory")?;
    let rustc = PathBuf::from(&bin).join("rustc");
    let cargo = PathBuf::from(bin).join("cargo");
    let version = checked(&rustc, &["--version"], &root(), None)?;
    if !version.starts_with("rustc 1.94.0 ") {
        return Err(format!("wrong MSRV compiler: {version}"));
    }
    checked(&cargo, &["--version"], &root(), None)?;
    Ok((cargo, rustc, version))
}
pub(crate) fn check_native_environment() -> Result<()> {
    for (key, _) in env::vars_os() {
        let key = key.to_string_lossy();
        if key.ends_with("OPENSSL_DIR")
            || key.ends_with("OPENSSL_NO_VENDOR")
            || key.ends_with("OPENSSL_LIB_DIR")
            || key.ends_with("OPENSSL_INCLUDE_DIR")
            || key == "LIBSQLITE3_SYS_USE_PKG_CONFIG"
            || key == "SQLITE3_LIB_DIR"
            || key == "SQLITE3_INCLUDE_DIR"
        {
            return Err(format!(
                "BLOCKED: clear native provider override {key} before qualification"
            ));
        }
    }
    Ok(())
}
enum CorePhase {
    Build,
    Test,
    NativeDriver,
}

impl CorePhase {
    fn run<T>(self, enabled: bool, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        if !enabled {
            return operation();
        }
        let label = match self {
            Self::Build => "workspace-build",
            Self::Test => "workspace-test",
            Self::NativeDriver => "native-driver",
        };
        // Best-effort diagnostics must not change command results or captured evidence.
        let _ = writeln!(std::io::stderr().lock(), "core phase={label} start");
        let start = Instant::now();
        let result = operation();
        let status = if result.is_ok() { "ok" } else { "error" };
        let _ = writeln!(
            std::io::stderr().lock(),
            "core phase={label} finish status={status} duration_ms={}",
            start.elapsed().as_millis()
        );
        result
    }
}

fn ci_core_phases(has_manifest: bool) -> bool {
    !has_manifest
        && env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && env::var("CURRENTS_CI_CORE_PHASES").as_deref() == Ok("1")
}

fn core(msrv: bool, manifest: Option<&Path>) -> Result<Value> {
    let phases = ci_core_phases(manifest.is_some());
    check_native_environment()?;
    // A fixture run is nested inside a test, so it must not take the CI runner's shard.
    let shard = match manifest {
        Some(_) => crate::test_pool::Shard::ALL,
        None => crate::test_pool::Shard::from_env()?,
    };
    let (program, rustc, version) = if msrv {
        let (c, r, v) = msrv_tools()?;
        (c, Some(r), v)
    } else {
        (
            PathBuf::from("cargo"),
            None,
            checked(Path::new("rustc"), &["--version"], &root(), None)?,
        )
    };
    if !msrv && !version.starts_with("rustc 1.99.0 ") {
        return Err(format!("wrong release compiler: {version}"));
    }
    let manifest = manifest
        .map(|path| path.to_str().ok_or("invalid manifest path"))
        .transpose()?;
    let mut build = vec!["build", "--locked", "--workspace", "--all-targets"];
    if let Some(path) = manifest {
        build.extend(["--manifest-path", path]);
    }
    let text = CorePhase::Build.run(phases, || {
        checked(&program, &build, &root(), rustc.as_deref())
    })?;
    let mut evidence = vec![json!({"command":build,"stdout_sha256":sha(text.as_bytes())})];
    // Same tests as `cargo test --workspace`, one test per process. Only the
    // MSRV lane runs the doctests; the docs job runs them on the release compiler.
    evidence.push(CorePhase::Test.run(phases, || {
        crate::test_pool::run(&program, rustc.as_deref(), manifest, phases, msrv, shard)
    })?);
    let driver = if manifest.is_none() && shard.is_first() {
        Some(
            CorePhase::NativeDriver
                .run(phases, || crate::cipher::driver(&program, rustc.as_deref()))?,
        )
    } else {
        None
    };
    Ok(
        json!({"compiler":version.trim(),"commands":evidence,"driver":driver,"host":env::consts::OS,"arch":env::consts::ARCH}),
    )
}
/// A suite qualifies only when it lists its required tests (exactly them,
/// for an exact suite) and every one of them ran and passed. An ignored or
/// failed test fails the suite.
fn ticket_suite(ticket: &str, suite: &Suite, list: &str, run: &str) -> Result<()> {
    let listed = list.lines().filter_map(|line| line.strip_suffix(": test"));
    if let Some(why) = suite.drift(listed) {
        return Err(format!("{ticket} inventory mismatch: {why}"));
    }
    let required = suite.tests;
    let target = suite.label();
    let counted = if suite.exact {
        run.contains(&format!("{} passed; 0 failed; 0 ignored;", required.len()))
    } else {
        run.contains("test result: ok.") && run.contains("; 0 failed; 0 ignored;")
    };
    if !counted
        || required
            .iter()
            .any(|test| !run.contains(&format!("test {test} ... ok")))
    {
        return Err(format!(
            "{ticket} incomplete qualification in {target}: {run}"
        ));
    }
    Ok(())
}
/// Lists and runs one suite, passing `libtest` to the test binary, and fails
/// unless it qualifies. Returns the run's output.
pub(crate) fn run_suite(ticket: &str, suite: &Suite, libtest: &[&str]) -> Result<String> {
    let mut selector = vec!["test", "--locked", "-p", suite.package];
    let library = suite.package.replace('-', "_");
    if suite.package == "xtask" {
        // xtask is a binary; its unit tests live in the binary target.
        selector.extend(["--bin", "xtask"]);
    } else if suite.target == library {
        selector.push("--lib");
    } else {
        selector.extend(["--test", suite.target]);
    }
    if !suite.filter.is_empty() {
        selector.push(suite.filter);
    }
    let list = cargo(&[&selector[..], &["--", "--list"]].concat())?;
    let run = if libtest.is_empty() {
        cargo(&selector)?
    } else {
        cargo(&[&selector[..], &["--"], libtest].concat())?
    };
    ticket_suite(ticket, suite, &list, &run)?;
    Ok(run)
}
/// The one suite `ticket` requires from `package`'s `target`, listed and run.
pub(crate) fn run_named(
    ticket: &str,
    package: &str,
    target: &str,
    libtest: &[&str],
) -> Result<(&'static Suite, String)> {
    let suite = inventory::suite(ticket, package, target)?;
    let run = run_suite(&ticket.replace('-', ""), suite, libtest)?;
    Ok((suite, run))
}
/// Runs the ticket's gate as `inventory::GATES` lists it. A suites gate hashes
/// its files, then lists and runs each suite and fails unless every one
/// qualifies.
fn ticket(name: &str) -> Result<Value> {
    let gate = inventory::gate(name)
        .ok_or_else(|| format!("BLOCKED: no registered test suite for {name}"))?;
    let libtest = match gate.run {
        Run::Suites(libtest) => libtest,
        Run::Native => return crate::native::qualify(&root()),
        Run::Cipher => return crate::cipher::qualify(),
    };
    let files = gate
        .files
        .iter()
        .map(|path| {
            let bytes = fs::read(root().join(path)).map_err(|e| format!("{path}: {e}"))?;
            Ok(json!({"path":path,"sha256":sha(&bytes)}))
        })
        .collect::<Result<Vec<_>>>()?;
    let label = name.replace('-', "");
    let mut suites = Vec::new();
    for suite in inventory::suites(name)? {
        let run = run_suite(&label, suite, libtest)?;
        suites.push(json!({"package":suite.package,"target":suite.target,"assertions":suite.tests,"output_sha256":sha(run.as_bytes())}));
    }
    Ok(json!({"ticket":name,"suites":suites,"files":files}))
}
pub(crate) fn native_source() -> Result<Value> {
    let text = cargo(&["metadata", "--locked", "--format-version", "1"])?;
    let meta: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let packages = packages(&meta)?;
    let sys: Vec<_> = packages
        .iter()
        .filter(|p| p["name"] == "libsqlite3-sys")
        .collect();
    if sys.len() != 1 || sys[0]["version"] != "0.37.0" || !sys[0]["source"].is_null() {
        return Err("native source must use exactly the private sys0.37 adaptation".into());
    }
    let expected = root().join("vendor/libsqlite3-sys/Cargo.toml");
    if sys[0]["manifest_path"].as_str() != expected.to_str() {
        return Err("unexpected sys manifest path".into());
    }
    let inventory = read_json(&root().join("tools/versions.lock.json"))?;
    let native = &inventory["native_source"];
    let source = packages
        .iter()
        .find(|p| p["name"] == "sqlcipher-src")
        .ok_or("missing fixed native source package")?;
    if source["version"] != native["version"] {
        return Err("native source version mismatch".into());
    }
    let manifest = PathBuf::from(
        source["manifest_path"]
            .as_str()
            .ok_or("missing source manifest")?,
    );
    for (name, digest) in native["files"]
        .as_object()
        .ok_or("missing source file inventory")?
    {
        let bytes = fs::read(manifest.parent().unwrap().join(name)).map_err(|e| e.to_string())?;
        if digest.as_str() != Some(sha(&bytes).as_str()) {
            return Err(format!("native source checksum mismatch: {name}"));
        }
    }
    Ok(
        json!({"sys_manifest":expected,"source":native,"scope":"fixed upstream source bytes and one native stack; runtime behavior separately tested"}),
    )
}
/// The policy checks. In CI, the docs job runs the docs gate and the core gate
/// runs every CUR-001 test, so `ci` leaves those two out.
fn quality_checks(ci: bool) -> Result<Value> {
    native_source()?;
    workspace()?;
    direction(&root().join("Cargo.toml"))?;
    cargo(&["fmt", "--all", "--", "--check"])?;
    crate::quality::command_with_flags(
        &[
            "clippy",
            "--locked",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
        &root(),
        false,
    )?;
    crate::quality::all(!ci)?;
    if ci {
        return Ok(json!({"docs":"docs job","cur_001":"core gate"}));
    }
    ticket("CUR-001")
}
fn quality() -> Result<Value> {
    let tests = quality_checks(false)?;
    Ok(json!({"tests":tests,"core":core(false, None)?}))
}
fn quality_ci() -> Result<Value> {
    let tests = quality_checks(true)?;
    Ok(
        json!({"tests":tests,"scope":"PR policy checks only; core, docs and CUR-001 run in their own jobs"}),
    )
}
/// The value after `name` in `args`, if `name` is there.
pub(crate) fn option(args: &[String], name: &str) -> Result<Option<PathBuf>> {
    let Some(i) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    args.get(i + 1)
        .map(PathBuf::from)
        .map(Some)
        .ok_or_else(|| format!("missing {name} value"))
}
/// Writes the C14 header that cbindgen generates from currents-ffi.
fn generate_header() -> Result<Value> {
    let header = crate::quality::header()?;
    let path = root().join(crate::quality::HEADER);
    fs::create_dir_all(path.parent().ok_or("header has no directory")?)
        .map_err(|e| e.to_string())?;
    fs::write(&path, &header).map_err(|e| e.to_string())?;
    Ok(json!({"header":crate::quality::HEADER,"sha256":sha(&header)}))
}
pub fn run(args: Vec<String>) -> Result<()> {
    if args == ["household-readiness"] {
        return crate::readiness::inspect_stdin();
    }
    let command = args.first().map(String::as_str).unwrap_or("");
    let gate = args.get(1).map(String::as_str).unwrap_or("");
    for (program, version_args) in [
        ("rustc", &["-vV"][..]),
        ("cargo", &["--version"][..]),
        ("cc", &["--version"][..]),
    ] {
        let _ = checked(Path::new(program), version_args, &root(), None);
    }
    let result = (|| {
        match (command,gate) {
        ("ticket",name)=>ticket(name),
        ("check","quality")=>quality(), ("check","quality-ci")=>quality_ci(), ("check","core")=>core(false, None), ("check","msrv")=>core(true, None),
        ("check","docs")=>crate::quality::docs(None),
        ("generate","header")=>generate_header(),
        ("check","privacy")=>crate::quality::privacy(&root()),
        ("qualify", "format"|"compile"|"lints"|"allowlist"|"nested-cargo"|"outbound"|"bare-refusals"|"schema-drift"|"workflow-security"|"privacy"|"docs"|"generated-drift"|"doc-links"|"dependencies")=>crate::quality::qualify(gate, &args),
        ("qualify","workspace")=>workspace(),
        ("qualify","native-platform")=>crate::native::command(&root(), &args[2..]),
        ("qualify","financekit")=>crate::financekit_gate::qualify(&args[2..]),
        ("qualify","household-inputs")=>ticket("CUR-047"),
        ("qualify","native-source")=>native_source(),
        ("qualify","cipher")=>crate::cipher::qualify(),
        ("qualify","dependency-direction")=>direction(&option(&args,"--manifest-path")?.unwrap_or(root().join("Cargo.toml"))),
        ("qualify","pin-inventory")=>inventory(&option(&args,"--inventory")?.unwrap_or(root().join("tools/versions.lock.json")), option(&args,"--artifact-root")?.as_deref()),
        ("qualify","msrv") if args.iter().any(|s|s=="--probe")=>msrv_tools().map(|(_,_,v)|json!({"compiler":v.trim(),"scope":"compiler identity only; not a production feature qualification"})),
        ("qualify","msrv")=>core(true, option(&args,"--manifest-path")?.as_deref()),
        ("check","native"|"security"|"deep"|"release"|"all") | ("gates",_)=>Err(format!("BLOCKED: {command} {gate} requires suites registered by later owning tickets")),
        _=>Err(format!("BLOCKED: unregistered command: {}",args.join(" "))),
    }
    })();
    let head = checked(Path::new("git"), &["rev-parse", "HEAD"], &root(), None)
        .unwrap_or_else(|_| "unknown".into());
    let dirty = checked(Path::new("git"), &["status", "--porcelain"], &root(), None)
        .map(|s| !s.is_empty())
        .unwrap_or(true);
    // FinanceKit accepts no private input; do not persist rejected argument values.
    let report_args = if command == "qualify" && gate == "financekit" && args.len() > 2 {
        vec![
            "qualify".into(),
            "financekit".into(),
            "[unsupported arguments redacted]".into(),
        ]
    } else {
        args.clone()
    };
    let report = crate::report::build(&root(), &report_args, &head, dirty, &result);
    let report_dir = root().join("target/qualification");
    fs::create_dir_all(&report_dir).map_err(|e| e.to_string())?;
    let report_bytes = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    let filename = format!(
        "report-{}-{}.json",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id()
    );
    fs::write(report_dir.join(filename), report_bytes).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    result.map(|_| ())
}

#[cfg(test)]
mod ticket_gate_tests {
    use super::ticket_suite;
    use crate::inventory::{SUITES, Suite};
    fn list(names: &[&str]) -> String {
        let mut text: String = names.iter().map(|name| format!("{name}: test\n")).collect();
        text.push_str(&format!("\n{} tests, 0 benchmarks\n", names.len()));
        text
    }
    fn run(results: &[(&str, &str)]) -> String {
        let count = |outcome| results.iter().filter(|(_, r)| *r == outcome).count();
        let mut text: String = results
            .iter()
            .map(|(name, outcome)| format!("test {name} ... {outcome}\n"))
            .collect();
        let verdict = if count("FAILED") == 0 { "ok" } else { "FAILED" };
        text.push_str(&format!(
            "\ntest result: {verdict}. {} passed; {} failed; {} ignored; 0 measured; 0 filtered out\n",
            count("ok"),
            count("FAILED"),
            count("ignored")
        ));
        text
    }
    /// A suite passes only when every required test is listed and passes, and
    /// an exact suite also refuses a test its inventory does not list.
    fn requires_inventory(suite: &Suite) {
        let required = suite.tests;
        let check = |listed: &[&str], results: &[(&str, &str)]| {
            ticket_suite("CUR900", suite, &list(listed), &run(results))
        };
        let passing: Vec<_> = required.iter().map(|test| (*test, "ok")).collect();
        assert_eq!(check(required, &passing), Ok(()));
        let last = required.len() - 1;
        // A listed test renamed, or missing from the target.
        let renamed = format!("{}_renamed", required[last]);
        let mut renamed_list = required.to_vec();
        renamed_list[last] = &renamed;
        let mut renamed_run = passing.clone();
        renamed_run[last].0 = &renamed;
        assert!(check(&renamed_list, &renamed_run).is_err());
        assert!(check(&required[..last], &passing[..last]).is_err());
        // An extra test that the inventory does not list.
        let extra = format!("{}_extra", required[last]);
        let mut extra_list = required.to_vec();
        extra_list.push(&extra);
        let mut extra_run = passing.clone();
        extra_run.push((&extra, "ok"));
        assert_eq!(check(&extra_list, &extra_run).is_err(), suite.exact);
        // A listed test that is ignored or fails.
        for outcome in ["ignored", "FAILED"] {
            let mut results = passing.clone();
            results[last].1 = outcome;
            assert!(check(required, &results).is_err());
        }
    }
    #[test]
    fn every_gate_requires_its_inventory() {
        for suite in SUITES {
            requires_inventory(suite);
        }
    }
}

#[cfg(test)]
mod cipher_direction_tests {
    use super::sqlite_dependency_allowed;
    #[test]
    fn service_consumes_c03_without_native_access() {
        assert!(super::allowed_internal("currents-service").contains(&"currents-protocol"));
        assert_eq!(
            super::allowed_internal("currents-protocol"),
            ["currents-types"]
        );
        assert!(!super::allowed_internal("currents-service").contains(&"currents-accounting"));
        assert!(!sqlite_dependency_allowed("currents-service", "sqlx"));
    }
    #[test]
    fn verifier_key_plumbing_does_not_grant_sql_or_native_access() {
        assert!(super::allowed_internal("currents-verify").contains(&"currents-cipher"));
        assert!(!super::allowed_internal("currents-verify").contains(&"currents-accounting"));
        for dependency in ["sqlx", "sqlx-core", "sqlx-sqlite", "libsqlite3-sys"] {
            assert!(!sqlite_dependency_allowed("currents-verify", dependency));
        }
    }
    #[test]
    fn private_adapter_sqlx_edges_only() {
        for name in ["currents-storage", "currents-accounting"] {
            assert!(sqlite_dependency_allowed(name, "sqlx"));
            assert!(!sqlite_dependency_allowed(name, "libsqlite3-sys"));
            assert!(!sqlite_dependency_allowed(name, "sqlx-sqlite"));
        }
        for name in [
            "currents-types",
            "currents-domain",
            "currents-service",
            "currents-transfer",
        ] {
            assert!(!sqlite_dependency_allowed(name, "sqlx"));
            assert!(!sqlite_dependency_allowed(name, "libsqlite3-sys"));
        }
        for dependency in ["sqlx", "sqlx-core", "sqlx-sqlite", "libsqlite3-sys"] {
            assert!(sqlite_dependency_allowed("currents-cipher", dependency));
        }
    }
}

#[cfg(test)]
mod planning_direction_tests {
    use super::refuse_forbidden;
    use serde_json::{Value, json};
    /// `cargo metadata` output for one package and its shipped dependencies.
    fn package(name: &str, dependencies: &[&str]) -> Value {
        let dependencies: Vec<_> = dependencies
            .iter()
            .map(|d| json!({"name": d, "kind": null}))
            .collect();
        json!({"packages": [{"name": name, "dependencies": dependencies}]})
    }
    #[test]
    fn planning_depends_only_on_types() {
        let planning = ["currents-types", "jiff", "jiff-tzdb", "sha2"];
        assert_eq!(
            refuse_forbidden(&package("currents-planning", &planning)),
            Ok(())
        );
        for engine in [
            "currents-domain",
            "currents-storage",
            "currents-accounting",
            "currents-service",
        ] {
            assert_eq!(
                refuse_forbidden(&package("currents-planning", &[engine])),
                Err(format!(
                    "forbidden dependency: currents-planning -> {engine}"
                ))
            );
        }
    }
    #[test]
    fn service_gathers_forecast_inputs_with_domain_and_planning() {
        let service = ["currents-domain", "currents-planning", "currents-storage"];
        assert_eq!(
            refuse_forbidden(&package("currents-service", &service)),
            Ok(())
        );
    }
}

#[cfg(test)]
mod network_direction_tests {
    use super::refuse_forbidden;
    use serde_json::{Value, json};
    /// `cargo metadata` output for `name` with one dependency of `kind`.
    fn depends(name: &str, dependency: &str, kind: Option<&str>) -> Value {
        json!({"packages": [{
            "name": name,
            "dependencies": [{"name": dependency, "kind": kind}],
        }]})
    }
    #[test]
    fn cur_049_3_network_dependencies() {
        for (name, dependency, kind) in [
            ("currents-storage", "reqwest", None),
            ("currents-acquisition", "hyper", Some("build")),
        ] {
            assert_eq!(
                refuse_forbidden(&depends(name, dependency, kind)),
                Err(format!("forbidden dependency: {name} -> {dependency}"))
            );
            assert_eq!(
                refuse_forbidden(&depends(name, dependency, Some("dev"))),
                Ok(())
            );
        }
    }
}
