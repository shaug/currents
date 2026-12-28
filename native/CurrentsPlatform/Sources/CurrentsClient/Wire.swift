import CurrentsTransport
import Foundation

// The `ResponseV1` parts the read layer decodes. Each tagged union, the
// health codes and a refusal's class and next action throw on a value they
// do not know, so no variant is skipped.

/// A `QueryOutputV1` this client decodes; `kind` is its tag.
public protocol QueryOutput: Decodable, Sendable {
    static var kind: String { get }
}

/// One `ResponseV1`: a query's answer, a refusal, a directory page, a
/// preview, a command's result or a staged chunk's answer. Any other kind
/// fails to decode. Every answer but a query's decodes as
/// `Response<Never>`.
enum Response<Query: Decodable>: Decodable {
    case query(Query)
    case error(EngineError)
    case directory(DirectoryPage)
    case preview(PreviewV1)
    case result(CommandResultV1)
    case staged(StagedEvidenceV1)

    private enum Key: String, CodingKey { case kind, value }

    init(from decoder: any Decoder) throws {
        let tagged = try decoder.container(keyedBy: Key.self)
        switch try tagged.decode(String.self, forKey: .kind) {
        case "Query": self = .query(try tagged.decode(Query.self, forKey: .value))
        case "Error": self = .error(try tagged.decode(EngineError.self, forKey: .value))
        case "Directory": self = .directory(try tagged.decode(DirectoryPage.self, forKey: .value))
        case "Preview": self = .preview(try tagged.decode(PreviewV1.self, forKey: .value))
        case "Result": self = .result(try tagged.decode(CommandResultV1.self, forKey: .value))
        case "Staged": self = .staged(try tagged.decode(StagedEvidenceV1.self, forKey: .value))
        default: throw DecodingError.dataCorruptedError(forKey: .kind, in: tagged, debugDescription: "unknown answer kind")
        }
    }
}

extension Response: Sendable where Query: Sendable {}

/// An owner's decoded answer, or why it gave none.
typealias Answer<Query: Decodable> = Result<Response<Query>, NotCurrent>

extension OwnerAnswer {
    /// The answer decoded as a `Response<Query>`, or the reason there is
    /// none.
    func decoded<Query: Decodable>(as: Query.Type) -> Answer<Query> {
        switch self {
        case .response(let bytes):
            guard let answer = try? JSONDecoder().decode(Response<Query>.self, from: bytes) else { return .failure(.unreadable) }
            return .success(answer)
        case .locked: return .failure(.locked)
        case .connectionLost: return .failure(.offline(.connectionLost))
        case .disconnected: return .failure(.offline(.disconnected))
        case .resultUnknown: return .failure(.resultUnknown)
        case .failed(let status): return .failure(.failed(status))
        }
    }
}

/// Why `answer` holds no answer of the kind asked for: its failure, its
/// refusal's reason, or `unreadable` for an answer of another kind.
func reason<Query>(_ answer: Answer<Query>) -> NotCurrent {
    switch answer {
    case .failure(let reason): reason
    case .success(.error(let refusal)): NotCurrent(refusal)
    case .success: .unreadable
    }
}

/// A `QueryResponseV1` whose output is `Output`. An output of another kind
/// fails to decode.
public struct QueryResponse<Output: QueryOutput>: Decodable, Sendable {
    public let processedHead: UInt64
    public let basis: ReadBasis
    public let health: [Health]
    public let output: Output

    private enum Key: String, CodingKey { case processedHead = "processed_head", basis, health, output, kind, value }

    public init(from decoder: any Decoder) throws {
        let answer = try decoder.container(keyedBy: Key.self)
        processedHead = try answer.decimal(.processedHead)
        basis = try answer.decode(ReadBasis.self, forKey: .basis)
        health = try answer.decode([Health].self, forKey: .health)
        let output = try answer.nestedContainer(keyedBy: Key.self, forKey: .output)
        guard try output.decode(String.self, forKey: .kind) == Output.kind else {
            throw DecodingError.dataCorruptedError(forKey: .kind, in: output, debugDescription: "unexpected output kind")
        }
        self.output = try output.decode(Output.self, forKey: .value)
    }
}

/// The commit, dataset, dates, instant and versions an answer reads at.
public struct ReadBasis: Equatable, Sendable {
    public let datasetID: UUID
    public let throughCommit: UInt64
    public let effectiveScope: DateScope
    /// The evaluation instant as RFC 3339 UTC text.
    public let evaluationInstant: String
    public let querySemanticsVersion: Int
    public let selectionPolicyVersion: Int
    public let unitCatalogVersion: Int

    /// The basis as JSON for a request.
    var json: [String: Any] {
        [
            "dataset_id": datasetID.uuidString.lowercased(), "through_commit": String(throughCommit),
            "effective_scope": [
                "start": Self.json(effectiveScope.start), "end": Self.json(effectiveScope.end),
                "basis": effectiveScope.basis
            ],
            "evaluation_instant": evaluationInstant, "query_semantics_version": querySemanticsVersion,
            "selection_policy_version": selectionPolicyVersion, "unit_catalog_version": unitCatalogVersion
        ]
    }

    /// The date's text, or null.
    private static func json(_ date: CivilDate?) -> Any {
        if let date { return date.text }
        return NSNull()
    }
}

extension ReadBasis: Decodable {
    private enum Key: String, CodingKey {
        case datasetID = "dataset_id", throughCommit = "through_commit", effectiveScope = "effective_scope"
        case evaluationInstant = "evaluation_instant", querySemanticsVersion = "query_semantics_version"
        case selectionPolicyVersion = "selection_policy_version", unitCatalogVersion = "unit_catalog_version"
    }

