import AppKit
import CurrentsFFI
import Foundation

/// The engine calls a `LockCoordinator` makes. `EngineActor` is the real
/// one.
public protocol DatasetEngine: Actor {
    /// Opens a dataset. The engine must not keep `key` past the call.
    func open(request: Data, key: Data) async throws
    func bind(_ session: HostSession) async throws -> EngineSession
    func maintain(_ request: Data, on session: EngineSession) async -> EngineAnswer
    /// Asks the open dataset to stop admission and cancel a running replay
    /// check, without waiting for a running call.
    nonisolated func beginLock()
    /// Closes the open dataset and returns after its close finishes.
    func close() async
}

extension EngineActor: DatasetEngine {}

/// What the host knows when its timer fires, on a monotonic clock.
public struct ScheduleInputs: Sendable {
    public var unlocked: Bool
    /// Time since the last client request.
    public var idle: Duration
    /// Time since the last completed replay check; nil when none is recorded.
    public var sinceReplayCheck: Duration?
    public var replayCheckRunning: Bool
}

public enum HostAction: Equatable, Sendable {
    case wait, lock, startReplayCheck
}

/// The Rust `HostSchedule`, through `currents_host_schedule_v1`.
public enum HostSchedule {
    public static func next(_ inputs: ScheduleInputs) -> HostAction {
        func ms(_ duration: Duration) -> UInt64 {
            let (seconds, attoseconds) = duration.components
            return seconds < 0 ? 0 : UInt64(seconds) * 1000 + UInt64(attoseconds / 1_000_000_000_000_000)
        }
        let answer = currents_host_schedule_v1(
            inputs.unlocked, ms(inputs.idle), inputs.sinceReplayCheck != nil,
            inputs.sinceReplayCheck.map(ms) ?? 0, inputs.replayCheckRunning
        )
        if answer == CurrentsScheduleAction_Wait.rawValue { return .wait }
        if answer == CurrentsScheduleAction_StartReplayCheck.rawValue { return .startReplayCheck }
        return .lock
    }
}

public enum LockReason: Equatable, Sendable {
    case sessionLocked, explicit, inactivity
}

public enum LockState: Equatable, Sendable {
    /// The engine's close returned and the host holds no key.
    case fullyLocked
}

/// The dataset a `LockCoordinator` opens: its private root, ID and key ID.
public struct DatasetLocation: Equatable, Sendable {
    public var applicationSupport: URL
    public var datasetID: UUID
    public var keyID: UUID

    public init(applicationSupport: URL, datasetID: UUID, keyID: UUID) {
        (self.applicationSupport, self.datasetID, self.keyID) = (applicationSupport, datasetID, keyID)
    }
}

