import CurrentsClient
import CurrentsTransport
import SwiftUI

/// The Mac app: one window that shows the owner's status and the accounts
/// it reads. It reaches the owner only through `XPCClient` as the `app`
/// kind, and it restores no window content at launch.
@main
struct CurrentsApp: App {
    @State private var model: OwnerStatusModel
    @State private var directory: DirectoryModel
    @State private var selection: Directory.Account.ID?

    init() {
        let link = Self.link()
        _model = State(initialValue: OwnerStatusModel(
            registration: OwnerRegistration(service: SystemAgentService()), link: link
        ))
        _directory = State(initialValue: DirectoryModel(read: ReadClient(link: link)))
    }

    /// The owner's `XPCClient`. A Debug build launched with
    /// `-CurrentsFixture <path>` reads a `FixtureLink` over that file
    /// instead, so the owner can check each view by hand.
    private static func link() -> any OwnerLink {
        #if DEBUG
        let arguments = ProcessInfo.processInfo.arguments
        if let flag = arguments.firstIndex(of: "-CurrentsFixture"), flag + 1 < arguments.count,
           let fixture = try? FixtureLink(contentsOf: URL(fileURLWithPath: arguments[flag + 1])) {
            return fixture
        }
        #endif
        return XPCClient(client: .app, trust: CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:]))
    }

    var body: some Scene {
        Window("Currents", id: "main") {
            NavigationSplitView {
                List(selection: $selection) {
                    Section("Accounts") {
                        ForEach(directory.reading.value?.accounts ?? []) { account in
                            Text(account.displayName)
                                .accessibilityLabel(account.displayName)
                        }
                    }
                }
            } detail: {
                VStack(spacing: 16) {
                    OwnerStatusView(model: model)
                    ReadingStateView(reading: directory.reading) { action in Task { await read(after: action) } }
                }
            }
            .task {
                await model.refresh()
                await directory.load()
            }
        }
        .restorationBehavior(.disabled)
        .commands {
            CommandMenu("Owner") {
                ForEach(OwnerAction.allCases, id: \.self) { action in
                    Button(action.title) { Task { await model.perform(action) } }
                        .disabled(model.status.action != action)
                }
            }
            CommandGroup(before: .toolbar) {
                Button("Refresh") { Task { await directory.load() } }
                    .keyboardShortcut("r")
            }
        }
    }

    /// Unlocks or reconnects as `action` asks, then reads the directory again.
    private func read(after action: ReadingAction) async {
        switch action {
        case .unlock: await model.unlock()
        case .retry: await model.retry()
        case .refresh: break
        }
        await directory.load()
    }
}
