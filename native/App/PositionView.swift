import CurrentsClient
import Foundation
import SwiftUI

/// The selected account's position rows and the household row. Return or a
/// double-click opens the selected row's evidence.
struct PositionView: View {
    let model: PositionModel
    let account: Directory.Account?
    let open: (PositionRow) -> Void
    let perform: (ReadingAction) -> Void
    @State private var selection: PositionRow.ID?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ReadingStateView(reading: model.reading, perform: perform)
            Table(rows, selection: $selection) {
                TableColumn("Position") { row in
                    Text(row.text)
                        .accessibilityLabel(row.text)
                }
            }
            .contextMenu(forSelectionType: PositionRow.ID.self) { _ in
                EmptyView()
            } primaryAction: { ids in
                guard let row = rows.first(where: { ids.contains($0.id) }), row.component != nil else { return }
                open(row)
            }
        }
    }

    /// The rows of the account's components, then the household row.
    private var rows: [PositionRow] {
        let components = Set(account?.components.map(\.id) ?? [])
        return (model.reading.value ?? []).filter { row in row.component.map(components.contains) ?? true }
    }
}

extension CivilDate {
    /// Today in the Mac's calendar and time zone.
    static var today: CivilDate {
        let today = Calendar.current.dateComponents([.year, .month, .day], from: Date())
        return CivilDate(year: today.year ?? 1970, month: today.month ?? 1, day: today.day ?? 1)
    }
}
