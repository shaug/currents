import CurrentsFFI
import Dispatch
import Foundation
import Synchronization

/// Why an `EngineActor` call failed.
public enum EngineError: Error, Equatable, Sendable {
    /// The actor already holds an open dataset. Close it first.
    case alreadyOpen
    /// The actor holds no open dataset.
    case locked
    /// The C call answered this `CurrentsStatus` value.
    case status(Int32)
}

/// The client, session and grant IDs the host verified for one client, and
/// the scope it grants. Every request on the bound session runs with this
/// identity and scope.
public struct HostSession: Equatable, Sendable {
    public var client: UUID
    public var session: UUID
    public var grant: UUID
    public var scope: SessionScope

    public init(client: UUID, session: UUID, grant: UUID, scope: SessionScope) {
        self.client = client
        self.session = session
        self.grant = grant
        self.scope = scope
    }
}

/// What a bound session may send: queries when `reads` is set, over the
/// accounts whose UUIDs `accounts` lists, or every account when it is nil,
/// and the commands whose `OperationV1` kind `operations` lists, or every
/// command when it is nil. Only a session with `approves` may read and
/// approve another session's pending command. `SessionScope.agent` instead
/// asks the engine for the scope the owner's current agent grant names.
public struct SessionScope: Equatable, Sendable {
    public var reads: Bool
    public var accounts: [String]?
    public var operations: [String]?
    public var approves: Bool
    /// Whether the engine resolves the scope from the owner's agent grant.
    private var agentGrant = false

    public init(
        reads: Bool, accounts: [String]? = nil, operations: [String]?, approves: Bool = false
    ) {
        (self.reads, self.accounts) = (reads, accounts)
        (self.operations, self.approves) = (operations, approves)
    }

    /// Every query and every command, which the owner's own sessions hold.
    public static let owner = SessionScope(reads: true, operations: nil)

    /// The scope the owner's current agent grant names when the engine binds
    /// the session. Without a grant it reads and sends nothing.
    public static let agent = {
        var scope = SessionScope(reads: false, operations: [])
        scope.agentGrant = true
        return scope
    }()

    /// The scope as `HostSessionV1` names it.
    var json: Any {
        if agentGrant { return "Agent" }
        let accounts: Any = accounts.map { ["Only": $0] } ?? "Every"
        let operations: Any = operations.map { ["Only": $0] } ?? "Every"
        return [
            "reads": reads, "accounts": accounts, "operations": operations, "approves": approves,
        ]
    }
}

/// A session bound on the actor's open dataset.
public struct EngineSession: Hashable, Sendable {
    let handle: UInt64
}

/// What `send` and `maintain` answer.
public enum EngineAnswer: Equatable, Sendable {
    /// The engine's answer bytes, unchanged.
    case response(Data)
    /// The request reached the engine, and something failed after. A command
    /// it submitted may have committed: a `GetCommandResult` request tells.
    case resultUnknown
    /// The actor holds no open dataset, so the request never reached the
    /// engine.
    case locked
    /// The C call answered this `CurrentsStatus` value and no answer.
    case failed(Int32)
}

/// The session calls the owner process makes for its clients. `EngineActor`
/// is the real one.
public protocol SessionEngine: Actor {
    func bind(_ session: HostSession) async throws -> EngineSession
    func revoke(_ session: EngineSession) async
    func send(_ request: Data, on session: EngineSession) async -> EngineAnswer
    func pendingApproval(_ lookup: Data, on session: EngineSession) async -> Data?
    func approve(_ approval: Data, on session: EngineSession) async -> Bool
}

extension EngineActor: SessionEngine {}

/// A C call the actor makes, as its test hooks see it.
enum EngineCall: Hashable, Sendable {
    case open, beginLock, close, bind, revoke, dispatch, maintain, approval, backup, copy, release
}

/// Test hooks, reachable through `@testable import`.
struct EngineHooks: Sendable {
    enum Phase: Equatable, Sendable { case before, after }

    /// Runs on the engine queue before and after each C call.
    var call: @Sendable (EngineCall, Phase) -> Void = { _, _ in }
    /// Runs after each answer's release with the copied bytes and whether
    /// the release succeeded, and may change either.
    var answer: @Sendable (_ bytes: inout Data, _ released: inout Bool) -> Void = { _, _ in }
}