    public init(from decoder: any Decoder) throws {
        let basis = try decoder.container(keyedBy: Key.self)
        datasetID = try basis.decode(UUID.self, forKey: .datasetID)
        throughCommit = try basis.decimal(.throughCommit)
        effectiveScope = try basis.decode(DateScope.self, forKey: .effectiveScope)
        evaluationInstant = try basis.decode(String.self, forKey: .evaluationInstant)
        querySemanticsVersion = try basis.decode(Int.self, forKey: .querySemanticsVersion)
        selectionPolicyVersion = try basis.decode(Int.self, forKey: .selectionPolicyVersion)
        unitCatalogVersion = try basis.decode(Int.self, forKey: .unitCatalogVersion)
    }
}

/// The dates a read covers, each bound open when nil, on the `basis`
/// (`Effective` or `Posting`) the engine names.
public struct DateScope: Decodable, Equatable, Sendable {
    public let start: CivilDate?
    public let end: CivilDate?
    public let basis: String
}

/// A date without a time or zone, which the engine writes `YYYY-MM-DD`.
public struct CivilDate: Decodable, Hashable, Sendable {
    public let year: Int
    public let month: Int
    public let day: Int

    public init(year: Int, month: Int, day: Int) {
        (self.year, self.month, self.day) = (year, month, day)
    }

    public init(from decoder: any Decoder) throws {
        let value = try decoder.singleValueContainer()
        let parts = try value.decode(String.self).split(separator: "-", omittingEmptySubsequences: false)
        guard parts.count == 3, parts.allSatisfy({ !$0.isEmpty && $0.allSatisfy { ("0"..."9").contains($0) } }),
              let year = Int(parts[0]), let month = Int(parts[1]), let day = Int(parts[2])
        else { throw DecodingError.dataCorruptedError(in: value, debugDescription: "not a date") }
        self.init(year: year, month: month, day: day)
    }

    /// The date as the engine writes it.
    public var text: String { String(format: "%04d-%02d-%02d", year, month, day) }
}

/// An exact amount, `coefficient × 10^-scale` in one unit. The coefficient
/// stays the engine's decimal text, which decoding checks is digits with an
/// optional leading minus.
public struct Amount: Decodable, Equatable, Sendable {
    public let coefficient: String
    public let scale: Int
    public let unitID: UUID

    private enum Key: String, CodingKey { case coefficient, scale, unitID = "unit_id" }

    public init(from decoder: any Decoder) throws {
        let amount = try decoder.container(keyedBy: Key.self)
        coefficient = try amount.decode(String.self, forKey: .coefficient)
        scale = try amount.decode(Int.self, forKey: .scale)
        unitID = try amount.decode(UUID.self, forKey: .unitID)
        let digits = coefficient.hasPrefix("-") ? coefficient.dropFirst() : Substring(coefficient)
        guard !digits.isEmpty, digits.allSatisfy({ ("0"..."9").contains($0) }), scale >= 0 else {
            throw DecodingError.dataCorruptedError(forKey: .coefficient, in: amount, debugDescription: "not an amount")
        }
    }
}

/// What a command would do: the `PreviewV1` the owner approves. Each leg
/// list holds at most its first 1,000 legs, and its count gives the total.
public struct PreviewV1: Decodable, Equatable, Sendable {
    /// The command body's digest, as 64 lowercase hexadecimal digits.
    public let digest: String
    public let expectedHead: UInt64
    public let effects: Effects
    public let warnings: [ErrorClass]
    public let approvalScope: ApprovalScope
    /// The legs a `Preserve` set or a rule leaves alone.
    public let skipped: [UUID]
    public let skippedCount: UInt64
    /// The legs whose resolved party the change alters.
    public let partyChanges: [UUID]
    public let partyChangesCount: UInt64
    /// The legs where a rule meets another value of equal priority.
    public let conflicts: [UUID]
    public let conflictsCount: UInt64

    /// The records a command writes, the accounts and amounts it touches and
    /// the records it invalidates.
    public struct Effects: Decodable, Equatable, Sendable {
        public let records: [UUID]
        public let accounts: [UUID]
        public let amounts: [Amount]
        public let invalidations: [UUID]
    }

    /// The decision kind, such as `Review`, and the accounts an approval
    /// covers.
    public struct ApprovalScope: Decodable, Equatable, Sendable {
        public let accounts: [UUID]
        public let operation: String
    }

    private enum Key: String, CodingKey {
        case digest, expectedHead = "expected_head", effects, warnings, approvalScope = "approval_scope"
        case skipped, skippedCount = "skipped_count", partyChanges = "party_changes"
        case partyChangesCount = "party_changes_count", conflicts, conflictsCount = "conflicts_count"
    }

    public init(from decoder: any Decoder) throws {
        let preview = try decoder.container(keyedBy: Key.self)
        digest = try preview.decode(String.self, forKey: .digest)
        expectedHead = try preview.decimal(.expectedHead)
        effects = try preview.decode(Effects.self, forKey: .effects)
        warnings = try preview.decode([ErrorClass].self, forKey: .warnings)
        approvalScope = try preview.decode(ApprovalScope.self, forKey: .approvalScope)
        skipped = try preview.decode([UUID].self, forKey: .skipped)
        skippedCount = try preview.decimal(.skippedCount)
        partyChanges = try preview.decode([UUID].self, forKey: .partyChanges)
        partyChangesCount = try preview.decimal(.partyChangesCount)
        conflicts = try preview.decode([UUID].self, forKey: .conflicts)
        conflictsCount = try preview.decimal(.conflictsCount)
    }

