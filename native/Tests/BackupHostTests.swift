#if os(macOS)
@testable import CurrentsEngine
@testable import CurrentsOwner
import CurrentsTransport
import Foundation
import Synchronization
import Testing

// CUR-038: the owner runs backups, and answers the authorization helper's
// backup calls. A fake engine and an in-memory Keychain stand in for the real
// ones. All data is synthetic.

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
#endif
