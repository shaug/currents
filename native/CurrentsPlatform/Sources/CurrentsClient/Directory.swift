import CurrentsTransport
import Foundation
import Observation

/// The owner's directory as the app names things: its accounts, units and
/// party, category and tag names, each in the order the engine answers.
public struct Directory: Equatable, Sendable {
    /// An account and its components.
    public struct Account: Equatable, Sendable, Identifiable {
        public struct Component: Equatable, Sendable {
            public let id: UUID
            public let displayName: String
            public let unitID: UUID
            public let unitCode: String
            public let lifecycle: String
        }

        public let id: UUID
        public let components: [Component]

        /// Its one component's name, or its components' names joined with
        /// " / " in the engine's order.
        public var displayName: String { components.map(\.displayName).joined(separator: " / ") }
    }

    public let accounts: [Account]
    public let units: [DirectoryUnit]
    public let parties: [DirectoryOrganization]
    public let categories: [DirectoryOrganization]
    public let tags: [DirectoryOrganization]

    /// The directory that `entries` list, or nil when a component names a
    /// unit they do not list.
    init?(_ entries: [DirectoryEntry]) {
        var units: [DirectoryUnit] = []
        var components: [DirectoryComponent] = []
        var organizations: [DirectoryOrganization] = []
        for entry in entries {
            switch entry {
            case .unit(let unit): units.append(unit)
            case .component(let component): components.append(component)
            case .organization(let organization): organizations.append(organization)
            }
        }
        var accounts: [(id: UUID, components: [Account.Component])] = []
        for component in components {
            guard let unit = units.first(where: { $0.unitID == component.unitID }) else { return nil }
            let named = Account.Component(
                id: component.componentID, displayName: component.displayName,
                unitID: unit.unitID, unitCode: unit.nativeCode, lifecycle: component.lifecycle
            )
            if let index = accounts.firstIndex(where: { $0.id == component.accountID }) {
                accounts[index].components.append(named)
            } else {
                accounts.append((component.accountID, [named]))
            }
        }
        self.accounts = accounts.map { Account(id: $0.id, components: $0.components) }
        self.units = units
        parties = organizations.filter { $0.field == "Party" }
        categories = organizations.filter { $0.field == "Category" }
        tags = organizations.filter { $0.field == "Tag" }
    }
}

/// The directory the app shows. Only `load()` changes `reading`.
@MainActor @Observable
public final class DirectoryModel {
    public private(set) var reading: Reading<Directory> = .loading

    @ObservationIgnored private let read: ReadClient

    public init(read: ReadClient) {
        self.read = read
    }

    /// Reads every page of the directory.
    public func load() async {
        reading = await read.directory()
    }
}
