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

/// A model over the journey's fixture with the directory read and the
/// recorded reports' accounts chosen.
@MainActor private func reportModel(pairs: [NSDictionary], url: URL) async throws -> (ReportModel, FixtureLink, Directory) {
    let link = try FixtureLink(contentsOf: url)
    let read = ReadClient(link: link, clock: reportClock)
    let directory = DirectoryModel(read: read)
    let model = ReportModel(read: read, directory: directory)
    await directory.load()
    let request = try #require(pairs[1].value(forKeyPath: "request.value.value.request") as? NSDictionary)
    model.accounts = Set(try #require(request["accounts"] as? [String]).compactMap(UUID.init(uuidString:)))
    return (model, link, try #require(directory.reading.value))
}

/// A fixture group's name, or its kind when it names no definition.
private func groupName(_ group: Any?, names: Directory) -> String {
    let id = (group as? NSDictionary)?["value"] as? String
    return (names.parties + names.categories).first { $0.id.uuidString.lowercased() == id }?.text
        ?? names.accounts.first { $0.id.uuidString.lowercased() == id }?.displayName
        ?? (group as? NSDictionary)?["kind"] as? String ?? "?"
}

/// A fixture amount's `AmountText` and its unit's code.
private func amountWords(_ amount: Any?, names: Directory) throws -> (text: String, code: String) {
    let value = try JSONDecoder().decode(Amount.self, from: JSONSerialization.data(withJSONObject: amount ?? [:]))
    let unit = try #require(names.units.first { $0.unitID == value.unitID })
    return (AmountText.render(value, unit: unit), unit.nativeCode)
}

/// Whether `rows` list the fixture's rows in order, each with its group's
/// name, its unit's code, the `AmountText` of its amounts and its leg count.
private func lists(_ rows: [ReportRow], _ fixture: [NSDictionary], names: Directory) throws -> Bool {
    try rows.count == fixture.count && zip(rows, fixture).allSatisfy { row, item in
        let amounts = try ["outflow", "inflow", "net"].map { ($0, try amountWords(item[$0], names: names)) }
        let legs = item["legs"] as? Int ?? -1
        let words = ["\(groupName(item["group"], names: names)) in \(amounts[2].1.code)", legs == 1 ? "1 leg" : "\(legs) legs"]
            + amounts.map { key, amount in "\(key) \(amount.text)" }
        return words.allSatisfy { row.text.contains($0) }
    }
}

/// A recorded pair's response, which a test may change.
private func recordedResponse(_ pairs: [NSDictionary], _ index: Int) throws -> NSMutableDictionary {
    let answer = try #require(pairs[index]["response"] as? NSDictionary)
    return try #require(JSONSerialization.jsonObject(
        with: JSONSerialization.data(withJSONObject: answer), options: .mutableContainers
    ) as? NSMutableDictionary)
}

