#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-037: the register over the Rust-recorded register journey and a
// scripted owner link. These tests open no dataset.

/// The instant and day the journey's reads name: 15 November at noon UTC.
private let registerNoon: @Sendable () -> Date = { Date(timeIntervalSince1970: 1_794_744_000) }
private let registerDay = CivilDate(year: 2026, month: 11, day: 15)

/// The register's words for one fixture item, as the journey's directory
/// names them, with its date on `basis` unless `dated` is false.
private func registerWords(_ item: NSDictionary, basis: String, dated: Bool, _ names: Directory) throws -> String {
    let name = { (value: Any?, listed: [DirectoryOrganization]) -> String in
        let value = value as? NSDictionary
        switch value?["kind"] as? String {
        case "Known":
            let id = try #require(value?.value(forKeyPath: "value.value.value") as? String)
            return try #require(listed.first { $0.id == UUID(uuidString: id) }).text
        case let kind?: return kind
        case nil: return "missing"
        }
    }
    let values = try #require(item["values"] as? NSDictionary)
    let amountJSON = try JSONSerialization.data(withJSONObject: try #require(item.value(forKeyPath: "amount.value")))
    let amount = try JSONDecoder().decode(Amount.self, from: amountJSON)
    let unit = try #require(names.units.first { $0.unitID == amount.unitID })
    let account = try #require(names.accounts.first { $0.id == UUID(uuidString: item["account"] as? String ?? "") })
    let count = (item["evidence"] as? [Any])?.count ?? 0
    return [
        dated ? try #require(item.value(forKeyPath: "\(basis.lowercased()).civil") as? String) : "Unknown date",
        account.displayName, AmountText.render(amount, unit: unit),
        try name(values["party"], names.parties), try name(values["category"], names.categories),
        try #require(values.value(forKeyPath: "description.value") as? String),
        "\(count) evidence \(count == 1 ? "record" : "records")"
    ].joined(separator: ", ")
}

/// An owner link that answers its sends in order from a fixed list, and
/// `failed(99)` past its end.
private actor RegisterLink: OwnerLink {
    private let answers: [Data]
    private(set) var sent: [Data] = []

    init(_ answers: [Data]) { self.answers = answers }

    func connect() -> UUID { UUID() }
    var session: UUID? { nil }

    func send(_ request: Data) -> OwnerAnswer {
        sent.append(request)
        return sent.count <= answers.count ? .response(answers[sent.count - 1]) : .failed(99)
    }

    func create() -> SetupCode { .ok }
    func unlock(reason: String) -> SetupCode { .ok }
}

@MainActor @Test func cur_037_history_register() async throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/history-journey.json").standardized
    let link = try FixtureLink(contentsOf: url)
    let read = ReadClient(link: link, clock: registerNoon)
    let directory = DirectoryModel(read: read)
    let model = HistoryModel(read: read, directory: directory, today: registerDay)
    await directory.load()
    let names = try #require(directory.reading.value)
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let queries = pairs.filter { $0.value(forKeyPath: "request.kind") as? String == "Query" }
    #expect(queries.count == 7)

    // Each recorded query's rows are its items' words in the answer's order.
    var registers: [Register] = []
    for pair in queries {
        let filter = try #require(pair.value(forKeyPath: "request.value.value.filter") as? NSDictionary)
        let dates = try #require(filter["dates"] as? NSDictionary)
        let basis = try #require(dates["basis"] as? String)
        model.filter = RegisterFilter()
        for (field, key) in [(RegisterField.account, "accounts"), (.party, "parties"), (.category, "categories"), (.tag, "tags")] {
            model.filter.ids[field] = (filter[key] as? [String] ?? []).compactMap(UUID.init(uuidString:))
        }
        model.filter.start = (dates["start"] as? String).flatMap(CivilDate.init(text:))
        model.filter.end = (dates["end"] as? String).flatMap(CivilDate.init(text:))
        model.filter.basis = try #require(RegisterBasis(rawValue: basis))
        await model.load()
        guard case .current(let register, _, _) = model.reading else {
            Issue.record("reading \(model.reading)")
            return
        }
        let output = try #require(pair.value(forKeyPath: "response.value.output.value") as? NSDictionary)
        let items = try #require(output["items"] as? [NSDictionary])
        let unknown = try #require(output["unknown_date_bucket"] as? [NSDictionary])
        #expect(try register.dated.map(\.text) == items.map { try registerWords($0, basis: basis, dated: true, names) })
        #expect(try register.unknownDate.map(\.text) == unknown.map { try registerWords($0, basis: basis, dated: false, names) })
        #expect(register.incomplete.count == (output["incomplete_buckets"] as? [Any])?.count)
        registers.append(register)
    }
    // Unfiltered, checking, Dining, Gifts, posting basis, the expense
    // account in a range no source covers, and checking in one without legs.
    let (all, category, posting, uncovered, none) = (registers[0], registers[2], registers[4], registers[5], registers[6])
    #expect(all.dated.contains { $0.text.contains("-100.00 USD, Unknown, Split") })
    #expect(category.dated.contains { $0.text.contains("-60.00 USD, Unknown, Split") })
    #expect(!category.dated.contains { $0.text.contains("-100.00 USD") })
    let unposted = try #require(all.dated.first { $0.text.contains("SYNTHETIC SHOP 4010") }).id
    #expect(posting.unknownDate.map(\.id) == [unposted] && !posting.dated.contains { $0.id == unposted })
    #expect(all.incomplete.map(\.text) == ["Synthetic dining, 2026-11-01 to 2026-11-30 by effective date, incomplete"])
    #expect(all.empty == nil && uncovered.empty?.contains("unavailable") == true)
    #expect(uncovered.incomplete.count == 1 && none.incomplete.isEmpty)
    #expect(none.empty?.contains("no matching legs") == true)

    // Typing part of a name lists only the categories that contain it, and
    // choosing one sends the recorded category filter.
    #expect(model.matches("DIN", kind: .category).map(\.name) == ["Dining"])
    #expect(model.matches("r", kind: .category).map(\.name) == ["Groceries"])
    let dining = try #require(model.matches("din", kind: .category).first)
    model.filter = RegisterFilter()
    (model.filter.start, model.filter.end) = (CivilDate(text: "2026-11-01"), CivilDate(text: "2026-11-30"))
    model.filter.ids[.category] = [dining.id]
    await model.load()
    let requests = await link.requests
    let sent = try #require(requests.last)
    let recorded = try #require(queries[2]["request"] as? NSDictionary)
    #expect(try #require(JSONSerialization.jsonObject(with: sent) as? NSDictionary) == recorded)
    #expect(model.reading.value?.dated.map(\.text) == category.dated.map(\.text))

    // A later page reads at the first page's basis and filter after the
    // directory's head moves.
    let answer = { (index: Int, changes: [String: Any]) throws -> Data in
        let file = try JSONSerialization.jsonObject(with: Data(contentsOf: url), options: .mutableContainers)
        let response = try #require((file as? [NSDictionary])?[index]["response"] as? NSMutableDictionary)
        for (path, value) in changes { response.setValue(value, forKeyPath: "value.\(path)") }
        return try JSONSerialization.data(withJSONObject: response)
    }
    let head = try #require(UInt64(pairs[0].value(forKeyPath: "response.value.through_commit") as? String ?? ""))
    let moved = String(head + 1)
    let paged = RegisterLink([
        try answer(0, [:]), try answer(1, ["output.value.next_cursor": "page-2"]),
        try answer(0, ["through_commit": moved, "processed_head": moved]), try answer(4, ["processed_head": moved])
    ])
    let pagedRead = ReadClient(link: paged, clock: registerNoon)
    let pagedDirectory = DirectoryModel(read: pagedRead)
    let pages = HistoryModel(read: pagedRead, directory: pagedDirectory, today: registerDay)
    pages.filter.ids[.category] = [dining.id]
    await pages.load()
    #expect(pages.nextCursor == "page-2")
    await pagedDirectory.load()
    pages.filter = RegisterFilter()
    await pages.nextPage()
    let pagedSent = await paged.sent
    #expect(pagedSent.count == 4)
    let firstPage = try #require(JSONSerialization.jsonObject(with: pagedSent[1], options: .mutableContainers) as? NSMutableDictionary)
    firstPage.setValue("page-2", forKeyPath: "value.value.filter.page_cursor")
    #expect(try #require(JSONSerialization.jsonObject(with: pagedSent[3]) as? NSDictionary) == firstPage)
    #expect(pages.reading.value?.dated.count == 7 && pages.nextCursor == nil)
}
#endif
