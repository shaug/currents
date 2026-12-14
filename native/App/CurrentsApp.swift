import CurrentsClient
import CurrentsTransport
import SwiftUI

/// The Mac app: one window that shows the owner's status and the accounts
/// it reads, and a sheet for each change it makes. It reaches the owner only
/// through `XPCClient` as the `app` kind, and it restores no window content
/// at launch.
@main
struct CurrentsApp: App {
    @State private var model: OwnerStatusModel
    @State private var directory: DirectoryModel
    @State private var commands: CommandFlow
    @State private var selection: Directory.Account.ID?

    init() {
        let link = Self.link()
        _model = State(initialValue: OwnerStatusModel(
            registration: OwnerRegistration(service: SystemAgentService()), link: link
        ))
        let read = ReadClient(link: link)
        _directory = State(initialValue: DirectoryModel(read: read))
        _commands = State(initialValue: CommandFlow(read: read, link: link, launcher: Self.launcher(for: link)))
    }

    /// The bundled authorization helper. Over a `FixtureLink`, which has no
    /// owner for the helper to reach, a launcher that approves every preview
    /// without running the helper.
    private static func launcher(for link: any OwnerLink) -> any ApprovalLauncher {
        #if DEBUG
        if link is FixtureLink { return FixtureApproval() }
        #endif
        return BundledHelper()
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
            .sheet(isPresented: Binding { commands.state != .idle } set: { if !$0 { commands.cancel() } }) {
                ApprovalSheet(flow: commands, directory: directory.reading.value)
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

#if DEBUG
/// Approves every preview without running the helper.
private struct FixtureApproval: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}
#endif
