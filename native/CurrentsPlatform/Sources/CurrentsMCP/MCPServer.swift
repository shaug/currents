import CurrentsTransport
import Foundation

/// The calls the MCP bridge makes to the owner. `XPCClient` makes them;
/// tests pass a fake.
public protocol OwnerChannel: Sendable {
    /// Connects and returns a new session, or throws an `XPCClientError`.
    func connect() async throws -> UUID
    /// Sends one JSON `RequestV1` on the current session.
    func send(_ request: Data) async -> OwnerAnswer
}

extension XPCClient: OwnerChannel {}

/// A local MCP server that speaks JSON-RPC 2.0, one message per line. It
/// answers `initialize`, `tools/list` and `tools/call`, offers exactly the
/// tools it is given, and sends each call's request to the owner on its
/// channel. A call returns the owner's answer bytes as text, unchanged.
public actor MCPServer {
    private let channel: any OwnerChannel
    private let tools: [[String: Any]]
    private var session: UUID?

    /// The query kind each query tool sends.
    private static let queries = [
        "query_position_v1": "QueryPosition", "query_history_v1": "QueryHistory",
        "query_report_v1": "QueryReport", "query_review_v1": "QueryReview"
    ]

    /// `tools` is the JSON array of tools that `mcp-tools.json` holds.
    public init(channel: any OwnerChannel, tools: Data) {
        self.channel = channel
        self.tools = (try? JSONSerialization.jsonObject(with: tools)) as? [[String: Any]] ?? []
    }

    /// The reply to one JSON-RPC message, or nil for a notification. Only a
    /// `tools/call` that names a tool and matches its input schema sends
    /// anything to the owner.
    public func handle(_ message: Data) async -> Data? {
        guard let object = try? JSONSerialization.jsonObject(with: message) else {
            return Self.reply(NSNull(), error: -32700, "the message is not JSON")
        }
        guard let request = object as? [String: Any], request["jsonrpc"] as? String == "2.0",
              let method = request["method"] as? String
        else { return Self.reply(NSNull(), error: -32600, "the message is not a JSON-RPC 2.0 request") }
        guard let id = request["id"] else { return nil }
        let params = request["params"] as? [String: Any] ?? [:]
        switch method {
        case "initialize":
            return Self.reply(id, result: [
                "protocolVersion": params["protocolVersion"] as? String ?? "2025-06-18",
                "capabilities": ["tools": [String: Any]()],
                "serverInfo": ["name": "currents-mcp", "version": "1"]
            ])
        case "tools/list":
            return Self.reply(id, result: ["tools": tools])
        case "tools/call":
            let name = params["name"] as? String ?? ""
            guard let tool = tools.first(where: { $0["name"] as? String == name }),
                  let schema = tool["inputSchema"] as? [String: Any]
            else { return Self.reply(id, error: -32602, "no tool is named \(name)") }
            let arguments = params["arguments"] ?? [String: Any]()
            guard matches(arguments, schema) else {
                return Self.reply(id, error: -32602, "the arguments do not match the input schema of \(name)")
            }
            return Self.reply(id, result: await call(name, arguments))
        default:
            return Self.reply(id, error: -32601, "no method is named \(method)")
        }
    }

    /// Runs tool `name` with `arguments`, which match its input schema.
    private func call(_ name: String, _ arguments: Any) async -> [String: Any] {
        if let kind = Self.queries[name] {
            return await read(Self.request("Query", ["kind": kind, "value": arguments]))
        }
        switch name {
        case "directory_v1": return await read(Self.request("Directory", arguments))
        case "command_result_v1": return await read(Self.request("GetCommandResult", arguments))
        case "propose_organization_v1": return await propose(arguments as? [String: Any] ?? [:])
        default: return Self.failure("the bridge cannot run \(name)")
        }
    }

    /// The tool result for a request that changes nothing.
    private func read(_ request: Data) async -> [String: Any] {
        switch await exchange(request) {
        case .success(let answer): Self.result(answer)
        case .failure(let unavailable): Self.failure(unavailable.message)
        }
    }

    /// Previews command `body` and submits the same body, with no approval
    /// text, on the session that previewed it. When the submit's answer is
    /// lost or its session expired, it reconnects and asks for the command's
    /// result under its original ID and digest, and never submits again.
    private func propose(_ body: [String: Any]) async -> [String: Any] {
        let previewed: OwnerAnswer
        switch await exchange(Self.request("Preview", body)) {
        case .success(let answer): previewed = answer
        case .failure(let unavailable): return Self.failure(unavailable.message)
        }
        guard case .response(let bytes) = previewed, let preview = Self.envelope(bytes), preview.kind == "Preview",
              let digest = preview.value["digest"] as? String, let session
        else { return Self.result(previewed) }
        let (dataset, command) = (body["dataset_id"] as? String ?? "", body["command_id"] as? String ?? "")
        let hint = "; command_result_v1 looks it up with dataset_id \(dataset), command_id \(command) and digest \(digest)"
        let authorization: [String: Any] = ["session": session.uuidString.lowercased(), "capability": "", "approval": NSNull()]
        let submitted = await channel.send(Self.request("Submit", ["body": body, "authorization": authorization]))
        guard Self.reconnects(submitted) else { return Self.result(submitted, hint: hint) }
        if let unavailable = await connect() { return Self.failure(unavailable.message + hint) }
        let lookup = ["dataset_id": dataset, "command_id": command, "digest": digest]
        return Self.result(await channel.send(Self.request("GetCommandResult", lookup)), hint: hint)
    }

    /// Sends `request`, connecting first when no session is held. When the
    /// session is lost or its capability expired, it connects once and sends
    /// `request` once more.
    private func exchange(_ request: Data) async -> Result<OwnerAnswer, Unavailable> {
        if session == nil, let unavailable = await connect() { return .failure(unavailable) }
        let answer = await channel.send(request)
        guard Self.reconnects(answer) else { return .success(answer) }
        if let unavailable = await connect() { return .failure(unavailable) }
        return .success(await channel.send(request))
    }

    /// Connects and holds the new session, or answers why the owner is
    /// unavailable.
    private func connect() async -> Unavailable? {
        do {
            session = try await channel.connect()
            return nil
        } catch {
            session = nil
            return Unavailable(message: "the owner is unavailable: \(error)")
        }
    }

    /// Whether `answer` means the session is gone, or the owner refused it
    /// as `unauthorized` with next action `authenticate`.
    private static func reconnects(_ answer: OwnerAnswer) -> Bool {
        switch answer {
        case .connectionLost, .disconnected: return true
        case .response(let bytes):
            guard let envelope = envelope(bytes), envelope.kind == "Error" else { return false }
            return envelope.value["class"] as? String == "unauthorized"
                && envelope.value["next_action"] as? String == "authenticate"
        case .resultUnknown, .locked, .failed: return false
        }
    }

    /// The owner's bytes as the result's text, or a tool error that names
    /// any other answer, followed by `hint`.
    private static func result(_ answer: OwnerAnswer, hint: String = "") -> [String: Any] {
        guard case .response(let bytes) = answer else { return failure("the owner answered \(answer)" + hint) }
        return ["content": [["type": "text", "text": String(decoding: bytes, as: UTF8.self)]], "isError": false]
    }

    private static func failure(_ message: String) -> [String: Any] {
        ["content": [["type": "text", "text": message]], "isError": true]
    }

    /// The JSON `RequestV1` of `kind` with `value`.
    private static func request(_ kind: String, _ value: Any) -> Data {
        encoded(["kind": kind, "value": value])
    }

    /// The `kind` and `value` of the answer in `bytes`.
    private static func envelope(_ bytes: Data) -> (kind: String?, value: [String: Any])? {
        guard let envelope = (try? JSONSerialization.jsonObject(with: bytes)) as? [String: Any] else { return nil }
        return (envelope["kind"] as? String, envelope["value"] as? [String: Any] ?? [:])
    }

    private static func reply(_ id: Any, result: [String: Any]) -> Data {
        encoded(["jsonrpc": "2.0", "id": id, "result": result])
    }

    private static func reply(_ id: Any, error code: Int, _ message: String) -> Data {
        encoded(["jsonrpc": "2.0", "id": id, "error": ["code": code, "message": message]])
    }

    private static func encoded(_ object: Any) -> Data {
        (try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys, .withoutEscapingSlashes])) ?? Data()
    }
}

/// Why a call reached no owner.
private struct Unavailable: Error {
    let message: String
}
