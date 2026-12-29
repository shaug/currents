import CurrentsClient
import SwiftUI

/// The register: a searchable picker for each filter field, the date range
/// and its basis, the ranges no source covers, a table of dated legs and
/// then the "Unknown date" group, "Load more" while a page remains, and the
/// reading's state, whose action `perform` takes. Organize opens the
/// selected legs in `organize`, and Make Rule opens the one selected leg in
/// `makeRule`.
struct RegisterView: View {
    @Bindable var model: HistoryModel
    let perform: (ReadingAction) -> Void
    let organize: (Set<UUID>) -> Void
    let makeRule: (UUID) -> Void
    @State private var selection: Set<RegisterRow.ID> = []
    @State private var start = ""
    @State private var end = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top) {
                ForEach(RegisterField.allCases, id: \.self) { field in
                    RegisterPicker(model: model, field: field)
                }
            }
            HStack {
                TextField("From (YYYY-MM-DD)", text: $start)
                    .onSubmit { model.filter.start = CivilDate(text: start) }
                TextField("To (YYYY-MM-DD)", text: $end)
                    .onSubmit { model.filter.end = CivilDate(text: end) }
                Picker("Date", selection: $model.filter.basis) {
                    ForEach(RegisterBasis.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .fixedSize()
            }
            let register = model.reading.value
            ForEach(register?.incomplete ?? []) { row in
                Text(row.text)
                    .accessibilityLabel(row.text)
            }
            if let empty = register?.empty {
                Text(empty)
                    .accessibilityLabel(empty)
            }
            Table(of: RegisterRow.self, selection: $selection) {
                TableColumn("Leg") { row in
                    Text(row.text)
                        .accessibilityLabel(row.text)
                }
            } rows: {
                ForEach(register?.dated ?? []) { TableRow($0) }
                if let unknown = register?.unknownDate, !unknown.isEmpty {
                    Section("Unknown date") {
                        ForEach(unknown) { TableRow($0) }
                    }
                }
            }
            HStack {
                Button("Organize…") { organize(selection) }
                    .disabled(selection.isEmpty)
                Button("Make Rule…") { selection.first.map(makeRule) }
                    .disabled(selection.count != 1)
                if model.nextCursor != nil {
                    Button("Load more") { Task { await model.nextPage() } }
                }
            }
            ReadingStateView(reading: model.reading, perform: perform)
        }
        .padding()
        .task(id: model.filter) { await model.load() }
        .onAppear { (start, end) = (model.filter.start?.text ?? "", model.filter.end?.text ?? "") }
    }
}

/// One field's picker: a search field and a checkbox for each name that
/// contains its text.
private struct RegisterPicker: View {
    @Bindable var model: HistoryModel
    let field: RegisterField
    @State private var search = ""

    var body: some View {
        VStack(alignment: .leading) {
            TextField("Find \(field.rawValue)", text: $search)
            ScrollView {
                VStack(alignment: .leading) {
                    ForEach(model.matches(search, kind: field)) { choice in
                        Toggle(choice.name, isOn: Binding {
                            model.filter.ids[field, default: []].contains(choice.id)
                        } set: { on in
                            model.filter.ids[field, default: []].removeAll { $0 == choice.id }
                            if on { model.filter.ids[field, default: []].append(choice.id) }
                        })
                    }
                }
            }
            .frame(height: 80)
        }
    }
}
