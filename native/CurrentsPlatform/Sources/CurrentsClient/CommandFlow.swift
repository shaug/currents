import CurrentsTransport
import Foundation
import Observation

/// Where a command stands in a `CommandFlow`.
public enum CommandState: Equatable, Sendable {
    /// The flow holds no command.
    case idle
    /// A request is out; the flow starts nothing else until it answers.
    case sending
    /// The preview waits for the owner to approve it.
    case previewed
    /// The helper runs; the flow starts nothing else until it exits.
    case approving
    /// The command committed, at this commit.
    case committed(UInt64?)
    /// The owner admitted the command and has not finished it.
    case pending
    /// The command's answer was lost, so it may have committed.
    case outcomeUnknown
    /// The owner says the command did not commit.
    case notCommitted
    /// The owner's head moved past the preview.
    case stalePreview
    /// The helper ended without approving the preview.
    case unapproved(HelperOutcome)
    /// The owner refused the command or gave no answer, and nothing
    /// committed.
    case stopped(NotCurrent)
}

/// The app's one path to a durable change. It previews a command, has the
/// bundled helper approve that preview, and only then submits the same
/// body. It stores nothing on disk, so a new flow sends nothing until
/// `preview` is called.
@MainActor @Observable
public final class CommandFlow {
    public private(set) var state: CommandState = .idle
    /// The owner's preview of the command, until `cancel()` or the next
    /// preview.
    public private(set) var preview: PreviewV1?

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let link: any OwnerLink
    @ObservationIgnored private let launcher: any ApprovalLauncher
    /// The operation, and the dataset, command ID, body bytes and
    /// previewing session of the command that holds it.
    @ObservationIgnored private var operation: Data?
    @ObservationIgnored private var command: (dataset: UUID, id: UUID, body: Data)?
    @ObservationIgnored private var session: UUID?

    public init(read: ReadClient, link: any OwnerLink, launcher: any ApprovalLauncher) {
        (self.read, self.link, self.launcher) = (read, link, launcher)
    }

    /// Previews `operation`, a JSON `OperationV1`, as a new command at the
    /// directory's dataset and head. It reads the directory first when the
    /// read client has none. It does nothing while a request or the helper
    /// runs, or while the last command's outcome is open.
    public func preview(_ operation: Data) async {
        guard ![.sending, .approving, .pending, .outcomeUnknown].contains(state) else { return }
        state = .sending
        if await read.head == nil, case .notCurrent(let reason, _) = await read.directory() {
            return state = .stopped(reason)
        }
        await start(operation)
    }

