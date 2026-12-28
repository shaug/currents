#if os(macOS)
@testable import CurrentsEngine
import CurrentsOwner
import CurrentsTransport
import Foundation
import Synchronization
import Testing

// CUR-035: the owner's peer checks, session binding and lock order. In-process
// anonymous listeners stand in for `com.currents.owner`, and each test sets
// the peer checks' answers. All data is synthetic.

/// The dataset `body` names.
private let dataset = "00000000-0000-0000-0000-000003400004"
private let reason = "Open the synthetic dataset"

/// Admits a bootstrap peer when `bootstrap` is set, and an endpoint peer of
/// each kind in `kinds`.
private struct Trust: PeerTrust {
    var bootstrap = true
    var kinds = Set(ClientKind.allCases)

    func admitsBootstrap(_ connection: NSXPCConnection) -> Bool { bootstrap }
    func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool { kinds.contains(client) }
    func admitsSetup(_ connection: NSXPCConnection, for call: SetupCall) -> Bool { kinds.contains(.app) }
    func admitsOwner(_ connection: NSXPCConnection) -> Bool { false }
}

/// Admits every peer and records the kind of each endpoint check. With
/// `dropsAdmitted` set, it invalidates each endpoint connection it admits,
/// as the OS does when the peer's first message fails the signing
/// requirement the real check sets.
private final class RecordingTrust: PeerTrust {
    let dropsAdmitted: Bool
    private let kinds = Mutex([ClientKind]())
    var admitted: [ClientKind] { kinds.withLock { $0 } }

    init(dropsAdmitted: Bool = false) { self.dropsAdmitted = dropsAdmitted }

    func admitsBootstrap(_ connection: NSXPCConnection) -> Bool { true }
    func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool {
        kinds.withLock { $0.append(client) }
        if dropsAdmitted { connection.invalidate() }
        return true
    }
    func admitsSetup(_ connection: NSXPCConnection, for call: SetupCall) -> Bool { false }
    func admitsOwner(_ connection: NSXPCConnection) -> Bool { false }
}

