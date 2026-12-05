//! Runs every workspace test in its own process on a bounded pool.
//!
//! `cargo test` runs test binaries one after another. Running one test per
//! process instead lets independent tests use every core. It also keeps
//! process-global state apart: SQLCipher memory security, tracing subscribers
//! and exit-time native cleanup never cross from one test to another. In CI,
//! `CURRENTS_TEST_SHARD` splits the tests between several runners, and each
//! test must finish within its time limit from `docs/slow-tests.json`.
use crate::checks::{checked, command, output, recorded, root, sha};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, String>;

struct Binary {
    executable: PathBuf,
    package_dir: PathBuf,
    /// Package directory and target name, stable across machines and builds.
    label: String,
}

struct Case<'a> {
    binary: &'a Binary,
    name: String,
}

/// Test binaries that exercise only vendored code. Their result changes only
/// when the vendored sources, their patches, the toolchain or the test itself
/// change, so the CI `doubleentry` job runs them (`cargo xtask ticket CUR-005`)
/// only for inputs that have no recorded pass, instead of every core run.
const SEPARATE: &[&str] = &["currents-storage/doubleentry_suite"];

/// The reviewed list of tests that may take longer than the default CI time
/// limit, with their own limits, longest first. The pool starts these tests
/// first, in list order, so that none of them is left running alone at the end
/// and the shard split spreads them evenly.
const SLOW_TESTS: &str = "docs/slow-tests.json";

/// The doctests job's name in timing lines and in the slow-test list.
const DOCTESTS: &str = "doctests";

/// What a CI run says when a test runs past its limit.
const OVER_LIMIT: &str = "Make the test faster. Each service reopen replays the whole \
history, so reopen only when reopening is what the test checks, and do not start cargo \
from a test. If the test needs the time, add or raise its entry in docs/slow-tests.json \
with a reason; the maintainer reviews every change to that file. See AGENTS.md.";

/// CI time limits from `docs/slow-tests.json`.
#[derive(Debug, PartialEq)]
struct Limits {
    default: Duration,
    /// Listed tests (`package/target test_name`, or `doctests`) and their
    /// limits, in list order.
    listed: Vec<(String, Duration)>,
}

impl Limits {
    fn load() -> Result<Self> {
        let path = root().join(SLOW_TESTS);
        let text =
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Self> {
        let bad = |why: &str| format!("{SLOW_TESTS}: {why}");
        let value: Value = serde_json::from_str(text).map_err(|error| bad(&error.to_string()))?;
        let seconds = |value: &Value| {
            value
                .as_u64()
                .filter(|seconds| *seconds > 0)
                .map(Duration::from_secs)
        };
        let default = seconds(&value["default_limit_seconds"])
            .ok_or_else(|| bad("default_limit_seconds must be a positive integer"))?;
        let entries = value["tests"]
            .as_array()
            .ok_or_else(|| bad("tests must be a list"))?;
        let mut listed: Vec<(String, Duration)> = Vec::new();
        for entry in entries {
            let test = entry["test"]
                .as_str()
                .filter(|test| !test.is_empty())
                .ok_or_else(|| bad("every entry needs a test"))?;
            let limit = seconds(&entry["limit_seconds"])
                .ok_or_else(|| bad(&format!("{test}: limit_seconds must be a positive integer")))?;
            if entry["reason"]
                .as_str()
                .is_none_or(|reason| reason.trim().is_empty())
            {
                return Err(bad(&format!("{test}: every entry needs a reason")));
            }
            if listed.iter().any(|(seen, _)| seen == test) {
                return Err(bad(&format!("{test} is listed twice")));
            }
            listed.push((test.to_owned(), limit));
        }
        Ok(Self { default, listed })
    }

    /// The test's position in the list, if it is listed.
    fn rank(&self, test: &str) -> Option<usize> {
        self.listed.iter().position(|(listed, _)| listed == test)
    }

    fn limit(&self, test: &str) -> Duration {
        self.listed
            .iter()
            .find(|(listed, _)| listed == test)
            .map_or(self.default, |(_, limit)| *limit)
    }

    /// Listed names that match no test in this run.
    fn missing<'a>(&'a self, tests: &BTreeSet<String>) -> Vec<&'a str> {
        self.listed
            .iter()
            .map(|(test, _)| test.as_str())
            .filter(|test| !tests.contains(*test))
            .collect()
    }
}

