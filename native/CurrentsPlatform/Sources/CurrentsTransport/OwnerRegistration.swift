import Foundation
import ServiceManagement

/// The macOS calls that register the owner's LaunchAgent.
/// `SystemAgentService` makes them; tests pass a synthetic service.
public protocol AgentService: Sendable {
    /// What macOS reports about the LaunchAgent.
    var status: SMAppService.Status { get }
    func register() throws
    func unregister() async throws
    /// Opens Login Items in System Settings, where the user approves the agent.
    func openApprovalSettings()
}

/// The owner's LaunchAgent as `SMAppService` sees it.
public struct SystemAgentService: AgentService {
    /// The plist `SMAppService` reads from the app bundle's
    /// `Contents/Library/LaunchAgents`.
    public static let plistName = "com.currents.owner.plist"

    public init() {}

    private var agent: SMAppService { .agent(plistName: Self.plistName) }

    public var status: SMAppService.Status { agent.status }
    public func register() throws { try agent.register() }
    public func unregister() async throws { try await agent.unregister() }
    public func openApprovalSettings() { SMAppService.openSystemSettingsLoginItems() }
}

/// What the owner's registration reads.
public enum RegistrationState: Hashable, Sendable {
    case notRegistered, enabled, requiresApproval, notFound
    /// The last register or unregister threw an error with this domain and
    /// code. The system's message text is not kept.
    case failed(domain: String, code: Int)
}

/// Whether the owner agreed to register or unregister the LaunchAgent.
public enum OwnerConsent: Sendable {
    case granted, declined
}

public enum RegistrationError: Error, Equatable {
    /// The owner declined, so nothing reached macOS.
    case consentRequired
}

/// Registers and unregisters the owner's LaunchAgent only with the owner's
/// consent, and reports its state. It never starts `currentsd` and never
/// touches a dataset.
public actor OwnerRegistration {
    private let service: any AgentService
    /// The last register or unregister failure, until one succeeds.
    private var failure: RegistrationState?

    public init(service: any AgentService) { self.service = service }

    /// The last failure, or else what macOS reports.
    public func state() -> RegistrationState {
        if let failure { return failure }
        return switch service.status {
        case .notRegistered: .notRegistered
        case .enabled: .enabled
        case .requiresApproval: .requiresApproval
        case .notFound: .notFound
        @unknown default: .failed(domain: "SMAppService.Status", code: service.status.rawValue)
        }
    }

    /// Registers the LaunchAgent once and answers the new state. A failure
    /// shows as `failed`; only `declined` throws.
    @discardableResult
    public func register(_ consent: OwnerConsent) throws -> RegistrationState {
        guard consent == .granted else { throw RegistrationError.consentRequired }
        do {
            try service.register()
            failure = nil
        } catch {
            failure = Self.failed(error)
        }
        return state()
    }

    /// Unregisters the LaunchAgent once and answers the new state. A failure
    /// shows as `failed`; only `declined` throws.
    @discardableResult
    public func unregister(_ consent: OwnerConsent) async throws -> RegistrationState {
        guard consent == .granted else { throw RegistrationError.consentRequired }
        do {
            try await service.unregister()
            failure = nil
        } catch {
            failure = Self.failed(error)
        }
        return state()
    }

    /// Opens Login Items, the one action offered while macOS asks for
    /// approval or a registration fails.
    public func openApprovalSettings() { service.openApprovalSettings() }

    private static func failed(_ error: any Error) -> RegistrationState {
        let error = error as NSError
        return .failed(domain: error.domain, code: error.code)
    }
}
