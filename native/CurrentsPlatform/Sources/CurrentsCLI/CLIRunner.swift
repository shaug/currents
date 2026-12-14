import CurrentsClient
import CurrentsTransport
import Foundation

/// How one `currents` run ends: its exit status and what it writes.
public struct CLIOutcome: Equatable, Sendable {
    public let status: Int32
    public let stdout: Data
    public let stderr: Data
}

/// Runs one `currents` command. It sends one request to the owner, on the
/// `cli` client it is given, and reports the answer; `submit` sends a second
/// on the same session only after the helper approves. It never opens a
/// dataset, and no option takes a key, capability, approval or actor.
public struct CLIRunner: Sendable {
    public static let usage = "usage: currents status | open-settings | unlock | query | preview | submit | directory"
        + " [--page-cursor <text>] | {result,cancel} --dataset <UUID> --command <UUID> --digest <hex> [--json]"
    /// The reason the owner's Keychain prompt shows for `unlock`.
    public static let unlockReason = "Unlock Currents for the command line"

    private let client: XPCClient
    private let registration: OwnerRegistration
    private let input: Data
    private let launcher: any ApprovalLauncher

    /// `input` is standard input, which only `query`, `preview` and `submit`
    /// read. `launcher` runs the authorization helper for `submit`.
    public init(client: XPCClient, registration: OwnerRegistration, input: Data, launcher: any ApprovalLauncher) {
        (self.client, self.registration, self.input, self.launcher) = (client, registration, input, launcher)
    }

    public func run(_ arguments: [String]) async -> CLIOutcome {
        guard let (command, json) = Command.parse(arguments) else {
            return CLIOutcome(status: EX_USAGE, stdout: Data(), stderr: Data((Self.usage + "\n").utf8))
        }
        let report = Report(json: json)
        switch command {
        case .status:
            if let failure = await connect(report) { return failure }
            let state = "\(await registration.state())"
            return report.emit(.response, owner: state, "the owner is \(state) and answered")
        case .openSettings:
            await registration.openApprovalSettings()
            return report.emit(.response, "opened Login Items in System Settings")
        case .unlock:
            do {
                switch try await client.unlock(reason: Self.unlockReason) {
                case .ok, .alreadyOpen: return report.emit(.response, "the dataset is open")
                case .refused: return report.emit(.unauthorized, "the owner did not unlock the dataset")
                case .noDataset: return report.emit(.unavailable, "no dataset exists; create it in the Currents app")
                }
            } catch {
                return await unavailable(error, report)
            }
        case .query, .preview:
            guard (try? JSONSerialization.jsonObject(with: input)) is [String: Any] else {
                return Self.dataError("standard input must be one JSON object")
            }
            let kind = if case .query = command { "Query" } else { "Preview" }
            return await send(wrapped(kind), nil, report)
        case .submit:
            let body = try? JSONSerialization.jsonObject(with: input) as? [String: Any]
            guard let body, let id = (body["command_id"] as? String).flatMap(UUID.init(uuidString:)) else {
                return Self.dataError("standard input must be one JSON command body with a UUID `command_id`")
            }
            return await submit(id, dataset: body["dataset_id"] as? String ?? "", report)
        case .directory(let cursor):
            return await send(DirectoryRequest.encoded(pageCursor: cursor), nil, report)
        case .result(let lookup), .cancel(let lookup):
            let kind = if case .result = command { "GetCommandResult" } else { "Cancel" }
            let value = ["dataset_id": lookup.dataset, "command_id": lookup.command, "digest": lookup.digest]
            let request = (try? JSONSerialization.data(withJSONObject: ["kind": kind, "value": value])) ?? Data()
            return await send(request, lookup, report)
        }
    }

    /// Connects, and answers the outcome when that fails.
    private func connect(_ report: Report) async -> CLIOutcome? {
        do {
            _ = try await client.connect()
            return nil
        } catch {
            return await unavailable(error, report)
        }
    }

