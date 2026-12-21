import CurrentsTransport
import Foundation
import Observation

/// A field the Organize sheet sets on legs, as the engine names it.
public enum OrganizeField: String, CaseIterable, Sendable {
    case party = "Party", category = "Category", tag = "Tag"
}

/// One row of the split editor: a category and the owner's text for its
/// portion, an amount such as 60.00 or a share such as 3/5.
public struct SplitPortion: Equatable, Sendable {
    public var category: UUID?
    public var text: String

    public init(category: UUID? = nil, text: String = "") {
        (self.category, self.text) = (category, text)
    }
}

/// Sets, clears or splits the selected legs' party, category or tags, and
/// undoes its last committed change. Each change previews one
/// `SetOrganization` through `CommandFlow`, built from the legs selected
/// when it previews, and the approval sheet does the rest.
@MainActor @Observable
public final class OrganizationModel {
    /// The legs the owner selected in the register, with the values the
    /// register read.
    public var legs: [HistoryItemV1] = []
    /// The split editor's rows, and whether their text gives shares rather
    /// than amounts.
    public var portions = [SplitPortion(), SplitPortion()]
    public var byShares = false
    /// Why the last change sent nothing, or the owner's refusal of its
    /// preview, or nil.
    public private(set) var refusal: String?
    /// The value requests that give the legs of the last committed change
    /// their earlier values.
    private var inverse: [[String: Any]]?

    /// The flow's command while it is this model's: a change and its
    /// inverse, or an undo.
    private enum Pending { case change(inverse: [[String: Any]]), undo }

    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private var pending: Pending?

    public init(directory: DirectoryModel, flow: CommandFlow) {
        (self.directory, self.flow) = (directory, flow)
    }

    /// Whether Undo has a committed change to compensate.
    public var canUndo: Bool { inverse != nil }

    /// Previews `field` set to `ids` on the selected legs, replacing any
    /// value they hold: one party or category, or one or more tags.
    public func set(_ field: OrganizeField, to ids: [UUID]) async {
        guard field == .tag ? !ids.isEmpty : ids.count == 1 else {
            return refusal = field == .tag ? "Choose at least one tag." : "Choose one \(field.rawValue.lowercased())."
        }
        let value: [String: Any] = field == .tag ? ["kind": "Tags", "value": ids.map(Self.text)] : ["kind": "Definition", "value": Self.text(ids[0])]
        _ = await change(field, [(legs.map(\.leg), Self.set(value))])
    }

    /// Previews clearing `field` on the selected legs.
    public func clear(_ field: OrganizeField) async {
        _ = await change(field, [(legs.map(\.leg), ["kind": "Clear"])])
    }

    /// Previews each selected leg's category split across the editor's
    /// rows, by amounts in the leg's unit or by shares. It answers whether
    /// the preview waits for approval; otherwise `refusal` says why not.
    public func split() async -> Bool {
        var values: [(legs: [UUID], change: [String: Any])] = []
        for leg in legs {
            let unit = leg.amount.known?.unitID
            let rows = portions.compactMap { row -> [String: Any]? in
                guard let category = row.category.map(Self.text) else { return nil }
                guard byShares else {
                    guard let unit, let amount = Self.amount(row.text, unit: unit) else { return nil }
                    return ["category": category, "amount": amount]
                }
                guard let share = AccountSetupModel.fraction(row.text) else { return nil }
                let fraction: [String: Any] = ["numerator": String(share.numerator), "denominator": String(share.denominator)]
                return ["category": category, "share": fraction]
            }
            guard rows.count == portions.count, rows.count >= 2 else {
                refusal = "Give each row a category and " + (byShares ? "a share from 0 to 1." : "an amount, such as 60.00.")
                return false
            }
            values.append(([leg.leg], Self.set(["kind": byShares ? "Ratios" : "Amounts", "value": rows])))
        }
        return await change(.category, values)
    }

    /// Reads the selected legs' values again from `register` once it has
    /// loaded, so the next change's inverse starts from the values the
    /// last commit left. A leg the register no longer lists leaves the
    /// selection.
    public func reselect(from register: HistoryModel) {
        legs = register.legs(Set(legs.map(\.leg)))
    }

    /// Previews the inverse of the last committed change: each leg's
    /// earlier value again, or a clear where the owner had set none. Undo
    /// runs from the Edit menu, so a refused undo stays on the approval
    /// sheet rather than in `refusal`.
    public func undo() async {
        guard let inverse else { return }
        _ = await send(inverse, as: .undo)
    }

