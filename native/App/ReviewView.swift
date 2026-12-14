import CurrentsClient
import CurrentsTransport
import SwiftUI

/// The review inbox: its filters and the owner's threshold, a table whose
/// rows the owner selects, the next page, the reason the Review menu's
/// marks send, and the reading's state.
struct ReviewView: View {
    @Bindable var model: ReviewModel
    /// The units the threshold may name.
    let units: [DirectoryUnit]
    let today: CivilDate
    @State private var threshold = ""
    @State private var unit: UUID?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Toggle("New counterparty", isOn: $model.filter.newCounterparty)
                Toggle("Suspected duplicate", isOn: $model.filter.suspectedDuplicate)
                Toggle("At least the threshold", isOn: $model.filter.overThreshold)
                TextField("Threshold", text: $threshold)
                    .frame(width: 100)
                    .onSubmit {
                        if let unit, model.setThreshold(threshold, unit: unit) { Task { await model.load(effectiveEnd: today) } }
                    }
                Picker("Unit", selection: $unit) {
                    ForEach(units, id: \.unitID) { Text($0.nativeCode).tag(Optional($0.unitID)) }
                }
                .fixedSize()
            }
            HStack {
                ForEach(ReviewDisposition.allCases, id: \.self) { disposition in
                    Toggle(disposition.rawValue, isOn: Binding {
                        model.filter.dispositions.contains(disposition)
                    } set: { on in
                        if on { model.filter.dispositions.insert(disposition) } else { model.filter.dispositions.remove(disposition) }
                    })
                }
            }
            Table(model.reading.value ?? [], selection: $model.selection) {
                TableColumn("Item") { row in
                    Text(row.text)
                        .accessibilityLabel(row.text)
                }
            }
            if model.nextCursor != nil {
                Button("Next Page") { Task { await model.nextPage() } }
            }
            TextField("Reason", text: $model.reason)
            if let refusal = model.refusal {
                Text(refusal)
            }
            ReadingStateView(reading: model.reading) { _ in Task { await model.load(effectiveEnd: today) } }
        }
        .padding()
        .task(id: model.filter) { await model.load(effectiveEnd: today) }
        .onAppear { (threshold, unit) = (model.threshold?.amount ?? "", model.threshold?.unit ?? units.first?.unitID) }
    }
}
