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
/// preview or a command's result. Any other kind fails to decode. Every
/// answer but a query's decodes as `Response<Never>`.
enum Response<Query: Decodable>: Decodable {
    case query(Query)
    case error(EngineError)
    case directory(DirectoryPage)
    case preview(PreviewV1)
    case result(CommandResultV1)

    private enum Key: String, CodingKey { case kind, value }

    init(from decoder: any Decoder) throws {
        let tagged = try decoder.container(keyedBy: Key.self)
        switch try tagged.decode(String.self, forKey: .kind) {
        case "Query": self = .query(try tagged.decode(Query.self, forKey: .value))
        case "Error": self = .error(try tagged.decode(EngineError.self, forKey: .value))
        case "Directory": self = .directory(try tagged.decode(DirectoryPage.self, forKey: .value))
        case "Preview": self = .preview(try tagged.decode(PreviewV1.self, forKey: .value))
        case "Result": self = .result(try tagged.decode(CommandResultV1.self, forKey: .value))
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

/// What a command would do: the `PreviewV1` the owner approves. Its leg
/// lists keep only their counts.
public struct PreviewV1: Decodable, Equatable, Sendable {
    /// The command body's digest, as 64 lowercase hexadecimal digits.
    public let digest: String
    public let expectedHead: UInt64
    public let effects: Effects
    public let warnings: [ErrorClass]
    public let approvalScope: ApprovalScope
    public let skippedCount: UInt64
    public let partyChangesCount: UInt64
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
        case skippedCount = "skipped_count", partyChangesCount = "party_changes_count"
        case conflictsCount = "conflicts_count"
    }

    public init(from decoder: any Decoder) throws {
        let preview = try decoder.container(keyedBy: Key.self)
        digest = try preview.decode(String.self, forKey: .digest)
        expectedHead = try preview.decimal(.expectedHead)
        effects = try preview.decode(Effects.self, forKey: .effects)
        warnings = try preview.decode([ErrorClass].self, forKey: .warnings)
        approvalScope = try preview.decode(ApprovalScope.self, forKey: .approvalScope)
        skippedCount = try preview.decimal(.skippedCount)
        partyChangesCount = try preview.decimal(.partyChangesCount)
        conflictsCount = try preview.decimal(.conflictsCount)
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