    /// The approval sheet's lines for each leg list that is not empty: its
    /// count, each listed leg as `name` writes it, and how many more legs
    /// the list leaves out.
    public func legLines(_ name: (UUID) -> String) -> [String] {
        let lists = [("Party changes", partyChanges, partyChangesCount), ("Skipped legs", skipped, skippedCount),
                     ("Conflicts", conflicts, conflictsCount)]
        return lists.filter { $0.2 > 0 }.flatMap { title, legs, count in
            let more = count - UInt64(legs.count)
            return ["\(title): \(count)"] + legs.map { "  " + name($0) } + (more > 0 ? ["  and \(more) more"] : [])
        }
    }
}

/// A command's `CommandResultV1`: its ID, digest, state and commit.
public struct CommandResultV1: Decodable, Equatable, Sendable {
    public enum State: String, Decodable, Sendable {
        case committed = "Committed", pending = "Pending", resultUnknown = "ResultUnknown"
        case definitelyNotCommitted = "DefinitelyNotCommitted"
    }

    public let commandID: UUID
    public let digest: String
    public let state: State
    public let commit: UInt64?

    private enum Key: String, CodingKey { case commandID = "command_id", digest, state, commit }

    public init(from decoder: any Decoder) throws {
        let result = try decoder.container(keyedBy: Key.self)
        commandID = try result.decode(UUID.self, forKey: .commandID)
        digest = try result.decode(String.self, forKey: .digest)
        state = try result.decode(State.self, forKey: .state)
        commit = try result.decodeNil(forKey: .commit) ? nil : result.decimal(.commit)
    }
}

/// A `StagedEvidenceV1`: how many bytes of the staged file `file`, its
/// SHA-256 as lowercase hexadecimal, the owner holds from its start.
public struct StagedEvidenceV1: Decodable, Equatable, Sendable {
    public let file: String
    public let received: UInt64

    private enum Key: String, CodingKey { case file, received }

    public init(from decoder: any Decoder) throws {
        let staged = try decoder.container(keyedBy: Key.self)
        file = try staged.decode(String.self, forKey: .file)
        received = try staged.decimal(.received)
    }
}

/// An `ImportFormatsV1`, which a `QueryImportFormats` answers: the staged
/// import formats a client can name, in the engine's order.
public struct ImportFormatsV1: QueryOutput {
    public static let kind = "ImportFormats"
    public let formats: [ImportFormatV1]
}

/// One staged import format: the `ImportProfileV1` tag that names it, the
/// parser versions it reads and the kind of values its profile holds.
public struct ImportFormatV1: Decodable, Equatable, Sendable {
    /// The values a profile holds: a parser version and one unit, a
    /// currency and the securities, or the currencies.
    public enum Parameters: String, Decodable, Sendable {
        case unit = "Unit", holdings = "Holdings", rates = "Rates"
    }

    public let kind: String
    public let parserVersions: [String]
    public let parameters: Parameters

    private enum CodingKeys: String, CodingKey { case kind, parserVersions = "parser_versions", parameters }
}

/// One page of the catalog, which a `QueryCatalog` answers: each
/// component's current entry in component ID order, and the next page's
/// cursor, nil on the last.
public struct CatalogPageV1: QueryOutput {
    public static let kind = "Catalog"
    public let entries: [CatalogEntryV1]
    public let nextCursor: String?

    private enum CodingKeys: String, CodingKey { case entries, nextCursor = "next_cursor" }
}

/// One component's current catalog entry: its latest revision, that
/// revision's catalog fields and origin, and the account's ownership. A
/// component that a genesis record declared with no revision has neither a
/// revision nor an origin. A revision sends the catalog, ownership and
/// origin back as the engine wrote them, changing only what it revises.
public struct CatalogEntryV1: Decodable, Equatable, Sendable {
    public let component: UUID
    public let revision: UUID?
    public let accountID: UUID
    public let displayName: String
    public let lifecycle: String
    let catalog: JSONValue
    let ownership: JSONValue
    let origin: JSONValue?

    private enum CodingKeys: String, CodingKey { case component, revision, catalog, ownership, origin }
    private enum CatalogKey: String, CodingKey { case accountID = "account_id", displayName = "display_name", lifecycle }

    public init(from decoder: any Decoder) throws {
        let entry = try decoder.container(keyedBy: CodingKeys.self)
        component = try entry.decode(UUID.self, forKey: .component)
        revision = try entry.decodeIfPresent(UUID.self, forKey: .revision)
        let fields = try entry.nestedContainer(keyedBy: CatalogKey.self, forKey: .catalog)
        accountID = try fields.decode(UUID.self, forKey: .accountID)
        displayName = try fields.decode(String.self, forKey: .displayName)
        lifecycle = try fields.decode(String.self, forKey: .lifecycle)
        catalog = try entry.decode(JSONValue.self, forKey: .catalog)
        ownership = try entry.decode(JSONValue.self, forKey: .ownership)
        origin = try entry.decodeIfPresent(JSONValue.self, forKey: .origin)
    }

    /// Whether the entry's origin is `External`: an account the owner can
    /// record manual values for.
    public var external: Bool { origin == .object(["kind": .string("External")]) }
}

/// A JSON value as the engine wrote it, which a request sends back.
enum JSONValue: Decodable, Equatable, Sendable {
    case null, bool(Bool), integer(Int64), number(Double), string(String)
    case array([JSONValue]), object([String: JSONValue])

