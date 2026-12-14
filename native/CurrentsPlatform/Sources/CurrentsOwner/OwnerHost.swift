import CurrentsEngine
import CurrentsTransport
import Foundation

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

/// The owner process's host. It holds the one-owner lock on an Application
/// Support directory, one `LockCoordinator` over one engine, and the
/// `OwnerService` whose clients a lock disconnects first.
public actor OwnerHost {
    public let coordinator: LockCoordinator
    public let service: OwnerService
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
        engine: any DatasetEngine & SessionEngine,
        trust: any PeerTrust = CodeSigningPeerTrust(teamID: nil, identifiers: [:])
    ) {
        service = OwnerService(engine: engine, trust: trust) {
            LockCoordinator(vault: vault, engine: engine, willLock: $0)
        }
        coordinator = service.coordinator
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
