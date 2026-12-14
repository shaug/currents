import CurrentsCLI
import CurrentsClient
import CurrentsTransport
import Foundation

/// The `currents` command. It sends a request to the owner as the `cli`
/// client, prints the answer and exits with the outcome's status. It reads
/// standard input only for `query`, `preview` and `submit`, and `submit`
/// launches the `currents-approve` beside it.
@main enum Currents {
    static func main() async {
        let arguments = Array(CommandLine.arguments.dropFirst())
        let reads = ["query", "preview", "submit"].contains(arguments.first)
        let input = reads ? FileHandle.standardInput.readDataToEndOfFile() : Data()
        let executable = (Bundle.main.executableURL ?? URL(fileURLWithPath: CommandLine.arguments[0])).resolvingSymlinksInPath()
        let runner = CLIRunner(
            client: XPCClient(client: .cli, trust: CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:])),
            registration: OwnerRegistration(service: SystemAgentService()),
            input: input,
            launcher: BundledHelper(executable: executable.deletingLastPathComponent().appendingPathComponent("currents-approve"))
        )
        let outcome = await runner.run(arguments)
        FileHandle.standardOutput.write(outcome.stdout)
        FileHandle.standardError.write(outcome.stderr)
        exit(outcome.status)
    }
}
