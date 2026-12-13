import Foundation
import Security

/// Decides which XPC peers the owner answers, and which owner a client
/// talks to. Each check runs before the connection resumes.
public protocol PeerTrust: Sendable {
    /// Whether the owner answers `hello` on this bootstrap connection.
    func admitsBootstrap(_ connection: NSXPCConnection) -> Bool
    /// Whether the owner binds a session for a client of kind `client` on
    /// this endpoint connection.
    func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool
    /// Whether a client sends on this connection to the owner, its bootstrap
    /// or its endpoint.
    func admitsOwner(_ connection: NSXPCConnection) -> Bool
}

/// Admits a peer signed by the Currents team with the expected identifier.
/// The OS checks the code-signing requirement each check sets on the
/// connection, and invalidates the connection when a message comes from code
/// that fails it.
public struct CodeSigningPeerTrust: PeerTrust {
    public let teamID: String?
    public let identifiers: [ClientKind: String]
    /// The owner's signing identifier.
    public let owner: String?

    public init(teamID: String?, identifiers: [ClientKind: String], owner: String? = nil) {
        (self.teamID, self.identifiers, self.owner) = (teamID, identifiers, owner)
    }

    /// Reads the team ID from `CurrentsTeamID`, each kind's identifier from
    /// `CurrentsClientIdentifiers`, keyed by `ClientKind` raw value, and the
    /// owner's from `CurrentsOwnerIdentifier`.
    public init(info: [String: Any]) {
        let named = info["CurrentsClientIdentifiers"] as? [String: String] ?? [:]
        self.init(
            teamID: info["CurrentsTeamID"] as? String,
            identifiers: named.reduce(into: [:]) { kinds, entry in
                if let kind = ClientKind(rawValue: entry.key) { kinds[kind] = entry.value }
            },
            owner: info["CurrentsOwnerIdentifier"] as? String
        )
    }

    /// Admits a peer that runs as this process's user and is signed with any
    /// Currents identifier.
    public func admitsBootstrap(_ connection: NSXPCConnection) -> Bool {
        let all = ClientKind.allCases.compactMap { identifiers[$0] }
        guard all.count == ClientKind.allCases.count else { return false }
        return connection.effectiveUserIdentifier == geteuid() && require(all, of: connection)
    }

    /// Admits a peer that runs as this process's user and is signed with the
    /// kind's identifier.
    public func admits(_ connection: NSXPCConnection, as client: ClientKind) -> Bool {
        guard let identifier = identifiers[client] else { return false }
        return connection.effectiveUserIdentifier == geteuid() && require([identifier], of: connection)
    }

    /// Admits an owner signed with the owner's identifier. A client checks
    /// before it connects, so the OS checks the requirement on the owner's
    /// first reply.
    public func admitsOwner(_ connection: NSXPCConnection) -> Bool {
        guard let owner else { return false }
        return require([owner], of: connection)
    }

    /// Sets a requirement on `connection` that names the team and one of
    /// `identifiers`, when the requirement parses.
    private func require(_ identifiers: [String], of connection: NSXPCConnection) -> Bool {
        guard let teamID else { return false }
        let names = identifiers.map { "identifier \"\($0)\"" }.joined(separator: " or ")
        let text = "anchor apple generic and certificate leaf[subject.OU] = \"\(teamID)\" and (\(names))"
        var parsed: SecRequirement?
        guard SecRequirementCreateWithString(text as CFString, [], &parsed) == errSecSuccess else { return false }
        connection.setCodeSigningRequirement(text)
        return true
    }
}
