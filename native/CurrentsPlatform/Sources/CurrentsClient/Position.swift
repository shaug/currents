import CurrentsTransport
import Foundation
import Observation

/// One row of the position view in words: a component's position as the
/// engine answers it, or the household aggregate. The view shows `text` and
/// reads it aloud, so every state sits beside the amount.
public struct PositionRow: Equatable, Sendable, Identifiable {
    /// The component, or nil for the household aggregate.
    public let component: UUID?
    /// The selected amount as `AmountText` writes it, or nil when none is
    /// selected.
    public let amount: String?
    public let text: String

    public var id: String { component?.uuidString ?? "household" }
}

/// The positions the app shows. Only `load(effectiveEnd:)` changes
/// `reading`.
@MainActor @Observable
public final class PositionModel {
    public private(set) var reading: Reading<[PositionRow]> = .loading

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel

    public init(read: ReadClient, directory: DirectoryModel) {
        (self.read, self.directory) = (read, directory)
    }

    /// Reads the position of every component the directory lists, at most
    /// 256 to a query, every query at the first one's basis. It reads the
    /// directory first when it holds none. It writes a row per component
    /// and one for the household.
    public func load(effectiveEnd: CivilDate) async {
        if directory.reading.value == nil { await directory.load() }
        guard let names = directory.reading.value else {
            reading = directory.reading.map { _ in [] }
            return
        }
        let components = names.accounts.flatMap(\.components)
        var last = directory.reading.map { _ in [PositionV1]() }
        for start in stride(from: 0, to: components.count, by: 256) {
            let scope = components[start ..< min(start + 256, components.count)].map { $0.id.uuidString.lowercased() }
            let query = ReadQuery<PositionV1>(kind: "QueryPosition", fields: ["scope": ["accounts": [String](), "components": scope]])
            let page = if let basis = last.basis, start > 0 {
                await read.query(query, at: basis)
            } else {
                await read.query(query, effectiveEnd: effectiveEnd)
            }
            guard page.value != nil, let pages = last.value else {
                reading = page.map { _ in [] }
                return
            }
            last = page.map { pages + [$0] }
        }
        reading = last.map { PositionRow.rows($0, names) }
    }
}

extension Reading {
    /// The basis a current or historical reading answered at.
    public var basis: ReadBasis? {
        switch self {
        case .current(_, let basis, _), .historical(_, let basis, _): basis
        case .loading, .notCurrent: nil
        }
    }

    /// The reading with `transform` applied to its value.
    func map<Other>(_ transform: (Value) -> Other) -> Reading<Other> {
        switch self {
        case .loading: .loading
        case .current(let value, let basis, let health): .current(transform(value), basis: basis, health: health)
        case .historical(let value, let basis, let head): .historical(transform(value), basis: basis, processedHead: head)
        case .notCurrent(let reason, let commit): .notCurrent(reason, lastCommit: commit)
        }
    }
}

extension PositionRow {
    /// One row for each component `pages` name, in the directory's order,
    /// then one for the household. Each page's aggregate covers only its own
    /// components, so the household row shows an aggregate only when one page
    /// names every component.
    static func rows(_ pages: [PositionV1], _ names: Directory) -> [PositionRow] {
        guard let page = pages.first else { return [] }
        let words = Words(units: names.units)
        let components = names.accounts.flatMap(\.components)
        let rows = pages.flatMap { page in
            let scope = Set(page.movements.map(\.component))
            return components.filter { scope.contains($0.id) }.map { row($0, page, words) }
        }
        guard pages.count == 1 else {
            let text = "Household total not shown. Its \(components.count) components take \(pages.count) queries, and each query's aggregate covers only its own components"
            return rows + [PositionRow(component: nil, amount: nil, text: text)]
        }
        let name = { (id: UUID) in components.first { $0.id == id }?.displayName ?? "an unlisted component" }
        var aggregate = switch page.aggregate {
        case .exact(let total): ["Household total: \(words.amount(total))"]
        case .knownSubtotal(let known, let omitted, let obstructions):
            ["Household known subtotal: \(words.amount(known))",
             "Omitted: " + omitted.map { "\(name($0.component)) (\(words.code($0.reason)))" }.joined(separator: ", "),
             "Obstructions: " + obstructions.map(words.code).joined(separator: ", ")]
        case .range(let low, let high): ["Household range: \(words.amount(low)) to \(words.amount(high))"]
        case .indeterminate(let obstructed, let obstructions):
            ["Household total unknown", "Obstructed: " + obstructed.map { name($0.component) }.joined(separator: ", "),
             "Obstructions: " + obstructions.map(words.code).joined(separator: ", ")]
        }
        if !page.missingInputs.isEmpty {
            aggregate.append("Missing inputs: " + page.missingInputs.map(words.code).joined(separator: ", "))
        }
        return rows + [PositionRow(component: nil, amount: nil, text: aggregate.joined(separator: ". "))]
    }

