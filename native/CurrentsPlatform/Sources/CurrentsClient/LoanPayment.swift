import CurrentsTransport
import Foundation
import Observation

/// The Adopt as Loan Payment sheet's form for one imported row: the account
/// that paid, the loan, the principal and the interest, each known or
/// unknown, the interest's account, an optional fee and its account, and
/// the `UnresolvedEquity` account that takes the rest of a payment whose
/// principal or interest is unknown. Amounts are decimal text in the row's
/// currency, such as 1000 or 180.00.
@MainActor @Observable
public final class LoanPaymentForm {
    public let row: ImportedRow
    public var account: UUID?
    /// The loan's account.
    public var loan: UUID?
    public var principal = ""
    public var principalUnknown = false
    public var interest = ""
    public var interestUnknown = false
    public var interestAccount: UUID?
    /// The fee, or empty for none.
    public var fee = ""
    public var feeAccount: UUID?
    public var unresolvedAccount: UUID?
    /// Why the owner stopped the last preview, until the next one.
    public internal(set) var stopped: NotCurrent?

    init(row: ImportedRow) {
        self.row = row
    }

    /// What the form still needs before Record can preview, in words, or
    /// nil.
    public var missing: String? {
        if account == nil { return "Choose the account that paid." }
        if loan == nil { return "Choose the loan." }
        if !principalUnknown, ExactDecimal(text: principal) == nil { return "Enter the principal, or mark it unknown." }
        if !interestUnknown, ExactDecimal(text: interest) == nil { return "Enter the interest, or mark it unknown." }
        if interestAccount == nil { return "Choose the interest account." }
        if !fee.isEmpty, ExactDecimal(text: fee) == nil { return "Enter the fee as an amount, or leave it empty." }
        if !fee.isEmpty, feeAccount == nil { return "Choose the fee account." }
        if needsUnresolvedAccount { return "Choose the unresolved account that takes the unknown portion." }
        return nil
    }

    /// Whether a portion is unknown and no unresolved account is chosen.
    public var needsUnresolvedAccount: Bool { (principalUnknown || interestUnknown) && unresolvedAccount == nil }

    /// The `RecordLoanPayment` value of the row on the loan's `component`
    /// under `dataset`'s policies, or nil while `missing` says why. `newID`
    /// gives the payment, the event, the cash leg, a principal leg when the
    /// principal is known and not zero, the recognition, the lineage and
    /// each posting their IDs in that order. The postings are the payment on
    /// the paying account, each account's known portions that are not zero
    /// and, with a portion unknown, the rest on the unresolved account; the
    /// engine checks that they balance.
    func operation(component: UUID, dataset: DatasetV1, newID: @escaping () -> UUID) -> [String: Any]? {
        guard missing == nil, let account, let loan, let interestAccount,
              let payment = row.row.facet.amount.known, let paid = ExactDecimal(payment) else { return nil }
        let principal = principalUnknown ? nil : ExactDecimal(text: self.principal)
        let interest = interestUnknown ? nil : ExactDecimal(text: self.interest)
        let fee = ExactDecimal(text: self.fee)
        let unknown = principal == nil || interest == nil
        // The engine takes one posting per account, so portions on one
        // account post as their sum.
        var slots = [(account, paid)]
        for case (let on?, let amount?) in [(loan, principal), (interestAccount, interest), (feeAccount, fee)]
        where amount.coefficient != 0 {
            guard let index = slots.firstIndex(where: { $0.0 == on }) else {
                slots.append((on, amount))
                continue
            }
            guard let sum = slots[index].1 + amount else { return nil }
            slots[index].1 = sum
        }
        if unknown {
            let known = [principal, interest, fee].compactMap { $0 }
            guard let unresolvedAccount, let rest = known.reduce(Optional(paid), { total, part in total.flatMap { $0 + part } })?.negated else {
                return nil
            }
            slots.append((unresolvedAccount, rest))
        }
        let unit = payment.unitID
        let id = { newID().uuidString.lowercased() }
        let text = { (id: UUID) in id.uuidString.lowercased() }
        let day: [String: Any] = row.row.facet.temporal.mapValues { $0.map { $0 as Any } ?? NSNull() }
        let (observation, facet) = (text(row.row.observation), text(row.row.facet.lineageKey))
        let (record, event, cash) = (id(), id(), id())
        var legs = [cash]
        var principalLeg: [String: Any]?
        if let principal, principal.coefficient != 0 {
            legs.append(id())
            let leg: [String: Any] = [
                "id": legs[1], "event_id": event, "account_id": text(loan), "movement": principal.json(unit),
                "allocations": [Any](), "effective": day, "posting": day
            ]
            principalLeg = ["leg": leg, "sources": [Any]()]
        }
        let (recognition, lineage) = (id(), id())
        let postings = slots.map { on, amount -> [String: Any] in
            ["id": id(), "account_id": text(on), "amount": amount.json(unit), "effective": day, "posting": day]
        }
        let leg: [String: Any] = [
            "id": cash, "event_id": event, "account_id": text(account), "movement": paid.json(unit),
            "allocations": [["observation": observation, "facet": facet, "amount": paid.json(unit)]],
            "effective": day, "posting": day
        ]
        let source: [String: Any] = [
            "observation": observation, "parse_product": text(row.row.parseProduct), "facet": facet, "amount": paid.json(unit)
        ]
        let portion = { (amount: ExactDecimal?) -> [String: Any] in
            amount.map { ["state": "Known", "value": $0.json(unit)] } ?? ["state": "Unknown"]
        }
        let fees: [Any] = zip([fee].compactMap { $0 }, [feeAccount].compactMap { $0 }).map { amount, on in
            ["account": text(on), "amount": amount.json(unit)]
        }
        let terms: [String: Any] = [
            "recognition_id": recognition, "lineage": lineage, "postings": postings, "bookkeeping_date": day,
            "date_policy": ImportedRowsModel.json(dataset.dateConversionPolicy)
        ]
        let interpretation: [String: Any] = [
            "kind": "Interpretation", "authority": "Owner", "evidence": [observation], "reason": "Owner loan payment"
        ]
        return [
            "id": record, "loan": text(component), "event": ["id": event, "legs": legs],
            "cash": ["leg": leg, "sources": [source]], "principal_leg": principalLeg ?? NSNull(),
            "portions": [
                "principal": portion(principal), "interest": ["account": text(interestAccount), "amount": portion(interest)],
                "fees": fees
            ],
            "unresolved_account": unknown ? unresolvedAccount.map(text) ?? NSNull() : NSNull(), "terms": terms,
            "interpretation": interpretation, "governing_policy": ImportedRowsModel.json(dataset.datasetPolicy)
        ]
    }
}

