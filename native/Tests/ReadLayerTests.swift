#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-037: the read layer over the Rust-recorded fixture. This test opens no
// dataset.

/// `fixtures/native/v1/<name>` in this checkout.
private func fixture(_ name: String) -> URL {
    URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/\(name)").standardized
}

/// The output a probe query reads.
private struct Probe: QueryOutput, Equatable {
    static let kind = "Position"
    let amount: Amount
}

@MainActor @Test func cur_037_read_parity() async throws {
    let url = fixture("directory.json")
    let link = try FixtureLink(contentsOf: url)
    let read = ReadClient(link: link)
    let model = DirectoryModel(read: read)
    #expect(model.reading == .loading)
    await model.load()
    guard case .current(let directory, let basis, let health) = model.reading else {
        Issue.record("reading \(model.reading)")
        return
    }
    #expect(health == [.healthy] && basis.throughCommit == 5 && basis.effectiveScope.end == nil)

    // The fixture's answer lists one component per account, so each
    // account's name and unit code are its component's.
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let response = try #require(pairs.first?["response"] as? NSDictionary)
    let entries = try #require(response.value(forKeyPath: "value.entries") as? [NSDictionary])
    let values = entries.compactMap { $0["value"] as? NSDictionary }
    let codes = Dictionary(uniqueKeysWithValues: values.compactMap { value in
        (value["native_code"] as? String).map { (value["unit_id"] as? String ?? "", $0) }
    })
    let components = values.filter { $0["display_name"] != nil }
    #expect(components.count == 3)
    #expect(directory.accounts.map(\.displayName) == components.map { $0["display_name"] as? String ?? "" })
    #expect(directory.accounts.map { $0.components.map(\.unitCode) }
        == components.map { [codes[$0["unit_id"] as? String ?? ""] ?? ""] })
    #expect(directory.parties.map(\.text) == ["Corner Cafe"] && directory.categories.map(\.text) == ["Dining"])

    let requests = pairs.compactMap { $0["request"] as? NSDictionary }
    let sent = await link.requests
    #expect(!sent.isEmpty)
    for request in sent {
        let object = try #require(JSONSerialization.jsonObject(with: request) as? NSDictionary)
        #expect(requests.contains(object))
    }

    let dollars = try #require(directory.units.first { $0.nativeCode == "USD" })
    let render = { (coefficient: String, scale: Int) in
        AmountText.render(try JSONDecoder().decode(Amount.self, from: Data("""
        {"coefficient": "\(coefficient)", "scale": \(scale), "unit_id": "\(dollars.unitID.uuidString)"}
        """.utf8)), unit: dollars)
    }
    #expect(try render("170141183460469231731687303715884105727", 2) == "1701411834604692317316873037158841057.27 USD")
    #expect(try render("-5", 2) == "-0.05 USD")
    #expect(try render("94125", 1) == "9412.50 USD")

    // The fixture holds no query, so the link answers `failed(1)`, and the
    // reading keeps only the earlier commit.
    let probe = ReadQuery<Probe>(kind: "QueryPosition", fields: ["scope": ["kind": "All"]])
    let failed = await read.query(probe, effectiveEnd: CivilDate(year: 2026, month: 11, day: 30))
    #expect(failed == .notCurrent(.unreadable, lastCommit: 5))
    #expect(await link.requests.count == sent.count + 1)
}
#endif
