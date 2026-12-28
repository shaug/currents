import CurrentsTransport
import Foundation
import Observation

// The `PlanningPageV1`, `ForecastRunV1` and `ForecastComparisonV1` parts the
// forecasts view shows. A struct decodes only the fields it names; its enums
// and tagged unions throw on a value they do not know.

/// A record's identity and the version of its revision.
public struct RevisionV1: Decodable, Equatable, Sendable { public let identity: UUID, version: Int }

/// One page of a planning listing, which a `QueryPlanning` answers. Only
/// the vector of the listing the query named holds items.
public struct PlanningPageV1: QueryOutput {
    public static let kind = "Planning"

    /// A commitment's current revision, under its own record ID, its base
    /// amount and the record as the engine wrote it, which an edit revises.
    public struct Commitment: Decodable, Sendable {
        public let id: UUID, revision: RevisionV1, amount: Amount
        let wire: JSONValue

        private enum Key: String, CodingKey { case id, revision, amounts }

        public init(from decoder: any Decoder) throws {
            let commitment = try decoder.container(keyedBy: Key.self)
            id = try commitment.decode(UUID.self, forKey: .id)
            revision = try commitment.decode(RevisionV1.self, forKey: .revision)
            amount = try commitment.decode(Base.self, forKey: .amounts).amount
            wire = try JSONValue(from: decoder)
        }
    }

    /// A forecast assumption's current revision, under its own record ID,
    /// its account, its base monthly amount and the record as the engine
    /// wrote it, which an edit revises.
    public struct Assumption: Decodable, Sendable {
        public let id: UUID, revision: RevisionV1, account: UUID, amount: Amount
        let wire: JSONValue

        private enum Key: String, CodingKey { case id, revision, account, amounts }

        public init(from decoder: any Decoder) throws {
            let assumption = try decoder.container(keyedBy: Key.self)
            id = try assumption.decode(UUID.self, forKey: .id)
            revision = try assumption.decode(RevisionV1.self, forKey: .revision)
            account = try assumption.decode(UUID.self, forKey: .account)
            amount = try assumption.decode(Base.self, forKey: .amounts).amount
            wire = try JSONValue(from: decoder)
        }
    }

    /// Planning amounts' base: the nominal amount or a range's base.
    private struct Base: Decodable {
        let amount: Amount

        private struct Range: Decodable { let base: Amount }
        private enum Key: String, CodingKey { case kind, value }

        init(from decoder: any Decoder) throws {
            let amounts = try decoder.container(keyedBy: Key.self)
            switch try amounts.decode(String.self, forKey: .kind) {
            case "Nominal": amount = try amounts.decode(Amount.self, forKey: .value)
            case "Range": amount = try amounts.decode(Range.self, forKey: .value).base
            default: throw DecodingError.dataCorruptedError(forKey: .kind, in: amounts, debugDescription: "unknown amounts")
            }
        }
    }

    /// A scenario's current revision, under its own record ID, and the
    /// commitment and assumption identities it names.
    public struct Scenario: Decodable, Sendable { public let id: UUID, revision: RevisionV1, commitments: [UUID], assumptions: [UUID] }

    /// A saved run's ID and the start and months of the request it ran.
    public struct SavedRun: Decodable, Sendable, Identifiable {
        public struct Request: Decodable, Sendable { public let start: CivilDate, months: Int }
        public let id: UUID, request: Request
    }

    public let commitments: [Commitment]
    public let assumptions: [Assumption]
    public let scenarios: [Scenario]
    public let runs: [SavedRun]
    public let nextCursor: String?

    private enum CodingKeys: String, CodingKey { case commitments, assumptions, scenarios, runs, nextCursor = "next_cursor" }
}

/// A forecast's variant.
public enum ForecastVariant: String, Decodable, Sendable {
    case base = "Base", downside = "Downside", upside = "Upside"
}

/// A `ForecastRunV1`, which a `RunForecast` answers: its ID, the assumption
/// revisions it read, each variant's output, and the whole run as the
/// engine wrote it, which `SaveForecast` sends back.
public struct ForecastRunV1: QueryOutput {
    public static let kind = "Forecast"

    /// One variant's daily balances, minimums, coverage, omitted accounts,
    /// unresolved matches and the status of each assumption the scenario
    /// names.
    public struct Output: Decodable, Sendable {
        public struct Balance: Decodable, Sendable { public let account: UUID, date: CivilDate, amount: SourceValue<Amount> }
        public struct Minimum: Decodable, Sendable { public let account: UUID, date: SourceValue<CivilDate>, amount: SourceValue<Amount> }
        public struct Coverage: Decodable, Sendable {
            public enum Status: String, Decodable, Sendable { case complete = "Complete", partial = "Partial", unknown = "Unknown" }
            public let scope: DateScope, status: Status
        }
        public struct AssumptionStatus: Decodable, Sendable {
            public enum Status: String, Decodable, Sendable { case listed = "Listed", missing = "Missing" }
            public let assumption: UUID, status: Status
        }