    /// Once this model's command commits, keeps the inverse of a change or
    /// drops the undone one, reads the directory again and answers true.
    /// Once the command ends without committing, it answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard let pending else { return false }
        switch flow.state {
        case .committed:
            if case .change(let inverse) = pending { self.inverse = inverse } else { inverse = nil }
            self.pending = nil
            await directory.load()
            return true
        case .idle, .stopped, .notCommitted, .unapproved:
            self.pending = nil
        default:
            break
        }
        return false
    }

    /// Previews `values`, each a change of `field` on legs, with the
    /// inverse that the selected legs' current values give.
    private func change(_ field: OrganizeField, _ values: [(legs: [UUID], change: [String: Any])]) async -> Bool {
        let requests = values.map { Self.request(field, $0.legs, $0.change) }
        return await send(requests, as: .change(inverse: Self.inverse(field, legs)))
    }

    /// Previews `values` as one `SetOrganization`. When the owner refuses a
    /// change, `refusal` keeps the reason for the Organize sheet and the flow
    /// returns to idle. When the owner refuses an undo, the flow stays
    /// stopped so the approval sheet states the refusal, and `refusal` stays
    /// nil. It answers whether the preview waits for approval.
    private func send(_ values: [[String: Any]], as kind: Pending) async -> Bool {
        guard ![.sending, .approving, .pending, .outcomeUnknown].contains(flow.state) else {
            refusal = "Finish the change in progress first."
            return false
        }
        (refusal, pending) = (nil, kind)
        let operation: [String: Any] = ["kind": "SetOrganization", "value": ["records": [Any](), "values": values]]
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
        guard case .stopped(.refused(let refused)) = flow.state else { return flow.state == .previewed }
        guard case .change = kind else { return false }
        refusal = "The owner refused this change (\(refused.errorClass.rawValue)" + (refused.field.map { " at \($0)" } ?? "") + ")."
        pending = nil
        flow.cancel()
        return false
    }

    /// The value requests that give each of `legs` its `field` value again:
    /// the value the owner set, or a clear where the owner set none. Legs
    /// with the same earlier value share one request, in the legs' order.
    private static func inverse(_ field: OrganizeField, _ legs: [HistoryItemV1]) -> [[String: Any]] {
        var groups: [(change: [String: Any], legs: [UUID])] = []
        for leg in legs {
            let resolved = switch field {
            case .party: leg.values.party
            case .category: leg.values.category
            case .tag: leg.values.tags
            }
            let change = earlier(resolved)
            if let index = groups.firstIndex(where: { NSDictionary(dictionary: $0.change).isEqual(to: change) }) {
                groups[index].legs.append(leg.leg)
            } else {
                groups.append((change, [leg.leg]))
            }
        }
        return groups.map { request(field, $0.legs, $0.change) }
    }

    /// The change that sets `resolved` again when the owner set it, or
    /// else a clear.
    private static func earlier(_ resolved: ResolvedValueV1) -> [String: Any] {
        guard resolved.owned else { return ["kind": "Clear"] }
        return switch resolved.value {
        case .reference(let id): set(["kind": "Definition", "value": text(id)])
        case .tags(let ids): set(["kind": "Tags", "value": ids.map(text)])
        case .split(let portions):
            set(["kind": "Amounts", "value": portions.map { portion -> [String: Any] in
                let amount: [String: Any] = ["coefficient": portion.amount.coefficient, "scale": portion.amount.scale,
                                             "unit_id": text(portion.amount.unitID)]
                return ["category": text(portion.category), "amount": amount]
            }])
        case .text, .conflict, .unknown: ["kind": "Clear"]
        }
    }

    /// A `LegValueRequestV1` of `change` to `field` on `legs`.
    private static func request(_ field: OrganizeField, _ legs: [UUID], _ change: [String: Any]) -> [String: Any] {
        ["field": field.rawValue, "legs": legs.map(text), "change": change, "adopts": NSNull()]
    }

    /// A change that sets `value`, replacing any value a leg holds.
    private static func set(_ value: [String: Any]) -> [String: Any] {
        ["kind": "Set", "value": ["value": value, "action": "Replace"]]
    }

    /// `text` as an amount in `unit`, written as the engine writes one,
    /// with no leading zeros and no trailing zeros after the point. The
    /// text is an optional minus sign, digits and an optional point with
    /// digits after it; any other text gives nil.
    private static func amount(_ text: String, unit: UUID) -> [String: Any]? {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        let negative = trimmed.hasPrefix("-")
        let parts = trimmed.dropFirst(negative ? 1 : 0).split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count <= 2, parts.allSatisfy({ !$0.isEmpty && $0.allSatisfy { ("0"..."9").contains($0) } }) else { return nil }
        var fraction = parts.count == 2 ? parts[1] : ""
        while fraction.hasSuffix("0") { fraction.removeLast() }
        let digits = String((parts[0] + fraction).drop { $0 == "0" })
        let coefficient = digits.isEmpty ? "0" : (negative ? "-" : "") + digits
        return ["coefficient": coefficient, "scale": fraction.count, "unit_id": Self.text(unit)]
    }

    /// A UUID as the engine writes it.
    private static func text(_ id: UUID) -> String { id.uuidString.lowercased() }
}
