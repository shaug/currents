import CurrentsClient
import SwiftUI

/// The evidence behind a position row: the explanation's nodes, grouped by
/// the relationship that joins them. Command-[ goes back.
struct EvidenceView: View {
    let model: ExplanationModel
    let row: PositionRow
    let back: () -> Void
    let perform: (ReadingAction) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button("Back", action: back)
                .keyboardShortcut("[", modifiers: .command)
            Text(row.text)
                .accessibilityLabel(row.text)
            ReadingStateView(reading: model.reading, perform: perform)
            List(model.reading.value?.groups ?? []) { group in
                Section(group.relationship.map { $0.rawValue.replacingOccurrences(of: "_", with: " ") } ?? "not joined") {
                    ForEach(group.nodes, id: \.id) { node in
                        Text(node.text)
                            .accessibilityLabel(node.text)
                    }
                }
            }
        }
    }
}
