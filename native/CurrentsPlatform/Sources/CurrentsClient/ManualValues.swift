import CurrentsTransport
import Foundation
import Observation

/// One value in a manual account's Values list: the observation's ID, its
/// date, amount, method and the household's share, such as 1/2 or
/// "Unknown".
public struct ManualValue: Equatable, Sendable, Identifiable {
    public let id: UUID
    public let asOf: String
    public let amount: String
    public let method: String
    public let share: String

    /// The row's words, which the view shows and VoiceOver reads.
    public var text: String { "\(asOf), \(amount), \(method), share \(share)" }
}

/// A manual account's Values list and the form that records a value: its
/// amount in the account's currency, its date, its method and the
/// household's share, which has no default. Record previews one
/// `RecordManualPosition` through `CommandFlow`, and the approval sheet
/// does the rest. A correction names the listed value it replaces, so a
/// read at an earlier basis still lists the old value.
@MainActor @Observable
public final class ManualValuesModel {
    /// The current values of the account's component, in the engine's
    /// order.
    public private(set) var values: Reading<[ManualValue]> = .loading
    /// The component the list and the form are for.
    public private(set) var component: UUID?
    /// The amount as decimal text, such as 450000.00.
    public var amount = ""
    /// The date the value holds on, as YYYY-MM-DD.
    public var asOf = ""
    public var method = ""
    /// The share as the owner types it, such as 1, 0.5 or 1/2. It has no
    /// default; `shareUnknown` sends an unknown share instead.
    public var share = ""
    public var shareUnknown = false
    /// The listed value Record replaces, or nil for a new value.
    public private(set) var correcting: ManualValue?

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private let newID: () -> UUID
    /// Whether the flow's command is this model's.
    @ObservationIgnored private var open = false
    /// Where the last head read's effective scope ends.
    @ObservationIgnored private var end: CivilDate?

    /// `newID` gives each new observation its ID.
    public init(read: ReadClient, directory: DirectoryModel, flow: CommandFlow, newID: @escaping () -> UUID = UUID.init) {
        (self.read, self.directory, self.flow, self.newID) = (read, directory, flow, newID)
    }

    /// What the form still needs before Record can preview, in words, or
    /// nil.
    public var missing: String? {
        if component == nil { return "Choose an account." }
        if ExactDecimal(text: amount) == nil { return "Enter the value as an amount, such as 450000.00." }
        if CivilDate(text: asOf.trimmingCharacters(in: .whitespaces)) == nil { return "Enter the date as YYYY-MM-DD." }
        if method.trimmingCharacters(in: .whitespaces).isEmpty { return "Enter the method." }
        if !shareUnknown, AccountSetupModel.fraction(share) == nil { return "Choose a share from 0 to 1, or Unknown." }
        return nil
    }

    /// Reads `component`'s values at the directory's head, with an
    /// effective scope that ends on `effectiveEnd`. Choosing another
    /// component clears the form.
    public func load(component: UUID, effectiveEnd: CivilDate) async {
        if component != self.component { clear() }
        (self.component, end) = (component, effectiveEnd)
        await list(at: nil)
    }

    /// Reads the same component's values at `basis`, an earlier reading's
    /// basis, which lists each value as it stood then.
    public func load(at basis: ReadBasis) async {
        await list(at: basis)
    }

    /// Fills the form with `value`'s date, method and share, so that Record
    /// sends the owner's new amount as its correction.
    public func correct(_ value: ManualValue) {
        (correcting, amount, asOf, method) = (value, "", value.asOf, value.method)
        (share, shareUnknown) = value.share == "Unknown" ? ("", true) : (value.share, false)
    }

    /// Empties the form and drops the correction.
    public func clear() {
        (amount, asOf, method, share, shareUnknown, correcting) = ("", "", "", "", false, nil)
    }

    /// Previews `RecordManualPosition` of the form's value, naming the
    /// corrected value as the prior observation, or sends nothing while
    /// `missing` says why. It draws the new observation's ID.
    public func record() async {
        guard missing == nil, !open, let component,
              let unit = directory.reading.value?.accounts.lazy.flatMap(\.components).first(where: { $0.id == component })?.unitID,
              let value = ExactDecimal(text: amount), let date = CivilDate(text: asOf.trimmingCharacters(in: .whitespaces))
        else { return }
        let text = { (id: UUID) in id.uuidString.lowercased() }
        var ownership: [String: Any] = ["state": "Unknown"]
        if !shareUnknown, let fraction = AccountSetupModel.fraction(share) {
            let known = ["numerator": String(fraction.numerator), "denominator": String(fraction.denominator)]
            ownership = ["state": "Known", "value": known]
        }
        let request: [String: Any] = [
            "id": text(newID()), "prior_observation": correcting.map { text($0.id) } ?? NSNull(),
            "component": text(component), "amount": value.json(unit),
            "as_of": ["kind": "Date", "civil": date.text, "original_text": date.text], "method": method,
            "evidence": [Any](), "ownership_share": ownership
        ]
        open = true
        let operation: [String: Any] = ["kind": "RecordManualPosition", "value": request]
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
        await afterCommand()
    }

    /// Once this model's command commits, clears the form, reads the
    /// directory and the values again and answers true. Once the command
    /// ends without committing, it keeps the form and answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard open else { return false }
        switch flow.state {
        case .committed:
            open = false
            clear()
            await directory.load()
            await list(at: nil)
            return true
        case .idle, .stopped, .notCommitted, .unapproved:
            open = false
        default:
            break
        }
        return false
    }

    /// Reads every page of the component's values at `basis`, or at the
    /// directory's head when nil.
    private func list(at basis: ReadBasis?) async {
        guard let component else { return }
        let query = { (cursor: String?) in
            let dates: [String: any Sendable] = ["start": nil as String?, "end": nil as String?, "basis": "Effective"]
            let filter: [String: any Sendable] = [
                "listing": "ManualObservations", "accounts": [String](), "components": [component.uuidString.lowercased()],
                "parties": [String](), "categories": [String](), "tags": [String](), "dates": dates, "page_cursor": cursor as any Sendable
            ]
            return ReadQuery<HistoryResponseV1>(kind: "QueryHistory", fields: ["filter": filter])
        }
        var page: Reading<HistoryResponseV1>
        if let basis {
            page = await read.query(query(nil), at: basis)
        } else if let end {
            page = await read.query(query(nil), effectiveEnd: end)
        } else {
            return
        }
        var listed = page.value?.manualObservations ?? []
        while let basis = page.basis, let cursor = page.value?.nextCursor {
            page = await read.query(query(cursor), at: basis)
            listed += page.value?.manualObservations ?? []
        }
        let units = directory.reading.value?.units ?? []
        values = page.map { _ in
            listed.map { observation in
                let amount = units.first { $0.unitID == observation.amount.unitID }
                    .map { AmountText.render(observation.amount, unit: $0) }
                    ?? "\(observation.amount.coefficient) at scale \(observation.amount.scale)"
                return ManualValue(
                    id: observation.id, asOf: observation.asOf.text, amount: amount, method: observation.method,
                    share: observation.ownershipShare.known?.text ?? "Unknown"
                )
            }
        }
    }
}
