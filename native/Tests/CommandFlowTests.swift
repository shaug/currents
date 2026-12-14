#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-037: the app's command flow over a fake owner link with canned answers
// and a fake approval launcher, and over the built helper. All data is
// synthetic. No test shows a window, waits for input or opens a dataset.

private let flowDataset = "00000000-0000-0000-0000-0000000003e8"
private let digest = String(repeating: "a", count: 64)
private let operation = Data(#"{"kind":"SetReviewDisposition","value":{"synthetic":true}}"#.utf8)

/// An owner link that answers each request with the next canned answer for
/// its kind, `failed(99)` when none is left, and records what it sends.
private actor CannedLink: OwnerLink {
    private var answers: [String: [OwnerAnswer]]
    private(set) var sent: [Data] = []
    private(set) var session: UUID? = UUID()
    private(set) var connects = 0

    init(_ answers: [String: [OwnerAnswer]]) { self.answers = answers }

    func connect() -> UUID {
        connects += 1
        let session = UUID()
        self.session = session
        return session
    }

    func send(_ request: Data) -> OwnerAnswer {
        sent.append(request)
        guard let kind = fields(request)["kind"] as? String, let next = answers[kind]?.first else { return .failed(99) }
        answers[kind]?.removeFirst()
        return next
    }

    func create() -> SetupCode { .ok }
    func unlock(reason: String) -> SetupCode { .ok }

    /// The kind of each request sent, in order.
    var kinds: [String] { sent.map { fields($0)["kind"] as? String ?? "" } }
}

/// A launcher that answers its outcomes in order and records each run. A
/// held launcher waits for `release()` before it answers.
private actor Launcher: ApprovalLauncher {
    private var outcomes: [HelperOutcome]
    private let held: Bool
    private var gate: CheckedContinuation<Void, Never>?
    private(set) var runs: [UUID] = []
    private(set) var sessions: [UUID] = []

    init(_ outcomes: [HelperOutcome], held: Bool = false) { (self.outcomes, self.held) = (outcomes, held) }

    func run(session: UUID, command: UUID) async -> HelperOutcome {
        (runs, sessions) = (runs + [command], sessions + [session])
        if held { await withCheckedContinuation { gate = $0 } }
        return outcomes.removeFirst()
    }

    /// Waits until a held run waits, then lets it answer.
    func release() async throws {
        while gate == nil { try await Task.sleep(for: .milliseconds(1)) }
        gate?.resume()
        gate = nil
    }

    var waiting: Bool { gate != nil }
}

/// The JSON object in `data`.
private func fields(_ data: Data) -> [String: Any] {
    (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] ?? [:]
}

/// A request's `value`.
private func value(_ request: Data) -> [String: Any] { fields(request)["value"] as? [String: Any] ?? [:] }

/// A one-page `Directory` answer, with no entries, at `head`.
private func directory(_ head: Int) -> OwnerAnswer {
    .response(Data("""
    {"kind": "Directory", "value": {"dataset_id": "\(flowDataset)", "entries": [], "health": [], "next_cursor": null,
     "processed_head": "\(head)", "query_semantics_version": 1, "selection_policy_version": 1,
     "through_commit": "\(head)", "unit_catalog_version": 1}}
    """.utf8))
}

/// A `Preview` answer at `head`.
private func preview(_ head: Int) -> OwnerAnswer {
    .response(Data("""
    {"kind": "Preview", "value": {"approval_scope": {"accounts": [], "operation": "Review"}, "closure_digest": "\(digest)",
     "conflicts": [], "conflicts_count": "0", "digest": "\(digest)",
     "effects": {"accounts": [], "amounts": [], "invalidations": [], "records": []}, "expected_head": "\(head)",
     "party_changes": [], "party_changes_count": "0", "skipped": [], "skipped_count": "0", "warnings": []}}
    """.utf8))
}

/// A `Result` answer in `state` at `commit`.
private func result(_ state: String, _ commit: Int?) -> OwnerAnswer {
    .response(Data("""
    {"kind": "Result", "value": {"command_id": "00000000-0000-0000-0000-000000000001", "commit": \(commit.map { "\"\($0)\"" } ?? "null"),
     "digest": "\(digest)", "effects": {"accounts": [], "amounts": [], "invalidations": [], "records": []},
     "health": [], "rule_runs": [], "state": "\(state)"}}
    """.utf8))
}

/// A refusal of class `stale_basis`.
private let stale = OwnerAnswer.response(Data("""
{"kind": "Error", "value": {"class": "stale_basis", "affected_scope": [], "field": null, "next_action": "refresh_basis", "detail": null}}
""".utf8))

/// The command body inside a `Preview` request: its bytes after the
/// request's opening and before its last brace.
private func body(ofPreview request: Data) -> Data {
    request.dropFirst(#"{"kind":"Preview","value":"#.utf8.count).dropLast()
}

@MainActor @Test func cur_037_3() async throws {
    // Two presses while the helper runs launch it once and send one
    // `Submit`, which carries the previewed body byte for byte.
    let link = CannedLink(["Directory": [directory(5)], "Preview": [preview(5)], "Submit": [result("Committed", 6)]])
    let launcher = Launcher([.approved], held: true)
    let flow = CommandFlow(read: ReadClient(link: link), link: link, launcher: launcher)
    await flow.preview(operation)
    #expect(flow.state == .previewed)
    #expect(flow.preview?.digest == digest)
    let first = Task { await flow.approve() }
    while !(await launcher.waiting) { try await Task.sleep(for: .milliseconds(1)) }
    await flow.approve()
    try await launcher.release()
    await first.value
    #expect(flow.state == .committed(6))
    await flow.approve()
    #expect(await link.kinds == ["Directory", "Preview", "Submit"])
    let sent = await link.sent
    let previewed = body(ofPreview: sent[1])
    let submitted = try #require(value(sent[2])["body"] as? [String: Any])
    #expect(sent[2].range(of: previewed) != nil)
    #expect(NSDictionary(dictionary: submitted) == NSDictionary(dictionary: fields(previewed)))
    #expect(submitted["dataset_id"] as? String == flowDataset)
    #expect(submitted["expected_head"] as? String == "5")
    #expect(fields(previewed)["operation"] as? NSDictionary == NSDictionary(dictionary: fields(operation)))
    let session = try #require(await link.session)
    let authorization = try #require(value(sent[2])["authorization"] as? [String: Any])
    #expect(authorization["session"] as? String == session.uuidString.lowercased())
    #expect(authorization["approval"] as? String == "helper")
    let command = try #require(submitted["command_id"] as? String)
    #expect(await launcher.runs.map { $0.uuidString.lowercased() } == [command])
    #expect(await launcher.sessions == [session])

    // A new flow over the same link sends nothing until it previews.
    let relaunched = CommandFlow(read: ReadClient(link: link), link: link, launcher: launcher)
    await relaunched.approve()
    await relaunched.resolve()
    #expect(relaunched.state == .idle)
    #expect(await link.sent.count == 3)

    // A lost `Submit` answer is resolved under the same command ID and
    // digest, with no new preview.
    let lost = CannedLink([
        "Directory": [directory(5)], "Preview": [preview(5)], "Submit": [.connectionLost],
        "GetCommandResult": [result("Committed", 6)]
    ])
    let resolving = CommandFlow(read: ReadClient(link: lost), link: lost, launcher: Launcher([.approved]))
    await resolving.preview(operation)
    await resolving.approve()
    #expect(resolving.state == .outcomeUnknown)
    await resolving.preview(operation)
    await resolving.resolve()
    #expect(resolving.state == .committed(6))
    #expect(await lost.kinds == ["Directory", "Preview", "Submit", "GetCommandResult"])
    #expect(await lost.connects == 1)
    let lostSent = await lost.sent
    let lookup = value(lostSent[3])
    #expect(lookup["command_id"] as? String == fields(body(ofPreview: lostSent[1]))["command_id"] as? String)
    #expect(lookup["digest"] as? String == digest)
    #expect(lookup["dataset_id"] as? String == flowDataset)

    // A stale preview is previewed again under a new command ID, and the
    // second `Submit` waits for a second approval.
    let moved = CannedLink([
        "Directory": [directory(5), directory(7)], "Preview": [preview(5), preview(7)],
        "Submit": [stale, result("Committed", 8)]
    ])
    let twice = Launcher([.approved, .approved])
    let refreshing = CommandFlow(read: ReadClient(link: moved), link: moved, launcher: twice)
    await refreshing.preview(operation)
    await refreshing.approve()
    #expect(refreshing.state == .stalePreview)
    await refreshing.refresh()
    #expect(refreshing.state == .previewed)
    #expect(await twice.runs.count == 1)
    #expect(await moved.kinds == ["Directory", "Preview", "Submit", "Directory", "Preview"])
    await refreshing.approve()
    #expect(refreshing.state == .committed(8))
    let movedSent = await moved.sent
    let (old, new) = (fields(body(ofPreview: movedSent[1])), fields(body(ofPreview: movedSent[4])))
    #expect(old["command_id"] as? String != new["command_id"] as? String)
    #expect(new["expected_head"] as? String == "7")
    let commands = [old, new].compactMap { $0["command_id"] as? String }
    #expect(await twice.runs.map { $0.uuidString.lowercased() } == commands)
    #expect(value(movedSent[5])["body"] as? NSDictionary == NSDictionary(dictionary: new))

    // Cancel after the preview, and again while the helper runs before it
    // answers `approved`, sends no `Submit` and no `Cancel`.
    let canceled = CannedLink(["Directory": [directory(5)], "Preview": [preview(5), preview(5)]])
    let approving = Launcher([.approved], held: true)
    let canceling = CommandFlow(read: ReadClient(link: canceled), link: canceled, launcher: approving)
    await canceling.preview(operation)
    canceling.cancel()
    #expect(canceling.state == .idle)
    #expect(canceling.preview == nil)
    await canceling.preview(operation)
    let pressed = Task { await canceling.approve() }
    while !(await approving.waiting) { try await Task.sleep(for: .milliseconds(1)) }
    canceling.cancel()
    try await approving.release()
    await pressed.value
    #expect(canceling.state == .idle)
    #expect(await canceled.kinds == ["Directory", "Preview", "Preview"])

    // Every other helper outcome ends the flow with it and sends nothing.
    for outcome in [HelperOutcome.declined, .notAuthenticated, .noPending, .ownerUnavailable] {
        let ending = CannedLink(["Directory": [directory(5)], "Preview": [preview(5)]])
        let ended = CommandFlow(read: ReadClient(link: ending), link: ending, launcher: Launcher([outcome]))
        await ended.preview(operation)
        await ended.approve()
        #expect(ended.state == .unapproved(outcome))
        #expect(await ending.kinds == ["Directory", "Preview"])
    }
}

// CUR-037: the app's launcher runs the built CurrentsApp's helper. The
// synthetic build trusts no owner, so the helper exits before it shows
// anything.
@MainActor @Test func cur_037_helper_launch() async throws {
    let products = try #require(ProcessInfo.processInfo.environment["CURRENTS_BUILT_PRODUCTS_DIR"])
    let helper = BundledHelper(app: URL(fileURLWithPath: products).appendingPathComponent("CurrentsApp.app"))
    #expect(FileManager.default.isExecutableFile(atPath: helper.executable.path))
    let start = ContinuousClock.now
    #expect(await helper.run(session: UUID(), command: UUID()) == .ownerUnavailable)
    #expect(ContinuousClock.now - start < .seconds(10))

    let link = CannedLink(["Directory": [directory(5)], "Preview": [preview(5)]])
    let flow = CommandFlow(read: ReadClient(link: link), link: link, launcher: helper)
    await flow.preview(operation)
    await flow.approve()
    #expect(flow.state == .unapproved(.ownerUnavailable))
    #expect(await link.kinds == ["Directory", "Preview"])
}
#endif
