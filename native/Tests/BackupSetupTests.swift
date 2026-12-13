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
/// `CurrentsStatus_ServiceFailed`.
private let serviceFailed = EngineError.status(4)

/// A step a fake runs before it answers.
private typealias Hook = @Sendable () async -> Void

/// An engine that records each backup's key, passes a restore check only
/// under the latest one unless `failChecks` set an error, and answers each
/// report with `action` and a `current` backup under `currentKeyID` after
/// `duringReport`. `calls` lists its backups and checks in order.
private actor FakeBackups: BackupEngine {
    private(set) var reports = 0
    private(set) var keys: [Data] = []
    private(set) var calls: [String] = []
    var action = ProtectionReport.Action.wait
    private var currentKeyID: UUID?
    private var duringReport: Hook?
    private var checkFailure: EngineError?

    func answer(_ action: ProtectionReport.Action, currentKeyID: UUID? = nil) {
        (self.action, self.currentKeyID) = (action, currentKeyID)
    }

    func duringReport(_ hook: @escaping Hook) { duringReport = hook }
    func failChecks(with error: EngineError) { checkFailure = error }
    func setBackupDestination(_ folder: URL, on session: EngineSession) {}

    func protectionReport(recoveryKeyStored: Bool, on session: EngineSession) async -> ProtectionReport {
        reports += 1
        await duringReport?()
        let current = currentKeyID.map { ProtectionReport.Backup(recoveryKeyID: $0.keyHex) }
        return ProtectionReport(action: action, degraded: ["Overdue"], rollback: nil, current: current)
    }

    // Copy the bytes: `key` shares the handle's memory.
    func backUp(key: Data, on session: EngineSession) {
        keys.append(Data(Array(key)))
        calls.append("backUp")
    }

    func checkRestore(key: Data, on session: EngineSession) throws {
        if let checkFailure {
            calls.append("check failed")
            throw checkFailure
        }
        let passed = key == keys.last
        calls.append(passed ? "check passed" : "check refused")
        guard passed else { throw refused }
    }
}

/// An owner that records what it is shown and asked, and types `typed`
/// after `duringTyping`.
private final class Owner: BackupOwner {
    private let state = Mutex((events: [String](), keys: [String](), typed: String?.none, duringTyping: Hook?.none))
    var events: [String] { state.withLock { $0.events } }
    var keys: [String] { state.withLock { $0.keys } }
    func type(_ text: String?) { state.withLock { $0.typed = text } }
    func duringTyping(_ hook: @escaping Hook) { state.withLock { $0.duringTyping = hook } }

    func show(recoveryKey: String) { state.withLock { $0.events.append("key"); $0.keys.append(recoveryKey) } }
    func warnOfKeyLoss() { state.withLock { $0.events.append("warning") } }

    func typeRecoveryKey() async -> String? {
        let (typed, hook) = state.withLock { $0.events.append("asked"); return ($0.typed, $0.duringTyping) }
        await hook?()
        return typed
    }

    func show(_ report: ProtectionReport) { state.withLock { $0.events.append("report") } }
    func warnOfWrongKey() { state.withLock { $0.events.append("wrong key") } }
    func askToSetUpAgain() { state.withLock { $0.events.append("set up again") } }
}

/// A vault that counts recovery-key loads and answers a synthetic key
/// after `duringLoad`. It holds no other key.
private final class FakeVault: KeyVault {
    private let state = Mutex((loads: 0, duringLoad: Hook?.none))
    var loads: Int { state.withLock { $0.loads } }
    func duringLoad(_ hook: @escaping Hook) { state.withLock { $0.duringLoad = hook } }

    func loadRecoveryKey(keyID: UUID, reason: String) async throws -> DatasetKeyHandle {
        let hook = state.withLock { $0.loads += 1; return $0.duringLoad }
        await hook?()
        return try DatasetKeyHandle(hex: String(repeating: "5a", count: 32))
    }

    func createDatasetKey(keyID: UUID) throws -> DatasetKeyHandle { throw KeyVaultError.malformed }
    func loadDatasetKey(keyID: UUID, reason: String) throws -> DatasetKeyHandle { throw KeyVaultError.malformed }
    func storeRecoveryKeyWithConsent(keyID: UUID, key: borrowing DatasetKeyHandle) {}
    func retireKey(keyID: UUID) {}
}

/// Starts locking `rig` with the engine's close held until
/// `rig.engine.release()`, and returns once the lock has begun.
private func startLock(_ rig: Rig) async {
    await rig.engine.hold()
    Task { await rig.coordinator.lock(reason: .explicit) }
    try? await until { await rig.coordinator.openDataset == nil }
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
    let current = ProtectionReport.Backup(recoveryKeyID: rig.location.keyID.keyHex)
    #expect(report == ProtectionReport(action: .wait, degraded: ["SameDevice"], rollback: nil, current: current))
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

    // `AskForRecoveryKey` prompts, checks the typed key against the latest
    // backup, backs up with it, and leaves the Keychain as it was.
    let items = rig.keychain.items.map(\.secret)
    owner.type(String(repeating: "5a", count: 32))
    await engine.answer(.askForRecoveryKey, currentKeyID: rig.location.keyID)
    await scheduler.tick()
    #expect(owner.events == ["report", "report", "report", "asked"])
    #expect(await engine.calls == ["backUp", "check passed", "backUp"])
    #expect(await engine.keys == Array(repeating: Data(repeating: 0x5a, count: 32), count: 2))
    #expect(Set(rig.keychain.items.map(\.secret)) == Set(items))
    #expect(rig.keychain.reads == 2)
    #expect(await engine.reports == 3)
}