/// The part of the run that one CI runner takes: `index` of `count`, set by
/// `CURRENTS_TEST_SHARD=index/count`. Without it, one runner takes everything.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shard {
    index: usize,
    count: usize,
}

impl Shard {
    pub(crate) const ALL: Self = Self { index: 1, count: 1 };

    pub(crate) fn from_env() -> Result<Self> {
        match env::var("CURRENTS_TEST_SHARD") {
            Ok(value) => Self::parse(&value),
            Err(_) => Ok(Self::ALL),
        }
    }

    fn parse(value: &str) -> Result<Self> {
        value
            .split_once('/')
            .and_then(|(index, count)| {
                Some((index.parse::<usize>().ok()?, count.parse::<usize>().ok()?))
            })
            .filter(|(index, count)| (1..=*count).contains(index))
            .map(|(index, count)| Self { index, count })
            .ok_or_else(|| {
                format!("CURRENTS_TEST_SHARD must be INDEX/COUNT, 1 <= INDEX <= COUNT: {value}")
            })
    }

    /// The first shard also runs the checks that are not split.
    pub(crate) fn is_first(self) -> bool {
        self.index == 1
    }

    /// Only the MSRV lane runs the doctests, because the docs job already runs
    /// them on the release compiler. Its last shard runs them, so that they do
    /// not add to the first shard's native driver.
    fn runs_doctests(self, msrv: bool) -> bool {
        msrv && self.index == self.count
    }

    /// This shard's items. The first `head` items, the longest, are dealt back
    /// and forth (1, 2, 2, 1, ...) so that every shard gets a fair share of
    /// them. The rest are dealt in turn (1, 2, 1, 2, ...), so neighboring tests,
    /// which often take about as long as each other, go to different shards.
    fn take<T>(self, items: Vec<T>, head: usize) -> Vec<T> {
        let lanes = 2 * self.count;
        items
            .into_iter()
            .enumerate()
            .filter(|(position, _)| {
                let lane = if *position < head {
                    let turn = position % lanes;
                    if turn < self.count {
                        turn
                    } else {
                        lanes - 1 - turn
                    }
                } else {
                    (position - head) % self.count
                };
                lane + 1 == self.index
            })
            .map(|(_, item)| item)
            .collect()
    }
}

/// The name a test goes by in timing lines and in the slow-test list.
fn key(case: &Case) -> String {
    format!("{} {}", case.binary.label, case.name)
}

/// Whether `stdout`, the run of test `name`, shows that the test ran once and
/// passed. `cargo test` reports an `#[ignore]` test without running it, and
/// that report fails, so one attribute cannot drop a test from the gates.
fn passed(name: &str, stdout: &str) -> Result<()> {
    if stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;") {
        Ok(())
    } else if stdout.contains("; 1 ignored;") {
        Err(format!(
            "{name} is marked #[ignore], so it did not run; remove the attribute:\n{stdout}"
        ))
    } else {
        Err(format!("{name} did not run exactly once:\n{stdout}"))
    }
}

/// The test run order, as indexes into `cases`, and how many listed tests lead
/// it: the listed tests in list order, then every other test in listing order.
fn schedule(cases: &[Case], limits: &Limits) -> (Vec<usize>, usize) {
    let unlisted = limits.listed.len();
    let rank = |index: &usize| {
        cases
            .get(*index)
            .and_then(|case| limits.rank(&key(case)))
            .unwrap_or(unlisted)
    };
    let mut tests: Vec<usize> = (0..cases.len()).collect();
    // A stable sort keeps unlisted tests in their original order.
    tests.sort_by_key(rank);
    let head = tests
        .iter()
        .take_while(|index| rank(index) < unlisted)
        .count();
    (tests, head)
}

