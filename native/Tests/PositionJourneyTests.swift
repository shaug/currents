#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-037: the position rows' model over the position journey the Rust
// test `cur_037_native_fixtures` records. This test opens no dataset.

/// The parsed `fixtures/native/v1/position-journey.json` and its link.
private func positionJourney() throws -> ([NSDictionary], FixtureLink) {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/position-journey.json").standardized
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    return (pairs, try FixtureLink(contentsOf: url))
}

/// The value at `path` in `object`, as `T`.
private func journeyValue<T>(_ object: Any?, _ path: String) throws -> T {
    try #require((object as? NSDictionary)?.value(forKeyPath: path) as? T)
}

/// An owner link whose directory lists 257 components and whose every query
/// answers an empty position with an exact aggregate.
private actor PagedPositionLink: OwnerLink {
    private(set) var sent: [Data] = []
    func connect() -> UUID { UUID() }
    var session: UUID? { nil }
    func create() -> SetupCode { .ok }
    func unlock(reason: String) -> SetupCode { .ok }

    func send(_ request: Data) -> OwnerAnswer {
        sent.append(request)
        let id = { (n: Int) in String(format: "00000000-0000-0000-0000-%012d", n) }
        let basis = #""dataset_id": "\#(id(1000))", "through_commit": "1", "query_semantics_version": 1, "selection_policy_version": 1, "unit_catalog_version": 1"#
        let entries = [#"{"kind": "Unit", "value": {"exponent": 2, "kind": "Currency", "native_code": "USD", "unit_id": "\#(id(1))"}}"#] + (1 ... 257).map {
            #"{"kind": "Component", "value": {"account_class": "Asset", "account_id": "\#(id($0))", "component_id": "\#(id($0))", "display_name": "Synthetic \#($0)", "lifecycle": "Open", "unit_id": "\#(id(1))"}}"#
        }
        let lists = ["assertions", "manual_assertions", "movements", "anchored_balance", "selected_basis", "pending", "freshness", "coverage", "discrepancies", "missing_inputs", "conversions"]
        let directory = #"{"kind": "Directory", "value": {\#(basis), "entries": [\#(entries.joined(separator: ","))], "health": ["healthy"], "next_cursor": null, "processed_head": "1"}}"#
        let position = #"{"kind": "Query", "value": {"processed_head": "1", "health": ["healthy"], "basis": {\#(basis), "effective_scope": {"start": null, "end": "2026-11-15", "basis": "Effective"}, "evaluation_instant": "2026-11-15T12:00:00Z"}, "output": {"kind": "Position", "value": {\#(lists.map { "\"\($0)\": []" }.joined(separator: ", ")), "aggregate": {"kind": "Exact", "value": {"coefficient": "1", "scale": 0, "unit_id": "\#(id(1))"}}}}}}"#
        let kind = (try? JSONSerialization.jsonObject(with: request) as? NSDictionary)?["kind"] as? String
        return .response(Data((kind == "Directory" ? directory : position).utf8))
    }
}

