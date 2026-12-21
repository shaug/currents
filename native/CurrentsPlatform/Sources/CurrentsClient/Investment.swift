import CurrentsTransport
import Foundation
import Observation

/// A `HoldingValueV1`: a holding's value in the valuation currency, or
/// "Unknown value" and why.
public struct HoldingValueV1: Decodable, Sendable {
    public let value: Amount?, unknown: String?

    private struct Computed: Decodable { let value: Amount, converted: AccountValuationV1.Converted? }
    private struct Mismatch: Decodable {
        let price: Int, position: Int
        private enum CodingKeys: String, CodingKey { case price = "price_basis", position = "position_basis" }
        var text: String { "Unknown value: the latest price is for basis \(price) and the holding is on basis \(position)" }
    }
    private enum Key: String, CodingKey { case kind, value }

    public init(from decoder: any Decoder) throws {
        let tagged = try decoder.container(keyedBy: Key.self)
        guard try tagged.decode(String.self, forKey: .kind) == "Unknown" else {
            let computed = try tagged.decode(Computed.self, forKey: .value)
            (value, unknown) = (computed.converted?.value ?? computed.value, nil)
            return
        }
        let reason = try tagged.nestedContainer(keyedBy: Key.self, forKey: .value)
        value = nil
        unknown = switch try reason.decode(String.self, forKey: .kind) {
        case "NoPrice": "Unknown value: no price"
        case "MissingRate": "Unknown value: no rate converts the price"
        case "BasisMismatch":
            try reason.decode(Mismatch.self, forKey: .value).text
        default: throw DecodingError.dataCorruptedError(forKey: .kind, in: reason, debugDescription: "unknown value")
        }
    }
}

/// An `AccountValuationV1`, which a `QueryValuation` answers: each cash
/// balance and holding of the account scope, the known subtotal and the
/// holdings with no computed value.
public struct AccountValuationV1: QueryOutput {
    public static let kind = "Valuation"

    /// A value converted into the valuation currency.
    public struct Converted: Decodable, Sendable { public let value: Amount }

    /// A cash account's balance, and its converted value when it is in
    /// another currency and a rate converts it.
    public struct Cash: Decodable, Sendable { public let account: UUID, balance: Amount, converted: Converted? }

    /// A holding's security, quantity account, quantity and value.
    public struct Position: Decodable, Sendable {
        public let position: UUID, security: UUID, quantityAccount: UUID, quantity: Amount, value: HoldingValueV1

        private enum CodingKeys: String, CodingKey { case position, security, quantityAccount = "quantity_account", quantity, value }
    }

    public let cash: [Cash], positions: [Position], known: Amount, unknown: [UUID]
}

/// An `AllocationV1`, which a `QueryAllocation` answers: each security's
/// value and its share of the known subtotal, N/10,000 in lowest terms, and
/// the securities with no computed value.
public struct AllocationV1: QueryOutput {
    public static let kind = "Allocation"

    public struct Share: Decodable, Sendable {
        public struct Fraction: Decodable, Sendable { public let numerator: String, denominator: String }
        public let security: UUID, value: Amount, share: Fraction
    }

    public let shares: [Share], unknown: [UUID]
}

/// The lots a `QueryLots` answers: each one's quantity, acquisition date,
/// remaining quantity and remaining cost.
public struct LotsV1: QueryOutput {
    public static let kind = "Lots"

    public struct Lot: Decodable, Sendable {
        public let acquired: SourceValue<CivilDate>, quantity: Amount, remaining: Amount, remainingCost: SourceValue<Amount>

        private enum CodingKeys: String, CodingKey { case acquired, quantity, remaining, remainingCost = "remaining_cost" }
    }

    public let lots: [Lot]

    public init(from decoder: any Decoder) throws {
        lots = try decoder.singleValueContainer().decode([Lot].self)
    }
}

/// An `UnrealizedV1`, which a `QueryUnrealized` answers: a holding's value,
/// its lots' remaining cost and their difference, or why they are
/// unavailable.
public struct UnrealizedV1: QueryOutput {
    public static let kind = "Unrealized"

