import AppKit
import CurrentsApproval
import CurrentsTransport
import Foundation

/// The authorization helper. A client launches it with the session that
/// previewed a command and the command's ID. It approves that preview once
/// the owner confirms it and authenticates, and reports how the run ended in
/// its exit status. It writes nothing to standard output.
@main enum CurrentsApprove {
    static func main() async {
        guard let (session, command) = parse(Array(ProcessInfo.processInfo.arguments.dropFirst())) else {
            FileHandle.standardError.write(Data("usage: currents-approve --session <UUID> --command <UUID>\n".utf8))
            exit(EX_USAGE)
        }
        let trust = CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:])
        let helper = ApprovalHelper(
            client: XPCClient(client: .authorizationHelper, trust: trust),
            presenter: AlertPresenter(),
            authenticator: LocalOwnerAuthenticator()
        )
        exit(status(await helper.run(session: session, command: command)))
    }

    /// The session and command in exactly `--session <UUID> --command
    /// <UUID>`, or nil for any other arguments.
    static func parse(_ arguments: [String]) -> (session: UUID, command: UUID)? {
        guard arguments.count == 4, arguments[0] == "--session", arguments[2] == "--command",
              let session = UUID(uuidString: arguments[1]), let command = UUID(uuidString: arguments[3])
        else { return nil }
        return (session, command)
    }

    /// The exit status for each way a run ends.
    static func status(_ outcome: ApprovalOutcome) -> Int32 {
        switch outcome {
        case .approved: 0
        case .declined: 1
        case .notAuthenticated: 2
        case .noPending: 3
        case .ownerUnavailable: EX_UNAVAILABLE
        }
    }
}

/// Shows the summary in an alert with Approve and Cancel buttons. AppKit
/// starts here, as an accessory app with no Dock icon, so a run that ends
/// before the owner sees a preview shows nothing.
struct AlertPresenter: ApprovalPresenter {
    func confirm(_ summary: ApprovalSummary) async -> Bool {
        await MainActor.run {
            let app = NSApplication.shared
            app.setActivationPolicy(.accessory)
            app.activate()
            let alert = NSAlert()
            alert.messageText = "Approve this change?"
            alert.informativeText = summary.lines.joined(separator: "\n")
            alert.addButton(withTitle: "Approve")
            alert.addButton(withTitle: "Cancel")
            return alert.runModal() == .alertFirstButtonReturn
        }
    }
}
