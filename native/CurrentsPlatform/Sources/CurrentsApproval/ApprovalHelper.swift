import CurrentsTransport
import Foundation
import LocalAuthentication

/// One amount of a preview's effects as the engine wrote it: the
/// coefficient's decimal text, the count of decimal places, and the unit.
public struct ApprovalAmount: Decodable, Equatable, Sendable {
    public let coefficient: String
    public let scale: Int
    public let unit: UUID

    private enum CodingKeys: String, CodingKey {
        case coefficient, scale, unit = "unit_id"
    }
}

/// What the helper shows the owner about one pending preview before it asks
/// them to authenticate.
public struct ApprovalSummary: Equatable, Sendable {
    /// The `DecisionKind` the command records.
    public let decisionKind: String
    /// The accounts in the preview's approval scope.
    public let accounts: [UUID]
    public let amounts: [ApprovalAmount]
    /// The counts of records the command writes and records it invalidates.
    public let records: Int
    public let invalidations: Int
    /// The preview's warning classes.
    public let warnings: [String]
    public let command: UUID
    /// The challenge's issue time as the engine wrote it.
    public let issuedAt: String
    /// The challenge's nonce and the preview's digest, which the approval
    /// names.
    let nonce: UUID
    let digest: String

    /// The summary of the JSON `PendingApprovalV1` in `pending`, or nil when
    /// it does not parse.
    public init?(pending: Data) {
        guard let wire = try? JSONDecoder().decode(Wire.self, from: pending) else { return nil }
        let preview = wire.preview
        decisionKind = preview.approvalScope.operation
        accounts = preview.approvalScope.accounts
        amounts = preview.effects.amounts
        records = preview.effects.records.count
        invalidations = preview.effects.invalidations.count
        warnings = preview.warnings
        command = wire.commandID
        issuedAt = wire.issuedAt
        nonce = wire.nonce
        digest = preview.digest
    }

    /// The lines the helper shows, in this order.
    public var lines: [String] {
        ["Decision: \(decisionKind)"]
            + accounts.map { "Account: \($0.uuidString.lowercased())" }
            + amounts.map { "Amount: \($0.coefficient) at scale \($0.scale) in unit \($0.unit.uuidString.lowercased())" }
            + ["Records: \(records)", "Invalidations: \(invalidations)"]
            + warnings.map { "Warning: \($0)" }
            + ["Command: \(command.uuidString.lowercased())", "Issued: \(issuedAt)"]
    }
}

/// The parts of `PendingApprovalV1` the summary reads.
private struct Wire: Decodable {
    struct Preview: Decodable {
        struct Effects: Decodable {
            let records: [String]
            let amounts: [ApprovalAmount]
            let invalidations: [String]
        }

        struct Scope: Decodable {
            let accounts: [UUID]
            let operation: String
        }

        let digest: String
        let effects: Effects
        let warnings: [String]
        let approvalScope: Scope

        private enum CodingKeys: String, CodingKey {
            case digest, effects, warnings, approvalScope = "approval_scope"
        }
    }

    let commandID: UUID
    let nonce: UUID
    let issuedAt: String
    let preview: Preview

    private enum CodingKeys: String, CodingKey {
        case commandID = "command_id", nonce, issuedAt = "issued_at", preview
    }
}

/// Shows the owner a pending preview and answers whether they confirm it.
public protocol ApprovalPresenter: Sendable {
    func confirm(_ summary: ApprovalSummary) async -> Bool
}

/// Asks the owner to authenticate and answers whether they did.
public protocol OwnerAuthenticator: Sendable {
    func authenticate(reason: String) async -> Bool
}

/// Asks the owner to authenticate with LocalAuthentication's device-owner
/// policy.
public struct LocalOwnerAuthenticator: OwnerAuthenticator {
    public init() {}

    /// Evaluates `deviceOwnerAuthentication` on a new `LAContext`, so no
    /// earlier authentication counts.
    public func authenticate(reason: String) async -> Bool {
        let context = LAContext()
        return (try? await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason)) == true
    }
}

/// How one `ApprovalHelper.run` ended.
public enum ApprovalOutcome: Equatable, Sendable {
    /// The owner confirmed and authenticated, and the owner process recorded
    /// the approval.
    case approved
    /// The owner declined the preview.
    case declined
    /// The owner did not authenticate.
    case notAuthenticated
    /// No challenge awaits approval for that session and command, or it
    /// stopped awaiting approval before the helper approved it.
    case noPending
    /// The helper could not connect to the owner process, or the connection
    /// dropped.
    case ownerUnavailable
}

/// Approves one pending preview for the owner. `client` must be an
/// authorization helper's client.
public struct ApprovalHelper: Sendable {
    /// The reason LocalAuthentication shows the owner.
    public static let reason = "approve the change Currents previewed"

    let client: XPCClient
    let presenter: any ApprovalPresenter
    let authenticator: any OwnerAuthenticator

