#if os(macOS)
import CurrentsCLI
import CurrentsEngine
@testable import CurrentsOwner
import CurrentsTransport
import Foundation
import Testing

// CUR-039: the `currents` command's runner. In-process anonymous listeners
// stand in for `com.currents.owner`, fake engines stand in for the Rust
// engine, and a synthetic agent service stands in for `SMAppService`. No test
// reads standard input or shows a window. All data is synthetic.

private let dataset = "00000000-0000-0000-0000-000003900001"
private let command = "00000000-0000-0000-0000-000003900002"
private let digest = String(repeating: "c", count: 64)

/// A refusal of class `errorClass`, whose detail holds `cur-039-marker`.
private func refusal(_ errorClass: String, next: String) -> Data {
    Data(#"{"kind":"Error","value":{"affected_scope":[],"class":"\#(errorClass)","detail":"cur-039-marker","field":null,"next_action":"\#(next)"}}"#.utf8)
}

/// A runner on a new `cli` client whose bootstrap reaches `bootstrap`.
private func runner(_ bootstrap: NSXPCListenerEndpoint, agent: Agent = Agent(), input: String = "{}") -> CLIRunner {
    let client = XPCClient(client: .cli, trust: AdmitAll()) { NSXPCConnection(listenerEndpoint: bootstrap) }
    return CLIRunner(client: client, registration: OwnerRegistration(service: agent), input: Data(input.utf8))
}

extension CLIOutcome {
    var out: String { String(decoding: stdout, as: UTF8.self) }
    var err: String { String(decoding: stderr, as: UTF8.self) }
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
        return CLIRunner(client: client, registration: OwnerRegistration(service: agent), input: Data("{}".utf8))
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
        CLIRunner(client: client, registration: OwnerRegistration(service: Agent()), input: Data("{}".utf8))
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
