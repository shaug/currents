#if os(macOS)
@testable import CurrentsEngine
@testable import CurrentsOwner
import CurrentsTransport
import Foundation
import Synchronization
import Testing

// CUR-035: a Mac client's checks on the owner, its reconnection, and its
// requests to create and unlock the dataset. In-process anonymous listeners
// stand in for `com.currents.owner`. All data is synthetic.

/// The dataset `body` names.
private let dataset = "00000000-0000-0000-0000-000003400004"
private let reason = "Open the synthetic dataset"

/// Each kind's synthetic signing identifier.
private func identifier(_ kind: ClientKind) -> String { "org.currents.synthetic.\(kind.rawValue)" }

/// The code-signing check with a team ID and every kind's identifier.
private let signing = CodeSigningPeerTrust(
    teamID: "SYNTHETIC", identifiers: Dictionary(uniqueKeysWithValues: ClientKind.allCases.map { ($0, identifier($0)) })
)

/// Admits every peer the owner checks and counts the bootstrap connections,
/// admits `create` and `unlock` as `CodeSigningPeerTrust` would for a peer
/// signed as `signed`, and admits the first `owners` owner connections a
/// client checks.
private final class Checks: PeerTrust {
    private let owners: Int
    private let signed: ClientKind
    private let counts = Mutex((bootstraps: 0, owners: 0))

    init(owners: Int = .max, signed: ClientKind = .app) { (self.owners, self.signed) = (owners, signed) }

    var bootstraps: Int { counts.withLock { $0.bootstraps } }

    func admitsBootstrap(_ connection: NSXPCConnection) -> Bool {
        counts.withLock { $0.bootstraps += 1 }
        return true
    }

    func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool { true }

    func admitsSetup(_ connection: NSXPCConnection, for call: SetupCall) -> Bool {
        signing.setupRequirement(for: call)?.contains("\"\(identifier(signed))\"") == true
    }

    func admitsOwner(_ connection: NSXPCConnection) -> Bool {
        counts.withLock { counts in
            counts.owners += 1
            return counts.owners <= owners
        }
    }
}

/// A service that squats on the owner's name. It answers `hello` with an
/// endpoint and every session call, and records each message it receives.
private final class Squatter: NSObject, NSXPCListenerDelegate, OwnerBootstrap, OwnerSession, @unchecked Sendable {
    let bootstrap = NSXPCListener.anonymous()
    let endpoint = NSXPCListener.anonymous()
    private let recorded = Mutex([String]())

    var messages: [String] { recorded.withLock { $0 } }

    override init() {
        super.init()
        for listener in [bootstrap, endpoint] {
            listener.delegate = self
            listener.activate()
        }
    }

    func connect() -> NSXPCConnection { NSXPCConnection(listenerEndpoint: bootstrap.endpoint) }

    func close() { [bootstrap, endpoint].forEach { $0.invalidate() } }

    func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        connection.exportedInterface = NSXPCInterface(with: listener === bootstrap ? OwnerBootstrap.self : OwnerSession.self)
        connection.exportedObject = self
        connection.activate()
        return true
    }

    func hello(version: Int, client: String, reply: @escaping @Sendable (NSXPCListenerEndpoint?, Int) -> Void) {
        recorded.withLock { $0.append("hello") }
        reply(endpoint.endpoint, HelloCode.ok.rawValue)
    }

    func create(reply: @escaping @Sendable (Int) -> Void) {
        recorded.withLock { $0.append("create") }
        reply(SetupCode.ok.rawValue)
    }

    func unlock(reason: String, reply: @escaping @Sendable (Int) -> Void) {
        recorded.withLock { $0.append("unlock") }
        reply(SetupCode.ok.rawValue)
    }

    func protection(reply: @escaping @Sendable (Data?) -> Void) {
        recorded.withLock { $0.append("protection") }
        reply(nil)
    }

    func handshake(reply: @escaping @Sendable (UUID) -> Void) {
        recorded.withLock { $0.append("handshake") }
        reply(UUID())
    }

    func send(_ request: Data, reply: @escaping @Sendable (Int, Data) -> Void) {
        recorded.withLock { $0.append("send") }
        reply(SendCode.response.rawValue, Data())
    }
}

