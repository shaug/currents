import CurrentsClient
import SwiftUI

/// The imported rows that no record cites, each with its source, date,
/// amount and reported fields, and the reading's state, whose action
/// `perform` takes. The owner picks the account a row belongs to and the
/// account on the other side, and a row's Adopt previews its adoption; the
/// approval sheet does the rest. A row whose amount is unknown offers no
/// Adopt.
struct ImportedRowsView: View {
    let model: ImportedRowsModel
    let accounts: [Directory.Account]
    /// Whether the command flow holds no command, so Adopt can start one.
    let idle: Bool
    let today: CivilDate
    let perform: (ReadingAction) -> Void
    @State private var account: UUID?
    @State private var other: UUID?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                picker("Account", selection: $account)
                picker("Other side", selection: $other)
            }
            List(model.reading.value ?? []) { row in
                HStack {
                    let line = ([row.date, row.amount, row.source] + row.fields.map { "\($0.name): \($0.text)" })
                        .joined(separator: ", ")
                    Text(line)
                        .accessibilityLabel(line)
                    Spacer()
                    if row.adoptable {
                        Button("Adopt") {
                            guard let account, let other else { return }
                            Task { await model.adopt(row, account: account, against: other) }
                        }
                        .disabled(!idle || account == nil || other == nil || account == other)
                    }
                }
            }
            ReadingStateView(reading: model.reading, perform: perform)
        }
        .padding()
        .task { await model.load(effectiveEnd: today) }
    }

    /// A picker of the directory's accounts, or none.
    private func picker(_ title: String, selection: Binding<UUID?>) -> some View {
        Picker(title, selection: selection) {
            Text("None").tag(UUID?.none)
            ForEach(accounts) { Text($0.displayName).tag(Optional($0.id)) }
        }
    }
}