/// Past 256 components the model sends two queries at one basis and writes
/// one household row with no total.
@MainActor private func pagedHousehold() async throws {
    let link = PagedPositionLink()
    let read = ReadClient(link: link, clock: { Date(timeIntervalSince1970: 1_794_744_000) })
    let positions = PositionModel(read: read, directory: DirectoryModel(read: read))
    await positions.load(effectiveEnd: CivilDate(year: 2026, month: 11, day: 15))
    let rows = try #require(positions.reading.value)
    #expect(rows.count == 1 && rows[0].component == nil && rows[0].text.hasPrefix("Household total not shown"))
    let queries = try await link.sent.dropFirst().map { try #require(JSONSerialization.jsonObject(with: $0) as? NSDictionary) }
    let scopes: [[String]] = try queries.map { try journeyValue($0, "value.value.scope.components") }
    let bases: [NSDictionary] = try queries.map { try journeyValue($0, "value.value.basis") }
    #expect(scopes.map(\.count) == [256, 1] && Set(bases).count == 1)
}

@MainActor @Test func cur_037_1() async throws {
    let (pairs, link) = try positionJourney()
    let noon: @Sendable () -> Date = { Date(timeIntervalSince1970: 1_794_744_000) }
    let read = ReadClient(link: link, clock: noon)
    let directory = DirectoryModel(read: read)
    let positions = PositionModel(read: read, directory: directory)
    await positions.load(effectiveEnd: CivilDate(year: 2026, month: 11, day: 15))
    let names = try #require(directory.reading.value)
    let rows = try #require(positions.reading.value)

    // The directory request, then queries at one basis whose scopes name
    // every component once.
    let components = names.accounts.flatMap(\.components)
    let sent = try await link.requests.map { try #require(JSONSerialization.jsonObject(with: $0) as? NSDictionary) }
    #expect(try journeyValue(sent.first, "kind") as String == "Directory")
    let scopes: [[String]] = try sent.dropFirst().map { try journeyValue($0, "value.value.scope.components") }
    #expect(scopes.joined().map { $0.uppercased() } == components.map(\.id.uuidString))
    let bases: [NSDictionary] = try sent.dropFirst().map { try journeyValue($0, "value.value.basis") }
    #expect(Set(bases).count == 1)
    try await pagedHousehold()

    // Each row's amount is the amount the answer selects, written by
    // `AmountText`.
    let answer: NSDictionary = try journeyValue(pairs[1]["response"], "value.output.value")
    let selected: [String] = try journeyValue(answer, "selected_basis")
    let listed = try (journeyValue(answer, "assertions") as [NSDictionary]) + journeyValue(answer, "manual_assertions")
    let row = { (name: String) throws -> PositionRow in
        let component = try #require(components.first { $0.displayName == name })
        return try #require(rows.first { $0.component == component.id })
    }
    for component in components {
        let chosen = listed.first { $0["component"] as? String == component.id.uuidString.lowercased() && selected.contains($0["id"] as? String ?? "") }
        let amount = try chosen.map { try JSONDecoder().decode(Amount.self, from: JSONSerialization.data(withJSONObject: $0["amount"] ?? [:])) }
        let unit = try #require(names.units.first { $0.nativeCode == component.unitCode })
        #expect(try row(component.displayName).amount == amount.map { AmountText.render($0, unit: unit) })
    }
    let dollars = try #require(names.units.first { $0.nativeCode == "USD" })
    let money = { (path: String) throws -> String in
        let amount = try JSONSerialization.data(withJSONObject: journeyValue(answer, path) as NSDictionary)
        return AmountText.render(try JSONDecoder().decode(Amount.self, from: amount), unit: dollars)
    }
    let household = try #require(rows.last { $0.component == nil })
    #expect(try household.text.hasPrefix("Household known subtotal: \(money("aggregate.value.known"))"))
    for omitted in try journeyValue(answer, "aggregate.value.omitted") as [NSDictionary] {
        let name = try #require(components.first { $0.id.uuidString.lowercased() == omitted["component"] as? String })
        let reason = (omitted["reason"] as? String ?? "?").replacingOccurrences(of: "_", with: " ")
        #expect(household.text.contains("\(name.displayName) (\(reason))"))
    }

    // Stale, conflict, unknown opening and the rate's freshness sit in
    // the row beside the amount.
    #expect(try row("Synthetic savings").text.contains("Stale after 7 days"))
    #expect(try row("Synthetic joint account").text.contains("Conflict between 700.00 USD and 750.00 USD"))
    #expect(try row("Synthetic card").text.contains("No selected balance. Unknown opening"))
    #expect(try row("Synthetic euro account").text.contains("Rate 1.10 USD per EUR observed 2026-11-10. Fresh within 30 days"))
}
#endif
