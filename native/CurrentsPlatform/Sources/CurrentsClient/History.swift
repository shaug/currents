import CurrentsTransport
import Foundation
import Observation

/// A field the register filters by.
public enum RegisterField: String, CaseIterable, Sendable {
    case account, party, category, tag
}

/// The date a register's range reads: the effective or the posting date.
public enum RegisterBasis: String, CaseIterable, Sendable {
    case effective = "Effective", posting = "Posting"
}

/// What the register lists: legs on the IDs `ids` names for each field,
/// every leg for a field it leaves empty, dated inside `start` and `end` on
/// `basis`, an absent bound open.
public struct RegisterFilter: Equatable, Sendable {
    public var ids: [RegisterField: [UUID]] = [:]
    public var start: CivilDate?
    public var end: CivilDate?
    public var basis = RegisterBasis.effective

    public init() {}
}

/// A name the owner picks in a filter.
public struct RegisterChoice: Equatable, Sendable, Identifiable {
    public let id: UUID
    public let name: String
}

/// One register row and its words, which the view shows and VoiceOver
/// reads. Its ID is its leg's, or an incomplete range's account's.
public struct RegisterRow: Equatable, Sendable, Identifiable {
    public let id: UUID
    public let text: String
}

/// The register's rows: the ranges no source covers, the dated legs, then
/// the legs with no date on the filter's basis. `empty` says why a
/// register with no legs has none.
public struct Register: Equatable, Sendable {
    public let incomplete: [RegisterRow]
    public let dated: [RegisterRow]
    public let unknownDate: [RegisterRow]
    public let empty: String?
}

/// The register: legs through the owner's filter, a page at a time. Every
/// page reads at the first page's basis, so a commit while the owner pages
/// moves no row.
@MainActor @Observable
public final class HistoryModel {
    public private(set) var reading: Reading<Register> = .loading
    /// The cursor of the page after the last one read, nil after the last.
    public private(set) var nextCursor: String?
    public var filter = RegisterFilter()

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let today: CivilDate
    /// The filter and basis of the first page.
    @ObservationIgnored private var first: (filter: RegisterFilter, basis: ReadBasis)?
    /// Counts loads, so an answer to an earlier load or page shows nothing.
    @ObservationIgnored private var generation = 0

    /// A register whose reads' effective scope ends on `today`.
    public init(read: ReadClient, directory: DirectoryModel, today: CivilDate) {
        (self.read, self.directory, self.today) = (read, directory, today)
    }

    /// Reads the first page through the filter at the directory's head.
    public func load() async {
        generation += 1
        let (filter, current) = (filter, generation)
        if directory.reading.value == nil { await directory.load() }
        let reading = await read.query(Self.query(filter, cursor: nil), effectiveEnd: today)
        if current == generation { show(reading, filter: filter, after: nil) }
    }

    /// Reads the page after the last one, through the first page's filter
    /// and at its basis, and adds its rows unless a load or another page
    /// came first.
    public func nextPage() async {
        guard let first, let cursor = nextCursor, let shown = reading.value else { return }
        let current = generation
        let reading = await read.query(Self.query(first.filter, cursor: cursor), at: first.basis)
        if current == generation, cursor == nextCursor { show(reading, filter: first.filter, after: shown) }
    }

    /// The directory's names of `kind` that contain `text`, ignoring case,
    /// in the directory's order. Empty text matches every name.
    public func matches(_ text: String, kind: RegisterField) -> [RegisterChoice] {
        guard let names = directory.reading.value else { return [] }
        let all: [RegisterChoice] = switch kind {
        case .account: names.accounts.map { RegisterChoice(id: $0.id, name: $0.displayName) }
        case .party: names.parties.map { RegisterChoice(id: $0.id, name: $0.text) }
        case .category: names.categories.map { RegisterChoice(id: $0.id, name: $0.text) }
        case .tag: names.tags.map { RegisterChoice(id: $0.id, name: $0.text) }
        }
        return text.isEmpty ? all : all.filter { $0.name.range(of: text, options: .caseInsensitive) != nil }
    }