    /// Standard input as the value of a `kind` request.
    private func wrapped(_ kind: String) -> Data {
        Data(#"{"kind":"\#(kind)","value":"#.utf8) + input + Data("}".utf8)
    }

    /// Sends `request` on a new session and reports the answer. An unknown
    /// result names `lookup`, the command `result` and `cancel` look up.
    private func send(_ request: Data, _ lookup: Lookup?, _ report: Report) async -> CLIOutcome {
        if let failure = await connect(report) { return failure }
        return describe(await client.send(request), lookup, report)
    }

    /// Previews the command body in standard input on a new session, has the
    /// helper approve that session's preview of command `id`, and only then
    /// submits the same body on the same session. Any other answer to the
    /// preview, or any other helper outcome, ends the run and sends nothing
    /// more. Until a `Submit` answers, the JSON envelope holds the preview.
    private func submit(_ id: UUID, dataset: String, _ report: Report) async -> CLIOutcome {
        let session: UUID
        do {
            session = try await client.connect()
        } catch {
            return await unavailable(error, report)
        }
        let answer = await client.send(wrapped("Preview"))
        guard case .response(let preview) = answer, let envelope = Self.envelope(preview), envelope.kind == "Preview",
              let digest = (envelope.value?["digest"] as? String)
        else { return describe(answer, nil, report) }
        let unapproved: (outcome: Outcome, message: String)? = switch await launcher.run(session: session, command: id) {
        case .approved: nil
        case .declined, .notAuthenticated: (.unauthorized, "the command was not approved")
        case .noPending: (.refused, "the preview expired or changed; run `currents submit` again")
        case .ownerUnavailable: (.unavailable, "the approval helper could not reach the owner")
        case .failed(-1): (.unavailable, "the approval helper did not run: it could not start")
        case .failed(let status): (.unavailable, "the approval helper did not run: it ended with status \(status)")
        }
        if let unapproved { return report.emit(unapproved.outcome, response: preview, unapproved.message) }
        let authorization = #"{"session":"\#(session.uuidString.lowercased())","capability":"","approval":"helper"}"#
        let request = Data(#"{"kind":"Submit","value":{"body":"#.utf8) + input + Data(#","authorization":\#(authorization)}}"#.utf8)
        // A session that dropped after the preview is gone for good, so the
        // run neither reconnects nor submits again.
        let submitted = await client.send(request)
        return describe(submitted == .disconnected ? .connectionLost : submitted,
                        (dataset, id.uuidString.lowercased(), digest), report, preview: preview)
    }

    /// The `kind` and `value` of the answer in `bytes`.
    private static func envelope(_ bytes: Data) -> (kind: String?, value: [String: Any]?)? {
        guard let envelope = (try? JSONSerialization.jsonObject(with: bytes)) as? [String: Any] else { return nil }
        return (envelope["kind"] as? String, envelope["value"] as? [String: Any])
    }

    private static func dataError(_ message: String) -> CLIOutcome {
        CLIOutcome(status: EX_DATAERR, stdout: Data(), stderr: Data("currents: \(message)\n".utf8))
    }

    /// Reports `answer`. An unknown result names `lookup`. When `answer`
    /// holds no bytes, the JSON envelope holds `preview`.
    private func describe(_ answer: OwnerAnswer, _ lookup: Lookup?, _ report: Report, preview: Data? = nil) -> CLIOutcome {
        switch answer {
        case .response(let bytes):
            let envelope = Self.envelope(bytes)
            let kind = envelope?.kind ?? "an unknown answer"
            guard kind == "Error" else { return report.emit(.response, response: bytes, "the owner answered \(kind)") }
            let error = envelope?.value
            let errorClass = error?["class"] as? String ?? "unknown"
            let next = error?["next_action"] as? String ?? "none"
            return report.emit(
                errorClass == "unauthorized" ? .unauthorized : .refused, response: bytes,
                "the owner refused the request: class \(errorClass), next action \(next)"
            )
        case .resultUnknown, .connectionLost:
            guard let lookup else {
                return report.emit(.resultUnknown, "the result is unknown; run the request again")
            }
            return report.emit(.resultUnknown, response: preview, "the result is unknown; run `currents result --dataset"
                + " \(lookup.dataset) --command \(lookup.command) --digest \(lookup.digest)` and keep this command ID")
        case .locked:
            return report.emit(.locked, response: preview, "the dataset is locked; run `currents unlock`")
        case .failed(let status):
            return report.emit(.unavailable, response: preview, "the owner failed the request with status \(status); run it again")
        case .disconnected:
            return report.emit(.unavailable, response: preview, "the owner closed the session; run the command again")
        }
    }

    /// The outcome when the owner cannot take a request, with the
    /// registration state and the one action that helps.
    private func unavailable(_ error: any Error, _ report: Report) async -> CLIOutcome {
        let registration = await registration.state()
        let state = "\(registration)"
        if error as? XPCClientError == .locked {
            return report.emit(.locked, owner: state, "the dataset is locked; run `currents unlock`")
        }
        let action = switch (error as? XPCClientError, registration) {
        case (.unsupportedVersion, _): "the owner speaks another version; upgrade Currents"
        case (_, .requiresApproval), (_, .failed): "run `currents open-settings` to approve it"
        case (_, .notRegistered), (_, .notFound): "open the Currents app to set it up"
        default: "run the command again"
        }
        return report.emit(.unavailable, owner: state, "no trusted owner answered; the owner is \(state); \(action)")
    }
}

/// A run's outcome, which names its exit status.
enum Outcome: String {
    case response, refused, unauthorized, locked, unavailable, resultUnknown = "result_unknown"

    var status: Int32 {
        switch self {
        case .response: 0
        case .refused: 1
        case .unauthorized: EX_NOPERM
        case .locked, .unavailable: EX_UNAVAILABLE
        case .resultUnknown: EX_TEMPFAIL
        }
    }
}

/// Writes an outcome as the JSON envelope or for people.
struct Report {
    let json: Bool

    /// The JSON envelope holds `response` unchanged. For people, a response
    /// prints `message` and the answer on stdout, and any other outcome one
    /// stderr line.
    func emit(_ outcome: Outcome, response: Data? = nil, owner: String? = nil, _ message: String) -> CLIOutcome {
        let null = Data("null".utf8)
        if json {
            let owner = owner.flatMap { try? JSONEncoder().encode($0) } ?? null
            let line = Data(#"{"cli":1,"outcome":"\#(outcome.rawValue)","response":"#.utf8) + (response ?? null)
                + Data(#","owner":"#.utf8) + owner + Data("}\n".utf8)
            return CLIOutcome(status: outcome.status, stdout: line, stderr: Data())
        }
        guard outcome == .response else {
            return CLIOutcome(status: outcome.status, stdout: Data(), stderr: Data("currents: \(message)\n".utf8))
        }
        let answer = response.map { $0 + Data("\n".utf8) } ?? Data()
        return CLIOutcome(status: outcome.status, stdout: Data("\(message)\n".utf8) + answer, stderr: Data())
    }
}

/// The dataset, command and digest that `result` and `cancel` name.
typealias Lookup = (dataset: String, command: String, digest: String)

enum Command {
    case status, openSettings, unlock, query, preview, submit
    case directory(String?)
    case result(Lookup), cancel(Lookup)

    /// The command and whether `--json` is set, or nil for any argument this
    /// command does not take, a missing or repeated flag, or a malformed
    /// UUID or digest.
    static func parse(_ arguments: [String]) -> (Command, json: Bool)? {
        guard let name = arguments.first else { return nil }
        var (rest, flags, json) = (arguments.dropFirst(), [String: String](), false)
        while let flag = rest.popFirst() {
            if flag == "--json", !json {
                json = true
                continue
            }
            guard ["--page-cursor", "--dataset", "--command", "--digest"].contains(flag), flags[flag] == nil,
                  let value = rest.popFirst()
            else { return nil }
            flags[flag] = value
        }
        let command: Command? = switch name {
        case "status" where flags.isEmpty: .status
        case "open-settings" where flags.isEmpty: .openSettings
        case "unlock" where flags.isEmpty: .unlock
        case "query" where flags.isEmpty: .query
        case "preview" where flags.isEmpty: .preview
        case "submit" where flags.isEmpty: .submit
        case "directory" where flags.keys.allSatisfy { $0 == "--page-cursor" }: .directory(flags["--page-cursor"])
        case "result": lookup(flags).map(Command.result)
        case "cancel": lookup(flags).map(Command.cancel)
        default: nil
        }
        return command.map { ($0, json) }
    }

    private static func lookup(_ flags: [String: String]) -> Lookup? {
        guard flags.count == 3, let dataset = flags["--dataset"].flatMap(UUID.init(uuidString:)),
              let command = flags["--command"].flatMap(UUID.init(uuidString:)), let digest = flags["--digest"],
              digest.count == 64, digest.allSatisfy({ "0123456789abcdef".contains($0) })
        else { return nil }
        return (dataset.uuidString.lowercased(), command.uuidString.lowercased(), digest)
    }
}