    /// Runs the helper for the previewing session and the command. On
    /// `approved` it submits the previewed body unchanged; any other outcome
    /// ends the flow and sends nothing. It does nothing unless a preview
    /// waits, so a second press sends nothing.
    public func approve() async {
        guard state == .previewed, let session, let command else { return }
        state = .approving
        let outcome = await launcher.run(session: session, command: command.id)
        // `cancel()` or a new preview may have run while the helper did.
        guard state == .approving, self.command?.id == command.id else { return }
        guard outcome == .approved else { return state = .unapproved(outcome) }
        state = .sending
        let authorization = #"{"session":"\#(text(session))","capability":"","approval":"helper"}"#
        let submit = Data(#"{"kind":"Submit","value":{"body":"#.utf8) + command.body
            + Data(#","authorization":\#(authorization)}}"#.utf8)
        switch await link.send(submit).decoded(as: Never.self) {
        case .success(.result(let result)):
            settle(result)
        case .success(.error(let refusal)) where refusal.errorClass == .staleBasis:
            state = .stalePreview
        case .success(.error(let refusal)) where refusal.errorClass == .unauthorized && refusal.nextAction == .authenticate:
            // The preview must be made again on a new session and approved again.
            if let reason = await reconnect() { return state = .stopped(reason) }
            await send(command.body, renewed: true)
        case .success(.error(let refusal)) where refusal.errorClass != .resultUnknown:
            state = .stopped(NotCurrent(refusal))
        case .failure(let reason) where reason == .locked || reason == .offline(.disconnected):
            // The request never reached the engine.
            state = .stopped(reason)
        default:
            state = .outcomeUnknown
        }
    }

    /// Reconnects and asks the owner for the command's result under its ID
    /// and digest. Only `DefinitelyNotCommitted` frees the flow for a new
    /// preview.
    public func resolve() async {
        guard state == .outcomeUnknown || state == .pending, let command, let digest = preview?.digest else { return }
        state = .sending
        guard await reconnect() == nil else { return state = .outcomeUnknown }
        let lookup = ["dataset_id": text(command.dataset), "command_id": text(command.id), "digest": digest]
        let request = (try? JSONSerialization.data(withJSONObject: ["kind": "GetCommandResult", "value": lookup])) ?? Data()
        guard case .success(.result(let result)) = await link.send(request).decoded(as: Never.self) else {
            return state = .outcomeUnknown
        }
        settle(result)
    }

    /// Reads the directory again and previews the same operation as a new
    /// command at its head, which needs a new approval.
    public func refresh() async {
        guard state == .stalePreview, let operation else { return }
        state = .sending
        if case .notCurrent(let reason, _) = await read.directory() { return state = .stopped(reason) }
        await start(operation)
    }

    /// Drops the command and its preview and sends nothing. It does nothing
    /// while a request is out or the command's outcome is open.
    public func cancel() {
        guard ![.sending, .pending, .outcomeUnknown].contains(state) else { return }
        (state, preview, operation, command, session) = (.idle, nil, nil, nil, nil)
    }

    /// Builds `operation`'s command body under a new command ID at the read
    /// client's head and previews it.
    private func start(_ operation: Data) async {
        guard let head = await read.head else { return state = .stopped(.unreadable) }
        let id = UUID()
        let body = Data(#"{"protocol_version":1,"dataset_id":"\#(text(head.dataset))","command_id":"\#(text(id))","#.utf8)
            + Data(#""expected_head":"\#(head.commit)","operation":"#.utf8) + operation + Data("}".utf8)
        (self.operation, command, preview) = (operation, (head.dataset, id, body), nil)
        await send(body, renewed: false)
    }

    /// Sends `Preview` with `body` and holds the answer and the session that
    /// sent it. A refusal of class `unauthorized` with next action
    /// `authenticate` makes the flow connect and send once more, unless it
    /// just did.
    private func send(_ body: Data, renewed: Bool) async {
        state = .sending
        let request = Data(#"{"kind":"Preview","value":"#.utf8) + body + Data("}".utf8)
        switch await link.send(request).decoded(as: Never.self) {
        case .success(.preview(let preview)):
            guard let session = await link.session else { return state = .stopped(.offline(.connectionLost)) }
            (self.preview, self.session, state) = (preview, session, .previewed)
        case .success(.error(let refusal)) where refusal.errorClass == .staleBasis:
            state = .stalePreview
        case .success(.error(let refusal)) where !renewed && refusal.errorClass == .unauthorized && refusal.nextAction == .authenticate:
            if let reason = await reconnect() { return state = .stopped(reason) }
            await send(body, renewed: true)
        case .success(.error(let refusal)):
            state = .stopped(NotCurrent(refusal))
        case .success:
            state = .stopped(.unreadable)
        case .failure(let reason):
            state = .stopped(reason)
        }
    }

    /// Shows a command result's state.
    private func settle(_ result: CommandResultV1) {
        state = switch result.state {
        case .committed: .committed(result.commit)
        case .pending: .pending
        case .resultUnknown: .outcomeUnknown
        case .definitelyNotCommitted: .notCommitted
        }
    }

    /// Connects a new session, or answers why it could not.
    private func reconnect() async -> NotCurrent? {
        do {
            _ = try await link.connect()
            return nil
        } catch {
            return NotCurrent(connecting: error)
        }
    }

    /// A UUID as the engine writes it.
    private func text(_ id: UUID) -> String { id.uuidString.lowercased() }
}
