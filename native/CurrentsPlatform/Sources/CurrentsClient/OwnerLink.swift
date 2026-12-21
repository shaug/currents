import CurrentsTransport
import Foundation

/// The calls the app makes to the owner. `XPCClient` makes them; tests pass
/// a fake.
public protocol OwnerLink: Sendable {
    /// Connects and returns a new session, or throws an `XPCClientError`.
    func connect() async throws -> UUID
    /// The session `connect()` returned, or nil once its connection drops.
    var session: UUID? { get async }
    /// Sends one JSON `RequestV1` on the current session.
    func send(_ request: Data) async -> OwnerAnswer
    /// Asks the owner to make the user's one dataset and open it.
    func create() async throws -> SetupCode
    /// Asks the owner to open the dataset after the user authenticates for
    /// `reason`.
    func unlock(reason: String) async throws -> SetupCode
    /// The open dataset's JSON protection report, or nil while locked.
    func protection() async -> Data?
}

extension XPCClient: OwnerLink {}

extension OwnerLink {
    /// A link with no owner's report behind it, such as a fixture's,
    /// answers nil, as while locked.
    public func protection() async -> Data? { nil }
}

extension OwnerLink {
    /// Sends `request` and decodes its answer, or gives the reason there is
    /// none. A refusal of class `unauthorized` with next action
    /// `authenticate` makes it connect once and send `request` once more.
    func exchange<Query: Decodable & Sendable>(_ request: Data, as: Query.Type) async -> Answer<Query> {
        let answer = await send(request).decoded(as: Query.self)
        guard case .success(.error(let refusal)) = answer, refusal.errorClass == .unauthorized,
              refusal.nextAction == .authenticate
        else { return answer }
        do {
            _ = try await connect()
        } catch {
            return .failure(NotCurrent(connecting: error))
        }
        return await send(request).decoded(as: Query.self)
    }
}
