import CurrentsFFI
import Foundation

/// The engine's judgment of a dataset's backups (C13): what the host does
/// next, why protection is degraded and, after a restore, the rollback.
public struct ProtectionReport: Decodable, Equatable, Sendable {
    public enum Action: String, Decodable, Sendable {
        case wait = "Wait", backUp = "BackUp", askForRecoveryKey = "AskForRecoveryKey"
    }

    /// A restored instance whose history ends before a recorded backup's.
    public struct Rollback: Decodable, Equatable, Sendable {
        struct Newer: Decodable, Equatable, Sendable { var cutoff: String }
        public var through: String
        var newer: Newer

        public var label: String {
            "Restored through commit \(through); a backup through commit \(newer.cutoff) is newer"
        }
    }

    /// The active instance's latest backup.
    public struct Backup: Decodable, Equatable, Sendable {
        /// The recovery key's ID, as 32 lowercase hex digits.
        public var recoveryKeyID: String

        enum CodingKeys: String, CodingKey { case recoveryKeyID = "recovery_key_id" }
    }

    public var action: Action
    /// Each reason, such as `SameDevice` or `Overdue`, in the engine's order.
    public var degraded: [String]
    public var rollback: Rollback?
    public var current: Backup?
}

/// The engine calls backups make. `EngineActor` is the real one. Neither
/// key call may keep `key` past the call.
public protocol BackupEngine: Actor {
    func setBackupDestination(_ folder: URL, on session: EngineSession) async throws
    func protectionReport(recoveryKeyStored: Bool, on session: EngineSession) async throws -> ProtectionReport
    func backUp(key: Data, on session: EngineSession) async throws
    func checkRestore(key: Data, on session: EngineSession) async throws
}

extension EngineActor: BackupEngine {}

/// What the owner sees and types during backups.
public protocol BackupOwner: Sendable {
    /// Shows a new recovery key once, as 64 hex digits in groups of four.
    func show(recoveryKey: String) async
    /// States that losing every copy of the recovery key loses the dataset.
    func warnOfKeyLoss() async
    /// Asks the owner to type the recovery key, and answers nil when the
    /// owner declines.
    func typeRecoveryKey() async -> String?
    func show(_ report: ProtectionReport) async
    /// States that the typed recovery key did not open the latest backup.
    func warnOfWrongKey() async
    /// Asks the owner to set up backups again, because no backup under the
    /// active key ID exists to check a typed key against.
    func askToSetUpAgain() async
}

public enum BackupSetupError: Error, Equatable, Sendable {
    /// The dataset is locked.
    case locked
    /// No recovery key awaits: `start` has not backed up, or the device
    /// copy was already decided.
    case noKey
}

/// Sets up backups for the open dataset. `start` records the destination,
/// makes a recovery key, shows it once with the loss warning and backs up
/// with it; `prove` asks the owner to type it back and checks that backup
/// restores under the typed key; `saveDeviceCopy` stores the proved key in
/// the Keychain only with the owner's consent.
public actor BackupSetup {
    private let coordinator: LockCoordinator
    private let engine: any BackupEngine
    private let vault: any KeyVault
    private let owner: any BackupOwner
    private var key: DatasetKeyHandle?
    private var keyID: UUID?
    /// Whether a typed key passed the restore check.
    public private(set) var complete = false

    public init(coordinator: LockCoordinator, engine: any BackupEngine, vault: any KeyVault, owner: any BackupOwner) {
        (self.coordinator, self.engine, self.vault, self.owner) = (coordinator, engine, vault, owner)
    }

    public func start(destination: URL) async throws {
        guard let (session, location) = await coordinator.openDataset else { throw BackupSetupError.locked }
        key = nil
        complete = false
        try await engine.setBackupDestination(destination, on: session)
        let key = try DatasetKeyHandle()
        await owner.show(recoveryKey: key.groupedHex)
        await owner.warnOfKeyLoss()
        try await key.backUp(on: engine, session: session)
        self.key = consume key
        keyID = location.keyID
    }

    /// Completes setup when the typed key passes the restore check, and
    /// throws the check's error when it fails.
    public func prove() async throws {
        guard key != nil else { throw BackupSetupError.noKey }
        guard let (session, _) = await coordinator.openDataset else { throw BackupSetupError.locked }
        guard let typed = await owner.typeRecoveryKey() else { return }
        try await DatasetKeyHandle(hex: typed).checkRestore(on: engine, session: session)
        complete = true
    }

    /// With consent, stores the key setup made and the owner proved as the
    /// Keychain's device copy; without, stores nothing. Either way the
    /// setup drops the key.
    public func saveDeviceCopy(consent: Bool) async throws {
        guard complete, let keyID, let key = key.take() else { throw BackupSetupError.noKey }
        if consent { try await vault.storeRecoveryKeyWithConsent(keyID: keyID, key: key) }
    }
}

