import CurrentsEngine
import CurrentsTransport
import Foundation
import Synchronization

/// An XPC object the SDK does not mark `Sendable`. `NSXPCConnection` and
/// `NSXPCListener` are safe to use from any thread.
private struct Shared<Object: AnyObject>: @unchecked Sendable {
    let object: Object
}

/// The owner's XPC server. The bootstrap listener answers `hello` only for a
/// peer `PeerTrust` admits, and replies with a new one-use anonymous
/// endpoint. That endpoint accepts one connection that `PeerTrust` admits for
/// the kind named in `hello`, binds an engine session for it, and runs every
/// request on that session. The bootstrap also runs `create` and `unlock` on
/// the service's host for a peer `PeerTrust.admitsSetup` admits.
public final class OwnerService: NSObject, NSXPCListenerDelegate, Sendable {
    public let coordinator: LockCoordinator
    fileprivate let trust: any PeerTrust
    fileprivate let clients: Clients
    private let bootstraps = Mutex([Shared<NSXPCListener>]())
    /// The host whose `create` and `unlock` the bootstrap runs. Without
    /// one, both answer `refused`.
    private let host = Mutex(WeakHost())
    /// Tests only: when set, the next `send` disconnects its client after
    /// the engine answers, and sends no reply.
    let dropsNextReply = Atomic(false)

    /// Makes the service and its coordinator. `coordinator` gets the hook
    /// the coordinator's `willLock` must call, which invalidates every client
    /// connection and endpoint and revokes their sessions.
    public init(
        engine: any SessionEngine,
        trust: any PeerTrust,
        coordinator: (_ willLock: @escaping @Sendable () async -> Void) -> LockCoordinator
    ) {
        let clients = Clients(engine: engine)
        (self.clients, self.trust) = (clients, trust)
        self.coordinator = coordinator { await clients.disconnectAll() }
    }

    /// Answers `hello` on `listener`, which the service keeps.
    public func listen(on listener: NSXPCListener) {
        listener.delegate = self
        bootstraps.withLock { $0.append(Shared(object: listener)) }
        listener.activate()
    }

    /// Makes `host` the one whose `create` and `unlock` the bootstrap runs.
    /// The service holds it weakly, since the host holds the service.
    func serve(_ host: OwnerHost) {
        self.host.withLock { $0.host = host }
    }

    /// Runs `body` on the host when the bootstrap peer `admitted` passed
    /// `admitsSetup`, and answers what it did.
    fileprivate func setup(_ admitted: Bool, _ body: @Sendable (OwnerHost) async throws -> Void) async -> SetupCode {
        guard admitted, let host = host.withLock({ $0.host }) else { return .refused }
        do {
            try await body(host)
            return .ok
        } catch EngineError.alreadyOpen {
            return .alreadyOpen
        } catch OwnerError.noDataset {
            return .noDataset
        } catch {
            return .refused
        }
    }

    public func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        guard trust.admitsBootstrap(connection) else { return false }
        connection.exportedInterface = NSXPCInterface(with: OwnerBootstrap.self)
        connection.exportedObject = Bootstrap(service: self)
        connection.activate()
        return true
    }

    /// A new endpoint for a client of kind `kind`, or nil while the dataset
    /// is locked. The endpoint is registered before the check, so a lock
    /// that starts after the check invalidates it.
    fileprivate func endpoint(for kind: ClientKind) async -> NSXPCListenerEndpoint? {
        let listener = NSXPCListener.anonymous()
        let endpoint = Endpoint(id: UUID(), kind: kind, service: self)
        listener.delegate = endpoint
        clients.add(endpoint.id, .listener(Shared(object: listener), endpoint))
        guard await coordinator.openDataset != nil else {
            clients.disconnect(endpoint.id)
            return nil
        }
        listener.activate()
        return listener.endpoint
    }

    /// Accepts the endpoint's one connection: binds a session for `kind` and
    /// exports the session protocol on it.
    fileprivate func accept(_ connection: NSXPCConnection, on endpoint: Endpoint) -> Bool {
        let host = HostSession(client: endpoint.kind.clientID, session: UUID(), grant: UUID())
        guard trust.admits(connection, as: endpoint.kind),
              let binding = clients.promote(endpoint.id, to: Shared(object: connection), binding: host)
        else { return false }
        let id = endpoint.id
        connection.exportedInterface = NSXPCInterface(with: OwnerSession.self)
        connection.exportedObject = Session(service: self, id: id, uuid: host.session, binding: binding)
        connection.invalidationHandler = { [clients] in clients.disconnect(id) }
        connection.interruptionHandler = { [clients] in clients.disconnect(id) }
        connection.activate()
        return true
    }
}

private struct WeakHost {
    weak var host: OwnerHost?
}

