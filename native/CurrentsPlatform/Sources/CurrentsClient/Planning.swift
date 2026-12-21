import CurrentsTransport
import Foundation
import Observation

/// Planning amounts as the owner types them: a base, and a low and a high
/// for a range. Empty low and high make the amounts nominal. Each is decimal
/// text with an optional leading minus, such as -1500.00.
public struct PlanningAmounts: Equatable, Sendable {
    public var base = "", low = "", high = ""

    public init(base: String = "", low: String = "", high: String = "") {
        (self.base, self.low, self.high) = (base, low, high)
    }

    /// The amounts a listed record names.
    init(_ wire: JSONValue) {
        let text = { (money: JSONValue) in
            money["coefficient"].text.flatMap { Int($0) }
                .flatMap { ExactDecimal(coefficient: $0, scale: money["scale"].integer ?? 0) }?.text ?? ""
        }
        let value = wire["value"]
        if wire["kind"].text == "Range" {
            (base, low, high) = (text(value["base"]), text(value["low"]), text(value["high"]))
        } else {
            base = text(value)
        }
    }

    /// Whether the text reads as amounts.
    var valid: Bool { json(UUID()) != nil }

    /// The amounts in `unit` as the engine writes them, or nil when a value
    /// is not decimal or only one of low and high is set.
    func json(_ unit: UUID) -> [String: Any]? {
        guard let base = ExactDecimal(signed: base) else { return nil }
        if low.isEmpty, high.isEmpty { return ["kind": "Nominal", "value": base.json(unit)] }
        guard let low = ExactDecimal(signed: low), let high = ExactDecimal(signed: high) else { return nil }
        return ["kind": "Range", "value": ["low": low.json(unit), "base": base.json(unit), "high": high.json(unit)]]
    }
}

/// One leg of a commitment as the owner edits it: its account and amounts.
/// A listed leg keeps its ID, and its settlement rule unless it shared the
/// commitment's rule and the owner changes that.
public struct PlanningLeg: Sendable {
    public var account: UUID?
    public var amounts = PlanningAmounts()
    let wire: JSONValue?

    public init() { wire = nil }

    init(_ wire: JSONValue) {
        (account, amounts, self.wire) = (wire["account_id"].text.flatMap(UUID.init(uuidString:)), PlanningAmounts(wire["amounts"]), wire)
    }
}

/// What a form's record names besides the owner's entries: the household
/// calendar, each account's unit and new record IDs.
struct PlanningContext {
    let calendar: JSONValue
    let unit: (UUID) -> UUID?
    let newID: () -> UUID

    /// The owner's provenance of a planning record.
    let provenance: [String: Any] = ["kind": "Planning", "authority": "Owner", "evidence": [Any](), "reason": "Owner plan"]

    /// A new record ID and its revision: version 1 of a new identity, or
    /// the version after `listed`'s, naming `listed`'s record as prior.
    func revision(_ listed: (id: UUID, revision: RevisionV1)?) -> (id: String, revision: [String: Any]) {
        let id = text(newID())
        guard let listed else { return (id, ["identity": id, "version": 1, "prior": NSNull()]) }
        let revision: [String: Any] = ["identity": text(listed.revision.identity), "version": listed.revision.version + 1, "prior": text(listed.id)]
        return (id, revision)
    }
}

/// A UUID as the engine writes it.
private func text(_ id: UUID) -> String { id.uuidString.lowercased() }

/// `text` as the engine writes a date, or null when it is empty or not a
/// date.
private func date(_ text: String) -> Any { CivilDate(text: text)?.text ?? NSNull() }

/// The commitment editor's form: the kind, the amounts, the legs, the due
/// date, the settlement rule, the recurrence, the start and the end. Dates
/// are `YYYY-MM-DD` text, and an empty end means none. A listed commitment
/// keeps its recurrence, because a new recurrence starts a new series.
@MainActor @Observable
public final class CommitmentForm {
    public static let kinds = ["Expense", "Income", "Transfer", "CardPurchase", "DebtPayment"]
    public static let settlements = ["SameDay", "NextWeekday", "PreviousWeekday"]
    public static let cadences = ["Once", "Daily", "Weekly", "Monthly", "Annual"]