/// The bootstrap endpoint a client's connections reach.
private final class Address: Sendable {
    private let state: Mutex<NSXPCListenerEndpoint>

    init(_ endpoint: NSXPCListenerEndpoint) { state = Mutex(endpoint) }

    var endpoint: NSXPCListenerEndpoint { state.withLock { $0 } }

    func set(_ endpoint: NSXPCListenerEndpoint) { state.withLock { $0 = endpoint } }
}

/// An `OwnerHost` over an in-memory Keychain, started under a temporary
/// `Library/Application Support` and listening on an anonymous bootstrap
/// listener. An owner made `after` another shares its directory and
/// Keychain, as the owner does after a restart. CLITests uses it too.
final class HostOwner: @unchecked Sendable {
    let keychain: MemoryKeychain
    let home: URL
    let support: URL
    let host: OwnerHost
    let listener = NSXPCListener.anonymous()
    private let first: HostOwner?

    init(trust: any PeerTrust, engine: any OwnerEngine = EngineActor(), after first: HostOwner? = nil) async throws {
        keychain = first?.keychain ?? MemoryKeychain()
        home = first?.home ?? FileManager.default.temporaryDirectory.appendingPathComponent("currents-setup-\(UUID().uuidString)")
        support = home.appendingPathComponent("Library/Application Support")
        self.first = first
        try FileManager.default.createDirectory(at: support, withIntermediateDirectories: true)
        host = OwnerHost(vault: KeychainKeyVault(keychain: keychain), engine: engine, trust: trust)
        try await host.start(applicationSupport: support)
        await host.listen(on: listener)
    }

    deinit {
        if first == nil { try? FileManager.default.removeItem(at: home) }
    }

    /// `owner.json`.
    var record: URL { support.appendingPathComponent("Currents/owner.json") }

    /// A client of kind `kind` whose bootstrap reaches this owner.
    func client(_ kind: ClientKind, trust: any PeerTrust) -> XPCClient {
        XPCClient(client: kind, trust: trust) { NSXPCConnection(listenerEndpoint: self.listener.endpoint) }
    }
}

private struct Unexpected: Error {
    let answer: OwnerAnswer
}

/// The value of the `kind` envelope that `answer` holds.
private func value(of answer: OwnerAnswer, kind: String) throws -> [String: Any] {
    guard case .response(let bytes) = answer else { throw Unexpected(answer: answer) }
    let envelope = try #require(JSONSerialization.jsonObject(with: bytes) as? [String: Any])
    #expect(envelope["kind"] as? String == kind)
    return try #require(envelope["value"] as? [String: Any])
}

@Test func cur_035_name_squatting() async throws {
    // A client that refuses the bootstrap sends nothing, and one that
    // refuses the endpoint sends only `hello`. Neither holds a session.
    for (owners, sent) in [(0, [String]()), (1, ["hello"])] {
        let squatter = Squatter()
        let client = XPCClient(client: .app, trust: Checks(owners: owners)) { squatter.connect() }
        await #expect(throws: XPCClientError.ownerNotTrusted) { try await client.connect() }
        #expect(await client.session == nil)
        #expect(await client.send(Data("{}".utf8)) == .disconnected)
        try await Task.sleep(for: .milliseconds(200))
        #expect(squatter.messages == sent)
        squatter.close()
    }

    // A build with no team ID refuses every owner.
    let squatter = Squatter()
    let trust = CodeSigningPeerTrust(teamID: nil, identifiers: [:], owner: "org.currents.synthetic.owner")
    let unsigned = XPCClient(client: .cli, trust: trust) { squatter.connect() }
    await #expect(throws: XPCClientError.ownerNotTrusted) { try await unsigned.connect() }
    #expect(await unsigned.send(Data("{}".utf8)) == .disconnected)
    try await Task.sleep(for: .milliseconds(200))
    #expect(squatter.messages.isEmpty)
    squatter.close()
}