    init(from decoder: any Decoder) throws {
        let value = try decoder.singleValueContainer()
        if value.decodeNil() {
            self = .null
        } else if let bool = try? value.decode(Bool.self) {
            self = .bool(bool)
        } else if let integer = try? value.decode(Int64.self) {
            self = .integer(integer)
        } else if let number = try? value.decode(Double.self) {
            self = .number(number)
        } else if let text = try? value.decode(String.self) {
            self = .string(text)
        } else if let array = try? value.decode([JSONValue].self) {
            self = .array(array)
        } else {
            self = .object(try value.decode([String: JSONValue].self))
        }
    }

    /// An object's member `key`, or null.
    subscript(key: String) -> JSONValue {
        if case .object(let object) = self { object[key] ?? .null } else { .null }
    }

    /// A string's text, or nil.
    var text: String? { if case .string(let text) = self { text } else { nil } }

    /// An integer's value, or nil.
    var integer: Int? { if case .integer(let integer) = self { Int(integer) } else { nil } }

    /// An array's items, or none.
    var items: [JSONValue] { if case .array(let items) = self { items } else { [] } }

    /// The value as `JSONSerialization` writes it.
    var json: Any {
        switch self {
        case .null: NSNull()
        case .bool(let bool): bool
        case .integer(let integer): integer
        case .number(let number): number
        case .string(let text): text
        case .array(let array): array.map(\.json)
        case .object(let object): object.mapValues(\.json)
        }
    }
}

/// A `DatasetV1`, which a `QueryDataset` answers: the latest version of
/// the dataset policy and of the date conversion policy, which an adoption
/// names, the definition's household calendar, which a commitment names as
/// its `calendar_data`, and the reporting currency that governs on the
/// basis's effective end day.
public struct DatasetV1: QueryOutput {
    public static let kind = "Dataset"
    public let datasetPolicy: PolicyReference
    public let dateConversionPolicy: PolicyReference
    public let reportingCurrency: SourceValue<UUID>
    private let definition: Definition

    var householdCalendar: JSONValue { definition.householdCalendar }

    private struct Definition: Decodable, Sendable {
        let householdCalendar: JSONValue
        private enum CodingKeys: String, CodingKey { case householdCalendar = "household_calendar" }
    }

    /// A policy's identity and version.
    public struct PolicyReference: Decodable, Equatable, Sendable {
        public let identity: UUID
        public let version: Int
    }

    private enum CodingKeys: String, CodingKey {
        case datasetPolicy = "dataset_policy", dateConversionPolicy = "date_conversion_policy", definition
        case reportingCurrency = "reporting_currency"
    }
}

/// One page of the imported rows that no record cites, which a
/// `QueryUnadopted` answers, and the next page's cursor, nil on the last.
public struct UnadoptedPageV1: QueryOutput {
    public static let kind = "Unadopted"
    public let rows: [UnadoptedRowV1]
    public let nextCursor: String?

    private enum CodingKeys: String, CodingKey { case rows, nextCursor = "next_cursor" }
}

/// An unadopted row: the observation and parse product an adoption binds,
/// its source, the fields the source reported and the row's facet.
public struct UnadoptedRowV1: Decodable, Sendable {
    public let observation: UUID
    public let parseProduct: UUID
    public let source: Source
    public let reportedFields: [ReportedField]
    public let facet: Facet

    /// The source's name.
    public struct Source: Decodable, Sendable { public let source: String }

    /// A field's name and the text the source reported for it.
    public struct ReportedField: Decodable, Sendable {
        public let name: String
        public let value: SourceValue<String>
    }

    /// The row's movement: its facet ID, its amount, and its `TemporalValue`
    /// as the engine wrote it, which an adoption sends back unchanged.
    public struct Facet: Decodable, Sendable {
        public let lineageKey: UUID
        public let amount: SourceValue<Amount>
        public let temporal: [String: String?]

        private enum CodingKeys: String, CodingKey { case lineageKey = "lineage_key", amount, temporal }
    }

    private enum CodingKeys: String, CodingKey {
        case observation, parseProduct = "parse_product", source, reportedFields = "reported_fields", facet
    }
}

/// The owner's health as an answer reports it.
public enum Health: String, Decodable, Sendable {
    case healthy, locked
    case sourcePartial = "source_partial", sourceStale = "source_stale"
    case projectionLagging = "projection_lagging", integrityFailed = "integrity_failed"
    case migrationRequired = "migration_required", recoveryInProgress = "recovery_in_progress"
    case reopenRequired = "reopen_required"
}

/// The owner's refusal: its error class and next action, and the field it
/// rejected.
public struct EngineError: Decodable, Equatable, Sendable {
    public let errorClass: ErrorClass
    public let nextAction: NextAction
    public let field: String?

    private enum CodingKeys: String, CodingKey { case errorClass = "class", nextAction = "next_action", field }
}

/// The class of the owner's refusal.
public enum ErrorClass: String, Decodable, Sendable {
    case unauthorized, locked, unbalanced, canceled
    case unsupportedVersion = "unsupported_version", staleBasis = "stale_basis"
    case invalidReference = "invalid_reference", duplicateRecognition = "duplicate_recognition"
    case allocationConflict = "allocation_conflict", precisionOrOverflow = "precision_or_overflow"
    case incompleteBasis = "incomplete_basis", integrityFailure = "integrity_failure"
    case storageFailure = "storage_failure", resultUnknown = "result_unknown"
    case responseTooLarge = "response_too_large"
}

/// What the owner says the client does next after a refusal.
public enum NextAction: String, Decodable, Sendable {
    case authenticate, unlock, upgrade, recover
    case refreshBasis = "refresh_basis", correctInput = "correct_input"
    case inspectEvidence = "inspect_evidence", retrySameCommand = "retry_same_command"
}

