//! Each ticket gate, the files its report hashes, and the tests it requires.
//!
//! `cargo xtask ticket CUR-0xx` runs the gate this file lists, and the core
//! gate's test pool checks every suite against the tests the workspace binaries
//! list, so an inventory that drifts from its tests fails CI without a nested
//! build.
use std::collections::{BTreeMap, BTreeSet};

/// How a ticket gate runs.
pub(crate) enum Run {
    /// List and run each of the ticket's suites, passing these arguments to
    /// the test binary.
    Suites(&'static [&'static str]),
    /// The native platform qualification.
    Native,
    /// The SQLCipher target, feature and linked-symbol qualification.
    Cipher,
}

/// One ticket gate. Its suites are the ticket's entries in `SUITES`.
pub(crate) struct Gate {
    pub ticket: &'static str,
    pub run: Run,
    /// Fixtures and sources, from the repository root, whose SHA-256 the
    /// gate's report records.
    pub files: &'static [&'static str],
}

impl Gate {
    /// A gate that runs its suites with no test binary arguments.
    const fn suites(ticket: &'static str, files: &'static [&'static str]) -> Self {
        Self {
            ticket,
            run: Run::Suites(&[]),
            files,
        }
    }
}

/// Runs a suite's tests one at a time.
const ONE_AT_A_TIME: &[&str] = &["--test-threads=1"];

/// The tests one ticket gate requires from one test binary.
#[derive(Debug)]
pub(crate) struct Suite {
    pub ticket: &'static str,
    pub package: &'static str,
    /// The binary's target name: a `tests/` file name, or the library's crate
    /// name for its unit tests.
    pub target: &'static str,
    /// The `cargo test` name filter the gate passes; empty for none.
    pub filter: &'static str,
    pub tests: &'static [&'static str],
    /// Whether the binary's tests that match `filter` must be exactly `tests`.
    /// Otherwise each of `tests` must exist and others may sit beside them.
    pub exact: bool,
}

impl Suite {
    const fn exact(
        ticket: &'static str,
        package: &'static str,
        target: &'static str,
        filter: &'static str,
        tests: &'static [&'static str],
    ) -> Self {
        Self {
            ticket,
            package,
            target,
            filter,
            tests,
            exact: true,
        }
    }

    const fn subset(
        ticket: &'static str,
        package: &'static str,
        target: &'static str,
        tests: &'static [&'static str],
    ) -> Self {
        Self {
            ticket,
            package,
            target,
            filter: "",
            tests,
            exact: false,
        }
    }

    /// The test pool's name for the binary: package directory and target.
    pub fn label(&self) -> String {
        format!("{}/{}", self.package, self.target)
    }

    /// Why `listed`, the binary's tests, does not satisfy this suite. Both the
    /// core gate and the ticket gates ask this.
    pub(crate) fn drift<'a>(&self, listed: impl IntoIterator<Item = &'a str>) -> Option<String> {
        let matching: BTreeSet<&str> = listed
            .into_iter()
            .filter(|name| name.contains(self.filter))
            .collect();
        let required: BTreeSet<&str> = self.tests.iter().copied().collect();
        let missing: Vec<_> = required.difference(&matching).copied().collect();
        let extra: Vec<_> = if self.exact {
            matching.difference(&required).copied().collect()
        } else {
            Vec::new()
        };
        if missing.is_empty() && extra.is_empty() {
            return None;
        }
        let mut why = format!("{} {}:", self.ticket, self.label());
        if !missing.is_empty() {
            why.push_str(&format!(" missing {}", missing.join(", ")));
        }
        if !extra.is_empty() {
            why.push_str(&format!(" unlisted {}", extra.join(", ")));
        }
        Some(why)
    }
}

/// One ticket's suites, in list order.
fn of(ticket: &str) -> impl Iterator<Item = &'static Suite> {
    SUITES.iter().filter(move |suite| suite.ticket == ticket)
}

/// One ticket's suites, in list order, or an error when it has none: a gate
/// with no suites would pass without running a test.
pub(crate) fn suites(ticket: &str) -> Result<Vec<&'static Suite>, String> {
    let found: Vec<_> = of(ticket).collect();
    if found.is_empty() {
        return Err(format!("{ticket} has no suites in xtask/src/inventory.rs"));
    }
    Ok(found)
}

/// The one suite a ticket requires from `package`'s `target`.
pub(crate) fn suite(ticket: &str, package: &str, target: &str) -> Result<&'static Suite, String> {
    of(ticket)
        .find(|suite| suite.package == package && suite.target == target)
        .ok_or_else(|| format!("{ticket} has no inventory for {package}/{target}"))
}

/// The gate `cargo xtask ticket <ticket>` runs.
pub(crate) fn gate(ticket: &str) -> Option<&'static Gate> {
    GATES.iter().find(|gate| gate.ticket == ticket)
}

/// Every way the inventories differ from the tests the binaries list, keyed
/// by the pool's binary label. Empty when they agree.
pub(crate) fn drift(listed: &BTreeMap<String, BTreeSet<String>>) -> Vec<String> {
    SUITES
        .iter()
        .filter_map(|suite| {
            let label = suite.label();
            match listed.get(&label) {
                Some(tests) => suite.drift(tests.iter().map(String::as_str)),
                None => suite
                    .drift([])
                    .map(|why| format!("{why} (no test binary {label})")),
            }
        })
        .collect()
}