@Test func cur_035_endpoint_change() async throws {
    let checks = Checks()
    let owner = try await ServiceOwner(trust: checks, real: true)
    let address = Address(owner.bootstrap)
    let client = XPCClient(client: .app, trust: checks) { NSXPCConnection(listenerEndpoint: address.endpoint) }
    let first = try await client.connect()
    let preview = try value(of: await client.send(json(["kind": "Preview", "value": body(10, head: 0)])), kind: "Preview")
    let digest = try #require(preview["digest"] as? String)

    // The owner closes the connection after the engine commits command 10
    // and before the reply goes out.
    owner.service.dropsNextReply.store(true, ordering: .sequentiallyConsistent)
    let request = try submit(as: first)
    #expect(await client.send(request) == .connectionLost)
    let bootstraps = checks.bootstraps
    #expect(await client.send(request) == .disconnected)
    try await Task.sleep(for: .milliseconds(200))
    #expect(checks.bootstraps == bootstraps)
    #expect(await owner.engine.events.filter { $0 == .send(first) }.count == 2)

    // A new session learns the one commit, by command ID and by the
    // identical body.
    let second = try await client.connect()
    #expect(second != first)
    #expect(checks.bootstraps == bootstraps + 1)
    let lookup = try json(["kind": "GetCommandResult", "value": ["command_id": id(10), "dataset_id": dataset, "digest": digest]])
    let result = try value(of: await client.send(lookup), kind: "Result")
    #expect(result["state"] as? String == "Committed")
    let commit = try #require(result["commit"] as? String)
    let retried = try value(of: await client.send(submit(as: second)), kind: "Result")
    #expect(retried["state"] as? String == "Committed")
    #expect(retried["commit"] as? String == commit)

    // The owner stops, and a new one listens on a new bootstrap listener.
    owner.listener.invalidate()
    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
    try await until { await client.session == nil }
    #expect(await client.send(lookup) == .disconnected)
    let next = try await ServiceOwner(trust: Checks())
    address.set(next.bootstrap)
    #expect(await client.send(lookup) == .disconnected)
    #expect(await next.engine.events.isEmpty)

    let third = try await client.connect()
    #expect(![first, second].contains(third))
    #expect(try value(of: await client.send(lookup), kind: "Query").isEmpty)
    #expect(await next.engine.events == [.bind(client: ClientKind.app.clientID, session: third), .send(third)])
    _ = await next.service.coordinator.lock(reason: .explicit)
}

@Test func cur_035_client_create() async throws {
    let checks = Checks()
    let owner = try await HostOwner(trust: checks)
    let app = owner.client(.app, trust: checks)
    await #expect(throws: XPCClientError.locked) { try await app.connect() }
    #expect(try await app.create() == .ok)
    #expect(try await app.create() == .alreadyOpen)

    // `owner.json` holds only the dataset ID, at 0600.
    let attributes = try FileManager.default.attributesOfItem(atPath: owner.record.path)
    #expect((attributes[.posixPermissions] as? NSNumber)?.intValue == 0o600)
    let record = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: owner.record)) as? [String: String])
    #expect(Array(record.keys) == ["dataset_id"])
    let created = try #require(record["dataset_id"].flatMap(UUID.init(uuidString:)))

    // A new session answers a request on the dataset `owner.json` names.
    _ = try await app.connect()
    let lookup = try json(["kind": "GetCommandResult", "value": [
        "command_id": id(10), "dataset_id": created.uuidString.lowercased(), "digest": String(repeating: "0", count: 64)
    ]])
    #expect(try value(of: await app.send(lookup), kind: "Result")["command_id"] as? String == id(10))
    await owner.host.shutdown()
}

