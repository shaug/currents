import CurrentsTransport
import Foundation
import Observation

/// A new dataset's setup and its added currencies. The app sets a dataset
/// up once, with one `DefineDataset` of the household's timezone, its
/// reporting currency and the currencies it uses, and adds a currency later
/// with one `DeclareCurrency`. Both go through `CommandFlow`.
@MainActor @Observable
public final class DatasetSetupModel {
    /// The household's IANA timezone.
    public var timezone: String
    /// The chosen currencies' ISO 4217 codes, in code order.
    public private(set) var currencies: [String] = []
    /// The reporting currency, always one of `currencies`, or nil.
    public private(set) var reporting: String?
    /// The text that narrows the currency list.
    public var search = ""
    /// Where the last setup or added currency stopped without committing,
    /// until the next one starts.
    public private(set) var failure: CommandState?

    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private let newID: () -> UUID
    /// Whether the flow's command is this model's.
    @ObservationIgnored private var started = false

    /// The setup starts in `timezone`, the Mac's current zone, with
    /// `currency`, the Mac's locale currency, chosen as the reporting
    /// currency when the list offers it. `newID` gives each new record its
    /// ID, as `CommandFlow`'s gives each command its ID.
    public init(
        directory: DirectoryModel, flow: CommandFlow, timezone: String, currency: String?,
        newID: @escaping () -> UUID = UUID.init
    ) {
        (self.directory, self.flow, self.timezone, self.newID) = (directory, flow, timezone, newID)
        if let currency, Self.codes.contains(currency) {
            (currencies, reporting) = ([currency], currency)
        }
    }

    /// The currency list: every code, or the codes that hold the search's
    /// text.
    public var offered: [String] {
        search.isEmpty ? Self.codes : Self.codes.filter { $0.localizedCaseInsensitiveContains(search) }
    }

    /// Whether the window shows the setup in place of the accounts: the
    /// directory has been read and lists no currency unit.
    public var needed: Bool {
        directory.reading.value.map { !$0.units.contains { $0.kind == "Currency" } } ?? false
    }

    /// The codes of the currencies the directory lists.
    public var declared: [String] {
        directory.reading.value?.units.filter { $0.kind == "Currency" }.map(\.nativeCode) ?? []
    }

    /// The timezone as its field's accessibility value names it, with the
    /// owner's refusal of it.
    public var timezoneValue: String {
        guard case .stopped(.refused(let refusal)) = failure, refusal.field == "household_timezone" else { return timezone }
        return "\(timezone). The owner refused this timezone."
    }

    /// Chooses `code`, or drops it and, when it was the reporting
    /// currency, the reporting currency too.
    public func choose(_ code: String, _ chosen: Bool) {
        currencies.removeAll { $0 == code }
        if chosen {
            currencies = (currencies + [code]).sorted()
        } else if reporting == code {
            reporting = nil
        }
    }

    /// Makes `code` the reporting currency when it is a chosen one, or
    /// clears the reporting currency for nil.
    public func report(_ code: String?) {
        if code.map(currencies.contains) ?? true { reporting = code }
    }

    /// Previews `DefineDataset` with the timezone, the reporting currency
    /// and the chosen currencies. It draws the unit catalog's ID, each
    /// currency's in code order, then the dataset policy's and the date
    /// conversion policy's.
    public func setUp() async {
        guard let reporting, !currencies.isEmpty else { return }
        let catalog = newID()
        let units = currencies.map { Self.unit($0, id: newID()) }
        let (policy, dates) = (newID(), newID())
        let reportingID = units.first { $0["native_code"] as? String == reporting }?["id"] ?? ""
        await send(["kind": "DefineDataset", "value": [
            "household_timezone": timezone, "reporting_currency": reportingID, "unit_catalog": text(catalog),
            "currencies": units, "dataset_policy": text(policy), "date_conversion_policy": text(dates)
        ] as [String: Any]])
    }

    /// Previews `DeclareCurrency` of `code` in a new unit catalog. It draws
    /// the catalog's ID, then the unit's.
    public func addCurrency(_ code: String) async {
        let catalog = newID()
        await send(["kind": "DeclareCurrency", "value": ["unit_catalog": text(catalog), "unit": Self.unit(code, id: newID())]])
    }

    /// Once this model's command commits, reads the directory again; once
    /// it stops without committing, keeps where it stopped.
    public func afterCommand() async {
        guard started else { return }
        switch flow.state {
        case .committed:
            started = false
            await directory.load()
        case .stopped, .notCommitted, .unapproved:
            (started, failure) = (false, flow.state)
        default:
            break
        }
    }

    private func send(_ operation: [String: Any]) async {
        (started, failure) = (true, nil)
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
        await afterCommand()
    }

    /// Currency `code` as a new unit, whose exponent is its ISO 4217
    /// minor-unit count.
    private static func unit(_ code: String, id: UUID) -> [String: Any] {
        ["id": id.uuidString.lowercased(), "exponent": minorUnits(code), "native_code": code, "kind": "Currency"]
    }

    /// Every code in `Locale.commonISOCurrencyCodes`, in code order.
    public static let codes = Locale.commonISOCurrencyCodes.sorted()

    /// `code`'s ISO 4217 minor-unit count. Every code the table does not
    /// name has 2.
    public static func minorUnits(_ code: String) -> Int {
        let zero: Set = ["BIF", "CLP", "DJF", "GNF", "ISK", "JPY", "KMF", "KRW", "PYG", "RWF", "UGX", "UYI", "VND", "VUV", "XAF", "XOF", "XPF"]
        let three: Set = ["BHD", "IQD", "JOD", "KWD", "LYD", "OMR", "TND"]
        return zero.contains(code) ? 0 : three.contains(code) ? 3 : ["CLF", "UYW"].contains(code) ? 4 : 2
    }

    /// A UUID as the engine writes it.
    private func text(_ id: UUID) -> String { id.uuidString.lowercased() }
}
