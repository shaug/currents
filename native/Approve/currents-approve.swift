import AppKit
import CurrentsApproval
import CurrentsTransport
import Foundation

/// The authorization helper. A client launches it with the session that
/// previewed a command and the command's ID, and it approves that preview
/// once the owner confirms it and authenticates. With `--set-up-backups` it
/// sets backups up, and with `--back-up` it backs up with a typed recovery
/// key. It reports how the run ended in its exit status, and writes nothing
/// to standard output.
@main enum CurrentsApprove {
    static func main() async {
        let arguments = Array(ProcessInfo.processInfo.arguments.dropFirst())
        let trust = CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:])
        let client = XPCClient(client: .authorizationHelper, trust: trust)
        if arguments == ["--set-up-backups"] || arguments == ["--back-up"] {
            let helper = BackupHelper(client: client, presenter: BackupPanels(), authenticator: LocalOwnerAuthenticator())
            exit((arguments[0] == "--back-up" ? await helper.backUp() : await helper.setUp()).rawValue)
        }
        guard let (session, command) = parse(arguments) else {
            FileHandle.standardError.write(Data(
                "usage: currents-approve --session <UUID> --command <UUID> | --set-up-backups | --back-up\n".utf8
            ))
            exit(EX_USAGE)
        }
        let helper = ApprovalHelper(client: client, presenter: AlertPresenter(), authenticator: LocalOwnerAuthenticator())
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

/// Starts AppKit as an accessory app with no Dock icon, in front. Each
/// presenter calls it before its first window, so a run that ends before
/// the owner sees anything shows nothing.
@MainActor private func activate() {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    app.activate()
}

/// Shows the summary in an alert with Approve and Cancel buttons.
struct AlertPresenter: ApprovalPresenter {
    func confirm(_ summary: ApprovalSummary) async -> Bool {
        await MainActor.run {
            activate()
            let alert = NSAlert()
            alert.messageText = "Approve this change?"
            alert.informativeText = summary.lines.joined(separator: "\n")
            alert.addButton(withTitle: "Approve")
            alert.addButton(withTitle: "Cancel")
            return alert.runModal() == .alertFirstButtonReturn
        }
    }
}

/// Asks with an open panel for the folder, and with alerts for the rest:
/// the key with its warning, a secure field for the typed key, and the
/// Keychain question.
struct BackupPanels: BackupPresenter {
    func chooseFolder() async -> URL? {
        await MainActor.run {
            activate()
            let panel = NSOpenPanel()
            (panel.canChooseDirectories, panel.canChooseFiles, panel.canCreateDirectories) = (true, false, true)
            panel.message = "Choose a folder for backups, on a disk other than this Mac's own."
            return panel.runModal() == .OK ? panel.url : nil
        }
    }

    func show(recoveryKey: String) async {
        await MainActor.run {
            activate()
            let alert = NSAlert()
            alert.messageText = "Save your recovery key"
            alert.informativeText = """
                \(recoveryKey)

                Write this key down and keep it away from this Mac. Backups open only with it, and \
                losing every copy of it loses the dataset. Currents shows it only once.
                """
            alert.addButton(withTitle: "I Saved the Key")
            _ = alert.runModal()
        }
    }

    func typeRecoveryKey() async -> String? {
        await MainActor.run {
            activate()
            let alert = NSAlert()
            alert.messageText = "Type your recovery key"
            let field = NSSecureTextField(frame: NSRect(x: 0, y: 0, width: 360, height: 24))
            alert.accessoryView = field
            alert.addButton(withTitle: "Continue")
            alert.addButton(withTitle: "Cancel")
            alert.window.initialFirstResponder = field
            return alert.runModal() == .alertFirstButtonReturn ? field.stringValue : nil
        }
    }

    func keepsDeviceCopy() async -> Bool {
        await MainActor.run {
            activate()
            let alert = NSAlert()
            alert.messageText = "Keep a copy of the key on this Mac?"
            alert.informativeText = """
                With a copy in this Mac's Keychain, backups run without asking for the key. \
                Without one, Currents asks you to type the key for each backup.
                """
            alert.addButton(withTitle: "Keep a Copy")
            alert.addButton(withTitle: "Don't Keep a Copy")
            return alert.runModal() == .alertFirstButtonReturn
        }
    }
}
