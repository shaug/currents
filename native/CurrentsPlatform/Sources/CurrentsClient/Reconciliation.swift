import CurrentsTransport
import Foundation
import Observation

/// A posted balance an account's position selects at a period's end, which
/// the owner reconciles the account against.
public struct StatementBalance: Equatable, Identifiable, Sendable {
    /// The balance's observation.
    public let id: UUID
    public let amount: String
    public let asOf: String
}

/// One claim in words, as the Claims list and the claim's detail show it.
public struct ClaimRow: Equatable, Identifiable, Sendable {
    public let id: UUID
    /// "Proposed", "Partially supported", "Confirmed for scope", "Disputed"
    /// or "Superseded".
    public let status: String
    /// The claim's kind and the end of its interval, such as "Balance
    /// through 2026-11-30".
    public let title: String
    public let differences: [String]
    public let reasons: [String]
    /// The inputs that changed since the claim was recorded, and the
    /// owner's dispute reason, in words.
    public let notes: [String]
    /// The digest a confirmation or dispute names.
    public let digest: String
    /// Only a `Proposed` claim that still applies can be confirmed.
    public let canConfirm: Bool
    /// A `Proposed` or `PartiallySupported` claim can be disputed.
    public let canDispute: Bool

    /// The row in one sentence for the list and VoiceOver.
    public var text: String {
        var parts = [title, status]
        if !differences.isEmpty { parts.append("Difference: " + differences.joined(separator: ", ")) }
        parts += reasons.map { "Reason: " + $0 } + notes
        return parts.joined(separator: ". ")
    }

    init(_ read: ClaimReadV1, units: [DirectoryUnit]) {
        let claim = read.claim
        id = claim.id
        status = Self.words(read.status.rawValue)
        title = "\(claim.kind) through \(claim.cutoffs.end?.text ?? "an open end")"
        differences = claim.differences.map { Self.words($0, units) }
        reasons = claim.reasons.map { Self.words($0.name) }
        var notes = read.applicability.invalidations.map { "No longer applies: " + Self.words($0).lowercased() }
        if let disposition = read.disposition, disposition.disposition == "Disputed" {
            notes.append("Dispute reason: " + disposition.reason)
        }
        self.notes = notes
        digest = claim.dependencyDigest
        canConfirm = read.status == .proposed && read.applicability.invalidations.isEmpty
        canDispute = read.status == .proposed || read.status == .partiallySupported
    }

    /// `amount` as `AmountText` writes it in its unit.
    static func words(_ amount: Amount, _ units: [DirectoryUnit]) -> String {
        units.first { $0.unitID == amount.unitID }.map { AmountText.render(amount, unit: $0) } ?? "an amount in an unlisted unit"
    }

    /// An engine name such as `UnexplainedResidual` as "Unexplained residual".
    static func words(_ name: String) -> String {
        var text = ""
        for character in name {
            if character.isUppercase, !text.isEmpty { text += " " + character.lowercased() } else { text.append(character) }
        }
        return text
    }
}

/// One account's reconciliation: the owner picks a period and a statement
/// balance its position selects at the period's end, and Reconcile
/// previews `EvaluateReconciliation` of a Balance claim. The claim then
/// opens: Confirm previews `ConfirmReconciliation` of a `Proposed` claim and
/// Dispute previews `DisputeReconciliation` with the owner's reason.
/// `CommandFlow` and the approval sheet do the rest. The Claims list shows
/// every claim on the account as `QueryClaims` reads it.
@MainActor @Observable
public final class ReconciliationModel {
    public private(set) var account: UUID?
    public private(set) var claims: Reading<[ClaimRow]> = .loading
    /// The posted balances the account's position selects at `periodEnd`.
    public private(set) var statements: Reading<[StatementBalance]> = .loading
    public private(set) var periodEnd: CivilDate?
    /// The claim the detail shows.
    public private(set) var opened: ClaimRow?
    /// The command this model started and the flow has not ended.
    private var open: Command?

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    /// Where the claims read's effective scope ends.
    @ObservationIgnored private var end: CivilDate?

    private enum Command { case evaluate, decide }

    public init(read: ReadClient, directory: DirectoryModel, flow: CommandFlow) {
        (self.read, self.directory, self.flow) = (read, directory, flow)
    }

    /// The last day of each of the twelve months before `today`'s, newest
    /// first: the periods the owner picks from.
    public static func periodEnds(before today: CivilDate) -> [CivilDate] {
        (1 ... 12).map { back in
            let months = today.year * 12 + today.month - 1 - back
            let (year, month) = (months / 12, months % 12 + 1)
            let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
            return CivilDate(year: year, month: month, day: [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1])
        }
    }

    /// Opens `account` and reads its claims, with an effective scope that
    /// ends on `effectiveEnd`. It drops the last account's statements and
    /// opened claim.
    public func open(account: UUID, effectiveEnd: CivilDate) async {
        (self.account, end, statements, periodEnd, opened) = (account, effectiveEnd, .loading, nil, nil)
        await load()
    }

