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

    /// The dataset and the owner's head that the last directory page named,
    /// or nil before the client reads one.
    public var head: (dataset: UUID, commit: UInt64)? { page.map { ($0.datasetID, $0.processedHead) } }

    /// Reads every page of the owner's directory, following `next_cursor`.
    /// The reading's basis has no effective bounds.
    public func directory() async -> Reading<Directory> {
        var entries: [DirectoryEntry] = []
        var cursor: String?
        repeat {
            let answer = await link.exchange(DirectoryRequest.encoded(pageCursor: cursor), as: Never.self)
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
        var answer = await send(query, at: page.map { basis($0, end: effectiveEnd) })
        if case .success(.error(let refusal)) = answer, refusal.errorClass == .staleBasis {
            if case .notCurrent(let reason, _) = await directory() {
                return .notCurrent(reason, lastCommit: lastCommit)
            }
            answer = await send(query, at: page.map { basis($0, end: effectiveEnd) })
        }
        return reading(answer)
    }

    /// Sends `query` once at `basis`, which an earlier reading answered at,
    /// so that later pages and reads share its basis. A `stale_basis`
    /// refusal makes the reading not current, and its action is to refresh.
    public func query<Output>(_ query: ReadQuery<Output>, at basis: ReadBasis) async -> Reading<Output> {
        reading(await send(query, at: basis))
    }

    /// The read client's clock, which gives each basis its instant.
    public nonisolated func now() -> Date { clock() }

    /// Sends one `StageEvidence` chunk of the `length`-byte file whose
    /// SHA-256 is `file`: `bytes` at `offset`, for the directory's dataset.
    /// It reads the directory first when it has none. It answers how many of
    /// the file's bytes the owner holds, or why there is no answer.
    public func stage(file: String, length: Int, offset: Int, bytes: Data) async -> Result<UInt64, NotCurrent> {
        if page == nil, case .notCurrent(let reason, _) = await directory() { return .failure(reason) }
        guard let page else { return .failure(.unreadable) }
        let chunk: [String: Any] = [
            "dataset_id": page.datasetID.uuidString.lowercased(), "file": file, "length": String(length),
            "offset": String(offset), "bytes": Self.hex(bytes)
        ]
        let request = (try? JSONSerialization.data(withJSONObject: ["kind": "StageEvidence", "value": chunk])) ?? Data()
        let answer = await link.exchange(request, as: Never.self)
        guard case .success(.staged(let staged)) = answer else { return .failure(reason(answer)) }
        return staged.file == file ? .success(staged.received) : .failure(.unreadable)
    }

    /// `bytes` as lowercase hexadecimal.
    static func hex(_ bytes: some Sequence<UInt8>) -> String {
        let digits = Array("0123456789abcdef".utf8)
        var text: [UInt8] = []
        text.reserveCapacity(bytes.underestimatedCount * 2)
        for byte in bytes {
            text.append(digits[Int(byte >> 4)])
            text.append(digits[Int(byte & 0x0f)])
        }
        return String(decoding: text, as: UTF8.self)
    }

    /// The reading of a query's answer, or why it is not current.
    private func reading<Output>(_ answer: Answer<QueryResponse<Output>>) -> Reading<Output> {
        guard case .success(.query(let response)) = answer else {
            return .notCurrent(reason(answer), lastCommit: lastCommit)
        }
        return reading(response.output, basis: response.basis, processedHead: response.processedHead, health: response.health)
    }

    /// Sends `query` once at `basis`, or answers unreadable without one.
    private func send<Output>(_ query: ReadQuery<Output>, at basis: ReadBasis?) async -> Answer<QueryResponse<Output>> {
        guard let basis else { return .failure(.unreadable) }
        var fields: [String: Any] = query.fields
        fields["basis"] = basis.json
        let request: [String: Any] = ["kind": "Query", "value": ["kind": query.kind, "value": fields]]
        let bytes = (try? JSONSerialization.data(withJSONObject: request)) ?? Data()
        return await link.exchange(bytes, as: QueryResponse<Output>.self)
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