        public let variant: ForecastVariant, dailyBalances: [Balance], minimumBalances: [Minimum], coverage: [Coverage]
        public let omittedAccounts: [UUID], matchingConflicts: [UUID], assumptions: [AssumptionStatus]

        private enum CodingKeys: String, CodingKey {
            case variant, dailyBalances = "daily_balances", minimumBalances = "minimum_balances", coverage
            case omittedAccounts = "omitted_accounts", matchingConflicts = "matching_conflicts", assumptions
        }
    }

    public let id: UUID, assumptions: [PlanningPageV1.Assumption], outputs: [Output]
    /// The run as the engine wrote it.
    let wire: JSONValue

    private struct Inputs: Decodable { let assumptions: [PlanningPageV1.Assumption] }
    private enum CodingKeys: String, CodingKey { case id, inputs = "expanded_inputs", outputs }

    public init(from decoder: any Decoder) throws {
        let run = try decoder.container(keyedBy: CodingKeys.self)
        id = try run.decode(UUID.self, forKey: .id)
        assumptions = try run.decode(Inputs.self, forKey: .inputs).assumptions
        outputs = try run.decode([Output].self, forKey: .outputs)
        wire = try JSONValue(from: decoder)
    }
}

/// A `ForecastComparisonV1`, which a `CompareForecast` answers: each
/// account's saved prediction beside its actual balance, on the date of
/// its current starting position, in each variant.
public struct ForecastComparisonV1: QueryOutput {
    public static let kind = "ForecastComparison"

    public struct Balance: Decodable, Sendable {
        public let variant: ForecastVariant, account: UUID, date: CivilDate
        public let predicted: SourceValue<Amount>, actual: SourceValue<Amount>
    }

    public let balances: [Balance]
}

/// One account's base forecast in words: its name, its minimum and the
/// minimum's date, and each day's balance.
public struct AccountForecast: Sendable, Identifiable { public let id: UUID, name: String, minimum: String, days: [String] }

/// A run in words, from its base output: each account's balances, the
/// coverage, the unresolved matches, the omitted accounts, and each
/// assumption the scenario names with its monthly amount and status.
public struct ForecastResult: Sendable {
    public let run: ForecastRunV1, accounts: [AccountForecast]
    public let coverage: [String], unresolved: [String], omitted: [String], assumptions: [String]

    init(_ run: ForecastRunV1, words: ForecastWords) {
        self.run = run
        let base = run.outputs.first { $0.variant == .base }
        accounts = (base?.minimumBalances ?? []).map { minimum in
            let days = (base?.dailyBalances ?? []).filter { $0.account == minimum.account }
            return AccountForecast(
                id: minimum.account, name: words.account(minimum.account),
                minimum: "\(words.amount(minimum.amount)) on \(minimum.date.known?.text ?? "an unknown date")",
                days: days.map { "\($0.date.text): \(words.amount($0.amount))" }
            )
        }
        coverage = (base?.coverage ?? []).map { coverage in
            "\(coverage.status.rawValue) from \(coverage.scope.start?.text ?? "the start") to \(coverage.scope.end?.text ?? "the end")"
        }
        unresolved = (base?.matchingConflicts ?? []).map { "Match \($0.uuidString.lowercased())" }
        omitted = (base?.omittedAccounts ?? []).map(words.account)
        assumptions = (base?.assumptions ?? []).map { status in
            let used = run.assumptions.first { $0.revision.identity == status.assumption }
            let line = used.map { "\(words.account($0.account)): \(words.render($0.amount)) a month" }
            return "\(line ?? "Assumption \(status.assumption.uuidString.lowercased())") (\(status.status.rawValue))"
        }
    }
}

/// Names accounts and writes amounts from the directory.
struct ForecastWords {
    let names: Directory?

    func account(_ id: UUID) -> String {
        names?.accounts.first { $0.id == id }?.displayName ?? "Account \(id.uuidString.lowercased())"
    }

    func render(_ amount: Amount) -> String {
        names?.units.first { $0.unitID == amount.unitID }.map { AmountText.render(amount, unit: $0) }
            ?? "\(amount.coefficient) at scale \(amount.scale)"
    }

    func amount(_ value: SourceValue<Amount>) -> String { value.known.map(render) ?? "unknown" }
}

/// The forecasts the owner runs, saves and compares. The owner picks a
/// listed scenario, a start date and 1, 3 or 12 months; `run()` sends a
/// `RunForecast` with the current version of each commitment and assumption
/// the scenario names. `save()` previews `SaveForecast` of the shown run, and
/// `CommandFlow` and the approval sheet do the rest. `compare(_:)` sends a
/// `CompareForecast` of a saved run.
@MainActor @Observable
public final class ForecastModel {
    /// Every page of the four planning listings, read at one basis.
    public private(set) var plan: Reading<PlanningPageV1> = .loading
    /// The last run, or nil before the first.
    public private(set) var result: Reading<ForecastResult>?
    /// The last comparison's lines, or nil before the first.
    public private(set) var comparison: Reading<[String]>?
    public var scenario: UUID?
    public var start = CivilDate(year: 1970, month: 1, day: 1)
    /// 1, 3 or 12.
    public var months = 1

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    /// Where the last read's effective scope ends.
    @ObservationIgnored private var end: CivilDate?
    /// Whether a save this model started is open in the flow.
    @ObservationIgnored private var saving = false

