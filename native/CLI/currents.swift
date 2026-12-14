import CurrentsCLI
import CurrentsTransport
import Foundation

/// The `currents` command. It sends one request to the owner as the `cli`
/// client, prints the answer and exits with the outcome's status. It reads
/// standard input only for `query`.
@main enum Currents {
    static func main() async {
        let arguments = Array(CommandLine.arguments.dropFirst())
        let input = arguments.first == "query" ? FileHandle.standardInput.readDataToEndOfFile() : Data()
        let runner = CLIRunner(
            client: XPCClient(client: .cli, trust: CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:])),
            registration: OwnerRegistration(service: SystemAgentService()),
            input: input
        )
        let outcome = await runner.run(arguments)
        FileHandle.standardOutput.write(outcome.stdout)
        FileHandle.standardError.write(outcome.stderr)
        exit(outcome.status)
    }
}
