#if os(macOS)
@testable import CurrentsEngine
import CurrentsTransport
import Dispatch
import Foundation
import Synchronization
import Testing

// CUR-034: requests, faults and close through `EngineActor`, against a
// synthetic dataset whose Rust build carries the synthetic approver. Each
// test ends with no live Rust buffer.

private let dataset = "00000000-0000-0000-0000-000003400004"

/// The synthetic ID that ends in `n`.
func id(_ n: Int) -> String {
    "00000000-0000-0000-0000-" + String(format: "%012d", n)
}

func json(_ object: Any) throws -> Data {
    try JSONSerialization.data(withJSONObject: object)
}

/// Command `n` at commit `head`, which adds category `n`. OwnerServiceTests
/// uses it too.
func body(_ n: Int, head: Int) -> [String: Any] {
    let category: [String: Any] = [
        "id": id(n),
        "kind": ["kind": "Category", "value": ["parent": NSNull()]],
        "revision": ["identity": id(n), "prior": NSNull(), "version": 1],
        "text": "Synthetic category"
    ]
    return [
        "command_id": id(n), "dataset_id": dataset, "expected_head": String(head),
        "protocol_version": 1,
        "operation": ["kind": "SetOrganization", "value": ["records": [category], "values": []]]
    ]
}

private func previewRequest(_ n: Int, head: Int) throws -> Data {
    try json(["kind": "Preview", "value": body(n, head: head)])
}

/// The `Submit` of command `n` at `head`, authorized as session `on`.
private func submit(_ n: Int, head: Int, on session: Int) throws -> Data {
    let authorization = ["session": id(session), "capability": "", "approval": "synthetic"]
    return try json(["kind": "Submit", "value": ["body": body(n, head: head), "authorization": authorization]])
}

private func lookup(_ n: Int, digest: String) throws -> Data {
    try json(["kind": "GetCommandResult", "value": ["command_id": id(n), "dataset_id": dataset, "digest": digest]])
}

private func rebuild() throws -> Data {
    try json(["kind": "Rebuild", "value": ["dataset_id": dataset]])
}

private struct Unexpected: Error {
    let answer: EngineAnswer
}

/// The envelope a `response` answer holds.
private func decode(_ answer: EngineAnswer) throws -> [String: Any] {
    guard case .response(let bytes) = answer else { throw Unexpected(answer: answer) }
    return try #require(JSONSerialization.jsonObject(with: bytes) as? [String: Any])
}

/// The commit of the `Result` in `answer`, which must report command `n`
/// committed.
private func committed(_ answer: EngineAnswer, _ n: Int) throws -> String {
    let envelope = try decode(answer)
    #expect(envelope["kind"] as? String == "Result")
    let result = try #require(envelope["value"] as? [String: Any])
    #expect(result["command_id"] as? String == id(n))
    #expect(result["state"] as? String == "Committed")
    return try #require(result["commit"] as? String)
}

/// The hooks' record of each C call, a gate that holds one chosen call on
/// the engine queue, and a fault for the next answer.
/// Records each C call and answer, and can hold one call. KeyCustodyTests
/// uses it too.
final class Probe: Sendable {
    struct Call: Equatable, Sendable {
        let call: EngineCall
        let phase: EngineHooks.Phase
    }

    enum Fault: Sendable {
        case bytes(Data)
        case release
    }

    private struct State {
        var calls: [Call] = []
        var mainThread = false
        var hold: Call?
        var fault: Fault?
        var answers: [Data] = []
    }

    private let state = Mutex(State())
    private let held = DispatchSemaphore(value: 0)
    private let resumed = DispatchSemaphore(value: 0)

    var hooks: EngineHooks {
        EngineHooks(
            call: { call, phase in self.saw(Call(call: call, phase: phase)) },
            answer: { bytes, released in self.alter(&bytes, &released) }
        )
    }

    var calls: [Call] { state.withLock { $0.calls } }
    /// Each answer's bytes, before any fault changes them.
    var answers: [Data] { state.withLock { $0.answers } }
    var sawMainThread: Bool { state.withLock { $0.mainThread } }

    /// Holds the next `call` at `phase` until `resume()`.
    func hold(_ call: EngineCall, _ phase: EngineHooks.Phase) {
        state.withLock { $0.hold = Call(call: call, phase: phase) }
    }