    /// The commitment this form revises, or nil for a new one.
    public let listed: PlanningPageV1.Commitment?
    public var kind = "Expense"
    public var amounts = PlanningAmounts()
    public var legs = [PlanningLeg()]
    public var dueDate = ""
    public var start = ""
    public var end = ""
    public var settlement = "SameDay"
    /// The cadence, its interval and, for Monthly, the day of the month, or
    /// empty for the due date's.
    public var cadence = "Monthly"
    public var interval = "1"
    public var day = ""

    public init(editing listed: PlanningPageV1.Commitment? = nil) {
        self.listed = listed
        guard let wire = listed?.wire else { return }
        kind = wire["kind"].text ?? kind
        amounts = PlanningAmounts(wire["amounts"])
        legs = wire["legs"].items.map(PlanningLeg.init)
        (dueDate, start, end) = (wire["due_date"].text ?? "", wire["start"].text ?? "", wire["end"].text ?? "")
        settlement = wire["settlement"]["kind"].text ?? settlement
        let recurrence = wire["recurrence"]
        cadence = recurrence["kind"].text ?? cadence
        interval = recurrence["value"]["interval"].integer.map(String.init) ?? interval
        day = recurrence["value"]["day"]["value"].integer.map(String.init) ?? ""
    }

    /// What the form still needs before Save can preview, in words, or nil.
    public var missing: String? {
        if legs.isEmpty || legs.contains(where: { $0.account == nil }) { return "Choose an account for each leg." }
        if !amounts.valid || legs.contains(where: { !$0.amounts.valid }) {
            return "Enter each amount as a decimal, with both a low and a high for a range."
        }
        if CivilDate(text: dueDate) == nil || CivilDate(text: start) == nil || !(end.isEmpty || CivilDate(text: end) != nil) {
            return "Enter the due date and the start as YYYY-MM-DD, and the end too unless there is none."
        }
        if Int(interval) == nil || !(day.isEmpty || Int(day) != nil) { return "Enter the interval, and the day as a number or nothing." }
        return nil
    }

    /// The `SetCommitment` value, or nil while `missing` says why. Its
    /// amounts are in the first leg's unit. The context gives the record its
    /// ID, then each new leg its ID.
    func record(_ context: PlanningContext) -> [String: Any]? {
        guard missing == nil, let first = legs.first?.account, let unit = context.unit(first),
              let amounts = amounts.json(unit) else { return nil }
        var record = listed?.wire.json as? [String: Any]
            ?? ["series_generation": 1, "supersession": NSNull(), "payment": NSNull(), "exceptions": [Any]()]
        (record["id"], record["revision"]) = context.revision(listed.map { ($0.id, $0.revision) })
        let rule: [String: Any] = ["kind": settlement, "value": [String: Any]()]
        let old = listed?.wire["settlement"]
        let changed = settlement != old?["kind"].text
        if changed { record["settlement"] = rule }
        var legs: [Any] = []
        for leg in self.legs {
            guard let account = leg.account, let unit = context.unit(account), let amounts = leg.amounts.json(unit) else { return nil }
            var json = leg.wire?.json as? [String: Any] ?? ["id": text(context.newID()), "settlement": rule]
            (json["account_id"], json["amounts"]) = (text(account), amounts)
            // A listed leg that shared the old rule takes the new one.
            if changed, let wire = leg.wire, wire["settlement"] == old { json["settlement"] = rule }
            legs.append(json)
        }
        if listed == nil {
            let interval = Int(interval) ?? 1
            let value: [String: Any] = switch cadence {
            case "Once": [:]
            case "Monthly": ["interval": interval, "day": Int(day).map { ["kind": "Day", "value": $0] as Any } ?? NSNull()]
            case "Annual": ["interval": interval, "month": NSNull(), "day": NSNull()]
            default: ["interval": interval]
            }
            record["recurrence"] = ["kind": cadence, "value": value]
        }
        record["calendar_data"] = context.calendar.json
        (record["kind"], record["amounts"], record["legs"]) = (kind, amounts, legs)
        (record["due_date"], record["start"], record["end"]) = (date(dueDate), date(start), date(end))
        record["provenance"] = context.provenance
        return record
    }
}

