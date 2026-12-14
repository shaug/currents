#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-037: the review inbox over the review journey the Rust test
// `cur_037_native_fixtures` records. This test opens no dataset.

/// `fixtures/native/v1/review-journey.json`, each pair's parsed request and
/// each response's `value`.
private func reviewJourney() throws -> (URL, [NSDictionary], [NSDictionary]) {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/review-journey.json").standardized
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let requests = pairs.compactMap { $0["request"] as? NSDictionary }
    return (url, requests, pairs.compactMap { $0.value(forKeyPath: "response.value") as? NSDictionary })
}

@MainActor @Test func cur_037_2() async throws {
    let (url, requests, answers) = try reviewJourney()
    let link = try FixtureLink(contentsOf: url)
    let read = ReadClient(link: link, clock: { Date(timeIntervalSince1970: 1_794_744_000) })
    let directory = DirectoryModel(read: read)
    let settings = try #require(UserDefaults(suiteName: "cur_037_2-\(UUID())"))
    let review = ReviewModel(read: read, directory: directory, settings: settings)
    let end = CivilDate(year: 2026, month: 11, day: 15)
    await review.load(effectiveEnd: end)
    let names = try #require(directory.reading.value)
    let dollars = try #require(names.units.first { $0.nativeCode == "USD" })

    // The words each fixture item's row holds: an unreviewed leg's account,
    // `AmountText` amount, dates and values named from the directory, or a
    // record's disposition and reason.
    let named = { (id: Any) -> String? in
        (names.parties + names.categories + names.tags).first { $0.id.uuidString.lowercased() == id as? String }?.text
    }
    let words = { (item: NSDictionary) throws -> [String] in
        let value = try #require(item["value"] as? NSDictionary)
        guard item["kind"] as? String == "Unreviewed" else {
            let count = (value["targets"] as? [Any])?.count ?? 0
            return ["\(value["disposition"] ?? "?"); reason \(value["reason"] ?? "?"); \(count) \(count == 1 ? "target" : "targets")"]
        }
        let amount = try JSONDecoder().decode(Amount.self, from: JSONSerialization.data(withJSONObject: value["amount"] ?? [:]))
        let field = { (path: String) in value.value(forKeyPath: "values.\(path).value.value.value").flatMap(named) ?? "Unknown" }
        let tags = (value.value(forKeyPath: "values.tags.value.tags") as? [String] ?? []).compactMap(named)
        let description = (value.value(forKeyPath: "values.description.value") as? String).map { "description \($0)" }
        return [
            "Synthetic checking; \(AmountText.render(amount, unit: dollars));",
            "effective \(value.value(forKeyPath: "effective.civil") ?? "?"); posted \(value.value(forKeyPath: "posting.civil") ?? "?");",
            "party \(field("party")); category \(field("category")); tags \(tags.isEmpty ? "Unknown" : tags.joined(separator: ", "));",
            description ?? "no description",
        ]
    }
    // The rows list the answer's items in order, each with its words.
    let lists = { (answer: Int) throws -> Bool in
        let items = try #require(answers[answer].value(forKeyPath: "output.value.items") as? [NSDictionary])
        let rows = review.reading.value ?? []
        let ids = items.compactMap { ($0.value(forKeyPath: "value.leg") ?? $0.value(forKeyPath: "value.id")) as? String }
        return try rows.map { $0.id.uuidString.lowercased() } == ids
            && zip(rows, items).allSatisfy { row, item in try words(item).allSatisfy { row.text.contains($0) } }
    }
    #expect(try lists(1))
    let rows = review.reading.value ?? []
    #expect(rows.contains { $0.text.hasSuffix("party Corner Cafe; category Unknown; tags Unknown; description CORNER CAFE") })
    #expect(rows.contains { $0.text.contains("party Harbor Books; category Dining; tags Gifts; no description") })
    #expect(rows.contains { $0.text == "Flagged; reason Synthetic: unknown merchant; 1 target" })

    // Each filter sends the fixture's filter and lists its answer's items.
    #expect(review.setThreshold("100", unit: dollars.unitID))
    let filters: [(Int, (inout ReviewFilter) -> Void)] = [
        (2, { $0.newCounterparty = true }), (3, { $0.suspectedDuplicate = true }),
        (4, { $0.overThreshold = true }), (5, { $0.dispositions = [.flagged] }),
    ]
    for (answer, set) in filters {
        review.filter = ReviewFilter()
        set(&review.filter)
        await review.load(effectiveEnd: end)
        let sent = await link.requests.last.flatMap { try? JSONSerialization.jsonObject(with: $0) as? NSDictionary }
        #expect(sent == requests[answer])
        #expect(try lists(answer))
    }
    #expect(await link.requests.count == requests.count)
}
#endif
