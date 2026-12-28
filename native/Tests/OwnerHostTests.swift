#if os(macOS)
@testable import CurrentsEngine
@testable import CurrentsOwner
import Foundation
import Testing

// CUR-035: the owner process's one-owner lock, its shutdown order and its
// bundle. All data is synthetic.

/// `CurrentsStatus_Refused`.
private let refused = EngineError.status(3)

/// The real engine, counting the closes that have returned.
private actor CountingEngine: DatasetEngine, SessionEngine, NoBackups {
    let engine = EngineActor()
    private(set) var closed = 0

    func open(request: Data, key: Data) async throws { try await engine.open(request: request, key: key) }
    func bind(_ session: HostSession) async throws -> EngineSession { try await engine.bind(session) }
    func revoke(_ session: EngineSession) async { await engine.revoke(session) }
    func send(_ request: Data, on session: EngineSession) async -> EngineAnswer { await engine.send(request, on: session) }
    func pendingApproval(_ lookup: Data, on session: EngineSession) async -> Data? { nil }
    func approve(_ approval: Data, on session: EngineSession) async -> Bool { false }
    func maintain(_ request: Data, on session: EngineSession) async -> EngineAnswer {
        await engine.maintain(request, on: session)
    }

    nonisolated func beginLock() { engine.beginLock() }

    func close() async {
        await engine.close()
        closed += 1
    }
}

/// Holds the first `pass()` until `release()`; later calls pass at once.
private actor Gate {
    private(set) var holding = false
    private var used = false
    private var held: CheckedContinuation<Void, Never>?

    func pass() async {
        guard !used else { return }
        (used, holding) = (true, true)
        await withCheckedContinuation { held = $0 }
    }

    func release() {
        holding = false
        held?.resume()
    }
}

extension OwnerHost {
    fileprivate func hold(at gate: Gate) { afterAccept = { await gate.pass() } }
}

private func start(_ host: OwnerHost, on support: URL) async -> Result<Void, any Error> {
    do {
        return .success(try await host.start(applicationSupport: support))
    } catch {
        return .failure(error)
    }
}

private func mode(_ url: URL) throws -> Int? {
    (try FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? NSNumber)?.intValue
}