    /// Reads every page of the account's claims at the directory's head,
    /// and the opened claim again.
    public func load() async {
        guard let account, let end else { return }
        if directory.reading.value == nil { await directory.load() }
        let units = directory.reading.value?.units ?? []
        var (rows, cursor, basis): ([ClaimRow], String?, ReadBasis?) = ([], nil, nil)
        var page: Reading<ClaimsPageV1>
        repeat {
            let query = ReadQuery<ClaimsPageV1>(kind: "QueryClaims", fields: [
                "accounts": [account.uuidString.lowercased()], "page_cursor": cursor as any Sendable
            ])
            page = if let basis { await read.query(query, at: basis) } else { await read.query(query, effectiveEnd: end) }
            basis = page.basis
            rows += page.value?.claims.map { ClaimRow($0, units: units) } ?? []
            cursor = page.value?.nextCursor
        } while cursor != nil
        claims = page.map { _ in rows }
        opened = opened.flatMap { opened in rows.first { $0.id == opened.id } }
    }

    /// Reads the position of the account's components through `periodEnd`
    /// and lists the posted balances it selects there. An answer arriving
    /// after the owner picks another period or account is dropped.
    public func loadStatements(through periodEnd: CivilDate) async {
        guard let account, let components = directory.reading.value?.accounts.first(where: { $0.id == account })?.components
        else { return }
        (self.periodEnd, statements) = (periodEnd, .loading)
        let scope = components.map { $0.id.uuidString.lowercased() }
        let query = ReadQuery<PositionV1>(kind: "QueryPosition", fields: ["scope": ["accounts": [String](), "components": scope]])
        let units = directory.reading.value?.units ?? []
        let reading = await read.query(query, effectiveEnd: periodEnd).map { position in
            position.assertions.filter { $0.kind == "Posted" }.map {
                StatementBalance(id: $0.id, amount: ClaimRow.words($0.amount, units), asOf: $0.asOf.text)
            }
        }
        if self.account == account, self.periodEnd == periodEnd { statements = reading }
    }

    /// Opens `claim` in the detail.
    public func open(_ claim: ClaimRow) {
        opened = claim
    }

    /// Previews `EvaluateReconciliation` of a Balance claim on the account
    /// through the period's end against `statement`, at the basis the
    /// statements were read at. When a commit has moved the directory's head
    /// past that basis, it reads the statements again first, and sends
    /// nothing unless they still list `statement`. Once it commits, the new
    /// claim opens. It sends nothing while this model's last command is open.
    public func reconcile(_ statement: StatementBalance) async {
        guard open == nil, let account, let periodEnd else { return }
        if let head = await read.head?.commit, let basis = statements.basis, basis.throughCommit < head {
            await loadStatements(through: periodEnd)
        }
        guard self.account == account, self.periodEnd == periodEnd, let basis = statements.basis,
              statements.value?.contains(statement) == true else { return }
        let request: [String: Any] = [
            "kind": "Balance", "scope": ["accounts": [text(account)], "components": [String]()],
            "cutoffs": ["start": NSNull(), "end": periodEnd.text, "basis": "Effective"],
            "evidence": [text(statement.id)], "exclusions": [String](), "basis": basis.json
        ]
        await start(.evaluate, ["kind": "EvaluateReconciliation", "value": request])
    }

    /// Previews `ConfirmReconciliation` of the opened claim at its digest.
    /// It sends nothing unless the claim is `Proposed`.
    public func confirm() async {
        guard open == nil, let opened, opened.canConfirm else { return }
        await start(.decide, ["kind": "ConfirmReconciliation", "value": ["claim": text(opened.id), "digest": opened.digest]])
    }

    /// Previews `DisputeReconciliation` of the opened claim at its digest
    /// with `reason`. It sends nothing for an empty reason or a claim that
    /// cannot be disputed.
    public func dispute(reason: String) async {
        guard open == nil, let opened, opened.canDispute, !reason.trimmingCharacters(in: .whitespaces).isEmpty else { return }
        let request = ["claim": text(opened.id), "digest": opened.digest, "reason": reason]
        await start(.decide, ["kind": "DisputeReconciliation", "value": request])
    }

    /// Once this model's command commits, reads the directory and the
    /// claims again at the new head, opens the claim an evaluation wrote,
    /// and answers true. Once the command ends without committing, it
    /// answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard let command = open else { return false }
        switch flow.state {
        case .committed:
            open = nil
            let written = flow.preview?.effects.records ?? []
            await directory.load()
            await load()
            if command == .evaluate { opened = claims.value?.first { written.contains($0.id) } }
            return true
        case .idle, .stopped, .notCommitted, .unapproved:
            open = nil
        default:
            break
        }
        return false
    }

    /// Opens `command` and previews `operation` through the flow.
    private func start(_ command: Command, _ operation: [String: Any]) async {
        open = command
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
        await afterCommand()
    }

    /// A UUID as the engine writes it.
    private func text(_ id: UUID) -> String { id.uuidString.lowercased() }
}
