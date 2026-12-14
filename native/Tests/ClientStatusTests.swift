#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import ServiceManagement
import Synchronization
import Testing

// CUR-037: the app's owner status over a fake owner link and the synthetic
// agent service in OwnerRegistrationTests.swift, and the built app bundle.
// No test shows a window, waits for input or opens a dataset.

/// An owner link that answers what the test sets and records each call.
private final class Link: OwnerLink {
    enum Call: Equatable { case connect, send, create, unlock }

    private struct State {
        var connect: Result<UUID, XPCClientError> = .failure(.unavailable)
        var setup: Result<SetupCode, XPCClientError> = .success(.ok)
        var calls: [Call] = []
    }

    private let state = Mutex(State())

    var calls: [Call] { state.withLock { $0.calls } }

    /// Sets what `connect()` answers next.
    func connects(_ answer: Result<UUID, XPCClientError>) { state.withLock { $0.connect = answer } }

    /// Sets what `create()` and `unlock(reason:)` answer next.
    func sets(up answer: Result<SetupCode, XPCClientError>) { state.withLock { $0.setup = answer } }

    func connect() async throws -> UUID {
        try state.withLock { state in
            state.calls.append(.connect)
            return state.connect
        }.get()
    }

    var session: UUID? { nil }

    func send(_ request: Data) async -> OwnerAnswer {
        state.withLock { $0.calls.append(.send) }
        return .disconnected
    }

    func create() async throws -> SetupCode {
        try state.withLock { state in
            state.calls.append(.create)
            return state.setup
        }.get()
    }

    func unlock(reason: String) async throws -> SetupCode {
        try state.withLock { state in
            state.calls.append(.unlock)
            return state.setup
        }.get()
    }
}

@MainActor @Test func cur_037_owner_states() async throws {
    let session = UUID()

    // Each registration state gives its status, and only `enabled` connects.
    let agent = Agent()
    let link = Link()
    let model = OwnerStatusModel(registration: OwnerRegistration(service: agent), link: link)
    #expect(model.status == .checking)
    #expect(model.status.action == nil)
    for (state, status, action) in [
        (.notRegistered, .notSetUp, .setUp),
        (.requiresApproval, .needsApproval, .openLoginItems),
        (.notFound, .ownerMissing, .retry),
    ] as [(SMAppService.Status, OwnerStatus, OwnerAction)] {
        agent.set(state)
        await model.refresh()
        #expect(model.status == status)
        #expect(model.status.action == action)
    }
    #expect(link.calls.isEmpty)
    // Reading the status registers nothing.
    #expect(agent.calls.isEmpty)
    await model.openLoginItems()
    #expect(agent.calls == [.openApprovalSettings])
    #expect(model.status == .ownerMissing)

    // With the state enabled, each connect error gives the status of the
    // same name, and a session gives `connected`.
    agent.set(.enabled)
    for (error, status) in [
        (.ownerNotTrusted, .ownerNotTrusted),
        (.unsupportedVersion, .unsupportedVersion),
        (.locked, .locked),
        (.unavailable, .unavailable),
    ] as [(XPCClientError, OwnerStatus)] {
        link.connects(.failure(error))
        await model.refresh()
        #expect(model.status == status)
    }
    #expect(link.calls == [.connect, .connect, .connect, .connect])
    link.connects(.success(session))
    await model.retry()
    #expect(model.status == .connected(session: session))
    #expect(model.status.action == nil)

    // Unlock asks once: no dataset, a refusal and an opened dataset.
    let unlocking = Link()
    let locked = OwnerStatusModel(registration: OwnerRegistration(service: agent), link: unlocking)
    unlocking.connects(.failure(.locked))
    await locked.refresh()
    #expect(locked.status == .locked)
    #expect(locked.status.action == .unlock)
    unlocking.sets(up: .success(.noDataset))
    await locked.unlock()
    #expect(locked.status == .noDataset)
    #expect(locked.status.action == .create)
    unlocking.sets(up: .success(.refused))
    await locked.unlock()
    #expect(locked.status == .unlockRefused)
    #expect(locked.status.action == .unlock)
    #expect(unlocking.calls == [.connect, .unlock, .unlock])
    unlocking.sets(up: .success(.ok))
    unlocking.connects(.success(session))
    await locked.unlock()
    #expect(locked.status == .connected(session: session))
    #expect(unlocking.calls == [.connect, .unlock, .unlock, .unlock, .connect])

    // Create asks once and then connects.
    let creating = Link()
    let empty = OwnerStatusModel(registration: OwnerRegistration(service: agent), link: creating)
    creating.connects(.success(session))
    await empty.create()
    #expect(empty.status == .connected(session: session))
    #expect(creating.calls == [.create, .connect])

    // A locked status stays locked with no action, and a retry after the
    // owner unlocks connects.
    let waiting = Link()
    let idle = OwnerStatusModel(registration: OwnerRegistration(service: agent), link: waiting)
    waiting.connects(.failure(.locked))
    await idle.refresh()
    #expect(idle.status == .locked)
    waiting.connects(.success(session))
    try await Task.sleep(for: .seconds(5))
    #expect(idle.status == .locked)
    #expect(waiting.calls == [.connect])
    await idle.retry()
    #expect(idle.status == .connected(session: session))
    #expect(waiting.calls == [.connect, .connect])

    // A failed registration shows its domain and code, and each press of
    // Set Up registers once.
    let failing = Agent(failsRegister: true)
    let refused = Link()
    let setup = OwnerStatusModel(registration: OwnerRegistration(service: failing), link: refused)
    await setup.refresh()
    #expect(setup.status == .notSetUp)
    #expect(failing.calls.isEmpty)
    await setup.setUp()
    #expect(setup.status == .setupFailed(domain: "org.currents.synthetic", code: 7))
    #expect(setup.status.action == .openLoginItems)
    #expect(failing.calls == [.register])
    await setup.perform(.setUp)
    #expect(failing.calls == [.register, .register])
    #expect(refused.calls.isEmpty)
}