pub(crate) const GATES: &[Gate] = &[
    Gate {
        ticket: "CUR-001",
        run: Run::Suites(ONE_AT_A_TIME),
        files: &[],
    },
    Gate::suites("CUR-002", &[]),
    Gate {
        ticket: "CUR-003",
        run: Run::Suites(ONE_AT_A_TIME),
        files: &[],
    },
    Gate {
        ticket: "CUR-004",
        run: Run::Native,
        files: &[],
    },
    Gate::suites("CUR-005", &[]),
    Gate {
        ticket: "CUR-006",
        run: Run::Cipher,
        files: &[],
    },
    Gate::suites("CUR-007", &[]),
    Gate::suites("CUR-008", &[]),
    Gate::suites("CUR-009", &[]),
    Gate::suites("CUR-010", &[]),
    Gate::suites("CUR-011", &[]),
    Gate::suites("CUR-012", &[]),
    Gate::suites(
        "CUR-013",
        &[
            "crates/currents-domain/src/catalog.rs",
            "crates/currents-domain/src/recognition.rs",
            "crates/currents-domain/src/segments.rs",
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
        ],
    ),
    Gate::suites(
        "CUR-014",
        &[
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
        ],
    ),
    Gate::suites("CUR-015", &[]),
    Gate::suites(
        "CUR-016",
        &[
            "fixtures/journeys/s4/date-floor.json",
            "fixtures/journeys/s5/reinterpretation.json",
        ],
    ),
    Gate::suites(
        "CUR-017",
        &[
            "fixtures/journeys/s9/offsetting-omissions.json",
            "fixtures/journeys/s9/circular-anchor.json",
        ],
    ),
    Gate::suites(
        "CUR-018",
        &[
            "fixtures/journeys/position/source-precedence.json",
            "fixtures/journeys/position/transfer-overlap.json",
        ],
    ),
    Gate::suites("CUR-019", &["fixtures/journeys/s6/processor-change.json"]),
    Gate::suites("CUR-020", &[]),
    Gate::suites("CUR-021", &[]),
    Gate::suites(
        "CUR-022",
        &[
            "fixtures/investments/basis/cash-b.csv",
            "fixtures/investments/basis/quantity-q.csv",
            "fixtures/investments/basis/holdings-q-2026-01-31.json",
            "fixtures/investments/basis/holdings-q-2025-12-31.json",
            "fixtures/investments/basis/prices-2026-03-02.json",
            "fixtures/investments/basis/prices-2026-04-30.json",
            "fixtures/investments/basis/split-cash-b.csv",
            "fixtures/investments/basis/split-quantity-q.csv",
            "tests/oracles/investments/basis.json",
        ],
    ),
    Gate::suites(
        "CUR-023",
        &[
            "fixtures/fx/exchange-usd-eur.csv",
            "fixtures/fx/exchange-fees.csv",
            "fixtures/fx/rates-2026-11.json",
            "tests/oracles/fx/README.md",
            "tests/oracles/fx/exchange.ledger",
            "tests/oracles/fx/exchange.beancount",
            "tests/oracles/fx/expected.json",
            "fixtures/fx/valuation-cash.csv",
            "fixtures/fx/valuation-rate.json",
            "fixtures/fx/prices-usd-2026-11-20.json",
            "fixtures/fx/prices-usd-2026-11-28.json",
            "fixtures/fx/prices-eur-2026-11-28.json",
            "fixtures/fx/holdings-q-2026-10-31.json",
            "fixtures/fx/holdings-q-2026-11-29.json",
        ],
    ),
    Gate::suites(
        "CUR-024",
        &[
            "fixtures/positions/loans-manual/manual.json",
            "fixtures/positions/loans-manual/loan-payments.json",
        ],
    ),
    Gate::suites(
        "CUR-025",
        &[
            "crates/currents-planning/src/calendar.rs",
            "crates/currents-planning/src/commitments.rs",
            "crates/currents-planning/src/scenarios.rs",
            "crates/currents-planning/tests/portable_planning.rs",
            "crates/currents-service/tests/durable_planning.rs",
            "fixtures/planning/calendar/edges.json",
            "fixtures/contracts/v1/records.json",
        ],
    ),
    Gate::suites(
        "CUR-026",
        &[
            "crates/currents-domain/src/matches.rs",
            "crates/currents-domain/tests/forecast_matching.rs",
            "crates/currents-service/tests/forecast_matching.rs",
        ],
    ),
    Gate::suites(
        "CUR-027",
        &[
            "crates/currents-planning/src/forecast.rs",
            "crates/currents-planning/src/compare.rs",
            "crates/currents-planning/tests/household_forecasts.rs",
            "crates/currents-service/src/forecast_inputs.rs",
            "crates/currents-service/tests/household_forecasts.rs",
            "fixtures/planning/forecast/inputs.json",
            "fixtures/planning/forecast/horizons.json",
            "fixtures/planning/forecast/base-run.json",
            "fixtures/planning/forecast/household.json",
        ],
    ),
    Gate::suites(
        "CUR-028",
        &[
            "crates/currents-planning/src/recurrence.rs",
            "crates/currents-planning/src/variable.rs",
            "crates/currents-planning/tests/recurrence_suggestions.rs",
            "crates/currents-domain/src/suggestion_inputs.rs",
            "crates/currents-service/tests/suggestions.rs",
            "fixtures/planning/suggestions/legs.json",
            "fixtures/planning/suggestions/variable.json",
            "fixtures/planning/suggestions/allocation.json",
        ],
    ),
    Gate::suites(
        "CUR-029",
        &[
            "crates/currents-storage/src/archive.rs",
            "crates/currents-storage/src/archive/load.rs",
            "crates/currents-storage/src/scratch.rs",
            "crates/currents-service/src/archive.rs",
            "crates/currents-service/tests/archives.rs",
            "crates/currents-types/src/archive.rs",
            "fixtures/contracts/v1/maintenance-responses.json",
            "crates/currents-storage/tests/encrypted_archives.rs",
            "crates/currents-storage/tests/support/receipts.rs",
            "crates/currents-verify/src/main.rs",
            "crates/currents-verify/tests/replay_cli.rs",
            "fixtures/archive/v1/synthetic-full.cur",
            "schemas/archive/v1/archive.sql",
            "schemas/archive/v1/manifest.json",
            "docs/formats/archive-v1.md",
        ],
    ),
    Gate::suites(
        "CUR-030",
        &[
            "crates/currents-service/src/service.rs",
            "crates/currents-service/src/snapshot.rs",
            "crates/currents-protocol/src/v1.rs",
            "crates/currents-service/tests/snapshot_launch.rs",
            "crates/currents-service/tests/support/every_variant.rs",
            "crates/currents-service/tests/support/history_checks.rs",
            "crates/currents-service/tests/archives.rs",
            "fixtures/contracts/v1/maintenance-responses.json",
            "docs/replay.md",
        ],
    ),
    Gate::suites(
        "CUR-031",
        &[
            "crates/currents-storage/src/generations.rs",
            "crates/currents-storage/src/lib.rs",
            "crates/currents-storage/tests/generation_activation.rs",
            "crates/currents-storage/tests/support/receipts.rs",
            "crates/currents-service/src/lifecycle.rs",
            "crates/currents-service/tests/key_generations.rs",
            "crates/currents-service/tests/support/history_checks.rs",
            "docs/encrypted-storage.md",
        ],
    ),
    Gate::suites(
        "CUR-032",
        &[
            "crates/currents-storage/src/generations.rs",
            "crates/currents-storage/src/lib.rs",
            "crates/currents-storage/tests/key_custody.rs",
            "crates/currents-service/src/lock.rs",
            "crates/currents-service/src/lib.rs",
            "crates/currents-service/tests/lock_lifecycle.rs",
            "docs/encrypted-storage.md",
            "docs/technical-design.md",
        ],
    ),
    Gate::suites(
        "CUR-033",
        &[
            "crates/currents-storage/src/backup.rs",
            "crates/currents-storage/src/generations.rs",
            "crates/currents-storage/src/lib.rs",
            "crates/currents-storage/src/retention.rs",
            "crates/currents-storage/tests/backup_retention.rs",
            "crates/currents-protocol/src/v1.rs",
            "crates/currents-service/src/backup.rs",
            "crates/currents-service/src/lib.rs",
            "crates/currents-service/src/lifecycle.rs",
            "crates/currents-service/src/service.rs",
            "crates/currents-service/tests/backup_protection.rs",
            "crates/currents-service/tests/retention.rs",
            "crates/currents-service/tests/support/generations.rs",
            "crates/currents-service/src/owner.rs",
            "crates/currents-ffi/src/lib.rs",
            "fixtures/contracts/v1/maintenance.json",
            "schemas/v1/contracts.json",
            "docs/encrypted-storage.md",
            "docs/planning/contracts.md",
            "docs/technical-design.md",
        ],
    ),
    Gate::suites(
        "CUR-034",
        &[
            "crates/currents-ffi/Cargo.toml",
            "crates/currents-ffi/src/buffers.rs",
            "crates/currents-ffi/src/grants.rs",
            "crates/currents-ffi/src/handles.rs",
            "crates/currents-ffi/src/lib.rs",
            "crates/currents-ffi/tests/owner_abi.rs",
            "crates/currents-ffi/tests/requests.rs",
            "crates/currents-service/src/lib.rs",
            "crates/currents-service/src/owner.rs",
            "crates/currents-service/tests/owner_open.rs",
            "deny.toml",
            "docs/encrypted-storage.md",
            "docs/lint-allowlist.json",
            "docs/planning/contracts.md",
            "docs/technical-design.md",
            "include/currents.h",
            "xtask/Cargo.toml",
            "xtask/src/checks.rs",
            "xtask/src/quality.rs",
        ],
    ),
    Gate::suites(
        "CUR-035",
        &[
            "crates/currents-ffi/src/lib.rs",
            "crates/currents-ffi/tests/key_id.rs",
            "crates/currents-service/src/owner.rs",
            "crates/currents-storage/src/generations.rs",
            "include/currents.h",
            "native/CurrentsPlatform/Sources/CurrentsEngine/EngineActor.swift",
            "native/CurrentsPlatform/Sources/CurrentsOwner/OwnerHost.swift",
            "native/CurrentsPlatform/Sources/CurrentsOwner/OwnerService.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/OwnerProtocol.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/OwnerRegistration.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/PeerTrust.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/XPCClient.swift",
            "native/Owner/currentsd.swift",
            "native/LaunchAgents/com.currents.owner.plist",
            "native/Tests/OwnerHostTests.swift",
            "native/Tests/OwnerRegistrationTests.swift",
            "native/Tests/OwnerServiceTests.swift",
            "native/Tests/XPCClientTests.swift",
            "xtask/src/native/evidence.rs",
            "docs/security/process-trust.md",
        ],
    ),
    Gate::suites(
        "CUR-036",
        &[
            "crates/currents-ffi/src/grants.rs",
            "crates/currents-ffi/src/lib.rs",
            "crates/currents-ffi/tests/owner_approval.rs",
            "crates/currents-ffi/tests/scoped_authority.rs",
            "crates/currents-ffi/tests/support/abi.rs",
            "crates/currents-service/src/commands.rs",
            "crates/currents-service/src/owner.rs",
            "include/currents.h",
            "native/CurrentsPlatform/Sources/CurrentsEngine/EngineActor.swift",
            "native/CurrentsPlatform/Sources/CurrentsEngine/LockCoordinator.swift",
            "native/CurrentsPlatform/Sources/CurrentsApproval/ApprovalHelper.swift",
            "native/CurrentsPlatform/Sources/CurrentsOwner/OwnerService.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/OwnerProtocol.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/XPCClient.swift",
            "native/CurrentsPlatform/Package.swift",
            "native/Approve/currents-approve.swift",
            "native/Approve/Info.plist",
            "native/Currents.xcodeproj/project.pbxproj",
            "native/Tests/OwnerApprovalTests.swift",
            "native/Tests/OwnerHostTests.swift",
            "native/Tests/OwnerServiceTests.swift",
            "xtask/src/native.rs",
            "xtask/src/native/evidence.rs",
            "docs/lint-allowlist.json",
            "docs/planning/contracts.md",
            "docs/qualification/native-platform.md",
            "docs/security/process-trust.md",
        ],
    ),
    Gate::suites(
        "CUR-037",
        &[
            "crates/currents-domain/src/directory.rs",
            "crates/currents-domain/src/history.rs",
            "crates/currents-domain/src/organization.rs",
            "crates/currents-domain/src/paging.rs",
            "crates/currents-domain/src/review.rs",
            "crates/currents-domain/tests/review_and_history.rs",
            "crates/currents-ffi/src/grants.rs",
            "crates/currents-ffi/tests/scoped_authority.rs",
            "crates/currents-protocol/src/v1.rs",
            "crates/currents-service/src/commands.rs",
            "crates/currents-service/src/service.rs",
            "crates/currents-service/tests/directory.rs",
            "crates/currents-service/tests/native_journeys.rs",
            "crates/currents-service/tests/support/lifecycle.rs",
            "crates/currents-types/src/organization.rs",
            "crates/currents-types/src/queries.rs",
            "fixtures/contracts/v1/curated.json",
            "fixtures/contracts/v1/query-outputs.json",
            "fixtures/contracts/v1/requests.json",
            "fixtures/contracts/v1/responses.json",
            "fixtures/native/README.md",
            "fixtures/native/v1/directory.json",
            "fixtures/native/v1/review-journey.json",
            "fixtures/native/v1/history-journey.json",
            "fixtures/native/v1/report-journey.json",
            "fixtures/native/v1/position-journey.json",
            "native/App/ApprovalSheet.swift",
            "native/App/CurrentsApp.swift",
            "native/App/EvidenceView.swift",
            "native/App/OwnerStatusView.swift",
            "native/App/PositionView.swift",
            "native/App/ReadingStateView.swift",
            "native/App/ReviewView.swift",
            "native/App/RegisterView.swift",
            "native/App/ReportsView.swift",
            "native/CurrentsPlatform/Package.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/AmountText.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/ApprovalLauncher.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/CommandFlow.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/Directory.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/Explanation.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/FixtureLink.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/History.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/OwnerLink.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/OwnerStatusModel.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/Position.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/ReadClient.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/Reading.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/Reports.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/Review.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/Wire.swift",
            "native/CurrentsPlatform/Sources/CurrentsEngine/EngineActor.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/Directory.swift",
            "native/Currents.xcodeproj/project.pbxproj",
            "native/Tests/ClientStatusTests.swift",
            "native/Tests/CommandFlowTests.swift",
            "native/Tests/DirectoryWireTests.swift",
            "native/Tests/EngineBridgeTests.swift",
            "native/Tests/HistoryJourneyTests.swift",
            "native/Tests/OwnerRegistrationTests.swift",
            "native/Tests/PlatformBundleTests.swift",
            "native/Tests/PositionJourneyTests.swift",
            "native/Tests/ReadLayerTests.swift",
            "native/Tests/ReportJourneyTests.swift",
            "native/Tests/ReviewJourneyTests.swift",
            "xtask/src/native.rs",
            "xtask/src/native/evidence.rs",
            "docs/planning/contracts.md",
            "docs/qualification/native-platform.md",
            "docs/security/process-trust.md",
        ],
    ),
    Gate::suites(
        "CUR-038",
        &[
            "crates/currents-domain/src/audit_trail.rs",
            "crates/currents-domain/src/dataset.rs",
            "crates/currents-domain/src/recognition_replay.rs",
            "crates/currents-protocol/src/v1.rs",
            "crates/currents-protocol/tests/route_commands.rs",
            "crates/currents-service/src/planner.rs",
            "crates/currents-service/tests/dataset_setup.rs",
            "crates/currents-types/src/policy.rs",
            "docs/cli.md",
            "docs/planning/contracts.md",
            "docs/technical-design.md",
            "fixtures/contracts/v1/curated.json",
            "fixtures/contracts/v1/operations.json",
            "fixtures/contracts/v1/specified-commands.json",
            "schemas/v1/contracts.json",
        ],
    ),
    Gate::suites(
        "CUR-039",
        &[
            "crates/currents-storage/src/archive.rs",
            "crates/currents-verify/Cargo.toml",
            "crates/currents-verify/src/main.rs",
            "crates/currents-verify/tests/replay_cli.rs",
            "fixtures/archive/v1/synthetic-full.cur",
            "native/CLI/currents.swift",
            "native/CLI/Info.plist",
            "native/CurrentsPlatform/Package.swift",
            "native/CurrentsPlatform/Sources/CurrentsCLI/CLIRunner.swift",
            "native/CurrentsPlatform/Sources/CurrentsClient/ApprovalLauncher.swift",
            "native/CurrentsPlatform/Sources/CurrentsOwner/OwnerHost.swift",
            "native/CurrentsPlatform/Sources/CurrentsOwner/OwnerService.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/OwnerProtocol.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/PeerTrust.swift",
            "native/CurrentsPlatform/Sources/CurrentsTransport/XPCClient.swift",
            "native/Currents.xcodeproj/project.pbxproj",
            "native/Tests/CLITests.swift",
            "native/Tests/OwnerApprovalTests.swift",
            "native/Tests/OwnerHostTests.swift",
            "native/Tests/OwnerServiceTests.swift",
            "native/Tests/XPCClientTests.swift",
            "xtask/src/checks.rs",
            "xtask/src/native.rs",
            "xtask/src/native/evidence.rs",
            "docs/cli.md",
            "docs/lint-allowlist.json",
            "docs/planning/contracts.md",
            "docs/qualification/native-platform.md",
            "docs/replay.md",
            "docs/security/process-trust.md",
        ],
    ),
    Gate::suites(
        "CUR-040",
        &[
            "crates/currents-domain/src/agent_access.rs",
            "crates/currents-domain/src/aggregation.rs",
            "crates/currents-domain/src/directory.rs",
            "crates/currents-domain/src/history.rs",
            "crates/currents-domain/src/position.rs",
            "crates/currents-domain/src/reports.rs",
            "crates/currents-domain/src/review.rs",
            "crates/currents-ffi/src/grants.rs",
            "crates/currents-ffi/tests/scoped_authority.rs",
            "crates/currents-protocol/src/v1.rs",
            "crates/currents-service/src/commands.rs",
            "crates/currents-service/src/owner.rs",
            "crates/currents-service/src/planner.rs",
            "crates/currents-service/src/service.rs",
            "crates/currents-service/tests/read_scope.rs",
            "crates/currents-service/tests/support/every_variant.rs",
            "fixtures/contracts/v1/generate.py",
            "fixtures/contracts/v1/mcp-tools.json",
            "native/CurrentsPlatform/Sources/CurrentsEngine/EngineActor.swift",
            "native/CurrentsPlatform/Sources/CurrentsMCP/InputSchema.swift",
            "native/CurrentsPlatform/Sources/CurrentsMCP/MCPServer.swift",
            "native/CurrentsPlatform/Sources/CurrentsOwner/OwnerService.swift",
            "native/Currents.xcodeproj/project.pbxproj",
            "native/MCP/Info.plist",
            "native/MCP/currents-mcp.swift",
            "native/Tests/MCPBridgeTests.swift",
            "xtask/src/native/evidence.rs",
            "docs/planning/contracts.md",
            "docs/qualification/native-platform.md",
            "docs/security/agent-access.md",
            "docs/security/process-trust.md",
            "docs/technical-design.md",
        ],
    ),
    Gate::suites("CUR-044", &[]),
    Gate::suites(
        "CUR-049",
        &[
            "crates/currents-service/tests/privacy_and_hostile_input.rs",
            "crates/currents-service/Cargo.toml",
            "crates/currents-types/tests/quality_gates.rs",
            "crates/currents-verify/src/main.rs",
            "docs/lint-allowlist.json",
            "xtask/src/checks.rs",
            "xtask/src/inventory.rs",
            "xtask/src/quality.rs",
        ],
    ),
    Gate::suites(
        "CUR-047",
        &[
            "schemas/setup/inventory-v1.json",
            "fixtures/setup/synthetic-household/inventory.json",
        ],
    ),
];