    public struct Known: Decodable, Sendable {
        public let value: Amount, remainingCost: Amount, difference: Amount
        private enum CodingKeys: String, CodingKey { case value, remainingCost = "remaining_cost", difference }
    }

    public let known: Known?, unavailable: String?

    private struct Unavailable: Decodable {
        struct Reason: Decodable { let kind: String }
        let reason: Reason
    }
    private enum Key: String, CodingKey { case kind, value }

    public init(from decoder: any Decoder) throws {
        let unrealized = try decoder.container(keyedBy: Key.self)
        switch try unrealized.decode(String.self, forKey: .kind) {
        case "Known": (known, unavailable) = (try unrealized.decode(Known.self, forKey: .value), nil)
        case "Unavailable":
            known = nil
            unavailable = switch try unrealized.decode(Unavailable.self, forKey: .value).reason.kind {
            case "UnknownCost": "a lot has an unknown cost"
            case "UntracedQuantity": "the lots do not account for the quantity held"
            case "NoValue": "the holding has no computed value"
            default: throw DecodingError.dataCorruptedError(forKey: .value, in: unrealized, debugDescription: "unknown gap")
            }
        default: throw DecodingError.dataCorruptedError(forKey: .kind, in: unrealized, debugDescription: "unknown unrealized")
        }
    }
}

/// One cash balance or holding in words: its account's name, the
/// holding's quantity, and the value or why it is unknown.
public struct HoldingRow: Equatable, Sendable, Identifiable {
    public let id: UUID, name: String, quantity: String?, value: String

    public var text: String { "\(name): " + [quantity, value].compactMap(\.self).joined(separator: ", ") }
}

/// An account scope's valuation in words: its cash and holdings rows, the
/// known total, the holdings whose value is unknown, and each security's
/// share of the known total, named by its unit.
public struct Holdings: Sendable {
    public let cash: [HoldingRow], holdings: [HoldingRow], known: String, unknown: [String], allocation: [String]

    init(_ valuation: AccountValuationV1, allocation: AllocationV1?, words: ForecastWords) {
        cash = valuation.cash.map { cash in
            let converted = cash.converted.map { " (\(words.render($0.value)))" } ?? ""
            return HoldingRow(id: cash.account, name: words.account(cash.account), quantity: nil,
                              value: words.render(cash.balance) + converted)
        }
        holdings = valuation.positions.map { position in
            HoldingRow(id: position.position, name: words.account(position.quantityAccount),
                       quantity: words.render(position.quantity),
                       value: position.value.value.map(words.render) ?? position.value.unknown ?? "Unknown value")
        }
        known = words.render(valuation.known)
        unknown = holdings.filter { valuation.unknown.contains($0.id) }.map(\.name)
        let code = { (security: UUID) in
            let unit = valuation.positions.first { $0.security == security }?.quantity.unitID
            return words.names?.units.first { $0.unitID == unit }?.nativeCode ?? "Security \(security.uuidString.lowercased())"
        }
        self.allocation = (allocation?.shares ?? []).map { share in
            let hundredths = (Int(share.share.numerator) ?? 0) * 10_000 / max(Int(share.share.denominator) ?? 1, 1)
            return "\(code(share.security)): \(words.render(share.value)), \(hundredths / 100).\(String(format: "%02d", hundredths % 100))%"
        } + (allocation?.unknown ?? []).map { "\(code($0)): unknown value" }
    }
}

/// The holding the owner opened: its lots and its unrealized amount, in
/// words.
public struct OpenedHolding: Sendable {
    public let id: UUID, name: String
    public let lots: Reading<[String]>, unrealized: Reading<String>
}