extension KeyedDecodingContainer {
    /// The commit or count at `key`, which the engine writes as decimal
    /// text.
    func decimal(_ key: Key) throws -> UInt64 {
        guard let value = UInt64(try decode(String.self, forKey: key)) else {
            throw DecodingError.dataCorruptedError(forKey: key, in: self, debugDescription: "not a decimal")
        }
        return value
    }
}

// The `PositionResponseV1` and `ExplanationV1` parts the app shows. A
// struct decodes only the fields it names; its enums and tagged unions throw
// on a value they do not know.

/// A `PositionResponseV1`, which a `QueryPosition` answers.
public struct PositionV1: QueryOutput {
    public static let kind = "Position"

    /// A balance the engine selected or found in conflict, or the latest of
    /// another kind, or one of the owner's manual observations, which has no
    /// kind.
    public struct Assertion: Decodable, Sendable {
        public let id: UUID
        public let component: UUID
        public let amount: Amount
        public let kind: String?
        public let asOf: TemporalValue

        private enum CodingKeys: String, CodingKey { case id, component, amount, kind, asOf = "as_of" }
    }

    /// The count and net of a component's live legs.
    public struct Movements: Decodable, Sendable {
        public let component: UUID
        public let count: Int
        public let net: SourceValue<Amount>

        private enum CodingKeys: String, CodingKey { case component, count, net = "net_movement" }
    }

    /// A component's opening plus its movements since the anchor.
    public struct Anchored: Decodable, Sendable {
        public let component: UUID
        public let amount: SourceValue<Amount>
        public let through: TemporalValue
    }

    /// A leg of a pending adoption on a component's account.
    public struct Pending: Decodable, Sendable {
        public let component: UUID
    }

    /// A selected balance's freshness against its threshold.
    public struct Freshness: Decodable, Sendable {
        public let source: UUID
        public let status: FreshnessStatus
        public let threshold: Seconds

        private enum CodingKeys: String, CodingKey { case source, status, threshold = "threshold_seconds" }
    }

    /// The coverage entries of the receipt behind a selected balance.
    public struct Coverage: Decodable, Sendable {
        public struct Entry: Decodable, Sendable {
            public let scope: DateScope
            public let status: String
        }

        public let observation: UUID
        public let entries: [Entry]
    }

    /// A balance claim's differences on a selected balance.
    public struct Discrepancy: Decodable, Sendable {
        public let component: UUID
        public let differences: [Amount]
    }

    /// A component amount the aggregate converts, or would convert, at a
    /// dated rate.
    public struct Conversion: Decodable, Sendable {
        public let component: UUID
        public let rate: Rate
        public let observed: TemporalValue
        public let status: FreshnessStatus
        public let threshold: Seconds
        public let converted: Amount?

        private enum CodingKeys: String, CodingKey {
            case component, rate, observed, status, threshold = "threshold_seconds", converted
        }
    }

    /// A price per one unit of another currency.
    public struct Rate: Decodable, Sendable {
        public let per: UUID
        public let price: Amount
    }

    public let assertions: [Assertion]
    public let manualAssertions: [Assertion]
    public let movements: [Movements]
    public let anchoredBalance: [Anchored]
    public let selectedBasis: [UUID]
    public let pending: [Pending]
    public let freshness: [Freshness]
    public let coverage: [Coverage]
    public let discrepancies: [Discrepancy]
    public let missingInputs: [String]
    public let aggregate: Aggregate
    public let conversions: [Conversion]

    private enum CodingKeys: String, CodingKey {
        case assertions, manualAssertions = "manual_assertions", movements, anchoredBalance = "anchored_balance"
        case selectedBasis = "selected_basis", pending, freshness, coverage, discrepancies
        case missingInputs = "missing_inputs", aggregate, conversions
    }
}

/// The household aggregate: one exact total, a known subtotal with the
/// components it leaves out, a range, or no total.
public enum Aggregate: Decodable, Sendable {
    /// A component the aggregate leaves out, and the engine's code for why.
    public struct Omission: Decodable, Sendable {
        public let component: UUID
        public let reason: String
    }

    /// A component whose amount keeps the aggregate from a total.
    public struct Obstructed: Decodable, Sendable {
        public let component: UUID
    }

    case exact(Amount)
    case knownSubtotal(known: Amount, omitted: [Omission], obstructions: [String])
    case range(low: Amount, high: Amount)
    case indeterminate(components: [Obstructed], obstructions: [String])

    private enum Key: String, CodingKey { case kind, value, known, omitted, obstructions, low, high, components }

    public init(from decoder: any Decoder) throws {
        let tagged = try decoder.container(keyedBy: Key.self)
        let kind = try tagged.decode(String.self, forKey: .kind)
        if kind == "Exact" {
            self = .exact(try tagged.decode(Amount.self, forKey: .value))
            return
        }
        let value = try tagged.nestedContainer(keyedBy: Key.self, forKey: .value)
        switch kind {
        case "KnownSubtotal":
            self = .knownSubtotal(
                known: try value.decode(Amount.self, forKey: .known),
                omitted: try value.decode([Omission].self, forKey: .omitted),
                obstructions: try value.decode([String].self, forKey: .obstructions)
            )
        case "Range":
            self = .range(low: try value.decode(Amount.self, forKey: .low), high: try value.decode(Amount.self, forKey: .high))
        case "Indeterminate":
            self = .indeterminate(
                components: try value.decode([Obstructed].self, forKey: .components),
                obstructions: try value.decode([String].self, forKey: .obstructions)
            )
        default:
            throw DecodingError.dataCorruptedError(forKey: .kind, in: tagged, debugDescription: "unknown aggregate")
        }
    }
}

