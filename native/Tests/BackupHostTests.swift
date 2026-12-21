#if os(macOS)
import CurrentsApproval
@testable import CurrentsEngine
@testable import CurrentsOwner
import CurrentsTransport
import Foundation
import Synchronization
import Testing

// CUR-038: the owner runs backups, and the authorization helper sets them up
// and backs up with a typed key. A fake engine, an in-memory Keychain, fake
// owner processes and a fake person at the helper's panels stand in for the
// real ones. All data is synthetic.

private let reason = "Open the synthetic dataset"
private let destination = "/private/tmp/synthetic-backups"

/// An engine whose dataset opens with any key and whose sessions answer
/// `locked`. It records each backup destination and key, passes a restore
/// check only under the latest key, and answers each report with `answered`.
private actor Engine: OwnerEngine {
    private(set) var destinations: [String] = []
    private(set) var keys: [Data] = []
    private(set) var reports = 0
    private(set) var answered = ProtectionReport(action: .wait, degraded: [], rollback: nil, current: nil)

    func answer(_ action: ProtectionReport.Action, currentKeyID: UUID?) {
        let current = currentKeyID.map { ProtectionReport.Backup(recoveryKeyID: $0.keyHex) }
        answered = ProtectionReport(action: action, degraded: ["Overdue"], rollback: nil, current: current)
    }

    func open(request: Data, key: Data) {}
    func bind(_ session: HostSession) -> EngineSession { EngineSession(handle: 1) }
    func maintain(_ request: Data, on session: EngineSession) -> EngineAnswer { .locked }
    nonisolated func beginLock() {}
    func close() {}
    func revoke(_ session: EngineSession) {}
    func send(_ request: Data, on session: EngineSession) -> EngineAnswer { .locked }
    func pendingApproval(_ lookup: Data, on session: EngineSession) -> Data? { nil }
    func approve(_ approval: Data, on session: EngineSession) -> Bool { false }

    func setBackupDestination(_ folder: URL, on session: EngineSession) { destinations.append(folder.path) }

    func protectionReport(recoveryKeyStored: Bool, on session: EngineSession) -> ProtectionReport {
        reports += 1
        return answered
    }

    // Copy the bytes: `key` shares the handle's memory.
    func backUp(key: Data, on session: EngineSession) { keys.append(Data(Array(key))) }

    func checkRestore(key: Data, on session: EngineSession) throws {
        guard key == keys.last else { throw EngineError.refused }
    }
}

/// Admits every peer, and admits each bootstrap call as
/// `CodeSigningPeerTrust` would for a peer signed as `signed`.
private final class Signed: PeerTrust {
    private let kind = Mutex(ClientKind.app)
    var signed: ClientKind {
        get { kind.withLock { $0 } }
        set { kind.withLock { $0 = newValue } }
    }

    func admitsBootstrap(_ connection: NSXPCConnection) -> Bool { true }
    func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool { true }
    func admitsOwner(_ connection: NSXPCConnection) -> Bool { true }

    func admitsSetup(_ connection: NSXPCConnection, for call: SetupCall) -> Bool {
        let name = { (kind: ClientKind) in "org.currents.synthetic.\(kind.rawValue)" }
        let identifiers = Dictionary(uniqueKeysWithValues: ClientKind.allCases.map { ($0, name($0)) })
        let requirement = CodeSigningPeerTrust(teamID: "SYNTHETIC", identifiers: identifiers).setupRequirement(for: call)
        return requirement?.contains("\"\(name(signed))\"") == true
    }
}

/// The owner's `protection` answer on a new bootstrap connection.
private func protection(_ owner: HostOwner) async -> Data? {
    let connection = connect(owner.listener.endpoint, OwnerBootstrap.self)
    defer { connection.invalidate() }
    return await call(connection) { (proxy: any OwnerBootstrap, reply) in proxy.protection(reply: reply) } ?? nil
}

/// The recovery key's device copy in `keychain`, if any.
private func deviceCopy(_ keychain: MemoryKeychain, _ keyID: UUID) -> Data? {
    try? keychain.read(service: KeychainKeyVault.services.recovery, account: keyID.keyHex, reason: reason)
}

/// `key`, in groups of four hex digits, as 32 bytes.
private func bytes(_ key: String) -> Data {
    let hex = Array(key.replacingOccurrences(of: " ", with: ""))
    return Data(stride(from: 0, to: hex.count, by: 2).compactMap { UInt8(String(hex[$0...$0 + 1]), radix: 16) })
}

