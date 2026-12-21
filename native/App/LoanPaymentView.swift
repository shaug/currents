import CurrentsClient
import SwiftUI

/// The Adopt as Loan Payment sheet for one imported row: the account that
/// paid, the loan, the principal and the interest, each known or unknown,
/// the interest's account, an optional fee and its account, and, when a
/// portion is unknown, the unresolved account that takes the rest. Record
/// previews the payment; once the owner previews it, the sheet closes and
/// the approval sheet does the rest. When the owner refuses it, the sheet
/// stays open and says why.
struct LoanPaymentView: View {
    @Bindable var form: LoanPaymentForm
    let accounts: [Directory.Account]
    let record: () -> Void
    let close: () -> Void

    var body: some View {
        Form {
            Text("\(form.row.date), \(form.row.amount), \(form.row.source)")
            picker("Paid from", $form.account)
            picker("Loan", $form.loan)
            portion("Principal", $form.principal, unknown: $form.principalUnknown)
            portion("Interest", $form.interest, unknown: $form.interestUnknown)
            picker("Interest account", $form.interestAccount)
            TextField("Fee", text: $form.fee, prompt: Text("None"))
            picker("Fee account", $form.feeAccount)
            if form.principalUnknown || form.interestUnknown {
                picker("Unresolved account", $form.unresolvedAccount)
            }
            if let missing = form.missing {
                Text(missing)
            }
            if let stopped = form.stopped {
                Text(Self.words(stopped))
            }
            HStack {
                Button("Cancel", action: close)
                    .keyboardShortcut(.cancelAction)
                Button("Record", action: record)
                    .keyboardShortcut(.defaultAction)
                    .disabled(form.missing != nil)
            }
        }
        .padding()
    }

    /// A portion's amount, which Unknown replaces.
    private func portion(_ title: String, _ text: Binding<String>, unknown: Binding<Bool>) -> some View {
        HStack {
            TextField(title, text: text, prompt: Text("Amount"))
                .disabled(unknown.wrappedValue)
            Toggle("Unknown", isOn: unknown)
        }
    }

    /// A picker of the directory's accounts, or none.
    private func picker(_ title: String, _ selection: Binding<UUID?>) -> some View {
        Picker(title, selection: selection) {
            Text("None").tag(UUID?.none)
            ForEach(accounts) { Text($0.displayName).tag(Optional($0.id)) }
        }
    }

    /// Why the owner stopped the preview, naming a refused field.
    private static func words(_ stopped: NotCurrent) -> String {
        guard case .refused(let refusal) = stopped else { return stopped.sentence + " Nothing was recorded." }
        let field = refusal.field.map { " at \($0)" } ?? ""
        return "The owner refused this payment (\(refusal.errorClass.rawValue)\(field)). Nothing was recorded."
    }
}
