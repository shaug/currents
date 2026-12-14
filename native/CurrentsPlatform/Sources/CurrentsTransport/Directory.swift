import Foundation

/// The `Directory` request (C03), which asks the owner what it holds before
/// a client sends its first query.
public enum DirectoryRequest {
    /// The JSON `RequestV1` for the first page, or for the page after the
    /// one whose `nextCursor` is `pageCursor`.
    public static func encoded(pageCursor: String?) -> Data {
        // A string or null always encodes.
        (try? JSONEncoder().encode(Envelope(pageCursor: pageCursor))) ?? Data()
    }

    private struct Envelope: Encodable {
        let pageCursor: String?

        private enum Key: String, CodingKey {
            case kind, value, pageCursor = "page_cursor"
        }

        func encode(to encoder: any Encoder) throws {
            var envelope = encoder.container(keyedBy: Key.self)
            try envelope.encode("Directory", forKey: .kind)
            var value = envelope.nestedContainer(keyedBy: Key.self, forKey: .value)
            // `encode` writes null for nil, which the engine requires.
            try value.encode(pageCursor, forKey: .pageCursor)
        }
    }
}

/// One page of the owner's directory: the `value` of a `Directory` answer.
/// A client builds each `ReadBasis` from its dataset, commit and versions,
/// and shows names from its entries.
public struct DirectoryPage: Decodable, Equatable, Sendable {
    public let datasetID: UUID
    /// The owner's head, and the commit this page read.
    public let processedHead: UInt64
    public let throughCommit: UInt64
    public let querySemanticsVersion: Int
    public let selectionPolicyVersion: Int
    public let unitCatalogVersion: Int
    public let health: [String]
    public let entries: [DirectoryEntry]
    public let nextCursor: String?

    private enum CodingKeys: String, CodingKey {
        case datasetID = "dataset_id", processedHead = "processed_head"
        case throughCommit = "through_commit", querySemanticsVersion = "query_semantics_version"
        case selectionPolicyVersion = "selection_policy_version"
        case unitCatalogVersion = "unit_catalog_version", health, entries, nextCursor = "next_cursor"
    }

    public init(from decoder: any Decoder) throws {
        let page = try decoder.container(keyedBy: CodingKeys.self)
        // The engine writes a commit as decimal text.
        func commit(_ key: CodingKeys) throws -> UInt64 {
            guard let value = UInt64(try page.decode(String.self, forKey: key)) else {
                throw DecodingError.dataCorruptedError(forKey: key, in: page, debugDescription: "not a commit")
            }
            return value
        }
        datasetID = try page.decode(UUID.self, forKey: .datasetID)
        processedHead = try commit(.processedHead)
        throughCommit = try commit(.throughCommit)
        querySemanticsVersion = try page.decode(Int.self, forKey: .querySemanticsVersion)
        selectionPolicyVersion = try page.decode(Int.self, forKey: .selectionPolicyVersion)
        unitCatalogVersion = try page.decode(Int.self, forKey: .unitCatalogVersion)
        health = try page.decode([String].self, forKey: .health)
        entries = try page.decode([DirectoryEntry].self, forKey: .entries)
        nextCursor = try page.decode(String?.self, forKey: .nextCursor)
    }
}

/// One directory entry. Decoding throws on a `kind` this client does not
/// know.
public enum DirectoryEntry: Decodable, Equatable, Sendable {
    case unit(DirectoryUnit)
    case component(DirectoryComponent)
    case organization(DirectoryOrganization)

    private enum CodingKeys: String, CodingKey { case kind, value }

    public init(from decoder: any Decoder) throws {
        let entry = try decoder.container(keyedBy: CodingKeys.self)
        switch try entry.decode(String.self, forKey: .kind) {
        case "Unit": self = .unit(try entry.decode(DirectoryUnit.self, forKey: .value))
        case "Component": self = .component(try entry.decode(DirectoryComponent.self, forKey: .value))
        case "Organization": self = .organization(try entry.decode(DirectoryOrganization.self, forKey: .value))
        default:
            throw DecodingError.dataCorruptedError(forKey: .kind, in: entry, debugDescription: "unknown entry kind")
        }
    }
}

/// A unit: its native code, such as `USD`, its exponent and its `UnitKind`.
public struct DirectoryUnit: Decodable, Equatable, Sendable {
    public let unitID: UUID
    public let nativeCode: String
    public let exponent: Int
    public let kind: String

    private enum CodingKeys: String, CodingKey {
        case unitID = "unit_id", nativeCode = "native_code", exponent, kind
    }
}

/// An account component at its current catalog revision, with its
/// `AccountClass` and `Lifecycle` as the engine names them.
public struct DirectoryComponent: Decodable, Equatable, Sendable {
    public let componentID: UUID
    public let accountID: UUID
    public let displayName: String
    public let accountClass: String
    public let unitID: UUID
    public let lifecycle: String

    private enum CodingKeys: String, CodingKey {
        case componentID = "component_id", accountID = "account_id", displayName = "display_name"
        case accountClass = "account_class", unitID = "unit_id", lifecycle
    }
}

/// A party, category or tag (`field`) at its current revision. `id` and
/// `parent` name first versions, as leg values and filters do.
public struct DirectoryOrganization: Decodable, Equatable, Sendable {
    public let id: UUID
    public let field: String
    public let text: String
    public let parent: UUID?
}