@Test func cur_033_native_lock_race() async throws {
    enum Stage { case report, key }
    for stage in [Stage.report, .key] {
        for action in [ProtectionReport.Action.backUp, .askForRecoveryKey] {
            let rig = try Rig()
            let (engine, vault, owner) = (FakeBackups(), FakeVault(), Owner())
            let scheduler = BackupScheduler(
                coordinator: rig.coordinator, engine: engine, vault: vault, owner: owner, recoveryKeyStored: true
            )
            try await rig.coordinator.create(rig.location)
            owner.type(String(repeating: "3c", count: 32))
            await engine.answer(action, currentKeyID: rig.location.keyID)
            // A lock starts while the engine answers the report, or while
            // the vault loads the key or the owner types it.
            let lock: Hook = { await startLock(rig) }
            switch stage {
            case .report: await engine.duringReport(lock)
            case .key: vault.duringLoad(lock); owner.duringTyping(lock)
            }
            await scheduler.tick()

            // The tick loads or asks for the key only if the lock started
            // after the report, and it backs up nothing.
            let reachedKey = stage == .key
            #expect(vault.loads == (reachedKey && action == .backUp ? 1 : 0))
            #expect(owner.events == (reachedKey && action == .askForRecoveryKey ? ["report", "asked"] : ["report"]))
            #expect(await engine.keys.isEmpty)
            await rig.engine.release()
            try await until { await !rig.coordinator.holdsKey }
        }
    }
}

@Test func cur_033_native_typed_key_check() async throws {
    let rig = try Rig()
    let (engine, owner) = (FakeBackups(), Owner())
    let setup = BackupSetup(coordinator: rig.coordinator, engine: engine, vault: FakeVault(), owner: owner)
    let scheduler = BackupScheduler(
        coordinator: rig.coordinator, engine: engine, vault: FakeVault(), owner: owner, recoveryKeyStored: false
    )
    try await rig.coordinator.create(rig.location)
    try await setup.start(destination: rig.home)
    let shown = try #require(owner.keys.first)
    await engine.answer(.askForRecoveryKey, currentKeyID: rig.location.keyID)

    // A typo fails the restore check, backs up nothing and tells the owner.
    owner.type(typo(shown))
    await scheduler.tick()
    #expect(await engine.calls == ["backUp", "check refused"])
    #expect(owner.events == ["key", "warning", "report", "asked", "wrong key"])

    // The next tick asks again, and the shown key passes and backs up.
    owner.type(shown)
    await scheduler.tick()
    #expect(await engine.calls == ["backUp", "check refused", "check passed", "backUp"])
    #expect(owner.events == ["key", "warning", "report", "asked", "wrong key", "report", "asked"])
    let keys = await engine.keys
    #expect(keys.count == 2 && keys[1] == keys[0])
}

@Test func cur_033_native_restore_failure() async throws {
    // A refused check means the key did not open the latest backup; any
    // other failure means the backup itself is missing or damaged.
    for (failure, notice) in [(refused, "wrong key"), (serviceFailed, "set up again")] {
        let rig = try Rig()
        let (engine, owner) = (FakeBackups(), Owner())
        let scheduler = BackupScheduler(
            coordinator: rig.coordinator, engine: engine, vault: FakeVault(), owner: owner, recoveryKeyStored: false
        )
        try await rig.coordinator.create(rig.location)
        owner.type(String(repeating: "3c", count: 32))
        await engine.answer(.askForRecoveryKey, currentKeyID: rig.location.keyID)
        await engine.failChecks(with: failure)
        await scheduler.tick()
        #expect(owner.events == ["report", "asked", notice])
        #expect(await engine.calls == ["check failed"])
        #expect(await engine.keys.isEmpty)
    }
}

@Test func cur_033_native_typed_key_setup_again() async throws {
    // After a restore the active instance has no backup; after a key
    // rotation its latest backup names the old key ID.
    for currentKeyID in [UUID?.none, UUID()] {
        let rig = try Rig()
        let (engine, owner) = (FakeBackups(), Owner())
        let scheduler = BackupScheduler(
            coordinator: rig.coordinator, engine: engine, vault: FakeVault(), owner: owner, recoveryKeyStored: false
        )
        try await rig.coordinator.create(rig.location)
        owner.type(String(repeating: "3c", count: 32))
        await engine.answer(.askForRecoveryKey, currentKeyID: currentKeyID)
        await scheduler.tick()
        #expect(owner.events == ["report", "set up again"])
        #expect(await engine.calls.isEmpty)
    }
}
#endif
