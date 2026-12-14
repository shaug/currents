#if os(macOS)
import CurrentsTransport
import Foundation
import ServiceManagement
import Synchronization
import Testing

// CUR-035: the owner LaunchAgent's registration, against a synthetic agent
// service. No test calls `SMAppService`. All data is synthetic.

/// An agent service that records the calls the registration makes and
/// answers the status the test sets. `ClientStatusTests.swift` uses it too.
final class Agent: AgentService {
    enum Call: Equatable { case register, unregister, openApprovalSettings }

    private let state: Mutex<(status: SMAppService.Status, calls: [Call])> = Mutex((.notRegistered, []))
    private let failsRegister: Bool

    /// An agent whose `register` throws `syntheticError` when `failsRegister`.
    init(failsRegister: Bool = false) { self.failsRegister = failsRegister }

    var status: SMAppService.Status { state.withLock { $0.status } }
    var calls: [Call] { state.withLock { $0.calls } }

    func set(_ status: SMAppService.Status) { state.withLock { $0.status = status } }

    func register() throws {
        state.withLock { $0.calls.append(.register) }
        if failsRegister { throw syntheticError }
    }

    func unregister() async throws { state.withLock { $0.calls.append(.unregister) } }
    func openApprovalSettings() { state.withLock { $0.calls.append(.openApprovalSettings) } }
}

/// The error a failing agent's `register` throws, with a message the
/// registration must not keep.
var syntheticError: NSError {
    NSError(domain: "org.currents.synthetic", code: 7, userInfo: [NSLocalizedDescriptionKey: "Synthetic message"])
}

/// The bytes of every file under `root`, keyed by path.
private func files(under root: URL) throws -> [String: Data] {
    let paths = try FileManager.default.subpathsOfDirectory(atPath: root.path)
    return try paths.reduce(into: [:]) { files, path in
        let url = root.appendingPathComponent(path)
        if try url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile == true {
            files[path] = try Data(contentsOf: url)
        }
    }
}

@Test func cur_035_registration_adapter() async throws {
    let agent = Agent()
    let registration = OwnerRegistration(service: agent)
    #expect(await registration.state() == .notRegistered)

    // Without consent, nothing reaches the agent service.
    await #expect(throws: RegistrationError.consentRequired) { try await registration.register(.declined) }
    #expect(agent.calls.isEmpty)

    try await registration.register(.granted)
    #expect(agent.calls == [.register])
    agent.set(.enabled)
    #expect(await registration.state() == .enabled)

    // While macOS asks for approval, the one action opens Login Items.
    agent.set(.requiresApproval)
    #expect(await registration.state() == .requiresApproval)
    await registration.openApprovalSettings()
    #expect(agent.calls == [.register, .openApprovalSettings])

    // A failed register stays visible without the system's message text.
    let failing = Agent(failsRegister: true)
    let failed = OwnerRegistration(service: failing)
    try await failed.register(.granted)
    let state = await failed.state()
    #expect(state == .failed(domain: "org.currents.synthetic", code: 7))
    #expect(!String(describing: state).contains("Synthetic message"))
    #expect(failing.calls == [.register])
    // Approval in Login Items changes the status, which ends the failure.
    failing.set(.enabled)
    #expect(await failed.state() == .enabled)
    #expect(failing.calls == [.register])

    // Unregistering needs consent and leaves the user's data alone.
    let home = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: home) }
    let support = home.appendingPathComponent("Library/Application Support/Currents")
    try FileManager.default.createDirectory(at: support.appendingPathComponent("datasets/synthetic"), withIntermediateDirectories: true)
    try Data("synthetic lock".utf8).write(to: support.appendingPathComponent("owner.lock"))
    try Data(repeating: 0x5A, count: 4096).write(to: support.appendingPathComponent("datasets/synthetic/history"))
    let before = try files(under: support)
    #expect(before.count == 2)
    await #expect(throws: RegistrationError.consentRequired) { try await registration.unregister(.declined) }
    #expect(agent.calls == [.register, .openApprovalSettings])
    try await registration.unregister(.granted)
    #expect(agent.calls == [.register, .openApprovalSettings, .unregister])
    #expect(try files(under: support) == before)

    // The system service names the plist the app bundles.
    #expect(SystemAgentService.plistName == "com.currents.owner.plist")
    let products = try #require(ProcessInfo.processInfo.environment["CURRENTS_BUILT_PRODUCTS_DIR"])
    let plist = URL(fileURLWithPath: products)
        .appendingPathComponent("CurrentsApp.app/Contents/Library/LaunchAgents")
        .appendingPathComponent(SystemAgentService.plistName)
    #expect(FileManager.default.fileExists(atPath: plist.path))
}
#endif