    public init(client: XPCClient, presenter: any ApprovalPresenter, authenticator: any OwnerAuthenticator) {
        (self.client, self.presenter, self.authenticator) = (client, presenter, authenticator)
    }

    /// Connects, reads the preview that `session` made of `command`, asks
    /// the presenter, then the authenticator, and approves only after both
    /// say yes. Each refusal ends the run before the next step.
    public func run(session: UUID, command: UUID) async -> ApprovalOutcome {
        guard (try? await client.connect()) != nil else { return .ownerUnavailable }
        guard let pending = await client.pending(session: session, command: command) else { return await missing() }
        guard let summary = ApprovalSummary(pending: pending) else { return .noPending }
        guard await presenter.confirm(summary) else { return .declined }
        guard await authenticator.authenticate(reason: Self.reason) else { return .notAuthenticated }
        let approved = await client.approve(
            session: session, command: command, nonce: summary.nonce, digest: summary.digest
        )
        return approved ? .approved : await missing()
    }

    /// `noPending` while the session holds, and `ownerUnavailable` once its
    /// connection dropped.
    private func missing() async -> ApprovalOutcome {
        await client.session == nil ? .ownerUnavailable : .noPending
    }
}

/// What the helper shows and asks the owner while it sets up backups or
/// backs up with a typed key.
public protocol BackupPresenter: Sendable {
    /// Asks for the backup folder, and answers nil when the owner cancels.
    func chooseFolder() async -> URL?
    /// Shows the new recovery key once, with the warning that losing every
    /// copy of it loses the dataset.
    func show(recoveryKey: String) async
    /// Asks the owner to type the recovery key, and answers nil when the
    /// owner cancels.
    func typeRecoveryKey() async -> String?
    /// Asks whether this Mac keeps a copy of the key in the Keychain.
    func keepsDeviceCopy() async -> Bool
}

/// How one `BackupHelper` run ended. Each raw value is the helper's exit
/// status.
public enum BackupOutcome: Int32, Sendable {
    case done = 0
    /// The owner cancelled a panel or a field.
    case cancelled = 1
    case notAuthenticated = 2
    case wrongKey = 4
    /// The owner sets backups up again.
    case setUpAgain = 5
    case locked = 6
    case failed = 7
    /// `EX_UNAVAILABLE`: the helper could not connect to the owner process,
    /// or the connection dropped.
    case ownerUnavailable = 69

    init(_ code: BackupCode?) {
        self = switch code {
        case .ok: .done
        case .locked: .locked
        case .wrongKey: .wrongKey
        case .setUpAgain: .setUpAgain
        case .failed: .failed
        case nil: .ownerUnavailable
        }
    }
}

/// Sets backups up, or backs up with a typed recovery key, for the owner.
/// Each run first asks the owner to authenticate, and sends the owner
/// process nothing until the owner has, and has answered the first panel or
/// field. The key passes only between the owner process and the helper.
/// `client` must be an authorization helper's client.
public struct BackupHelper: Sendable {
    /// The reason LocalAuthentication shows the owner.
    public static let reason = "manage Currents backups"

    let client: XPCClient
    let presenter: any BackupPresenter
    let authenticator: any OwnerAuthenticator

    public init(client: XPCClient, presenter: any BackupPresenter, authenticator: any OwnerAuthenticator) {
        (self.client, self.presenter, self.authenticator) = (client, presenter, authenticator)
    }

    /// Asks for the folder, has the owner process set backups up there,
    /// shows the key it answers, has it check the key the owner types back,
    /// and has it keep a Keychain copy when the owner says so.
    public func setUp() async -> BackupOutcome {
        guard await authenticator.authenticate(reason: Self.reason) else { return .notAuthenticated }
        guard let folder = await presenter.chooseFolder() else { return .cancelled }
        if let failure = await connect() { return failure }
        guard let (key, code) = await client.setUpBackups(destination: folder.path) else { return .ownerUnavailable }
        guard let key, code == .ok else { return BackupOutcome(code == .ok ? .failed : code) }
        await presenter.show(recoveryKey: key)
        guard let typed = await presenter.typeRecoveryKey() else { return .cancelled }
        let proved = await client.proveRecoveryKey(typed)
        guard proved == .ok else { return BackupOutcome(proved) }
        return BackupOutcome(await client.keepDeviceCopy(await presenter.keepsDeviceCopy()))
    }

    /// Asks the owner to type the key, and has the owner process back up
    /// with it.
    public func backUp() async -> BackupOutcome {
        guard await authenticator.authenticate(reason: Self.reason) else { return .notAuthenticated }
        guard let typed = await presenter.typeRecoveryKey() else { return .cancelled }
        if let failure = await connect() { return failure }
        return BackupOutcome(await client.backUp(typed: typed))
    }

    /// Connects, and answers how the run ends when it cannot.
    private func connect() async -> BackupOutcome? {
        do {
            _ = try await client.connect()
            return nil
        } catch XPCClientError.locked {
            return .locked
        } catch {
            return .ownerUnavailable
        }
    }
}