/// The Rust engine behind the C14 ABI, for one dataset at a time.
///
/// The actor runs on its own serial dispatch queue, so each blocking C call
/// runs there and never on the main thread or the cooperative pool, and
/// calls run one at a time. Cancelling a task does not stop a call that has
/// reached the engine. Close an open dataset before the last reference goes
/// away: the actor does not close it on release.
public actor EngineActor {
    private typealias Entry = (UInt64, UnsafePointer<UInt8>?, Int, UnsafeMutablePointer<UInt64>?) -> Int32

    /// `MAX_MESSAGE_BYTES` in `currents-protocol`.
    private static let maxAnswerBytes = 1_048_576
    private static let responseKinds: Set<String> = ["Preview", "Result", "Query", "Staged", "Error", "Directory"]
    private static let maintenanceKinds: Set<String> = ["Archive", "Rebuilt", "Error"]

    private let queue = DispatchSerialQueue(label: "org.currents.engine")
    private let hooks: EngineHooks
    /// The open dataset's service handle. `beginLock` reads it off the queue.
    private let handle = Mutex(UInt64?.none)
    private nonisolated var service: UInt64? { handle.withLock { $0 } }

    public nonisolated var unownedExecutor: UnownedSerialExecutor {
        queue.asUnownedSerialExecutor()
    }

    public init() {
        self.init(hooks: EngineHooks())
    }

    init(hooks: EngineHooks) {
        self.hooks = hooks
    }

    /// Creates or opens the dataset that the JSON `OwnerOpenV1` in `request`
    /// names, with the 32-byte dataset key in `key`. The caller still owns
    /// and clears `key`.
    public func open(request: Data, key: Data) async throws {
        guard service == nil else { throw EngineError.alreadyOpen }
        var handle: UInt64 = 0
        let status = rust(.open) {
            request.withUnsafeBytes { request in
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
        }
        guard status == CurrentsStatus_Ok.rawValue else { throw EngineError.status(status) }
        self.handle.withLock { $0 = handle }
    }

    /// Binds a session for `session` on the open dataset.
    public func bind(_ session: HostSession) async throws -> EngineSession {
        guard let service else { throw EngineError.locked }
        let context = try JSONSerialization.data(withJSONObject: [
            "authenticated_client": session.client.uuidString.lowercased(),
            "session": session.session.uuidString.lowercased(),
            "grant_id": session.grant.uuidString.lowercased(),
            "scope": session.scope.json
        ])
        var handle: UInt64 = 0
        let status = rust(.bind) {
            context.withUnsafeBytes { context in
                currents_bind_session_v1(
                    service,
                    context.bindMemory(to: UInt8.self).baseAddress,
                    context.count,
                    &handle
                )
            }
        }
        guard status == CurrentsStatus_Ok.rawValue else { throw EngineError.status(status) }
        return EngineSession(handle: handle)
    }

    /// Revokes `session` and frees its buffers. A closed dataset holds no
    /// session, so this does nothing then.
    public func revoke(_ session: EngineSession) async {
        guard let service else { return }
        _ = rust(.revoke) { currents_revoke_session_v1(service, session.handle) }
    }

    /// Sends the JSON `RequestV1` in `request` on `session`. A response holds
    /// a `ResponseV1` envelope.
    public func send(_ request: Data, on session: EngineSession) async -> EngineAnswer {
        run(request, on: session, call: .dispatch, kinds: Self.responseKinds, currents_dispatch_v1)
    }

    /// Sends the JSON `MaintenanceRequestV1` in `request` on `session`,
    /// without a recovery key. A response holds a `MaintenanceResponseV1`
    /// envelope.
    public func maintain(_ request: Data, on session: EngineSession) async -> EngineAnswer {
        run(request, on: session, call: .maintain, kinds: Self.maintenanceKinds, currents_maintain_v1)
    }

    /// The JSON `PendingApprovalV1` that `currents_pending_approval_v1`
    /// answers for the JSON `ApprovalLookupV1` in `lookup`, copied and
    /// released once. Answers nil for any status but `Ok`, and when the
    /// copy or release fails.
    public func pendingApproval(_ lookup: Data, on session: EngineSession) async -> Data? {
        guard service != nil else { return nil }
        var buffer: UInt64 = 0
        let status = rust(.approval) {
            lookup.withUnsafeBytes {
                currents_pending_approval_v1(session.handle, $0.bindMemory(to: UInt8.self).baseAddress, $0.count, &buffer)
            }
        }
        guard status == CurrentsStatus_Ok.rawValue else { return nil }
        let copied = copy(buffer, of: session)
        let released = rust(.release) { currents_release_v1(session.handle, buffer) == CurrentsStatus_Ok.rawValue }
        return released ? copied : nil
    }

    /// Records the JSON `ApprovalV1` in `approval` through
    /// `currents_approve_v1`, and answers whether it answered `Ok`.
    public func approve(_ approval: Data, on session: EngineSession) async -> Bool {
        guard service != nil else { return false }
        let status = rust(.approval) {
            approval.withUnsafeBytes {
                currents_approve_v1(session.handle, $0.bindMemory(to: UInt8.self).baseAddress, $0.count)
            }
        }
        return status == CurrentsStatus_Ok.rawValue
    }

    /// Records `folder` as the open dataset's backup destination.
    public func setBackupDestination(_ folder: URL, on session: EngineSession) async throws {
        guard service != nil else { throw EngineError.locked }
        let path = Data(folder.path.utf8)
        try Self.check(rust(.backup) {
            path.withUnsafeBytes {
                currents_set_backup_destination_v1(session.handle, $0.bindMemory(to: UInt8.self).baseAddress, $0.count)
            }
        })
    }

    /// The open dataset's protection report. `recoveryKeyStored` says
    /// whether the host stores the recovery key. A report that cannot be
    /// copied, released or decoded throws `status(ResultUnknown)`.
    public func protectionReport(recoveryKeyStored: Bool, on session: EngineSession) async throws -> ProtectionReport {
        guard service != nil else { throw EngineError.locked }
        var buffer: UInt64 = 0
        try Self.check(rust(.backup) { currents_protection_report_v1(session.handle, recoveryKeyStored, &buffer) })
        let copied = copy(buffer, of: session)
        let released = rust(.release) { currents_release_v1(session.handle, buffer) == CurrentsStatus_Ok.rawValue }
        guard released, let copied, let report = try? JSONDecoder().decode(ProtectionReport.self, from: copied) else {
            throw EngineError.status(Int32(CurrentsStatus_ResultUnknown.rawValue))
        }
        return report
    }

    /// Backs the open dataset up under the 32-byte recovery key in `key`.
    /// The caller still owns and clears `key`.
    public func backUp(key: Data, on session: EngineSession) async throws {
        try recoveryCall(key, on: session, currents_back_up_v1)
    }

    /// Checks that the open dataset's latest backup restores under the
    /// 32-byte recovery key in `key`. The caller still owns and clears
    /// `key`.
    public func checkRestore(key: Data, on session: EngineSession) async throws {
        try recoveryCall(key, on: session, currents_check_restore_v1)
    }

    /// Asks the open dataset, if any, to stop admission and cancel a running
    /// replay check, from the calling thread. It returns without waiting for
    /// the running call or the actor's queue, and the dataset stays open
    /// until `close()`.
    public nonisolated func beginLock() {
        guard let service else { return }
        _ = rust(.beginLock) { currents_begin_lock_v1(service) }
    }

    /// Closes the open dataset, if any, and returns after its close finishes.
    /// Later calls answer `locked` until the next `open`, and a second close
    /// returns at once.
    public func close() async {
        guard let service = handle.withLock({ $0.take() }) else { return }
        _ = rust(.close) { currents_close_v1(service) }
    }

    /// The open dataset's unreleased Rust buffers. A closed dataset holds
    /// none.
    func liveBuffers() -> Int {
        guard let service else { return 0 }
        var count = Int.max
        _ = currents_live_buffers_v1(service, &count)
        return count
    }

    private func recoveryCall(
        _ key: Data, on session: EngineSession, _ entry: (UInt64, UnsafePointer<UInt8>?, Int) -> Int32
    ) throws {
        guard service != nil else { throw EngineError.locked }
        try Self.check(rust(.backup) {
            key.withUnsafeBytes { entry(session.handle, $0.bindMemory(to: UInt8.self).baseAddress, $0.count) }
        })
    }

    private static func check(_ status: Int32) throws {
        guard status == CurrentsStatus_Ok.rawValue else { throw EngineError.status(status) }
    }

    /// Runs `entry`, then copies and releases its answer once, and passes the
    /// bytes on only when they hold an envelope of one of `kinds`.
    private func run(
        _ request: Data,
        on session: EngineSession,
        call: EngineCall,
        kinds: Set<String>,
        _ entry: Entry
    ) -> EngineAnswer {
        guard service != nil else { return .locked }
        var buffer: UInt64 = 0
        let status = rust(call) {
            request.withUnsafeBytes { request in
                entry(session.handle, request.bindMemory(to: UInt8.self).baseAddress, request.count, &buffer)
            }
        }
        if status == CurrentsStatus_ResultUnknown.rawValue { return .resultUnknown }
        guard status == CurrentsStatus_Ok.rawValue else { return .failed(status) }
        let copied = copy(buffer, of: session)
        var released = rust(.release) {
            currents_release_v1(session.handle, buffer) == CurrentsStatus_Ok.rawValue
        }
        guard var bytes = copied else { return .resultUnknown }
        hooks.answer(&bytes, &released)
        guard released, Self.isEnvelope(bytes, of: kinds) else { return .resultUnknown }
        return .response(bytes)
    }

    /// The whole of `buffer`, or nil when it is longer than a message or a
    /// copy fails.
    private func copy(_ buffer: UInt64, of session: EngineSession) -> Data? {
        var length = 0
        let sized = rust(.copy) { currents_copy_v1(session.handle, buffer, nil, 0, &length) }
        guard sized == CurrentsStatus_BufferTooSmall.rawValue, length <= Self.maxAnswerBytes else {
            return nil
        }
        var bytes = Data(count: length)
        var written = 0
        let status = rust(.copy) {
            bytes.withUnsafeMutableBytes { bytes in
                currents_copy_v1(
                    session.handle,
                    buffer,
                    bytes.bindMemory(to: UInt8.self).baseAddress,
                    bytes.count,
                    &written
                )
            }
        }
        guard status == CurrentsStatus_Ok.rawValue, written == length else { return nil }
        return bytes
    }

    /// Whether `bytes` fit in a message and parse as a JSON object whose
    /// `kind` is one of `kinds` and that holds a `value`.
    private static func isEnvelope(_ bytes: Data, of kinds: Set<String>) -> Bool {
        guard bytes.count <= maxAnswerBytes,
              let object = try? JSONSerialization.jsonObject(with: bytes) as? [String: Any],
              let kind = object["kind"] as? String
        else { return false }
        return kinds.contains(kind) && object["value"] != nil
    }

    /// Runs one C call between the call hook's two runs.
    private nonisolated func rust<T>(_ call: EngineCall, _ body: () -> T) -> T {
        hooks.call(call, .before)
        defer { hooks.call(call, .after) }
        return body()
    }
}

/// The key ID that the `CURRENT` marker of the dataset `datasetID` under
/// `applicationSupport` names, through `currents_active_key_id_v1`. The call
/// reads the marker without the registry's lock, so it answers while the
/// dataset is open. Answers nil for `Refused`, a dataset with no registry or
/// no active generation, and throws `status` with any other answer but `Ok`,
/// such as `ServiceFailed` for a damaged marker.
public func activeKeyID(applicationSupport: URL, datasetID: UUID) throws -> UUID? {
    let request = try JSONSerialization.data(withJSONObject: [
        "application_support": applicationSupport.path,
        "dataset_id": datasetID.uuidString.lowercased()
    ])
    var keyID = UUID().uuid
    let status = request.withUnsafeBytes { request in
        withUnsafeMutableBytes(of: &keyID) { out in
            currents_active_key_id_v1(
                request.bindMemory(to: UInt8.self).baseAddress, request.count, out.bindMemory(to: UInt8.self).baseAddress
            )
        }
    }
    if status == CurrentsStatus_Refused.rawValue { return nil }
    guard status == CurrentsStatus_Ok.rawValue else { throw EngineError.status(status) }
    return UUID(uuid: keyID)
}