@Test func cur_035_single_owner() async throws {
    let rig = try Rig()
    let support = rig.location.applicationSupport
    let hosts = (0..<3).map { _ in OwnerHost(vault: KeychainKeyVault(keychain: rig.keychain), engine: FakeEngine()) }

    async let first = start(hosts[0], on: support)
    async let second = start(hosts[1], on: support)
    let results = await [first, second]
    let started = results.indices.filter { if case .success = results[$0] { true } else { false } }
    #expect(started.count == 1)
    for case .failure(let error) in results {
        #expect(error as? OwnerError == .alreadyRunning)
    }

    let currents = support.appendingPathComponent("Currents")
    #expect(try mode(currents) == 0o700)
    #expect(try mode(currents.appendingPathComponent("owner.lock")) == 0o600)

    await hosts[try #require(started.first)].shutdown()
    try await hosts[2].start(applicationSupport: support)
    await hosts[2].shutdown()
}

@Test func cur_035_owner_shutdown() async throws {
    let rig = try Rig()
    let support = rig.location.applicationSupport
    let engine = CountingEngine()
    let host = OwnerHost(vault: KeychainKeyVault(keychain: rig.keychain), engine: engine)
    try await host.start(applicationSupport: support)
    try await host.create()
    let location = try #require(await host.coordinator.openDataset?.location)

    // While the owner holds the dataset, another engine cannot open it.
    let key = try #require(rig.keychain.items.first?.secret)
    let request = try JSONSerialization.data(withJSONObject: [
        "application_support": support.path,
        "dataset_id": location.datasetID.uuidString.lowercased(),
        "key_id": location.keyID.keyHex,
        "mode": "Open"
    ])
    let other = EngineActor()
    await #expect(throws: refused) { try await other.open(request: request, key: key) }

    await host.shutdown()
    #expect(await engine.closed == 1)
    let again = await ContinuousClock().measure { await host.shutdown() }
    #expect(again < .seconds(1))
    #expect(await engine.closed == 1)

    let next = OwnerHost(vault: KeychainKeyVault(keychain: rig.keychain), engine: FakeEngine())
    try await next.start(applicationSupport: support)
    try await other.open(request: request, key: key)
    await other.close()
    await next.shutdown()
}

@Test func cur_035_owner_shutdown_race() async throws {
    let rig = try Rig()
    let support = rig.location.applicationSupport
    let reason = "Open the synthetic dataset"
    let host = OwnerHost(vault: KeychainKeyVault(keychain: rig.keychain), engine: rig.engine)
    try await host.start(applicationSupport: support)

    // Shutdown begins while an accepted create waits to reach the coordinator.
    let gate = Gate()
    await host.hold(at: gate)
    let create = Task { try await host.create() }
    try await until { await gate.holding }
    let shutdown = Task { await host.shutdown() }
    try await until { await host.waitsForAccepted }

    // An unlock that arrives after shutdown begins never reaches the engine.
    await #expect(throws: OwnerError.notRunning) { try await host.unlock(reason: reason) }
    #expect(await rig.engine.opens == 0)

    await gate.release()
    try await create.value
    await shutdown.value
    #expect(await host.coordinator.openDataset == nil)
    #expect(await rig.engine.opens == 1)
    #expect(await rig.engine.closed == 1)

    let next = OwnerHost(vault: KeychainKeyVault(keychain: rig.keychain), engine: FakeEngine())
    try await next.start(applicationSupport: support)
    await next.shutdown()
}

@Test func cur_035_owner_bundle() throws {
    let products = try #require(ProcessInfo.processInfo.environment["CURRENTS_BUILT_PRODUCTS_DIR"])
    let app = URL(fileURLWithPath: products).appendingPathComponent("CurrentsApp.app")
    let plist = try Data(contentsOf: app.appendingPathComponent("Contents/Library/LaunchAgents/com.currents.owner.plist"))
    let agent = try #require(PropertyListSerialization.propertyList(from: plist, format: nil) as? [String: Any])
    #expect(agent["Label"] as? String == "com.currents.owner")
    #expect((agent["MachServices"] as? [String: Any])?.keys.sorted() == ["com.currents.owner"])
    #expect(agent["RunAtLoad"] == nil)
    #expect(agent["KeepAlive"] == nil)

    // The program is an executable file inside the bundle.
    let program = try #require(agent["BundleProgram"] as? String)
    let executable = app.appendingPathComponent(program).standardizedFileURL
    #expect(executable.path.hasPrefix(app.standardizedFileURL.path + "/"))
    #expect(FileManager.default.isExecutableFile(atPath: executable.path))
}

/// Runs `executable` with `arguments` and `input`, or no input, and answers
/// its exit status and standard output, or nil when it still runs after ten
/// seconds.
func exited(_ executable: URL, _ arguments: [String], input: Data? = nil) throws -> (status: Int32, output: Data)? {
    let child = Process()
    let output = Pipe()
    let stdin = Pipe()
    child.executableURL = executable
    child.arguments = arguments
    child.standardInput = input == nil ? FileHandle.nullDevice : stdin
    child.standardOutput = output
    child.standardError = FileHandle.nullDevice
    try child.run()
    if let input {
        stdin.fileHandleForWriting.write(input)
        try stdin.fileHandleForWriting.close()
    }
    let deadline = Date.now.addingTimeInterval(10)
    while child.isRunning, Date.now < deadline { Thread.sleep(forTimeInterval: 0.05) }
    guard !child.isRunning else {
        child.terminate()
        child.waitUntilExit()
        return nil
    }
    return (child.terminationStatus, output.fileHandleForReading.readDataToEndOfFile())
}

// CUR-036: the bundled authorization helper. The synthetic build has no
// team ID, so the helper refuses every owner before it sends a message.
@Test func cur_036_helper_bundle() throws {
    let products = try #require(ProcessInfo.processInfo.environment["CURRENTS_BUILT_PRODUCTS_DIR"])
    let app = URL(fileURLWithPath: products).appendingPathComponent("CurrentsApp.app")
    let helper = app.appendingPathComponent("Contents/MacOS/currents-approve").standardizedFileURL
    #expect(helper.path.hasPrefix(app.standardizedFileURL.path + "/"))
    #expect(FileManager.default.isExecutableFile(atPath: helper.path))

    let usage = try #require(try exited(helper, []))
    #expect(usage.status == EX_USAGE)
    #expect(usage.output.isEmpty)

    let ids = [UUID(), UUID()].map { $0.uuidString.lowercased() }
    let refused = try #require(try exited(helper, ["--session", ids[0], "--command", ids[1]]))
    #expect(refused.status == EX_UNAVAILABLE)
    #expect(refused.output.isEmpty)
}

// CUR-039: the bundled `currents` command. The synthetic build has no team
// ID, so it refuses every owner before it sends a message.
@Test func cur_039_cli_bundle() throws {
    let products = try #require(ProcessInfo.processInfo.environment["CURRENTS_BUILT_PRODUCTS_DIR"])
    let app = URL(fileURLWithPath: products).appendingPathComponent("CurrentsApp.app")
    let cli = app.appendingPathComponent("Contents/MacOS/currents").standardizedFileURL
    #expect(FileManager.default.isExecutableFile(atPath: cli.path))

    let usage = try #require(try exited(cli, []))
    #expect(usage.status == EX_USAGE)
    #expect(usage.output.isEmpty)
    #expect(try #require(try exited(cli, ["query"], input: Data("{}".utf8))).status == EX_UNAVAILABLE)
    let names = try xcrun(["nm", "-j", cli.path]).split(separator: "\n")
    #expect(!names.isEmpty)
    #expect(!names.contains { $0.hasPrefix("_currents_") })
}
#endif