    public init(read: ReadClient, directory: DirectoryModel, flow: CommandFlow) {
        (self.read, self.directory, self.flow) = (read, directory, flow)
    }

    /// Reads every page of the four planning listings at one basis at the
    /// directory's head, with an effective scope that ends on
    /// `effectiveEnd`. The first read starts runs on `effectiveEnd` and
    /// picks the first scenario.
    public func load(effectiveEnd: CivilDate) async {
        if end == nil { start = effectiveEnd }
        end = effectiveEnd
        if directory.reading.value == nil { await directory.load() }
        plan = await Self.plan(read, at: nil, effectiveEnd: effectiveEnd)
        if scenario == nil { scenario = plan.value?.scenarios.first?.revision.identity }
    }

    /// Every page of the four planning listings as one page, read at
    /// `basis`, or else at the directory's head with an effective scope that
    /// ends on `effectiveEnd`.
    static func plan(_ read: ReadClient, at basis: ReadBasis?, effectiveEnd: CivilDate) async -> Reading<PlanningPageV1> {
        var pages: [PlanningPageV1] = []
        var last: Reading<PlanningPageV1> = .loading
        listings: for listing in ["Scenarios", "Commitments", "Assumptions", "Runs"] {
            var cursor: String?
            repeat {
                let fields: [String: any Sendable] = ["listing": listing, "page_cursor": cursor as any Sendable]
                let query = ReadQuery<PlanningPageV1>(kind: "QueryPlanning", fields: fields)
                last = if let basis = last.basis ?? basis { await read.query(query, at: basis) } else {
                    await read.query(query, effectiveEnd: effectiveEnd)
                }
                guard let page = last.value else { break listings }
                pages.append(page)
                cursor = page.nextCursor
            } while cursor != nil
        }
        return last.map { _ in
            PlanningPageV1(
                commitments: pages.flatMap(\.commitments), assumptions: pages.flatMap(\.assumptions),
                scenarios: pages.flatMap(\.scenarios), runs: pages.flatMap(\.runs), nextCursor: nil
            )
        }
    }

    /// Runs the chosen scenario at the listings' basis. It sends nothing
    /// before a read or without a scenario.
    public func run() async {
        guard let listed = plan.value, let basis = plan.basis,
              let scenario = listed.scenarios.first(where: { $0.revision.identity == self.scenario }) else { return }
        let version = { (revision: RevisionV1) -> [String: any Sendable] in
            ["identity": revision.identity.uuidString.lowercased(), "version": revision.version]
        }
        let fields: [String: any Sendable] = [
            "start": start.text, "months": months, "scenario": scenario.revision.identity.uuidString.lowercased(),
            "commitment_versions": listed.commitments.map(\.revision).filter { scenario.commitments.contains($0.identity) }.map(version),
            "assumption_versions": listed.assumptions.map(\.revision).filter { scenario.assumptions.contains($0.identity) }.map(version)
        ]
        let words = ForecastWords(names: directory.reading.value)
        result = await read.query(ReadQuery<ForecastRunV1>(kind: "RunForecast", fields: fields), at: basis)
            .map { ForecastResult($0, words: words) }
    }

    /// Previews `SaveForecast` of the shown run, as the engine wrote it. It
    /// sends nothing without a run or while a save is open.
    public func save() async {
        guard !saving, let run = result?.value?.run else { return }
        saving = true
        let operation: [String: Any] = ["kind": "SaveForecast", "value": run.wire.json]
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
        await afterCommand()
    }

    /// Compares saved run `run` at the listings' basis.
    public func compare(_ run: UUID) async {
        guard let basis = plan.basis else { return }
        let words = ForecastWords(names: directory.reading.value)
        let query = ReadQuery<ForecastComparisonV1>(kind: "CompareForecast", fields: ["run": run.uuidString.lowercased()])
        comparison = await read.query(query, at: basis).map { compared in
            compared.balances.map { row in
                "\(row.variant.rawValue), \(words.account(row.account)) on \(row.date.text): "
                    + "predicted \(words.amount(row.predicted)), actual \(words.amount(row.actual))"
            }
        }
    }

    /// Once this model's save commits, reads the directory and the listings
    /// again at the new head and answers true. Once it ends without
    /// committing, it answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard saving else { return false }
        switch flow.state {
        case .committed:
            saving = false
            await directory.load()
            if let end { await load(effectiveEnd: end) }
            return true
        case .idle, .stopped, .notCommitted, .unapproved:
            saving = false
        default:
            break
        }
        return false
    }
}
