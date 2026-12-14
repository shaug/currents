import CurrentsTransport
import Foundation
import Observation

/// One inbox row: the item's ID, its targets, and its words, which the
/// view shows and VoiceOver reads.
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
/// and the owner's threshold.
@MainActor @Observable
public final class ReviewModel {
    public private(set) var reading: Reading<[ReviewRow]> = .loading
    public var filter = ReviewFilter()
    public var selection: Set<UUID> = []

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let settings: UserDefaults

    public init(read: ReadClient, directory: DirectoryModel, settings: UserDefaults) {
        (self.read, self.directory, self.settings) = (read, directory, settings)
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

    /// Reads the inbox through the filter, at the directory's head and an
    /// effective scope that ends on `effectiveEnd`. It reads the directory
    /// first when it has none, for the rows' names.
    public func load(effectiveEnd: CivilDate) async {
        if directory.reading.value == nil { await directory.load() }
        let names = directory.reading.value
        reading = await read.query(inbox(), effectiveEnd: effectiveEnd).map { Self.rows($0, names) }
    }

    /// The `QueryReview` of the filter. Each nil optional becomes JSON null.
    private func inbox() -> ReadQuery<ReviewResponseV1> {
        let minimum = filter.overThreshold ? threshold.flatMap { Self.amount($0.amount, unit: $0.unit) } : nil
        let fields: [String: any Sendable] = [
            "targets": [String](),
            "dispositions": ReviewDisposition.allCases.filter(filter.dispositions.contains).map(\.rawValue),
            "new_counterparty": filter.newCounterparty, "min_amount": minimum as any Sendable,
            "suspected_duplicate": filter.suspectedDuplicate, "page_cursor": String?.none as any Sendable
        ]
        return ReadQuery(kind: "QueryReview", fields: ["filter": fields])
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