/// Worker count: `CURRENTS_TEST_JOBS` if set, else every available core.
fn jobs() -> Result<usize> {
    match env::var("CURRENTS_TEST_JOBS") {
        Ok(value) => value
            .parse::<usize>()
            .ok()
            .filter(|jobs| *jobs > 0)
            .ok_or_else(|| format!("CURRENTS_TEST_JOBS must be a positive integer: {value}")),
        Err(_) => Ok(thread::available_parallelism().map_or(1, usize::from)),
    }
}

/// The test executables `cargo test` would run, from Cargo's own build plan.
fn binaries(messages: &str) -> Result<Vec<Binary>> {
    let mut found = Vec::new();
    for line in messages.lines() {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if message["reason"] != "compiler-artifact" || message["profile"]["test"] != true {
            continue;
        }
        let Some(executable) = message["executable"].as_str() else {
            continue;
        };
        let manifest = message["manifest_path"]
            .as_str()
            .ok_or("test artifact without manifest path")?;
        let package_dir = Path::new(manifest)
            .parent()
            .ok_or("test manifest without parent")?;
        let package = package_dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("test package directory without UTF-8 name")?;
        let target = message["target"]["name"]
            .as_str()
            .ok_or("test artifact without target name")?;
        found.push(Binary {
            executable: PathBuf::from(executable),
            package_dir: package_dir.to_path_buf(),
            label: format!("{package}/{target}"),
        });
    }
    if found.is_empty() {
        return Err("BLOCKED: cargo reported zero test executables".into());
    }
    Ok(found)
}

/// Best-effort diagnostics: a failed write must not change the result.
fn timing(label: &str, killed: bool, start: Duration, took: Duration) {
    let _ = writeln!(
        std::io::stderr().lock(),
        "core test start_ms={} duration_ms={} {label}{}",
        start.as_millis(),
        took.as_millis(),
        if killed { " killed" } else { "" }
    );
}

/// How a command run by `run_with_deadline` ended.
#[derive(Debug)]
enum Outcome {
    /// It exited on its own. The output is all of it.
    Exited(Output),
    /// It ran past its limit and its process group was killed. The output is
    /// what it printed until then.
    Killed(Output),
}

/// Runs `command` until it exits or, with a `limit`, until the limit passes.
/// At the limit it kills the command and every process it started that is
/// still in its process group. Separate threads read stdout and stderr while
/// it runs, so a full pipe cannot stall it.
fn run_with_deadline(mut command: Command, limit: Option<Duration>) -> Result<Outcome> {
    let program = Path::new(command.get_program()).display().to_string();
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if limit.is_some() {
        // Its own group, so that one kill reaches every process it starts.
        // Without a limit it stays in ours, so Ctrl-C still stops it.
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("BLOCKED: {program}: {error}"))?;
    let group = child.id();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let stderr = thread::spawn(move || read(stderr));
        let stdout = read(stdout);
        let stderr = stderr.join().unwrap_or_default();
        let ended = child.wait().map(|status| Output {
            status,
            stdout,
            stderr,
        });
        let _ = sender.send(ended);
    });
    let finished = |ended: std::result::Result<io::Result<Output>, mpsc::RecvError>| {
        ended
            .map_err(|_| format!("BLOCKED: {program}: its output reader stopped"))?
            .map_err(|error| format!("BLOCKED: {program}: {error}"))
    };
    let Some(limit) = limit else {
        return finished(receiver.recv()).map(Outcome::Exited);
    };
    match receiver.recv_timeout(limit) {
        Err(RecvTimeoutError::Timeout) => {
            kill(group)?;
            finished(receiver.recv()).map(Outcome::Killed)
        }
        ended => finished(ended.map_err(|_| mpsc::RecvError)).map(Outcome::Exited),
    }
}

/// Everything `pipe` yields until every writer closes it.
fn read(pipe: Option<impl Read>) -> Vec<u8> {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut bytes);
    }
    bytes
}