/// A selected balance's or a rate's freshness.
public enum FreshnessStatus: String, Decodable, Sendable {
    case fresh = "Fresh", stale = "Stale", unknown = "Unknown", notAssessed = "NotAssessed"
}

/// A `SourceValue`: its value when the engine knows it, and nil for every
/// other state.
public struct SourceValue<Value: Decodable & Sendable>: Decodable, Sendable {
    public let known: Value?

    private enum Key: String, CodingKey { case state, value }

    public init(from decoder: any Decoder) throws {
        let source = try decoder.container(keyedBy: Key.self)
        switch try source.decode(String.self, forKey: .state) {
        case "Known": known = try source.decode(Value.self, forKey: .value)
        case "Missing", "Unknown", "Null", "Absent", "Deleted": known = nil
        default: throw DecodingError.dataCorruptedError(forKey: .state, in: source, debugDescription: "unknown state")
        }
    }
}

/// A `TemporalValue` as the app writes it: a civil date, a UTC instant, or
/// "an unknown date".
public struct TemporalValue: Decodable, Sendable {
    public let text: String

    private enum Key: String, CodingKey { case kind, civil, utc }

    public init(from decoder: any Decoder) throws {
        let value = try decoder.container(keyedBy: Key.self)
        switch try value.decode(String.self, forKey: .kind) {
        case "Date": text = try value.decode(String.self, forKey: .civil)
        case "Instant": text = try value.decode(String.self, forKey: .utc)
        case "Unknown": text = "an unknown date"
        default: throw DecodingError.dataCorruptedError(forKey: .kind, in: value, debugDescription: "unknown time")
        }
    }
}

/// A count of seconds, which the engine writes as decimal text.
public struct Seconds: Decodable, Equatable, Sendable {
    public let value: UInt64

    public init(from decoder: any Decoder) throws {
        let text = try decoder.singleValueContainer()
        guard let value = UInt64(try text.decode(String.self)) else {
            throw DecodingError.dataCorruptedError(in: text, debugDescription: "not a decimal")
        }
        self.value = value
    }
}

/// An `ExplanationV1`, which an `Explain` query answers: the evidence,
/// decisions and policies behind a component's position, and how each
/// leads to another, in the engine's order.
public struct ExplanationV1: QueryOutput {
    public static let kind = "Explanation"

    public struct Node: Decodable, Equatable, Sendable {
        public enum Kind: String, Decodable, Sendable { case evidence = "Evidence", decision = "Decision", policy = "Policy" }

        public let id: UUID
        public let kind: Kind
        public let summary: String
    }

    public struct Edge: Decodable, Equatable, Sendable {
        public enum Relationship: String, Decodable, Sendable {
            case selected, conflictsWith = "conflicts_with", anchors, governs, labels, converts
        }

        public let from: UUID
        public let to: UUID
        public let relationship: Relationship
    }

    public let roots: [UUID]
    public let nodes: [Node]
    public let edges: [Edge]
}

/// One page of the review inbox and the next page's cursor, nil on the
/// last.
public struct ReviewResponseV1: QueryOutput {
    public static let kind = "Review"
    public let items: [ReviewItemV1]
    public let nextCursor: String?

    private enum CodingKeys: String, CodingKey { case items, nextCursor = "next_cursor" }
}

/// One inbox item: the review record that governs its targets, or a live
/// leg that no record names.
public enum ReviewItemV1: Decodable, Sendable {
    case recorded(ReviewRecordV1)
    case unreviewed(UnreviewedActivityV1)

    private enum Key: String, CodingKey { case kind, value }

    public init(from decoder: any Decoder) throws {
        let item = try decoder.container(keyedBy: Key.self)
        switch try item.decode(String.self, forKey: .kind) {
        case "Recorded": self = .recorded(try item.decode(ReviewRecordV1.self, forKey: .value))
        case "Unreviewed": self = .unreviewed(try item.decode(UnreviewedActivityV1.self, forKey: .value))
        default: throw DecodingError.dataCorruptedError(forKey: .kind, in: item, debugDescription: "unknown item")
        }
    }
}

/// A review state the owner sets on records.
public enum ReviewDisposition: String, CaseIterable, Decodable, Sendable {
    case unreviewed = "Unreviewed", reviewed = "Reviewed", flagged = "Flagged", resolved = "Resolved"
}

/// A review record: its targets, its disposition and the owner's reason.
public struct ReviewRecordV1: Decodable, Sendable {
    public let id: UUID
    public let targets: [UUID]
    public let disposition: ReviewDisposition
    public let reason: String
}

/// A live leg that no review record names, with its own account, amount,
/// dates and values.
public struct UnreviewedActivityV1: Decodable, Sendable {
    public let leg: UUID
    public let account: UUID
    public let amount: Amount
    public let effective: TemporalValue
    public let posting: TemporalValue
    public let values: LegValuesV1
}

/// A leg's resolved party, category and tags, and the description its
/// source reported.
public struct LegValuesV1: Decodable, Sendable {
    public let party: ResolvedValueV1
    public let category: ResolvedValueV1
    public let tags: ResolvedValueV1
    public let description: SourceValue<String>
}

/// A leg's value for one field, and whether the owner set it rather than
/// a rule or the provider.
public struct ResolvedValueV1: Decodable, Equatable, Sendable {
    public enum Value: Equatable, Sendable {
        /// A party's or category's ID.
        case reference(UUID)
        /// The provider's text.
        case text(String)
        case tags([UUID])
        case split([CategoryPortionV1])
        case conflict, unknown
    }

