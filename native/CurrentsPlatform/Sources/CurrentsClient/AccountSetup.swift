import CurrentsTransport
import Foundation
import Observation

/// A new account: its name, class, currency and the household's ownership
/// share, and for an Internal account its control role and the date it
/// starts. Create previews one `SetAccountCatalog` through `CommandFlow`,
/// and the approval sheet does the rest. Rename and Close preview a
/// revision of an account's current catalog entry the same way.
@MainActor @Observable
public final class AccountSetupModel {
    /// Whether the account holds outside money or is one of the household's
    /// own control accounts.
    public enum Kind: String, CaseIterable, Sendable {
        case external = "External", `internal` = "Internal"
    }

    /// The account classes, as the engine names them.
    public enum AccountClass: String, CaseIterable, Sendable {
        case asset = "Asset", liability = "Liability", equity = "Equity", income = "Income", expense = "Expense"
    }

    /// The control roles an Internal account can have, as the engine names
    /// them.
    public enum ControlRole: String, CaseIterable, Sendable {
        case unresolvedEquity = "UnresolvedEquity", openingEquity = "OpeningEquity", incomeFlow = "IncomeFlow"
        case expenseFlow = "ExpenseFlow", clearing = "Clearing", taxPrepayment = "TaxPrepayment"
        case quantityControl = "QuantityControl", investmentCarrying = "InvestmentCarrying"
        case disposalClearing = "DisposalClearing", exchangeControl = "ExchangeControl", realizedGain = "RealizedGain"
    }

    public var kind = Kind.external
    public var name = ""
    public var accountClass = AccountClass.asset
    /// An Internal account's control role. It has no default.
    public var role: ControlRole?
    /// The date an Internal account starts, as YYYY-MM-DD.
    public var start = ""
    /// The chosen currency unit's ID, or nil.
    public var currency: UUID?
    /// The ownership share as the owner types it, such as 1, 0.5 or 1/3.
    /// It has no default.
    public var share = ""
    /// Every page of the catalog the last read listed.
    public private(set) var catalog: Reading<[CatalogEntryV1]> = .loading
    /// Why the owner refused this model's last revision, when the account
    /// changed after the catalog was read; nil otherwise.
    public private(set) var changed: String?
    /// Why the owner stopped this model's last Create, until the next one.
    public private(set) var stopped: NotCurrent?

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private let newID: () -> UUID
    /// The flow's command when it is this model's.
    @ObservationIgnored private var open: Command?
    /// Where the last catalog read's effective scope ends.
    @ObservationIgnored private var end: CivilDate?

    private enum Command { case create, revision }

    /// `newID` gives the new account, component and catalog revision their
    /// IDs, in that order, and each revision its ID.
    public init(read: ReadClient, directory: DirectoryModel, flow: CommandFlow, newID: @escaping () -> UUID = UUID.init) {
        (self.read, self.directory, self.flow, self.newID) = (read, directory, flow, newID)
    }

    /// The currency units the directory lists, which the currency picker
    /// offers.
    public var currencies: [DirectoryUnit] {
        directory.reading.value?.units.filter { $0.kind == "Currency" } ?? []
    }

    /// The share in lowest terms when the field holds a fraction from 0 to
    /// 1, or nil.
    public var fraction: (numerator: Int, denominator: Int)? { Self.fraction(share) }

    /// The classes the class picker offers: Asset and Liability for an
    /// External account, and every class for an Internal one, whose role
    /// the engine checks the class against.
    public var classes: [AccountClass] {
        kind == .external ? [.asset, .liability] : AccountClass.allCases
    }

    /// The field the owner's refusal of the last Create names, such as
    /// `catalog.account_class`, or nil.
    public var refusedField: String? {
        if case .refused(let refusal)? = stopped { refusal.field } else { nil }
    }

    /// Whether Create can send: the account has a name, an offered class, a
    /// listed currency and a share from 0 to 1, and an Internal account
    /// also has a role and a start date.
    public var ready: Bool {
        !name.trimmingCharacters(in: .whitespaces).isEmpty && classes.contains(accountClass)
            && currencies.contains { $0.unitID == currency } && fraction != nil
            && (kind == .external || (role != nil && startDate != nil))
    }

