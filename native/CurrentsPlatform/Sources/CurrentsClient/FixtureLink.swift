import CurrentsTransport
import Foundation

/// An owner link over a fixture file of request and answer pairs, such as
/// `fixtures/native/v1/directory.json`. It answers each request with the
/// answer of the first unused pair whose request is equal, compared as
/// parsed JSON, or of the last such pair once all are used. It records
/// every request, and answers `failed(1)` to any other request. Its session
/// is the one the file's first `Submit` names, so a recorded `Submit`
/// matches.
public actor FixtureLink: OwnerLink {
    private let pairs: [(request: NSDictionary, response: Data)]
    private let id: UUID
    private var used: Set<Int> = []
    /// What the file's requests name, so a Debug app sends them again: the
    /// first query's evaluation instant and effective end, each `Preview`'s
    /// command ID in order, and each `Preview`'s new record IDs in order.
    /// A `Preview`'s new record IDs are the UUIDs its operation names and
    /// no earlier pair names, in ascending order.
    public nonisolated let instant: Date?
    public nonisolated let end: CivilDate?
    public nonisolated let commands: [UUID]
    public nonisolated let records: [UUID]

    /// The requests sent so far, in order.
    public private(set) var requests: [Data] = []

    /// Reads the pairs in the file at `url`, a JSON array of objects with a
    /// `request` and a `response`.
    public init(contentsOf url: URL) throws {
        let file = try JSONSerialization.jsonObject(with: Data(contentsOf: url))
        guard let objects = file as? [NSDictionary] else { throw CocoaError(.fileReadCorruptFile) }
        pairs = try objects.map { pair in
            guard let request = pair["request"] as? NSDictionary, let response = pair["response"] else {
                throw CocoaError(.fileReadCorruptFile)
            }
            return (request, try JSONSerialization.data(withJSONObject: response))
        }
        let sessions = pairs.lazy.compactMap { $0.request.value(forKeyPath: "value.authorization.session") as? String }
        id = sessions.first.flatMap(UUID.init(uuidString:)) ?? UUID()
        let basis = pairs.lazy.compactMap { $0.request.value(forKeyPath: "value.value.basis") as? NSDictionary }.first
        instant = (basis?["evaluation_instant"] as? String).flatMap { try? Date($0, strategy: .iso8601) }
        end = (basis?.value(forKeyPath: "effective_scope.end") as? String).flatMap(CivilDate.init(text:))
        let previews = pairs.filter { $0.request["kind"] as? String == "Preview" }
        commands = previews.compactMap { ($0.request.value(forKeyPath: "value.command_id") as? String).flatMap(UUID.init(uuidString:)) }
        var (named, records) = (Set<String>(), [UUID]())
        for pair in pairs {
            if pair.request["kind"] as? String == "Preview" {
                let new = Self.uuids(in: pair.request.value(forKeyPath: "value.operation") as Any).subtracting(named)
                records += new.sorted().compactMap(UUID.init(uuidString:))
            }
            named.formUnion(Self.uuids(in: pair.request))
            named.formUnion(Self.uuids(in: (try? JSONSerialization.jsonObject(with: pair.response)) as Any))
        }
        self.records = records
    }

    /// Every string in `json` that reads as a UUID.
    private static func uuids(in json: Any) -> Set<String> {
        switch json {
        case let text as String: UUID(uuidString: text) == nil ? [] : [text]
        case let array as [Any]: array.reduce(into: []) { $0.formUnion(uuids(in: $1)) }
        case let object as NSDictionary: (object.allValues as [Any]).reduce(into: []) { $0.formUnion(uuids(in: $1)) }
        default: []
        }
    }

    public func connect() -> UUID { id }

    public var session: UUID? { id }

    public func send(_ request: Data) -> OwnerAnswer {
        requests.append(request)
        guard let sent = try? JSONSerialization.jsonObject(with: request) as? NSDictionary else { return .failed(1) }
        let equal = pairs.indices.filter { pairs[$0].request == sent }
        guard let index = equal.first(where: { !used.contains($0) }) ?? equal.last else { return .failed(1) }
        used.insert(index)
        return .response(pairs[index].response)
    }

    /// The fixture's dataset is always open.
    public func create() -> SetupCode { .alreadyOpen }

    public func unlock(reason: String) -> SetupCode { .alreadyOpen }
}
