#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-037: the review inbox over the review journey the Rust test
// `cur_037_native_fixtures` records, a fake helper that approves, and a
// scripted link for paging. These tests open no dataset.

/// `fixtures/native/v1/review-journey.json`, each pair's parsed request and
/// each response's `value`.
private func reviewJourney() throws -> (URL, [NSDictionary], [NSDictionary]) {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/review-journey.json").standardized
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let requests = pairs.compactMap { $0["request"] as? NSDictionary }
    return (url, requests, pairs.compactMap { $0.value(forKeyPath: "response.value") as? NSDictionary })
}

/// A helper that waits for `release()` and then answers `approved`.
private actor HeldHelper: ApprovalLauncher {
    private var gate: CheckedContinuation<Void, Never>?

    func run(session: UUID, command: UUID) async -> HelperOutcome {
        await withCheckedContinuation { gate = $0 }
        return .approved
    }

    func release() {
        gate?.resume()
        gate = nil
    }

    var waiting: Bool { gate != nil }
}

/// A link that answers its scripted answers in order, `failed(99)` after
/// the last, and records each request.
private actor ScriptedLink: OwnerLink {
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

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

@MainActor @Test func cur_037_2() async throws {
    let (url, requests, answers) = try reviewJourney()
    let link = try FixtureLink(contentsOf: url)
    let read = ReadClient(link: link, clock: { Date(timeIntervalSince1970: 1_794_744_000) })
    let directory = DirectoryModel(read: read)
    let flow = CommandFlow(read: read, link: link, launcher: HeldHelper())
    let settings = try #require(UserDefaults(suiteName: "cur_037_2-\(UUID())"))
    let review = ReviewModel(read: read, directory: directory, flow: flow, settings: settings)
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
    #expect(await link.requests.count == 6)
}

@MainActor @Test func cur_037_2_mark() async throws {
    let (url, requests, answers) = try reviewJourney()
    // The app's Debug fixture mode: the fixture's clock, effective end and
    // command IDs.
    let link = try FixtureLink(contentsOf: url)
    let instant = try #require(link.instant)
    let end = try #require(link.end)
    let read = ReadClient(link: link, clock: { instant })
    let directory = DirectoryModel(read: read)
    let helper = HeldHelper()
    var commands = link.commands.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: helper, newID: { commands.next() ?? UUID() })
    let settings = try #require(UserDefaults(suiteName: "cur_037_2_mark-\(UUID())"))
    let review = ReviewModel(read: read, directory: directory, flow: flow, settings: settings)
    let positions = PositionModel(read: read, directory: directory)
    let ids = { (answer: Int) in
        (answers[answer].value(forKeyPath: "output.value.items") as? [NSDictionary] ?? [])
            .compactMap { ($0.value(forKeyPath: "value.leg") ?? $0.value(forKeyPath: "value.id")) as? String }
    }
    await review.load(effectiveEnd: end)
    await positions.load(effectiveEnd: end)
    let before = try #require(positions.reading.value)
    #expect(before.contains { $0.text.hasPrefix("Synthetic checking.") && $0.text.contains("Movements: 6") })

    // Flagging the 250.00 USD leg sends one `Preview` and, once the helper
    // approves, one `Submit`. Until then Close keeps the command, sends
    // nothing and says why.
    let large = try #require(review.reading.value?.first { $0.text.contains("-250.00 USD") })
    review.selection = [large.id]
    let loaded = await link.requests.count
    await review.mark(.flagged, reason: "Synthetic: larger than usual")
    #expect(flow.state == .previewed)
    let approving = Task { await flow.approve() }
    while !(await helper.waiting) { try await Task.sleep(for: .milliseconds(1)) }
    let hold = flow.close()
    #expect(hold != nil && hold == CommandState.approving.holdReason)
    #expect(flow.state == .approving)
    #expect(await link.requests.count == loaded + 1)
    await helper.release()
    await approving.value
    #expect(flow.state == .committed(13))
    let marked = await link.requests[loaded...].compactMap(object)
    #expect(marked == [requests[7], requests[8]])
    #expect(marked.map { $0["kind"] as? String } == ["Preview", "Submit"])
    #expect(marked.last?.value(forKeyPath: "value.authorization.approval") as? String == "helper")

    // The inbox reads at the new head and shows the leg's record; the
    // checking position is unchanged.
    await review.afterCommand()
    #expect(flow.close() == nil)
    #expect(flow.state == .idle)
    #expect(review.reading.basis?.throughCommit == 13)
    #expect(review.reading.value?.map { $0.id.uuidString.lowercased() } == ids(10))
    #expect(review.reading.value?.contains {
        $0.targets == large.targets && $0.text == "Flagged; reason Synthetic: larger than usual; 1 target"
    } == true)
    await positions.load(effectiveEnd: end)
    #expect(positions.reading.basis?.throughCommit == 13)
    #expect(positions.reading.value == before)

    // From load to commit the flow sends only `Query`, `Preview` and
    // `Submit`, and each `Preview` and `Submit` holds the disposition.
    let sent = await link.requests[1 ..< loaded + 2].compactMap(object)
    #expect(sent.allSatisfy { ["Query", "Preview", "Submit"].contains($0["kind"] as? String ?? "") })
    #expect(sent.filter { $0["kind"] as? String != "Query" }.allSatisfy {
        ($0.value(forKeyPath: "value.operation.kind") ?? $0.value(forKeyPath: "value.body.operation.kind")) as? String
            == "SetReviewDisposition"
    })

    // After the correction, the inbox lists the new leg's amount as
    // unreviewed, as the fixture's answer does.
    await directory.load()
    await review.load(effectiveEnd: end)
    #expect(review.reading.basis?.throughCommit == 14)
    #expect(review.reading.value?.map { $0.id.uuidString.lowercased() } == ids(17))
    #expect(review.reading.value?.contains { $0.text.hasPrefix("Unreviewed; Synthetic checking; -15.00 USD;") } == true)

    // A reason of 1,025 bytes sends nothing and names the limit.
    let count = await link.requests.count
    review.selection = [large.id]
    await review.mark(.reviewed, reason: String(repeating: "r", count: 1_025))
    #expect(await link.requests.count == count)
    #expect(flow.state == .idle)
    #expect(review.refusal?.contains("1,024 bytes") == true)

    // Over a scripted link whose first inbox answer holds a cursor,
    // `nextPage()` sends that cursor at the same basis and adds the rows.
    let page = { (cursor: Any) throws -> Data in
        try JSONSerialization.data(withJSONObject: ["kind": "Query", "value": [
            "processed_head": "12", "health": ["healthy"], "basis": answers[1]["basis"] ?? [:],
            "output": ["kind": "Review", "value": ["items": answers[1].value(forKeyPath: "output.value.items") ?? [],
                                                   "next_cursor": cursor]],
        ]])
    }
    let scripted = ScriptedLink([
        try JSONSerialization.data(withJSONObject: ["kind": "Directory", "value": answers[0]]),
        try page("c1"), try page(NSNull()),
    ])
    let pagedRead = ReadClient(link: scripted, clock: { instant })
    let pagedFlow = CommandFlow(read: pagedRead, link: scripted, launcher: helper)
    let paged = ReviewModel(read: pagedRead, directory: DirectoryModel(read: pagedRead), flow: pagedFlow, settings: settings)
    await paged.load(effectiveEnd: end)
    #expect(paged.nextCursor == "c1")
    await paged.nextPage()
    let pages = await scripted.sent.compactMap(object)
    #expect(pages.count == 3 && paged.nextCursor == nil)
    #expect(pages[2].value(forKeyPath: "value.value.filter.page_cursor") as? String == "c1")
    #expect(pages[2].value(forKeyPath: "value.value.basis") as? NSDictionary == pages[1].value(forKeyPath: "value.value.basis") as? NSDictionary)
    #expect(paged.reading.value?.count == 2 * ids(1).count)

    // Both pages list the flagged record, so the selection names its leg
    // twice; the mark's `Preview` names it once.
    let record = try #require(paged.reading.value?.first { $0.text.hasPrefix("Flagged;") })
    paged.selection = [record.id]
    await paged.mark(.resolved, reason: "Synthetic: resolved")
    let preview = await scripted.sent.last.flatMap(object)
    #expect(preview?["kind"] as? String == "Preview")
    #expect(preview?.value(forKeyPath: "value.operation.value.targets") as? [String] == record.targets.map { $0.uuidString.lowercased() })
    #expect(record.targets.count == 1)
}
#endif