    /// The `QueryHistory` of `filter`'s `Legs` page at `cursor`.
    private static func query(_ filter: RegisterFilter, cursor: String?) -> ReadQuery<HistoryResponseV1> {
        let ids = { (field: RegisterField) in (filter.ids[field] ?? []).map { $0.uuidString.lowercased() } }
        let dates: [String: any Sendable] = [
            "start": filter.start?.text as any Sendable, "end": filter.end?.text as any Sendable,
            "basis": filter.basis.rawValue
        ]
        let fields: [String: any Sendable] = [
            "listing": "Legs", "accounts": ids(.account), "components": [String](), "parties": ids(.party),
            "categories": ids(.category), "tags": ids(.tag), "dates": dates, "page_cursor": cursor as any Sendable
        ]
        return ReadQuery(kind: "QueryHistory", fields: ["filter": fields])
    }

    /// Shows `reading`'s page after the `earlier` register's rows, and
    /// keeps the first page's filter and basis and the next cursor.
    private func show(_ reading: Reading<HistoryResponseV1>, filter: RegisterFilter, after earlier: Register?) {
        let names = directory.reading.value
        self.reading = reading.map { Self.register($0, filter.basis, names, after: earlier) }
        nextCursor = reading.value?.nextCursor
        if earlier == nil, let basis = reading.basis { first = (filter, basis) }
    }

    /// `page`'s rows after `earlier`'s. Only a first page lists incomplete
    /// ranges and says why it is empty.
    private static func register(_ page: HistoryResponseV1, _ basis: RegisterBasis, _ names: Directory?, after earlier: Register?) -> Register {
        let account = { (id: UUID) in names?.accounts.first { $0.id == id }?.displayName ?? id.uuidString.lowercased() }
        let legs = { (items: [HistoryItemV1], dated: Bool) in
            items.map { item in
                let date = dated ? (basis == .posting ? item.posting : item.effective).text : "Unknown date"
                let amount = item.amount.known.map { amount in
                    names?.units.first { $0.unitID == amount.unitID }.map { AmountText.render(amount, unit: $0) }
                        ?? "\(amount.coefficient) at scale \(amount.scale)"
                } ?? "Unknown amount"
                let count = item.evidence.count
                let words = [
                    date, account(item.account), amount, name(item.values.party, names?.parties),
                    name(item.values.category, names?.categories), item.values.description.known ?? "No description",
                    "\(count) evidence \(count == 1 ? "record" : "records")"
                ]
                return RegisterRow(id: item.leg, text: words.joined(separator: ", "))
            }
        }
        let (dated, unknown) = (legs(page.items, true), legs(page.unknownDateBucket, false))
        guard let earlier else {
            let incomplete = page.incompleteBuckets.map { bucket in
                let range = (bucket.scope.start?.text ?? "the first date") + " to " + (bucket.scope.end?.text ?? "the last date")
                let text = "\(bucket.accounts.map(account).joined(separator: " / ")), \(range) by \(bucket.scope.basis.lowercased()) date, incomplete"
                return RegisterRow(id: bucket.accounts.first ?? UUID(), text: text)
            }
            let empty: String? = switch (dated.isEmpty && unknown.isEmpty, incomplete.isEmpty) {
            case (false, _): nil
            case (true, false): "This range is unavailable: its sources do not cover it."
            case (true, true): "This range holds no matching legs."
            }
            return Register(incomplete: incomplete, dated: dated, unknownDate: unknown, empty: empty)
        }
        return Register(
            incomplete: earlier.incomplete, dated: earlier.dated + dated, unknownDate: earlier.unknownDate + unknown,
            empty: earlier.empty
        )
    }

    /// A party's or category's words: the directory's name, the provider's
    /// text, or "Conflict", "Split" or "Unknown".
    private static func name(_ value: ResolvedValueV1, _ listed: [DirectoryOrganization]?) -> String {
        let named = { (id: UUID) in listed?.first { $0.id == id }?.text ?? id.uuidString.lowercased() }
        return switch value {
        case .reference(let id): named(id)
        case .text(let text): text
        case .tags(let ids): ids.map(named).joined(separator: ", ")
        case .conflict: "Conflict"
        case .split: "Split"
        case .unknown: "Unknown"
        }
    }
}

extension CivilDate {
    /// The date `text` writes as `YYYY-MM-DD`, or nil.
    public init?(text: String) {
        let quoted = (try? JSONSerialization.data(withJSONObject: text, options: .fragmentsAllowed)) ?? Data()
        guard let date = try? JSONDecoder().decode(CivilDate.self, from: quoted) else { return nil }
        self = date
    }
}
