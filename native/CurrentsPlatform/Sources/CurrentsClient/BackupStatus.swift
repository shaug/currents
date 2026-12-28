import Foundation
import Observation

/// The owner's protection report, as `OwnerLink.protection()` answers it:
/// what the owner does next, why protection is degraded, the rollback after
/// a restore, and the latest backup. It holds no key.
public struct BackupReport: Decodable, Equatable, Sendable {
    public enum Action: String, Decodable, Sendable {
        case wait = "Wait", backUp = "BackUp", askForRecoveryKey = "AskForRecoveryKey"
    }

    /// Why protection is degraded.
    public enum Reason: String, Decodable, Sendable {
        case noDestination = "NoDestination"
        case destinationUnavailable = "DestinationUnavailable"
        case sameDevice = "SameDevice"
        case overdue = "Overdue"
        case recoveryKeyNeeded = "RecoveryKeyNeeded"
        case backupFailed = "BackupFailed"

        /// The sentence the app shows for the reason.
        public var sentence: String {
            switch self {
            case .noDestination: "No backup folder is set up."
            case .destinationUnavailable: "The backup folder is not available."
            case .sameDevice: "The backup folder is on this Mac's own disk."
            case .overdue: "A backup is overdue."
            case .recoveryKeyNeeded: "Backups need your recovery key."
            case .backupFailed: "The last backup failed."
            }
        }
    }

    /// A restored instance whose history ends before a recorded backup's.
    public struct Rollback: Decodable, Equatable, Sendable {
        struct Newer: Decodable, Equatable, Sendable { var cutoff: String }
        var through: String
        var newer: Newer

        public var label: String {
            "Restored through commit \(through); a backup through commit \(newer.cutoff) is newer"
        }
    }

    /// The active instance's latest backup.
    public struct Backup: Decodable, Equatable, Sendable {
        /// The recovery key's ID, as 32 lowercase hex digits.
        public var recoveryKeyID: String

        enum CodingKeys: String, CodingKey { case recoveryKeyID = "recovery_key_id" }
    }

    public var action: Action
    /// Each reason in the engine's order.
    public var degraded: [Reason]
    public var rollback: Rollback?
    public var current: Backup?
}

/// Which backup run the authorization helper makes.
public enum BackupMode: Sendable {
    /// `--set-up-backups`: choose a folder, then show a new recovery key and
    /// check it.
    case setUp
    /// `--back-up`: back up with a recovery key the owner types.
    case backUp
}

/// How a run of the helper's `--set-up-backups` or `--back-up` ended.
public enum BackupRunOutcome: Equatable, Sendable {
    case done, cancelled, notAuthenticated, wrongKey, setUpAgain, locked
    /// Any other exit status, such as 7 when the owner process failed or 69
    /// (`EX_UNAVAILABLE`) when it did not answer; 128 plus the signal number
    /// when a signal stopped the helper; or -1 when the helper did not start.
    case failed(Int32)

    /// The outcome the helper's exit status names.
    init(status: Int32) {
        self = switch status {
        case 0: .done
        case 1: .cancelled
        case 2: .notAuthenticated
        case 4: .wrongKey
        case 5: .setUpAgain
        case 6: .locked
        default: .failed(status)
        }
    }

    /// What the app says after the run, or nil when the report read after
    /// it says enough.
    var notice: String? {
        switch self {
        case .done, .cancelled, .notAuthenticated, .locked: nil
        case .wrongKey: "The recovery key did not open the latest backup."
        case .setUpAgain: "This backup needs a new setup."
        case .failed(let status): "The backup helper stopped with status \(status)."
        }
    }
}

/// Runs the authorization helper in a backup mode. The recovery key passes
/// only between the helper and the owner, never through the app.
public protocol BackupLauncher: Sendable {
    func run(_ mode: BackupMode) async -> BackupRunOutcome
}

/// What the app knows about backups.
public enum BackupStatus: Equatable, Sendable {
    /// The app has not asked yet.
    case checking
    /// The dataset is locked, so the owner has no report.
    case locked
    /// The owner answered a report the app cannot read.
    case unreadable
    case report(BackupReport)
}

/// The owner's protection report as the app shows it, and the helper runs
/// that set backups up and back up.
@MainActor @Observable
public final class BackupStatusModel {
    public private(set) var status: BackupStatus = .checking
    /// What the last helper run left to say, until the next run starts.
    public private(set) var notice: String?
    /// Whether a helper run is under way. Presses start nothing until it
    /// ends.
    public private(set) var running = false

    @ObservationIgnored private let link: any OwnerLink
    @ObservationIgnored private let launcher: any BackupLauncher

    public init(link: any OwnerLink, launcher: any BackupLauncher) {
        (self.link, self.launcher) = (link, launcher)
    }

    /// The status's headline.
    public var headline: String {
        switch status {
        case .checking: "Checking backups"
        case .locked: "Your records are locked"
        case .unreadable: "Currents cannot read the backup status"
        case .report(let report):
            switch report.action {
            case .wait: report.degraded.isEmpty ? "Backups are current" : "Backups need attention"
            case .backUp: "A backup is due; the Mac backs up with its copy of the key"
            case .askForRecoveryKey: "A backup is due and needs your recovery key"
            }
        }
    }

    /// One sentence for each degraded reason, in the engine's order.
    public var sentences: [String] {
        guard case .report(let report) = status else { return [] }
        return report.degraded.map(\.sentence)
    }

    /// The rollback's label, after a restore.
    public var rollback: String? {
        guard case .report(let report) = status else { return nil }
        return report.rollback?.label
    }

    /// Whether Set Up Backups shows: whenever the dataset is unlocked.
    public var offersSetUp: Bool {
        switch status {
        case .checking, .locked: false
        case .unreadable, .report: true
        }
    }

    /// Whether Back Up Now shows: only when a backup needs the owner's
    /// recovery key.
    public var offersBackUp: Bool {
        guard case .report(let report) = status else { return false }
        return report.action == .askForRecoveryKey
    }

    /// Reads the owner's report.
    public func load() async {
        guard let data = await link.protection() else { return status = .locked }
        status = (try? JSONDecoder().decode(BackupReport.self, from: data)).map(BackupStatus.report) ?? .unreadable
    }

    /// Runs the helper's set-up once, then reads the report again.
    public func setUp() async {
        guard offersSetUp else { return }
        await run(.setUp)
    }

    /// Runs the helper's back-up once, then reads the report again.
    public func backUp() async {
        guard offersBackUp else { return }
        await run(.backUp)
    }

    /// Runs the helper in `mode` unless a run is under way, keeps what it
    /// left to say, and reads the report again.
    private func run(_ mode: BackupMode) async {
        guard !running else { return }
        (running, notice) = (true, nil)
        defer { running = false }
        notice = await launcher.run(mode).notice
        await load()
    }
}
