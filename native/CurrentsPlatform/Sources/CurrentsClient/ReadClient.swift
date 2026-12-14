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

/// An owner's decoded answer, or why it gave none.
private typealias Answer<Query: Decodable> = Result<Response<Query>, NotCurrent>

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
            let answer = await exchange(DirectoryRequest.encoded(pageCursor: cursor), as: Never.self)
            guard case .success(.directory(let next)) = answer else {
                return .notCurrent(reason(answer), lastCommit: lastCommit)
            }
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

    /// Sends `query` at a basis built from the directory's dataset, commit
    /// and versions, an effective scope that ends on `effectiveEnd` and the
    /// clock's instant. It reads the directory first when it has none. A
    /// `stale_basis` refusal makes it read the directory again and send the
    /// query once more at the new head.
    public func query<Output>(_ query: ReadQuery<Output>, effectiveEnd: CivilDate) async -> Reading<Output> {
        if page == nil, case .notCurrent(let reason, _) = await directory() {
            return .notCurrent(reason, lastCommit: lastCommit)
        }
        var answer = await send(query, effectiveEnd: effectiveEnd)
        if case .success(.error(let refusal)) = answer, refusal.errorClass == .staleBasis {
            if case .notCurrent(let reason, _) = await directory() {
                return .notCurrent(reason, lastCommit: lastCommit)
            }
            answer = await send(query, effectiveEnd: effectiveEnd)
        }
        guard case .success(.query(let response)) = answer else {
            return .notCurrent(reason(answer), lastCommit: lastCommit)
        }
        return reading(response.output, basis: response.basis, processedHead: response.processedHead, health: response.health)
    }

    /// Sends `query` once at the current page's basis.
    private func send<Output>(_ query: ReadQuery<Output>, effectiveEnd: CivilDate) async -> Answer<QueryResponse<Output>> {
        guard let page else { return .failure(.unreadable) }
        var fields: [String: Any] = query.fields
        fields["basis"] = basis(page, end: effectiveEnd).json
        let request: [String: Any] = ["kind": "Query", "value": ["kind": query.kind, "value": fields]]
        let bytes = (try? JSONSerialization.data(withJSONObject: request)) ?? Data()
        return await exchange(bytes, as: QueryResponse<Output>.self)
    }

    /// Sends `request` and decodes its answer, or gives the reason there is
    /// none. A refusal of class `unauthorized` with next action
    /// `authenticate` makes the client connect once and send `request` once
    /// more.
    private func exchange<Query: Decodable>(_ request: Data, as: Query.Type) async -> Answer<Query> {
        var renewed = false
        while true {
            let answer: Response<Query>
            switch await link.send(request) {
            case .response(let bytes):
                guard let decoded = try? JSONDecoder().decode(Response<Query>.self, from: bytes) else {
                    return .failure(.unreadable)
                }
                answer = decoded
            case .locked: return .failure(.locked)
            case .connectionLost: return .failure(.offline(.connectionLost))
            case .disconnected: return .failure(.offline(.disconnected))
            case .resultUnknown: return .failure(.resultUnknown)
            case .failed(let status): return .failure(.failed(status))
            }
            guard !renewed, case .error(let refusal) = answer, refusal.errorClass == .unauthorized,
                  refusal.nextAction == .authenticate
            else { return .success(answer) }
            renewed = true
            do {
                _ = try await link.connect()
            } catch {
                return .failure(error as? XPCClientError == .locked ? .locked : .offline(.disconnected))
            }
        }
    }

    /// Why `answer` gives no reading: its failure, its refusal's reason, or
    /// `unreadable` for an answer of another kind.
    private func reason<Query>(_ answer: Answer<Query>) -> NotCurrent {
        switch answer {
        case .failure(let reason): reason
        case .success(.error(let refusal)): NotCurrent(refusal)
        case .success: .unreadable
        }
    }

    /// The reading of a decoded answer: not current when its health says
    /// so, historical when its basis is before `processedHead`, and current
    /// otherwise.
    private func reading<Value>(_ value: Value, basis: ReadBasis, processedHead: UInt64, health: [Health]) -> Reading<Value> {
        if let reason = NotCurrent(health) {
            return .notCurrent(reason, lastCommit: lastCommit)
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