    public let value: Value
    public let owned: Bool

    private enum Key: String, CodingKey { case kind, value, tags, tier, portions }

    public init(from decoder: any Decoder) throws {
        let resolved = try decoder.container(keyedBy: Key.self)
        let kind = try resolved.decode(String.self, forKey: .kind)
        guard kind != "Unknown" else {
            (value, owned) = (.unknown, false)
            return
        }
        let known = try resolved.nestedContainer(keyedBy: Key.self, forKey: .value)
        owned = try known.decode(String.self, forKey: .tier) == "Owner"
        switch kind {
        case "Known":
            let value = try known.nestedContainer(keyedBy: Key.self, forKey: .value)
            switch try value.decode(String.self, forKey: .kind) {
            case "Reference": self.value = .reference(try value.decode(UUID.self, forKey: .value))
            case "Text": self.value = .text(try value.decode(String.self, forKey: .value))
            default: throw DecodingError.dataCorruptedError(forKey: .kind, in: value, debugDescription: "unknown value")
            }
        case "Tags": value = .tags(try known.decode([UUID].self, forKey: .tags))
        case "Conflict": value = .conflict
        case "Split": value = .split(try known.decode([CategoryPortionV1].self, forKey: .portions))
        default: throw DecodingError.dataCorruptedError(forKey: .kind, in: resolved, debugDescription: "unknown kind")
        }
    }
}

/// One category's portion of a leg's signed amount.
public struct CategoryPortionV1: Decodable, Equatable, Sendable {
    public let category: UUID
    public let amount: Amount
}