@Test func cur_038_backup_host() async throws {
    let (engine, trust) = (Engine(), Signed())
    let owner = try await HostOwner(trust: trust, engine: engine)
    let host = owner.host
    try await host.makeLocked()
    let keyID = try #require(await host.activeKey)
    #expect(await protection(owner) == nil)

    // The app reads the engine's report; the CLI and the MCP bridge read
    // nothing.
    try await host.unlock(reason: reason)
    #expect(await host.scheduler.timing)
    await engine.answer(.askForRecoveryKey, currentKeyID: keyID)
    let report = try JSONDecoder().decode(ProtectionReport.self, from: #require(await protection(owner)))
    #expect(await report == engine.answered)
    for kind in [ClientKind.cli, .mcp] {
        trust.signed = kind
        #expect(await protection(owner) == nil)
    }
    trust.signed = .app

    // A tick that needs a typed key backs up nothing, with or without a
    // helper connected.
    await host.scheduler.tick()
    let helper = owner.client(.authorizationHelper, trust: trust)
    _ = try await helper.connect()
    await host.scheduler.tick()
    #expect(await engine.keys.isEmpty)

    // Set-up records the folder, shows a key and backs up once with it.
    let (first, code) = try #require(await helper.setUpBackups(destination: destination))
    let key = try #require(first)
    #expect(code == .ok)
    #expect(await engine.destinations == [destination])
    #expect(key.split(separator: " ").map(\.count) == Array(repeating: 4, count: 16))
    #expect(await engine.keys == [bytes(key)])
    let typo = (key.first == "0" ? "1" : "0") + key.dropFirst()
    #expect(await helper.proveRecoveryKey(typo) == .wrongKey)
    #expect(await helper.proveRecoveryKey(key) == .ok)
    #expect(await helper.keepDeviceCopy(false) == .ok)
    #expect(deviceCopy(owner.keychain, keyID) == nil)

    // A typed-key backup backs up once with the typed key and keeps no copy.
    #expect(await helper.backUp(typed: key) == .ok)
    #expect(await engine.keys == [bytes(key), bytes(key)])
    #expect(deviceCopy(owner.keychain, keyID) == nil)

    // Set-up with consent keeps the key.
    let (second, _) = try #require(await helper.setUpBackups(destination: destination))
    let kept = try #require(second)
    #expect(await helper.proveRecoveryKey(kept) == .ok)
    #expect(await helper.keepDeviceCopy(true) == .ok)
    #expect(deviceCopy(owner.keychain, keyID) == bytes(kept))

    // After unlock, a report that answers `BackUp` backs up once with the
    // stored key. A lock stops the timer, and a tick after it asks nothing.
    _ = await host.coordinator.lock(reason: .explicit)
    #expect(await !host.scheduler.timing)
    await engine.answer(.backUp, currentKeyID: keyID)
    try await host.unlock(reason: reason)
    try await until { await engine.keys.count == 4 }
    #expect(await engine.keys.last == bytes(kept))
    _ = await host.coordinator.lock(reason: .explicit)
    #expect(await !host.scheduler.timing)
    let reports = await engine.reports
    await host.scheduler.tick()
    #expect(await engine.reports == reports)
    #expect(await engine.keys.count == 4)
    #expect(await protection(owner) == nil)
    await host.shutdown()
}

/// An owner process that answers `hello` with its endpoint and each backup
/// call with `code`, and records each call it receives.
private final class FakeOwner: NSObject, NSXPCListenerDelegate, OwnerBootstrap, OwnerApproval, @unchecked Sendable {
    static let key = Array(repeating: "5a5a", count: 16).joined(separator: " ")
    let bootstrap = NSXPCListener.anonymous()
    private let endpoint = NSXPCListener.anonymous()
    private let state = Mutex((calls: [String](), code: BackupCode.ok))
    var calls: [String] { state.withLock { $0.calls } }
    func answer(_ code: BackupCode) { state.withLock { $0.code = code } }

    override init() {
        super.init()
        for listener in [bootstrap, endpoint] {
            listener.delegate = self
            listener.activate()
        }
    }

    func close() { [bootstrap, endpoint].forEach { $0.invalidate() } }

    func listener(_ listener: NSXPCListener, shouldAcceptNewConnection connection: NSXPCConnection) -> Bool {
        connection.exportedInterface = NSXPCInterface(with: listener === bootstrap ? OwnerBootstrap.self : OwnerApproval.self)
        connection.exportedObject = self
        connection.activate()
        return true
    }

    /// Records `call` and answers the code's raw value.
    private func record(_ call: String) -> Int {
        state.withLock { state in
            state.calls.append(call)
            return state.code.rawValue
        }
    }

    func hello(version: Int, client: String, reply: @escaping @Sendable (NSXPCListenerEndpoint?, Int) -> Void) {
        _ = record("hello")
        reply(endpoint.endpoint, HelloCode.ok.rawValue)
    }

    func create(reply: @escaping @Sendable (Int) -> Void) { reply(record("create")) }
    func unlock(reason: String, reply: @escaping @Sendable (Int) -> Void) { reply(record("unlock")) }
    func protection(reply: @escaping @Sendable (Data?) -> Void) { _ = record("protection"); reply(nil) }
    func handshake(reply: @escaping @Sendable (UUID) -> Void) { _ = record("handshake"); reply(UUID()) }
    func pending(session: UUID, command: UUID, reply: @escaping @Sendable (Data?) -> Void) { _ = record("pending"); reply(nil) }

    func approve(session: UUID, command: UUID, nonce: UUID, digest: String, reply: @escaping @Sendable (Bool) -> Void) {
        _ = record("approve")
        reply(false)
    }

    func setUpBackups(destination: String, reply: @escaping @Sendable (String?, Int) -> Void) {
        reply(Self.key, record("setUpBackups \(destination)"))
    }

    func proveRecoveryKey(_ key: String, reply: @escaping @Sendable (Int) -> Void) { reply(record("prove \(key)")) }
    func keepDeviceCopy(_ keep: Bool, reply: @escaping @Sendable (Int) -> Void) { reply(record("keep \(keep)")) }
    func backUp(typed key: String, reply: @escaping @Sendable (Int) -> Void) { reply(record("backUp \(key)")) }
}

/// The owner at the helper's panels. It authenticates when `authenticates`
/// is set, chooses `folder`, types `typed`, keeps a Keychain copy, and
/// records each step.
private actor Person: BackupPresenter, OwnerAuthenticator {
    static let typed = Array(repeating: "3c3c", count: 16).joined(separator: " ")
    let authenticates: Bool
    let folder: URL?
    private(set) var steps: [String] = []

    init(authenticates: Bool = true, folder: URL? = URL(fileURLWithPath: destination)) {
        (self.authenticates, self.folder) = (authenticates, folder)
    }

    func authenticate(reason: String) -> Bool {
        steps.append("authenticate")
        return authenticates
    }

    func chooseFolder() -> URL? {
        steps.append("folder")
        return folder
    }

    func show(recoveryKey: String) { steps.append("key \(recoveryKey)") }

    func typeRecoveryKey() -> String? {
        steps.append("type")
        return Self.typed
    }

    func keepsDeviceCopy() -> Bool {
        steps.append("keep")
        return true
    }
}

/// Runs `body` with standard output sent to a pipe, and answers what was
/// written there.
private func standardOutput(_ body: () async -> Void) async -> Data {
    let pipe = Pipe()
    fflush(nil)
    let saved = dup(STDOUT_FILENO)
    dup2(pipe.fileHandleForWriting.fileDescriptor, STDOUT_FILENO)
    await body()
    fflush(nil)
    dup2(saved, STDOUT_FILENO)
    close(saved)
    try? pipe.fileHandleForWriting.close()
    return pipe.fileHandleForReading.readDataToEndOfFile()
}

@Test func cur_038_backup_helper() async throws {
    let owner = FakeOwner()
    defer { owner.close() }
    let helper = { (person: Person) in
        let client = XPCClient(client: .authorizationHelper, trust: AdmitAll()) {
            NSXPCConnection(listenerEndpoint: owner.bootstrap.endpoint)
        }
        return BackupHelper(client: client, presenter: person, authenticator: person)
    }
    let output = await standardOutput {
        // Without authentication, or with the folder panel cancelled, the
        // owner process hears nothing.
        let refusing = Person(authenticates: false)
        #expect(await helper(refusing).setUp().rawValue == 2)
        #expect(await helper(refusing).backUp().rawValue == 2)
        #expect(await refusing.steps == ["authenticate", "authenticate"])
        let cancelling = Person(folder: nil)
        #expect(await helper(cancelling).setUp().rawValue == 1)
        #expect(await cancelling.steps == ["authenticate", "folder"])
        #expect(owner.calls.isEmpty)

        // Set-up shows the owner process's key, and sends the typed key and
        // the Keychain answer once each.
        let person = Person()
        #expect(await helper(person).setUp().rawValue == 0)
        #expect(await person.steps == ["authenticate", "folder", "key \(FakeOwner.key)", "type", "keep"])
        #expect(owner.calls == ["hello", "handshake", "setUpBackups \(destination)", "prove \(Person.typed)", "keep true"])

        // Back-up sends the typed key once, and a wrong key exits with 4.
        owner.answer(.wrongKey)
        #expect(await helper(Person()).backUp().rawValue == 4)
        #expect(owner.calls.dropFirst(5) == ["hello", "handshake", "backUp \(Person.typed)"])
    }
    #expect(output.isEmpty)
}
#endif
