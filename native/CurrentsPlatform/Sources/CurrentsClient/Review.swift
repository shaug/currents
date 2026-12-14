import CurrentsTransport
import Foundation
import Observation

/// One inbox row: the item's ID, the targets a mark names, and its words,
/// which the view shows and VoiceOver reads.
public struct ReviewRow: Equatable, Sendable, Identifiable {
    public let id: UUID
    public let targets: [UUID]
    public let text: String
}

/// The inbox filters the owner sets. An empty disposition set selects every
/// disposition.
public struct ReviewFilter: Equatable, Sendable {
    public var dispositions: Set<ReviewDisposition> = []
    public var newCounterparty = false
    public var suspectedDuplicate = false
    /// Keeps legs of at least the owner's threshold, when one is set.
    public var overThreshold = false

    public init() {}
}

/// The review inbox: its rows through the filter, the owner's selection
/// and threshold, and the marks it previews through `CommandFlow`. A mark
/// sends only `SetReviewDisposition`.
@MainActor @Observable
public final class ReviewModel {
    public private(set) var reading: Reading<[ReviewRow]> = .loading
    /// The cursor of the page after the last one read, nil after the last.
    public private(set) var nextCursor: String?
    public var filter = ReviewFilter()
    public var selection: Set<UUID> = []
    /// The reason the next mark sends.
    public var reason = ""
    /// Why the last mark sent nothing, or nil.
    public private(set) var refusal: String?

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private let settings: UserDefaults
    @ObservationIgnored private var effectiveEnd: CivilDate?
    @ObservationIgnored private var settled: UInt64?

    public init(read: ReadClient, directory: DirectoryModel, flow: CommandFlow, settings: UserDefaults) {
        (self.read, self.directory, self.flow, self.settings) = (read, directory, flow, settings)
    }

    /// The owner's threshold: a positive decimal amount and its unit. The
    /// app stores it in `settings`; the dataset stores none.
    public var threshold: (amount: String, unit: UUID)? {
        guard let amount = settings.string(forKey: "ReviewThresholdAmount"),
              let unit = settings.string(forKey: "ReviewThresholdUnit").flatMap(UUID.init(uuidString:))
        else { return nil }
        return (amount, unit)
    }

    /// Stores `amount` in `unit` as the threshold, or answers false and
    /// stores nothing when `amount` is not a positive decimal.
    @discardableResult
    public func setThreshold(_ amount: String, unit: UUID) -> Bool {
        guard Self.amount(amount, unit: unit) != nil else { return false }
        settings.set(amount, forKey: "ReviewThresholdAmount")
        settings.set(unit.uuidString.lowercased(), forKey: "ReviewThresholdUnit")
        return true
    }

    /// Reads the first page through the filter, at the directory's head
    /// and an effective scope that ends on `effectiveEnd`.
    public func load(effectiveEnd: CivilDate) async {
        self.effectiveEnd = effectiveEnd
        if directory.reading.value == nil { await directory.load() }
        show(await read.query(inbox(cursor: nil), effectiveEnd: effectiveEnd), after: [])
    }

    /// Reads the page after the last one at the same basis and adds its
    /// rows.
    public func nextPage() async {
        guard let basis = reading.basis, let cursor = nextCursor, let rows = reading.value else { return }
        show(await read.query(inbox(cursor: cursor), at: basis), after: rows)
    }

    /// Previews `disposition` with `reason` on the selected rows' targets.
    /// A reason over 1,024 bytes sends nothing.
    public func mark(_ disposition: ReviewDisposition, reason: String) async {
        let bytes = reason.utf8.count
        guard bytes <= 1_024 else {
            return refusal = "A reason holds at most 1,024 bytes; this one holds \(bytes.formatted())."
        }
        let targets = (reading.value ?? []).filter { selection.contains($0.id) }.flatMap(\.targets)
        guard !targets.isEmpty else { return refusal = "Select the items to mark." }
        refusal = nil
        let operation: [String: Any] = ["kind": "SetReviewDisposition", "value": [
            "targets": targets.map { $0.uuidString.lowercased() }, "disposition": disposition.rawValue, "reason": reason
        ]]
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
    }

    /// Once the flow reports a commit it has not seen, reads the
    /// directory's head and loads again.
    public func afterCommand() async {
        guard case .committed(let commit) = flow.state, commit != settled, let effectiveEnd else { return }
        settled = commit
        await directory.load()
        await load(effectiveEnd: effectiveEnd)
    }

    /// The `QueryReview` of the filter's page at `cursor`. Each nil
    /// optional becomes JSON null.
    private func inbox(cursor: String?) -> ReadQuery<ReviewResponseV1> {
        let minimum = filter.overThreshold ? threshold.flatMap { Self.amount($0.amount, unit: $0.unit) } : nil
        let fields: [String: any Sendable] = [
            "targets": [String](),
            "dispositions": ReviewDisposition.allCases.filter(filter.dispositions.contains).map(\.rawValue),
            "new_counterparty": filter.newCounterparty, "min_amount": minimum as any Sendable,
            "suspected_duplicate": filter.suspectedDuplicate, "page_cursor": cursor as any Sendable
        ]
        return ReadQuery(kind: "QueryReview", fields: ["filter": fields])
    }

    /// Shows `answer`'s rows after `earlier` ones, and keeps its next
    /// cursor.
    private func show(_ answer: Reading<ReviewResponseV1>, after earlier: [ReviewRow]) {
        let names = directory.reading.value
        (reading, nextCursor) = (answer.map { earlier + Self.rows($0, names) }, answer.value?.nextCursor)
    }

    /// `text` as an amount in `unit`: its digits without the point, and the
    /// count of digits after it. Nil unless it is a positive decimal.
    private static func amount(_ text: String, unit: UUID) -> [String: any Sendable]? {
        let parts = text.split(separator: ".", omittingEmptySubsequences: false)
        let digits = parts.joined()
        guard parts.count <= 2, !digits.isEmpty, digits.allSatisfy({ ("0"..."9").contains($0) }),
              digits.contains(where: { $0 != "0" }) else { return nil }
        let scale = parts.count == 2 ? parts[1].count : 0
        return ["coefficient": String(digits.drop { $0 == "0" }), "scale": scale, "unit_id": unit.uuidString.lowercased()]
    }

    /// Each item's row, named from `names`.
    static func rows(_ page: ReviewResponseV1, _ names: Directory?) -> [ReviewRow] {
        page.items.map { item in
            switch item {
            case .recorded(let record):
                let count = record.targets.count
                let text = "\(record.disposition.rawValue); reason \(record.reason); \(count) \(count == 1 ? "target" : "targets")"
                return ReviewRow(id: record.id, targets: record.targets, text: text)
            case .unreviewed(let leg):
                let unit = names?.units.first { $0.unitID == leg.amount.unitID }
                let values = leg.values
                let words = [
                    names?.accounts.first { $0.id == leg.account }?.displayName ?? leg.account.uuidString.lowercased(),
                    unit.map { AmountText.render(leg.amount, unit: $0) } ?? "\(leg.amount.coefficient) at scale \(leg.amount.scale)",
                    "effective \(leg.effective.text)", "posted \(leg.posting.text)",
                    "party " + name(values.party, names?.parties), "category " + name(values.category, names?.categories),
                    "tags " + name(values.tags, names?.tags), values.description.known.map { "description \($0)" } ?? "no description"
                ]
                return ReviewRow(id: leg.leg, targets: [leg.leg], text: "Unreviewed; " + words.joined(separator: "; "))
            }
        }
    }

    /// A field's words: the directory's names, the provider's text, or
    /// "Conflict", "Split" or "Unknown".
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
