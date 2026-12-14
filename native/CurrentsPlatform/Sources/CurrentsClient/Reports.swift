import CurrentsTransport
import Foundation
import Observation

/// A report the owner reads: spending and income by party or by category,
/// cash flow by account, or a monthly trend of one of those groupings.
public enum ReportKind: CaseIterable, Sendable {
    case spendingByParty, spendingByCategory, cashFlowByAccount
    case partyTrend, categoryTrend, accountTrend

    /// Whether the report reads month by month over whole months.
    public var isTrend: Bool { [.partyTrend, .categoryTrend, .accountTrend].contains(self) }

    /// Whether the report groups by account, which keeps transfers.
    public var byAccount: Bool { self == .cashFlowByAccount || self == .accountTrend }

    /// The refund datings the report accepts. A report by account counts
    /// each refund at its own date.
    public var refundDatings: [RefundDating] { byAccount ? [.actualDate] : RefundDating.allCases }

    /// The kind as a `QueryReport` names it.
    fileprivate var wire: [String: String] {
        switch self {
        case .spendingByParty: ["kind": "SpendingByParty"]
        case .spendingByCategory: ["kind": "SpendingByCategory"]
        case .cashFlowByAccount: ["kind": "CashFlowByAccount"]
        case .partyTrend: ["kind": "MonthlyTrend", "value": "Party"]
        case .categoryTrend: ["kind": "MonthlyTrend", "value": "Category"]
        case .accountTrend: ["kind": "MonthlyTrend", "value": "Account"]
        }
    }
}

extension CivilDate {
    /// The first day of the date's month.
    public var firstOfMonth: CivilDate { CivilDate(year: year, month: month, day: 1) }

    /// The last day of the date's month.
    public var lastOfMonth: CivilDate {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
        let days = month == 2 ? (leap ? 29 : 28) : [4, 6, 9, 11].contains(month) ? 30 : 31
        return CivilDate(year: year, month: month, day: days)
    }
}

/// One report row or trend summary in words, which the view shows and
/// VoiceOver reads.
public struct ReportRow: Equatable, Sendable, Identifiable {
    public let id: Int
    public let text: String
}

/// A report's pages in words, with the next page's cursor. A trend's
/// months come from its first page, and its summaries follow its rows.
/// Party and category reports also say that they leave transfers out.
public struct ReportPage: Equatable, Sendable {
    public let months: [String]
    public let rows: [ReportRow]
    public let undated: [ReportRow]
    public let summaries: [ReportRow]
    public let incomplete: [String]
    public let disclosure: String
    public let transfers: String?
    public let nextCursor: String?
    /// The first page's months that a source leaves uncovered.
    let incompleteMonths: Set<CivilDate>
}

/// The report the app shows, which the owner chooses: its kind, accounts,
/// range, date basis and refund dating. Only `load(effectiveEnd:)` and
/// `nextPage()` change `reading`.
@MainActor @Observable
public final class ReportModel {
    public private(set) var reading: Reading<ReportPage> = .loading
    /// Choosing cash flow sets `refunds` to `actualDate`.
    public var kind = ReportKind.spendingByParty {
        didSet { if !kind.refundDatings.contains(refunds) { refunds = .actualDate } }
    }
    /// The accounts to read, every account when empty.
    public var accounts: Set<UUID> = []
    public var start = CivilDate(year: 2026, month: 1, day: 1)
    public var end = CivilDate(year: 2026, month: 1, day: 31)
    public var dateBasis = RegisterBasis.effective
    public var refunds = RefundDating.actualDate

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    /// Counts loads, so an answer that a later load overtook shows nothing.
    @ObservationIgnored private var generation = 0

    public init(read: ReadClient, directory: DirectoryModel) {
        (self.read, self.directory) = (read, directory)
    }

    /// Reads the report's first page at the directory's head and an
    /// effective scope that ends on `effectiveEnd`. It reads the directory
    /// first when it holds none, for the rows' names.
    public func load(effectiveEnd: CivilDate) async {
        generation += 1
        let (current, kind, query) = (generation, kind, report(cursor: nil))
        if directory.reading.value == nil { await directory.load() }
        let names = directory.reading.value
        let page = await read.query(query, effectiveEnd: effectiveEnd)
        if current == generation { reading = page.map { ReportPage(first: $0, kind: kind, names: names) } }
    }

    /// Reads the page after the last one at the first page's basis and
    /// appends its rows and rows without a date. It does nothing after the
    /// last page, and shows nothing when a load or page overtook it.
    public func nextPage() async {
        guard let shown = reading.value, let cursor = shown.nextCursor, let basis = reading.basis else { return }
        let (current, names) = (generation, directory.reading.value)
        let page = await read.query(report(cursor: cursor), at: basis)
        if current == generation, reading.value == shown { reading = page.map { shown.appending($0, names: names) } }
    }

    /// The `QueryReport` of the owner's choices. The accounts go in the
    /// directory's order, and a trend reads from the first day of `start`'s
    /// month to the last day of `end`'s.
    private func report(cursor: String?) -> ReadQuery<ReportResponseV1> {
        let listed = directory.reading.value?.accounts.map(\.id).filter(accounts.contains) ?? []
        let (first, last) = kind.isTrend ? (start.firstOfMonth, end.lastOfMonth) : (start, end)
        let request: [String: any Sendable] = [
            "kind": kind.wire, "accounts": listed.map { $0.uuidString.lowercased() },
            "dates": ["start": first.text, "end": last.text, "basis": dateBasis.rawValue],
            "refunds": refunds.rawValue, "page_cursor": cursor as any Sendable
        ]
        return ReadQuery(kind: "QueryReport", fields: ["request": request])
    }
}

