import CurrentsClient
import CurrentsTransport
import SwiftUI

/// The Mac app: one window that shows the owner's status. It reaches the
/// owner only through `XPCClient` as the `app` kind, and it restores no
/// window content at launch.
@main
struct CurrentsApp: App {
    @State private var model = OwnerStatusModel(
        registration: OwnerRegistration(service: SystemAgentService()),
        link: XPCClient(client: .app, trust: CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:]))
    )

    var body: some Scene {
        Window("Currents", id: "main") {
            NavigationSplitView {
                List {}
            } detail: {
                OwnerStatusView(model: model)
            }
            .task { await model.refresh() }
        }
        .restorationBehavior(.disabled)
        .commands {
            CommandMenu("Owner") {
                ForEach(OwnerAction.allCases, id: \.self) { action in
                    Button(action.title) { Task { await model.perform(action) } }
                        .disabled(model.status.action != action)
                }
            }
        }
    }
}
