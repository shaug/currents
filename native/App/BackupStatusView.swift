import CurrentsClient
import SwiftUI

/// The owner's protection report as a headline, a sentence for each
/// degraded reason, the rollback after a restore, and Set Up Backups and
/// Back Up Now. Each button runs the authorization helper, which asks for
/// the recovery key itself; this view never asks for, holds or shows it.
struct BackupStatusView: View {
    let model: BackupStatusModel

    var body: some View {
        VStack(spacing: 12) {
            Text(model.headline)
                .font(.title)
                .multilineTextAlignment(.center)
                .accessibilityAddTraits(.isHeader)
            ForEach(model.sentences, id: \.self) { Text($0) }
            if let rollback = model.rollback { Text(rollback) }
            if let notice = model.notice { Text(notice) }
            HStack {
                if model.offersSetUp {
                    Button("Set Up Backups") { Task { await model.setUp() } }
                }
                if model.offersBackUp {
                    Button("Back Up Now") { Task { await model.backUp() } }
                        .keyboardShortcut(.defaultAction)
                }
            }
            .disabled(model.running)
        }
        .textSelection(.disabled)
        .padding(40)
        .frame(maxWidth: 480)
        .task { await model.load() }
    }
}