extension ResolvedValueV1 {
    /// The value's words: its names in `listed`, the provider's text, or
    /// "Conflict", "Split" or "Unknown".
    func words(_ listed: [DirectoryOrganization]?) -> String {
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

/// One page of a `HistoryResponseV1`: the register's legs of the `Legs`
/// listing or the owner's values of the `ManualObservations` listing. It
/// decodes only the lists those listings fill.
public struct HistoryResponseV1: QueryOutput {
    public static let kind = "History"
    public let items: [HistoryItemV1]
    public let unknownDateBucket: [HistoryItemV1]
    public let incompleteBuckets: [IncompleteBucketV1]
    public let manualObservations: [ManualAssertionV1]
    public let nextCursor: String?

    private enum CodingKeys: String, CodingKey {
        case items, unknownDateBucket = "unknown_date_bucket", incompleteBuckets = "incomplete_buckets"
        case manualObservations = "manual_observations", nextCursor = "next_cursor"
    }
}

/// One current manual observation: the owner's dated value of a
/// component, the method behind it and the household's ownership share,
/// nil when unknown.
public struct ManualAssertionV1: Decodable, Sendable {
    public let id: UUID
    public let component: UUID
    public let amount: Amount
    public let asOf: TemporalValue
    public let method: String
    public let ownershipShare: SourceValue<Fraction>

    private enum CodingKeys: String, CodingKey {
        case id, component, amount, asOf = "as_of", method, ownershipShare = "ownership_share"
    }
}

/// A fraction as the engine writes it, its numerator and denominator as
/// decimal text.
public struct Fraction: Decodable, Equatable, Sendable {
    public let numerator: String
    public let denominator: String

    /// The fraction as the owner reads it, such as 1/2.
    public var text: String { "\(numerator)/\(denominator)" }
}

/// One leg the register lists: its account, the amount the engine gives,
/// its dates, the observation versions behind it and its values.
public struct HistoryItemV1: Decodable, Sendable {
    public let leg: UUID
    public let account: UUID
    public let amount: SourceValue<Amount>
    public let effective: TemporalValue
    public let posting: TemporalValue
    public let evidence: [UUID]
    public let values: LegValuesV1
}

/// An account whose range on the filter's date basis no source covers.
public struct IncompleteBucketV1: Decodable, Sendable {
    public let accounts: [UUID]
    public let scope: DateScope
}

/// One page of a `ReportResponseV1`, which a `QueryReport` answers: a
/// trend's months, which only the first page holds, its rows, its rows
/// without a date, a trend's summaries, the ranges its sources do not cover
/// and the next page's cursor, nil on the last.
public struct ReportResponseV1: QueryOutput {
    public static let kind = "Report"

    /// The accounts the report read, in ID order, its date basis and its
    /// refund dating. `amounts` decodes only `WholeLegPerUnit`.
    public struct Disclosure: Decodable, Sendable {
        public let accounts: [UUID]
        public let dateBasis: RegisterBasis
        public let refunds: RefundDating
        private let amounts: AmountBasis

        private enum AmountBasis: String, Decodable { case wholeLegPerUnit = "WholeLegPerUnit" }

        private enum CodingKeys: String, CodingKey { case accounts, dateBasis = "date_basis", refunds, amounts }
    }

    public let disclosure: Disclosure
    public let months: [ReportMonthV1]
    public let rows: [ReportRowV1]
    public let unknownDate: [ReportRowV1]
    public let summaries: [TrendSummaryV1]
    public let incompleteBuckets: [IncompleteBucketV1]
    public let nextCursor: String?

    private enum CodingKeys: String, CodingKey {
        case disclosure, months, rows, unknownDate = "unknown_date", summaries
        case incompleteBuckets = "incomplete_buckets", nextCursor = "next_cursor"
    }
}

/// One month of a trend's range, named by its first day, and whether the
/// read accounts' sources cover all of it.
public struct ReportMonthV1: Decodable, Sendable {
    public let month: CivilDate
    public let complete: Bool
}

/// One group's net in one unit over a trend's complete months: their count
/// and the median and mean of its monthly net, nil when none is complete.
public struct TrendSummaryV1: Decodable, Sendable {
    public let group: ReportGroupV1
    public let unit: UUID
    public let completeMonths: Int
    public let medianNet: Amount?
    public let meanNet: Amount?

    private enum CodingKeys: String, CodingKey {
        case group, unit, completeMonths = "complete_months", medianNet = "median_net", meanNet = "mean_net"
    }
}

/// One group's legs in one unit, and in a trend one month: their outflow,
/// inflow, net and count.
public struct ReportRowV1: Decodable, Sendable {
    public let group: ReportGroupV1
    public let month: CivilDate?
    public let outflow: Amount
    public let inflow: Amount
    public let net: Amount
    public let legs: Int
}

/// What a report row groups by: a party, a category or an account, a value
/// that names no definition, or no value.
public enum ReportGroupV1: Decodable, Equatable, Sendable {
    case party(UUID), category(UUID), account(UUID)
    case unresolved, unknown

    private enum Key: String, CodingKey { case kind, value }

    public init(from decoder: any Decoder) throws {
        let group = try decoder.container(keyedBy: Key.self)
        switch try group.decode(String.self, forKey: .kind) {
        case "Party": self = .party(try group.decode(UUID.self, forKey: .value))
        case "Category": self = .category(try group.decode(UUID.self, forKey: .value))
        case "Account": self = .account(try group.decode(UUID.self, forKey: .value))
        case "Unresolved": self = .unresolved
        case "Unknown": self = .unknown
        default: throw DecodingError.dataCorruptedError(forKey: .kind, in: group, debugDescription: "unknown group")
        }
    }
}

/// A report's disclosure names the date basis its range reads.
extension RegisterBasis: Decodable {}

/// Where a report counts a refund linked to its purchase: at its own date
/// or at its purchase's.
public enum RefundDating: String, CaseIterable, Decodable, Sendable {
    case actualDate = "ActualDate", restated = "Restated"
}

/// One page of the claims on the queried accounts, which a `QueryClaims`
/// answers, in claim ID order, and the next page's cursor, nil on the last.
public struct ClaimsPageV1: QueryOutput {
    public static let kind = "Claims"
    public let claims: [ClaimReadV1]
    public let nextCursor: String?

    private enum CodingKeys: String, CodingKey { case claims, nextCursor = "next_cursor" }
}

/// One claim at the query's basis: its record, its lifecycle status, the
/// inputs that changed since it was recorded, and the owner's confirmation
/// or dispute, if any.
public struct ClaimReadV1: Decodable, Sendable {
    public let claim: Claim
    public let status: ReconciliationStatus
    public let applicability: Applicability
    public let disposition: Disposition?

    /// The recorded claim: its kind, such as `Balance`, its interval, the
    /// evidence it compared, its differences and the reasons it is only
    /// partially supported. A confirmation or dispute names its
    /// `dependencyDigest`, 64 lowercase hexadecimal digits.
    public struct Claim: Decodable, Sendable {
        public let id: UUID
        public let kind: String
        public let cutoffs: DateScope
        public let evidenceDependencies: [UUID]
        public let dependencyDigest: String
        public let differences: [Amount]
        public let reasons: [ClaimReason]

        private enum CodingKeys: String, CodingKey {
            case id, kind, cutoffs, evidenceDependencies = "evidence_dependencies"
            case dependencyDigest = "dependency_digest", differences, reasons
        }
    }

    /// The inputs that changed since the claim was recorded, each named as
    /// the engine names it, such as `ScopeActivity`; empty while it still
    /// applies.
    public struct Applicability: Decodable, Sendable {
        public let invalidations: [String]

        private enum Key: String, CodingKey { case kind, value }

        public init(from decoder: any Decoder) throws {
            let applicability = try decoder.container(keyedBy: Key.self)
            switch try applicability.decode(String.self, forKey: .kind) {
            case "Current": invalidations = []
            case "Invalidated": invalidations = try applicability.decode([String].self, forKey: .value)
            default: throw DecodingError.dataCorruptedError(forKey: .kind, in: applicability, debugDescription: "unknown applicability")
            }
        }
    }

    /// The owner's `ConfirmedForScope` or `Disputed`, and its reason.
    public struct Disposition: Decodable, Sendable {
        public let disposition: String
        public let reason: String
    }
}

/// A claim's lifecycle status.
public enum ReconciliationStatus: String, Decodable, Sendable {
    case proposed = "Proposed", partiallySupported = "PartiallySupported", confirmedForScope = "ConfirmedForScope"
    case disputed = "Disputed", superseded = "Superseded"
}

/// Why a claim is only partially supported, by the name the engine gives
/// it, such as `UnexplainedResidual`. A reason that names a source line or
/// leg keeps only its name.
public struct ClaimReason: Decodable, Equatable, Sendable {
    public let name: String

    /// A reason's line or leg, which the view does not show.
    private struct Skipped: Decodable {
        init(from decoder: any Decoder) {}
    }

    public init(from decoder: any Decoder) throws {
        let reason = try decoder.singleValueContainer()
        let name = try? reason.decode(String.self)
        let tagged = name == nil ? try? reason.decode([String: Skipped].self) : nil
        guard let name = name ?? tagged.flatMap({ $0.count == 1 ? $0.keys.first : nil }) else {
            throw DecodingError.dataCorruptedError(in: reason, debugDescription: "unknown reason")
        }
        self.name = name
    }
}
