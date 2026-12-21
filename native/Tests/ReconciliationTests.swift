#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: reconciling an account against its statement balances over the
// reconciliation journey the Rust test `cur_038_reconciliation_fixture`
// records, and a fake helper. These tests open no dataset.

/// The reconciliation journey's file.
private let journey = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../fixtures/native/v1/reconciliation-journey.json").standardized

/// A helper that approves every preview.
private struct Approves: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

@MainActor @Test func cur_038_reconciliation() async throws {
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: journey)) as? [NSDictionary])
    let link = try FixtureLink(contentsOf: journey)
    // Two claims and two decisions, which name no new record.
    #expect(link.commands.count == 4 && link.records.isEmpty)
    let read = ReadClient(link: link, clock: { link.instant ?? Date() })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approves(), newID: { commands.next() ?? UUID() })
    let model = ReconciliationModel(read: read, directory: directory, flow: flow)
    let today = try #require(link.end)
    await directory.load()
    let checking = try #require(directory.reading.value?.accounts.first { $0.displayName == "Synthetic checking" }?.id)
    await model.open(account: checking, effectiveEnd: today)
    #expect(model.claims.value?.map(\.status) == ["Partially supported"])
    let periods = ReconciliationModel.periodEnds(before: today)
    #expect(periods.prefix(2).map(\.text) == ["2026-11-30", "2026-10-31"])

    /// Approves the command this model previewed after request `count`,
    /// and answers the value of the one operation it sent: one `Preview`,
    /// one `Submit`, then the directory and the claims read again.
    func approved(_ kind: String, after count: Int) async throws -> NSDictionary {
        #expect(flow.state == .previewed)
        await flow.approve()
        #expect(await model.afterCommand())
        let sent = await link.requests.compactMap(object)
        #expect(sent[count...].map { $0["kind"] as? String } == ["Preview", "Submit", "Directory", "Query"])
        #expect(sent[count].value(forKeyPath: "value.operation.kind") as? String == kind)
        return try #require(sent[count].value(forKeyPath: "value.operation.value") as? NSDictionary)
    }
    /// Reconciles against the period's one statement balance, which reads
    /// `amount`: a Balance claim on checking through the period's end.
    func reconcile(_ period: CivilDate, amount: String) async throws -> StatementBalance {
        await model.loadStatements(through: period)
        let statement = try #require(model.statements.value?.first)
        #expect(model.statements.value?.count == 1 && statement.amount == amount && statement.asOf == period.text)
        let count = await link.requests.count
        await model.reconcile(statement)
        let claim = try await approved("EvaluateReconciliation", after: count)
        #expect(claim["kind"] as? String == "Balance")
        #expect(claim.value(forKeyPath: "scope.accounts") as? [String] == [checking.uuidString.lowercased()])
        #expect(claim.value(forKeyPath: "cutoffs.end") as? String == period.text && claim.value(forKeyPath: "cutoffs.start") is NSNull)
        #expect(claim["evidence"] as? [String] == [statement.id.uuidString.lowercased()])
        return statement
    }

    // The 1,000.00 USD statement for November: one `Preview` of a Balance
    // claim, then one `Submit`. The claim is Proposed and offers Confirm.
    _ = try await reconcile(periods[0], amount: "1000.00 USD")
    let proposed = try #require(model.opened)
    #expect(proposed.status == "Proposed" && proposed.canConfirm && proposed.differences.isEmpty)

    // Confirm names the claim's dependency digest, and the claim is then
    // confirmed for its scope.
    var count = await link.requests.count
    await model.confirm()
    let confirm = try await approved("ConfirmReconciliation", after: count)
    #expect(confirm["claim"] as? String == proposed.id.uuidString.lowercased())
    #expect(confirm["digest"] as? String == proposed.digest)
    #expect(model.opened?.status == "Confirmed for scope" && model.opened?.canConfirm == false)

    // The 1,020.00 USD statement for October differs from the journal by
    // 20.00 USD: Partially supported, with the difference and its reason,
    // Dispute and no Confirm.
    let october = try await reconcile(periods[1], amount: "1020.00 USD")
    let partial = try #require(model.opened)
    #expect(partial.status == "Partially supported" && partial.differences == ["20.00 USD"])
    #expect(partial.reasons == ["Unexplained residual"])
    #expect(!partial.canConfirm && partial.canDispute)
    count = await link.requests.count
    await model.confirm()
    await model.dispute(reason: "  ")
    #expect(await link.requests.count == count)

    // Dispute sends the owner's reason.
    let reason = "The October statement counts a deposit twice"
    await model.dispute(reason: reason)
    let dispute = try await approved("DisputeReconciliation", after: count)
    #expect(dispute["claim"] as? String == partial.id.uuidString.lowercased() && dispute["reason"] as? String == reason)
    #expect(model.opened?.status == "Disputed" && model.opened?.canDispute == false)
    #expect(model.opened?.notes == ["Dispute reason: " + reason])

    // The Claims list shows all three claims. The older October claim reads
    // as the last `QueryClaims` answer gives it.
    let list = try #require(model.claims.value)
    #expect(list.count == 3)
    let older = try #require(list.first { $0.id != proposed.id && $0.id != partial.id })
    model.open(older)
    #expect(model.opened?.status == "Superseded" && model.opened?.differences == ["20.00 USD"])
    let answer = try #require(pairs.last?.value(forKeyPath: "response.value.output.value.claims") as? [NSDictionary])
    let recorded = try #require(answer.first { $0.value(forKeyPath: "claim.id") as? String == older.id.uuidString.lowercased() })
    #expect(recorded["status"] as? String == "Superseded")
    #expect(recorded.value(forKeyPath: "claim.differences.coefficient") as? [String] == ["20"])
    let sent = await link.requests.compactMap(object)
    #expect(sent == pairs.compactMap { $0["request"] as? NSDictionary })

    // The dispute moved the head past the statements' basis, so reconciling
    // October again reads the position at the new head before it previews.
    // The journey holds no answer to that read, so nothing is previewed.
    let head = pairs.last { $0.value(forKeyPath: "response.kind") as? String == "Directory" }?
        .value(forKeyPath: "response.value.through_commit") as? String
    await model.reconcile(october)
    let again = await link.requests.compactMap(object).dropFirst(sent.count)
    #expect(again.map { $0.value(forKeyPath: "value.kind") as? String } == ["QueryPosition"])
    #expect(again.first?.value(forKeyPath: "value.value.basis.through_commit") as? String == head)
    #expect(model.statements.value == nil)
}
#endif