/// An engine that records the session calls the owner makes for clients,
/// each client session's scope, each request's bytes, each close and the
/// number of opens, over the real
/// engine when it has one. Without one, its sessions answer the answer a test
/// sets or an empty `Query`, `pendingApproval` answers `pending`, and
/// `approve` answers true. XPCClientTests, OwnerApprovalTests and CLITests use
/// it too.
actor Recorder: DatasetEngine, SessionEngine, NoBackups {
    enum Event: Hashable {
        case bind(client: UUID, session: UUID), revoke(UUID), send(UUID), pending(UUID), approve(UUID), close
    }

    /// A `PendingApprovalV1` of a synthetic recognition.
    static let canned = Data("""
        {"dataset_id":"\(id(4))","instance_id":"\(id(5))","session":"\(id(6))","command_id":"\(id(7))",
        "nonce":"\(id(8))","issued_at":"2026-11-09T12:00:00Z","preview":{"digest":"\(String(repeating: "a", count: 64))",
        "expected_head":"0","effects":{"records":["\(id(9))"],"accounts":["\(id(1))"],
        "amounts":[{"coefficient":"-1250","scale":2,"unit_id":"\(id(2))"}],"invalidations":[]},
        "warnings":["stale_basis"],"approval_scope":{"accounts":["\(id(1))"],"operation":"Recognition"},
        "skipped":[],"skipped_count":"0","party_changes":[],"party_changes_count":"0","conflicts":[],
        "conflicts_count":"0","closure_digest":"\(String(repeating: "b", count: 64))"}}
        """.utf8)

    let real: EngineActor?
    private(set) var events: [Event] = []
    private(set) var scopes: [UUID: SessionScope] = [:]
    private(set) var pending: Data? = canned
    private(set) var requests: [Data] = []
    private(set) var opens = 0
    private var reply: EngineAnswer?
    private var sessions: [EngineSession: UUID] = [:]

    init(real: EngineActor?) { self.real = real }

    func open(request: Data, key: Data) async throws {
        opens += 1
        try await real?.open(request: request, key: key)
    }

    func bind(_ host: HostSession) async throws -> EngineSession {
        let session = try await real?.bind(host) ?? EngineSession(handle: UInt64(sessions.count + 1))
        sessions[session] = host.session
        // The coordinator's own session has no client kind's ID.
        if ClientKind.allCases.contains(where: { $0.clientID == host.client }) {
            events.append(.bind(client: host.client, session: host.session))
            scopes[host.session] = host.scope
        }
        return session
    }

    func revoke(_ session: EngineSession) async {
        events.append(.revoke(sessions[session]!))
        await real?.revoke(session)
    }

    func send(_ request: Data, on session: EngineSession) async -> EngineAnswer {
        events.append(.send(sessions[session]!))
        requests.append(request)
        if let reply { return reply }
        return await real?.send(request, on: session) ?? .response(Data(#"{"kind":"Query","value":{}}"#.utf8))
    }

    func pendingApproval(_ lookup: Data, on session: EngineSession) async -> Data? {
        events.append(.pending(sessions[session]!))
        guard let real else { return pending }
        return await real.pendingApproval(lookup, on: session)
    }

    func approve(_ approval: Data, on session: EngineSession) async -> Bool {
        events.append(.approve(sessions[session]!))
        return await real?.approve(approval, on: session) ?? true
    }

    func answer(pending: Data?) { self.pending = pending }
    func answer(_ reply: EngineAnswer?) { self.reply = reply }

    // The schedule never starts a replay check.
    func maintain(_ request: Data, on session: EngineSession) -> EngineAnswer { .locked }

    nonisolated func beginLock() { real?.beginLock() }

    func close() async {
        events.append(.close)
        await real?.close()
    }
}

/// An `OwnerService` that listens on an anonymous bootstrap listener, with
/// its dataset created under a temporary `Library/Application Support`.
/// XPCClientTests uses it too.
final class ServiceOwner {
    let controls = Controls()
    let schedule = Schedule()
    let home = FileManager.default.temporaryDirectory.appendingPathComponent("currents-owner-\(UUID().uuidString)")
    let location: DatasetLocation
    let engine: Recorder
    let service: OwnerService
    let listener = NSXPCListener.anonymous()
    let bootstrap: NSXPCListenerEndpoint

    init(trust: any PeerTrust, real: Bool = false) async throws {
        let support = home.appendingPathComponent("Library/Application Support")
        try FileManager.default.createDirectory(at: support, withIntermediateDirectories: true)
        location = try DatasetLocation(applicationSupport: support, datasetID: #require(UUID(uuidString: dataset)), keyID: UUID())
        let (vault, controls, schedule) = (KeychainKeyVault(keychain: MemoryKeychain()), controls, schedule)
        let engine = Recorder(real: real ? EngineActor() : nil)
        self.engine = engine
        service = OwnerService(engine: engine, trust: trust) {
            LockCoordinator(vault: vault, engine: engine, schedule: schedule.answer, now: { controls.now }, willLock: $0)
        }
        service.listen(on: listener)
        bootstrap = listener.endpoint
        try await service.coordinator.create(location)
    }

    deinit { try? FileManager.default.removeItem(at: home) }
}

/// A schedule that always waits and records the idle time it was last
/// asked about.
final class Schedule: Sendable {
    private let state = Mutex(Duration?.none)
    var idle: Duration? { state.withLock { $0 } }

    func answer(_ inputs: ScheduleInputs) -> HostAction {
        state.withLock { $0 = inputs.idle }
        return .wait
    }
}

/// One continuation that the first of a reply and a connection error
/// resumes.
final class Once<Value: Sendable>: Sendable {
    private let state: Mutex<CheckedContinuation<Value?, Never>?>

    init(_ continuation: CheckedContinuation<Value?, Never>) { state = Mutex(continuation) }

    func resume(_ value: Value?) {
        state.withLock { continuation in
            defer { continuation = nil }
            return continuation
        }?.resume(returning: value)
    }
}

/// A connection to `endpoint` that sets `closed` when the connection is
/// invalidated or the owner's end goes away. OwnerApprovalTests uses it too.
func connect(_ endpoint: NSXPCListenerEndpoint, _ remote: Protocol, closed: Flag = Flag()) -> NSXPCConnection {
    let connection = NSXPCConnection(listenerEndpoint: endpoint)
    connection.remoteObjectInterface = NSXPCInterface(with: remote)
    connection.invalidationHandler = { closed.set() }
    connection.interruptionHandler = { closed.set() }
    connection.activate()
    return connection
}

/// Calls `body` with `connection`'s proxy and returns the reply, or nil when
/// the connection fails before a reply. OwnerApprovalTests uses it too.
func call<Proxy, Reply: Sendable>(
    _ connection: NSXPCConnection, _ body: (Proxy, @escaping @Sendable (Reply) -> Void) -> Void
) async -> Reply? {
    await withCheckedContinuation { continuation in
        let once = Once(continuation)
        let proxy = connection.remoteObjectProxyWithErrorHandler { _ in once.resume(nil) } as! Proxy
        body(proxy) { once.resume($0) }
    }
}

/// Says hello on `bootstrap` as `kind`, and returns the reply's endpoint and
/// code, or nil when the connection fails before a reply. OwnerApprovalTests
/// uses it too.
func hello(
    _ bootstrap: NSXPCListenerEndpoint, version: Int = ownerProtocolVersion, as kind: ClientKind,
    closed: Flag = Flag()
) async -> (endpoint: NSXPCListenerEndpoint?, code: Int)? {
    let connection = connect(bootstrap, OwnerBootstrap.self, closed: closed)
    defer { connection.invalidate() }
    return await call(connection) { (proxy: any OwnerBootstrap, reply) in
        proxy.hello(version: version, client: kind.rawValue) { reply(($0, $1)) }
    }
}

/// A client's connection to its one-use endpoint.
private struct Client {
    let closed = Flag()
    let connection: NSXPCConnection

    init(_ endpoint: NSXPCListenerEndpoint) {
        connection = connect(endpoint, OwnerSession.self, closed: closed)
    }

    func handshake() async -> UUID? {
        await call(connection) { (proxy: any OwnerSession, reply) in proxy.handshake(reply: reply) }
    }

    func send(_ request: Data) async -> (code: Int, bytes: Data)? {
        await call(connection) { (proxy: any OwnerSession, reply) in proxy.send(request) { reply(($0, $1)) } }
    }
}

/// Says hello as `kind`, connects to the endpoint and handshakes.
private func session(
    _ owner: ServiceOwner, as kind: ClientKind
) async throws -> (client: Client, endpoint: NSXPCListenerEndpoint, session: UUID) {
    let answer = try #require(await hello(owner.bootstrap, as: kind))
    #expect(answer.code == HelloCode.ok.rawValue)
    let endpoint = try #require(answer.endpoint)
    let client = Client(endpoint)
    return (client, endpoint, try #require(await client.handshake()))
}

/// A `Submit` of command 10, authorized as `session`. XPCClientTests uses it
/// too.
func submit(as session: UUID) throws -> Data {
    let authorization = ["session": session.uuidString.lowercased(), "capability": "", "approval": "synthetic"]
    return try json(["kind": "Submit", "value": ["body": body(10, head: 0), "authorization": authorization]])
}

@Test func cur_035_impersonation() async throws {
    // A peer the bootstrap check refuses, such as one that runs as another
    // user, gets no reply, and the owner closes its connection.
    let wrongUser = try await ServiceOwner(trust: Trust(bootstrap: false))
    let closed = Flag()
    #expect(await hello(wrongUser.bootstrap, as: .app, closed: closed) == nil)
    try await until { closed.isSet }
    #expect(await wrongUser.engine.events.isEmpty)

    // A peer the endpoint check refuses for its claimed kind, such as one
    // signed with another identity, gets an endpoint but no handshake reply.
    let wrongIdentity = try await ServiceOwner(trust: Trust(kinds: [.cli]))
    let answer = try #require(await hello(wrongIdentity.bootstrap, as: .app))
    #expect(answer.code == HelloCode.ok.rawValue)
    let endpoint = try #require(answer.endpoint)
    #expect(await Client(endpoint).handshake() == nil)
    #expect(await wrongIdentity.engine.events.isEmpty)

    let unsupported = try #require(await hello(wrongIdentity.bootstrap, version: 2, as: .cli))
    #expect(unsupported.endpoint == nil)
    #expect(unsupported.code == HelloCode.unsupportedVersion.rawValue)

    // A build with no team ID refuses every peer.
    let identifiers = Dictionary(uniqueKeysWithValues: ClientKind.allCases.map { ($0, "org.currents.synthetic") })
    let unsigned = try await ServiceOwner(trust: CodeSigningPeerTrust(teamID: nil, identifiers: identifiers))
    #expect(await hello(unsigned.bootstrap, as: .app) == nil)
    #expect(await unsigned.engine.events.isEmpty)
}

@Test func cur_035_host_binding() async throws {
    let owner = try await ServiceOwner(trust: Trust(), real: true)
    let app = try await session(owner, as: .app)
    let cli = try await session(owner, as: .cli)
    #expect(app.session != cli.session)
    #expect(await owner.engine.events == [
        .bind(client: ClientKind.app.clientID, session: app.session),
        .bind(client: ClientKind.cli.clientID, session: cli.session)
    ])

    // The request names the app's session, but runs on the CLI's.
    let answer = try #require(await cli.client.send(submit(as: app.session)))
    #expect(answer.code == SendCode.response.rawValue)
    let envelope = try #require(JSONSerialization.jsonObject(with: answer.bytes) as? [String: Any])
    #expect(envelope["kind"] as? String == "Error")
    #expect((envelope["value"] as? [String: Any])?["class"] as? String == "unauthorized")

    #expect(await Client(app.endpoint).handshake() == nil)

    app.client.connection.invalidate()
    try await until { await owner.engine.events.contains(.revoke(app.session)) }
    try await Task.sleep(for: .milliseconds(200))
    #expect(await owner.engine.events.filter { $0 == .revoke(app.session) }.count == 1)
    #expect(await owner.engine.events.filter { $0 == .bind(client: ClientKind.app.clientID, session: app.session) }.count == 1)

    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
}

@Test func cur_035_lock_disconnects() async throws {
    let owner = try await ServiceOwner(trust: Trust())
    let coordinator = owner.service.coordinator
    let center = NotificationCenter()
    let screenLocked = Notification.Name("org.currents.synthetic.screenIsLocked")
    await coordinator.start(observing: [(center, screenLocked)])
    let app = try await session(owner, as: .app)
    let cli = try await session(owner, as: .cli)

    center.post(name: screenLocked, object: nil)
    try await until { await owner.engine.events.contains(.close) }
    try await until { app.client.closed.isSet && cli.client.closed.isSet }
    let events = await owner.engine.events
    #expect(events.count == 5)
    #expect(Set(events.dropFirst(2).prefix(2)) == [.revoke(app.session), .revoke(cli.session)])
    #expect(events.last == .close)
    #expect(await coordinator.lock(reason: .sessionLocked) == .fullyLocked)
    #expect(await owner.engine.events == events)
    #expect(await app.client.send(Data("{}".utf8)) == nil)

    let locked = try #require(await hello(owner.bootstrap, as: .app))
    #expect(locked.endpoint == nil)
    #expect(locked.code == HelloCode.locked.rawValue)

    try await coordinator.unlock(owner.location, reason: reason)
    let next = try await session(owner, as: .app)
    #expect(![app.session, cli.session].contains(next.session))

    // The idle time runs from the last client request.
    owner.controls.advance(.seconds(100))
    await coordinator.tick()
    #expect(owner.schedule.idle == .seconds(100))
    #expect(await next.client.send(Data("{}".utf8))?.code == SendCode.response.rawValue)
    owner.controls.advance(.seconds(5))
    await coordinator.tick()
    #expect(owner.schedule.idle == .seconds(5))

    await coordinator.stop()
    _ = await coordinator.lock(reason: .explicit)
}

// CUR-036: the owner binds a session at the client's first `handshake`, after
// the OS has checked the peer's first message.

/// Says hello on `owner`'s bootstrap as `kind` and connects to the endpoint,
/// without sending a message.
private func endpointClient(_ owner: ServiceOwner, as kind: ClientKind) async throws -> Client {
    let answer = try #require(await hello(owner.bootstrap, as: kind))
    return Client(try #require(answer.endpoint))
}

@Test func cur_036_bind_after_check() async throws {
    // XPC delivers a connection to the endpoint with its first message, and
    // the OS drops that message when the peer fails the requirement. A test
    // cannot make the OS refuse an in-process peer, so this check drops each
    // connection it admits.
    let refusing = RecordingTrust(dropsAdmitted: true)
    let refused = try await ServiceOwner(trust: refusing)
    let dropped = try await endpointClient(refused, as: .app)
    #expect(await dropped.handshake() == nil)
    #expect(refusing.admitted == [.app])
    #expect(await refused.service.coordinator.lock(reason: .explicit) == .fullyLocked)
    #expect(await refused.engine.events == [.close])

    // A `send` before `handshake` gets no reply and binds nothing.
    let trust = RecordingTrust()
    let owner = try await ServiceOwner(trust: trust)
    let early = try await endpointClient(owner, as: .app)
    #expect(try await early.send(submit(as: UUID())) == nil)
    try await until { early.closed.isSet }
    #expect(await owner.engine.events.isEmpty)

    // A second `handshake` answers the first one's session.
    let twice = try await endpointClient(owner, as: .cli)
    let session = try #require(await twice.handshake())
    #expect(await twice.handshake() == session)
    #expect(trust.admitted == [.app, .cli])
    #expect(await owner.engine.events == [.bind(client: ClientKind.cli.clientID, session: session)])

    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
    #expect(await owner.engine.events == [
        .bind(client: ClientKind.cli.clientID, session: session), .revoke(session), .close
    ])
}

@Test func cur_036_lock_before_handshake() async throws {
    let owner = try await ServiceOwner(trust: RecordingTrust())
    let client = try await endpointClient(owner, as: .app)
    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
    #expect(await client.handshake() == nil)
    try await until { client.closed.isSet }
    #expect(await owner.engine.events == [.close])
}

// CUR-036: each session holds its client kind's scope, and the host binds a
// new session of its own before its capability expires.

/// A history query of the dataset at commit 0.
private func historyQuery() throws -> Data {
    let day: [String: Any] = ["basis": "Effective", "end": "2026-11-09", "start": "2026-11-09"]
    let basis: [String: Any] = [
        "dataset_id": dataset, "effective_scope": day, "evaluation_instant": "2026-11-09T12:00:00Z",
        "query_semantics_version": 1, "selection_policy_version": 1, "through_commit": "0",
        "unit_catalog_version": 1
    ]
    let filter: [String: Any] = [
        "accounts": [String](), "categories": [String](), "components": [String](), "dates": day,
        "listing": "Legs", "page_cursor": NSNull(), "parties": [String](), "tags": [String]()
    ]
    return try json(["kind": "Query", "value": ["kind": "QueryHistory", "value": ["basis": basis, "filter": filter]]])
}

/// The kind of the response in `answer`, and its error class.
private func response(_ answer: (code: Int, bytes: Data)?) throws -> (kind: String?, errorClass: String?) {
    let answer = try #require(answer)
    #expect(answer.code == SendCode.response.rawValue)
    let envelope = try #require(JSONSerialization.jsonObject(with: answer.bytes) as? [String: Any])
    return (envelope["kind"] as? String, (envelope["value"] as? [String: Any])?["class"] as? String)
}

@Test func cur_036_client_scopes() async throws {
    let owner = try await ServiceOwner(trust: Trust(), real: true)
    let query = try historyQuery()
    for kind in [ClientKind.importer, .mcp] {
        let client = try await session(owner, as: kind).client
        let refused = try response(await client.send(query))
        #expect(refused.kind == "Error", "\(kind)")
        #expect(refused.errorClass == "unauthorized", "\(kind)")
    }
    // The authorization helper's endpoint exports no `send`.
    #expect(try await session(owner, as: .authorizationHelper).client.send(query) == nil)
    let app = try await session(owner, as: .app).client
    #expect(try response(await app.send(query)).kind == "Query")
    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
}

// CUR-040: the MCP bridge binds with the owner's agent grant, which the
// engine resolves, and the app binds with the owner's scope.
@Test func cur_040_agent_scope() async throws {
    let owner = try await ServiceOwner(trust: Trust())
    let mcp = try await session(owner, as: .mcp).session
    let app = try await session(owner, as: .app).session
    let scopes = await owner.engine.scopes
    #expect(scopes[mcp] == .agent)
    #expect(SessionScope.agent.json as? String == "Agent")
    #expect(scopes[app] == .owner)
    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
}

@Test func cur_036_host_session_renewal() async throws {
    let owner = try await ServiceOwner(trust: Trust())
    let coordinator = owner.service.coordinator
    let first = try #require(await coordinator.openDataset?.session)
    owner.controls.advance(LockCoordinator.sessionRenewal - .seconds(1))
    await coordinator.tick()
    #expect(await coordinator.openDataset?.session == first)

    owner.controls.advance(.seconds(1))
    await coordinator.tick()
    let renewed = try #require(await coordinator.openDataset?.session)
    #expect(renewed != first)
    // The old session stays bound, so a call running on it finishes.
    #expect(await owner.engine.events.isEmpty)
    #expect(await coordinator.lock(reason: .explicit) == .fullyLocked)
}
#endif