    /// The row of `component` in `page`.
    private static func row(_ component: Directory.Account.Component, _ page: PositionV1, _ words: Words) -> PositionRow {
        let id = component.id
        let selected = Set(page.selectedBasis)
        let balances = page.assertions.filter { $0.component == id && $0.kind == "Posted" }
        let manual = page.manualAssertions.filter { $0.component == id }
        let chosen = (balances + manual).filter { selected.contains($0.id) }.map { ($0.id, $0.amount, $0.asOf) }
        var parts = [component.displayName]
        let amount = chosen.first.map { words.amount($0.1) }
        if let amount, let first = chosen.first {
            parts.append("\(amount) as of \(first.2.text)")
            for freshness in page.freshness where freshness.source == first.0 {
                parts.append(words.freshness(freshness.status, freshness.threshold))
            }
        } else {
            var missing = ["No selected balance"]
            if balances.count > 1 { missing.append("Conflict between " + balances.map { words.amount($0.amount) }.joined(separator: " and ")) }
            if manual.count > 1 { missing.append("Manual conflict between " + manual.map { words.amount($0.amount) }.joined(separator: " and ")) }
            if !page.anchoredBalance.contains(where: { $0.component == id }) { missing.append("Unknown opening") }
            parts.append(missing.joined(separator: ". "))
        }
        for coverage in page.coverage where chosen.contains(where: { $0.0 == coverage.observation }) {
            parts += coverage.entries.map { "Coverage: \($0.status) from \($0.scope.start?.text ?? "any date") to \($0.scope.end?.text ?? "any date")" }
        }
        for discrepancy in page.discrepancies where discrepancy.component == id {
            parts.append("Discrepancy: " + discrepancy.differences.map(words.amount).joined(separator: ", "))
        }
        for anchored in page.anchoredBalance where anchored.component == id {
            parts.append("Anchored balance \(anchored.amount.known.map(words.amount) ?? "unknown") through \(anchored.through.text)")
        }
        for movements in page.movements where movements.component == id {
            parts.append("Movements: \(movements.count), net \(movements.net.known.map(words.amount) ?? "unknown")")
        }
        let pending = page.pending.filter { $0.component == id }.count
        if pending > 0 { parts.append("Pending: \(pending)") }
        for conversion in page.conversions where conversion.component == id {
            let rate = "\(words.amount(conversion.rate.price)) per \(words.unit(conversion.rate.per))"
            parts += ["Rate \(rate) observed \(conversion.observed.text)", words.freshness(conversion.status, conversion.threshold),
                      conversion.converted.map { "Converts to \(words.amount($0))" } ?? "Does not convert"]
        }
        return PositionRow(component: id, amount: amount, text: parts.joined(separator: ". "))
    }
}

/// How a row writes amounts, codes and freshness.
private struct Words {
    let units: [DirectoryUnit]

    func amount(_ amount: Amount) -> String {
        guard let unit = units.first(where: { $0.unitID == amount.unitID }) else { return "an amount in an unlisted unit" }
        return AmountText.render(amount, unit: unit)
    }

    func unit(_ id: UUID) -> String { units.first { $0.unitID == id }?.nativeCode ?? "an unlisted unit" }

    /// An engine code such as `unknown_opening` as "unknown opening".
    func code(_ code: String) -> String { code.replacingOccurrences(of: "_", with: " ") }

    /// "Fresh" or "Stale" with the threshold, or why freshness is not known.
    func freshness(_ status: FreshnessStatus, _ threshold: Seconds) -> String {
        let seconds = threshold.value
        let limit = seconds % 86_400 == 0 ? "\(seconds / 86_400) days" : "\(seconds) seconds"
        return switch status {
        case .fresh: "Fresh within \(limit)"
        case .stale: "Stale after \(limit)"
        case .unknown: "Freshness unknown"
        case .notAssessed: "Freshness not assessed"
        }
    }
}
