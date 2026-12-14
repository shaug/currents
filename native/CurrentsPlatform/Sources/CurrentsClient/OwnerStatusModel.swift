import CurrentsTransport
import Foundation
import Observation

/// What the app knows about the owner. Each status stays until the owner
/// acts or a later answer changes it.
public enum OwnerStatus: Hashable, Sendable {
    /// The app has not asked yet.
    case checking
    /// The owner's LaunchAgent is not registered.
    case notSetUp
    /// macOS waits for the user to allow the agent in Login Items.
    case needsApproval
    /// The last registration threw an error with this domain and code.
    case setupFailed(domain: String, code: Int)
    /// macOS cannot find the agent's plist in the app bundle.
    case ownerMissing
    /// The dataset is locked.
    case locked
    /// Unlock found no dataset.
    case noDataset
    /// The owner opened nothing on unlock, as when the user cancels the
    /// prompt.
    case unlockRefused
    /// The app refused the owner's code signature.
    case ownerNotTrusted
    /// The owner speaks another protocol version.
    case unsupportedVersion
    /// No owner answered.
    case unavailable
    /// The app holds this session.
    case connected(session: UUID)

    /// The one action this status offers, or nil when it offers none.
    public var action: OwnerAction? {
        switch self {
        case .notSetUp: .setUp
        case .needsApproval, .setupFailed: .openLoginItems
        case .locked, .unlockRefused: .unlock
        case .noDataset: .create
        case .ownerMissing, .ownerNotTrusted, .unsupportedVersion, .unavailable: .retry
        case .checking, .connected: nil
        }
    }

    /// The status of the same name as an `XPCClientError`, and
    /// `unavailable` for any other error.
    init(_ error: any Error) {
        self = switch error as? XPCClientError {
        case .ownerNotTrusted: .ownerNotTrusted
        case .unsupportedVersion: .unsupportedVersion
        case .locked: .locked
        case .unavailable, nil: .unavailable
        }
    }
}

/// An action the owner takes from the app's status.
public enum OwnerAction: Hashable, Sendable, CaseIterable {
    case setUp, openLoginItems, unlock, create, retry
}

/// The owner's status as the app shows it. Only the actions change
/// `status`, and the model runs no timer.
@MainActor @Observable
public final class OwnerStatusModel {
    public private(set) var status: OwnerStatus = .checking

    @ObservationIgnored private let registration: OwnerRegistration
    @ObservationIgnored private let link: any OwnerLink

    public init(registration: OwnerRegistration, link: any OwnerLink) {
        (self.registration, self.link) = (registration, link)
    }

    /// Reads the registration, and connects only when it is enabled.
    public func refresh() async {
        switch await registration.state() {
        case .notRegistered: status = .notSetUp
        case .requiresApproval: status = .needsApproval
        case .notFound: status = .ownerMissing
        case .failed(let domain, let code): status = .setupFailed(domain: domain, code: code)
        case .enabled:
            do {
                status = .connected(session: try await link.connect())
            } catch {
                status = OwnerStatus(error)
            }
        }
    }

    /// Registers the owner's LaunchAgent once, then reads the status again.
    /// Only the owner's button press calls it: the press is the consent.
    public func setUp() async {
        _ = try? await registration.register(.granted)
        await refresh()
    }

    /// Opens Login Items, where the user allows the agent.
    public func openLoginItems() async {
        await registration.openApprovalSettings()
    }

    /// Asks the owner once to open the dataset.
    public func unlock() async {
        do {
            switch try await link.unlock(reason: "open your Currents records") {
            case .ok, .alreadyOpen: await refresh()
            case .noDataset: status = .noDataset
            case .refused: status = .unlockRefused
            }
        } catch {
            status = OwnerStatus(error)
        }
    }

    /// Asks the owner once to make the dataset, then reads the status again.
    public func create() async {
        do {
            _ = try await link.create()
            await refresh()
        } catch {
            status = OwnerStatus(error)
        }
    }

    /// Reads the status again.
    public func retry() async {
        await refresh()
    }

    /// Runs `action`.
    public func perform(_ action: OwnerAction) async {
        switch action {
        case .setUp: await setUp()
        case .openLoginItems: await openLoginItems()
        case .unlock: await unlock()
        case .create: await create()
        case .retry: await retry()
        }
    }
}