    /// Returns once the engine queue waits in the held call.
    func untilHeld() async {
        await withCheckedContinuation { done in
            DispatchQueue.global().async {
                self.held.wait()
                done.resume()
            }
        }
    }

    func resume() {
        resumed.signal()
    }

    /// Makes the next answer fail with `fault`.
    func fail(_ fault: Fault) {
        state.withLock { $0.fault = fault }
    }

    private func saw(_ call: Call) {
        let holds = state.withLock { state in
            state.calls.append(call)
            state.mainThread = state.mainThread || Thread.isMainThread
            guard state.hold == call else { return false }
            state.hold = nil
            return true
        }
        if holds {
            held.signal()
            resumed.wait()
        }
    }

    private func alter(_ bytes: inout Data, _ released: inout Bool) {
        let fault = state.withLock { state in
            defer { state.fault = nil }
            state.answers.append(bytes)
            return state.fault
        }
        switch fault {
        case .bytes(let replacement): bytes = replacement
        case .release: released = false
        case nil: break
        }
    }
}

final class Flag: Sendable {
    private let state = Mutex(false)
    func set() { state.withLock { $0 = true } }
    var isSet: Bool { state.withLock { $0 } }
}

/// A synthetic dataset under a temporary `Library/Application Support`,
/// open in an engine with `probe`'s hooks, and session 1 bound on it.
private struct Bench {
    let home: URL
    let engine: EngineActor
    let session: EngineSession

    init(_ probe: Probe = Probe()) async throws {
        home = FileManager.default.temporaryDirectory
            .appendingPathComponent("currents-bridge-\(UUID().uuidString)")
        let support = home.appendingPathComponent("Library/Application Support")
        try FileManager.default.createDirectory(at: support, withIntermediateDirectories: true)
        engine = EngineActor(hooks: probe.hooks)
        let open = try json([
            "application_support": support.path, "dataset_id": dataset,
            "key_id": String(repeating: "10", count: 16), "mode": "Create"
        ])
        try await engine.open(request: open, key: Data(repeating: 0x10, count: 32))
        let host = try HostSession(
            client: #require(UUID(uuidString: id(800))),
            session: #require(UUID(uuidString: id(1))),
            grant: #require(UUID(uuidString: id(900))),
            scope: .owner
        )
        session = try await engine.bind(host)
    }

    func send(_ request: Data) async -> EngineAnswer {
        await engine.send(request, on: session)
    }

    /// Previews command `n` at `head`, which publishes its approval
    /// challenge, and returns its digest.
    func preview(_ n: Int, head: Int) async throws -> String {
        let envelope = try decode(await send(previewRequest(n, head: head)))
        #expect(envelope["kind"] as? String == "Preview")
        let value = try #require(envelope["value"] as? [String: Any])
        return try #require(value["digest"] as? String)
    }

    /// Checks that no Rust buffer is live, then closes the dataset and
    /// removes the home.
    func finish() async {
        #expect(await engine.liveBuffers() == 0)
        await engine.close()
        try? FileManager.default.removeItem(at: home)
    }
}

@Test func cur_034_engine_off_main_actor() async throws {
    let probe = Probe()
    let bench = try await Bench(probe)
    _ = try await bench.preview(10, head: 0)
    #expect(try decode(await bench.engine.maintain(rebuild(), on: bench.session))["kind"] as? String == "Rebuilt")

    let request = try previewRequest(11, head: 0)
    probe.hold(.dispatch, .before)
    let sending = Task { await bench.send(request) }
    await probe.untilHeld()
    let mainActorRan = await Task { @MainActor in true }.value
    probe.resume()
    #expect(mainActorRan)
    #expect(try decode(await sending.value)["kind"] as? String == "Preview")
    await bench.finish()

    let calls = Set(probe.calls.map(\.call))
    #expect(calls.isSuperset(of: [.open, .dispatch, .maintain, .close]))
    #expect(!probe.sawMainThread)
}

