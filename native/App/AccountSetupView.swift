import CurrentsClient
import SwiftUI

/// A new External account: its name, class, currency and ownership share.
/// Create previews it and closes; the approval sheet does the rest.
struct AccountSetupView: View {
    @Bindable var model: AccountSetupModel
    let close: () -> Void

    var body: some View {
        Form {
            TextField("Name", text: $model.name)
            Picker("Class", selection: $model.accountClass) {
                ForEach(AccountSetupModel.AccountClass.allCases, id: \.self) { Text($0.rawValue).tag($0) }
            }
            Picker("Currency", selection: $model.currency) {
                Text("None").tag(UUID?.none)
                ForEach(model.currencies, id: \.unitID) { Text($0.nativeCode).tag(Optional($0.unitID)) }
            }
            TextField("Ownership share", text: $model.share, prompt: Text("0 to 1, such as 1 or 1/2"))
            HStack {
                Button("Cancel", action: close)
                    .keyboardShortcut(.cancelAction)
                Button("Create") {
                    close()
                    Task { await model.create() }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(!model.ready)
            }
        }
        .padding()
    }
}

/// The selected account's new name. Rename previews the revision and
/// closes; the approval sheet does the rest.
struct RenameAccountView: View {
    @Binding var name: String
    let rename: () -> Void
    let close: () -> Void

    var body: some View {
        Form {
            TextField("Name", text: $name)
            HStack {
                Button("Cancel", action: close)
                    .keyboardShortcut(.cancelAction)
                Button("Rename") {
                    rename()
                    close()
                }
                .keyboardShortcut(.defaultAction)
                .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding()
    }
}