/// An exact decimal as the engine writes an amount: a coefficient and a
/// scale with no trailing zeros after the point. Sums are exact, or nil
/// past `Int`'s range.
struct ExactDecimal: Equatable {
    let coefficient: Int
    let scale: Int

    init?(coefficient: Int, scale: Int) {
        guard (0 ... 18).contains(scale) else { return nil }
        var (coefficient, scale) = (coefficient, scale)
        while scale > 0, coefficient % 10 == 0 { (coefficient, scale) = (coefficient / 10, scale - 1) }
        (self.coefficient, self.scale) = (coefficient, scale)
    }

    /// The owner's `text`: digits with at most one point, and no sign.
    init?(text: String) {
        let parts = text.trimmingCharacters(in: .whitespaces).split(separator: ".", omittingEmptySubsequences: false)
        let digits = parts.joined()
        guard parts.count <= 2, !digits.isEmpty, digits.allSatisfy({ ("0" ... "9").contains($0) }),
              let coefficient = Int(digits) else { return nil }
        self.init(coefficient: coefficient, scale: parts.count == 2 ? parts[1].count : 0)
    }

    /// The owner's `text` with an optional leading minus.
    init?(signed text: String) {
        let text = text.trimmingCharacters(in: .whitespaces)
        guard text.hasPrefix("-") else {
            self.init(text: text)
            return
        }
        guard let negated = ExactDecimal(text: String(text.dropFirst()))?.negated else { return nil }
        self = negated
    }

    init?(_ amount: Amount) {
        guard let coefficient = Int(amount.coefficient) else { return nil }
        self.init(coefficient: coefficient, scale: amount.scale)
    }

    var negated: ExactDecimal? {
        let (negated, overflow) = 0.subtractingReportingOverflow(coefficient)
        return overflow ? nil : ExactDecimal(coefficient: negated, scale: scale)
    }

    static func + (left: ExactDecimal, right: ExactDecimal) -> ExactDecimal? {
        let scale = max(left.scale, right.scale)
        guard let a = left.coefficient(at: scale), let b = right.coefficient(at: scale) else { return nil }
        let (sum, overflow) = a.addingReportingOverflow(b)
        return overflow ? nil : ExactDecimal(coefficient: sum, scale: scale)
    }

    /// The decimal as the owner reads it, such as -600 or 15.5.
    var text: String {
        let digits = String(coefficient.magnitude)
        let padded = String(repeating: "0", count: max(0, scale + 1 - digits.count)) + digits
        let body = scale == 0 ? padded : "\(padded.dropLast(scale)).\(padded.suffix(scale))"
        return coefficient < 0 ? "-" + body : body
    }

    /// The amount in `unit` as the engine writes it.
    func json(_ unit: UUID) -> [String: Any] {
        ["coefficient": String(coefficient), "scale": scale, "unit_id": unit.uuidString.lowercased()]
    }

    /// The coefficient at the larger `scale`, or nil past `Int`'s range.
    private func coefficient(at scale: Int) -> Int? {
        var value = coefficient
        for _ in self.scale ..< scale {
            let (next, overflow) = value.multipliedReportingOverflow(by: 10)
            if overflow { return nil }
            value = next
        }
        return value
    }
}
