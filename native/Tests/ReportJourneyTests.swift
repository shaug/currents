#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-037: reports over the report journey the Rust test
// `cur_037_native_fixtures` records, and paging over a fake owner link.
// These tests open no dataset.

/// `fixtures/native/v1/report-journey.json` and its pairs.
private func reportJourney() throws -> (URL, [NSDictionary]) {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/report-journey.json").standardized
    return (url, try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary]))
}

/// The clock and effective end the journey's reads use.
private let reportClock: @Sendable () -> Date = { Date(timeIntervalSince1970: 1_794_744_000) }
private let reportEnd = CivilDate(year: 2026, month: 11, day: 15)

/// Each recorded report's choices, in the fixture's order.
private let recordedReports: [(ReportKind, RegisterBasis, RefundDating)] = [
    (.spendingByParty, .effective, .actualDate), (.spendingByParty, .effective, .restated),
    (.spendingByCategory, .posting, .actualDate), (.cashFlowByAccount, .effective, .actualDate),
]

@MainActor @Test func cur_037_history_reports() async throws {
    let (url, pairs) = try reportJourney()
    let link = try FixtureLink(contentsOf: url)
    let read = ReadClient(link: link, clock: reportClock)
    let directory = DirectoryModel(read: read)
    let model = ReportModel(read: read, directory: directory)
    await directory.load()
    let names = try #require(directory.reading.value)
    let request = try #require(pairs[1].value(forKeyPath: "request.value.value.request") as? NSDictionary)
    model.accounts = Set(try #require(request["accounts"] as? [String]).compactMap(UUID.init(uuidString:)))
    (model.start, model.end) = (CivilDate(year: 2026, month: 9, day: 1), CivilDate(year: 2026, month: 11, day: 30))

    // The words a fixture row holds: its group's name, its unit's code, the
    // `AmountText` of its amounts and its leg count.
    let words = { (row: NSDictionary) throws -> [String] in
        let id = row.value(forKeyPath: "group.value") as? String
        let group = (names.parties + names.categories).first { $0.id.uuidString.lowercased() == id }?.text
            ?? names.accounts.first { $0.id.uuidString.lowercased() == id }?.displayName
        let amounts = try ["outflow", "inflow", "net"].map { key in
            let value = try JSONDecoder().decode(Amount.self, from: JSONSerialization.data(withJSONObject: row[key] ?? [:]))
            return (key, value, try #require(names.units.first { $0.unitID == value.unitID }))
        }
        let legs = row["legs"] as? Int ?? -1
        let code = amounts[2].2.nativeCode
        return ["\(group ?? row.value(forKeyPath: "group.kind") as? String ?? "?") in \(code):", legs == 1 ? "1 leg" : "\(legs) legs"]
            + amounts.map { key, value, unit in "\(key) \(AmountText.render(value, unit: unit))" }
    }
    // The model's rows list the fixture's rows in order, each with its words.
    let lists = { (rows: [ReportRow], fixture: [NSDictionary]) throws -> Bool in
        try rows.count == fixture.count && zip(rows, fixture).allSatisfy { row, item in
            try words(item).allSatisfy { row.text.contains($0) }
        }
    }

    for (index, (kind, basis, refunds)) in recordedReports.enumerated() {
        (model.kind, model.dateBasis, model.refunds) = (kind, basis, refunds)
        await model.load(effectiveEnd: reportEnd)
        let pair = pairs[index + 1]
        let sent = await link.requests.last.flatMap { try? JSONSerialization.jsonObject(with: $0) as? NSDictionary }
        #expect(sent == pair["request"] as? NSDictionary)
        let answer = try #require(pair.value(forKeyPath: "response.value.output.value") as? NSDictionary)
        let page = try #require(model.reading.value)
        #expect(try lists(page.rows, answer["rows"] as? [NSDictionary] ?? []))
        #expect(try lists(page.undated, answer["unknown_date"] as? [NSDictionary] ?? []))
        #expect(page.incomplete.count == (answer["incomplete_buckets"] as? [Any])?.count)

        // The disclosure names the accounts, the date basis, the amount
        // basis and the refund dating, and only cash flow keeps transfers.
        #expect(page.disclosure.contains("Synthetic checking, Synthetic savings and Synthetic euro account"))
        #expect(page.disclosure.contains(basis == .effective ? "by effective date" : "by posting date"))
        #expect(page.disclosure.contains("no currency conversion and no ownership share"))
        #expect(page.disclosure.contains(refunds == .restated ? "at their purchase's date" : "at their own date"))
        #expect((page.transfers == nil) == (kind == .cashFlowByAccount))
    }
    #expect(await link.requests.count == pairs.count)

    // The party report holds "Unresolved" and "Unknown" rows, and the
    // category report by posting date holds the leg with no posting date.
    let kinds = pairs[1].value(forKeyPath: "response.value.output.value.rows.group.kind") as? [String] ?? []
    #expect(kinds.contains("Unresolved") && kinds.contains("Unknown"))
    #expect((pairs[3].value(forKeyPath: "response.value.output.value.unknown_date") as? [Any])?.count == 1)

    // Cash flow offers no restated dating, and choosing it resets one.
    #expect(ReportKind.cashFlowByAccount.refundDatings == [.actualDate])
    (model.kind, model.refunds) = (.spendingByCategory, .restated)
    model.kind = .cashFlowByAccount
    #expect(model.refunds == .actualDate)
}

/// An owner link that answers each send with its next scripted answer and
/// `failed(99)` once they run out.
private actor ReportPagingLink: OwnerLink {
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

@MainActor @Test func cur_037_report_paging() async throws {
    // The journey's party report as a first page with a cursor, and its
    // restated report as the page after it.
    let (_, pairs) = try reportJourney()
    let response = { (index: Int) throws -> NSMutableDictionary in
        let answer = try #require(pairs[index]["response"] as? NSDictionary)
        return try #require(JSONSerialization.jsonObject(
            with: JSONSerialization.data(withJSONObject: answer), options: .mutableContainers
        ) as? NSMutableDictionary)
    }
    let first = try response(1)
    first.setValue("page-2", forKeyPath: "value.output.value.next_cursor")
    let answers = try [response(0), first, response(2)].map { try JSONSerialization.data(withJSONObject: $0) }
    let link = ReportPagingLink(answers)
    let read = ReadClient(link: link, clock: reportClock)
    let model = ReportModel(read: read, directory: DirectoryModel(read: read))
    await model.load(effectiveEnd: reportEnd)
    let firstRows = try #require(model.reading.value?.rows)
    #expect(model.reading.value?.nextCursor == "page-2")
    await model.nextPage()
    let page = try #require(model.reading.value)
    let laterRows = (pairs[2].value(forKeyPath: "response.value.output.value.rows") as? [Any])?.count ?? 0
    #expect(page.rows.count == firstRows.count + laterRows && Array(page.rows.prefix(firstRows.count)) == firstRows)
    #expect(page.nextCursor == nil)

    // The later page's request names the cursor at the first page's basis.
    let sent = try (await link.sent).map { try #require(JSONSerialization.jsonObject(with: $0) as? NSDictionary) }
    #expect(sent.count == 3)
    #expect(sent[2].value(forKeyPath: "value.value.request.page_cursor") as? String == "page-2")
    #expect(sent[2].value(forKeyPath: "value.value.basis") as? NSDictionary == sent[1].value(forKeyPath: "value.value.basis") as? NSDictionary)
}
#endif
