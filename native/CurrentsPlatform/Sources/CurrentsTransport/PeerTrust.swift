import Foundation
import Security

/// Decides which XPC peers the owner answers. Each check runs before the
/// owner resumes the connection.
public protocol PeerTrust: Sendable {
    /// Whether the owner answers `hello` on this bootstrap connection.
    func admitsBootstrap(_ connection: NSXPCConnection) -> Bool
    /// Whether the owner binds a session for a client of kind `client` on
    /// this endpoint connection.
    func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool
}

/// Admits a peer that runs as the owner's user and is signed by the Currents
/// team with the expected identifier. The OS checks the code-signing
/// requirement each check sets on the connection, and invalidates the
/// connection when a message comes from code that fails it.
public struct CodeSigningPeerTrust: PeerTrust {
    public let teamID: String?
    public let identifiers: [ClientKind: String]

    public init(teamID: String?, identifiers: [ClientKind: String]) {
        (self.teamID, self.identifiers) = (teamID, identifiers)
    }

    /// Reads the team ID from `CurrentsTeamID` and each kind's identifier
    /// from `CurrentsClientIdentifiers`, keyed by `ClientKind` raw value.
    public init(info: [String: Any]) {
        let named = info["CurrentsClientIdentifiers"] as? [String: String] ?? [:]
        self.init(
            teamID: info["CurrentsTeamID"] as? String,
            identifiers: named.reduce(into: [:]) { kinds, entry in
                if let kind = ClientKind(rawValue: entry.key) { kinds[kind] = entry.value }
            }
        )
    }

    /// Admits a peer signed with any Currents identifier.
    public func admitsBootstrap(_ connection: NSXPCConnection) -> Bool {
        let all = ClientKind.allCases.compactMap { identifiers[$0] }
        guard all.count == ClientKind.allCases.count else { return false }
        return require(all, of: connection)
    }

    public func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool {
        guard let identifier = identifiers[client] else { return false }
        return require([identifier], of: connection)
    }

    /// Sets a requirement on `connection` that names the team and one of
    /// `identifiers`, when the peer runs as this process's user and the
    /// requirement parses.
    private func require(_ identifiers: [String], of connection: NSXPCConnection) -> Bool {
        guard let teamID, connection.effectiveUserIdentifier == geteuid() else { return false }
        let names = identifiers.map { "identifier \"\($0)\"" }.joined(separator: " or ")
        let text = "anchor apple generic and certificate leaf[subject.OU] = \"\(teamID)\" and (\(names))"
        var parsed: SecRequirement?
        guard SecRequirementCreateWithString(text as CFString, [], &parsed) == errSecSuccess else { return false }
        connection.setCodeSigningRequirement(text)
        return true
    }
}