@Test func cur_034_engine_cancel_after_dispatch() async throws {
    let probe = Probe()
    let bench = try await Bench(probe)
    let digest = try await bench.preview(10, head: 0)
    let request = try submit(10, head: 0, on: 1)

    probe.hold(.dispatch, .after)
    let submitting = Task { await bench.send(request) }
    await probe.untilHeld()
    submitting.cancel()
    probe.resume()
    _ = await submitting.value

    #expect(try committed(await bench.send(lookup(10, digest: digest)), 10) == "1")
    await bench.finish()
}

@Test func cur_034_engine_swift_faults() async throws {
    let probe = Probe()
    let bench = try await Bench(probe)
    let faults: [Probe.Fault] = try [
        .bytes(Data("{\"kind\":".utf8)),
        .bytes(json(["kind": "Future", "value": [:]])),
        .bytes(json(["kind": "Result"])),
        .release
    ]
    for (head, fault) in faults.enumerated() {
        let n = 20 + head
        let digest = try await bench.preview(n, head: head)
        let request = try submit(n, head: head, on: 1)
        probe.fail(fault)
        #expect(await bench.send(request) == .resultUnknown, "\(fault)")

        let commit = try committed(await bench.send(lookup(n, digest: digest)), n)
        #expect(commit == String(head + 1))
        #expect(try committed(await bench.send(request), n) == commit)
    }
    await bench.finish()
}

@Test func cur_034_engine_release_once() async throws {
    let probe = Probe()
    let bench = try await Bench(probe)
    let digest = try await bench.preview(10, head: 0)
    #expect(await bench.engine.liveBuffers() == 0)

    let refused = try decode(await bench.send(submit(10, head: 0, on: 2)))
    #expect(refused["kind"] as? String == "Error")
    #expect(await bench.engine.liveBuffers() == 0)
    probe.fail(.release)
    #expect(try await bench.send(submit(10, head: 0, on: 1)) == .resultUnknown)
    #expect(await bench.engine.liveBuffers() == 0)
    probe.fail(.bytes(Data()))
    #expect(try await bench.send(lookup(10, digest: digest)) == .resultUnknown)
    #expect(await bench.engine.liveBuffers() == 0)
    _ = try decode(await bench.engine.maintain(rebuild(), on: bench.session))
    #expect(await bench.engine.liveBuffers() == 0)

    // Each answer buffer is released exactly once.
    let started = probe.calls.filter { $0.phase == .before }.map(\.call)
    let answers = started.filter { $0 == .dispatch || $0 == .maintain }.count
    #expect(started.filter { $0 == .release }.count == answers)
    await bench.finish()
}

@Test func cur_034_engine_close_waits() async throws {
    let probe = Probe()
    let bench = try await Bench(probe)
    let request = try previewRequest(10, head: 0)

    probe.hold(.dispatch, .before)
    let sending = Task { await bench.send(request) }
    await probe.untilHeld()
    let closed = Flag()
    let closing = Task {
        await bench.engine.close()
        closed.set()
    }
    try await Task.sleep(for: .milliseconds(200))
    #expect(!closed.isSet)
    probe.resume()
    #expect(try decode(await sending.value)["kind"] as? String == "Preview")
    await closing.value
    #expect(probe.calls.last == Probe.Call(call: .close, phase: .after))

    let calls = probe.calls.count
    #expect(await bench.send(request) == .locked)
    let clock = ContinuousClock()
    let secondClose = await clock.measure { await bench.engine.close() }
    #expect(secondClose < .seconds(1))
    #expect(probe.calls.count == calls)
    await bench.finish()
}

@Test func cur_034_engine_maintain() async throws {
    let bench = try await Bench()
    let rebuilt = try decode(await bench.engine.maintain(rebuild(), on: bench.session))
    #expect(rebuilt["kind"] as? String == "Rebuilt")
    #expect(rebuilt["value"] is [String: Any])
    await bench.finish()
}

@Test func cur_037_directory_engine() async throws {
    let bench = try await Bench()
    let answer = await bench.send(DirectoryRequest.encoded(pageCursor: nil))
    let envelope = try decode(answer)
    #expect(envelope["kind"] as? String == "Directory")
    let value = try JSONSerialization.data(withJSONObject: try #require(envelope["value"]))
    let page = try JSONDecoder().decode(DirectoryPage.self, from: value)
    #expect(page.datasetID == UUID(uuidString: dataset))
    #expect(page.processedHead == 0 && page.throughCommit == 0)
    await bench.finish()
}
#endif
