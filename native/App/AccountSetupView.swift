import CurrentsClient
import SwiftUI

/// A new account: whether it is External or Internal, its name, class,
/// currency and ownership share, and an Internal account's control role and
/// start date. Create previews it and closes; the approval sheet does the
/// rest. When the owner refuses it, the form stays open, says why and marks
/// the field the refusal names.
struct AccountSetupView: View {
    @Bindable var model: AccountSetupModel
    let close: () -> Void

    var body: some View {
        Form {
            Picker("Kind", selection: $model.kind) {
                ForEach(AccountSetupModel.Kind.allCases, id: \.self) { Text($0.rawValue).tag($0) }
            }
            .pickerStyle(.segmented)
            TextField(label("Name", "catalog.display_name"), text: $model.name)
            if model.kind == .internal {
                Picker("Role", selection: $model.role) {
                    Text("None").tag(AccountSetupModel.ControlRole?.none)
                    ForEach(AccountSetupModel.ControlRole.allCases, id: \.self) { Text($0.rawValue).tag(Optional($0)) }
                }
            }
            Picker(label("Class", "catalog.account_class"), selection: $model.accountClass) {
                ForEach(model.classes, id: \.self) { Text($0.rawValue).tag($0) }
            }
            Picker(label("Currency", "catalog.unit_id"), selection: $model.currency) {
                Text("None").tag(UUID?.none)
                ForEach(model.currencies, id: \.unitID) { Text($0.nativeCode).tag(Optional($0.unitID)) }
            }
            TextField(label("Ownership share", "ownership.share"), text: $model.share, prompt: Text("0 to 1, such as 1 or 1/2"))
            if model.kind == .internal {
                TextField(label("Starts", "origin.created_at"), text: $model.start, prompt: Text("YYYY-MM-DD"))
            }
            if let stopped = model.stopped { Text(Self.words(stopped)) }
            HStack {
                Button("Cancel") {
                    model.dismiss()
                    close()
                }
                .keyboardShortcut(.cancelAction)
                Button("Create") {
                    Task {
                        await model.create()
                        if model.stopped == nil { close() }
                    }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(!model.ready)
            }
        }
        .padding()
    }

    /// `title`, marked refused when the owner's refusal names `path`.
    private func label(_ title: String, _ path: String) -> String {
        model.refusedField == path ? "\(title) (refused)" : title
    }

    /// Why the owner stopped the preview, naming a refused field.
    private static func words(_ stopped: NotCurrent) -> String {
        guard case .refused(let refusal) = stopped else { return stopped.sentence + " Nothing was created." }
        let field = refusal.field.map { " at \($0)" } ?? ""
        return "The owner refused this account (\(refusal.errorClass.rawValue)\(field)). Nothing was created."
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