@Test func cur_035_client_unlock() async throws {
    let checks = Checks()
    let first = try await HostOwner(trust: checks)
    let created = first.client(.app, trust: checks)
    #expect(try await created.unlock(reason: reason) == .noDataset)
    #expect(try await created.create() == .ok)
    #expect(try await created.unlock(reason: reason) == .alreadyOpen)
    await first.host.shutdown()

    // A new owner on the same directory holds no dataset ID or key ID until
    // an unlock reads them.
    let owner = try await HostOwner(trust: checks, after: first)
    let app = owner.client(.app, trust: checks)
    await #expect(throws: XPCClientError.locked) { try await app.connect() }

    // A refused Keychain prompt leaves the dataset locked.
    owner.keychain.deny(errSecUserCanceled)
    #expect(try await app.unlock(reason: reason) == .refused)
    #expect(await owner.host.coordinator.openDataset == nil)
    await #expect(throws: XPCClientError.locked) { try await app.connect() }

    // The owner loads the key under the key ID the `CURRENT` marker names.
    owner.keychain.allow()
    #expect(try await app.unlock(reason: reason) == .ok)
    let location = try #require(await owner.host.coordinator.openDataset?.location)
    #expect(try activeKeyID(applicationSupport: owner.support, datasetID: location.datasetID) == location.keyID)
    #expect(owner.keychain.names.contains { $0.hasSuffix(location.keyID.keyHex) })
    _ = try await app.connect()
    await owner.host.shutdown()
}

@Test func cur_035_client_unlock_kind() async throws {
    // Each owner's check stands for a peer signed as one kind.
    let engine = FakeEngine()
    let owner = try await HostOwner(trust: Checks(signed: .cli), engine: engine)
    let cli = owner.client(.cli, trust: Checks())
    #expect(try await cli.create() == .refused)
    #expect(!FileManager.default.fileExists(atPath: owner.record.path))
    try await owner.host.makeLocked()
    #expect(try await cli.unlock(reason: reason) == .ok)
    #expect(await owner.host.coordinator.openDataset != nil)
    #expect(await engine.opens == 2)
    await owner.host.shutdown()

    let refusing = FakeEngine()
    let mcpOwner = try await HostOwner(trust: Checks(signed: .mcp), engine: refusing)
    let mcp = mcpOwner.client(.mcp, trust: Checks())
    #expect(try await mcp.create() == .refused)
    #expect(try await mcp.unlock(reason: reason) == .refused)
    #expect(!FileManager.default.fileExists(atPath: mcpOwner.record.path))
    #expect(await refusing.opens == 0)
    await mcpOwner.host.shutdown()

    // The real check names the app for `create`, and the app or the CLI for
    // `unlock`.
    let unlock = try #require(signing.setupRequirement(for: .unlock))
    let create = try #require(signing.setupRequirement(for: .create))
    for kind in ClientKind.allCases {
        #expect(unlock.contains("\"\(identifier(kind))\"") == [.app, .cli].contains(kind), "\(kind)")
        #expect(create.contains("\"\(identifier(kind))\"") == (kind == .app), "\(kind)")
    }
    let unsigned = CodeSigningPeerTrust(teamID: nil, identifiers: signing.identifiers)
    #expect(unsigned.setupRequirement(for: .unlock) == nil)
    #expect(unsigned.setupRequirement(for: .create) == nil)
}

extension OwnerHost {
    /// Creates the dataset, locks it, and has `unlock` take its key ID, so
    /// a fake engine's dataset unlocks. CLITests uses it too.
    func makeLocked() async throws {
        try await create()
        activeKey = await coordinator.openDataset?.location.keyID
        _ = await coordinator.lock(reason: .explicit)
    }
}
#endif