/// Kills every process in process `group` with the system `kill`, so that
/// xtask needs no dependency for it. A group that is already gone is not an
/// error.
fn kill(group: u32) -> Result<()> {
    Command::new("kill")
        .args(["-KILL", "--", &format!("-{group}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|_| ())
        .map_err(|error| format!("BLOCKED: kill: {error}"))
}

/// The output of `test`'s run, or a failure that names the test and shows what
/// it printed when it was killed at its `limit`.
fn exited(test: &str, limit: Duration, outcome: Outcome) -> Result<Output> {
    match outcome {
        Outcome::Exited(out) => Ok(out),
        Outcome::Killed(out) => Err(format!(
            "{test}: killed at its {} s limit\n{}\n{}",
            limit.as_secs(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )),
    }
}

/// Runs `work` on each item with `jobs` threads until `stop` is set, and hands
/// each result to `each` on the calling thread as soon as it finishes.
fn pool<T: Sync, R: Send>(
    items: &[T],
    jobs: usize,
    stop: &AtomicBool,
    work: impl Fn(&T) -> R + Sync,
    mut each: impl FnMut(usize, R),
) {
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        // Rendezvous: a worker cannot start more work until its result is taken,
        // so a stop overruns by at most one item per worker.
        let (sender, receiver) = mpsc::sync_channel(0);
        for _ in 0..jobs.max(1) {
            let sender = sender.clone();
            let (next, work) = (&next, &work);
            scope.spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let index = next.fetch_add(1, Ordering::SeqCst);
                    let Some(item) = items.get(index) else {
                        break;
                    };
                    if sender.send((index, work(item))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for (index, result) in receiver {
            each(index, result);
        }
    });
}

/// Builds (or reuses) the workspace test binaries and runs this shard's part of
/// the tests that `cargo test --workspace` runs, each test in its own process.
/// The MSRV lane's last shard also runs the doctests. `SEPARATE` binaries are
/// left out. With `timings` (CI only), it prints when each test started and how
/// long it took to stderr, which stays out of the evidence, kills a test that
/// runs past its time limit, and fails when a test runs past its limit.
pub(crate) fn run(
    program: &Path,
    rustc: Option<&Path>,
    manifest: Option<&str>,
    timings: bool,
    msrv: bool,
    shard: Shard,
) -> Result<Value> {
    let mut plan = vec![
        "test",
        "--locked",
        "--workspace",
        "--no-run",
        "--message-format=json",
    ];
    let mut doc = vec!["test", "--locked", "--workspace", "--doc"];
    if let Some(path) = manifest {
        plan.extend(["--manifest-path", path]);
        doc.extend(["--manifest-path", path]);
    }
    let (separate, binaries): (Vec<_>, Vec<_>) =
        binaries(&checked(program, &plan, &root(), rustc)?)?
            .into_iter()
            .partition(|binary| SEPARATE.contains(&binary.label.as_str()));
    let workers = jobs()?;
    let limits = Limits::load()?;
    let never = AtomicBool::new(false);

    // Listing is cheap, but a first launch can be slow on macOS, so list in parallel.
    let list = ["--list"];
    let mut listings = Vec::new();
    listings.resize_with(binaries.len(), || None);
    pool(
        &binaries,
        workers,
        &never,
        |binary| output(&binary.executable, &list, &binary.package_dir, rustc),
        |index, listing| {
            if let Some(slot) = listings.get_mut(index) {
                *slot = Some(listing);
            }
        },
    );
    let mut cases = Vec::new();
    for (binary, listing) in binaries.iter().zip(listings) {
        let listing = listing.ok_or("test listing did not finish")??;
        let listing = recorded(
            &binary.executable,
            &list,
            &binary.package_dir,
            rustc,
            &listing,
        )?;
        cases.extend(
            listing
                .lines()
                .filter_map(|line| line.strip_suffix(": test"))
                .map(|name| Case {
                    binary,
                    name: name.to_owned(),
                }),
        );
    }
    if cases.is_empty() {
        return Err("BLOCKED: workspace test binaries listed zero tests".into());
    }
    // Every runner sorts the same way, so the shards split one schedule.
    cases.sort_by(|a, b| {
        (&a.binary.label, &a.name, &a.binary.executable).cmp(&(
            &b.binary.label,
            &b.name,
            &b.binary.executable,
        ))
    });
    // A fixture run lists another workspace's tests, so only the workspace run
    // checks that every listed name still exists.
    if manifest.is_none() {
        let tests: BTreeSet<String> = cases.iter().map(key).chain([DOCTESTS.to_owned()]).collect();
        let missing = limits.missing(&tests);
        if !missing.is_empty() {
            return Err(format!(
                "{SLOW_TESTS} lists tests that no longer exist; remove or rename them:\n  {}",
                missing.join("\n  ")
            ));
        }
        let mut listed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for case in &cases {
            listed
                .entry(case.binary.label.clone())
                .or_default()
                .insert(case.name.clone());
        }
        // The separate binaries do not run here, but their tests are listed.
        for binary in &separate {
            let listing = output(&binary.executable, &list, &binary.package_dir, rustc)?;
            let listing = recorded(
                &binary.executable,
                &list,
                &binary.package_dir,
                rustc,
                &listing,
            )?;
            listed.entry(binary.label.clone()).or_default().extend(
                listing
                    .lines()
                    .filter_map(|line| line.strip_suffix(": test"))
                    .map(str::to_owned),
            );
        }
        let drift = crate::inventory::drift(&listed);
        if !drift.is_empty() {
            return Err(format!(
                "ticket gate inventories in xtask/src/inventory.rs differ from the tests; \
update them with the tests:\n  {}",
                drift.join("\n  ")
            ));
        }
    }
    let (schedule, head) = schedule(&cases, &limits);
    let work = shard.take(schedule, head);

    let stop = AtomicBool::new(false);
    let mut outputs = vec![String::new(); cases.len()];
    let mut failures = Vec::new();
    let mut over_limit = Vec::new();
    // A test that exits on its own after its limit, before the kill, fails here.
    let mut check_limit = |test: &str, took: Duration| {
        let limit = limits.limit(test);
        if timings && took > limit {
            over_limit.push(format!(
                "{test}: {}s, limit {}s",
                took.as_secs(),
                limit.as_secs()
            ));
        }
    };
    let args = |case: &Case| {
        [
            "--exact".to_owned(),
            case.name.clone(),
            "--test-threads=1".to_owned(),
        ]
    };
    // Only CI kills a test at its limit; local runs pass no limit.
    let deadline = |test: &str| timings.then(|| limits.limit(test));
    let began = Instant::now();
    // `cargo test --doc` holds the target directory's build lock until its last
    // doctest finishes, so every test that starts cargo would wait behind it.
    // The doctests therefore run alone, before this shard's tests.
    let doctests = if shard.runs_doctests(msrv) {
        let result = run_with_deadline(command(program, &doc, &root(), rustc), deadline(DOCTESTS));
        let took = began.elapsed();
        let killed = matches!(result, Ok(Outcome::Killed(_)));
        if timings {
            timing(DOCTESTS, killed, Duration::ZERO, took);
        }
        check_limit(DOCTESTS, took);
        let stdout = result
            .and_then(|outcome| exited(DOCTESTS, limits.limit(DOCTESTS), outcome))
            .and_then(|out| recorded(program, &doc, &root(), rustc, &out))?;
        Some(json!({"command": doc, "stdout_sha256": sha(stdout.as_bytes())}))
    } else {
        None
    };
    pool(
        &work,
        workers,
        &stop,
        |index| {
            let started = Instant::now();
            let result = cases
                .get(*index)
                .ok_or_else(|| "unknown test".to_owned())
                .and_then(|case| {
                    let args = args(case);
                    let args: Vec<_> = args.iter().map(String::as_str).collect();
                    run_with_deadline(
                        command(
                            &case.binary.executable,
                            &args,
                            &case.binary.package_dir,
                            rustc,
                        ),
                        deadline(&key(case)),
                    )
                });
            (*index, started, started.elapsed(), result)
        },
        // Evidence is recorded here, on the reporting thread, as results arrive.
        |_, (index, started, took, result)| {
            let Some(case) = cases.get(index) else {
                return;
            };
            let test = key(case);
            let killed = matches!(result, Ok(Outcome::Killed(_)));
            if timings {
                timing(&test, killed, started.duration_since(began), took);
            }
            check_limit(&test, took);
            let args = args(case);
            let args: Vec<_> = args.iter().map(String::as_str).collect();
            // Exactly one named test must run; never pass a silent skip.
            let ran = result.and_then(|outcome| {
                let out = exited(&test, limits.limit(&test), outcome)?;
                let stdout = recorded(
                    &case.binary.executable,
                    &args,
                    &case.binary.package_dir,
                    rustc,
                    &out,
                )?;
                passed(&case.name, &stdout).map(|()| stdout)
            });
            match ran {
                Ok(stdout) => {
                    if let Some(slot) = outputs.get_mut(index) {
                        *slot = stdout;
                    }
                }
                Err(error) => {
                    // Like `cargo test`, stop starting new work after a failure.
                    stop.store(true, Ordering::SeqCst);
                    failures.push(error);
                }
            }
        },
    );
    if !failures.is_empty() {
        return Err(failures.join("\n"));
    }
    if !over_limit.is_empty() {
        return Err(format!(
            "These tests ran past their CI time limit:\n  {}\n{OVER_LIMIT}",
            over_limit.join("\n  ")
        ));
    }
    let mut names: Vec<_> = cases.iter().map(key).collect();
    names.sort();
    let separate: Vec<_> = separate.iter().map(|binary| &binary.label).collect();
    Ok(json!({
        "command": plan,
        "binaries": binaries.len(),
        "separate": separate,
        "tests": cases.len(),
        "shard": format!("{}/{}", shard.index, shard.count),
        "shard_jobs": work.len(),
        "jobs": workers,
        "per_test_process": true,
        "test_inventory_sha256": sha(names.join("\n").as_bytes()),
        "stdout_sha256": sha(outputs.concat().as_bytes()),
        "doctests": doctests,
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        Binary, Case, Limits, Outcome, Shard, binaries, exited, passed, pool, run_with_deadline,
        schedule,
    };
    use std::{
        collections::BTreeSet,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::{Duration, Instant},
    };

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    fn limits(text: &str) -> Limits {
        Limits::parse(text).unwrap()
    }

    #[test]
    fn every_test_must_run_once() {
        let result =
            |counts: &str| format!("test result: ok. {counts}; 0 measured; 0 filtered out");
        assert_eq!(
            passed("t", &result("1 passed; 0 failed; 0 ignored")),
            Ok(())
        );
        let ignored = passed("t", &result("0 passed; 0 failed; 1 ignored")).unwrap_err();
        assert!(
            ignored.starts_with("t is marked #[ignore], so it did not run"),
            "{ignored}"
        );
        for counts in [
            "0 passed; 0 failed; 0 ignored",
            "2 passed; 0 failed; 0 ignored",
        ] {
            let none = passed("t", &result(counts)).unwrap_err();
            assert!(none.starts_with("t did not run exactly once"), "{none}");
        }
    }

    #[test]
    fn schedule_starts_listed_tests_in_list_order() {
        let binary = Binary {
            executable: PathBuf::new(),
            package_dir: PathBuf::new(),
            label: "pkg/target".into(),
        };
        let case = |name: &str| Case {
            binary: &binary,
            name: name.into(),
        };
        let cases = [case("a"), case("slow"), case("b"), case("slowest")];
        // The doctests entry sets only their limit; they are not pool work.
        let listed = limits(
            r#"{"default_limit_seconds": 30, "tests": [
                {"test": "pkg/target slowest", "limit_seconds": 90, "reason": "r"},
                {"test": "doctests", "limit_seconds": 60, "reason": "r"},
                {"test": "pkg/target slow", "limit_seconds": 45, "reason": "r"}]}"#,
        );
        assert_eq!(schedule(&cases, &listed), (vec![3, 1, 0, 2], 2));
        let none = limits(r#"{"default_limit_seconds": 30, "tests": []}"#);
        assert_eq!(schedule(&cases, &none), (vec![0, 1, 2, 3], 0));
    }

    #[test]
    fn only_the_last_shard_runs_the_doctests() {
        for msrv in [false, true] {
            let runs: Vec<bool> = (1..=3)
                .map(|index| Shard { index, count: 3 }.runs_doctests(msrv))
                .collect();
            assert_eq!(runs, [false, false, msrv], "msrv {msrv}");
            assert_eq!(Shard::ALL.runs_doctests(msrv), msrv, "msrv {msrv}");
        }
    }

    #[test]
    fn limits_apply_to_listed_tests_and_default_to_the_rest() {
        let listed = limits(
            r#"{"default_limit_seconds": 30, "tests": [
                {"test": "pkg/target slow", "limit_seconds": 90, "reason": "r"}]}"#,
        );
        assert_eq!(listed.limit("pkg/target slow"), Duration::from_secs(90));
        assert_eq!(listed.limit("pkg/target other"), Duration::from_secs(30));
        let tests: BTreeSet<String> = ["pkg/target other".to_owned()].into();
        assert_eq!(listed.missing(&tests), ["pkg/target slow"]);
        let tests: BTreeSet<String> = ["pkg/target slow".to_owned()].into();
        assert!(listed.missing(&tests).is_empty());
    }

    #[test]
    fn slow_test_list_needs_limits_reasons_and_unique_names() {
        for bad in [
            "not json",
            r#"{"tests": []}"#,
            r#"{"default_limit_seconds": 0, "tests": []}"#,
            r#"{"default_limit_seconds": 30}"#,
            r#"{"default_limit_seconds": 30, "tests": [{"limit_seconds": 9, "reason": "r"}]}"#,
            r#"{"default_limit_seconds": 30, "tests": [{"test": "t", "reason": "r"}]}"#,
            r#"{"default_limit_seconds": 30, "tests": [{"test": "t", "limit_seconds": 9}]}"#,
            r#"{"default_limit_seconds": 30, "tests": [{"test": "t", "limit_seconds": 9, "reason": " "}]}"#,
            r#"{"default_limit_seconds": 30, "tests": [
                {"test": "t", "limit_seconds": 9, "reason": "r"},
                {"test": "t", "limit_seconds": 9, "reason": "r"}]}"#,
        ] {
            assert!(Limits::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn checked_in_slow_test_list_is_valid() {
        let text = std::fs::read_to_string(super::root().join(super::SLOW_TESTS)).unwrap();
        Limits::parse(&text).unwrap();
    }

    #[test]
    fn checked_in_slow_test_list_runs_longest_first() {
        let text = std::fs::read_to_string(super::root().join(super::SLOW_TESTS)).unwrap();
        let listed = Limits::parse(&text).unwrap().listed;
        for pair in listed.windows(2) {
            let ((before, earlier), (after, later)) = (&pair[0], &pair[1]);
            assert!(
                earlier >= later,
                "{after} ({later:?}) must not come after {before} ({earlier:?})"
            );
        }
    }

    #[test]
    fn shards_split_every_job_exactly_once() {
        let items: Vec<usize> = (0..11).collect();
        for count in 1..=3 {
            for head in [0, 4, 11] {
                let mut seen: Vec<usize> = (1..=count)
                    .flat_map(|index| Shard { index, count }.take(items.clone(), head))
                    .collect();
                seen.sort_unstable();
                assert_eq!(seen, items, "{count} shards, head {head}");
            }
        }
        // The head goes back and forth, so the two longest go to different
        // shards; the rest alternate, so neighbors never share a shard.
        let first = Shard { index: 1, count: 2 };
        let second = Shard { index: 2, count: 2 };
        assert_eq!(first.take(items.clone(), 4), [0, 3, 4, 6, 8, 10]);
        assert_eq!(second.take(items.clone(), 4), [1, 2, 5, 7, 9]);
        assert_eq!(Shard::ALL.take(items.clone(), 4), items);
    }

    #[test]
    fn shard_must_name_an_index_within_its_count() {
        assert_eq!(Shard::parse("2/2"), Ok(Shard { index: 2, count: 2 }));
        assert_eq!(Shard::parse("1/1"), Ok(Shard::ALL));
        for bad in ["0/2", "3/2", "1/0", "2", "a/2", "1/2/3", ""] {
            assert!(Shard::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn build_plan_keeps_only_test_executables() {
        let messages = [
            r#"{"reason":"compiler-artifact","profile":{"test":true},"executable":"/t/deps/cur_1-ab","manifest_path":"/w/crates/a/Cargo.toml","target":{"name":"cur_1"}}"#,
            r#"{"reason":"compiler-artifact","profile":{"test":false},"executable":"/t/debug/a","manifest_path":"/w/crates/a/Cargo.toml","target":{"name":"a"}}"#,
            r#"{"reason":"compiler-artifact","profile":{"test":true},"executable":null,"manifest_path":"/w/crates/a/Cargo.toml","target":{"name":"a"}}"#,
            r#"{"reason":"build-finished","success":true}"#,
            "not json",
        ]
        .join("\n");
        let found = binaries(&messages).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label, "a/cur_1");
        assert_eq!(found[0].package_dir, Path::new("/w/crates/a"));
        assert!(binaries("").is_err(), "zero executables must not pass");
    }

    #[test]
    fn pool_reports_every_result_and_stops_after_a_failure() {
        let items: Vec<usize> = (0..20).collect();
        let never = AtomicBool::new(false);
        let mut seen = vec![false; items.len()];
        pool(
            &items,
            4,
            &never,
            |n| n * 2,
            |index, doubled| {
                assert_eq!(doubled, index * 2);
                seen[index] = true;
            },
        );
        assert!(seen.iter().all(|done| *done));

        let stop = AtomicBool::new(false);
        let mut ran = 0;
        pool(
            &items,
            1,
            &stop,
            |n| *n,
            |_, n| {
                ran += 1;
                if n == 2 {
                    stop.store(true, Ordering::SeqCst);
                }
            },
        );
        // One worker may finish the item it already took, never the rest.
        assert!((3..=4).contains(&ran), "ran {ran}");
    }

    #[test]
    fn run_with_deadline_kills_a_command_at_its_limit() {
        let began = Instant::now();
        let outcome = run_with_deadline(sh("sleep 5"), Some(Duration::from_secs(1))).unwrap();
        assert!(matches!(outcome, Outcome::Killed(_)), "{outcome:?}");
        assert!(
            began.elapsed() < Duration::from_secs(6),
            "{:?}",
            began.elapsed()
        );
    }

    #[test]
    fn run_with_deadline_kills_the_processes_a_command_starts() {
        let outcome = run_with_deadline(
            sh("sleep 30 & echo $!; sleep 30"),
            Some(Duration::from_secs(1)),
        )
        .unwrap();
        let Outcome::Killed(out) = outcome else {
            panic!("{outcome:?}");
        };
        let background = String::from_utf8(out.stdout).unwrap();
        let background = background.trim();
        // A killed process lingers until its new parent reaps it, so wait briefly.
        let running = || {
            Command::new("kill")
                .args(["-0", background])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        let gone = (0..50).any(|_| {
            let alive = running();
            if alive {
                thread::sleep(Duration::from_millis(100));
            }
            !alive
        });
        assert!(gone, "background sleep {background} still runs");
    }

    #[test]
    fn run_with_deadline_returns_all_output_of_a_command_that_exits() {
        // A megabyte on stderr first: reading the pipes one after the other
        // would stall the command before it reaches stdout.
        let outcome = run_with_deadline(
            sh("head -c 1000000 /dev/zero >&2; echo out"),
            Some(Duration::from_secs(30)),
        )
        .unwrap();
        let Outcome::Exited(out) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(out.status.success());
        assert_eq!(out.stdout, b"out\n");
        assert_eq!(out.stderr.len(), 1_000_000);

        let outcome = run_with_deadline(sh("sleep 2"), None).unwrap();
        assert!(
            matches!(&outcome, Outcome::Exited(out) if out.status.success()),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_killed_test_fails_with_its_name_limit_and_output() {
        let limit = Duration::from_secs(1);
        let outcome =
            run_with_deadline(sh("echo started; echo warned >&2; sleep 30"), Some(limit)).unwrap();
        let error = exited("pkg/target slow", limit, outcome).unwrap_err();
        assert_eq!(
            error,
            "pkg/target slow: killed at its 1 s limit\nstarted\n\nwarned\n"
        );
    }
}
