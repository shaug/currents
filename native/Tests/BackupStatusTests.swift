#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: the app's backup status over a fake owner link, a fake helper
// and a stand-in helper script. The test opens no dataset.

/// An owner link whose `protection()` answers the report the test sets,
/// and counts the reads.
private actor ReportLink: OwnerLink {
    private var report: Data?
    private(set) var reads = 0

    func answer(_ report: Data?) { self.report = report }

    func protection() -> Data? {
        reads += 1
        return report
    }

    func connect() -> UUID { UUID() }
    var session: UUID? { nil }
    func send(_ request: Data) -> OwnerAnswer { .disconnected }
    func create() -> SetupCode { .ok }
    func unlock(reason: String) -> SetupCode { .ok }
}

/// A helper that records each run's mode and answers `outcome`. A held run
/// waits for `release()` before it answers.
private actor Runs: BackupLauncher {
    var outcome = BackupRunOutcome.done
    var held = false
    private var gate: CheckedContinuation<Void, Never>?
    private(set) var modes: [BackupMode] = []

    func set(_ outcome: BackupRunOutcome, held: Bool = false) { (self.outcome, self.held) = (outcome, held) }

    func run(_ mode: BackupMode) async -> BackupRunOutcome {
        modes.append(mode)
        if held { await withCheckedContinuation { gate = $0 } }
        return outcome
    }

    /// Lets a waiting held run answer.
    func release() {
        gate?.resume()
        gate = nil
    }

    var waiting: Bool { gate != nil }
}

/// A protection report as the owner answers it, with a rollback and the
/// latest backup when `rollback` is set.
private func report(_ action: String, _ degraded: [String] = [], rollback: Bool = false) -> Data {
    let reasons = degraded.map { #""\#($0)""# }.joined(separator: ",")
    let restored = rollback
        ? #","rollback":{"through":"7","newer":{"cutoff":"9"}},"current":{"recovery_key_id":"\#(String(repeating: "0", count: 32))"}"#
        : ""
    return Data(#"{"action":"\#(action)","degraded":[\#(reasons)]\#(restored)}"#.utf8)
}

@MainActor @Test func cur_038_backup_status() async throws {
    let link = ReportLink()
    let runs = Runs()
    let model = BackupStatusModel(link: link, launcher: runs)

    // Each report shows its headline and sentences. Set Up Backups always
    // shows, and Back Up Now only when the report asks for the key.
    let current = "Backups are current", attention = "Backups need attention"
    let due = "A backup is due; the Mac backs up with its copy of the key"
    for (action, degraded, headline, sentences, backUp) in [
        ("Wait", [], current, [], false),
        ("Wait", ["NoDestination"], attention, ["No backup folder is set up."], false),
        ("Wait", ["DestinationUnavailable"], attention, ["The backup folder is not available."], false),
        ("Wait", ["SameDevice"], attention, ["The backup folder is on this Mac's own disk."], false),
        ("BackUp", ["Overdue"], due, ["A backup is overdue."], false),
        ("BackUp", ["Overdue", "BackupFailed"], due, ["A backup is overdue.", "The last backup failed."], false),
        (
            "AskForRecoveryKey", ["RecoveryKeyNeeded"], "A backup is due and needs your recovery key",
            ["Backups need your recovery key."], true
        ),
    ] as [(String, [String], String, [String], Bool)] {
        await link.answer(report(action, degraded))
        await model.load()
        #expect(model.headline == headline)
        #expect(model.sentences == sentences)
        #expect(model.offersSetUp)
        #expect(model.offersBackUp == backUp)
        #expect(model.rollback == nil)
    }

    // Set Up Backups runs the helper once in set-up mode, then reads the
    // report again.
    await link.answer(report("Wait", ["NoDestination"]))
    await model.load()
    await link.answer(report("Wait"))
    var reads = await link.reads
    await model.setUp()
    #expect(await runs.modes == [.setUp])
    #expect(await link.reads == reads + 1)
    #expect(model.headline == current)
    #expect(model.notice == nil)

    // Back Up Now runs nothing while the report does not offer it, and
    // runs the helper once in back-up mode when it does.
    await model.backUp()
    #expect(await runs.modes == [.setUp])
    await link.answer(report("AskForRecoveryKey", ["RecoveryKeyNeeded"]))
    await model.load()
    await runs.set(.wrongKey)
    await model.backUp()
    #expect(await runs.modes == [.setUp, .backUp])
    #expect(model.notice == "The recovery key did not open the latest backup.")

    // A helper that exits 5 from back-up mode asks for a new setup, and the
    // model reads the report again.
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: folder) }
    let script = folder.appendingPathComponent("currents-approve")
    try Data("#!/bin/sh\ncase \"$*\" in --back-up) exit 5;; --set-up-backups) exit 0;; esac\nexit 64\n".utf8)
        .write(to: script)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: script.path)
    let helper = BundledHelper(executable: script)
    #expect(await helper.run(.setUp) == .done)
    let stood = BackupStatusModel(link: link, launcher: helper)
    await stood.load()
    reads = await link.reads
    await stood.backUp()
    #expect(stood.notice == "This backup needs a new setup.")
    #expect(await link.reads == reads + 1)

    // A report with a rollback shows its label.
    await link.answer(report("Wait", rollback: true))
    await model.load()
    #expect(model.rollback == "Restored through commit 7; a backup through commit 9 is newer")
    if case .report(let restored) = model.status {
        #expect(restored.current?.recoveryKeyID == String(repeating: "0", count: 32))
    } else {
        Issue.record("no report: \(model.status)")
    }

    // While locked the link answers nil, the view says so, and neither
    // button shows or runs.
    await link.answer(nil)
    await model.load()
    #expect(model.status == .locked)
    #expect(model.headline == "Your records are locked")
    #expect(!model.offersSetUp && !model.offersBackUp)
    await model.setUp()
    #expect(await runs.modes == [.setUp, .backUp])

    // A second press while the helper runs starts nothing.
    await link.answer(report("AskForRecoveryKey", ["RecoveryKeyNeeded"]))
    await model.load()
    await runs.set(.done, held: true)
    let first = Task { await model.setUp() }
    while !(await runs.waiting) { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.running)
    await model.setUp()
    await model.backUp()
    await runs.release()
    await first.value
    #expect(!model.running)
    #expect(await runs.modes == [.setUp, .backUp, .setUp])
}
#endif
