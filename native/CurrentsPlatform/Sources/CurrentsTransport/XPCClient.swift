import Foundation
import Synchronization

/// Why `XPCClient.connect()` failed. The client then holds no connection.
public enum XPCClientError: Error, Equatable, Sendable {
    /// `PeerTrust` refused the owner, or the owner failed the code-signing
    /// requirement the check set.
    case ownerNotTrusted
    /// The owner speaks another protocol version or no such client kind.
    case unsupportedVersion
    /// The dataset is locked.
    case locked
    /// No owner answered, or a connection failed before its reply.
    case unavailable
}

/// What `XPCClient.send` answers: the four `EngineAnswer` cases, and two
/// for a session the client no longer holds.
public enum OwnerAnswer: Equatable, Sendable {
    /// The engine's answer bytes, unchanged.
    case response(Data)
    /// The request reached the engine, and something failed after. A command
    /// it submitted may have committed: a `GetCommandResult` request tells.
    case resultUnknown
    /// The dataset is locked, so the request never reached the engine.
    case locked
    /// The engine's C call answered this `CurrentsStatus` value and no
    /// answer.
    case failed(Int32)
    /// The request left and no answer came, so a command may have
    /// committed. The session is gone.
    case connectionLost
    /// The client holds no trusted session, so nothing was sent.
    case disconnected
}

