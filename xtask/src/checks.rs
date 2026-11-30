//! Explicit verification registry. An unregistered check can never become green.
use crate::inventory::{self, Suite};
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
pub(crate) fn output(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    rustc: Option<&Path>,
) -> Result<Output> {
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd);
    if let Some(rustc) = rustc {
        command
            .env("RUSTC", rustc)
            .env("RUSTDOC", rustc.with_file_name("rustdoc"));
    }
    command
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
fn read_json(path: &Path) -> Result<Value> {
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
    let meta = metadata(manifest)?;
    for p in packages(&meta)? {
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
                    | "num-integer"
                    | "num-traits"
                    | "sha2"
                    | "jiff"
                    | "jiff-tzdb"
            );
            let forbidden = (d.starts_with("currents-") && !allowed_internal(name).contains(&d))
                || (pure && !d.starts_with("currents-") && !safe)
                || (d == "doubleentry" && name != "currents-accounting")
                || !sqlite_dependency_allowed(name, d)
                || (name == "currents-cipher"
                    && !matches!(
                        d,
                        "sqlx"
                            | "sqlx-core"
                            | "sqlx-sqlite"
                            | "libsqlite3-sys"
                            | "zeroize"
                            | "secrecy"
                    ))
                || (name == "currents-verify"
                    && (d == "reqwest"
                        || d.starts_with("objc")
                        || d.starts_with("core-foundation")));
            if forbidden {
                return Err(format!("forbidden dependency: {name} -> {d}"));
            }
        }
    }
    Ok(json!({"manifest":manifest,"dependency_direction":"accepted"}))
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
    // Same tests and doctests as `cargo test --workspace`, one test per process.
    evidence.push(CorePhase::Test.run(phases, || {
        crate::test_pool::run(&program, rustc.as_deref(), manifest, phases, shard)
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
    if suite.target == library {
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
/// Lists and runs each of a ticket's suites, and fails unless every one qualifies.
fn ticket_suites(ticket: &str) -> Result<Vec<Value>> {
    let label = ticket.replace('-', "");
    let mut evidence = Vec::new();
    for suite in inventory::of(ticket) {
        let run = run_suite(&label, suite, &[])?;
        evidence.push(json!({"package":suite.package,"target":suite.target,"assertions":suite.tests,"output_sha256":sha(run.as_bytes())}));
    }
    Ok(evidence)
}
fn ticket_cur_016() -> Result<Value> {
    Ok(json!({
        "ticket":"CUR-016",
        "suites":ticket_suites("CUR-016")?,
        "fixture_sha256":sha(&fs::read(root().join("fixtures/journeys/s4/date-floor.json")).map_err(|e| e.to_string())?),
        "reinterpretation_fixture_sha256":sha(&fs::read(root().join("fixtures/journeys/s5/reinterpretation.json")).map_err(|e| e.to_string())?),
        "scope":"synthetic correction and segment replacement through encrypted C04/C05/C06 and the feature-gated trusted-host path; no command route or production activation"
    }))
}
fn ticket_cur_017() -> Result<Value> {
    Ok(json!({
        "ticket":"CUR-017",
        "suites":ticket_suites("CUR-017")?,
        "offsetting_omissions_fixture_sha256":sha(&fs::read(root().join("fixtures/journeys/s9/offsetting-omissions.json")).map_err(|e| e.to_string())?),
        "circular_anchor_fixture_sha256":sha(&fs::read(root().join("fixtures/journeys/s9/circular-anchor.json")).map_err(|e| e.to_string())?),
        "scope":"synthetic reconciliation claim records through the encrypted writer and replay, and in-process Activity, Balance, Holdings and Relationship claim evaluation, confirmation and applicability, with holdings claims partial until journal quantities exist; no command route"
    }))
}
fn ticket_cur_018() -> Result<Value> {
    Ok(json!({
        "ticket":"CUR-018",
        "suites":ticket_suites("CUR-018")?,
        "source_precedence_fixture_sha256":sha(&fs::read(root().join("fixtures/journeys/position/source-precedence.json")).map_err(|e| e.to_string())?),
        "transfer_overlap_fixture_sha256":sha(&fs::read(root().join("fixtures/journeys/position/transfer-overlap.json")).map_err(|e| e.to_string())?),
        "scope":"synthetic effective-dated dataset policy revisions with replay re-admission and the governing-policy lookup, and in-process per-component position selection by source as-of boundary with the anchored balance or known movements, freshness labels, pending activity, the selected sources' reported coverage and unrecorded balance discrepancies, and the household aggregate at exact governing ownership shares in the reporting currency with named omissions, catalog overlap declarations so the aggregate counts a brokerage total or its parts, never both, transfer membership from allocated source lines and complete coverage so in-flight funds count once as an exact amount, a range or an indeterminate total, and per-component explanations of the selection inputs at the same read basis, answered with position queries through the encrypted service's DomainPlanner, and owner dataset policy commands whose preview lists the components whose position changes, submitted through the same planner; synthetic datasets only, no production activation"
    }))
}
fn ticket_cur_019() -> Result<Value> {
    Ok(json!({
        "ticket":"CUR-019",
        "suites":ticket_suites("CUR-019")?,
        "processor_change_fixture_sha256":sha(&fs::read(root().join("fixtures/journeys/s6/processor-change.json")).map_err(|e| e.to_string())?),
        "scope":"synthetic owner parties, aliases, categories, tags and notes as versioned organization records, and owner party, category and tag values on legs as versioned assignments, with preserve, replace and clear, replay validation and the current owner value query, and precedence resolution of each leg field from the owner value, then the provider proposal through exact-text aliases and reported categories on the latest source revision, then unknown, with explicit alias conflicts and the exact legs an alias change moves, and local organization proposals kept with their input fields, model, rule context and outputs, which hold no grant and set a value only when the owner adopts one, and versioned account and dataset rules on account and exact reported fields, ranked by priority within their tier, whose bulk preview lists the exact changed, held and conflicting legs and whose plan writes one rule-sourced assignment per changed leg, which replay recomputes; a later rule version never changes an adopted value; no grants, remote AI, splits by rule or command route"
    }))
}
fn ticket_cur_021() -> Result<Value> {
    Ok(json!({
        "ticket":"CUR-021",
        "suites":ticket_suites("CUR-021")?,
        "scope":"synthetic security, security unit, control role and position declarations with replay, the ordinary adoption and association refusal of security units, buy and sale trades with cash and quantity in one entry, explicit missing sides, a position holdings read, the correction and segment refusal of quantity postings, synthetic holdings snapshots with versioned absence assertions that change no quantity, reinvested dividends as a linked income and buy pair that corrections and segment replacements refuse to change, splits that change quantity and basis but no carrying amount, distinct cash in lieu, unsupported corporate actions kept unresolved, synthetic prices with a quantity basis, and a valuation read that values a position only on a compatible price basis and keeps source totals as separate assertions, with allocation by known value and source value history, and quantity openings from snapshot holdings with unknown cost under the cash opening boundary, with quantity segment replacement by activity drafts refused, and security transfers between household accounts through a clearing account in the security's unit, which keep the carrying amount at the source and list each transfer with unknown cost; no FX, basis, carrying-amount transfer, quantity backfill or command route"
    }))
}
fn ticket_cur_022() -> Result<Value> {
    let fixture = |path: &str| -> Result<String> {
        Ok(sha(&fs::read(root().join(path)).map_err(|e| e.to_string())?))
    };
    Ok(json!({
        "ticket":"CUR-022",
        "suites":ticket_suites("CUR-022")?,
        "cash_fixture_sha256":fixture("fixtures/investments/basis/cash-b.csv")?,
        "quantity_fixture_sha256":fixture("fixtures/investments/basis/quantity-q.csv")?,
        "opening_fixture_sha256":fixture("fixtures/investments/basis/holdings-q-2026-01-31.json")?,
        "backfill_opening_fixture_sha256":fixture("fixtures/investments/basis/holdings-q-2025-12-31.json")?,
        "price_fixture_sha256":fixture("fixtures/investments/basis/prices-2026-03-02.json")?,
        "split_price_fixture_sha256":fixture("fixtures/investments/basis/prices-2026-04-30.json")?,
        "split_cash_fixture_sha256":fixture("fixtures/investments/basis/split-cash-b.csv")?,
        "split_quantity_fixture_sha256":fixture("fixtures/investments/basis/split-quantity-q.csv")?,
        "oracle_sha256":fixture("tests/oracles/investments/basis.json")?,
        "scope":"synthetic in-process reads of a position's acquisition lots from known buys, buys with a missing cash side and the unknown-cost opening cohort, with each split's exact ratio applied to remaining lot quantities at the same cost, FIFO basis previews of one sale or cash in lieu as known, partial or unknown with exact cent rounding and remainder, unknown after an unresolved corporate action or a split quantity with no decimal form, with earlier unadopted sales and cash in lieu counted as FIFO consumption, and the unrealized difference between a computed value and the remaining known cost; adoption of a known or partial sale or cash in lieu basis as a disposal basis record and one recognition that moves the cost from the carrying amount to disposal clearing and posts gross realized gain to a realized-gain account, with each lot share and its remainder recorded, adopted costs read back into the lots, adoption order and refusals, replay of the exact allocation, and the correction and segment refusal of allocations; explicit selection of a sale's lots with an owner's attributed choice, previewed and adopted, refused for a lot of another position, after the sale, of unknown acquisition date or beyond what it has left, or quantities that do not sum to the sale's, with later FIFO sales taking what remains; corrections of a trade's cost, quantity or date that replace the trade and, in the same commit, reverse every live allocation of a sale or cash in lieu on or after the earlier trade date and invalidate the claims the change reaches, with replay of the whole commit and refusals of other facts, positions, retired trades, reinvested dividends, split adjustments and trades before a split; adoption of the lots a security transfer family moves as a lot transfer record, FIFO or explicit, whose one recognition moves their known cost between the two carrying accounts on the departure date, with the destination holding the lots from the arrival with their acquisition dates and costs, nothing posted for lots of unknown cost, trade corrections that reverse the lot transfer and the destination's dependent allocations, and the refusal of a remap of the family while its lot transfer is live; corrections of a security's latest split that retire it for a corrected split of the same basis numbers and, in the same commit, reverse its adjustments and cash in lieu and every live allocation of the security's positions on or after the earlier split day and invalidate the claims the change reaches, with replay of the whole commit and refusals of earlier splits, unsupported actions, retired splits and a corrected day across a quantity posting; replacement of a quantity account's segment by an earlier holdings-based opening and backfilled trades, reporting the residual or rebuilding the lots with the backfilled buys as known-cost lots after a smaller unknown-cost cohort, and in the same commit reversing every disposal basis and lot transfer that read the old lots, with replay of the whole commit and refusals of trades outside the window, of another position or with no quantity side, activity drafts, transfer joins and re-emissions on a quantity account, trades on a cash account and a new cutoff before a split; no tax-lot election, automatic allocation or command route"
    }))
}
/// The CUR-023 valuation fixtures by file name, each with its SHA-256.
fn valuation_fixtures() -> Result<Value> {
    let mut hashes = serde_json::Map::new();
    for name in [
        "valuation-cash.csv",
        "valuation-rate.json",
        "prices-usd-2026-11-20.json",
        "prices-usd-2026-11-28.json",
        "prices-eur-2026-11-28.json",
        "holdings-q-2026-10-31.json",
        "holdings-q-2026-11-29.json",
    ] {
        let bytes = fs::read(root().join("fixtures/fx").join(name)).map_err(|e| e.to_string())?;
        hashes.insert(name.into(), sha(&bytes).into());
    }
    Ok(Value::Object(hashes))
}
fn ticket_cur_023() -> Result<Value> {
    let fixture = |path: &str| -> Result<String> {
        Ok(sha(&fs::read(root().join(path)).map_err(|e| e.to_string())?))
    };
    Ok(json!({
        "ticket":"CUR-023",
        "suites":ticket_suites("CUR-023")?,
        "exchange_fixture_sha256":fixture("fixtures/fx/exchange-usd-eur.csv")?,
        "fee_fixture_sha256":fixture("fixtures/fx/exchange-fees.csv")?,
        "rates_fixture_sha256":fixture("fixtures/fx/rates-2026-11.json")?,
        "oracle_readme_sha256":fixture("tests/oracles/fx/README.md")?,
        "oracle_ledger_sha256":fixture("tests/oracles/fx/exchange.ledger")?,
        "oracle_beancount_sha256":fixture("tests/oracles/fx/exchange.beancount")?,
        "oracle_expected_sha256":fixture("tests/oracles/fx/expected.json")?,
        "valuation_fixture_sha256":valuation_fixtures()?,
        "scope":"synthetic currency exchanges through currency-specific exchange-control accounts, each currency balanced on its own in one entry, each source or destination fee posted once in its own currency to an expense account, the converted destination checked against the converted source times the quote rounded half to even to the declared cash increment with the exact product and remainder recorded, owner-requested unresolved exchanges that keep any stated quote, its implied destination and the difference without a validated rate, replay of the exact exchange and its status, ordinary adoption refusal of exchange-control postings, and the correction and segment refusal of exchange recognitions; synthetic dated FX rates published as Valuation evidence with a rates record that replay derives again, the latest rate for an exact currency pair on a day with no inversion, the household aggregate converting another currency's amount at a fresh or unassessed dated rate exactly before its ownership share, with missing, stale and inexact conversions omitted and every rate read listed and explained; hand-written Ledger and Beancount oracle journals without prices whose posting lines and the engine's balances match the expected balances; account valuations that convert other-currency cash and the latest compatible price in any currency with the latest rate on or before the day, rounded half to even to the valuation currency with the remainder recorded, a valuation-currency price winning on one day, and cash or a position left unknown without a rate; the household aggregate valuing a position's quantity account from its selected balance or its recognized quantity after a live opening, at the latest compatible price converted like any other amount, with unknown quantities, missing prices and prices on another basis omitted, each holding's value listed beside the snapshot's reported market value, which never counts, and a valued holdings part representing its brokerage total; no rate age on valuations, gain or loss, transfer adjustment in a security unit, external oracle tool run or command route"
    }))
}
fn ticket_cur_024() -> Result<Value> {
    Ok(json!({
        "ticket":"CUR-024",
        "suites":ticket_suites("CUR-024")?,
        "manual_fixture_sha256":sha(&fs::read(root().join("fixtures/positions/loans-manual/manual.json")).map_err(|e| e.to_string())?),
        "loan_payments_fixture_sha256":sha(&fs::read(root().join("fixtures/positions/loans-manual/loan-payments.json")).map_err(|e| e.to_string())?),
        "scope":"synthetic owner observations of external assets and liabilities with their method, evidence and governing ownership share, revision chains that never fork, and replay re-admission; position selection of the latest current observation when no source balance is a candidate, before the anchored balance, with manual conflicts, freshness labels from owner thresholds that name the component, the aggregate counting a liability observation as an amount owed, and explanations that name the selected observation; lender payoff and accrued-interest balances listed with their kind beside posted and statement balances but never selected or compared with the journal; known loan payments that post cash, principal, interest and fees in one recognition with each portion classified, replay re-admission and the correction and segment refusal of payments; and owned-share counting, where a selected observation whose owner does not know the share leaves its component out as unknown_ownership and each transfer between counted components at different shares is listed with the amount that left or joined the household; and unknown principal or interest portions whose rest posts to a named unresolved-equity account and never reduces the loan, with the anchored loan position flagged as unresolved_loan_payment and left out of the aggregate while a selected lender balance still counts; and wire commands for manual observations and loan payments, previewed identically for two clients, committed once after approval, retried identically and replayed from encrypted history; and the owner's later resolution of an unresolved portion into known principal, interest and fee amounts through a leg correction that retires the payment for a new one, after which the position counts the loan again, with replay refusing a resolution whose amounts do not sum to the portion; no command route for the resolution"
    }))
}
fn ticket(name: &str) -> Result<Value> {
    if name == "CUR-016" {
        return ticket_cur_016();
    }
    if name == "CUR-017" {
        return ticket_cur_017();
    }
    if name == "CUR-018" {
        return ticket_cur_018();
    }
    if name == "CUR-019" {
        return ticket_cur_019();
    }
    if name == "CUR-021" {
        return ticket_cur_021();
    }
    if name == "CUR-022" {
        return ticket_cur_022();
    }
    if name == "CUR-023" {
        return ticket_cur_023();
    }
    if name == "CUR-024" {
        return ticket_cur_024();
    }
    if name == "CUR-044" {
        return crate::financekit_gate::ticket();
    }
    if name == "CUR-004" {
        return crate::native::qualify(&root());
    }
    if name == "CUR-006" {
        return crate::cipher::qualify();
    }
    if name == "CUR-003" {
        return crate::quality::ticket();
    }
    if name == "CUR-047" {
        return crate::readiness::qualify();
    }
    if name == "CUR-007" {
        let (suite, text) = run_named("CUR-007", "currents-storage", "atomic_closures", &[])?;
        let assertions = suite.tests;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"output_sha256":sha(text.as_bytes()),"scope":"synthetic encrypted multi-operation authority; not service admission or physical power-loss qualification"}),
        );
    }
    if name == "CUR-011" {
        let (suite, text) = run_named("CUR-011", "currents-storage", "replay", &[])?;
        let assertions = suite.tests;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"output_sha256":sha(text.as_bytes()),"scope":"synthetic complete frozen replay through encrypted C04/C05/C06; no production host or generation activation","checkpoint_limit":"A coherent rewrite requires an independent saved checkpoint to detect."}),
        );
    }
    if name == "CUR-015" {
        let evidence = ticket_suites(name)?;
        return Ok(
            json!({"ticket":name,"suites":evidence,"scope":"synthetic explicit transfer/payroll/duplicate and immutable source revision associations through encrypted Service/native replay; no production activation or arbitrary segment correction"}),
        );
    }
    if name == "CUR-014" {
        let (suite, text) = run_named("CUR-014", "currents-service", "synthetic_slice", &[])?;
        let assertions = suite.tests;
        let paths = [
            "crates/currents-service/tests/synthetic_slice.rs",
            "crates/currents-service/src/import.rs",
            "crates/currents-service/src/commands.rs",
            "crates/currents-service/src/service.rs",
            "crates/currents-storage/src/writer.rs",
            "crates/currents-storage/src/staging.rs",
            "fixtures/journeys/s1/authorization.csv",
            "fixtures/journeys/s1/posted.csv",
            "fixtures/journeys/s1/enrichment.csv",
            "docs/qualification/synthetic-slice.md",
        ];
        let sources: Vec<_> = paths
            .iter()
            .map(|path| {
                fs::read(root().join(path)).map(|bytes| json!({"path":path,"sha256":sha(&bytes)}))
            })
            .collect::<std::io::Result<_>>()
            .map_err(|error| error.to_string())?;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"sources":sources,"output_sha256":sha(text.as_bytes()),"scope":"synthetic-only encrypted import/recognition/current history/replay/crash and retry; not household MVP or production activation"}),
        );
    }
    if name == "CUR-013" {
        let evidence = ticket_suites(name)?;
        let paths = [
            "crates/currents-domain/src/catalog.rs",
            "crates/currents-domain/src/recognition.rs",
            "crates/currents-domain/src/segments.rs",
            "crates/currents-domain/src/policy_history.rs",
            "crates/currents-domain/src/recognition_replay.rs",
            "crates/currents-domain/src/replay.rs",
            "crates/currents-service/src/replay.rs",
            "fixtures/journeys/s1/authorization.json",
            "fixtures/journeys/s1/posted.json",
            "fixtures/journeys/s1/enrichment.json",
            "crates/currents-domain/tests/recognition.rs",
            "crates/currents-domain/tests/support/recognition.rs",
            "crates/currents-service/tests/recognition.rs",
            "crates/currents-types/src/recognition.rs",
            "crates/currents-storage/src/references.rs",
            "fixtures/contracts/v1/recognition/catalog.json",
            "fixtures/contracts/v1/recognition/pending.json",
            "fixtures/contracts/v1/recognition/digests.json",
        ];
        let sources: Vec<_> = paths
            .iter()
            .map(|path| {
                fs::read(root().join(path)).map(|bytes| json!({"path":path,"sha256":sha(&bytes)}))
            })
            .collect::<std::io::Result<_>>()
            .map_err(|error| error.to_string())?;
        return Ok(
            json!({"ticket":name,"suites":evidence,"sources":sources,"scope":"explicit synthetic evidence adoption, immutable catalog, encrypted Service/native recognition and initial supported opening; no production host, inferred associations or replacement correction"}),
        );
    }
    if name == "CUR-012" {
        let (suite, text) = run_named("CUR-012", "currents-acquisition", "file_import", &[])?;
        let assertions = suite.tests;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"output_sha256":sha(text.as_bytes()),"scope":"bounded synthetic C07 evidence and inert text; no live formats, credential access, recognition or provider precedence","limits":{"file_bytes":104857600,"chunk_message_bytes":1048576,"normalized_observations":10000,"profile_rows":9998,"total_commit_items":20000}}),
        );
    }
    if name == "CUR-025" {
        let (suite, text) = run_named(name, "currents-planning", "portable_planning", &[])?;
        let assertions = suite.tests;
        let (_, durable) = run_named(name, "currents-service", "durable_planning", &[])?;
        let source_paths = [
            "crates/currents-planning/src/calendar.rs",
            "crates/currents-planning/src/commitments.rs",
            "crates/currents-planning/tests/portable_planning.rs",
            "crates/currents-service/tests/durable_planning.rs",
            "fixtures/planning/calendar/edges.json",
            "fixtures/contracts/v1/records.json",
        ];
        let source_hashes: Vec<_> = source_paths
            .iter()
            .map(|path| {
                fs::read(root().join(path)).map(|bytes| json!({"path":path,"sha256":sha(&bytes)}))
            })
            .collect::<std::io::Result<_>>()
            .map_err(|error| error.to_string())?;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"output_sha256":sha(text.as_bytes()),"durable_output_sha256":sha(durable.as_bytes()),"source_hashes":source_hashes,"scope":"portable planning and durable synthetic C03 history, no production activation or financial recognition"}),
        );
    }
    if name == "CUR-010" {
        let (suite, text) = run_named("CUR-010", "currents-service", "command_lifecycle", &[])?;
        let assertions = suite.tests;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"output_sha256":sha(text.as_bytes()),"scope":"synthetic serialized C03 lifecycle through encrypted C04/C05; not signed-host production or sibling domain semantics","checkpoint_limit":"A coherent rewrite requires an independent saved checkpoint to detect."}),
        );
    }
    if name == "CUR-009" {
        let (suite, text) = run_named("CUR-009", "currents-accounting", "adapter", &[])?;
        let assertions = suite.tests;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"output_sha256":sha(text.as_bytes()),"scope":"synthetic exact C05 freezing; not production activation or adoption","checkpoint_limit":"A coherent rewrite requires an independent saved checkpoint to detect."}),
        );
    }
    if name == "CUR-008" {
        let (suite, text) = run_named(name, "currents-storage", "authority", &[])?;
        let assertions = suite.tests;
        let (_, native) = run_named(name, "currents-accounting", "currents_accounting", &[])?;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"output_sha256":sha(text.as_bytes()),"native_output_sha256":sha(native.as_bytes()),"scope":"synthetic encrypted authority; not C05 financial freeze or C10 lifecycle","checkpoint_limit":"A coherent rewrite requires an independent saved checkpoint to detect."}),
        );
    }
    if name == "CUR-005" {
        let (suite, text) = run_named("CUR-005", "currents-storage", "doubleentry_suite", &[])?;
        let assertions = suite.tests;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"output_sha256":sha(text.as_bytes())}),
        );
    }
    if name == "CUR-002" {
        let (suite, text) = run_named("CUR-002", "currents-types", "contracts", &[])?;
        let assertions = suite.tests;
        return Ok(
            json!({"ticket":name,"assertions":assertions,"output_sha256":sha(text.as_bytes())}),
        );
    }
    if name != "CUR-001" {
        return Err(format!("BLOCKED: no registered test suite for {name}"));
    }
    let (suite, text) = run_named(
        name,
        "currents-types",
        "workspace_gates",
        &["--test-threads=1"],
    )?;
    Ok(json!({"ticket":name,"assertions":suite.tests,"output_sha256":sha(text.as_bytes())}))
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
fn option(args: &[String], name: &str) -> Result<Option<PathBuf>> {
    let Some(i) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    args.get(i + 1)
        .map(PathBuf::from)
        .map(Some)
        .ok_or_else(|| format!("missing {name} value"))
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
        ("check","privacy")=>crate::quality::privacy(&root()),
        ("qualify", "format"|"compile"|"lints"|"allowlist"|"nested-cargo"|"schema-drift"|"workflow-security"|"privacy"|"docs"|"generated-drift"|"dependencies")=>crate::quality::qualify(gate, &args),
        ("qualify","workspace")=>workspace(),
        ("qualify","native-platform")=>crate::native::command(&root(), &args[2..]),
        ("qualify","financekit")=>crate::financekit_gate::qualify(&args[2..]),
        ("qualify","household-inputs")=>crate::readiness::qualify(),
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
