import CurrentsTransport
import Foundation
import Observation

/// One imported row that no record cites, as the list shows it: its source,
/// date, amount and reported fields. Its ID is its facet's.
public struct ImportedRow: Identifiable, Sendable {
    /// A reported field's name and text.
    public struct Field: Sendable {
        public let name: String
        public let text: String
    }

    public let row: UnadoptedRowV1
    public let source: String
    public let date: String
    /// The amount as `AmountText` writes it, or "Unknown amount".
    public let amount: String
    public let fields: [Field]

    public var id: UUID { row.facet.lineageKey }
    /// Whether the row offers Adopt: only a row whose amount is known does.
    public var adoptable: Bool { row.facet.amount.known != nil }

    /// `row`, its amount written in the unit `units` lists.
    init(_ row: UnadoptedRowV1, units: [DirectoryUnit]) {
        self.row = row
        source = row.source.source
        date = (row.facet.temporal["civil"] ?? row.facet.temporal["utc"]).flatMap { $0 } ?? "an unknown date"
        amount = row.facet.amount.known.map { amount in
            units.first { $0.unitID == amount.unitID }.map { AmountText.render(amount, unit: $0) }
                ?? "\(amount.coefficient) at scale \(amount.scale)"
        } ?? "Unknown amount"
        fields = row.reportedFields.map { Field(name: $0.name, text: $0.value.known ?? "Unknown") }
    }
}

/// The imported rows that no record cites. Adopt previews one
/// `AdoptActivity` that binds a row to an account and the account on the
/// other side, and Undo previews the `Withdraw` of the last adoption this
/// model committed. Adopt as Loan Payment opens a `LoanPaymentForm` for a
/// row, and Record previews its `RecordLoanPayment`, which Undo does not
/// withdraw. `CommandFlow` and the approval sheet do the rest.
@MainActor @Observable
public final class ImportedRowsModel {
    public private(set) var reading: Reading<[ImportedRow]> = .loading
    /// The recognition of the last adoption this model committed, which
    /// Undo withdraws, until Undo or a loan payment commits.
    public private(set) var undoable: UUID?
    /// The open Adopt as Loan Payment sheet's form, or nil.
    public private(set) var loanPayment: LoanPaymentForm?
    /// The command this model started and the flow has not ended: an
    /// adoption with its recognition, an Undo or a loan payment.
    private var open: Command?

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private let newID: () -> UUID
    /// The policies the last read named, which an adoption names.
    @ObservationIgnored private var dataset: DatasetV1?
    /// Where the last read's effective scope ends.
    @ObservationIgnored private var end: CivilDate?

    private enum Command { case adoption(UUID), undo, loanPayment }

    /// `newID` gives each adoption's adoption, leg, event, recognition,
    /// lineage and two postings their IDs in that order, each Undo its
    /// revision ID, and each loan payment the IDs `LoanPaymentForm` names.
    public init(read: ReadClient, directory: DirectoryModel, flow: CommandFlow, newID: @escaping () -> UUID = UUID.init) {
        (self.read, self.directory, self.flow, self.newID) = (read, directory, flow, newID)
    }

    /// Whether Undo can preview: an adoption this model committed waits, and
    /// no command of this model is open.
    public var canUndo: Bool { undoable != nil && open == nil }

    /// Reads the dataset's policies at the directory's head and every page
    /// of the unadopted rows at that basis, with an effective scope that ends
    /// on `effectiveEnd`.
    public func load(effectiveEnd: CivilDate) async {
        end = effectiveEnd
        if directory.reading.value == nil { await directory.load() }
        let policies = await read.query(ReadQuery<DatasetV1>(kind: "QueryDataset", fields: [:]), effectiveEnd: effectiveEnd)
        guard let basis = policies.basis, let dataset = policies.value else { return reading = policies.map { _ in [] } }
        var (rows, cursor): ([UnadoptedRowV1], String?) = ([], nil)
        var page: Reading<UnadoptedPageV1>
        repeat {
            let query = ReadQuery<UnadoptedPageV1>(kind: "QueryUnadopted", fields: ["page_cursor": cursor as any Sendable])
            page = await read.query(query, at: basis)
            rows += page.value?.rows ?? []
            cursor = page.value?.nextCursor
        } while cursor != nil
        self.dataset = dataset
        let units = directory.reading.value?.units ?? []
        reading = page.map { _ in rows.map { ImportedRow($0, units: units) } }
    }