extension ReportPage {
    /// The first page in words, named from `names`.
    init(first page: ReportResponseV1, kind: ReportKind, names: Directory?) {
        incompleteMonths = Set(page.months.filter { !$0.complete }.map(\.month))
        let words = ReportWords(names: names, incompleteMonths: incompleteMonths)
        months = page.months.map { words.month($0.month) }
        rows = words.rows(page.rows, after: 0)
        undated = words.rows(page.unknownDate, after: 0)
        summaries = words.summaries(page.summaries, after: 0)
        incomplete = page.incompleteBuckets.map { bucket in
            "\(words.accounts(bucket.accounts)) from \(bucket.scope.start?.text ?? "the start") "
                + "to \(bucket.scope.end?.text ?? "the end") is incomplete"
        }
        let disclosure = page.disclosure
        let refunds = disclosure.refunds == .restated ? "at their purchase's date" : "at their own date"
        self.disclosure = "Reads \(words.accounts(disclosure.accounts)) by \(disclosure.dateBasis.rawValue.lowercased()) date, "
            + "with no currency conversion and no ownership share. Refunds count \(refunds)."
        transfers = kind.byAccount ? nil : "Transfers between accounts are left out."
        nextCursor = page.nextCursor
    }

    /// This page with `page`'s rows, rows without a date and summaries
    /// after its own. It keeps its own months.
    func appending(_ page: ReportResponseV1, names: Directory?) -> ReportPage {
        let words = ReportWords(names: names, incompleteMonths: incompleteMonths)
        return ReportPage(
            months: months, rows: rows + words.rows(page.rows, after: rows.count),
            undated: undated + words.rows(page.unknownDate, after: undated.count),
            summaries: summaries + words.summaries(page.summaries, after: summaries.count),
            incomplete: incomplete, disclosure: disclosure, transfers: transfers, nextCursor: page.nextCursor,
            incompleteMonths: incompleteMonths
        )
    }
}

/// A report's words, with names from the directory.
private struct ReportWords {
    let names: Directory?
    let incompleteMonths: Set<CivilDate>

    private static let monthNames = [
        "January", "February", "March", "April", "May", "June",
        "July", "August", "September", "October", "November", "December",
    ]

    /// Each row's group, unit, month in a trend, amounts and leg count,
    /// numbered from `after`.
    func rows(_ rows: [ReportRowV1], after: Int) -> [ReportRow] {
        rows.enumerated().map { index, row in
            let count = row.legs == 1 ? "1 leg" : "\(row.legs) legs"
            let month = row.month.map { ", \(self.month($0))" } ?? ""
            let text = "\(group(row.group)) in \(code(row.net.unitID))\(month): outflow \(amount(row.outflow)), "
                + "inflow \(amount(row.inflow)), net \(amount(row.net)), \(count)"
            return ReportRow(id: after + index, text: text)
        }
    }

    /// Each summary's group, unit, complete-month count and median and mean
    /// net, or "No complete month", numbered from `after`.
    func summaries(_ summaries: [TrendSummaryV1], after: Int) -> [ReportRow] {
        summaries.enumerated().map { index, summary in
            let head = "\(group(summary.group)) in \(code(summary.unit))"
            guard let median = summary.medianNet, let mean = summary.meanNet else {
                return ReportRow(id: after + index, text: "\(head): No complete month")
            }
            let count = summary.completeMonths == 1 ? "1 complete month" : "\(summary.completeMonths) complete months"
            return ReportRow(id: after + index, text: "\(head) over \(count): median net \(amount(median)), mean net \(amount(mean))")
        }
    }

    /// The month's name and year, and "Incomplete" when a source leaves it
    /// uncovered.
    func month(_ first: CivilDate) -> String {
        let name = Self.monthNames.indices.contains(first.month - 1) ? Self.monthNames[first.month - 1] : first.text
        return incompleteMonths.contains(first) ? "\(name) \(first.year), Incomplete" : "\(name) \(first.year)"
    }

    /// The accounts' names, joined as a list.
    func accounts(_ ids: [UUID]) -> String {
        let named = ids.map { id in names?.accounts.first { $0.id == id }?.displayName ?? id.uuidString.lowercased() }
        guard let last = named.last else { return "no account" }
        return named.count == 1 ? last : named.dropLast().joined(separator: ", ") + " and " + last
    }

    private func code(_ unit: UUID) -> String {
        names?.units.first { $0.unitID == unit }?.nativeCode ?? unit.uuidString.lowercased()
    }

    private func group(_ group: ReportGroupV1) -> String {
        let organizations = (names?.parties ?? []) + (names?.categories ?? [])
        return switch group {
        case .party(let id), .category(let id): organizations.first { $0.id == id }?.text ?? id.uuidString.lowercased()
        case .account(let id): accounts([id])
        case .unresolved: "Unresolved"
        case .unknown: "Unknown"
        }
    }

    private func amount(_ amount: Amount) -> String {
        guard let unit = names?.units.first(where: { $0.unitID == amount.unitID }) else {
            return "\(amount.coefficient) at scale \(amount.scale)"
        }
        return AmountText.render(amount, unit: unit)
    }
}