@Test func cur_037_app_bundle() throws {
    let products = URL(fileURLWithPath: try #require(ProcessInfo.processInfo.environment["CURRENTS_BUILT_PRODUCTS_DIR"]))
    let app = products.appendingPathComponent("CurrentsApp.app")
    let bundle = try #require(Bundle(url: app))
    let executable = try #require(bundle.executableURL)
    // A Debug build may hold the app's code in a debug dylib beside the
    // executable, so both are checked when it is there.
    let debugDylib = executable.appendingPathExtension("debug.dylib")
    let images = [executable] + (FileManager.default.fileExists(atPath: debugDylib.path) ? [debugDylib] : [])
    for image in images {
        let symbols = try xcrun(["nm", "-g", "-j", image.path]).split(separator: "\n")
        #expect(!symbols.isEmpty)
        #expect(symbols.filter { $0.hasPrefix("currents_") || $0.hasPrefix("_currents_") }.isEmpty)
        let libraries = try xcrun(["otool", "-L", image.path])
        for framework in ["CoreSpotlight", "QuickLookUI", "QuickLookThumbnailing"] {
            #expect(!libraries.contains("/\(framework).framework/"), "\(image.lastPathComponent) links \(framework)")
        }
    }
    #expect(bundle.object(forInfoDictionaryKey: "NSUserActivityTypes") == nil)
    #expect(bundle.object(forInfoDictionaryKey: "NSServices") == nil)
    #expect(!FileManager.default.fileExists(atPath: app.appendingPathComponent("Contents/PlugIns").path))
    #expect(FileManager.default.isExecutableFile(atPath: app.appendingPathComponent("Contents/MacOS/currentsd").path))
    #expect(FileManager.default.fileExists(
        atPath: app.appendingPathComponent("Contents/Library/LaunchAgents/com.currents.owner.plist").path
    ))
}

/// Runs `xcrun` with `arguments` and returns its standard output, after
/// checking that it exits 0. OwnerHostTests uses it too.
func xcrun(_ arguments: [String]) throws -> String {
    let child = Process()
    let output = Pipe()
    child.executableURL = URL(fileURLWithPath: "/usr/bin/xcrun")
    child.arguments = arguments
    child.standardOutput = output
    try child.run()
    let bytes = output.fileHandleForReading.readDataToEndOfFile()
    child.waitUntilExit()
    #expect(child.terminationStatus == 0, "xcrun \(arguments.joined(separator: " "))")
    return String(decoding: bytes, as: UTF8.self)
}
#endif