pub(crate) const SUITES: &[Suite] = &[
    Suite::exact(
        "CUR-001",
        "currents-types",
        "workspace_gates",
        "",
        &["cur_001_1", "cur_001_2", "cur_001_3", "cur_001_4"],
    ),
    Suite::exact(
        "CUR-002",
        "currents-types",
        "contracts",
        "",
        &["cur_002_1", "cur_002_2", "cur_002_3", "cur_002_4"],
    ),
    Suite::exact(
        "CUR-003",
        "currents-types",
        "quality_gates",
        "",
        &["cur_003_1", "cur_003_2", "cur_003_3", "cur_003_4"],
    ),
    // The native gate runs this one test by its exact name.
    Suite::subset("CUR-004", "currents-ffi", "native_platform", &["cur_004_3"]),
    Suite::exact(
        "CUR-005",
        "currents-storage",
        "doubleentry_suite",
        "",
        &["cur_005_1", "cur_005_2", "cur_005_3", "cur_005_4"],
    ),
    Suite::exact(
        "CUR-006",
        "currents-storage",
        "encrypted_files",
        "",
        &["cur_006_1", "cur_006_2", "cur_006_3", "cur_006_4"],
    ),
    // The failed-initializer boundary, the two rejected-open tests (#192), the
    // two statement-cache tests, the driver-error sorting (#342) and the
    // archive open mode (#604).
    Suite::exact(
        "CUR-006",
        "currents-cipher",
        "currents_cipher",
        "",
        &[
            "tests::close_leaves_nothing_for_a_rejected_open_to_write",
            "tests::cur_029_5",
            "tests::driver_errors_sort_by_result_code",
            "tests::failed_open_waits_for_locked_initializer",
            "tests::pooled_connections_cache_statements",
            "tests::rejected_key_does_not_apply_a_crash_wal",
            "tests::the_key_statement_is_never_cached",
        ],
    ),
    // Later tickets share the target; this is CUR-007's own inventory.
    Suite::exact(
        "CUR-007",
        "currents-storage",
        "atomic_closures",
        "cur_007_",
        &["cur_007_1", "cur_007_2", "cur_007_3", "cur_007_4"],
    ),
    Suite::exact(
        "CUR-008",
        "currents-storage",
        "authority",
        "",
        &[
            "chain_tamper",
            "duplicate_bytes",
            "prefix_visibility",
            "snapshot_row_is_replaced",
            "staging_failure",
        ],
    ),
    Suite::exact(
        "CUR-008",
        "currents-accounting",
        "currents_accounting",
        "authority::tests::native_head_mapping",
        &["authority::tests::native_head_mapping"],
    ),
    // Later tickets share the target; this is CUR-009's own inventory.
    Suite::exact(
        "CUR-009",
        "currents-accounting",
        "adapter",
        "cur_009_",
        &["cur_009_1", "cur_009_2", "cur_009_3", "cur_009_4"],
    ),
    Suite::exact(
        "CUR-010",
        "currents-service",
        "command_lifecycle",
        "",
        &[
            "a_cancelled_commit_keeps_the_projection",
            "a_panicked_command_task_leaves_an_unknown_outcome",
            "a_plan_replay_refuses_is_refused_before_commit",
            "a_retry_after_a_lost_acknowledgment_reads_history",
            "an_oversized_plan_closure_names_the_limit",
            "an_oversized_preview_names_the_limit",
            "an_oversized_response_names_the_limit",
            "answers_report_the_services_health_and_history_stores_none",
            "cur_010_1",
            "cur_010_2",
            "cur_010_3",
            "cur_010_4",
            "refuses_a_frozen_batch_that_differs_from_its_plan",
        ],
    ),
    Suite::exact(
        "CUR-011",
        "currents-storage",
        "replay",
        "",
        &["cur_011_1", "cur_011_2", "cur_011_3", "cur_011_4"],
    ),
    Suite::exact(
        "CUR-012",
        "currents-acquisition",
        "file_import",
        "",
        &["cur_012_1", "cur_012_2", "cur_012_3", "cur_012_4"],
    ),
    Suite::subset(
        "CUR-013",
        "currents-domain",
        "recognition",
        &[
            "cur_013_1",
            "cur_013_2",
            "cur_013_3",
            "cur_013_4",
            "cur_013_catalog_commands",
        ],
    ),
    Suite::subset(
        "CUR-013",
        "currents-service",
        "recognition",
        &[
            "cur_013_1_service_pending_posted_reopen_and_no_double_money",
            "cur_013_2_service_corroboration_is_one_entry",
            "cur_013_3_service_unknown_and_supported_openings_are_distinct",
            "cur_013_4_service_invalid_money_never_changes_domain_or_native_head",
            "cur_013_catalog_commands_service",
            "catalog_authority_and_ownership_negatives_leave_exact_prefix_unchanged",
            "historical_adoption_keeps_exact_policy_versions_after_later_policy_records",
            "coherent_catalog_corruption_cannot_activate_replay_projection",
            "decisions_record_the_policy_their_requests_name",
        ],
    ),
    Suite::subset(
        "CUR-013",
        "currents-protocol",
        "recognition_commands",
        &["cur_013_complete_command_goldens"],
    ),
    Suite::exact(
        "CUR-014",
        "currents-service",
        "synthetic_slice",
        "",
        &[
            "cur_014_1_import_retains_real_parsed_evidence",
            "cur_014_1_slice_end_to_end",
            "cur_014_2_slice_fault",
            "cur_014_2_import_rejection_and_cancel",
            "cur_014_3_synthetic_enforcement",
        ],
    ),
    Suite::exact(
        "CUR-015",
        "currents-types",
        "relationship_parse",
        "",
        &["cur_015_3_parser_binding_addresses_correction"],
    ),
    Suite::exact(
        "CUR-015",
        "currents-acquisition",
        "relationship_sources",
        "",
        &[
            "relationship_source_keeps_payroll_facets_and_net_only_unknowns",
            "relationship_source_rejects_ambiguous_identity_and_secret_bodies",
            "relationship_profile_is_explicit_bounded_and_never_orders_by_arrival",
            "relationship_capture_retains_exact_bytes_and_separate_times_without_money",
        ],
    ),
    Suite::exact(
        "CUR-015",
        "currents-domain",
        "associations",
        "",
        &[
            "explicit_clearing_and_prepayment_are_declared_assets_not_external_openings",
            "cur_015_4_explicit_owner_expiry_is_nonmonetary_and_absence_is_not_expiry",
            "association_revision_prefixes_are_immutable_and_forks_are_rejected",
            "captured_facets_have_exact_typed_identity_and_explicit_revision_order",
            "captured_facets_need_the_admitted_parser_version",
            "cur_015_1_complete_transfer_preserves_dates_and_separate_fee",
            "transfer_source_arrival_permutations_have_identical_financial_plan",
            "cur_015_2_payroll_requires_distinct_facets_and_explicit_withholding_choice",
            "complete_association_replay_rejects_balanced_wrong_role_atomically",
            "cur_015_3_source_revision_replaces_all_old_claims_without_mutating_history",
            "cur_015_4_source_tombstone_retains_history_and_never_reverses_money",
            "explicit_n_way_duplicates_keep_chosen_survivor_and_reverse_every_redundant_original",
            "cur_015_4_reconnect_is_an_explicit_stable_account_alias_not_new_money",
            "cur_015_opening_boundary_initial_and_remap",
            "cur_015_remap_preserves_existing_recognition_lineage",
            "cur_015_3_explicit_parser_correction_orders_without_recapture_capacity",
            "transfer_recognition_dates_are_corrected_input",
        ],
    ),
    Suite::exact(
        "CUR-015",
        "currents-protocol",
        "association_commands",
        "",
        &["association_command_round_trips_and_rejects_incomplete_bindings"],
    ),
    Suite::exact(
        "CUR-015",
        "currents-service",
        "associations",
        "",
        &[
            "relationship_import_identity_binds_complete_retained_metadata",
            "relationship_capture_uses_real_service_staging_and_reopens_exactly",
            "cur_015_1_real_service_transfer_keeps_dates_and_only_separate_fee_is_spending",
            "cur_015_1_separate_arrival_permutations_rebuild_same_economic_postings",
            "cur_015_2_real_service_payroll_retains_five_facets_and_owner_tax_choice",
            "cur_015_3_real_service_remap_cancellation_reopen_and_tombstone",
            "cur_015_4_real_service_duplicates_expiry_reparse_and_reconnect",
            "cur_015_opening_boundary_encrypted_initial_and_remap",
            "cur_015_remap_lineage_rejection_preserves_encrypted_replay",
            "cur_015_3_real_parser_remap_preserves_raw_cancellation_retry_and_reopen",
            "cur_015_3_parser_profile_rejects_forgery_and_preserves_capture_wire",
        ],
    ),
    Suite::exact(
        "CUR-015",
        "currents-accounting",
        "adapter",
        "cur_015",
        &[
            "cur_015_atomic_multiple_corrections_use_one_prior_prefix",
            "cur_015_initial_recognition_set_preserves_each_effective_date",
            "cur_015_remap_requires_exact_native_retirement_set",
        ],
    ),
    Suite::exact(
        "CUR-015",
        "currents-storage",
        "atomic_closures",
        "cur_015",
        &[
            "cur_015_multiple_corrections_never_publish_a_partial_native_prefix",
            "cur_015_initial_multidate_batch_is_atomic_and_replayable",
            "cur_015_revision_family_preserves_prefix_and_rejects_forks",
            "cur_015_replay_checks_retained_capture_bytes_before_activation",
            "cur_015_replay_checks_retained_parser_profile_bytes_before_activation",
        ],
    ),
    Suite::exact(
        "CUR-016",
        "currents-domain",
        "segment_replacement",
        "",
        &[
            "cur_016_1_replacement_proves_old_boundary",
            "cur_016_1_unresolved_residual_blocks_without_plug",
            "cur_016_anchor_correction_at_same_boundary",
            "cur_016_2_overlapping_active_segments_rejected",
            "cur_016_replacement_rejects_bad_drafts",
            "cur_016_replay_readmits_only_the_exact_plan",
            "cur_016_replacement_refuses_cross_account_and_dependents",
            "cur_016_1_cross_account_backfill",
            "cur_016_1_post_cutoff_activity_untouched",
            "cur_016_1_old_inclusion_map_moves",
            "cur_016_1_partial_or_changed_reemission_refused",
            "cur_016_reemission_refuses_held_posting_ids",
            "cur_016_1_cross_account_residual_blocks",
            "cur_016_1_cross_account_replay",
            "cur_016_claims_outside_change_stay_current",
            "cur_016_organization_on_stable_leg_survives",
            "cur_016_organization_on_retired_leg_asks_owner",
            "cur_016_4_20001_operations_fail_visibly",
            "cur_016_4_commit_record_limit",
        ],
    ),
    Suite::exact(
        "CUR-016",
        "currents-domain",
        "reinterpretation",
        "",
        &[
            "cur_016_reinterpret_deposit_as_income",
            "cur_016_reinterpret_split_purchase",
            "cur_016_reinterpret_refuses_leg_changes",
            "cur_016_reinterpretation_invalidates_claims_in_scope",
            "cur_016_reinterpretation_keeps_organization",
        ],
    ),
    Suite::exact(
        "CUR-016",
        "currents-domain",
        "corrections",
        "",
        &[
            "cur_016_identity_correction_and_claims",
            "cur_016_saved_runs_and_reviews_allow_changes",
            "cur_016_correction_refuses_held_posting_ids",
            "cur_016_leg_provider_revision",
            "cur_016_leg_date_correction",
            "cur_016_leg_split",
            "cur_016_leg_split_asks_organization_remap",
            "cur_016_leg_guards",
            "cur_016_leg_pending_date_correction",
            "cur_016_leg_pending_second_consumer_refused",
        ],
    ),
    Suite::exact(
        "CUR-016",
        "currents-service",
        "durable_corrections",
        "",
        &[
            "cur_016_2_replayed_retirement_blocks_correction",
            "cur_016_durable_correction_rebuilds_immutable_lineage",
            "cur_016_segment_commit_reopens_and_rebuilds",
            "cur_016_segment_commit_rejects_stale_or_altered_plans",
            "cur_016_segment_cancel_and_retry",
            "cur_016_3_2024_backfill_after_2026_declaration",
            "cur_016_1_encrypted_cross_account_commit",
            "cur_016_backfill_invalidates_claim_in_scope",
            "cur_016_replay_checks_invalidations",
            "cur_016_reinterpretation_encrypted_commit",
            "cur_016_4_1200_operation_replacement_is_atomic",
        ],
    ),
    Suite::exact(
        "CUR-016",
        "currents-service",
        "correction_chain",
        "",
        &[
            "cur_016_2_live_tip_can_be_corrected_again_without_a_supersession_cycle",
            "cur_016_2_refund_is_a_new_economic_event_not_a_native_reversal",
            "cur_016_2_reinterpreted_tip_chain",
            "cur_016_leg_correction_encrypted_commit",
            "cur_016_leg_pending_encrypted_commit",
        ],
    ),
    Suite::exact(
        "CUR-016",
        "currents-service",
        "correction_routes",
        "",
        &[
            "cur_016_route_correction_commits_once",
            "cur_016_route_segment_commits_once",
            "cur_016_route_blocked_outcomes",
        ],
    ),
    Suite::exact(
        "CUR-016",
        "currents-protocol",
        "route_commands",
        "cur_016",
        &["cur_016_route_wire_vectors"],
    ),
    Suite::exact(
        "CUR-017",
        "currents-domain",
        "reconciliation_claims",
        "",
        &[
            "cur_017_claim_record_round_trip",
            "cur_017_1_offsetting_omissions",
            "cur_017_1_complete_coverage_is_proposed",
            "cur_017_activity_explicit_exclusion",
            "cur_017_activity_exclusion_reads_live_legs",
            "cur_017_activity_counts_sibling_allocations",
            "cur_017_activity_needs_complete_interval",
            "cur_017_activity_scope_and_basis",
            "cur_017_activity_digest_ignores_posting_ids",
            "cur_017_activity_refuses_other_bases",
            "cur_017_record_and_replay_claim",
            "cur_017_confirm_rechecks_digest",
            "cur_017_partial_claim_cannot_be_confirmed",
            "cur_017_supersession",
            "cur_017_original_confirmation_reproducible",
            "cur_017_replay_rejects_forged_confirmation",
            "cur_017_3_backdated_posting_invalidates",
            "cur_017_3_outside_scope_keeps_claim",
            "cur_017_3_cosmetic_tag_keeps_claim",
            "cur_017_input_changes_invalidate",
            "cur_017_replay_rejects_claim_invalidation_elsewhere",
            "cur_017_invalidated_claim_cannot_be_confirmed",
            "cur_017_claim_read_follows_lifecycle",
            "cur_017_claim_read_refusals",
            "cur_017_later_partial_import_invalidates",
            "cur_017_later_complete_import_keeps_claim",
            "cur_017_other_source_import_keeps_claim",
            "cur_017_retry_after_partial",
            "cur_017_2_circular_anchor",
            "cur_017_balance_agreement_proposed",
            "cur_017_balance_difference_is_partial",
            "cur_017_4_available_posted_never_compared",
            "cur_017_balance_boundary_and_unit",
            "cur_017_balance_needs_anchor",
            "cur_017_balance_kind_product",
            "cur_017_balance_claim_replay_and_applicability",
            "cur_017_anchor_invalidates_activity_claim",
            "cur_017_4_holdings_value_match_fails",
            "cur_017_holdings_exact_match",
            "cur_017_relationship_settled",
            "cur_017_relationship_residual_is_partial",
        ],
    ),
    Suite::exact(
        "CUR-017",
        "currents-service",
        "reconciliation_claims",
        "",
        &[
            "cur_017_storage_checks_dependency_kinds",
            "cur_017_identity_correction_keeps_claims_current",
            "cur_017_route_records_claim",
            "cur_017_route_confirms_and_disputes",
            "cur_017_route_refusals",
            "cur_017_route_names_relationship_accounts",
            "cur_017_service_reads_claim",
        ],
    ),
    Suite::exact(
        "CUR-017",
        "currents-protocol",
        "route_commands",
        "cur_017",
        &["cur_017_wire_vectors_round_trip"],
    ),
    Suite::exact(
        "CUR-018",
        "currents-domain",
        "positions",
        "",
        &[
            "cur_018_policy_revision_round_trip",
            "cur_018_policy_unknown_stays_unknown",
            "cur_018_policy_later_revision_wins_inside_its_dates",
            "cur_018_policy_rejects_bad_requests",
            "cur_018_policy_replay_rejects_forged_revision",
            "cur_018_policy_affected_matches_each_component_s_queries",
            "cur_018_1_older_as_of_received_later_does_not_replace_newer",
            "cur_018_1_requested_date_limits_candidates",
            "cur_018_1_overlapping_boundaries_conflict",
            "cur_018_1_equal_boundary_needs_adopted_priority",
            "cur_018_unknown_opening_returns_movements_only",
            "cur_018_long_history_keeps_the_response_small",
            "cur_018_long_balance_history_keeps_the_response_small",
            "cur_018_long_ledger_keeps_the_discrepancy_small",
            "cur_018_conflict_lists_only_the_conflicting_balances",
            "cur_018_non_candidates_are_counted",
            "cur_018_anchored_balance_is_not_rolled_forward",
            "cur_018_incompatible_candidates_never_selected",
            "cur_018_revised_balance_gives_way_to_its_revision",
            "cur_018_query_refuses_stale_basis",
            "cur_018_query_refuses_bad_scope",
            "cur_018_3_exact_total_needs_every_input",
            "cur_018_3_missing_opening_is_not_zero",
            "cur_018_3_missing_rate_is_not_zero",
            "cur_018_3_missing_value_is_not_zero",
            "cur_018_3_unknown_ownership_is_not_full",
            "cur_018_ownership_is_effective_dated",
            "cur_018_inexact_share_is_omitted",
            "cur_018_liability_subtracts",
            "cur_018_liability_opening_credits_the_amount_owed",
            "cur_018_card_opening_purchase_claim_and_aggregate_agree",
            "cur_018_outside_perimeter_contributes_nothing",
            "cur_018_brokerage_total_counts_once",
            "cur_018_brokerage_parts_when_total_unknown",
            "cur_018_brokerage_unresolved_overlap",
            "cur_018_brokerage_total_wins_when_parts_disagree",
            "cur_018_overlap_declaration_rules",
            "cur_018_1_no_freshness_threshold_is_not_assessed",
            "cur_018_freshness_of_an_instant",
            "cur_018_freshness_of_a_date",
            "cur_018_3_stale_assertion_stays_labeled",
            "cur_018_pending_stays_separate",
            "cur_018_discrepancy_only_for_comparable_balances",
            "cur_018_anchored_balance_and_balance_claim_add_the_same_legs",
            "cur_018_balance_claim_names_only_legs_after_the_anchor",
            "cur_018_coverage_of_the_selected_balance_date",
            "cur_018_4_pages_and_explanation_share_basis",
            "cur_018_4_explanation_names_selection_inputs",
            "cur_018_4_refuses_another_commit",
            "cur_018_4_lagging_index_refused",
            "cur_018_2_sender_included_receiver_excluded_adds_clearing_once",
            "cur_018_2_receiver_included_suppresses_clearing",
            "cur_018_2_both_included_removes_overlap_once",
            "cur_018_2_balance_receipt_before_feed",
            "cur_018_2_partial_receipts",
            "cur_018_journal_balance_membership",
            "cur_018_transfer_beside_an_omission",
            "cur_018_transfer_into_a_represented_part",
            "cur_018_transfer_inside_one_counted_total",
            "cur_018_transfer_fee_leg_moves_no_funds",
            "cur_018_transfer_between_unequal_shares",
            "cur_018_senders_at_different_shares",
            "cur_018_senders_at_equal_shares_written_differently",
            "cur_018_later_transfer_needs_coverage",
            "cur_018_admitted_transfer_rows_decide_membership",
            "cur_018_matched_bank_lines_decide_admitted_membership",
            "cur_018_admission_checks_matched_bank_lines",
            "cur_018_opening_inclusion_decides_earlier_legs",
            "cur_018_uncounted_sender_leaves_amount_unknown",
        ],
    ),
    Suite::exact(
        "CUR-018",
        "currents-service",
        "positions",
        "",
        &[
            "cur_018_4_service_query_uses_one_basis",
            "a_commit_between_pages_leaves_the_second_page_at_their_basis",
            "one_planner_serves_every_commit",
            "cur_018_policy_commands_authorized_and_versioned",
            "cur_018_policy_freshness_edit_affects_only_its_source",
            "cur_018_policy_priority_edit_affects_only_ties",
            "cur_018_policy_ownership_edit_affects_only_named_account",
            "cur_018_policy_unknown_not_defaulted",
        ],
    ),
    Suite::exact(
        "CUR-019",
        "currents-domain",
        "organization",
        "",
        &[
            "cur_019_owner_meaning_replays_identically",
            "cur_019_revisions_keep_prior_meaning",
            "cur_019_revision_guards",
            "cur_019_override_actions",
            "cur_019_1_processor_change_maps_stable_merchant",
            "cur_019_1_category_exception_survives_import",
            "cur_019_precedence_owner_provider_unknown",
            "cur_019_alias_conflict_is_explicit",
            "cur_019_s6_journey_rebuilds_identical_meaning",
            "cur_019_2_split_sums_exactly",
            "cur_019_2_largest_remainder_is_deterministic",
            "cur_019_2_parent_and_child_tags_count_leg_once",
            "cur_019_2_category_selector_sums_portions",
            "cur_019_4_injected_source_text_stays_data",
            "cur_019_4_proposal_retains_provenance",
            "cur_019_4_proposal_cannot_adopt_or_run_commands",
            "cur_019_4_owner_adopts_proposal",
            "cur_019_2_correction_split_asks_remap",
            "cur_019_2_remap_refuses_dropping_or_duplicating",
            "cur_019_2_merge_asks_remap",
            "cur_019_edited_note_needs_one_successor",
            "cur_019_2_family_remap_asks_remap",
            "cur_019_2_family_remap_refuses_wrong_answers",
            "cur_019_1_category_exception_survives_rule_version",
            "cur_019_rule_tiers_order",
            "cur_019_equal_priority_conflict_is_explicit",
            "cur_019_bulk_preview_lists_exact_identities",
            "cur_019_rule_preview_reaches_every_matched_leg",
            "cur_019_owner_preserve_skips_rule_value",
            "cur_019_3_internal_rule_adopts_with_attribution",
            "cur_019_3_external_caller_cannot_claim_rule_authority",
            "cur_019_3_conflicting_rule_returns_proposal",
            "cur_019_3_revoked_or_changed_version_grant_cannot_adopt",
            "cur_019_3_replay_rejects_forged_rule_authority",
        ],
    ),
    Suite::exact(
        "CUR-019",
        "currents-service",
        "route_commands",
        "cur_019",
        &[
            "cur_019_route_sets_organization",
            "cur_019_route_preserve_skips_held_legs",
            "cur_019_route_lists_party_changes",
            "cur_019_route_sets_rule_and_grant",
            "cur_019_route_rule_skips_owner_values",
            "cur_019_route_lists_rule_conflicts",
            "cur_019_route_rule_samples_skipped_legs",
            "cur_019_route_rule_lists_every_skipped_leg_of_a_sample",
            "cur_019_route_refusals",
            "cur_019_route_remap_names_replacement_accounts",
            "cur_019_rule_run_adopts_granted_values",
            "cur_019_rule_run_proposes_uncovered_legs",
            "cur_019_rule_run_follows_rule_order",
            "cur_019_rule_run_after_loan_payment",
            "cur_019_rule_run_failure_keeps_owner_commit",
            "cur_019_clients_cannot_send_rule_adoption",
        ],
    ),
    Suite::exact(
        "CUR-019",
        "currents-protocol",
        "route_commands",
        "cur_019",
        &["cur_019_wire_vectors_round_trip"],
    ),
    Suite::exact(
        "CUR-020",
        "currents-domain",
        "review_and_history",
        "cur_020_",
        &[
            "cur_020_1_review_has_no_financial_effect",
            "cur_020_4_scoped_history",
            "cur_020_6_governing_disposition",
            "cur_020_7_review_paging",
            "cur_020_10_refund_link",
            "cur_020_10_refund_link_refusals",
            "cur_020_10_correction_ignores_refund_link",
            "cur_020_10_refund_link_replays",
            "cur_020_refund_relinks_after_purchase_retires",
            "cur_020_8_unreviewed_activity",
            "cur_020_1_revised_amount_reopens",
            "cur_020_8_replacement_ignores_reviews",
            "cur_020_4_balances_listing",
            "cur_020_4_manual_observations_listing",
            "cur_020_4_ownership_effects_listing",
            "cur_020_4_ownership_effects_listing_keeps_unknown_pairs",
            "cur_020_4_listing_refusals",
            "cur_020_2_report_semantics",
            "cur_020_3_unknown_buckets",
            "cur_020_12_report_paging",
            "cur_020_2_restated_refunds",
            "cur_020_3_incomplete_average",
            "cur_020_3_trend_buckets",
            "cur_020_12_trend_paging",
            "cur_020_9_new_counterparty",
            "cur_020_9_amount_threshold",
            "cur_020_9_suspected_duplicate",
            "cur_020_9_filters_combine",
        ],
    ),
    Suite::exact(
        "CUR-020",
        "currents-service",
        "review_and_history",
        "",
        &[
            "cur_020_5_review_route",
            "cur_020_5_history_route",
            "cur_020_10_refund_route",
            "cur_020_review_scope_names_target_accounts",
            "cur_020_review_refuses_dataset_target",
            "cur_020_11_report_route",
        ],
    ),
    Suite::exact(
        "CUR-021",
        "currents-domain",
        "securities",
        "",
        &[
            "cur_021_security_identity_requires_source_identifier",
            "cur_021_local_mapping_joins_sources",
            "cur_021_control_roles_follow_unit_kind",
            "cur_021_position_links_security_accounts",
            "cur_021_ordinary_adoption_refuses_security_postings",
            "cur_021_replay_readmits_declarations",
            "cur_021_1_buy_commits_cash_and_quantity",
            "cur_021_1_sale_holds_proceeds_in_disposal_clearing",
            "cur_021_1_buy_fee_capitalized_once",
            "cur_021_1_missing_side_stays_explicit",
            "cur_021_1_no_sum_of_dollars_and_shares",
            "cur_021_corrections_refuse_trades",
            "cur_021_3_incomplete_snapshot_keeps_missing_security",
            "cur_021_3_complete_snapshot_records_absence_assertion",
            "cur_021_3_absence_follows_scope",
            "cur_021_snapshot_keeps_unmapped_positions",
            "cur_021_3_unmapped_position_withholds_absences",
            "cur_021_3_absence_versions_follow_publication_order",
            "cur_021_snapshot_replay",
            "cur_021_2_reinvested_dividend_is_one_pair",
            "cur_021_reinvested_dividend_corrections_refused",
            "cur_021_duplicate_merge_refuses_reinvested_dividend",
            "cur_021_family_remap_refuses_reinvested_dividend",
            "cur_021_2_split_keeps_carrying_amount",
            "cur_021_2_fractional_cash_in_lieu_is_distinct",
            "cur_021_unsupported_corporate_action_stays_unresolved",
            "cur_021_actions_replay",
            "cur_021_4_pre_split_price_rejected",
            "cur_021_4_compatible_price_values_holding",
            "cur_021_4_source_total_never_double_counts",
            "cur_021_allocation_by_known_value",
            "cur_021_source_value_history",
            "cur_021_quantity_opening_from_holdings",
            "cur_021_quantity_opening_boundary",
            "cur_021_quantity_opening_refusals",
            "cur_021_quantity_segment_replacement_refused",
            "cur_021_quantity_opening_replay",
            "cur_021_transfer_keeps_security_identity",
            "cur_021_transfer_partial_arrivals",
            "cur_021_transfer_refuses_mixed_units",
            "cur_021_transfer_owns_arrival_row",
            "cur_021_holdings_claim_supported",
            "cur_021_holdings_claim_quantity_mismatch",
            "cur_021_holdings_claim_security_without_journal_quantity",
            "trade_posting_in_another_unit_is_corrected_input",
        ],
    ),
    Suite::exact(
        "CUR-021",
        "currents-acquisition",
        "holdings_sources",
        "",
        &[
            "cur_021_snapshot_rejects_bad_input",
            "cur_021_price_rejects_bad_input",
        ],
    ),
    Suite::exact(
        "CUR-021",
        "currents-protocol",
        "route_commands",
        "cur_021",
        &["cur_021_wire_vectors_round_trip"],
    ),
    Suite::exact(
        "CUR-021",
        "currents-service",
        "route_commands",
        "cur_021",
        &["cur_021_wire_reinvest_and_revise_security"],
    ),
    Suite::exact(
        "CUR-022",
        "currents-domain",
        "lot_basis",
        "",
        &[
            "cur_022_1_fractional_fifo_basis",
            "cur_022_1_unrealized_needs_compatible_price",
            "cur_022_2_unknown_cohort_blocks_fifo",
            "cur_022_2_future_purchase_unavailable",
            "cur_022_3_fee_and_unknown_cost_read",
            "cur_022_basis_read_writes_nothing",
            "cur_022_1_sale_posts_basis_and_gain",
            "cur_022_3_gross_and_net_gain_once",
            "cur_022_3_unknown_basis_posts_no_gain",
            "cur_022_4_partial_cents_sum_to_cost",
            "cur_022_adoption_order_and_refusals",
            "cur_022_corrections_refuse_allocations",
            "cur_022_unresolved_action_leaves_basis_unknown",
            "cur_022_split_keeps_aggregate_cost",
            "cur_022_cash_in_lieu_allocates_fraction",
            "cur_022_sale_after_split_uses_new_quantities",
            "cur_022_unsupported_action_keeps_basis_unknown",
            "cur_022_inexact_split_leaves_basis_unknown",
            "cur_022_unknown_cash_in_lieu_still_consumes",
            "cur_022_2_explicit_choice_needs_support_and_preview",
            "cur_022_2_explicit_choice_refusals",
            "cur_022_explicit_then_fifo",
            "cur_022_4_cost_correction_reverses_gain",
            "cur_022_4_date_correction_reorders_fifo",
            "cur_022_4_quantity_correction_reverses_later_allocations",
            "cur_022_4_sale_correction_reverses_own_allocation",
            "cur_022_4_correction_keeps_earlier_cash_in_lieu",
            "cur_022_trade_correction_refusals",
            "cur_022_transfer_keeps_acquisition_dates",
            "cur_022_transfer_partial_and_unknown_lots",
            "cur_022_transfer_lots_not_before_arrival",
            "cur_022_trade_correction_reaches_transfer",
            "cur_022_4_split_correction_reverses_gain",
            "cur_022_split_correction_refusals",
            "cur_022_split_correction_keeps_basis_number",
            "cur_022_split_correction_reaches_transfer",
            "cur_022_corrections_list_unpriced_transfer",
            "cur_022_backfill_rebuilds_cohorts",
            "cur_022_backfill_residual",
            "cur_022_backfill_reverses_dependent_basis",
            "cur_022_backfill_reaches_transfer",
            "cur_022_backfill_refusals",
            "cur_022_backfill_replay",
        ],
    ),
    Suite::exact(
        "CUR-022",
        "currents-service",
        "route_commands",
        "cur_022",
        &["cur_022_wire_investment_commands"],
    ),
    Suite::exact(
        "CUR-022",
        "currents-service",
        "investment_queries",
        "",
        &[
            "cur_022_investment_queries",
            "cur_022_investment_query_refusals",
        ],
    ),
    Suite::exact(
        "CUR-022",
        "currents-protocol",
        "route_commands",
        "cur_022",
        &["cur_022_wire_vectors_round_trip"],
    ),
    Suite::exact(
        "CUR-023",
        "currents-domain",
        "currency_exchange",
        "",
        &[
            "cur_023_1_currencies_balance_separately",
            "cur_023_1_exchange_control_excluded_from_wealth",
            "cur_023_2_quote_direction",
            "cur_023_2_reciprocal_quote_refused",
            "cur_023_2_inconsistent_amount_refused",
            "cur_023_2_quantization_within_increment",
            "cur_023_exchange_role_rules",
            "cur_023_replay_readmits_only_the_exact_exchange",
            "cur_023_corrections_refuse_exchanges",
            "cur_023_3_source_fee_charged_once",
            "cur_023_3_destination_fee_charged_once",
            "cur_023_3_both_fees",
            "cur_023_3_no_rounding_plug",
            "cur_023_2_mismatch_kept_unresolved",
            "cur_023_unresolved_needs_owner_choice",
            "cur_023_rates_publish_and_replay",
            "cur_023_rate_rows_refused",
            "cur_023_rate_lookup_rules",
            "cur_023_4_fresh_rate_converts",
            "cur_023_4_missing_rate_stays_unconverted",
            "cur_023_4_stale_rate_labeled_unconverted",
            "cur_023_4_future_rate_cannot_answer_old_basis",
            "cur_023_exchange_quote_never_converts",
            "cur_023_converted_share_is_exact",
            "cur_023_liability_in_other_currency_subtracts",
            "cur_023_transfer_in_other_currency_stays_unknown",
            "cur_023_explanation_names_the_rate",
            "cur_023_oracle_fixtures_match_engine",
            "cur_023_valuation_converts_other_currency_cash",
            "cur_023_valuation_missing_rate_leaves_cash_unknown",
            "cur_023_valuation_converts_price_in_other_currency",
            "cur_023_valuation_price_without_rate_is_unknown",
            "cur_023_valuation_price_choice",
            "cur_023_allocation_uses_converted_values",
            "cur_023_holdings_valued_in_aggregate",
            "cur_023_holdings_without_opening_stay_unknown",
            "cur_023_holdings_without_price_missing_value",
            "cur_023_holdings_price_basis_mismatch",
            "cur_023_holdings_unknown_quantity",
            "cur_023_holdings_priced_in_other_currency",
            "cur_023_reported_market_value_not_counted",
            "cur_023_brokerage_parts_count_once",
            "cur_023_completed_security_transfer_counts_once",
            "cur_023_security_transfer_before_sending_counts_once",
            "cur_023_security_transfer_in_flight_is_indeterminate",
        ],
    ),
    Suite::exact(
        "CUR-023",
        "currents-acquisition",
        "rate_sources",
        "",
        &["cur_023_rates_parse_rows"],
    ),
    Suite::exact(
        "CUR-023",
        "currents-service",
        "route_commands",
        "cur_023",
        &["cur_023_wire_exchange", "cur_023_rates_and_holdings_import"],
    ),
    Suite::exact(
        "CUR-023",
        "currents-protocol",
        "route_commands",
        "cur_023",
        &["cur_023_wire_vectors_round_trip"],
    ),
    Suite::exact(
        "CUR-024",
        "currents-domain",
        "manual_positions_and_loans",
        "",
        &[
            "cur_024_manual_observation_recorded",
            "cur_024_manual_observation_refusals",
            "cur_024_manual_revision_replaces_prior",
            "cur_024_2_manual_age_stays_at_as_of",
            "cur_024_manual_selection_order",
            "cur_024_4_manual_liability_sign",
            "cur_024_manual_threshold_policy",
            "cur_024_loan_balance_kinds_kept_apart",
            "cur_024_latest_lender_balance_of_each_kind_listed",
            "cur_024_loan_payoff_not_reconciled",
            "cur_024_3_half_owned_asset_counts_half",
            "cur_024_3_unknown_ownership_not_counted",
            "cur_024_3_boundary_transfer_classified",
            "cur_024_3_completed_transfers_are_counted",
            "cur_024_3_transfer_in_flight_is_listed",
            "cur_024_3_unknown_memberships_are_counted",
            "cur_024_manual_transfer_range_stays_narrow",
            "cur_024_manual_observation_dates_transfer_legs",
            "cur_024_3_counts_need_both_components",
            "cur_024_1_known_payment_decomposed",
            "cur_024_loan_payment_refusals",
            "cur_024_4_loan_liability_sign",
            "cur_024_loan_payment_replay",
            "cur_024_1_unknown_payment_never_reduces_principal",
            "cur_024_1_known_principal_unknown_interest",
            "cur_024_unresolved_payment_with_lender_balance",
            "cur_024_unresolved_account_refusals",
            "cur_024_1_unresolved_portion_resolved",
            "cur_024_loan_payment_resolution_refusals",
            "cur_024_loan_payment_resolution_replay",
        ],
    ),
    Suite::exact(
        "CUR-024",
        "currents-service",
        "route_commands",
        "cur_024",
        &["cur_024_wire_commands", "cur_024_wire_commands_refused"],
    ),
    Suite::exact(
        "CUR-024",
        "currents-protocol",
        "route_commands",
        "cur_024",
        &["cur_024_wire_vectors_round_trip"],
    ),
    Suite::exact(
        "CUR-025",
        "currents-planning",
        "portable_planning",
        "",
        &[
            "cur_025_1",
            "cur_025_2",
            "cur_025_3",
            "cur_025_4",
            "cur_025_replace_exceptions",
            "cur_025_expand_history_per_generation_calendar",
            "cur_025_revision_invalidates_changed_planned_legs",
        ],
    ),
    Suite::exact(
        "CUR-025",
        "currents-service",
        "durable_planning",
        "",
        &[
            "cur_025_service_durable_revisions_and_no_recognition",
            "cur_025_replay_derives_each_commitment_again",
            "cur_025_service_restores_calendars_from_retained_bytes",
            "cur_025_set_commitment_route",
            "cur_025_set_scenario_and_assumption_routes",
            "cur_025_scenario_and_assumption_refusals",
            "cur_025_replay_checks_each_scenario_and_assumption_again",
        ],
    ),
    Suite::exact(
        "CUR-026",
        "currents-domain",
        "forecast_matching",
        "",
        &[
            "cur_026_1",
            "cur_026_2",
            "cur_026_3",
            "cur_026_4",
            "cur_026_correction_invalidates_match",
            "cur_026_remapped_and_skipped_occurrences",
            "cur_026_hold_posted_as_two_legs",
            "cur_026_matches_never_overallocate",
            "cur_026_match_cost_is_flat",
            "cur_026_zero_version_releases_match",
        ],
    ),
    Suite::exact(
        "CUR-026",
        "currents-service",
        "forecast_matching",
        "",
        &["cur_026_route_replay", "cur_026_older_generation_calendar"],
    ),
    Suite::exact(
        "CUR-027",
        "currents-planning",
        "household_forecasts",
        "",
        &[
            "cur_027_4",
            "cur_027_base_run",
            "cur_027_1",
            "cur_027_2",
            "cur_027_card_payment_rule",
            "cur_027_transfer_two_units",
            "cur_027_card_payment_two_units",
            "cur_027_3_save_ignores_algorithm",
            "cur_027_compare",
            "cur_027_run_checks_calendar_list",
        ],
    ),
    Suite::exact(
        "CUR-027",
        "currents-service",
        "household_forecasts",
        "",
        &[
            "cur_027_route_replay_run",
            "cur_027_run_before_recovery",
            "cur_027_route_replay_save",
            "cur_027_3_saved_run_unchanged",
            "cur_027_3_new_comparison",
            "cur_027_remapped_match_forecast",
            "cur_027_remapped_match_comparison",
            "cur_027_older_generation_calendar",
            "cur_027_mixed_calendar_versions",
            "cur_027_release_and_rematch",
            "cur_027_revision_invalidates_and_rematch",
            "cur_027_instant_balance_previous_day",
            "cur_027_instant_balance_same_day",
            "cur_027_instant_balance_next_day",
        ],
    ),
    Suite::exact(
        "CUR-028",
        "currents-planning",
        "recurrence_suggestions",
        "",
        &[
            "cur_028_1",
            "cur_028_1_order",
            "cur_028_1_refusals",
            "cur_028_2",
            "cur_028_3_insufficient",
        ],
    ),
    Suite::exact(
        "CUR-028",
        "currents-service",
        "suggestions",
        "",
        &[
            "cur_028_query",
            "cur_028_2_gathered",
            "cur_028_3_exclusions",
            "cur_028_4",
        ],
    ),
    Suite::exact(
        "CUR-029",
        "currents-cipher",
        "currents_cipher",
        "cur_029_",
        &["tests::cur_029_5"],
    ),
    Suite::exact(
        "CUR-029",
        "currents-protocol",
        "wire_envelopes",
        "cur_029_",
        &["cur_029_7_vectors", "cur_029_8"],
    ),
    Suite::exact(
        "CUR-029",
        "currents-storage",
        "encrypted_archives",
        "",
        &[
            "archive_manifest_schema",
            "cur_029_2",
            "cur_029_3_key_and_profile",
            "cur_029_3_oversized_fields",
            "cur_029_3_relations",
            "cur_029_3_schema_objects",
            "cur_029_3_unexpected_schema",
            "cur_029_4_disk_full",
            "cur_029_4_kill",
            "cur_029_4_space_shortage",
            "cur_029_limits",
        ],
    ),
    Suite::exact(
        "CUR-029",
        "currents-service",
        "archives",
        "",
        &[
            "cur_029_1",
            "cur_029_1_every_variant",
            "cur_029_1_omissions",
            "cur_029_1_scratch",
            "cur_029_1_unpublished",
            "cur_029_7",
        ],
    ),
    Suite::exact(
        "CUR-029",
        "currents-verify",
        "replay_cli",
        "cur_029_",
        &["cur_029_6", "cur_029_6_paths"],
    ),
    Suite::exact(
        "CUR-030",
        "currents-service",
        "snapshot_launch",
        "cur_030",
        &[
            "cur_030_1",
            "cur_030_3_damaged_history",
            "cur_030_3_matched",
            "cur_030_3_mismatch",
            "cur_030_3_refusals",
        ],
    ),
    Suite::exact(
        "CUR-031",
        "currents-storage",
        "generation_activation",
        "",
        &[
            "cur_031_1_exclusive",
            "cur_031_1_io_faults",
            "cur_031_1_kill",
            "cur_031_1_marker_refusals",
            "cur_031_1_registry",
            "cur_031_1_retained",
        ],
    ),
    Suite::exact(
        "CUR-031",
        "currents-service",
        "key_generations",
        "",
        &[
            "cur_031_2_rotate",
            "cur_031_2_unactivated",
            "cur_031_3_refusals",
            "cur_031_3_restore",
            "cur_031_3_restore_over_running",
            "cur_031_4_retention",
        ],
    ),
    Suite::exact(
        "CUR-032",
        "currents-storage",
        "key_custody",
        "",
        &[
            "cur_032_2_plaintext_substitute",
            "cur_032_4_file_modes",
            "cur_032_4_private_root",
            "cur_032_4_symlinks",
        ],
    ),
    Suite::exact(
        "CUR-032",
        "currents-service",
        "lock_lifecycle",
        "",
        &[
            "cur_032_1_locked_writes_nothing",
            "cur_032_3_inactivity",
            "cur_032_5_lock_cancels_check",
            "cur_032_5_replay_check_schedule",
        ],
    ),
    // The native evidence refuses a macOS entry that lacks a key custody
    // test.
    Suite::exact(
        "CUR-032",
        "xtask",
        "xtask",
        "cur_032_",
        &["native::tests::cur_032_native_report"],
    ),
    Suite::exact(
        "CUR-033",
        "currents-storage",
        "backup_retention",
        "",
        &[
            "cur_033_1_degraded",
            "cur_033_1_destination",
            "cur_033_1_due",
            "cur_033_1_record",
            "cur_033_6_orphans",
        ],
    ),
    Suite::exact(
        "CUR-033",
        "currents-service",
        "backup_protection",
        "",
        &[
            "cur_033_2_back_up",
            "cur_033_2_failure",
            "cur_033_2_loss_restore",
            "cur_033_2_restore_check",
            "cur_033_3_no_pruning",
            "cur_033_5_rollback_label",
        ],
    ),
    Suite::exact(
        "CUR-033",
        "currents-service",
        "retention",
        "",
        &[
            "cur_033_4_delete",
            "cur_033_4_delete_plan",
            "cur_033_6_other_instance",
            "cur_033_6_retirement_guard",
        ],
    ),
    // The native evidence refuses a macOS entry that lacks a backup setup
    // test.
    Suite::exact(
        "CUR-033",
        "xtask",
        "xtask",
        "cur_033_",
        &["native::tests::cur_033_native_report"],
    ),
    Suite::exact(
        "CUR-034",
        "currents-service",
        "owner_open",
        "",
        &[
            "cur_034_owner_create_then_open",
            "cur_034_owner_open_refusals",
            "cur_034_owner_open_wrong_key",
            "cur_034_owner_request_has_no_key",
            "cur_034_owner_single_writer",
        ],
    ),
    Suite::exact(
        "CUR-034",
        "currents-ffi",
        "owner_abi",
        "",
        &[
            "cur_034_abi_argument_checks",
            "cur_034_abi_handle_safety",
            "cur_034_abi_open_close",
            "cur_034_abi_open_refused",
            "cur_034_abi_status_values",
        ],
    ),
    Suite::exact(
        "CUR-034",
        "currents-ffi",
        "requests",
        "",
        &[
            "cur_034_begin_lock_cancels_check",
            "cur_034_buffer_ownership",
            "cur_034_close_revokes_sessions",
            "cur_034_maintain_rebuild",
            "cur_034_panic_boundary",
            "cur_034_rust_postdispatch_faults",
            "cur_034_session_binding",
        ],
    ),
    Suite::exact(
        "CUR-034",
        "currents-ffi",
        "currents_ffi",
        "cur_034_",
        &[
            "grants::tests::cur_034_production_refuses_approval",
            "tests::cur_034_abi_panic_guard",
        ],
    ),
    // The header drift check, among the xtask binary's other unit tests.
    Suite::exact(
        "CUR-034",
        "xtask",
        "xtask",
        "cur_034_",
        &["quality::tests::cur_034_header_drift"],
    ),
    Suite::exact(
        "CUR-035",
        "currents-ffi",
        "key_id",
        "",
        &["cur_035_active_key_id"],
    ),
    // The native evidence refuses a macOS entry that lacks an owner process
    // test.
    Suite::exact(
        "CUR-035",
        "xtask",
        "xtask",
        "cur_035_",
        &["native::tests::cur_035_native_report"],
    ),
    // The native evidence refuses a macOS entry that lacks a CUR-036 test.
    Suite::exact(
        "CUR-036",
        "xtask",
        "xtask",
        "cur_036_",
        &["native::tests::cur_036_native_report"],
    ),
    Suite::exact(
        "CUR-036",
        "currents-ffi",
        "scoped_authority",
        "cur_036_",
        &[
            "cur_036_fresh_authorization_time",
            "cur_036_operation_scope",
            "cur_036_4",
        ],
    ),
    Suite::exact(
        "CUR-036",
        "currents-ffi",
        "owner_approval",
        "",
        &["cur_036_2", "cur_036_3"],
    ),
    Suite::exact(
        "CUR-036",
        "currents-ffi",
        "currents_ffi",
        "cur_036_",
        &["grants::tests::cur_036_production_needs_helper"],
    ),
    // The native evidence refuses a macOS entry that lacks a CUR-037 test.
    Suite::exact(
        "CUR-037",
        "xtask",
        "xtask",
        "cur_037_",
        &["native::tests::cur_037_native_report"],
    ),
    Suite::exact(
        "CUR-037",
        "currents-service",
        "directory",
        "",
        &["cur_037_directory", "cur_037_directory_pages"],
    ),
    Suite::exact(
        "CUR-037",
        "currents-service",
        "native_journeys",
        "",
        &["cur_037_native_fixtures"],
    ),
    Suite::exact(
        "CUR-037",
        "currents-ffi",
        "scoped_authority",
        "cur_037_",
        &["cur_037_directory_scope"],
    ),
    Suite::exact(
        "CUR-037",
        "currents-domain",
        "review_and_history",
        "cur_037_",
        &["cur_037_leg_values"],
    ),
    Suite::exact(
        "CUR-038",
        "currents-service",
        "dataset_setup",
        "cur_038_",
        &[
            "cur_038_dataset_setup",
            "cur_038_dataset_setup_refusals",
            "cur_038_dataset_setup_replay",
            "cur_038_declare_currency",
        ],
    ),
    Suite::exact(
        "CUR-038",
        "currents-protocol",
        "route_commands",
        "cur_038_",
        &["cur_038_wire_vectors_round_trip"],
    ),
    // The native evidence refuses a macOS entry that lacks a CUR-039 test.
    Suite::exact(
        "CUR-039",
        "xtask",
        "xtask",
        "cur_039_",
        &["native::tests::cur_039_native_report"],
    ),
    Suite::exact(
        "CUR-039",
        "currents-verify",
        "replay_cli",
        "cur_039_",
        &["cur_039_2", "cur_039_2_fixture", "cur_039_2_key_id"],
    ),
    Suite::exact(
        "CUR-040",
        "currents-service",
        "read_scope",
        "",
        &[
            "cur_040_1",
            "cur_040_1_positions",
            "cur_040_1_review",
            "cur_040_directory_scope",
            "cur_040_positions_every",
            "cur_040_read_scope_every",
        ],
    ),
    Suite::exact(
        "CUR-040",
        "currents-ffi",
        "scoped_authority",
        "cur_040_",
        &[
            "cur_040_2",
            "cur_040_agent_grant",
            "cur_040_grant_change",
            "cur_040_proposal_scope",
            "cur_040_read_scope_abi",
        ],
    ),
    // The native evidence refuses a macOS entry that lacks a CUR-040 test.
    Suite::exact(
        "CUR-040",
        "xtask",
        "xtask",
        "cur_040_",
        &["native::tests::cur_040_native_report"],
    ),
    Suite::exact(
        "CUR-040",
        "currents-service",
        "archives",
        "cur_029_1_every_variant",
        &["cur_029_1_every_variant"],
    ),
    Suite::exact(
        "CUR-044",
        "currents-acquisition",
        "financekit_route",
        "",
        &[
            "cur_044_1",
            "cur_044_3",
            "cur_044_4",
            "cur_044_no_account_probe",
        ],
    ),
    Suite::exact(
        "CUR-047",
        "currents-service",
        "household_readiness",
        "",
        &["cur_047_1", "cur_047_2", "cur_047_3"],
    ),
    Suite::exact(
        "CUR-049",
        "currents-service",
        "privacy_and_hostile_input",
        "",
        &[
            "cur_049_1_canary_channels",
            "cur_049_2_archive_bytes",
            "cur_049_2_import_bytes",
            "cur_049_2_request_bytes",
        ],
    ),
    // The outbound check and the network dependency rule, among the xtask
    // binary's other unit tests.
    Suite::subset(
        "CUR-049",
        "xtask",
        "xtask",
        &[
            "checks::network_direction_tests::cur_049_3_network_dependencies",
            "quality::tests::cur_049_3_outbound_sources",
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::{BTreeMap, BTreeSet, GATES, SUITES, Suite, drift, suites};

    const EXACT: Suite = Suite::exact("CUR-900", "pkg", "target", "cur_900_", &["cur_900_1"]);
    const SUBSET: Suite = Suite::subset("CUR-901", "pkg", "target", &["cur_901_1"]);

    #[test]
    fn exact_suites_refuse_missing_and_unlisted_tests_inside_their_filter() {
        assert_eq!(EXACT.drift(["cur_900_1", "other"]), None);
        let missing = EXACT.drift(["cur_900_1_renamed"]).unwrap();
        assert!(missing.contains("missing cur_900_1"), "{missing}");
        assert!(missing.contains("unlisted cur_900_1_renamed"), "{missing}");
        let extra = EXACT.drift(["cur_900_1", "cur_900_2"]).unwrap();
        assert!(extra.contains("unlisted cur_900_2"), "{extra}");
    }

    #[test]
    fn subset_suites_refuse_only_missing_tests() {
        assert_eq!(SUBSET.drift(["cur_901_1", "cur_901_2"]), None);
        let missing = SUBSET.drift(["cur_901_2"]).unwrap();
        assert!(missing.contains("missing cur_901_1"), "{missing}");
    }

    #[test]
    fn a_missing_binary_is_drift() {
        let found = drift(&BTreeMap::new());
        assert_eq!(found.len(), SUITES.len());
        assert!(found[0].contains("no test binary currents-types/workspace_gates"));
    }

    #[test]
    fn no_two_suites_check_the_same_tests() {
        let mut seen = BTreeSet::new();
        for suite in SUITES {
            let key = (suite.package, suite.target, suite.filter);
            assert!(seen.insert(key), "{} {} twice", suite.label(), suite.filter);
        }
    }

    #[test]
    fn every_suite_names_its_tests_once() {
        for suite in SUITES {
            let unique: BTreeSet<_> = suite.tests.iter().collect();
            assert_eq!(unique.len(), suite.tests.len(), "{}", suite.label());
            assert!(!suite.tests.is_empty(), "{}", suite.label());
        }
    }

    #[test]
    fn every_gate_has_suites_and_every_suite_one_gate() {
        let mut tickets = BTreeSet::new();
        for gate in GATES {
            assert!(tickets.insert(gate.ticket), "{} twice", gate.ticket);
            assert!(suites(gate.ticket).is_ok(), "{} has no suites", gate.ticket);
        }
        for suite in SUITES {
            assert!(
                tickets.contains(suite.ticket),
                "{} has no gate",
                suite.label()
            );
        }
    }

    #[test]
    fn a_ticket_with_no_suites_fails() {
        let error = suites("CUR-900").unwrap_err();
        assert!(error.contains("CUR-900 has no suites"), "{error}");
    }

    #[test]
    fn every_gate_file_exists() {
        let root = crate::checks::root();
        for gate in GATES {
            for file in gate.files {
                assert!(root.join(file).is_file(), "{} {file}", gate.ticket);
            }
        }
    }
}