/// The holdings of the accounts the owner selects, valued together on one
/// day in the reporting currency `QueryDataset` gives. `load(effectiveEnd:)`
/// reads that currency. `select(_:)` sends `QueryValuation` and
/// `QueryAllocation` of the accounts at the same basis, and `open(_:)` sends
/// `QueryLots` and `QueryUnrealized` of one holding. An answer that arrives
/// after the owner selects other accounts or opens another holding is
/// dropped.
@MainActor @Observable
public final class InvestmentModel {
    /// The reporting currency, or nil when the governing one is unknown.
    public private(set) var currency: Reading<UUID?> = .loading
    /// The selected accounts' holdings, or nil with none selected.
    public private(set) var holdings: Reading<Holdings>?
    public private(set) var opened: OpenedHolding?
    /// The selected accounts.
    public private(set) var accounts: [UUID] = []

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    /// The day every read values on: where the currency read's effective
    /// scope ends.
    @ObservationIgnored private var day: CivilDate?

    public init(read: ReadClient, directory: DirectoryModel) {
        (self.read, self.directory) = (read, directory)
    }

    /// Reads the reporting currency that governs on `effectiveEnd`, at the
    /// directory's head, then values the selected accounts again.
    public func load(effectiveEnd: CivilDate) async {
        day = effectiveEnd
        if directory.reading.value == nil { await directory.load() }
        currency = await read.query(ReadQuery<DatasetV1>(kind: "QueryDataset", fields: [:]), effectiveEnd: effectiveEnd)
            .map(\.reportingCurrency.known)
        await select(accounts)
    }

    /// Values `accounts` together. It sends nothing for no accounts or
    /// without a known reporting currency.
    public func select(_ accounts: [UUID]) async {
        (self.accounts, holdings, opened) = (accounts, nil, nil)
        guard !accounts.isEmpty, let basis = currency.basis,
              let fields = fields(["accounts": accounts.map { $0.uuidString.lowercased() }]) else { return }
        holdings = .loading
        let valuation = await read.query(ReadQuery<AccountValuationV1>(kind: "QueryValuation", fields: fields), at: basis)
        let allocation = await read.query(ReadQuery<AllocationV1>(kind: "QueryAllocation", fields: fields), at: basis)
        guard self.accounts == accounts else { return }
        let words = ForecastWords(names: directory.reading.value)
        holdings = valuation.map { Holdings($0, allocation: allocation.value, words: words) }
    }

    /// Reads `holding`'s lots and unrealized amount at the holdings' basis.
    public func open(_ holding: HoldingRow) async {
        guard let basis = holdings?.basis, let fields = fields(["position": holding.id.uuidString.lowercased()]) else { return }
        opened = OpenedHolding(id: holding.id, name: holding.name, lots: .loading, unrealized: .loading)
        let lots = await read.query(ReadQuery<LotsV1>(kind: "QueryLots", fields: fields.filter { $0.key != "currency" }), at: basis)
        let unrealized = await read.query(ReadQuery<UnrealizedV1>(kind: "QueryUnrealized", fields: fields), at: basis)
        guard opened?.id == holding.id else { return }
        let words = ForecastWords(names: directory.reading.value)
        opened = OpenedHolding(
            id: holding.id, name: holding.name,
            lots: lots.map { $0.lots.map { lot in
                let cost = lot.remainingCost.known.map { "remaining cost \(words.render($0))" } ?? "Unknown basis"
                return "\(words.render(lot.quantity)) acquired on \(lot.acquired.known?.text ?? "an unknown date"), "
                    + "\(words.render(lot.remaining)) remaining, \(cost)"
            } },
            unrealized: unrealized.map { unrealized in
                guard let known = unrealized.known else { return "Unavailable: \(unrealized.unavailable ?? "")" }
                return "Unrealized \(words.render(known.difference)): value \(words.render(known.value)) "
                    + "less remaining cost \(words.render(known.remainingCost))"
            }
        )
    }

    /// `fields` with the reporting currency and the day, or nil without a
    /// known currency.
    private func fields(_ fields: [String: any Sendable]) -> [String: any Sendable]? {
        guard let currency = currency.value ?? nil, let day else { return nil }
        return fields.merging(["currency": currency.uuidString.lowercased(), "on": day.text]) { $1 }
    }
}