/// The client connections and endpoints the owner holds open.
fileprivate final class Clients: Sendable {
    typealias Binding = Task<EngineSession, any Error>

    enum Entry {
        case listener(Shared<NSXPCListener>, Endpoint)
        case client(Shared<NSXPCConnection>, Shared<NSXPCListener>, Binding)
    }

    let engine: any SessionEngine
    private let entries = Mutex([UUID: Entry]())

    init(engine: any SessionEngine) { self.engine = engine }

    func add(_ id: UUID, _ entry: Entry) {
        entries.withLock { $0[id] = entry }
    }

    /// Replaces the endpoint `id` with a client entry for `connection` and
    /// starts binding `host`, in one step, so a lock sees one entry or the
    /// other. Answers nil when the endpoint was taken or invalidated. The
    /// entry keeps the listener, because invalidating it would invalidate
    /// the connection too.
    func promote(_ id: UUID, to connection: Shared<NSXPCConnection>, binding host: HostSession) -> Binding? {
        entries.withLock { entries in
            guard case .listener(let listener, _) = entries[id] else { return nil }
            let binding = Task { [engine] in try await engine.bind(host) }
            entries[id] = .client(connection, listener, binding)
            return binding
        }
    }

    /// Invalidates the endpoint or connection `id` and revokes a
    /// connection's session, once.
    func disconnect(_ id: UUID) {
        guard let entry = entries.withLock({ $0.removeValue(forKey: id) }) else { return }
        Task { await close(entry) }
    }

    /// Invalidates every endpoint and connection, and returns after each
    /// session they bound is revoked.
    func disconnectAll() async {
        let all = entries.withLock { entries in
            defer { entries = [:] }
            return Array(entries.values)
        }
        for entry in all { await close(entry) }
    }

    private func close(_ entry: Entry) async {
        switch entry {
        case .listener(let listener, _):
            listener.object.invalidate()
        case .client(let connection, let listener, let binding):
            connection.object.invalidate()
            listener.object.invalidate()
            if let session = try? await binding.value { await engine.revoke(session) }
        }
    }
}

/// The bootstrap connection's exported object.
private final class Bootstrap: NSObject, OwnerBootstrap, Sendable {
    let service: OwnerService

    init(service: OwnerService) { self.service = service }

    func hello(version: Int, client: String, reply: @escaping @Sendable (NSXPCListenerEndpoint?, Int) -> Void) {
        guard version == ownerProtocolVersion, let kind = ClientKind(rawValue: client) else {
            return reply(nil, HelloCode.unsupportedVersion.rawValue)
        }
        Task { [service] in
            let endpoint = await service.endpoint(for: kind)
            reply(endpoint, (endpoint == nil ? HelloCode.locked : .ok).rawValue)
        }
    }

    func create(reply: @escaping @Sendable (Int) -> Void) {
        let admitted = NSXPCConnection.current().map(service.trust.admitsSetup) == true
        Task { [service] in reply(await service.setup(admitted) { try await $0.create() }.rawValue) }
    }

    func unlock(reason: String, reply: @escaping @Sendable (Int) -> Void) {
        let admitted = NSXPCConnection.current().map(service.trust.admitsSetup) == true
        Task { [service] in reply(await service.setup(admitted) { try await $0.unlock(reason: reason) }.rawValue) }
    }
}

/// A one-use endpoint's listener delegate.
fileprivate final class Endpoint: NSObject, NSXPCListenerDelegate, Sendable {
    let id: UUID
    let kind: ClientKind
    let service: OwnerService

    init(id: UUID, kind: ClientKind, service: OwnerService) {
        (self.id, self.kind, self.service) = (id, kind, service)
    }

    func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        service.accept(connection, on: self)
    }
}

/// A client connection's exported object. It answers only once its session
/// is bound, and a failed bind disconnects the client.
private final class Session: NSObject, OwnerSession, Sendable {
    let service: OwnerService
    let id: UUID
    let uuid: UUID
    let binding: Clients.Binding

    init(service: OwnerService, id: UUID, uuid: UUID, binding: Clients.Binding) {
        (self.service, self.id, self.uuid, self.binding) = (service, id, uuid, binding)
    }

    func handshake(reply: @escaping @Sendable (UUID) -> Void) {
        Task {
            guard (try? await binding.value) != nil else { return service.clients.disconnect(id) }
            reply(uuid)
        }
    }

    func send(_ request: Data, reply: @escaping @Sendable (Int, Data) -> Void) {
        Task {
            guard let session = try? await binding.value else { return service.clients.disconnect(id) }
            await service.coordinator.clientRequested()
            let answer = await service.clients.engine.send(request, on: session)
            if service.dropsNextReply.exchange(false, ordering: .sequentiallyConsistent) {
                return service.clients.disconnect(id)
            }
            switch answer {
            case .response(let bytes): reply(SendCode.response.rawValue, bytes)
            case .resultUnknown: reply(SendCode.resultUnknown.rawValue, Data())
            case .locked: reply(SendCode.locked.rawValue, Data())
            case .failed(let status): reply(SendCode.failed.rawValue, withUnsafeBytes(of: status.littleEndian) { Data($0) })
            }
        }
    }
}
