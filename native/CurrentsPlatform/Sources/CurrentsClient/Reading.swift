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
}

extension Reading: Equatable where Value: Equatable {}

/// Why a reading is not current.
public enum NotCurrent: Equatable, Sendable {
    /// The owner gave no healthy answer of the kind the client asked for.
    case unreadable
}