    /// Previews `SetAccountCatalog` of a new open account with no aliases
    /// and no overlaps, or sends nothing unless `ready`. It draws the
    /// account's ID, the component's, then the catalog revision's.
    public func create() async {
        guard ready, let currency, let share = fraction else { return }
        var origin: [String: Any] = ["kind": "External"]
        if kind == .internal, let role, let day = startDate {
            let created: [String: Any] = ["kind": "Date", "civil": day.text, "original_text": day.text]
            origin = ["kind": "Internal", "value": ["role": role.rawValue, "created_at": created]]
        }
        let (account, component, revision) = (text(newID()), text(newID()), text(newID()))
        let catalog: [String: Any] = [
            "account_id": account, "component_id": component, "account_class": accountClass.rawValue,
            "unit_id": text(currency), "normal_sign": [.asset, .expense].contains(accountClass) ? "Debit" : "Credit",
            "aliases": [Any](), "lifecycle": "Open", "display_name": name
        ]
        let ownership: [String: Any] = [
            "account_id": account,
            "share": ["numerator": String(share.numerator), "denominator": String(share.denominator)]
        ]
        let request: [String: Any] = [
            "revision_id": revision, "prior_revision": NSNull(), "catalog": catalog, "ownership": ownership,
            "origin": origin, "overlaps": [Any]()
        ]
        stopped = nil
        await start(.create, request)
    }

    /// Drops the preview the owner stopped, so the flow is idle again, and
    /// forgets why.
    public func dismiss() {
        if stopped != nil { flow.cancel() }
        stopped = nil
    }

    /// Reads every page of the catalog at the directory's head, with an
    /// effective scope that ends on `effectiveEnd`.
    public func loadCatalog(effectiveEnd: CivilDate) async {
        end = effectiveEnd
        let first = ReadQuery<CatalogPageV1>(kind: "QueryCatalog", fields: ["page_cursor": nil as String?])
        var page = await read.query(first, effectiveEnd: effectiveEnd)
        var entries = page.value?.entries ?? []
        while let basis = page.basis, let cursor = page.value?.nextCursor {
            page = await read.query(ReadQuery<CatalogPageV1>(kind: "QueryCatalog", fields: ["page_cursor": cursor]), at: basis)
            entries += page.value?.entries ?? []
        }
        catalog = page.map { _ in entries }
    }

    /// The current catalog entry of `account` that a revision can name: one
    /// with a revision and an origin, from the last catalog read.
    public func entry(_ account: UUID) -> CatalogEntryV1? {
        catalog.value?.first { $0.accountID == account && $0.revision != nil && $0.origin != nil }
    }

    /// Previews a revision of `account`'s catalog entry named `name`, or
    /// sends nothing when the entry is missing or the name is blank.
    public func rename(_ account: UUID, to name: String) async {
        guard !name.trimmingCharacters(in: .whitespaces).isEmpty else { return }
        await revise(account, field: "display_name", to: name)
    }

    /// Previews a revision of `account`'s catalog entry with lifecycle
    /// `Closed`, or sends nothing when the entry is missing or closed.
    public func close(_ account: UUID) async {
        guard entry(account)?.lifecycle != "Closed" else { return }
        await revise(account, field: "lifecycle", to: "Closed")
    }

    /// Once this model's command commits, clears a new account's form,
    /// reads the directory and the catalog again and answers true. When the
    /// owner stops a new account's preview, it keeps the form and says why.
    /// When the owner refuses a revision on `prior_revision`, it reads the
    /// catalog again and says the account changed. Once the command ends
    /// without committing, it keeps the form and answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard let command = open else { return false }
        switch flow.state {
        case .committed:
            open = nil
            if command == .create { (name, currency, share, role, start) = ("", nil, "", nil, "") }
            await directory.load()
            if let end { await loadCatalog(effectiveEnd: end) }
            return true
        case .stopped(let reason) where command == .create:
            (open, stopped) = (nil, reason)
        case .stopped(.refused(let refusal)) where command == .revision && refusal.field == "prior_revision":
            open = nil
            changed = "The account changed after Currents read it. Check it and make the change again."
            if let end { await loadCatalog(effectiveEnd: end) }
        case .idle, .stopped, .notCommitted, .unapproved:
            open = nil
        default:
            break
        }
        return false
    }

    /// Previews `SetAccountCatalog` of `account`'s current entry with
    /// `field` of its catalog set to `value`: it names the entry's revision
    /// as the prior one and sends its other catalog fields, ownership and
    /// origin unchanged under a new revision ID.
    private func revise(_ account: UUID, field: String, to value: String) async {
        guard open == nil, let entry = entry(account), let revision = entry.revision, let origin = entry.origin,
              var catalog = entry.catalog.json as? [String: Any] else { return }
        catalog[field] = value
        let request: [String: Any] = [
            "revision_id": text(newID()), "prior_revision": text(revision), "catalog": catalog,
            "ownership": entry.ownership.json, "origin": origin.json, "overlaps": [Any]()
        ]
        changed = nil
        await start(.revision, request)
    }

    /// Opens `command` and previews `request` as a `SetAccountCatalog`.
    private func start(_ command: Command, _ request: [String: Any]) async {
        open = command
        let operation: [String: Any] = ["kind": "SetAccountCatalog", "value": request]
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
        await afterCommand()
    }

    /// The start date when the field holds one as YYYY-MM-DD, or nil.
    private var startDate: CivilDate? { CivilDate(text: start.trimmingCharacters(in: .whitespaces)) }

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
