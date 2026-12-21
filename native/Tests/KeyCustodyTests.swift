#if os(macOS)
@testable import CurrentsEngine
import Foundation
import Security
import Synchronization
import Testing

// CUR-032: the owner host's key custody and locking, against an in-memory
// Keychain and a fake engine or the Rust engine. All data is synthetic.

private let dataset = UUID(uuidString: "00000000-0000-0000-0000-000003200001")!
private let rebuilt = EngineAnswer.response(Data(#"{"kind":"Rebuilt","value":{}}"#.utf8))
private let reason = "Open the synthetic dataset"

/// A Keychain in memory that records each item's protection, counts reads,
/// and can deny every read with one status. BackupSetupTests uses it too.
final class MemoryKeychain: KeychainAdapter {
    private let state = Mutex((items: [String: (Data, KeyProtection)](), reads: 0, denial: OSStatus?.none))

    var items: [(secret: Data, protection: KeyProtection)] { state.withLock { Array($0.items.values) } }
    var reads: Int { state.withLock { $0.reads } }
    var names: [String] { state.withLock { Array($0.items.keys) } }
    func deny(_ status: OSStatus) { state.withLock { $0.denial = status } }
    func allow() { state.withLock { $0.denial = nil } }

    func add(_ secret: Data, service: String, account: String, protection: KeyProtection) throws {
        // Copy the bytes: `secret` shares the handle's memory.
        let item = (Data(Array(secret)), protection)
        try state.withLock { state in
            guard state.items[service + account] == nil else { throw KeyVaultError.keychain(errSecDuplicateItem) }
            state.items[service + account] = item
        }
    }

    func read(service: String, account: String, reason: String) throws -> Data {
        try state.withLock { state in
            state.reads += 1
            if let denial = state.denial { throw KeyVaultError.keychain(denial) }
            guard let (secret, _) = state.items[service + account] else {
                throw KeyVaultError.keychain(errSecItemNotFound)
            }
            return secret
        }
    }

    func contains(service: String, account: String) -> Bool {
        state.withLock { $0.items[service + account] != nil }
    }

    func delete(service: String, account: String) throws {
        state.withLock { _ = $0.items.removeValue(forKey: service + account) }
    }
}

/// An engine whose backups a test of the host's other duties never reaches:
/// it refuses the protection report, so a tick does nothing.
protocol NoBackups: BackupEngine {}

extension NoBackups {
    func setBackupDestination(_ folder: URL, on session: EngineSession) {}
    func protectionReport(recoveryKeyStored: Bool, on session: EngineSession) throws -> ProtectionReport {
        throw EngineError.refused
    }
    func backUp(key: Data, on session: EngineSession) {}
    func checkRestore(key: Data, on session: EngineSession) {}
}

/// An engine that counts opens and closes, records each maintenance
/// request, and can hold its close until `release()`. Its sessions answer
/// `locked`.
actor FakeEngine: DatasetEngine, SessionEngine, NoBackups {
    private(set) var opens = 0
    private(set) var closes = 0
    /// Closes that have returned.
    private(set) var closed = 0
    private(set) var maintained: [Data] = []
    private var answer = rebuilt
    private var holding = false
    private var held: CheckedContinuation<Void, Never>?

    func open(request: Data, key: Data) {
        #expect(key.count == 32)
        opens += 1
    }

    func bind(_ session: HostSession) -> EngineSession { EngineSession(handle: 1) }
    func revoke(_ session: EngineSession) {}
    func send(_ request: Data, on session: EngineSession) -> EngineAnswer { .locked }
    func pendingApproval(_ lookup: Data, on session: EngineSession) -> Data? { nil }
    func approve(_ approval: Data, on session: EngineSession) -> Bool { false }

    func maintain(_ request: Data, on session: EngineSession) -> EngineAnswer {
        maintained.append(request)
        return answer
    }

    nonisolated func beginLock() {}

    func close() async {
        closes += 1
        if holding { await withCheckedContinuation { held = $0 } }
        closed += 1
    }

    func answer(with answer: EngineAnswer) { self.answer = answer }
    func hold() { holding = true }

    func release() {
        holding = false
        held?.resume()
    }
}

/// A clock the test moves by hand, and a schedule answer that replaces
/// `HostSchedule.next` while set.
final class Controls: Sendable {
    private let start = ContinuousClock.now
    private let state = Mutex((offset: Duration.zero, action: HostAction?.none))
    var now: ContinuousClock.Instant { start + state.withLock { $0.offset } }
    func advance(_ by: Duration) { state.withLock { $0.offset += by } }
    func override(_ action: HostAction?) { state.withLock { $0.action = action } }
    func answer(_ inputs: ScheduleInputs) -> HostAction { state.withLock { $0.action } ?? HostSchedule.next(inputs) }
}

/// A coordinator over a `MemoryKeychain` and a `FakeEngine`, for a dataset
/// under a temporary `Library/Application Support`.
final class Rig: Sendable {
    let keychain = MemoryKeychain()
    let engine = FakeEngine()
    let controls = Controls()
    let home = FileManager.default.temporaryDirectory.appendingPathComponent("currents-keys-\(UUID().uuidString)")
    let coordinator: LockCoordinator
    let location: DatasetLocation

    init(engine real: EngineActor? = nil) throws {
        let support = home.appendingPathComponent("Library/Application Support")
        try FileManager.default.createDirectory(at: support, withIntermediateDirectories: true)
        location = DatasetLocation(applicationSupport: support, datasetID: dataset, keyID: UUID())
        let controls = controls
        coordinator = LockCoordinator(
            vault: KeychainKeyVault(keychain: keychain), engine: real ?? engine,
            schedule: { controls.answer($0) }, now: { controls.now }
        )
    }

    deinit { try? FileManager.default.removeItem(at: home) }

    /// The defaults, the arguments and the environment, then each file
    /// under the home: the places no key may be.
    func places() throws -> [Data] {
        let process = ProcessInfo.processInfo
        let files = try FileManager.default.subpathsOfDirectory(atPath: home.path)
            .map { home.appendingPathComponent($0) }
            .filter { (try? $0.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true }
        return try [
            PropertyListSerialization.data(
                fromPropertyList: UserDefaults.standard.dictionaryRepresentation(), format: .binary, options: 0
            ),
            Data((process.arguments + process.environment.map { "\($0)=\($1)" }).joined(separator: "\n").utf8)
        ] + files.map { try Data(contentsOf: $0) }
    }
}

/// Waits up to five seconds for `condition`. OwnerServiceTests uses it too.
func until(_ condition: () async -> Bool) async throws {
    var tries = 0
    while await !condition(), tries < 500 { try await Task.sleep(for: .milliseconds(10)); tries += 1 }
    #expect(await condition())
}

@Test func cur_032_native_create() async throws {
    let rig = try Rig(engine: EngineActor())
    try await rig.coordinator.create(rig.location)
    let vault = KeychainKeyVault(keychain: rig.keychain)
    _ = try await vault.createDatasetKey(keyID: UUID())
    #expect(await rig.coordinator.lock(reason: .explicit) == .fullyLocked)

    let items = rig.keychain.items
    #expect(items.count == 2)
    #expect(Set(items.map(\.secret)).count == 2)
    for item in items {
        #expect(item.secret.count == 32)
        #expect(item.protection.accessible == kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String)
        #expect(item.protection.flags == .userPresence)
    }

    // Neither key, raw or in hex, is in the defaults, the arguments, the
    // environment or any file under the dataset's home.
    let places = try rig.places()
    #expect(places.count > 2)
    for secret in items.map(\.secret) {
        let hex = Data(secret.map { String(format: "%02x", $0) }.joined().utf8)
        #expect(places.allSatisfy { $0.range(of: secret) == nil && $0.range(of: hex) == nil })
    }
}

@Test func cur_032_native_denied() async throws {
    let rig = try Rig()
    try await rig.coordinator.create(rig.location)
    _ = await rig.coordinator.lock(reason: .explicit)
    // The right key bytes, in a file beside the dataset.
    let secret = try #require(rig.keychain.items.first?.secret)
    try secret.write(to: rig.location.applicationSupport.appendingPathComponent("dataset.key"))

    for status in [errSecUserCanceled, errSecAuthFailed, errSecItemNotFound] {
        rig.keychain.deny(status)
        await #expect(throws: KeyVaultError.keychain(status)) {
            try await rig.coordinator.unlock(rig.location, reason: reason)
        }
    }
    #expect(rig.keychain.reads == 3)
    #expect(await rig.engine.opens == 1)
    #expect(await !rig.coordinator.holdsKey)
}

@Test func cur_032_native_lock_reasons() async throws {
    let rig = try Rig()
    let center = NotificationCenter()
    let screenLocked = Notification.Name("com.apple.screenIsLocked")
    await rig.coordinator.start(observing: [(center, screenLocked)])

    // Screen lock: the handle stays until the close returns.
    try await rig.coordinator.create(rig.location)
    await rig.engine.hold()
    center.post(name: screenLocked, object: nil)
    try await until { await rig.engine.closes == 1 }
    #expect(await rig.coordinator.holdsKey)
    await rig.engine.release()
    try await until { await !rig.coordinator.holdsKey }

    // An explicit lock, and a second lock during it. Each records how many
    // closes had returned when it returned.
    try await rig.coordinator.unlock(rig.location, reason: reason)
    await rig.engine.hold()
    let first = Task { (await rig.coordinator.lock(reason: .explicit), await rig.engine.closed) }
    try await until { await rig.engine.closes == 2 }
    let second = Task { (await rig.coordinator.lock(reason: .explicit), await rig.engine.closed) }
    try await Task.sleep(for: .milliseconds(100))
    await rig.engine.release()
    #expect(await first.value == (.fullyLocked, 2))
    #expect(await second.value == (.fullyLocked, 2))

    // Fifteen idle minutes: `HostSchedule` answers `Lock`.
    try await rig.coordinator.unlock(rig.location, reason: reason)
    rig.controls.advance(.seconds(15 * 60))
    await rig.engine.hold()
    let ticking = Task { await rig.coordinator.tick(); return await rig.engine.closed }
    try await until { await rig.engine.closes == 3 }
    #expect(await rig.coordinator.holdsKey)
    await rig.engine.release()
    #expect(await ticking.value == 3)
    #expect(await !rig.coordinator.holdsKey)
    #expect(await rig.engine.closes == 3)
    await rig.coordinator.stop()
}

@Test func cur_032_native_lock_drops_key() async throws {
    let rig = try Rig()
    try await rig.coordinator.create(rig.location)
    for reads in 1...2 {
        #expect(await rig.coordinator.lock(reason: .explicit) == .fullyLocked)
        #expect(await !rig.coordinator.holdsKey)
        try await rig.coordinator.unlock(rig.location, reason: reason)
        #expect(await rig.coordinator.holdsKey)
        #expect(rig.keychain.reads == reads)
    }
    #expect(await rig.engine.opens == 3)
}

@Test func cur_032_native_scheduler() async throws {
    let rig = try Rig()
    // Locked: even a schedule that answers `StartReplayCheck` loads no key
    // and sends nothing.
    rig.controls.override(.startReplayCheck)
    await rig.coordinator.tick()
    try await rig.coordinator.create(rig.location)
    _ = await rig.coordinator.lock(reason: .explicit)
    await rig.coordinator.tick()
    #expect(rig.keychain.reads == 0)
    #expect(await rig.engine.maintained.isEmpty)

    // Unlocked, a minute idle and no check recorded: `HostSchedule` answers
    // `StartReplayCheck`. An `Error` answer records nothing, so the check
    // stays due; `Rebuilt` records it.
    rig.controls.override(nil)
    try await rig.coordinator.unlock(rig.location, reason: reason)
    rig.controls.advance(.seconds(60))
    await rig.engine.answer(with: .response(Data(#"{"kind":"Error","value":{}}"#.utf8)))
    await rig.coordinator.tick()
    await rig.coordinator.tick()
    #expect(await rig.engine.maintained.count == 2)
    await rig.engine.answer(with: rebuilt)
    await rig.coordinator.tick()
    await rig.coordinator.tick()
    let maintained = await rig.engine.maintained
    #expect(maintained.count == 3)
    let rebuild = try JSONSerialization.jsonObject(with: maintained[0]) as? NSDictionary
    #expect(rebuild == ["kind": "Rebuild", "value": ["dataset_id": dataset.uuidString.lowercased()]])
    #expect(rig.keychain.reads == 1)
}

@Test func cur_032_native_lock_cancels_check() async throws {
    let probe = Probe()
    let rig = try Rig(engine: EngineActor(hooks: probe.hooks))
    try await rig.coordinator.create(rig.location)
    let maintains = { probe.calls.filter { $0 == .init(call: .maintain, phase: .before) }.count }
    let kind = { (bytes: Data) in (try? JSONSerialization.jsonObject(with: bytes) as? NSDictionary)?["kind"] as? String }

    // A minute idle starts the check. The hook holds its `maintain` before
    // it reaches Rust, and a lock begins while it is held.
    rig.controls.advance(.seconds(60))
    probe.hold(.maintain, .before)
    let checking = Task { await rig.coordinator.tick() }
    await probe.untilHeld()
    let locking = Task { await rig.coordinator.lock(reason: .explicit) }
    try await until { probe.calls.contains(.init(call: .beginLock, phase: .after)) }
    #expect(!probe.calls.contains(.init(call: .maintain, phase: .after)))
    probe.resume()
    #expect(await locking.value == .fullyLocked)
    await checking.value
    #expect(probe.answers.map(kind) == ["Error"])

    // The check stays due: after an unlock and a minute idle, the next tick
    // sends `Rebuild` again.
    try await rig.coordinator.unlock(rig.location, reason: reason)
    rig.controls.advance(.seconds(60))
    await rig.coordinator.tick()
    #expect(maintains() == 2)
    #expect(probe.answers.map(kind) == ["Error", "Rebuilt"])
    #expect(await rig.coordinator.lock(reason: .explicit) == .fullyLocked)
}
#endif
