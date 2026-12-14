import CurrentsClient
import SwiftUI

/// The owner's status as a heading, one sentence, and the status's one
/// action. No text is selectable, and nothing goes to the pasteboard.
struct OwnerStatusView: View {
    let model: OwnerStatusModel

    var body: some View {
        let words = model.status.words
        VStack(spacing: 12) {
            Text(words.heading)
                .font(.title)
                .accessibilityAddTraits(.isHeader)
                .accessibilityLabel(words.heading)
            Text(words.sentence)
                .multilineTextAlignment(.center)
                .accessibilityLabel(words.sentence)
            if let action = model.status.action {
                Button(action.title) { Task { await model.perform(action) } }
                    .keyboardShortcut(.defaultAction)
                    .accessibilityLabel(action.title)
            }
        }
        .textSelection(.disabled)
        .padding(40)
        .frame(maxWidth: 480)
    }
}

extension OwnerAction {
    /// The button and menu item's title.
    var title: String {
        switch self {
        case .setUp: "Set Up"
        case .openLoginItems: "Open Login Items"
        case .unlock: "Unlock"
        case .create: "Create"
        case .retry: "Retry"
        }
    }
}

extension OwnerStatus {
    /// The status's heading and its one sentence.
    var words: (heading: String, sentence: String) {
        switch self {
        case .checking:
            ("Checking", "Currents is asking the owner for its status.")
        case .notSetUp:
            ("Not set up", "Set up Currents to let macOS start the owner when you need it.")
        case .needsApproval:
            ("Waiting for approval", "Allow Currents in Login Items so macOS can start the owner.")
        case .setupFailed(let domain, let code):
            ("Setup failed", "macOS refused to register the owner (\(domain) \(code)). Check Currents in Login Items.")
        case .ownerMissing:
            ("Owner missing", "macOS cannot find the owner in this copy of Currents. Reinstall Currents, then retry.")
        case .locked:
            ("Locked", "Your records are locked. Unlock them to continue.")
        case .noDataset:
            ("No records", "Currents found no records to open. Create them to begin.")
        case .unlockRefused:
            ("Not unlocked", "The owner did not open your records. Unlock to try again.")
        case .ownerNotTrusted:
            ("Not trusted", "Currents refused the owner because its signature does not match.")
        case .unsupportedVersion:
            ("Unsupported version", "The owner runs another version of Currents. Update Currents, then retry.")
        case .unavailable:
            ("Unavailable", "The owner did not answer. Retry in a moment.")
        case .connected:
            ("Connected", "Currents is connected to the owner.")
        }
    }
}
