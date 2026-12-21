import CurrentsEngine
import CurrentsTransport
import Foundation
import Synchronization

public enum OwnerError: Error, Equatable, Sendable {
    /// Another owner holds the lock on this Application Support directory.
    case alreadyRunning
    /// The host has not started, or it is shutting down.
    case notRunning
    /// Creating the directory or the lock file failed with this `errno`.
    case system(Int32)
    /// No `owner.json` names a dataset, or the dataset it names has no
    /// active generation.
    case noDataset
    /// `owner.json` names a dataset already, so `create` makes no other.
    case datasetExists
}

/// `owner.json`: the ID of the user's one dataset, and nothing else.
private struct OwnerRecord: Codable {
    var datasetID: UUID

    enum CodingKeys: String, CodingKey {
        case datasetID = "dataset_id"
    }
}

/// The engine calls an `OwnerHost` makes. `EngineActor` is the real one.
public typealias OwnerEngine = BackupEngine & DatasetEngine & SessionEngine

/// The owner process's host. It holds the one-owner lock on an Application
/// Support directory, one `LockCoordinator` over one engine, the
/// `OwnerService` whose clients a lock disconnects first, and one
/// `BackupScheduler` and one `BackupSetup` over the same coordinator,
/// engine and vault. The scheduler ticks and starts its timer after each
/// create and unlock, and a lock stops it.
public actor OwnerHost {
    public let coordinator: LockCoordinator
    public let service: OwnerService
    let scheduler: BackupScheduler
    private let setup: BackupSetup
    /// The setup's owner, which holds the key `setUpBackups` shows and the
    /// key `proveRecoveryKey` types.
    private let setupOwner: HelperOwner
    /// `owner.lock`, open and locked while the host runs.
    private var lockFile: Int32?
    /// The Application Support directory `start` took.
    private var support: URL?
    private var stopping = false
    /// `create` and `unlock` calls that passed the `stopping` check and
    /// have not returned or thrown.
    private var accepted = 0
    /// `shutdown()` calls waiting for `accepted` to reach zero.
    private var drained: [CheckedContinuation<Void, Never>] = []
    /// Tests only: runs in each accepted call after the `stopping` check and
    /// before the coordinator call.
    var afterAccept: (@Sendable () async -> Void)?
    /// Tests only: when set, `unlock` takes this key ID in place of the one
    /// the `CURRENT` marker names, so a fake engine's dataset unlocks.
    var activeKey: UUID?
    /// Whether a `shutdown()` call waits for accepted calls to return.
    var waitsForAccepted: Bool { !drained.isEmpty }

    /// The default `trust` refuses every peer.
    public init(
        vault: any KeyVault,
        engine: any OwnerEngine,
        trust: any PeerTrust = CodeSigningPeerTrust(teamID: nil, identifiers: [:])
    ) {
        let built = Mutex(BackupScheduler?.none)
        service = OwnerService(engine: engine, trust: trust) { disconnect in
            LockCoordinator(vault: vault, engine: engine, willLock: {
                await disconnect()
                await built.withLock { $0 }?.stop()
            })
        }
        coordinator = service.coordinator
        // The timer's owner types no key, so a tick that needs one backs
        // up nothing until the helper calls `backUp(typed:)`.
        let scheduler = BackupScheduler(coordinator: coordinator, engine: engine, vault: vault, owner: HelperOwner())
        let setupOwner = HelperOwner()
        built.withLock { $0 = scheduler }
        (self.scheduler, self.setupOwner) = (scheduler, setupOwner)
        setup = BackupSetup(coordinator: coordinator, engine: engine, vault: vault, owner: setupOwner)
    }

    /// Creates `<applicationSupport>/Currents` at 0700 if it is missing,
    /// opens its `owner.lock` at 0600 and takes an exclusive `flock` on it
    /// without waiting. Throws `alreadyRunning` while another owner, in this
    /// process or another, holds that lock.
    public func start(applicationSupport: URL) throws {
        guard lockFile == nil else { throw OwnerError.alreadyRunning }
        let directory = applicationSupport.appendingPathComponent("Currents")
        guard mkdir(directory.path, 0o700) == 0 || errno == EEXIST else { throw OwnerError.system(errno) }
        let path = directory.appendingPathComponent("owner.lock").path
        let file = open(path, O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0o600)
        guard file >= 0 else { throw OwnerError.system(errno) }
        guard fchmod(file, 0o600) == 0, flock(file, LOCK_EX | LOCK_NB) == 0 else {
            let error = errno
            close(file)
            throw error == EWOULDBLOCK ? OwnerError.alreadyRunning : OwnerError.system(error)
        }
        (lockFile, support) = (file, applicationSupport)
    }

    /// Answers `hello` on `listener`, and runs `create` and `unlock` on this
    /// host for the bootstrap peers `PeerTrust.admitsSetup` admits.
    public func listen(on listener: NSXPCListener) {
        service.serve(self)
        service.listen(on: listener)
    }

    /// Makes the user's one dataset with a new dataset ID, key ID and key,
    /// opens it, and writes its dataset ID to
    /// `<applicationSupport>/Currents/owner.json` at 0600. Throws
    /// `EngineError.alreadyOpen` while a dataset is open or opening, and
    /// `datasetExists` when `owner.json` exists. When the write fails, it
    /// locks the new dataset and throws.
    public func create() async throws {
        let support = try await accept()
        defer { finish() }
        guard await coordinator.openDataset == nil else { throw EngineError.alreadyOpen }
        let record = Self.record(in: support)
        guard !FileManager.default.fileExists(atPath: record.path) else { throw OwnerError.datasetExists }
        let location = DatasetLocation(applicationSupport: support, datasetID: UUID(), keyID: UUID())
        try await coordinator.create(location)
        do {
            try JSONEncoder().encode(OwnerRecord(datasetID: location.datasetID)).write(to: record, options: .withoutOverwriting)
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: record.path)
        } catch {
            _ = await coordinator.lock(reason: .explicit)
            throw error
        }
        await startBackups()
    }

    /// Reads the dataset ID from `owner.json` and the key ID from the
    /// dataset's `CURRENT` marker, loads the key after the owner
    /// authenticates for `reason`, and opens the dataset. Throws
    /// `noDataset` when `owner.json` is missing or names a dataset with no
    /// active generation.
    public func unlock(reason: String) async throws {
        let support = try await accept()
        defer { finish() }
        guard let bytes = try? Data(contentsOf: Self.record(in: support)),
              let record = try? JSONDecoder().decode(OwnerRecord.self, from: bytes),
              let keyID = try activeKey ?? activeKeyID(applicationSupport: support, datasetID: record.datasetID)
        else { throw OwnerError.noDataset }
        let location = DatasetLocation(applicationSupport: support, datasetID: record.datasetID, keyID: keyID)
        try await coordinator.unlock(location, reason: reason)
        await startBackups()
    }

    /// Starts the scheduler's timer, and ticks once without holding up the
    /// caller.
    private func startBackups() async {
        await scheduler.start()
        Task { [scheduler] in await scheduler.tick() }
    }

    /// The open dataset's `ProtectionReport` as JSON, or nil while locked.
    func protection() async -> Data? {
        guard let report = await scheduler.report() else { return nil }
        return try? JSONEncoder().encode(report)
    }

    /// Sets backups up into the folder at the absolute path `destination`,
    /// and answers the key `BackupSetup.start` showed.
    func setUpBackups(destination: String) async -> (key: String?, code: BackupCode) {
        guard destination.hasPrefix("/") else { return (nil, .failed) }
        setupOwner.shown = nil
        let code = await BackupCode { try await setup.start(destination: URL(fileURLWithPath: destination, isDirectory: true)) }
        return (code == .ok ? setupOwner.shown : nil, code)
    }

    /// Runs `BackupSetup.prove()` with `key` as the owner's typed answer.
    func proveRecoveryKey(_ key: String) async -> BackupCode {
        setupOwner.typed = key
        defer { setupOwner.typed = nil }
        return await BackupCode { try await setup.prove() }
    }

    func keepDeviceCopy(_ keep: Bool) async -> BackupCode {
        await BackupCode { try await setup.saveDeviceCopy(consent: keep) }
    }

    func backUp(typed key: String) async -> BackupCode {
        await BackupCode { try await scheduler.backUp(typed: key) }
    }

    /// `owner.json` under `applicationSupport`.
    private static func record(in applicationSupport: URL) -> URL {
        applicationSupport.appendingPathComponent("Currents/owner.json")
    }

    /// Counts a `create` or `unlock` call until its `finish()`, so
    /// `shutdown()` waits for it, and answers the Application Support
    /// directory. Throws `notRunning` before `start` or once shutdown
    /// begins.
    private func accept() async throws -> URL {
        guard lockFile != nil, let support, !stopping else { throw OwnerError.notRunning }
        accepted += 1
        await afterAccept?()
        return support
    }

    /// Ends an accepted call, and resumes the waiting `shutdown()` calls
    /// after the last one.
    private func finish() {
        accepted -= 1
        guard accepted == 0 else { return }
        drained.forEach { $0.resume() }
        drained = []
    }

    /// Waits until every accepted `create` and `unlock` returns, locks the
    /// dataset and waits until the engine's close returns, stops the
    /// coordinator's observers and timer, and then releases the owner lock.
    /// A second call returns at once.
    public func shutdown() async {
        guard lockFile != nil else { return }
        stopping = true
        if accepted > 0 { await withCheckedContinuation { drained.append($0) } }
        _ = await coordinator.lock(reason: .explicit)
        await coordinator.stop()
        guard let file = lockFile else { return }
        (lockFile, stopping) = (nil, false)
        close(file)
    }
}