    /// Previews `AdoptActivity` of `row` with status `Posted`: its amount on
    /// `account`, as the leg and the first posting, and the negated amount
    /// on `other`, on the row's date under the policies the last read named.
    /// It sends nothing for a row whose amount is unknown, before a read, or
    /// while this model's last command is open.
    public func adopt(_ row: ImportedRow, account: UUID, against other: UUID) async {
        guard open == nil, let amount = row.row.facet.amount.known, let dataset else { return }
        let ids = (0 ..< 7).map { _ in newID() }
        let (adoption, leg, event) = (text(ids[0]), text(ids[1]), text(ids[2]))
        let (value, negated) = (Self.json(amount), Self.json(amount, negated: true))
        let day: [String: Any] = row.row.facet.temporal.mapValues { $0.map { $0 as Any } ?? NSNull() }
        let (observation, facet) = (text(row.row.observation), text(row.row.facet.lineageKey))
        let posting = { (id: UUID, onto: UUID, amount: [String: Any]) -> [String: Any] in
            ["id": self.text(id), "account_id": self.text(onto), "amount": amount, "effective": day, "posting": day]
        }
        let adopted: [String: Any] = [
            "id": leg, "event_id": event, "account_id": text(account), "movement": value,
            "allocations": [["observation": observation, "facet": facet, "amount": value]], "effective": day, "posting": day
        ]
        let source: [String: Any] = [
            "observation": observation, "parse_product": text(row.row.parseProduct), "facet": facet, "amount": value
        ]
        let terms: [String: Any] = [
            "recognition_id": text(ids[3]), "lineage": text(ids[4]),
            "postings": [posting(ids[5], account, value), posting(ids[6], other, negated)],
            "bookkeeping_date": day, "date_policy": Self.json(dataset.dateConversionPolicy)
        ]
        let movement: [String: Any] = ["kind": "Movement", "value": ["prior_pending": NSNull(), "unresolved_account": NSNull()]]
        let request: [String: Any] = [
            "adoption_id": adoption, "event": ["id": event, "legs": [leg]], "legs": [["leg": adopted, "sources": [source]]],
            "status": ["kind": "Posted", "value": ["terms": terms, "kind": movement]],
            "interpretation": ["kind": "Interpretation", "authority": "Owner", "evidence": [observation], "reason": "Owner adoption"],
            "governing_policy": Self.json(dataset.datasetPolicy)
        ]
        await start(.adoption(ids[3]), ["kind": "AdoptActivity", "value": request])
    }

    /// Previews `CorrectRecognition` with change `Withdraw` of the last
    /// adoption this model committed, under a new revision ID, with no
    /// replacement and the reason "Undo adoption". It sends nothing unless
    /// `canUndo`.
    public func undo() async {
        guard canUndo, let undoable else { return }
        let correction: [String: Any] = [
            "active_recognition": text(undoable), "replacement": [Any](), "remapping": [Any](), "reason": "Undo adoption"
        ]
        let request: [String: Any] = ["revision": text(newID()), "correction": correction, "change": ["kind": "Withdraw"]]
        await start(.undo, ["kind": "CorrectRecognition", "value": request])
    }

    /// Opens the Adopt as Loan Payment sheet for `row`, unless its amount is
    /// unknown.
    public func payLoan(from row: ImportedRow) {
        if row.adoptable { loanPayment = LoanPaymentForm(row: row) }
    }

    /// Previews the open form's `RecordLoanPayment` on the loan's first
    /// component. It sends nothing while the form says something is
    /// missing, before a read, or while this model's last command is open.
    /// Once the owner previews it, the sheet closes; once the owner stops
    /// it, the sheet stays open and the form says why.
    public func recordLoanPayment() async {
        guard open == nil, let form = loanPayment, let dataset, let loan = form.loan,
              let component = directory.reading.value?.accounts.first(where: { $0.id == loan })?.components.first?.id,
              let operation = form.operation(component: component, dataset: dataset, newID: newID) else { return }
        form.stopped = nil
        await start(.loanPayment, ["kind": "RecordLoanPayment", "value": operation])
        switch flow.state {
        case .stopped(let reason): form.stopped = reason
        case .sending: break
        default: loanPayment = nil
        }
    }

    /// Closes the Adopt as Loan Payment sheet, and drops a preview the owner
    /// stopped.
    public func closeLoanPayment() {
        if loanPayment?.stopped != nil { flow.cancel() }
        loanPayment = nil
    }

    /// Once this model's command commits, keeps an adoption's recognition
    /// for Undo or clears it after Undo, reads the directory and the rows
    /// again at the new head and answers true. Once the command ends without
    /// committing, it answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard let command = open else { return false }
        switch flow.state {
        case .committed:
            open = nil
            if case .adoption(let recognition) = command { undoable = recognition } else { undoable = nil }
            await directory.load()
            if let end { await load(effectiveEnd: end) }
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

    /// `amount`, or its negation, as the engine writes it.
    private static func json(_ amount: Amount, negated: Bool = false) -> [String: Any] {
        let minus = amount.coefficient.hasPrefix("-")
        let coefficient = !negated ? amount.coefficient : minus ? String(amount.coefficient.dropFirst()) : "-" + amount.coefficient
        return ["coefficient": coefficient, "scale": amount.scale, "unit_id": amount.unitID.uuidString.lowercased()]
    }

    /// A policy reference as the engine writes it.
    static func json(_ policy: DatasetV1.PolicyReference) -> [String: Any] {
        ["identity": policy.identity.uuidString.lowercased(), "version": policy.version]
    }

    /// A UUID as the engine writes it.
    private func text(_ id: UUID) -> String { id.uuidString.lowercased() }
}
