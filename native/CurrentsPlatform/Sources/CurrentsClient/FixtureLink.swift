import CurrentsTransport
import Foundation

/// An owner link over a fixture file of request and answer pairs, such as
/// `fixtures/native/v1/directory.json`. It answers each request with the
/// answer paired with an equal request, compared as parsed JSON, records
/// every request, and answers `failed(1)` to any other request.
public actor FixtureLink: OwnerLink {
    private let pairs: [(request: NSDictionary, response: Data)]
    private let id = UUID()
    /// The first query's evaluation instant and effective end, so a Debug
    /// app sends its queries again.
    public nonisolated let instant: Date?
    public nonisolated let end: CivilDate?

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
        let basis = pairs.lazy.compactMap { $0.request.value(forKeyPath: "value.value.basis") as? NSDictionary }.first
        instant = (basis?["evaluation_instant"] as? String).flatMap { try? Date($0, strategy: .iso8601) }
        end = (basis?.value(forKeyPath: "effective_scope.end") as? String).flatMap(CivilDate.init(text:))
    }

    public func connect() -> UUID { id }

    public var session: UUID? { id }

    public func send(_ request: Data) -> OwnerAnswer {
        requests.append(request)
        guard let sent = try? JSONSerialization.jsonObject(with: request) as? NSDictionary,
              let pair = pairs.first(where: { $0.request == sent })
        else { return .failed(1) }
        return .response(pair.response)
    }

    /// The fixture's dataset is always open.
    public func create() -> SetupCode { .alreadyOpen }

    public func unlock(reason: String) -> SetupCode { .alreadyOpen }
}
