import CurrentsFFI
import Dispatch
import Foundation

/// Why an `EngineActor` call failed.
public enum EngineError: Error, Equatable, Sendable {
    /// The actor already holds an open dataset. Close it first.
    case alreadyOpen
    /// The C call answered this `CurrentsStatus` value.
    case status(Int32)
}

/// The Rust engine behind the C14 ABI, for one dataset at a time.
///
/// The actor runs on its own serial dispatch queue, so each blocking C call
/// runs there and never on the cooperative pool. Close an open dataset before
/// the last reference goes away: the actor does not close it on release.
public actor EngineActor {
    private let queue = DispatchSerialQueue(label: "org.currents.engine")
    private var service: UInt64?

    public nonisolated var unownedExecutor: UnownedSerialExecutor {
        queue.asUnownedSerialExecutor()
    }

    public init() {}

    /// Creates or opens the dataset that the JSON `OwnerOpenV1` in `request`
    /// names, with the 32-byte dataset key in `key`. The caller still owns
    /// and clears `key`.
    public func open(request: Data, key: Data) async throws {
        guard service == nil else { throw EngineError.alreadyOpen }
        var handle: UInt64 = 0
        let status = request.withUnsafeBytes { request in
            key.withUnsafeBytes { key in
                currents_owner_open_v1(
                    request.bindMemory(to: UInt8.self).baseAddress,
                    request.count,
                    key.bindMemory(to: UInt8.self).baseAddress,
                    key.count,
                    &handle
                )
            }
        }
        guard status == CurrentsStatus_Ok.rawValue else { throw EngineError.status(status) }
        service = handle
    }

    /// Closes the open dataset, if any, and returns after its close finishes.
    /// A second call returns at once.
    public func close() async {
        guard let handle = service else { return }
        service = nil
        _ = currents_close_v1(handle)
    }
}
