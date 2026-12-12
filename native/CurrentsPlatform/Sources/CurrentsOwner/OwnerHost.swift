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
}

/// The owner process's host. It holds the one-owner lock on an Application
/// Support directory, one `LockCoordinator` over one engine, and the
/// `OwnerService` whose clients a lock disconnects first.
public actor OwnerHost {
    public let coordinator: LockCoordinator
    public let service: OwnerService
    /// `owner.lock`, open and locked while the host runs.
    private var lockFile: Int32?
    private var stopping = false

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
        lockFile = file
    }

    /// Makes the dataset's key and creates the dataset.
    public func create(_ location: DatasetLocation) async throws {
        guard lockFile != nil, !stopping else { throw OwnerError.notRunning }
        try await coordinator.create(location)
    }

    /// Loads the dataset's key, after the owner authenticates for `reason`,
    /// and opens the dataset.
    public func unlock(_ location: DatasetLocation, reason: String) async throws {
        guard lockFile != nil, !stopping else { throw OwnerError.notRunning }
        try await coordinator.unlock(location, reason: reason)
    }

    /// Locks the dataset and waits until the engine's close returns, stops
    /// the coordinator's observers and timer, and then releases the owner
    /// lock. A second call returns at once.
    public func shutdown() async {
        guard lockFile != nil else { return }
        stopping = true
        _ = await coordinator.lock(reason: .explicit)
        await coordinator.stop()
        guard let file = lockFile else { return }
        (lockFile, stopping) = (nil, false)
        close(file)
    }
}
