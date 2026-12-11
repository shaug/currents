#if os(macOS)
import CurrentsEngine
import Foundation
import Testing

/// Creates, closes, reopens and closes a synthetic dataset through the Rust
/// engine, under a temporary `Library/Application Support`.
@Test func cur_034_engine_opens_and_closes() async throws {
    let home = FileManager.default.temporaryDirectory
        .appendingPathComponent("currents-engine-\(UUID().uuidString)")
    let support = home.appendingPathComponent("Library/Application Support")
    try FileManager.default.createDirectory(at: support, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: home) }
    func request(_ mode: String) throws -> Data {
        try JSONSerialization.data(withJSONObject: [
            "application_support": support.path,
            "dataset_id": "00000000-0000-0000-0000-000003400004",
            "key_id": String(repeating: "10", count: 16),
            "mode": mode
        ])
    }
    let key = Data(repeating: 0x10, count: 32)
    let otherKey = Data(repeating: 0x20, count: 32)
    let engine = EngineActor()

    try await engine.open(request: request("Create"), key: key)
    await engine.close()
    try await engine.open(request: request("Open"), key: key)
    await engine.close()
    let clock = ContinuousClock()
    let secondClose = await clock.measure { await engine.close() }
    #expect(secondClose < .seconds(1))

    await #expect(throws: EngineError.self) {
        try await engine.open(request: request("Open"), key: otherKey)
    }
    try await engine.open(request: request("Open"), key: key)
    await engine.close()
}
#endif
