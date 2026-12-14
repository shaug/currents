import CurrentsTransport
import Foundation
import Observation

/// A report the owner reads: spending and income by party or by category,
/// or cash flow by account.
public enum ReportKind: String, CaseIterable, Sendable {
    case spendingByParty = "SpendingByParty", spendingByCategory = "SpendingByCategory"
    case cashFlowByAccount = "CashFlowByAccount"

    /// The refund datings the report accepts. Cash flow counts each refund
    /// at its own date.
    public var refundDatings: [RefundDating] {
        self == .cashFlowByAccount ? [.actualDate] : RefundDating.allCases
    }
}

/// One report row in words, which the view shows and VoiceOver reads.
public struct ReportRow: Equatable, Sendable, Identifiable {
    public let id: Int
    public let text: String
}

/// A report's pages in words: its rows, its rows without a date, its
/// incomplete ranges and its disclosure. Party and category reports also
/// say that they leave transfers out.
public struct ReportPage: Equatable, Sendable {
    public let rows: [ReportRow]
    public let undated: [ReportRow]
    public let incomplete: [String]
    public let disclosure: String
    public let transfers: String?
    /// The next page's cursor, nil after the last page.
    public let nextCursor: String?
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
    /// directory's order.
    private func report(cursor: String?) -> ReadQuery<ReportResponseV1> {
        let listed = directory.reading.value?.accounts.map(\.id).filter(accounts.contains) ?? []
        let request: [String: any Sendable] = [
            "kind": ["kind": kind.rawValue], "accounts": listed.map { $0.uuidString.lowercased() },
            "dates": ["start": start.text, "end": end.text, "basis": dateBasis.rawValue],
            "refunds": refunds.rawValue, "page_cursor": cursor as any Sendable
        ]
        return ReadQuery(kind: "QueryReport", fields: ["request": request])
    }
}

extension ReportPage {
    /// The first page in words, named from `names`.
    init(first page: ReportResponseV1, kind: ReportKind, names: Directory?) {
        let words = ReportWords(names: names)
        rows = words.rows(page.rows, after: 0)
        undated = words.rows(page.unknownDate, after: 0)
        incomplete = page.incompleteBuckets.map { bucket in
            "\(words.accounts(bucket.accounts)) from \(bucket.scope.start?.text ?? "the start") "
                + "to \(bucket.scope.end?.text ?? "the end") is incomplete"
        }
        let disclosure = page.disclosure
        let refunds = disclosure.refunds == .restated ? "at their purchase's date" : "at their own date"
        self.disclosure = "Reads \(words.accounts(disclosure.accounts)) by \(disclosure.dateBasis.rawValue.lowercased()) date, "
            + "with no currency conversion and no ownership share. Refunds count \(refunds)."
        transfers = kind == .cashFlowByAccount ? nil : "Transfers between accounts are left out."
        nextCursor = page.nextCursor
    }

    /// This page with `page`'s rows and rows without a date after its own.
    func appending(_ page: ReportResponseV1, names: Directory?) -> ReportPage {
        let words = ReportWords(names: names)
        return ReportPage(
            rows: rows + words.rows(page.rows, after: rows.count),
            undated: undated + words.rows(page.unknownDate, after: undated.count),
            incomplete: incomplete, disclosure: disclosure, transfers: transfers, nextCursor: page.nextCursor
        )
    }
}

/// A report's words, with names from the directory.
private struct ReportWords {
    let names: Directory?

    /// Each row as "<group> in <unit>: outflow <amount>, inflow <amount>,
    /// net <amount>, <count> legs", numbered from `after`.
    func rows(_ rows: [ReportRowV1], after: Int) -> [ReportRow] {
        rows.enumerated().map { index, row in
            let count = row.legs == 1 ? "1 leg" : "\(row.legs) legs"
            let code = names?.units.first { $0.unitID == row.net.unitID }?.nativeCode ?? row.net.unitID.uuidString.lowercased()
            let text = "\(group(row.group)) in \(code): outflow \(amount(row.outflow)), "
                + "inflow \(amount(row.inflow)), net \(amount(row.net)), \(count)"
            return ReportRow(id: after + index, text: text)
        }
    }

    /// The accounts' names, joined as a list.
    func accounts(_ ids: [UUID]) -> String {
        let named = ids.map { id in names?.accounts.first { $0.id == id }?.displayName ?? id.uuidString.lowercased() }
        guard let last = named.last else { return "no account" }
        return named.count == 1 ? last : named.dropLast().joined(separator: ", ") + " and " + last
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
