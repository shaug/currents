import CurrentsTransport

/// What a view shows for one read. A reading is current only while the
/// owner's last answer for it was a healthy query answer. A reading that is
/// not current holds only its reason and the commit of the earlier answer,
/// never that answer's values.
public enum Reading<Value: Sendable>: Sendable {
    case loading
    case current(Value, basis: ReadBasis, health: [Health])
    /// The answer reads at a commit before the owner's head.
    case historical(Value, basis: ReadBasis, processedHead: UInt64)
    case notCurrent(NotCurrent, lastCommit: UInt64?)

    /// The value a current or historical reading holds.
    public var value: Value? {
        switch self {
        case .current(let value, _, _), .historical(let value, _, _): value
        case .loading, .notCurrent: nil
        }
    }

    /// The one action the reading offers, or nil when it offers none.
    public var action: ReadingAction? {
        switch self {
        case .loading, .current: nil
        case .historical, .notCurrent(.refused, _): .refresh
        case .notCurrent(.locked, _): .unlock
        case .notCurrent: .retry
        }
    }
}

extension Reading: Equatable where Value: Equatable {}

/// Why a reading is not current.
public enum NotCurrent: Error, Equatable, Sendable {
    /// The dataset is locked.
    case locked
    case offline(Offline)
    /// The request reached the engine and its answer was lost.
    case resultUnknown
    /// The engine's C call answered this `CurrentsStatus` value and no
    /// answer.
    case failed(Int32)
    /// The owner's health is `integrity_failed`, or it refused with
    /// `integrity_failure`.
    case integrityFailed
    /// The owner's health is `recovery_in_progress`, `projection_lagging`,
    /// `reopen_required` or `migration_required`.
    case recovering
    /// The owner refused the request.
    case refused(EngineError)
    /// The answer did not decode as the answer the client asked for.
    case unreadable

    /// The reason `health` gives, or nil when every code leaves local
    /// history intact.
    init?(_ health: [Health]) {
        let recovering: Set<Health> = [.recoveryInProgress, .projectionLagging, .reopenRequired, .migrationRequired]
        if health.contains(.integrityFailed) {
            self = .integrityFailed
        } else if health.contains(where: recovering.contains) {
            self = .recovering
        } else if health.contains(.locked) {
            self = .locked
        } else {
            return nil
        }
    }

    /// The reason a failed `connect()` gives.
    init(connecting error: any Error) {
        self = error as? XPCClientError == .locked ? .locked : .offline(.disconnected)
    }

    /// The reason a refusal gives.
    init(_ refusal: EngineError) {
        self = switch refusal.errorClass {
        case .integrityFailure: .integrityFailed
        case .locked: .locked
        default: .refused(refusal)
        }
    }
}

/// How the client lost the owner: a request left and no answer came, or
/// the client held no session and sent nothing.
public enum Offline: Equatable, Sendable {
    case connectionLost, disconnected
}

/// The action a reading offers: unlock the dataset, try the read again, or
/// read again at the owner's head.
public enum ReadingAction: Hashable, Sendable {
    case unlock, retry, refresh
}
