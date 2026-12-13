#if os(macOS)
@testable import CurrentsOwner
import CurrentsTransport
import Foundation
import Synchronization
import Testing

// CUR-035: a Mac client's checks on the owner and its reconnection. In-process
// anonymous listeners stand in for `com.currents.owner`. All data is
// synthetic.

/// The dataset `body` names.
private let dataset = "00000000-0000-0000-0000-000003400004"

/// Admits every peer the owner checks and counts the bootstrap connections,
/// and admits the first `owners` owner connections a client checks.
private final class Checks: PeerTrust {
    private let owners: Int
    private let counts = Mutex((bootstraps: 0, owners: 0))

    init(owners: Int = .max) { self.owners = owners }

    var bootstraps: Int { counts.withLock { $0.bootstraps } }

    func admitsBootstrap(_ connection: NSXPCConnection) -> Bool {
        counts.withLock { $0.bootstraps += 1 }
        return true
    }

    func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool { true }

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
#endif
