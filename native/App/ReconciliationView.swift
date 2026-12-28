import CurrentsClient
import SwiftUI

/// One account's reconciliation, opened from the account: the owner picks
/// a period, and each posted balance the account's position selects at its
/// end offers Reconcile. The opened claim shows its status, differences and
/// reasons beside each other; Confirm appears only on a `Proposed` claim,
/// and Dispute takes the owner's reason. The approval sheet does the rest.
/// The Claims list shows every claim on the account and opens one.
struct ReconciliationView: View {
    let model: ReconciliationModel
    let today: CivilDate
    /// Whether the command flow holds no command, so a button can start one.
    let idle: Bool
    let perform: (ReadingAction) -> Void
    let done: () -> Void
    @State private var period: CivilDate?
    @State private var reason = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ReadingStateView(reading: model.claims, perform: perform)
            Picker("Period", selection: $period) {
                Text("None").tag(CivilDate?.none)
                ForEach(ReconciliationModel.periodEnds(before: today), id: \.self) { end in
                    Text("Through \(end.text)").tag(Optional(end))
                }
            }
            .onChange(of: period) {
                if let period { Task { await model.loadStatements(through: period) } }
            }
            if period != nil, model.periodEnd == period {
                ReadingStateView(reading: model.statements, perform: perform)
                ForEach(model.statements.value ?? []) { statement in
                    HStack {
                        let line = "Statement balance \(statement.amount) as of \(statement.asOf)"
                        Text(line)
                            .accessibilityLabel(line)
                        Button("Reconcile") { Task { await model.reconcile(statement) } }
                            .disabled(!idle)
                    }
                }
            }
            if let claim = model.opened {
                GroupBox(claim.title) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(claim.text)
                            .accessibilityLabel(claim.text)
                        if claim.canConfirm {
                            Button("Confirm") { Task { await model.confirm() } }
                                .disabled(!idle)
                        }
                        if claim.canDispute {
                            HStack {
                                TextField("Reason", text: $reason, prompt: Text("Why the claim is wrong"))
                                Button("Dispute") { Task { await model.dispute(reason: reason) } }
                                    .disabled(!idle || reason.trimmingCharacters(in: .whitespaces).isEmpty)
                            }
                        }
                    }
                }
                .onChange(of: claim.id) { reason = "" }
            }
            Text("Claims")
                .font(.headline)
            List(model.claims.value ?? []) { claim in
                Button(claim.text) { model.open(claim) }
                    .buttonStyle(.plain)
                    .accessibilityLabel(claim.text)
            }
            Button("Done", action: done)
                .keyboardShortcut(.cancelAction)
        }
        .padding()
    }
}
