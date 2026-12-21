#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: making and editing commitments over the planning journey the
// Rust test `cur_038_planning_fixture` records, and a fake helper. These
// tests open no dataset.

/// The planning journey's file.
private let journey = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../fixtures/native/v1/planning-journey.json").standardized

/// A helper that approves every preview.
private struct Approves: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

@MainActor @Test func cur_038_planning() async throws {
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: journey)) as? [NSDictionary])
    let link = try FixtureLink(contentsOf: journey)
    // Three previews: the commitment and its leg, its raise and its refused
    // end.
    #expect(link.commands.count == 3 && link.records.count == 4)
    let read = ReadClient(link: link, clock: { link.instant ?? Date() })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator(), records = link.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approves(), newID: { commands.next() ?? UUID() })
    let model = PlanningModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    await directory.load()
    await model.load(effectiveEnd: try #require(link.end))
    let names = try #require(directory.reading.value)
    let checking = try #require(names.accounts.first { $0.displayName == "Synthetic checking" }?.id)
    let text = { (id: UUID) in id.uuidString.lowercased() }
    #expect(model.plan.value?.commitments.isEmpty == true)

    /// Saves `editor` and answers the operation of the `Preview` it sent.
    func save(_ editor: CommitmentForm) async throws -> NSDictionary {
        model.open(editor)
        await model.save()
        let sent = try #require(await link.requests.last.flatMap(object))
        #expect(sent["kind"] as? String == "Preview")
        return try #require(sent.value(forKeyPath: "value.operation") as? NSDictionary)
    }

    // A monthly 1,500.00 USD expense on checking, due on the 1st from
    // 1 January 2027: Save sends one `Preview` of `SetCommitment` whose
    // `calendar_data` is the definition's household calendar and closes the
    // editor, approval sends one `Submit`, and the Commitments list shows it.
    let new = CommitmentForm()
    (new.amounts.base, new.legs[0].account, new.legs[0].amounts.base) = ("1500.00", checking, "-1500.00")
    (new.dueDate, new.start, new.day) = ("2027-01-01", "2027-01-01", "1")
    let made = try await save(new)
    #expect(made["kind"] as? String == "SetCommitment")
    let calendar = pairs[1].value(forKeyPath: "response.value.output.value.definition.household_calendar") as? NSDictionary
    #expect(calendar != nil && made.value(forKeyPath: "value.calendar_data") as? NSDictionary == calendar)
    #expect(made.value(forKeyPath: "value.recurrence.value.day.value") as? Int == 1)
    #expect(flow.state == .previewed && model.editor == nil)
    await flow.approve()
    #expect(await model.afterCommand())
    let listed = try #require(model.plan.value?.commitments.first)
    #expect(model.line(listed) == "Expense of 1500 USD, Monthly from 2027-01-01, version 1")

    // Editing its amount to 1,550.00 sends a revision at version 2 that
    // names the listed revision as prior.
    let raise = CommitmentForm(editing: listed)
    #expect(raise.amounts.base == "1500" && raise.legs.map(\.account) == [checking] && raise.day == "1")
    (raise.amounts.base, raise.legs[0].amounts.base) = ("1550.00", "-1550.00")
    let raised = try await save(raise)
    #expect(raised.value(forKeyPath: "value.revision.identity") as? String == text(listed.revision.identity))
    #expect(raised.value(forKeyPath: "value.revision.version") as? Int == 2)
    #expect(raised.value(forKeyPath: "value.revision.prior") as? String == text(listed.id))
    #expect(raised.value(forKeyPath: "value.amounts.value.coefficient") as? String == "1550")
    await flow.approve()
    #expect(await model.afterCommand())
    let current = try #require(model.plan.value?.commitments.first)
    #expect(model.line(current) == "Expense of 1550 USD, Monthly from 2027-01-01, version 2")

    // The owner refuses an end before the start at `end`: the editor stays
    // open and marks End, and nothing is submitted. Cancel drops the
    // refused preview.
    let ended = CommitmentForm(editing: current)
    ended.end = "2026-12-31"
    _ = try await save(ended)
    #expect(model.refusedField == "end")
    #expect(model.editor === ended)
    model.close()
    #expect(model.editor == nil && flow.state == .idle)
    #expect(await link.requests.compactMap(object) == pairs.compactMap { $0["request"] as? NSDictionary })

    // A new settlement rule reaches the legs that shared the old one. The
    // journey holds no answer to this preview.
    let settled = CommitmentForm(editing: current)
    settled.settlement = "NextWeekday"
    let moved = try await save(settled)
    #expect(moved.value(forKeyPath: "value.settlement.kind") as? String == "NextWeekday")
    #expect(moved.value(forKeyPath: "value.legs.settlement.kind") as? [String] == ["NextWeekday"])
}
#endif
