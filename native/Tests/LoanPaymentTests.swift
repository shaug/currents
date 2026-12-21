#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: adopting imported rows as loan payments over the loan journey the
// Rust test `cur_038_loan_fixture` records, and a fake helper. These tests
// open no dataset.

/// The loan journey's file.
private let journey = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../fixtures/native/v1/loan-journey.json").standardized

/// A helper that approves every preview.
private struct Approves: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

@MainActor @Test func cur_038_loan_payment() async throws {
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: journey)) as? [NSDictionary])
    let link = try FixtureLink(contentsOf: journey)
    // Three payments: ten records for each of the first two and nine for the
    // refused one, which has no interest posting.
    #expect(link.commands.count == 3 && link.records.count == 29)
    let read = ReadClient(link: link, clock: { link.instant ?? Date() })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator(), records = link.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approves(), newID: { commands.next() ?? UUID() })
    let model = ImportedRowsModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    let positions = PositionModel(read: read, directory: directory)
    let end = try #require(link.end)
    await directory.load()
    await model.load(effectiveEnd: end)
    let names = try #require(directory.reading.value)
    func id(_ name: String) throws -> UUID { try #require(names.accounts.first { $0.displayName == name }?.id) }
    let (checking, loan, unresolved) = (try id("Synthetic checking"), try id("Synthetic loan"), try id("Synthetic unresolved"))
    let (interest, fees) = (try id("Synthetic interest"), try id("Synthetic loan fees"))
    let usd = try #require(names.units.first { $0.nativeCode == "USD" })
    #expect(model.reading.value?.map(\.amount) == ["-1200.00 USD", "-1200.00 USD", "-1200.00 USD"])

    /// Opens the sheet for the list's first row and fills it with a fee of
    /// 20.00 and `interest`, or an unknown interest.
    func fill(principal: String, interest amount: String?) throws -> LoanPaymentForm {
        model.payLoan(from: try #require(model.reading.value?.first))
        let form = try #require(model.loanPayment)
        (form.account, form.loan, form.interestAccount, form.feeAccount) = (checking, loan, interest, fees)
        (form.principal, form.fee) = (principal, "20.00")
        if let amount { form.interest = amount } else { form.interestUnknown = true }
        return form
    }
    /// The loan's row in the positions, read again.
    func loanPosition() async throws -> String {
        await positions.load(effectiveEnd: end)
        let component = try #require(names.accounts.first { $0.id == loan }?.components.first?.id)
        return try #require(positions.reading.value?.first { $0.component == component }?.text)
    }

    // Principal 1,000.00, interest 180.00 and fee 20.00: Record sends one
    // `Preview` of `RecordLoanPayment` with those portions and closes the
    // sheet, and approval sends one `Submit`.
    let known = try fill(principal: "1000.00", interest: "180.00")
    #expect(known.missing == nil)
    await model.recordLoanPayment()
    #expect(flow.state == .previewed && model.loanPayment == nil)
    await flow.approve()
    #expect(await model.afterCommand())
    #expect(try await loanPosition().contains("Movements: 1, net 1000.00 USD"))
    var sent = await link.requests.compactMap(object)
    #expect(sent.map { $0["kind"] as? String } == ["Directory", "Query", "Query", "Preview", "Submit", "Directory", "Query", "Query", "Query"])
    let paid = try #require(sent[3].value(forKeyPath: "value.operation") as? NSDictionary)
    #expect(paid["kind"] as? String == "RecordLoanPayment")
    #expect(paid.value(forKeyPath: "value.portions.principal.value.coefficient") as? String == "1000")
    #expect(paid.value(forKeyPath: "value.portions.interest.amount.value.coefficient") as? String == "180")
    #expect(paid.value(forKeyPath: "value.portions.fees.amount.coefficient") as? [String] == ["20"])

    // With the interest unknown, the sheet asks for an unresolved account
    // and Record sends nothing until the owner picks "Synthetic unresolved".
    let count = await link.requests.count
    let partial = try fill(principal: "1000.00", interest: nil)
    #expect(partial.needsUnresolvedAccount)
    #expect(partial.missing == "Choose the unresolved account that takes the unknown portion.")
    await model.recordLoanPayment()
    #expect(await link.requests.count == count && model.loanPayment === partial)
    partial.unresolvedAccount = unresolved
    await model.recordLoanPayment()
    // The preview's amounts include 180.00 USD on "Synthetic unresolved".
    let effects = try #require(flow.preview?.effects)
    let rest = zip(effects.accounts, effects.amounts).first { $0.0 == unresolved }?.1
    #expect(rest.map { AmountText.render($0, unit: usd) } == "180.00 USD")
    await flow.approve()
    #expect(await model.afterCommand())
    // The loan has moved by 1,000.00 USD more, not 1,180.00.
    #expect(try await loanPosition().contains("Movements: 2, net 2000.00 USD"))
    sent = await link.requests.compactMap(object)
    #expect(sent[count + 1]["kind"] as? String == "Submit")
    let part = try #require(sent[count].value(forKeyPath: "value.operation.value") as? NSDictionary)
    #expect(part.value(forKeyPath: "portions.interest.amount.state") as? String == "Unknown")
    #expect(part["unresolved_account"] as? String == unresolved.uuidString.lowercased())

    // Principal 1,200.00, interest 0.00 and fee 20.00 overpay the row. The
    // owner refuses `unresolved_account`; the sheet stays open and says
    // why, and nothing is submitted. Closing it drops the refused preview.
    let over = try fill(principal: "1200.00", interest: "0.00")
    await model.recordLoanPayment()
    guard case .refused(let refusal)? = over.stopped else {
        Issue.record("the preview was not refused: \(flow.state)")
        return
    }
    #expect(refusal.field == "unresolved_account")
    #expect(model.loanPayment === over)
    #expect(await link.requests.compactMap(object) == pairs.compactMap { $0["request"] as? NSDictionary })
    model.closeLoanPayment()
    #expect(model.loanPayment == nil && flow.state == .idle)

    // Interest and a fee on one account post as one sum there. The journey
    // holds no answer to this preview.
    let shared = try fill(principal: "1000.00", interest: "180.00")
    shared.feeAccount = interest
    await model.recordLoanPayment()
    let preview = try #require(await link.requests.last.flatMap(object))
    let postings = try #require(preview.value(forKeyPath: "value.operation.value.terms.postings") as? [NSDictionary])
    let charged = postings.filter { $0["account_id"] as? String == interest.uuidString.lowercased() }
    #expect(charged.map { $0.value(forKeyPath: "amount.coefficient") as? String } == ["200"])
    #expect(postings.count == 3)
}
#endif
