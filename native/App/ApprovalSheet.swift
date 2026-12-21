import CurrentsClient
import CurrentsTransport
import SwiftUI

/// A command's preview and where the command stands. Approve runs the
/// authorization helper, and the flow submits only after the owner approves
/// there. Close closes the sheet, or says why it cannot yet.
struct ApprovalSheet: View {
    let flow: CommandFlow
    /// The directory that names the preview's accounts and units.
    let directory: Directory?
    /// The words that name a leg in the preview's leg lists.
    var legName: (UUID) -> String = { $0.uuidString.lowercased() }
    /// Whether Close was pressed while the flow held its command.
    @State private var held = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let preview = flow.preview {
                Text("Decision: \(preview.approvalScope.operation)")
                ForEach(preview.approvalScope.accounts, id: \.self) { Text("Account: \(name($0))") }
                ForEach(Array(preview.effects.amounts.enumerated()), id: \.offset) { Text("Amount: \(text($0.element))") }
                Text("Records: \(preview.effects.records.count)")
                Text("Invalidations: \(preview.effects.invalidations.count)")
                ForEach(preview.warnings, id: \.self) { Text("Warning: \($0.rawValue)") }
                ForEach(Array(preview.legLines(legName).enumerated()), id: \.offset) { Text($0.element) }
            }
            Text(flow.state.line)
            if held, let reason = flow.state.holdReason {
                Text(reason)
            }
            HStack {
                Button(flow.state == .previewed ? "Cancel" : "Close") { held = flow.close() != nil }
                    .keyboardShortcut(.cancelAction)
                switch flow.state {
                case .outcomeUnknown, .pending:
                    Button("Retry") { Task { await flow.resolve() } }
                case .stalePreview:
                    Button("Refresh") { Task { await flow.refresh() } }
                default:
                    Button("Approve") { Task { await flow.approve() } }
                        .disabled(flow.state != .previewed)
                }
            }
        }
        .padding()
        .interactiveDismissDisabled(flow.state.holdReason != nil)
    }

    /// The account's name, or its ID when the directory does not list it.
    private func name(_ account: UUID) -> String {
        directory?.accounts.first { $0.id == account }?.displayName ?? account.uuidString.lowercased()
    }

    /// The amount as `AmountText` writes it, or its parts when the directory
    /// does not list its unit.
    private func text(_ amount: Amount) -> String {
        guard let unit = directory?.units.first(where: { $0.unitID == amount.unitID }) else {
            return "\(amount.coefficient) at scale \(amount.scale) in unit \(amount.unitID.uuidString.lowercased())"
        }
        return AmountText.render(amount, unit: unit)
    }
}

extension CommandState {
    /// Where the command stands, in one sentence.
    var line: String {
        switch self {
        case .idle: "No change is waiting."
        case .sending: "Waiting for the owner."
        case .previewed: "Approve to make this change."
        case .approving: "Waiting for you to approve the change."
        case .committed(let commit): "The change committed" + (commit.map { " at commit \($0)." } ?? ".")
        case .pending: "The owner is still making the change. Retry asks again."
        case .outcomeUnknown: "The owner's answer was lost. Retry asks whether the change committed."
        case .notCommitted: "The change did not commit."
        case .stalePreview: "Your records changed after this preview. Refresh previews the change again."
        case .unapproved(.approved): "You approved the change."
        case .unapproved(.declined): "You declined the change."
        case .unapproved(.notAuthenticated): "You did not authenticate, so the change did not commit."
        case .unapproved(.noPending): "The preview expired before you approved it."
        case .unapproved(.ownerUnavailable): "The approval helper could not reach the owner."
        case .unapproved(.failed(let status)): "The approval helper failed with status \(status)."
        case .stopped(.refused(let refusal)): "The owner refused the change (\(refusal.errorClass.rawValue))."
        case .stopped(let reason): reason.sentence + " The change did not commit."
        }
    }
}
