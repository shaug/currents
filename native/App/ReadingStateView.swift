import CurrentsClient
import SwiftUI

/// A reading's basis line, or the reason it is not current and the action
/// for it. Every view that reads shows one.
struct ReadingStateView<Value: Sendable>: View {
    let reading: Reading<Value>
    let perform: (ReadingAction) -> Void

    var body: some View {
        HStack(spacing: 8) {
            Text(reading.line)
                .accessibilityLabel(reading.line)
            if let action = reading.action {
                Button(action.title) { perform(action) }
                    .accessibilityLabel(action.title)
            }
        }
        .textSelection(.disabled)
    }
}

extension ReadingAction {
    /// The button's title.
    var title: String {
        switch self {
        case .unlock: "Unlock"
        case .retry: "Retry"
        case .refresh: "Refresh"
        }
    }
}

extension Reading {
    /// The basis line, or the reason and the earlier commit.
    var line: String {
        switch self {
        case .loading:
            "Reading the owner's records."
        case .current(_, let basis, _):
            basis.line
        case .historical(_, let basis, let head):
            "\(basis.line). The owner is at commit \(head)."
        case .notCurrent(let reason, let commit):
            reason.sentence + (commit.map { " Last read through commit \($0)." } ?? "")
        }
    }
}

extension ReadBasis {
    /// "Through commit N", with ", effective to D" when the scope ends.
    var line: String {
        "Through commit \(throughCommit)" + (effectiveScope.end.map { ", effective to \($0.text)" } ?? "")
    }
}

extension NotCurrent {
    /// Why the reading is not current, in one sentence.
    var sentence: String {
        switch self {
        case .locked: "Your records are locked."
        case .offline(.connectionLost): "The connection to the owner dropped."
        case .offline(.disconnected): "Currents is not connected to the owner."
        case .resultUnknown: "The owner's answer was lost."
        case .failed(let status): "The owner failed with status \(status)."
        case .integrityFailed: "The owner found an integrity failure."
        case .recovering: "The owner is recovering your records."
        case .refused(let refusal): "The owner refused the read (\(refusal.errorClass.rawValue))."
        case .unreadable: "Currents could not read the owner's answer."
        }
    }
}
