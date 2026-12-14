import CurrentsTransport
import Foundation

/// One `QueryV1` a view sends: its kind, such as `QueryPosition`, and its
/// payload's fields other than `basis`, as JSON values.
public struct ReadQuery<Output: QueryOutput>: Sendable {
    public let kind: String
    public let fields: [String: any Sendable]

    public init(kind: String, fields: [String: any Sendable]) {
        (self.kind, self.fields) = (kind, fields)
    }
}

/// The app's one path to the owner's answers. Every view reads through it,
/// and each read answers a `Reading`.
public actor ReadClient {
    private let link: any OwnerLink
    private let clock: @Sendable () -> Date
    /// The last directory page read, whose dataset, commit and versions each
    /// query's basis names.
    private var page: DirectoryPage?
    /// The commit of the last current or historical reading.
    private var lastCommit: UInt64?

    public init(link: any OwnerLink, clock: @escaping @Sendable () -> Date = Date.init) {
        (self.link, self.clock) = (link, clock)
    }

    /// Reads every page of the owner's directory, following `next_cursor`.
    /// The reading's basis has no effective bounds.
    public func directory() async -> Reading<Directory> {
        var entries: [DirectoryEntry] = []
        var cursor: String?
        repeat {
            guard case .directory(let next) = await exchange(DirectoryRequest.encoded(pageCursor: cursor), as: Never.self)
            else { return .notCurrent(.unreadable, lastCommit: lastCommit) }
            entries += next.entries
            cursor = next.nextCursor
            page = next
        } while cursor != nil
        let health = page?.health.compactMap(Health.init(rawValue:)) ?? []
        guard let page, health.count == page.health.count, let directory = Directory(entries) else {
            return .notCurrent(.unreadable, lastCommit: lastCommit)
        }
        return reading(directory, basis: basis(page, end: nil), processedHead: page.processedHead, health: health)
    }

    /// Sends `query` once, at a basis built from the directory's dataset,
    /// commit and versions, an effective scope that ends on `effectiveEnd`
    /// and the clock's instant. It reads the directory first when it has
    /// none.
    public func query<Output>(_ query: ReadQuery<Output>, effectiveEnd: CivilDate) async -> Reading<Output> {
        if page == nil, case .notCurrent(let reason, _) = await directory() {
            return .notCurrent(reason, lastCommit: lastCommit)
        }
        guard let page else { return .notCurrent(.unreadable, lastCommit: lastCommit) }
        var fields: [String: Any] = query.fields
        fields["basis"] = basis(page, end: effectiveEnd).json
        let request: [String: Any] = ["kind": "Query", "value": ["kind": query.kind, "value": fields]]
        let bytes = (try? JSONSerialization.data(withJSONObject: request)) ?? Data()
        guard case .query(let answer) = await exchange(bytes, as: QueryResponse<Output>.self) else {
            return .notCurrent(.unreadable, lastCommit: lastCommit)
        }
        return reading(answer.output, basis: answer.basis, processedHead: answer.processedHead, health: answer.health)
    }

    /// Sends `request` once and decodes its answer, or nil when the owner
    /// sent none or it does not decode.
    private func exchange<Query: Decodable>(_ request: Data, as: Query.Type) async -> Response<Query>? {
        guard case .response(let bytes) = await link.send(request) else { return nil }
        return try? JSONDecoder().decode(Response<Query>.self, from: bytes)
    }

    /// The reading of a decoded answer: not current unless every health
    /// code leaves local history intact, historical when its basis is
    /// before `processedHead`, and current otherwise.
    private func reading<Value>(_ value: Value, basis: ReadBasis, processedHead: UInt64, health: [Health]) -> Reading<Value> {
        let intact: Set<Health> = [.healthy, .sourcePartial, .sourceStale]
        guard health.allSatisfy(intact.contains) else {
            return .notCurrent(.unreadable, lastCommit: lastCommit)
        }
        lastCommit = basis.throughCommit
        if basis.throughCommit < processedHead {
            return .historical(value, basis: basis, processedHead: processedHead)
        }
        return .current(value, basis: basis, health: health)
    }

    /// The basis at `page`'s commit, with an effective scope that ends on
    /// `end` and the clock's instant.
    private func basis(_ page: DirectoryPage, end: CivilDate?) -> ReadBasis {
        ReadBasis(
            datasetID: page.datasetID, throughCommit: page.throughCommit,
            effectiveScope: DateScope(start: nil, end: end, basis: "Effective"),
            evaluationInstant: clock().formatted(.iso8601), querySemanticsVersion: page.querySemanticsVersion,
            selectionPolicyVersion: page.selectionPolicyVersion, unitCatalogVersion: page.unitCatalogVersion
        )
    }
}
