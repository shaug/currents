import CurrentsClient
import SwiftUI

/// The selected manual account's values and the form that records one.
/// Each value shows its date, amount, method and share, and Correct fills
/// the form to replace it. The share has no default: the owner types one or
/// picks Unknown. Record previews the value and closes; the approval sheet
/// does the rest.
struct ManualValuesView: View {
    @Bindable var model: ManualValuesModel
    let close: () -> Void

    var body: some View {
        Form {
            Section("Values") {
                if let values = model.values.value {
                    if values.isEmpty { Text("No values recorded.") }
                    ForEach(values) { value in
                        HStack {
                            Text(value.text)
                            Button("Correct") { model.correct(value) }
                                .accessibilityLabel("Correct \(value.text)")
                        }
                    }
                } else if case .loading = model.values {
                    ProgressView()
                } else {
                    Text("Currents cannot read the values now.")
                }
            }
            Section(model.correcting.map { "Correct the value of \($0.asOf)" } ?? "New value") {
                TextField("Value", text: $model.amount, prompt: Text("Amount, such as 450000.00"))
                TextField("As of", text: $model.asOf, prompt: Text("YYYY-MM-DD"))
                TextField("Method", text: $model.method)
                HStack {
                    TextField("Ownership share", text: $model.share, prompt: Text("0 to 1, such as 1/2"))
                        .disabled(model.shareUnknown)
                    Toggle("Unknown", isOn: $model.shareUnknown)
                }
                if let missing = model.missing { Text(missing) }
            }
            HStack {
                Button("Cancel") {
                    model.clear()
                    close()
                }
                .keyboardShortcut(.cancelAction)
                Button("Record") {
                    close()
                    Task { await model.record() }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(model.missing != nil)
            }
        }
        .padding()
    }
}