/// The `BackupOwner` the host gives its scheduler and its setup. It shows
/// and asks the owner nothing: the authorization helper does. It keeps the
/// key the setup shows, and answers `typed` when asked for the key.
final class HelperOwner: BackupOwner {
    private let state = Mutex((shown: String?.none, typed: String?.none))
    var shown: String? {
        get { state.withLock { $0.shown } }
        set { state.withLock { $0.shown = newValue } }
    }
    var typed: String? {
        get { state.withLock { $0.typed } }
        set { state.withLock { $0.typed = newValue } }
    }

    func show(recoveryKey: String) { shown = recoveryKey }
    func warnOfKeyLoss() {}
    func typeRecoveryKey() -> String? { typed }
    func show(_ report: ProtectionReport) {}
    func warnOfWrongKey() {}
    func askToSetUpAgain() {}
}

extension BackupCode {
    /// The code for how `call` ended: a malformed key or a refused restore
    /// check is a wrong key, and a missing setup key or backup asks to set up
    /// again.
    init(_ call: @Sendable () async throws -> Void) async {
        do {
            try await call()
            self = .ok
        } catch BackupSetupError.locked {
            self = .locked
        } catch BackupSetupError.noKey, BackupSetupError.setUpAgain {
            self = .setUpAgain
        } catch KeyVaultError.malformed {
            self = .wrongKey
        } catch let error as EngineError where error == .refused {
            self = .wrongKey
        } catch {
            self = .failed
        }
    }
}
