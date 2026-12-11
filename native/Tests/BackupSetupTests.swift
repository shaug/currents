#if os(macOS)
@testable import CurrentsEngine
import Foundation
import Synchronization
import Testing

// CUR-033: backup setup and the backup schedule on the owner host, with the
// in-memory Keychain of KeyCustodyTests. All data is synthetic.

private let reason = "Open the synthetic dataset"
/// `CurrentsStatus_Refused`.
private let refused = EngineError.status(3)

/// An engine that records each backup's key, passes a restore check only
/// under the latest one, and answers each report with `action`.
private actor FakeBackups: BackupEngine {
    private(set) var reports = 0
    private(set) var keys: [Data] = []
    var action = ProtectionReport.Action.wait

    func answer(_ action: ProtectionReport.Action) { self.action = action }
    func setBackupDestination(_ folder: URL, on session: EngineSession) {}

    func protectionReport(recoveryKeyStored: Bool, on session: EngineSession) -> ProtectionReport {
        reports += 1
        return ProtectionReport(action: action, degraded: ["Overdue"], rollback: nil)
    }

    // Copy the bytes: `key` shares the handle's memory.
    func backUp(key: Data, on session: EngineSession) { keys.append(Data(Array(key))) }

    func checkRestore(key: Data, on session: EngineSession) throws {
        guard key == keys.last else { throw refused }
    }
}

/// An owner that records what it is shown and asked, and types `typed`.
private final class Owner: BackupOwner {
    private let state = Mutex((events: [String](), keys: [String](), typed: String?.none))
    var events: [String] { state.withLock { $0.events } }
    var keys: [String] { state.withLock { $0.keys } }
    func type(_ text: String?) { state.withLock { $0.typed = text } }

    func show(recoveryKey: String) { state.withLock { $0.events.append("key"); $0.keys.append(recoveryKey) } }
    func warnOfKeyLoss() { state.withLock { $0.events.append("warning") } }
    func typeRecoveryKey() -> String? { state.withLock { $0.events.append("asked"); return $0.typed } }
    func show(_ report: ProtectionReport) { state.withLock { $0.events.append("report") } }
}

/// `hex` with its first digit changed.
private func typo(_ hex: String) -> String { (hex.first == "0" ? "1" : "0") + hex.dropFirst() }

@Test func cur_033_native_setup() async throws {
    let engine = EngineActor()
    let rig = try Rig(engine: engine)
    let owner = Owner()
    let setup = BackupSetup(
        coordinator: rig.coordinator, engine: engine, vault: KeychainKeyVault(keychain: rig.keychain), owner: owner
    )
    let backups = rig.home.appendingPathComponent("Backups")
    try FileManager.default.createDirectory(at: backups, withIntermediateDirectories: true)
    await #expect(throws: BackupSetupError.locked) { try await setup.start(destination: backups) }
    await #expect(throws: BackupSetupError.noKey) { try await setup.prove() }
    try await rig.coordinator.create(rig.location)

    // The engine backs up under the key shown once, as 16 groups of four
    // hex digits, and the check refuses a key one digit off.
    try await setup.start(destination: backups)
    let shown = try #require(owner.keys.first)
    #expect(shown.split(separator: " ").map(\.count) == Array(repeating: 4, count: 16))
    #expect(try FileManager.default.contentsOfDirectory(atPath: backups.path).count == 1)
    owner.type(typo(shown))
    await #expect(throws: refused) { try await setup.prove() }
    #expect(await !setup.complete)
    owner.type(shown)
    try await setup.prove()
    #expect(await setup.complete)
    #expect(owner.events == ["key", "warning", "asked", "asked"])
    #expect(owner.keys.count == 1)
    let session = try #require(await rig.coordinator.openDataset?.session)
    let report = try await engine.protectionReport(recoveryKeyStored: false, on: session)
    #expect(report == ProtectionReport(action: .wait, degraded: ["SameDevice"], rollback: nil))
    _ = await rig.coordinator.lock(reason: .explicit)

    // The key, raw or in hex, is in neither the defaults, the arguments,
    // the environment nor any file under the test's home.
    let hex = shown.replacingOccurrences(of: " ", with: "")
    let secret = Data(stride(from: 0, to: 64, by: 2).map {
        UInt8(hex.dropFirst($0).prefix(2), radix: 16)!
    })
    let places = try rig.places()
    #expect(places.count > 3)
    for needle in [secret, Data(hex.utf8), Data(shown.utf8)] {
        #expect(places.allSatisfy { $0.range(of: needle) == nil })
    }
}

@Test func cur_033_native_consent() async throws {
    for consent in [false, true] {
        let rig = try Rig()
        let (engine, owner, keychain) = (FakeBackups(), Owner(), MemoryKeychain())
        let setup = BackupSetup(
            coordinator: rig.coordinator, engine: engine, vault: KeychainKeyVault(keychain: keychain), owner: owner
        )
        try await rig.coordinator.create(rig.location)
        try await setup.start(destination: rig.home)
        await #expect(throws: BackupSetupError.noKey) { try await setup.saveDeviceCopy(consent: consent) }
        owner.type(owner.keys.first)
        try await setup.prove()
        try await setup.saveDeviceCopy(consent: consent)
        await #expect(throws: BackupSetupError.noKey) { try await setup.saveDeviceCopy(consent: consent) }

        let keys = await engine.keys
        #expect(keychain.items.map(\.secret) == (consent ? keys : []))
        #expect(keychain.names == (consent ? [KeychainKeyVault.services.recovery + rig.location.keyID.keyHex] : []))
    }
}

@Test func cur_033_native_schedule() async throws {
    let rig = try Rig()
    let (engine, owner) = (FakeBackups(), Owner())
    let vault = KeychainKeyVault(keychain: rig.keychain)
    let scheduler = BackupScheduler(
        coordinator: rig.coordinator, engine: engine, vault: vault, owner: owner, recoveryKeyStored: true
    )
    // Locked, before the first open and after a lock: nothing is asked or
    // loaded, even with a backup due.
    await engine.answer(.backUp)
    await scheduler.tick()
    try await rig.coordinator.create(rig.location)
    _ = await rig.coordinator.lock(reason: .explicit)
    await scheduler.tick()
    #expect(await engine.reports == 0)
    #expect(rig.keychain.reads == 0)

    // `BackUp` loads the stored key once and backs up once with it.
    let stored = try DatasetKeyHandle(hex: String(repeating: "5a", count: 32))
    try await vault.storeRecoveryKeyWithConsent(keyID: rig.location.keyID, key: stored)
    try await rig.coordinator.unlock(rig.location, reason: reason)
    await scheduler.tick()
    #expect(rig.keychain.reads == 2)
    #expect(await engine.keys == [Data(repeating: 0x5a, count: 32)])

    // `Wait` loads and backs up nothing.
    await engine.answer(.wait)
    await scheduler.tick()
    #expect(rig.keychain.reads == 2)
    #expect(await engine.keys.count == 1)

    // `AskForRecoveryKey` prompts, backs up with the typed key, and leaves
    // the Keychain as it was.
    let items = rig.keychain.items.map(\.secret)
    let typed = String(repeating: "3c", count: 32)
    owner.type(typed)
    await engine.answer(.askForRecoveryKey)
    await scheduler.tick()
    #expect(owner.events == ["report", "report", "report", "asked"])
    #expect(await engine.keys.last == Data(repeating: 0x3c, count: 32))
    #expect(Set(rig.keychain.items.map(\.secret)) == Set(items))
    #expect(rig.keychain.reads == 2)
    #expect(await engine.reports == 3)
}
#endif
