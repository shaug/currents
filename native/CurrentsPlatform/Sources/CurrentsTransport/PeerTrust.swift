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
    /// Whether the owner runs `call` for the peer on this bootstrap
    /// connection, which `admitsBootstrap` admitted. It runs when the call
    /// arrives, after the connection resumed.
    func admitsSetup(_ connection: NSXPCConnection, for call: SetupCall) -> Bool
    /// Whether a client sends on this connection to the owner, its bootstrap
    /// or its endpoint.
    func admitsOwner(_ connection: NSXPCConnection) -> Bool
}

/// A bootstrap call only some clients make. Only the app may `create` or
/// read `protection`; the app or the CLI may `unlock`.
public enum SetupCall: Sendable {
    case create, unlock, protection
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

    /// Admits a peer that runs as this process's user and whose process
    /// meets `setupRequirement(for: call)`. The bootstrap's requirement, set
    /// once, admits any Currents identifier, so this check reads the peer's
    /// signature by process ID instead of setting a second requirement.
    public func admitsSetup(_ connection: NSXPCConnection, for call: SetupCall) -> Bool {
        guard let text = setupRequirement(for: call), connection.effectiveUserIdentifier == geteuid()
        else { return false }
        var code: SecCode?
        var parsed: SecRequirement?
        let pid = [kSecGuestAttributePid: connection.processIdentifier] as CFDictionary
        guard SecCodeCopyGuestWithAttributes(nil, pid, [], &code) == errSecSuccess, let code,
              SecRequirementCreateWithString(text as CFString, [], &parsed) == errSecSuccess, let parsed
        else { return false }
        return SecCodeCheckValidity(code, [], parsed) == errSecSuccess
    }

    /// The requirement that names the team and the app's identifier for
    /// `create` and `protection`, or the app's or the CLI's for `unlock`.
    /// Nil without a team ID or one of those identifiers.
    public func setupRequirement(for call: SetupCall) -> String? {
        let kinds: [ClientKind] = call == .unlock ? [.app, .cli] : [.app]
        let names = kinds.compactMap { identifiers[$0] }
        return names.count == kinds.count ? requirement(names) : nil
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
        guard let text = requirement(identifiers) else { return false }
        var parsed: SecRequirement?
        guard SecRequirementCreateWithString(text as CFString, [], &parsed) == errSecSuccess else { return false }
        connection.setCodeSigningRequirement(text)
        return true
    }

    /// The requirement that names the team and one of `identifiers`, or nil
    /// without a team ID.
    private func requirement(_ identifiers: [String]) -> String? {
        guard let teamID else { return nil }
        let names = identifiers.map { "identifier \"\($0)\"" }.joined(separator: " or ")
        return "anchor apple generic and certificate leaf[subject.OU] = \"\(teamID)\" and (\(names))"
    }
}
