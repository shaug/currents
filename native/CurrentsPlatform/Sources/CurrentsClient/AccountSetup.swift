import CurrentsTransport
import Foundation
import Observation

/// A new External account: its name, class, currency and the household's
/// ownership share. Create previews one `SetAccountCatalog` through
/// `CommandFlow`, and the approval sheet does the rest.
@MainActor @Observable
public final class AccountSetupModel {
    /// The classes an External account can have, as the engine names them.
    public enum AccountClass: String, CaseIterable, Sendable {
        case asset = "Asset", liability = "Liability"
    }

    public var name = ""
    public var accountClass = AccountClass.asset
    /// The chosen currency unit's ID, or nil.
    public var currency: UUID?
    /// The ownership share as the owner types it, such as 1, 0.5 or 1/3.
    /// It has no default.
    public var share = ""

    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private let newID: () -> UUID
    /// Whether the flow's command is this model's.
    @ObservationIgnored private var started = false

    /// `newID` gives the new account, component and catalog revision their
    /// IDs, in that order.
    public init(directory: DirectoryModel, flow: CommandFlow, newID: @escaping () -> UUID = UUID.init) {
        (self.directory, self.flow, self.newID) = (directory, flow, newID)
    }

    /// The currency units the directory lists, which the currency picker
    /// offers.
    public var currencies: [DirectoryUnit] {
        directory.reading.value?.units.filter { $0.kind == "Currency" } ?? []
    }

    /// The share in lowest terms when the field holds a fraction from 0 to
    /// 1, or nil.
    public var fraction: (numerator: Int, denominator: Int)? { Self.fraction(share) }

    /// Whether Create can send: the account has a name, a listed currency
    /// and a share from 0 to 1.
    public var ready: Bool {
        !name.trimmingCharacters(in: .whitespaces).isEmpty
            && currencies.contains { $0.unitID == currency } && fraction != nil
    }

    /// Previews `SetAccountCatalog` of a new open External account with no
    /// aliases and no overlaps, or sends nothing unless `ready`. It draws
    /// the account's ID, the component's, then the catalog revision's.
    public func create() async {
        guard ready, let currency, let share = fraction else { return }
        let (account, component, revision) = (text(newID()), text(newID()), text(newID()))
        let catalog: [String: Any] = [
            "account_id": account, "component_id": component, "account_class": accountClass.rawValue,
            "unit_id": text(currency), "normal_sign": accountClass == .asset ? "Debit" : "Credit",
            "aliases": [Any](), "lifecycle": "Open", "display_name": name
        ]
        let ownership: [String: Any] = [
            "account_id": account,
            "share": ["numerator": String(share.numerator), "denominator": String(share.denominator)]
        ]
        let request: [String: Any] = [
            "revision_id": revision, "prior_revision": NSNull(), "catalog": catalog, "ownership": ownership,
            "origin": ["kind": "External"], "overlaps": [Any]()
        ]
        started = true
        let operation: [String: Any] = ["kind": "SetAccountCatalog", "value": request]
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
        await afterCommand()
    }

    /// Once this model's command commits, clears the form, reads the
    /// directory again and answers true. Once the command ends without
    /// committing, it keeps the form and answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard started else { return false }
        switch flow.state {
        case .committed:
            (started, name, currency, share) = (false, "", nil, "")
            await directory.load()
            return true
        case .idle, .stopped, .notCommitted, .unapproved:
            started = false
        default:
            break
        }
        return false
    }

    /// `text` as a fraction from 0 to 1 in lowest terms: a whole number, a
    /// decimal such as 0.25, or a ratio such as 1/3.
    static func fraction(_ text: String) -> (numerator: Int, denominator: Int)? {
        let ratio = text.trimmingCharacters(in: .whitespaces).split(separator: "/", omittingEmptySubsequences: false)
        var numerator: Int?, denominator: Int?
        if ratio.count == 2, Self.digits(ratio[0]), Self.digits(ratio[1]) {
            (numerator, denominator) = (Int(ratio[0]), Int(ratio[1]))
        } else if ratio.count == 1 {
            let decimal = ratio[0].split(separator: ".", omittingEmptySubsequences: false)
            let places = decimal.count == 2 ? decimal[1].count : 0
            if decimal.count <= 2, decimal.allSatisfy(Self.digits), places <= 18 {
                (numerator, denominator) = (Int(decimal.joined()), (0 ..< places).reduce(1) { value, _ in value * 10 })
            }
        }
        guard let numerator, let denominator, denominator > 0, numerator <= denominator else { return nil }
        var (a, b) = (numerator, denominator)
        while b != 0 { (a, b) = (b, a % b) }
        return (numerator / a, denominator / a)
    }

    /// Whether `part` is one or more ASCII digits.
    private static func digits(_ part: Substring) -> Bool {
        !part.isEmpty && part.allSatisfy { ("0" ... "9").contains($0) }
    }

    /// A UUID as the engine writes it.
    private func text(_ id: UUID) -> String { id.uuidString.lowercased() }
}