@MainActor @Test func cur_037_history_reports() async throws {
    let (url, pairs) = try reportJourney()
    let (model, link, names) = try await reportModel(pairs: pairs, url: url)
    (model.start, model.end) = (CivilDate(year: 2026, month: 9, day: 1), CivilDate(year: 2026, month: 11, day: 30))

    for (index, (kind, basis, refunds)) in recordedReports.enumerated() {
        (model.kind, model.dateBasis, model.refunds) = (kind, basis, refunds)
        await model.load(effectiveEnd: reportEnd)
        let pair = pairs[index + 1]
        let sent = await link.requests.last.flatMap { try? JSONSerialization.jsonObject(with: $0) as? NSDictionary }
        #expect(sent == pair["request"] as? NSDictionary)
        let answer = try #require(pair.value(forKeyPath: "response.value.output.value") as? NSDictionary)
        let page = try #require(model.reading.value)
        #expect(try lists(page.rows, answer["rows"] as? [NSDictionary] ?? [], names: names))
        #expect(try lists(page.undated, answer["unknown_date"] as? [NSDictionary] ?? [], names: names))
        #expect(page.incomplete.count == (answer["incomplete_buckets"] as? [Any])?.count)

        // The disclosure names the accounts, the date basis, the amount
        // basis and the refund dating, and only cash flow keeps transfers.
        #expect(page.disclosure.contains("Synthetic checking, Synthetic savings and Synthetic euro account"))
        #expect(page.disclosure.contains(basis == .effective ? "by effective date" : "by posting date"))
        #expect(page.disclosure.contains("no currency conversion and no ownership share"))
        #expect(page.disclosure.contains(refunds == .restated ? "at their purchase's date" : "at their own date"))
        #expect((page.transfers == nil) == (kind == .cashFlowByAccount))
    }
    #expect(await link.requests.count == recordedReports.count + 1)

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
    // The party report with a cursor, then the restated report after it.
    let (_, pairs) = try reportJourney()
    let first = try recordedResponse(pairs, 1)
    first.setValue("page-2", forKeyPath: "value.output.value.next_cursor")
    let answers = try [recordedResponse(pairs, 0), first, recordedResponse(pairs, 2)].map { try JSONSerialization.data(withJSONObject: $0) }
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

/// Each recorded trend's choices, in the fixture's order after the reports:
/// each grouping from September to November, then the account trend of
/// November alone, which no source covers.
private let recordedTrends: [(ReportKind, RegisterBasis, RefundDating, CivilDate, CivilDate)] = [
    (.partyTrend, .effective, .restated, CivilDate(year: 2026, month: 9, day: 1), CivilDate(year: 2026, month: 11, day: 30)),
    (.categoryTrend, .posting, .actualDate, CivilDate(year: 2026, month: 9, day: 1), CivilDate(year: 2026, month: 11, day: 30)),
    (.accountTrend, .effective, .actualDate, CivilDate(year: 2026, month: 9, day: 1), CivilDate(year: 2026, month: 11, day: 30)),
    (.accountTrend, .effective, .actualDate, CivilDate(year: 2026, month: 11, day: 1), CivilDate(year: 2026, month: 11, day: 30)),
]

/// The journey's months as the app names them.
private let monthNames = ["2026-09-01": "September 2026", "2026-10-01": "October 2026", "2026-11-01": "November 2026"]

@MainActor @Test func cur_037_history_trends() async throws {
    let (url, pairs) = try reportJourney()
    let (model, link, names) = try await reportModel(pairs: pairs, url: url)

    for (index, (kind, basis, refunds, start, end)) in recordedTrends.enumerated() {
        (model.kind, model.dateBasis, model.refunds, model.start, model.end) = (kind, basis, refunds, start, end)
        await model.load(effectiveEnd: reportEnd)
        let pair = pairs[recordedReports.count + 1 + index]
        let sent = await link.requests.last.flatMap { try? JSONSerialization.jsonObject(with: $0) as? NSDictionary }
        #expect(sent == pair["request"] as? NSDictionary)
        let answer = try #require(pair.value(forKeyPath: "response.value.output.value") as? NSDictionary)
        let page = try #require(model.reading.value)

        // The rows list the fixture's rows in order with their months, and
        // exactly the months no source covers read "Incomplete".
        let months = answer["months"] as? [NSDictionary] ?? []
        let incomplete = Set(months.filter { $0["complete"] as? Bool == false }.compactMap { $0["month"] as? String })
        #expect(page.months == months.map { month in
            let first = month["month"] as? String ?? ""
            return "\(monthNames[first] ?? first)\(incomplete.contains(first) ? ", Incomplete" : "")"
        })
        let rows = answer["rows"] as? [NSDictionary] ?? []
        #expect(try lists(page.rows, rows, names: names))
        for (row, item) in zip(page.rows, rows) {
            let month = try #require(item["month"] as? String)
            let name = try #require(monthNames[month])
            #expect(row.text.contains(name))
            #expect(row.text.contains("Incomplete") == incomplete.contains(month))
        }
        #expect(try lists(page.undated, answer["unknown_date"] as? [NSDictionary] ?? [], names: names))

        // Each summary names its group and unit and holds the fixture's
        // median and mean, or "No complete month" where it holds none.
        let summaries = answer["summaries"] as? [NSDictionary] ?? []
        #expect(page.summaries.count == summaries.count)
        for (summary, item) in zip(page.summaries, summaries) {
            let unit = try #require(names.units.first { $0.unitID.uuidString.lowercased() == item["unit"] as? String })
            #expect(summary.text.hasPrefix("\(groupName(item["group"], names: names)) in \(unit.nativeCode)"))
            if let median = item["median_net"] as? NSDictionary, let mean = item["mean_net"] as? NSDictionary {
                #expect(summary.text.contains("over \(item["complete_months"] as? Int ?? -1) complete months"))
                let (median, mean) = try (amountWords(median, names: names).text, amountWords(mean, names: names).text)
                #expect(summary.text.contains("median net \(median), mean net \(mean)"))
            } else {
                #expect(summary.text.hasSuffix(": No complete month"))
            }
        }
    }
    #expect(await link.requests.count == 1 + recordedTrends.count)
    #expect(pairs.count == recordedReports.count + recordedTrends.count + 1)

    // A trend reads whole months: January to March sends their first and
    // last days.
    (model.kind, model.dateBasis, model.refunds) = (.partyTrend, .effective, .actualDate)
    (model.start, model.end) = (CivilDate(year: 2027, month: 1, day: 20), CivilDate(year: 2027, month: 3, day: 2))
    await model.load(effectiveEnd: reportEnd)
    let dates = await link.requests.last.flatMap { try? JSONSerialization.jsonObject(with: $0) as? NSDictionary }?
        .value(forKeyPath: "value.value.request.dates") as? NSDictionary
    #expect(dates?["start"] as? String == "2027-01-01" && dates?["end"] as? String == "2027-03-31")
    #expect(CivilDate(year: 2028, month: 2, day: 3).lastOfMonth == CivilDate(year: 2028, month: 2, day: 29))

    // Party and category trends offer restated dating; the account trend
    // does not, and choosing it resets one.
    #expect(ReportKind.partyTrend.refundDatings.contains(.restated))
    #expect(ReportKind.categoryTrend.refundDatings.contains(.restated))
    #expect(ReportKind.accountTrend.refundDatings == [.actualDate])
    (model.kind, model.refunds) = (.partyTrend, .restated)
    model.kind = .accountTrend
    #expect(model.refunds == .actualDate)

    // Over a fake link, the party trend's first page holds a cursor. The
    // next page, November's account trend, appends its summaries, and the
    // first page's three months stay.
    let first = try recordedResponse(pairs, recordedReports.count + 1)
    first.setValue("page-2", forKeyPath: "value.output.value.next_cursor")
    let later = try recordedResponse(pairs, pairs.count - 1)
    let answers = try [recordedResponse(pairs, 0), first, later].map { try JSONSerialization.data(withJSONObject: $0) }
    let paging = ReportPagingLink(answers)
    let pagingRead = ReadClient(link: paging, clock: reportClock)
    let pagingModel = ReportModel(read: pagingRead, directory: DirectoryModel(read: pagingRead))
    pagingModel.kind = .partyTrend
    await pagingModel.load(effectiveEnd: reportEnd)
    let firstPage = try #require(pagingModel.reading.value)
    #expect(firstPage.months.count == 3 && firstPage.nextCursor == "page-2")
    await pagingModel.nextPage()
    let page = try #require(pagingModel.reading.value)
    let laterSummaries = (later.value(forKeyPath: "value.output.value.summaries") as? [Any])?.count ?? 0
    #expect(page.months == firstPage.months)
    #expect(page.summaries.count == firstPage.summaries.count + laterSummaries)
    #expect(Array(page.summaries.prefix(firstPage.summaries.count)) == firstPage.summaries)
    #expect(page.summaries.dropFirst(firstPage.summaries.count).allSatisfy { $0.text.hasSuffix(": No complete month") })
    #expect(page.nextCursor == nil)
}
#endif
