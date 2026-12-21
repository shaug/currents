import Foundation

/// How a run of the authorization helper ended.
public enum HelperOutcome: Equatable, Sendable {
    case approved, declined, notAuthenticated, noPending, ownerUnavailable
    /// Any other exit status, such as 64 (`EX_USAGE`); 128 plus the signal
    /// number, as a shell reports it, when a signal stopped the helper; or
    /// -1 when the helper did not start.
    case failed(Int32)

    /// The outcome `currents-approve`'s exit status names.
    init(status: Int32) {
        self = switch status {
        case 0: .approved
        case 1: .declined
        case 2: .notAuthenticated
        case 3: .noPending
        case EX_UNAVAILABLE: .ownerUnavailable
        default: .failed(status)
        }
    }
}

/// The `Submit` of command `body` on `session`, which previewed it, after
/// the helper approved that preview. The approval text `helper` grants
/// nothing; the approval the helper recorded admits the command.
public func approvedSubmit(body: Data, session: UUID) -> Data {
    let authorization = #"{"session":"\#(session.uuidString.lowercased())","capability":"","approval":"helper"}"#
    return Data(#"{"kind":"Submit","value":{"body":"#.utf8) + body + Data(#","authorization":\#(authorization)}}"#.utf8)
}

/// Asks the owner to approve the preview that `session` made of `command`.
/// `CommandFlow` and the CLI's `submit` submit only after it answers
/// `approved`.
public protocol ApprovalLauncher: Sendable {
    func run(session: UUID, command: UUID) async -> HelperOutcome
}

/// The bundled `currents-approve`, which shows the owner the preview and
/// asks them to authenticate.
public struct BundledHelper: ApprovalLauncher {
    public let executable: URL

    /// The helper at `Contents/MacOS/currents-approve` in `app`.
    public init(app: URL = Bundle.main.bundleURL) {
        executable = app.appendingPathComponent("Contents/MacOS/currents-approve")
    }

    /// The helper at `executable`.
    public init(executable: URL) {
        self.executable = executable
    }

    /// Runs the helper as `currents-approve --session <UUID> --command
    /// <UUID>` and answers the outcome its exit status names.
    public func run(session: UUID, command: UUID) async -> HelperOutcome {
        HelperOutcome(status: await launch(["--session", session.uuidString.lowercased(), "--command", command.uuidString.lowercased()]))
    }

    /// Runs the helper with `arguments` and no input or output, waits for
    /// it to exit, and answers its exit status: 128 plus the signal number
    /// when a signal stopped it, or -1 when it did not start.
    func launch(_ arguments: [String]) async -> Int32 {
        let child = Process()
        child.executableURL = executable
        child.arguments = arguments
        child.standardInput = FileHandle.nullDevice
        child.standardOutput = FileHandle.nullDevice
        child.standardError = FileHandle.nullDevice
        return await withCheckedContinuation { continuation in
            child.terminationHandler = { child in
                let signaled = child.terminationReason == .uncaughtSignal
                continuation.resume(returning: (signaled ? 128 : 0) + child.terminationStatus)
            }
            do {
                try child.run()
            } catch {
                child.terminationHandler = nil
                continuation.resume(returning: -1)
            }
        }
    }
}

extension BundledHelper: BackupLauncher {
    /// Runs the helper as `currents-approve --set-up-backups` or
    /// `--back-up` and answers the outcome its exit status names.
    public func run(_ mode: BackupMode) async -> BackupRunOutcome {
        BackupRunOutcome(status: await launch([mode == .setUp ? "--set-up-backups" : "--back-up"]))
    }
}