/// The owner's commitments and the one editor that makes or revises one.
/// Save previews the editor's `SetCommitment`; once the owner previews it,
/// the editor closes, and `CommandFlow` and the approval sheet do the rest.
/// When the owner refuses it, the editor stays open and `stopped` says why.
/// A commitment names the dataset definition's household calendar.
@MainActor @Observable
public final class PlanningModel {
    /// Every page of the four planning listings, read at one basis.
    public private(set) var plan: Reading<PlanningPageV1> = .loading
    public private(set) var editor: CommitmentForm?
    /// Why the owner stopped the editor's last preview, until the next one.
    public private(set) var stopped: NotCurrent?

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private let newID: () -> UUID
    /// The household calendar the last read's definition names.
    @ObservationIgnored private var calendar: JSONValue?
    /// Where the last read's effective scope ends.
    @ObservationIgnored private var end: CivilDate?
    /// Whether a save this model started is open in the flow.
    @ObservationIgnored private var saving = false

    /// `newID` gives each record and each new leg its ID, as the form says.
    public init(read: ReadClient, directory: DirectoryModel, flow: CommandFlow, newID: @escaping () -> UUID = UUID.init) {
        (self.read, self.directory, self.flow, self.newID) = (read, directory, flow, newID)
    }

    /// The field the owner's refusal names, such as `end`, or nil.
    public var refusedField: String? {
        if case .refused(let refusal)? = stopped { refusal.field } else { nil }
    }

    /// Commitment `listed` in words: its kind, its base amount, its cadence,
    /// its start and its version.
    public func line(_ listed: PlanningPageV1.Commitment) -> String {
        let wire = listed.wire
        let cadence = wire["recurrence"]["kind"].text ?? ""
        return "\(wire["kind"].text ?? "") of \(words(wire["amounts"])), \(cadence) from \(wire["start"].text ?? ""), version \(listed.revision.version)"
    }

    /// Planning amounts in words: the base and its currency.
    private func words(_ amounts: JSONValue) -> String {
        let money = amounts["kind"].text == "Range" ? amounts["value"]["base"] : amounts["value"]
        let code = directory.reading.value?.units.first { text($0.unitID) == money["unit_id"].text }?.nativeCode ?? ""
        return "\(PlanningAmounts(amounts).base) \(code)"
    }

    /// Reads the dataset at the directory's head, with an effective scope
    /// that ends on `effectiveEnd`, and every page of the four planning
    /// listings at that basis.
    public func load(effectiveEnd: CivilDate) async {
        end = effectiveEnd
        if directory.reading.value == nil { await directory.load() }
        let dataset = await read.query(ReadQuery<DatasetV1>(kind: "QueryDataset", fields: [:]), effectiveEnd: effectiveEnd)
        guard let basis = dataset.basis, let definition = dataset.value else {
            plan = dataset.map { _ in PlanningPageV1(commitments: [], assumptions: [], scenarios: [], runs: [], nextCursor: nil) }
            return
        }
        calendar = definition.householdCalendar
        plan = await ForecastModel.plan(read, at: basis, effectiveEnd: effectiveEnd)
    }

    /// Opens `editor` in place of the open one.
    public func open(_ editor: CommitmentForm) {
        close()
        self.editor = editor
    }

    /// Previews the editor's record. It sends nothing while the form says
    /// something is missing, before a read, or while a save is open.
    public func save() async {
        guard !saving, let editor, let calendar, plan.value != nil else { return }
        let names = directory.reading.value
        let unit = { (account: UUID) -> UUID? in
            let code = names?.accounts.first { $0.id == account }?.components.first?.unitCode
            return names?.units.first { $0.nativeCode == code }?.unitID
        }
        let context = PlanningContext(calendar: calendar, unit: unit, newID: newID)
        guard let record = editor.record(context) else { return }
        let operation: [String: Any] = ["kind": "SetCommitment", "value": record]
        (saving, stopped) = (true, nil)
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
        switch flow.state {
        case .stopped(let reason): stopped = reason
        case .sending: break
        default: self.editor = nil
        }
        await afterCommand()
    }

    /// Closes the editor, and drops a preview the owner stopped.
    public func close() {
        if stopped != nil { flow.cancel() }
        (editor, stopped) = (nil, nil)
    }

    /// Once this model's save commits, reads the directory and the listings
    /// again at the new head and answers true. Once it ends without
    /// committing, it answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard saving else { return false }
        switch flow.state {
        case .committed:
            saving = false
            await directory.load()
            if let end { await load(effectiveEnd: end) }
            return true
        case .idle, .stopped, .notCommitted, .unapproved:
            saving = false
        default:
            break
        }
        return false
    }
}
