import CurrentsClient
import SwiftUI

/// A new dataset's setup: the household's timezone, the currencies it uses,
/// which a search narrows, and the reporting currency, which only a chosen
/// currency can be. Set Up
/// previews the setup, and the approval sheet does the rest.
struct DatasetSetupView: View {
    @Bindable var model: DatasetSetupModel
    /// Whether the command flow holds no command, so Set Up can start one.
    let idle: Bool

    var body: some View {
        Form {
            Picker("Household timezone", selection: $model.timezone) {
                ForEach(TimeZone.knownTimeZoneIdentifiers, id: \.self) { Text($0).tag($0) }
            }
            .accessibilityValue(model.timezoneValue)
            Section("Currencies") {
                TextField("Search currencies", text: $model.search)
                List(model.offered, id: \.self) { code in
                    Toggle(code, isOn: Binding { model.currencies.contains(code) } set: { model.choose(code, $0) })
                }
                .frame(minHeight: 160)
            }
            Picker("Reporting currency", selection: Binding { model.reporting } set: { model.report($0) }) {
                Text("None").tag(String?.none)
                ForEach(model.currencies, id: \.self) { Text($0).tag(Optional($0)) }
            }
            if let failure = model.failure {
                Text(failure.line)
            }
            Button("Set Up") { Task { await model.setUp() } }
                .keyboardShortcut(.defaultAction)
                .disabled(!idle || model.reporting == nil)
        }
        .padding()
    }
}

/// Adds one currency the dataset does not use yet. Add previews it and
/// closes; the approval sheet does the rest.
struct AddCurrencyView: View {
    let model: DatasetSetupModel
    let close: () -> Void
    @State private var code: String?

    var body: some View {
        Form {
            Picker("Currency", selection: $code) {
                Text("None").tag(String?.none)
                ForEach(DatasetSetupModel.codes.filter { !model.declared.contains($0) }, id: \.self) { Text($0).tag(Optional($0)) }
            }
            HStack {
                Button("Cancel", action: close)
                    .keyboardShortcut(.cancelAction)
                Button("Add") {
                    guard let code else { return }
                    close()
                    Task { await model.addCurrency(code) }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(code == nil)
            }
        }
        .padding()
    }
}