/// Opens one dataset with a key from a `KeyVault` and keeps the key's
/// handle while it is open. It locks on OS session lock, on an explicit lock
/// and when `HostSchedule` answers `lock`, and a lock drops the handle.
public actor LockCoordinator {
    private let vault: any KeyVault
    private let engine: any DatasetEngine
    private let schedule: @Sendable (ScheduleInputs) -> HostAction
    private let now: @Sendable () -> ContinuousClock.Instant
    private let willLock: @Sendable () async -> Void
    private var key: DatasetKeyHandle?
    private var location: DatasetLocation?
    private var session: EngineSession?
    private var sessionBound: ContinuousClock.Instant?
    private var opening: Task<Void, any Error>?
    private var locking: Task<LockState, Never>?
    private var lastRequest: ContinuousClock.Instant
    private var lastReplayCheck: ContinuousClock.Instant?
    private var replayCheckRunning = false
    private var observers: [(NotificationCenter, any NSObjectProtocol)] = []
    private var timer: Task<Void, Never>?

    public init(
        vault: any KeyVault,
        engine: any DatasetEngine,
        schedule: @escaping @Sendable (ScheduleInputs) -> HostAction = HostSchedule.next,
        now: @escaping @Sendable () -> ContinuousClock.Instant = { .now },
        willLock: @escaping @Sendable () async -> Void = {}
    ) {
        (self.vault, self.engine, self.schedule, self.now, self.willLock) = (vault, engine, schedule, now, willLock)
        lastRequest = now()
    }

    var holdsKey: Bool { key != nil }

    /// How long the host keeps its own session before `tick` binds a new
    /// one. A session's capability expires an hour after its bind, so the
    /// session the coordinator hands out always has half an hour left.
    static let sessionRenewal: Duration = .seconds(30 * 60)

    /// The host's session and the open dataset's location, or nil while
    /// locked or locking.
    public var openDataset: (session: EngineSession, location: DatasetLocation)? {
        guard locking == nil, let session, let location else { return nil }
        return (session, location)
    }

    /// Locks on each of `notifications`, by default screen lock and a switch
    /// to another user session, and asks the schedule every 15 seconds.
    public func start(observing notifications: [(NotificationCenter, Notification.Name)] = [
        (DistributedNotificationCenter.default(), Notification.Name("com.apple.screenIsLocked")),
        (NSWorkspace.shared.notificationCenter, NSWorkspace.sessionDidResignActiveNotification)
    ]) {
        stop()
        observers = notifications.map { center, name in
            (center, center.addObserver(forName: name, object: nil, queue: nil) { [weak self] _ in
                Task { await self?.lock(reason: .sessionLocked) }
            })
        }
        timer = Task { [weak self] in
            while (try? await Task.sleep(for: .seconds(15))) != nil, let self { await self.tick() }
        }
    }

    public func stop() {
        for (center, observer) in observers { center.removeObserver(observer) }
        observers = []
        timer?.cancel()
    }

    /// Makes the dataset's key and creates the dataset.
    public func create(_ location: DatasetLocation) async throws {
        try await open(location, reason: nil)
    }

    /// Loads the dataset's key, after the owner authenticates for `reason`,
    /// and opens the dataset.
    public func unlock(_ location: DatasetLocation, reason: String) async throws {
        try await open(location, reason: reason)
    }

    /// Restarts the idle time.
    public func clientRequested() {
        lastRequest = now()
    }

    /// Awaits `willLock`, begins the engine's lock, which cancels a running
    /// replay check, closes the engine, waits for the close, drops the key
    /// handle and returns `fullyLocked`. A lock during another returns when
    /// that one does, and a lock during an open closes the dataset once it
    /// opens.
    public func lock(reason: LockReason) async -> LockState {
        if let opening { _ = try? await opening.value }
        if let locking { return await locking.value }
        guard key != nil else { return .fullyLocked }
        let task = Task {
            (session, location) = (nil, nil)
            await willLock()
            engine.beginLock()
            await engine.close()
            key = nil
            return LockState.fullyLocked
        }
        locking = task
        defer { locking = nil }
        return await task.value
    }

    /// Asks the schedule once and acts on its answer.
    func tick() async {
        let now = now()
        let inputs = ScheduleInputs(
            unlocked: key != nil && locking == nil, idle: now - lastRequest,
            sinceReplayCheck: lastReplayCheck.map { now - $0 }, replayCheckRunning: replayCheckRunning
        )
        switch schedule(inputs) {
        case .wait: await renewSession(now)
        case .lock: _ = await lock(reason: .inactivity)
        case .startReplayCheck:
            await renewSession(now)
            await replayCheck()
        }
    }

    /// Binds a new host session once the open one is `sessionRenewal` old.
    /// It leaves the old session bound, so a call already running on it
    /// finishes, and its capability expires on its own.
    private func renewSession(_ now: ContinuousClock.Instant) async {
        guard key != nil, locking == nil, let old = session, let bound = sessionBound,
              now - bound >= Self.sessionRenewal,
              let renewed = try? await engine.bind(HostSession(client: UUID(), session: UUID(), grant: UUID(), scope: .owner)),
              session == old
        else { return }
        (session, sessionBound) = (renewed, now)
    }

    /// Sends `Rebuild` without a key, and records the check's time when the
    /// engine answers `Rebuilt`.
    private func replayCheck() async {
        guard !replayCheckRunning, locking == nil, let session, let location,
              let request = try? JSONSerialization.data(withJSONObject: [
                  "kind": "Rebuild", "value": ["dataset_id": location.datasetID.uuidString.lowercased()]
              ])
        else { return }
        replayCheckRunning = true
        defer { replayCheckRunning = false }
        guard case .response(let bytes) = await engine.maintain(request, on: session),
              let envelope = try? JSONSerialization.jsonObject(with: bytes) as? [String: Any],
              envelope["kind"] as? String == "Rebuilt"
        else { return }
        lastReplayCheck = now()
    }

    /// Loads the key when `reason` is given and creates it otherwise, opens
    /// the dataset, and binds the host's own session.
    private func open(_ location: DatasetLocation, reason: String?) async throws {
        if let locking { _ = await locking.value }
        guard key == nil, opening == nil else { throw EngineError.alreadyOpen }
        let task = Task {
            let key = if let reason {
                try await vault.loadDatasetKey(keyID: location.keyID, reason: reason)
            } else {
                try await vault.createDatasetKey(keyID: location.keyID)
            }
            try await key.open(request: JSONSerialization.data(withJSONObject: [
                "application_support": location.applicationSupport.path,
                "dataset_id": location.datasetID.uuidString.lowercased(),
                "key_id": location.keyID.keyHex,
                "mode": reason == nil ? "Create" : "Open"
            ]), on: engine)
            do {
                session = try await engine.bind(HostSession(client: UUID(), session: UUID(), grant: UUID(), scope: .owner))
                sessionBound = now()
            } catch {
                await engine.close()
                throw error
            }
            self.key = consume key
            (self.location, lastRequest) = (location, now())
        }
        opening = task
        defer { opening = nil }
        try await task.value
    }
}