/// Asks the engine whether a backup is due, and acts on its answer, while
/// the dataset is unlocked. The host calls `tick()` after each unlock, and
/// `start()` calls it every 15 minutes.
public actor BackupScheduler {
    private let coordinator: LockCoordinator
    private let engine: any BackupEngine
    private let vault: any KeyVault
    private let owner: any BackupOwner
    /// Whether the Keychain holds the recovery key's device copy.
    private let recoveryKeyStored: Bool
    private var timer: Task<Void, Never>?

    public init(
        coordinator: LockCoordinator, engine: any BackupEngine, vault: any KeyVault, owner: any BackupOwner,
        recoveryKeyStored: Bool
    ) {
        (self.coordinator, self.engine, self.vault, self.owner) = (coordinator, engine, vault, owner)
        self.recoveryKeyStored = recoveryKeyStored
    }

    public func start() {
        stop()
        timer = Task { [weak self] in
            while (try? await Task.sleep(for: .seconds(15 * 60))) != nil, let self { await self.tick() }
        }
    }

    public func stop() { timer?.cancel() }

    /// Shows the engine's report and acts on it. `backUp` loads the stored
    /// key. `askForRecoveryKey` asks for the key only when the latest backup
    /// is under the active key ID, and otherwise asks the owner to set up
    /// backups again; it backs up with the typed key only when that backup
    /// restores under it, and drops the key after. A malformed key or a check
    /// the engine refuses warns of a wrong key; any other failed check asks
    /// the owner to set up backups again. A locked dataset asks nothing and
    /// loads no key. A lock can start while the tick waits, so the tick
    /// checks again before it loads or asks for the key, before it checks a
    /// typed key and before it backs up. A failed backup shows in the next
    /// report.
    public func tick() async {
        guard let (session, location) = await coordinator.openDataset,
              let report = try? await engine.protectionReport(recoveryKeyStored: recoveryKeyStored, on: session)
        else { return }
        await owner.show(report)
        switch report.action {
        case .wait: return
        case .backUp:
            guard await unlocked,
                  let key = try? await vault.loadRecoveryKey(keyID: location.keyID, reason: "Back up the dataset"),
                  await unlocked
            else { return }
            try? await key.backUp(on: engine, session: session)
        case .askForRecoveryKey:
            guard report.current?.recoveryKeyID == location.keyID.keyHex else { return await owner.askToSetUpAgain() }
            guard await unlocked, let typed = await owner.typeRecoveryKey(), await unlocked else { return }
            do {
                let key = try DatasetKeyHandle(hex: typed)
                try await key.checkRestore(on: engine, session: session)
                guard await unlocked else { return }
                try? await key.backUp(on: engine, session: session)
            } catch let error as EngineError where error != .status(Int32(CurrentsStatus_Refused.rawValue)) {
                if await unlocked { await owner.askToSetUpAgain() }
            } catch {
                if await unlocked { await owner.warnOfWrongKey() }
            }
        }
    }

    /// Whether the dataset is open and no lock has started.
    private var unlocked: Bool {
        get async { await coordinator.openDataset != nil }
    }
}
