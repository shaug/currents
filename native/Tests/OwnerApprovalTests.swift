#if os(macOS)
import CurrentsApproval
import CurrentsTransport
import Foundation
import Testing

// CUR-036: the authorization helper approves a pending preview over XPC only
// after the owner confirms it and authenticates. A fake presenter and a fake
// authenticator stand in for the helper's window and LocalAuthentication, and
// in-process anonymous listeners stand in for `com.currents.owner`. All data
// is synthetic.

/// Admits every peer on both ends. CLITests uses it too.
struct AdmitAll: PeerTrust {
    func admitsBootstrap(_ connection: NSXPCConnection) -> Bool { true }
    func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool { true }
    func admitsSetup(_ connection: NSXPCConnection, for call: SetupCall) -> Bool { true }
    func admitsOwner(_ connection: NSXPCConnection) -> Bool { true }
}

/// A presenter that records each summary it shows and answers `confirms`.
private actor Presenter: ApprovalPresenter {
    let confirms: Bool
    private(set) var shown: [ApprovalSummary] = []

    init(confirms: Bool) { self.confirms = confirms }

    func confirm(_ summary: ApprovalSummary) -> Bool {
        shown.append(summary)
        return confirms
    }
}

/// An authenticator that records each reason it is asked with and answers
/// `authenticates`.
private actor Authenticator: OwnerAuthenticator {
    let authenticates: Bool
    private(set) var reasons: [String] = []

    init(authenticates: Bool) { self.authenticates = authenticates }

    func authenticate(reason: String) -> Bool {
        reasons.append(reason)
        return authenticates
    }
}

/// A client of kind `kind` whose bootstrap reaches `owner`.
private func client(_ owner: ServiceOwner, _ kind: ClientKind) -> XPCClient {
    let bootstrap = owner.bootstrap
    return XPCClient(client: kind, trust: AdmitAll()) { NSXPCConnection(listenerEndpoint: bootstrap) }
}

/// Whether `events` hold any approve.
private func approves(_ events: [Recorder.Event]) -> Bool {
    events.contains { if case .approve = $0 { true } else { false } }
}

@Test func cur_036_helper_approval() async throws {
    let owner = try await ServiceOwner(trust: AdmitAll(), real: true)
    let cli = client(owner, .cli)
    let session = try await cli.connect()
    let request = try json(["kind": "Preview", "value": body(10, head: 0)])
    guard case .response(let bytes) = await cli.send(request) else {
        Issue.record("no preview")
        return
    }
    let envelope = try #require(JSONSerialization.jsonObject(with: bytes) as? [String: Any])
    let preview = try #require(envelope["value"] as? [String: Any])
    let scope = try #require(preview["approval_scope"] as? [String: Any])
    let effects = try #require(preview["effects"] as? [String: Any])

    let presenter = Presenter(confirms: true)
    let authenticator = Authenticator(authenticates: true)
    let helper = ApprovalHelper(client: client(owner, .authorizationHelper), presenter: presenter, authenticator: authenticator)
    let command = try #require(UUID(uuidString: id(10)))
    #expect(await helper.run(session: session, command: command) == .approved)
    #expect(await authenticator.reasons == [ApprovalHelper.reason])

    // The summary shows what the CLI's preview answer holds.
    let summary = try #require(await presenter.shown.first)
    #expect(await presenter.shown.count == 1)
    #expect(summary.decisionKind == scope["operation"] as? String)
    #expect(summary.accounts.map { $0.uuidString.lowercased() } == scope["accounts"] as? [String])
    let amounts = try JSONDecoder().decode([ApprovalAmount].self, from: json(effects["amounts"] as Any))
    #expect(summary.amounts == amounts)
    #expect(summary.warnings == preview["warnings"] as? [String])
    #expect(summary.command == command)

    // The approval admits the CLI's `Submit`, whose approval text grants
    // nothing.
    let authorization = ["session": session.uuidString.lowercased(), "capability": "", "approval": "helper"]
    let submit = try json(["kind": "Submit", "value": ["body": body(10, head: 0), "authorization": authorization]])
    guard case .response(let answer) = await cli.send(submit) else {
        Issue.record("no submit answer")
        return
    }
    let result = try #require(JSONSerialization.jsonObject(with: answer) as? [String: Any])
    #expect(result["kind"] as? String == "Result")
    #expect((result["value"] as? [String: Any])?["state"] as? String == "Committed")
    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
}

@Test func cur_036_helper_refusals() async throws {
    let owner = try await ServiceOwner(trust: AdmitAll())
    let helper = client(owner, .authorizationHelper)
    let (session, command) = (UUID(), UUID())

    // The owner declines the preview: the authenticator is never asked.
    let declining = Presenter(confirms: false)
    let unasked = Authenticator(authenticates: true)
    let declined = ApprovalHelper(client: helper, presenter: declining, authenticator: unasked)
    #expect(await declined.run(session: session, command: command) == .declined)
    let canned = try #require(ApprovalSummary(pending: Recorder.canned))
    #expect(await declining.shown == [canned])
    #expect(canned.lines == [
        "Decision: Recognition", "Account: \(id(1))", "Amount: -1250 at scale 2 in unit \(id(2))", "Records: 1",
        "Invalidations: 0", "Warning: stale_basis", "Command: \(id(7))", "Issued: 2026-11-09T12:00:00Z"
    ])
    #expect(await unasked.reasons.isEmpty)

    // The owner confirms and fails to authenticate.
    let failing = Authenticator(authenticates: false)
    let unauthenticated = ApprovalHelper(client: helper, presenter: Presenter(confirms: true), authenticator: failing)
    #expect(await unauthenticated.run(session: session, command: command) == .notAuthenticated)
    #expect(await failing.reasons == [ApprovalHelper.reason])
    #expect(!approves(await owner.engine.events))

    // No challenge awaits approval: neither the presenter nor the
    // authenticator is asked.
    await owner.engine.answer(pending: nil)
    let confirming = Presenter(confirms: true)
    let authenticating = Authenticator(authenticates: true)
    let none = ApprovalHelper(client: helper, presenter: confirming, authenticator: authenticating)
    #expect(await none.run(session: session, command: command) == .noPending)
    #expect(await confirming.shown.isEmpty)
    #expect(await authenticating.reasons.isEmpty)
    #expect(await owner.engine.events.filter { if case .pending = $0 { true } else { false } }.count == 3)

    // A CLI connection exports only `OwnerSession`, so the owner drops an
    // `approve` sent on it. The `handshake` after it answers once the owner
    // has read the `approve`, and fails if the owner closed the connection
    // instead.
    let answer = try #require(await hello(owner.bootstrap, as: .cli))
    let cli = connect(try #require(answer.endpoint), OwnerApproval.self)
    let handshake: () async -> UUID? = {
        await call(cli) { (proxy: any OwnerApproval, reply) in proxy.handshake(reply: reply) }
    }
    let first = try #require(await handshake())
    let replied = Flag()
    let proxy = cli.remoteObjectProxyWithErrorHandler { _ in } as! any OwnerApproval
    proxy.approve(session: first, command: command, nonce: UUID(), digest: String(repeating: "a", count: 64)) { _ in
        replied.set()
    }
    _ = await handshake()
    #expect(!replied.isSet)
    #expect(!approves(await owner.engine.events))
    #expect(await owner.service.coordinator.lock(reason: .explicit) == .fullyLocked)
}
#endif
