import Foundation

/// The Mach name launchd gives the owner process.
public let ownerServiceName = "com.currents.owner"

/// The one version of the owner's XPC protocol.
public let ownerProtocolVersion = 1

/// A kind of Currents client. Each kind has its own signing identity and
/// its own fixed client ID, which the owner binds the kind's sessions with.
public enum ClientKind: String, CaseIterable, Sendable {
    case app, cli, importer, mcp, authorizationHelper

    public var clientID: UUID {
        switch self {
        case .app: UUID(uuidString: "C0000000-0000-4000-8000-000000000001")!
        case .cli: UUID(uuidString: "C0000000-0000-4000-8000-000000000002")!
        case .importer: UUID(uuidString: "C0000000-0000-4000-8000-000000000003")!
        case .mcp: UUID(uuidString: "C0000000-0000-4000-8000-000000000004")!
        case .authorizationHelper: UUID(uuidString: "C0000000-0000-4000-8000-000000000005")!
        }
    }
}

/// What `hello` answers.
public enum HelloCode: Int, Sendable {
    /// The reply holds the client's one-use endpoint.
    case ok
    /// The owner speaks no other version or client kind, and the reply holds
    /// no endpoint.
    case unsupportedVersion
    /// The dataset is locked, and the reply holds no endpoint.
    case locked
}

/// What `create` and `unlock` answer.
public enum SetupCode: Int, Sendable {
    /// The dataset is open.
    case ok
    /// The owner opened nothing: the client may not make the call, the user
    /// refused the prompt, a dataset exists for `create`, or the open failed.
    case refused
    /// `unlock` found no dataset to open.
    case noDataset
    /// The dataset is already open, or another `create` or `unlock` is
    /// opening it.
    case alreadyOpen
}

/// What `send` answers, one code for each `EngineAnswer` case. The reply's
/// bytes hold the engine's answer for `response`, the `CurrentsStatus` as a
/// little-endian `Int32` for `failed`, and nothing otherwise.
public enum SendCode: Int, Sendable {
    case response, resultUnknown, locked, failed
}

/// What the owner's backup calls answer.
public enum BackupCode: Int, Sendable {
    case ok
    /// The dataset is locked.
    case locked
    /// The typed key did not open the latest backup.
    case wrongKey
    /// No backup or recovery key the call needs exists, so the owner sets
    /// backups up again.
    case setUpAgain
    case failed
}

/// The protocol on `ownerServiceName`. It holds no private payload.
@objc public protocol OwnerBootstrap {
    /// Asks for a session endpoint for a client of kind `client`, a
    /// `ClientKind` raw value. The reply is an endpoint or nil and a
    /// `HelloCode` raw value.
    func hello(version: Int, client: String, reply: @escaping @Sendable (NSXPCListenerEndpoint?, Int) -> Void)
    /// Makes the user's one dataset, with a new dataset ID and key, and
    /// opens it. The owner runs it only for the app. The reply is a
    /// `SetupCode` raw value.
    func create(reply: @escaping @Sendable (Int) -> Void)
    /// Asks the user to authenticate for `reason`, loads the dataset's key
    /// and opens the dataset. The owner runs it only for the app or the CLI.
    /// The reply is a `SetupCode` raw value.
    func unlock(reason: String, reply: @escaping @Sendable (Int) -> Void)
    /// Answers the open dataset's JSON `ProtectionReport`, or nil while
    /// locked. The owner answers only the app.
    func protection(reply: @escaping @Sendable (Data?) -> Void)
}

/// The protocol on a client's one-use endpoint. Every request runs on the
/// session the owner bound for the connection.
@objc public protocol OwnerSession {
    /// Answers the connection's session UUID.
    func handshake(reply: @escaping @Sendable (UUID) -> Void)
    /// Sends the JSON `RequestV1` in `request`. The reply is a `SendCode`
    /// raw value and bytes.
    func send(_ request: Data, reply: @escaping @Sendable (Int, Data) -> Void)
}

/// The protocol on an authorization helper's one-use endpoint, in place of
/// `OwnerSession`. Every request runs on the session the owner bound for
/// the connection.
@objc public protocol OwnerApproval {
    /// Answers the connection's session UUID.
    func handshake(reply: @escaping @Sendable (UUID) -> Void)
    /// Answers the JSON `PendingApprovalV1` of the challenge `session`'s
    /// preview of `command` published, or nil when none awaits approval.
    func pending(session: UUID, command: UUID, reply: @escaping @Sendable (Data?) -> Void)
    /// Approves the challenge with `nonce` that `session`'s preview of
    /// `command` published, whose preview has `digest`. The reply says
    /// whether the engine recorded the approval.
    func approve(session: UUID, command: UUID, nonce: UUID, digest: String, reply: @escaping @Sendable (Bool) -> Void)
    /// Sets backups up into the folder at the absolute path `destination`
    /// with a new recovery key, and backs up once. The reply is the key, as
    /// 64 hex digits in groups of four, or nil, and a `BackupCode` raw
    /// value.
    func setUpBackups(destination: String, reply: @escaping @Sendable (String?, Int) -> Void)
    /// Checks that the backup `setUpBackups` made restores under the typed
    /// `key`. The reply is a `BackupCode` raw value.
    func proveRecoveryKey(_ key: String, reply: @escaping @Sendable (Int) -> Void)
    /// Stores the proved key as the Keychain's device copy when `keep` is
    /// set, and drops it either way. The reply is a `BackupCode` raw value.
    func keepDeviceCopy(_ keep: Bool, reply: @escaping @Sendable (Int) -> Void)
    /// Checks that the latest backup restores under the typed `key`, backs
    /// up with it and drops it. The reply is a `BackupCode` raw value.
    func backUp(typed key: String, reply: @escaping @Sendable (Int) -> Void)
}
