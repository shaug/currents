#if os(macOS)
import CurrentsApproval
import CurrentsCLI
import CurrentsClient
import CurrentsEngine
@testable import CurrentsOwner
import CurrentsTransport
import Foundation
import Testing

// CUR-039: the `currents` command's runner. In-process anonymous listeners
// stand in for `com.currents.owner`, fake engines stand in for the Rust
// engine, except in `cur_039_3()` and `cur_039_1()`, and a synthetic agent
// service stands in for `SMAppService`. Fake launchers, the in-process
// `ApprovalHelper` and the synthetic build's `currents-approve` stand in for
// the helper's window. No test reads standard input or shows a window. All
// data is synthetic.

private let dataset = "00000000-0000-0000-0000-000003900001"
private let command = "00000000-0000-0000-0000-000003900002"
private let digest = String(repeating: "c", count: 64)

/// A refusal of class `errorClass`, whose detail holds `cur-039-marker`.
private func refusal(_ errorClass: String, next: String) -> Data {
    Data(#"{"kind":"Error","value":{"affected_scope":[],"class":"\#(errorClass)","detail":"cur-039-marker","field":null,"next_action":"\#(next)"}}"#.utf8)
}

/// A launcher that answers what `answer` answers for each run.
private struct Launcher: ApprovalLauncher {
    let answer: @Sendable (UUID, UUID) async -> HelperOutcome

    init(_ outcome: HelperOutcome) { answer = { _, _ in outcome } }
    init(_ answer: @escaping @Sendable (UUID, UUID) async -> HelperOutcome) { self.answer = answer }

    func run(session: UUID, command: UUID) async -> HelperOutcome { await answer(session, command) }
}

/// A presenter and an authenticator that both accept.
private struct Accepts: ApprovalPresenter, OwnerAuthenticator {
    func confirm(_ summary: ApprovalSummary) async -> Bool { true }
    func authenticate(reason: String) async -> Bool { true }
}

/// A client of kind `kind` whose bootstrap reaches `bootstrap`.
private func xpc(_ bootstrap: NSXPCListenerEndpoint, _ kind: ClientKind = .cli) -> XPCClient {
    XPCClient(client: kind, trust: AdmitAll()) { NSXPCConnection(listenerEndpoint: bootstrap) }
}

/// A runner on a new `cli` client whose bootstrap reaches `bootstrap`.
private func runner(
    _ bootstrap: NSXPCListenerEndpoint, agent: Agent = Agent(), input: String = "{}",
    launcher: any ApprovalLauncher = Launcher(.declined)
) -> CLIRunner {
    CLIRunner(client: xpc(bootstrap), registration: OwnerRegistration(service: agent), input: Data(input.utf8), launcher: launcher)
}

extension CLIOutcome {
    var out: String { String(decoding: stdout, as: UTF8.self) }
    var err: String { String(decoding: stderr, as: UTF8.self) }
}

/// The fields of the JSON object in `bytes`, or none.
private func object(_ bytes: Data) -> [String: Any] {
    (try? JSONSerialization.jsonObject(with: bytes)) as? [String: Any] ?? [:]
}

/// The JSON object in a response, or none for any other answer.
private func object(_ answer: OwnerAnswer) -> [String: Any] {
    guard case .response(let bytes) = answer else { return [:] }
    return object(bytes)
}

/// The value of the JSON object in `envelope`'s `key`.
private func value(_ envelope: [String: Any], _ key: String = "value") -> [String: Any] {
    envelope[key] as? [String: Any] ?? [:]
}

@Test func cur_039_4() async throws {
    let owner = try await ServiceOwner(trust: AdmitAll())
    var runs: [CLIOutcome] = []
    for flag in ["--capability", "--key", "--approval", "--actor", "--yes"] {
        let run = await runner(owner.bootstrap).run(["query", flag, "x"])
        #expect(run.status == EX_USAGE, "\(flag)")
        #expect(run.err.hasPrefix("usage: ") && run.err.filter { $0 == "\n" }.count == 1, "\(flag)")
        runs.append(run)
    }
    #expect(await owner.engine.requests.isEmpty)

    // A refusal names the error class and the next action, never the input
    // or the answer's detail.
    let input = #"{"kind":"QueryHistory","value":{"note":"cur-039-marker"}}"#
    await owner.engine.answer(.response(refusal("invalid_reference", next: "correct_input")))
    let refused = await runner(owner.bootstrap, input: input).run(["query"])
    #expect(refused.status == 1)
    #expect(refused.err.contains("invalid_reference") && refused.err.contains("correct_input"))
    #expect(!(refused.out + refused.err).contains("cur-039-marker"))
    #expect(await owner.engine.requests == [Data(#"{"kind":"Query","value":\#(input)}"#.utf8)])

    // An unknown result names the same lookup and no new command.
    await owner.engine.answer(.resultUnknown)
    let unknown = await runner(owner.bootstrap).run(["result", "--dataset", dataset, "--command", command, "--digest", digest])
    #expect(unknown.status == EX_TEMPFAIL)
    #expect(unknown.err.contains("`currents result --dataset \(dataset) --command \(command) --digest \(digest)`"))
    #expect(!unknown.err.contains("new"))

    await owner.engine.answer(nil)
    owner.service.dropsNextReply.store(true, ordering: .sequentiallyConsistent)
    let lost = await runner(owner.bootstrap).run(["query"])
    #expect(lost.status == EX_TEMPFAIL)
    #expect(lost.err.contains("run the request again"))

    for run in runs + [refused, unknown, lost] {
        #expect(!(run.out + run.err).contains(NSHomeDirectory()))
    }
    _ = await owner.service.coordinator.lock(reason: .explicit)
}

// The CLI commits only after the helper approves its preview, on the
// session that previewed, over the Rust engine and one synthetic dataset.
@Test func cur_039_3() async throws {
    let owner = try await ServiceOwner(trust: AdmitAll(), real: true)
    let datasetID = try #require(body(0, head: 0)["dataset_id"] as? String)
    func input(_ n: Int, head: Int) throws -> String { String(decoding: try json(body(n, head: head)), as: UTF8.self) }
    func lookup(_ n: Int, digest: String) throws -> Data {
        try json(["kind": "GetCommandResult", "value": ["dataset_id": datasetID, "command_id": id(n), "digest": digest]])
    }
    func kinds() async -> [String] { await owner.engine.requests.map { object($0)["kind"] as? String ?? "" } }
    let cli = xpc(owner.bootstrap)
    _ = try await cli.connect()

    // No flag approves a command.
    let first = try input(31, head: 0)
    for flags in [["--yes"], ["-y"], ["--approval", "synthetic"]] {
        #expect(await runner(owner.bootstrap, input: first, launcher: Launcher(.approved)).run(["submit"] + flags).status == EX_USAGE)
    }
    #expect(await owner.engine.requests.isEmpty)

    // A declined preview sends nothing more, and the command never commits.
    let declined = await runner(owner.bootstrap, input: first, launcher: Launcher(.declined)).run(["submit", "--json"])
    #expect(declined.status == EX_NOPERM)
    #expect(object(declined.stdout)["outcome"] as? String == "unauthorized")
    let preview = value(object(declined.stdout), "response")
    #expect(await kinds() == ["Preview"])
    let digest = try #require(value(preview)["digest"] as? String)
    #expect(value(object(await cli.send(try lookup(31, digest: digest))))["state"] as? String == "DefinitelyNotCommitted")

    // `preview` sends its input as a `Preview`, byte for byte.
    let previewed = await runner(owner.bootstrap, input: first).run(["preview"])
    #expect(previewed.status == 0 && previewed.out.hasPrefix("the owner answered Preview\n"))
    #expect(await owner.engine.requests.last == Data(#"{"kind":"Preview","value":\#(first)}"#.utf8))

    // A helper that finds no preview, or does not run, ends the run too.
    for (outcome, status) in [(HelperOutcome.noPending, Int32(1)), (.failed(64), EX_UNAVAILABLE)] {
        let run = await runner(owner.bootstrap, input: try input(32, head: 0), launcher: Launcher(outcome)).run(["submit"])
        #expect(run.status == status, "\(outcome)")
    }
    #expect(!(await kinds()).contains("Submit"))

    // The helper approves the CLI session's preview, and the same body
    // commits. Its decision names the `cli` kind's client ID as actor, so a
    // `cli` client reads the result and the app's client may not.
    let helper = ApprovalHelper(client: xpc(owner.bootstrap, .authorizationHelper), presenter: Accepts(), authenticator: Accepts())
    let approving = Launcher { session, command in
        await helper.run(session: session, command: command) == .approved ? .approved : .declined
    }
    let approved = await runner(owner.bootstrap, input: try input(33, head: 0), launcher: approving).run(["submit", "--json"])
    #expect(approved.status == 0)
    let result = value(value(object(approved.stdout), "response"))
    #expect(result["state"] as? String == "Committed")
    let committed = try lookup(33, digest: try #require(result["digest"] as? String))
    #expect(value(object(await cli.send(committed)))["state"] as? String == "Committed")
    let app = xpc(owner.bootstrap, .app)
    _ = try await app.connect()
    #expect(value(object(await app.send(committed)))["class"] as? String == "unauthorized")

    // When the session drops after the preview, the CLI names the lookup
    // and submits nothing more; the lookup finds the one commit.
    let service = owner.service
    let dropping = Launcher { session, command in
        let outcome = await approving.run(session: session, command: command)
        service.dropsNextReply.store(true, ordering: .sequentiallyConsistent)
        return outcome
    }
    let lost = await runner(owner.bootstrap, input: try input(34, head: 1), launcher: dropping).run(["submit"])
    #expect(lost.status == EX_TEMPFAIL)
    let named = "`currents result --dataset \(datasetID) --command \(id(34)) --digest "
    #expect(lost.err.contains(named))
    let lostDigest = String(lost.err.split(separator: "--digest ").last?.prefix(64) ?? "")
    let found = await runner(owner.bootstrap).run(["result", "--dataset", datasetID, "--command", id(34), "--digest", lostDigest])
    #expect(found.status == 0 && found.out.contains("Committed"))
    let submits = await owner.engine.requests.filter { object($0)["kind"] as? String == "Submit" }
    #expect(submits.count == 2)
    #expect(submits.allSatisfy { value(value(object($0)), "authorization")["approval"] as? String == "helper" })

    // The process launcher maps the built helper's exit, a missing
    // executable and a signal.
    let products = try #require(ProcessInfo.processInfo.environment["CURRENTS_BUILT_PRODUCTS_DIR"])
    let bundled = URL(fileURLWithPath: products).appendingPathComponent("CurrentsApp.app/Contents/MacOS/currents-approve")
    let start = ContinuousClock.now
    #expect(await BundledHelper(executable: bundled).run(session: UUID(), command: UUID()) == .ownerUnavailable)
    #expect(ContinuousClock.now - start < .seconds(10))
    let missing = bundled.deletingLastPathComponent().appendingPathComponent("cur-039-missing")
    #expect(await BundledHelper(executable: missing).run(session: UUID(), command: UUID()) == .failed(-1))
    let hangsUp = owner.home.appendingPathComponent("cur-039-hangs-up")
    try Data("#!/bin/sh\nkill -HUP $$\n".utf8).write(to: hangsUp)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: hangsUp.path)
    #expect(await BundledHelper(executable: hangsUp).run(session: UUID(), command: UUID()) == .failed(128 + SIGHUP))
    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
}

/// The `--json` line of a run whose outcome is `outcome` and whose
/// `response` holds `answer`.
private func cliParityLine(_ outcome: String, _ answer: Data) -> Data {
    Data(#"{"cli":1,"outcome":"\#(outcome)","response":"#.utf8) + answer + Data(#","owner":null}"#.utf8) + Data("\n".utf8)
}

/// The bytes of a response, or none for any other answer.
private func cliParityBytes(_ answer: OwnerAnswer) -> Data {
    guard case .response(let bytes) = answer else { return Data() }
    return bytes
}

/// The directory page `currents directory` prints.
private func cliParityDirectory(_ owner: ServiceOwner) async -> [String: Any] {
    let run = await runner(owner.bootstrap).run(["directory", "--json"])
    #expect(run.status == 0)
    return value(value(object(run.stdout), "response"))
}

/// Command `n` on `dataset` at `head`, as the JSON text `submit` reads.
private func cliParityCommand(_ n: Int, dataset: String, head: String, _ operation: [String: Any]) throws -> String {
    let body: [String: Any] = [
        "protocol_version": 1, "dataset_id": dataset, "command_id": id(n), "expected_head": head, "operation": operation
    ]
    return String(decoding: try json(body), as: UTF8.self)
}

/// The synthetic USD unit and the new account.
private let cliParityUSD = id(3911)
private let cliParityAccount = id(3920)

/// A dataset in Los Angeles that reports in USD.
private func cliParitySetup() -> [String: Any] {
    [
        "kind": "DefineDataset",
        "value": [
            "household_timezone": "America/Los_Angeles", "reporting_currency": cliParityUSD, "unit_catalog": id(3910),
            "currencies": [["id": cliParityUSD, "exponent": 2, "native_code": "USD", "kind": "Currency"]],
            "dataset_policy": id(3913), "date_conversion_policy": id(3914)
        ]
    ]
}

/// An external USD asset account with no opening balance.
private func cliParityCreation() -> [String: Any] {
    [
        "kind": "SetAccountCatalog",
        "value": [
            "catalog": [
                "account_class": "Asset", "account_id": cliParityAccount, "aliases": [String](), "component_id": id(3921),
                "display_name": "Synthetic account", "lifecycle": "Open", "normal_sign": "Debit", "unit_id": cliParityUSD
            ],
            "origin": ["kind": "External"], "overlaps": [String](),
            "ownership": ["account_id": cliParityAccount, "share": ["denominator": "1", "numerator": "1"]],
            "prior_revision": NSNull(), "revision_id": id(3922)
        ]
    ]
}

// The CLI's answers are the owner's answers, byte for byte, over the Rust
// engine and one dataset that the CLI sets up with `DefineDataset`. Each
// case sends the request the CLI sent on a raw `cli` client of the same
// owner and compares the CLI's `response` with its answer.
@Test func cur_039_1() async throws {
    let owner = try await ServiceOwner(trust: AdmitAll(), real: true)
    let cli = xpc(owner.bootstrap)
    _ = try await cli.connect()
    let helper = ApprovalHelper(client: xpc(owner.bootstrap, .authorizationHelper), presenter: Accepts(), authenticator: Accepts())
    let approving = Launcher { session, command in
        await helper.run(session: session, command: command) == .approved ? .approved : .declined
    }
    let empty = await cliParityDirectory(owner)
    let datasetID = try #require(empty["dataset_id"] as? String)
    let setup = try cliParityCommand(3901, dataset: datasetID, head: try #require(empty["processed_head"] as? String), cliParitySetup())
    let defined = await runner(owner.bootstrap, input: setup, launcher: approving).run(["submit", "--json"])
    #expect(defined.status == 0)
    #expect(value(value(object(defined.stdout), "response"))["state"] as? String == "Committed")

    // The CLI creates the account at the head the directory names.
    let before = try #require(await cliParityDirectory(owner)["processed_head"] as? String)
    let creation = try cliParityCommand(3902, dataset: datasetID, head: before, cliParityCreation())
    let created = await runner(owner.bootstrap, input: creation, launcher: approving).run(["submit", "--json"])
    #expect(created.status == 0)
    let digest = try #require(value(value(object(created.stdout), "response"))["digest"] as? String)

    // `result` for the creation answers it committed.
    let lookup = ["dataset_id": datasetID, "command_id": id(3902), "digest": digest]
    let result = await runner(owner.bootstrap).run(["result", "--json", "--dataset", datasetID, "--command", id(3902), "--digest", digest])
    let committed = cliParityBytes(await cli.send(try json(["kind": "GetCommandResult", "value": lookup])))
    #expect(result.stdout == cliParityLine("response", committed))
    #expect(result.status == 0)
    #expect(value(object(committed))["state"] as? String == "Committed")

    // A preview of the creation at the head before it is stale.
    let preview = await runner(owner.bootstrap, input: creation).run(["preview", "--json"])
    let stale = cliParityBytes(await cli.send(Data(#"{"kind":"Preview","value":\#(creation)}"#.utf8)))
    #expect(preview.stdout == cliParityLine("refused", stale))
    #expect(preview.status == 1)
    #expect(object(stale)["kind"] as? String == "Error" && value(object(stale))["class"] as? String == "stale_basis")

    // The household position of the new account leaves out its unknown
    // opening.
    let page = await cliParityDirectory(owner)
    let names = ["dataset_id", "through_commit", "query_semantics_version", "selection_policy_version", "unit_catalog_version"]
    var basis = page.filter { names.contains($0.key) }
    basis["effective_scope"] = ["start": NSNull(), "end": "2026-11-15", "basis": "Effective"] as [String: Any]
    basis["evaluation_instant"] = "2026-11-15T12:00:00Z"
    let scope = ["accounts": [cliParityAccount], "components": [String]()]
    let position = String(decoding: try json(["kind": "QueryPosition", "value": ["basis": basis, "scope": scope] as [String: Any]]), as: UTF8.self)
    let query = await runner(owner.bootstrap, input: position).run(["query", "--json"])
    let household = cliParityBytes(await cli.send(Data(#"{"kind":"Query","value":\#(position)}"#.utf8)))
    #expect(query.stdout == cliParityLine("response", household))
    #expect(query.status == 0)
    #expect(object(household)["kind"] as? String == "Query")
    #expect(String(decoding: household, as: UTF8.self).contains(#""unknown_opening""#))
    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
}

@Test func cur_039_exit_statuses() async throws {
    let owner = try await ServiceOwner(trust: AdmitAll())
    let answers: [(Data, Int32)] = [
        (Data(#"{"kind":"Query","value":{}}"#.utf8), 0),
        (refusal("stale_basis", next: "refresh_basis"), 1),
        (refusal("unauthorized", next: "authenticate"), EX_NOPERM)
    ]
    for (answer, status) in answers {
        await owner.engine.answer(.response(answer))
        #expect(await runner(owner.bootstrap).run(["query"]).status == status)
        let json = await runner(owner.bootstrap).run(["query", "--json"])
        #expect(json.status == status)
        let envelope = try #require(JSONSerialization.jsonObject(with: json.stdout) as? [String: Any])
        #expect(envelope["cli"] as? Int == 1)
        #expect(json.out.contains(#""response":\#(String(decoding: answer, as: UTF8.self)),"#))
    }

    let sent = await owner.engine.requests.count
    for input in ["", "[1]", "{} {}", "cur-039"] {
        #expect(await runner(owner.bootstrap, input: input).run(["query"]).status == EX_DATAERR, "\(input)")
    }
    #expect(await owner.engine.requests.count == sent)

    await owner.engine.answer(nil)
    #expect(await runner(owner.bootstrap).run(["directory", "--page-cursor", "c1"]).status == 0)
    let requests = await owner.engine.requests
    #expect(requests.count == sent + 1)
    let last = try #require(requests.last)
    let request = try #require(JSONSerialization.jsonObject(with: last) as? [String: Any])
    #expect(request["kind"] as? String == "Directory")
    #expect((request["value"] as? [String: Any])?["page_cursor"] as? String == "c1")
    _ = await owner.service.coordinator.lock(reason: .explicit)
}

@Test func cur_039_app_quit() async throws {
    // No owner answers, and macOS asks the user to approve the agent.
    let agent = Agent()
    agent.set(.requiresApproval)
    let nobody = { () -> CLIRunner in
        let client = XPCClient(client: .cli, trust: AdmitAll()) { NSXPCConnection(machServiceName: "org.currents.synthetic.none") }
        return CLIRunner(client: client, registration: OwnerRegistration(service: agent), input: Data("{}".utf8), launcher: Launcher(.declined))
    }
    for command in ["status", "query"] {
        let run = await nobody().run([command])
        #expect(run.status == EX_UNAVAILABLE, "\(command)")
        #expect(run.err.contains("requiresApproval") && run.err.contains("`currents open-settings`"), "\(command)")
    }
    #expect(await nobody().run(["open-settings"]).status == 0)
    #expect(agent.calls == [.openApprovalSettings])

    // The CLI unlocks a locked dataset through the owner's prompt.
    let engine = Recorder(real: nil)
    let owner = try await HostOwner(trust: AdmitAll(), engine: engine)
    try await owner.host.makeLocked()
    let cli = { (client: XPCClient) in
        CLIRunner(client: client, registration: OwnerRegistration(service: Agent()), input: Data("{}".utf8), launcher: Launcher(.declined))
    }
    let locked = await cli(owner.client(.cli, trust: AdmitAll())).run(["query"])
    #expect(locked.status == EX_UNAVAILABLE)
    #expect(locked.err.contains("`currents unlock`"))
    #expect(await cli(owner.client(.cli, trust: AdmitAll())).run(["unlock"]).status == 0)
    #expect(await engine.opens == 2)

    // Two CLI runs and an MCP client each hold their own session.
    let clients = [owner.client(.cli, trust: AdmitAll()), owner.client(.cli, trust: AdmitAll())]
    for client in clients {
        #expect(await cli(client).run(["query"]).status == 0)
    }
    let mcp = try await owner.client(.mcp, trust: AdmitAll()).connect()
    let sessions = [await clients[0].session, await clients[1].session, mcp]
    #expect(Set(sessions.compactMap { $0 }).count == 3)
    await owner.host.shutdown()
}
#endif