/// A Mac client's connection to the owner. `connect()` checks the owner
/// before it sends anything but `hello`, and returns a new session. When a
/// connection drops, its session is gone for good: nothing reconnects until
/// the caller calls `connect()` again. An authorization helper's client
/// speaks `OwnerApproval` and asks only `pending`, `approve` and the backup
/// calls; every other
/// kind speaks `OwnerSession` and asks only `send`.
public actor XPCClient {
    private let client: ClientKind
    private let trust: any PeerTrust
    private let bootstrap: @Sendable () -> NSXPCConnection
    private var current: (link: Link, session: UUID)?

    /// `bootstrap` opens a new connection to the owner's bootstrap name.
    public init(
        client: ClientKind,
        trust: any PeerTrust,
        bootstrap: @escaping @Sendable () -> NSXPCConnection = { NSXPCConnection(machServiceName: ownerServiceName) }
    ) {
        (self.client, self.trust, self.bootstrap) = (client, trust, bootstrap)
    }

    /// The session `connect()` returned, or nil once its connection drops.
    public var session: UUID? {
        guard let current, !current.link.isDropped else { return nil }
        return current.session
    }

    /// Drops any session, checks the bootstrap connection with `trust`, says
    /// `hello`, checks the endpoint connection with `trust` again, runs
    /// `handshake` and returns the new session UUID.
    public func connect() async throws -> UUID {
        drop()
        let endpoint = try await hello()
        let link = Link(NSXPCConnection(listenerEndpoint: endpoint))
        guard trust.admitsOwner(link.connection) else {
            link.close()
            throw XPCClientError.ownerNotTrusted
        }
        let reply: Result<UUID, XPCClientError>
        if approves {
            link.activate(OwnerApproval.self)
            reply = await call(link) { (proxy: any OwnerApproval, reply) in proxy.handshake(reply: reply) }
        } else {
            link.activate(OwnerSession.self)
            reply = await call(link) { (proxy: any OwnerSession, reply) in proxy.handshake(reply: reply) }
        }
        guard case .success(let session) = reply, !link.isDropped else {
            link.close()
            if case .failure(let error) = reply { throw error }
            throw XPCClientError.unavailable
        }
        drop()
        current = (link, session)
        return session
    }

    /// Sends the JSON `RequestV1` in `request` on the current session. An
    /// authorization helper's client sends nothing and answers
    /// `disconnected`.
    public func send(_ request: Data) async -> OwnerAnswer {
        guard !approves, let link = live() else { return .disconnected }
        let reply = await call(link) { (proxy: any OwnerSession, reply) in
            proxy.send(request) { reply(SendReply(code: $0, bytes: $1)) }
        }
        guard case .success(let sent) = reply, let answer = sent.answer else {
            link.close()
            return .connectionLost
        }
        return answer
    }

    /// The JSON `PendingApprovalV1` of the challenge that `session`'s
    /// preview of `command` published, or nil when none awaits approval.
    /// Only an authorization helper's client asks; any other answers nil and
    /// sends nothing. A connection that fails before the reply drops the
    /// session.
    public func pending(session: UUID, command: UUID) async -> Data? {
        guard approves, let link = live() else { return nil }
        let reply = await call(link) { (proxy: any OwnerApproval, reply) in
            proxy.pending(session: session, command: command, reply: reply)
        }
        guard case .success(let pending) = reply else {
            link.close()
            return nil
        }
        return pending
    }

    /// Approves the challenge with `nonce` that `session`'s preview of
    /// `command` published, whose preview has `digest`, and answers whether
    /// the owner recorded it. Only an authorization helper's client asks;
    /// any other answers false and sends nothing. A connection that fails
    /// before the reply drops the session.
    public func approve(session: UUID, command: UUID, nonce: UUID, digest: String) async -> Bool {
        guard approves, let link = live() else { return false }
        let reply = await call(link) { (proxy: any OwnerApproval, reply) in
            proxy.approve(session: session, command: command, nonce: nonce, digest: digest, reply: reply)
        }
        guard case .success(let approved) = reply else {
            link.close()
            return false
        }
        return approved
    }

    /// Asks the owner to set backups up into the folder at the absolute path
    /// `destination`, and answers the new recovery key, or nil, and the
    /// owner's code. The backup calls answer nil when the client is not an
    /// authorization helper's, sending nothing, or when the connection fails
    /// before the reply, which drops the session.
    public func setUpBackups(destination: String) async -> (key: String?, code: BackupCode)? {
        let reply = await onApproval { (proxy: any OwnerApproval, reply: @escaping @Sendable ((String?, Int)) -> Void) in
            proxy.setUpBackups(destination: destination) { reply(($0, $1)) }
        }
        return reply.map { ($0.0, BackupCode(rawValue: $0.1) ?? .failed) }
    }

    /// Asks the owner to check the backup `setUpBackups` made against the
    /// typed `key`.
    public func proveRecoveryKey(_ key: String) async -> BackupCode? {
        await code { proxy, reply in proxy.proveRecoveryKey(key, reply: reply) }
    }

    /// Asks the owner to keep the proved key in the Keychain, or not.
    public func keepDeviceCopy(_ keep: Bool) async -> BackupCode? {
        await code { proxy, reply in proxy.keepDeviceCopy(keep, reply: reply) }
    }

    /// Asks the owner to back up with the typed `key`.
    public func backUp(typed key: String) async -> BackupCode? {
        await code { proxy, reply in proxy.backUp(typed: key, reply: reply) }
    }

    /// Makes one backup call that answers a `BackupCode` raw value.
    private func code(
        _ body: @Sendable (any OwnerApproval, @escaping @Sendable (Int) -> Void) -> Void
    ) async -> BackupCode? {
        await onApproval(body).map { BackupCode(rawValue: $0) ?? .failed }
    }

    /// Makes one call on an authorization helper's session.
    private func onApproval<Reply: Sendable>(
        _ body: @Sendable (any OwnerApproval, @escaping @Sendable (Reply) -> Void) -> Void
    ) async -> Reply? {
        guard approves, let link = live() else { return nil }
        guard case .success(let reply) = await call(link, body) else {
            link.close()
            return nil
        }
        return reply
    }

    /// Asks the owner to make the user's one dataset and open it. The owner
    /// refuses every client but the app, and answers `refused`. Throws `ownerNotTrusted` or
    /// `unavailable` as `connect()` does, and holds no connection after.
    public func create() async throws -> SetupCode {
        try await setup { proxy, reply in proxy.create(reply: reply) }
    }

    /// Asks the owner to load the dataset's key, after the user
    /// authenticates for `reason`, and open the dataset. The owner refuses
    /// every client but the app and the CLI. Throws as `create()` does.
    public func unlock(reason: String) async throws -> SetupCode {
        try await setup { proxy, reply in proxy.unlock(reason: reason, reply: reply) }
    }

    /// Asks the owner for the open dataset's JSON `ProtectionReport` on a new
    /// bootstrap connection. Answers nil while locked, when the owner
    /// refuses this client, as it refuses every client but the app, or when
    /// the call fails.
    public func protection() async -> Data? {
        try? await onBootstrap { (proxy: any OwnerBootstrap, reply: @escaping @Sendable (Data?) -> Void) in
            proxy.protection(reply: reply)
        }
    }

    /// Makes one `create` or `unlock` call on a new bootstrap connection.
    private func setup(
        _ body: @Sendable (any OwnerBootstrap, @escaping @Sendable (Int) -> Void) -> Void
    ) async throws -> SetupCode {
        guard let code = SetupCode(rawValue: try await onBootstrap(body)) else { throw XPCClientError.unavailable }
        return code
    }

    /// Says `hello` on a new bootstrap connection and returns the endpoint.
    private func hello() async throws -> NSXPCListenerEndpoint {
        let kind = client.rawValue
        let reply = try await onBootstrap { (proxy: any OwnerBootstrap, reply) in
            proxy.hello(version: ownerProtocolVersion, client: kind) { reply(HelloReply(endpoint: $0, code: $1)) }
        }
        switch (HelloCode(rawValue: reply.code), reply.endpoint) {
        case (.ok, let endpoint?): return endpoint
        case (.unsupportedVersion, nil): throw XPCClientError.unsupportedVersion
        case (.locked, nil): throw XPCClientError.locked
        default: throw XPCClientError.unavailable
        }
    }

    /// Checks a new bootstrap connection with `trust`, makes one call on it
    /// and closes it, and returns the reply.
    private func onBootstrap<Reply: Sendable>(
        _ body: @Sendable (any OwnerBootstrap, @escaping @Sendable (Reply) -> Void) -> Void
    ) async throws -> Reply {
        let link = Link(bootstrap())
        defer { link.close() }
        guard trust.admitsOwner(link.connection) else { throw XPCClientError.ownerNotTrusted }
        link.activate(OwnerBootstrap.self)
        return try await call(link, body).get()
    }

    /// Whether this is an authorization helper's client.
    private var approves: Bool { client == .authorizationHelper }

    /// The current session's connection, or nil after dropping a session
    /// whose connection dropped.
    private func live() -> Link? {
        guard let link = current?.link, !link.isDropped else {
            drop()
            return nil
        }
        return link
    }

    /// Closes the current session's connection, if any.
    private func drop() {
        current?.link.close()
        current = nil
    }

    /// Calls `body` with `link`'s proxy and returns the reply, or the error
    /// when the connection fails before a reply.
    private func call<Proxy, Reply: Sendable>(
        _ link: Link, _ body: @Sendable (Proxy, @escaping @Sendable (Reply) -> Void) -> Void
    ) async -> Result<Reply, XPCClientError> {
        await withCheckedContinuation { continuation in
            let once = Once(continuation)
            let proxy = link.connection.remoteObjectProxyWithErrorHandler { error in
                let refused = (error as NSError).code == NSXPCConnectionCodeSigningRequirementFailure
                once.resume(.failure(refused ? .ownerNotTrusted : .unavailable))
            }
            body(proxy as! Proxy) { once.resume(.success($0)) }
        }
    }
}

private struct HelloReply: Sendable {
    let endpoint: NSXPCListenerEndpoint?
    let code: Int
}

private struct SendReply: Sendable {
    let code: Int
    let bytes: Data

    /// The answer `code` and `bytes` hold, or nil when they hold none.
    var answer: OwnerAnswer? {
        switch SendCode(rawValue: code) {
        case .response: .response(bytes)
        case .resultUnknown: .resultUnknown
        case .locked: .locked
        case .failed where bytes.count == MemoryLayout<Int32>.size:
            .failed(Int32(littleEndian: bytes.withUnsafeBytes { $0.loadUnaligned(as: Int32.self) }))
        case .failed, nil: nil
        }
    }
}

/// One connection to the owner. It is dropped once either end invalidates
/// or interrupts it, and an interrupted connection is invalidated, so it
/// never resumes on its own. `NSXPCConnection` is safe to use from any
/// thread.
private final class Link: @unchecked Sendable {
    let connection: NSXPCConnection
    private let dropped = Atomic(false)

    init(_ connection: NSXPCConnection) { self.connection = connection }

    var isDropped: Bool { dropped.load(ordering: .sequentiallyConsistent) }

    func activate(_ remote: Protocol) {
        connection.remoteObjectInterface = NSXPCInterface(with: remote)
        connection.invalidationHandler = { [self] in dropped.store(true, ordering: .sequentiallyConsistent) }
        connection.interruptionHandler = { [self] in close() }
        connection.activate()
    }

    func close() {
        dropped.store(true, ordering: .sequentiallyConsistent)
        connection.invalidate()
    }
}

/// One continuation that the first of a reply and a connection error
/// resumes.
private final class Once<Value: Sendable>: Sendable {
    private let state: Mutex<CheckedContinuation<Value, Never>?>

    init(_ continuation: CheckedContinuation<Value, Never>) { state = Mutex(continuation) }

    func resume(_ value: Value) {
        state.withLock { continuation in
            defer { continuation = nil }
            return continuation
        }?.resume(returning: value)
    }
}
