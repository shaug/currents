#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: making and editing commitments, forecast assumptions and
// scenarios over the planning journey the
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
    // Seven previews: the commitment and its leg, its raise, its refused
    // end, the assumption, the scenario, the assumption's raise and the
    // refused overlapping assumption.
    #expect(link.commands.count == 7 && link.records.count == 8)
    let read = ReadClient(link: link, clock: { link.instant ?? Date() })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator(), records = link.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approves(), newID: { commands.next() ?? UUID() })
    let model = PlanningModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    await directory.load()
    await model.load(effectiveEnd: try #require(link.end))
    let names = try #require(directory.reading.value)
    let checking = try #require(names.accounts.first { $0.displayName == "Synthetic checking" }?.id)
    let groceries = try #require(names.categories.first { $0.text == "Synthetic groceries" }?.id)
    let usd = try #require(names.units.first { $0.nativeCode == "USD" })
    let text = { (id: UUID) in id.uuidString.lowercased() }
    #expect(model.plan.value?.commitments.isEmpty == true)

    /// Saves `editor` and answers the operation of the `Preview` it sent.
    func save(_ editor: PlanningEditor) async throws -> NSDictionary {
        model.open(editor)
        await model.save()
        let sent = try #require(await link.requests.last.flatMap(object))
        #expect(sent["kind"] as? String == "Preview")
        return try #require(sent.value(forKeyPath: "value.operation") as? NSDictionary)
    }

    // A monthly 1,500.00 USD expense on checking, due on the 1st from
    // 1 January 2027: Save sends one `Preview` of `SetCommitment` whose
    // `calendar_data` is the definition's household calendar and closes the
    // editor, approval sends one `Submit`, and the Commitments list shows it
    // with its amount as `AmountText` writes it.
    let new = CommitmentForm()
    (new.amounts.base, new.legs[0].account, new.legs[0].amounts.base) = ("1500.00", checking, "-1500.00")
    (new.dueDate, new.start, new.day) = ("2027-01-01", "2027-01-01", "1")
    let made = try await save(.commitment(new))
    #expect(made["kind"] as? String == "SetCommitment")
    let calendar = pairs[1].value(forKeyPath: "response.value.output.value.definition.household_calendar") as? NSDictionary
    #expect(calendar != nil && made.value(forKeyPath: "value.calendar_data") as? NSDictionary == calendar)
    #expect(made.value(forKeyPath: "value.recurrence.value.day.value") as? Int == 1)
    #expect(flow.state == .previewed && model.editor == nil)
    await flow.approve()
    #expect(await model.afterCommand())
    let listed = try #require(model.plan.value?.commitments.first)
    #expect(model.line(listed) == "Expense of \(AmountText.render(listed.amount, unit: usd)), Monthly from 2027-01-01, version 1")
    #expect(model.line(listed) == "Expense of 1500.00 USD, Monthly from 2027-01-01, version 1")

    // Editing its amount to 1,550.00 sends a revision at version 2 that
    // names the listed revision as prior.
    let raise = CommitmentForm(editing: listed)
    #expect(raise.amounts.base == "1500" && raise.legs.map(\.account) == [checking] && raise.day == "1")
    (raise.amounts.base, raise.legs[0].amounts.base) = ("1550.00", "-1550.00")
    let raised = try await save(.commitment(raise))
    #expect(raised.value(forKeyPath: "value.revision.identity") as? String == text(listed.revision.identity))
    #expect(raised.value(forKeyPath: "value.revision.version") as? Int == 2)
    #expect(raised.value(forKeyPath: "value.revision.prior") as? String == text(listed.id))
    #expect(raised.value(forKeyPath: "value.amounts.value.coefficient") as? String == "1550")
    await flow.approve()
    #expect(await model.afterCommand())
    let current = try #require(model.plan.value?.commitments.first)
    #expect(model.line(current) == "Expense of 1550.00 USD, Monthly from 2027-01-01, version 2")

    // The owner refuses an end before the start at `end`: the editor stays
    // open and marks End, and nothing is submitted. Cancel drops the
    // refused preview.
    let ended = CommitmentForm(editing: current)
    ended.end = "2026-12-31"
    _ = try await save(.commitment(ended))
    #expect(model.refusedField == "end")
    if case .commitment(let open)? = model.editor { #expect(open === ended) } else { Issue.record("the editor closed") }
    model.close()
    #expect(model.editor == nil && flow.state == .idle)

    // Spending of 600.00 USD a month on checking for groceries from
    // 1 January sends one `Preview` of `SetForecastAssumption` with those
    // values, then one `Submit`, and the Assumptions list shows it.
    let spending = AssumptionForm()
    (spending.account, spending.category, spending.start, spending.amounts.base) = (checking, groceries, "2027-01-01", "-600.00")
    let assumed = try await save(.assumption(spending))
    #expect(assumed["kind"] as? String == "SetForecastAssumption")
    #expect(assumed.value(forKeyPath: "value.account") as? String == text(checking))
    #expect(assumed.value(forKeyPath: "value.category") as? String == text(groceries))
    #expect(assumed.value(forKeyPath: "value.amounts.kind") as? String == "Nominal")
    #expect(assumed.value(forKeyPath: "value.amounts.value.coefficient") as? String == "-600")
    #expect(assumed.value(forKeyPath: "value.amounts.value.unit_id") as? String == text(usd.unitID))
    #expect(assumed.value(forKeyPath: "value.dates.start") as? String == "2027-01-01")
    #expect(assumed.value(forKeyPath: "value.dates.end") is NSNull)
    #expect(flow.state == .previewed && model.editor == nil)
    await flow.approve()
    #expect(await model.afterCommand())
    let assumption = try #require(model.plan.value?.assumptions.first)
    let spent = "Synthetic checking, Synthetic groceries: -600.00 USD a month"
    #expect(model.line(assumption) == "\(spent) from 2027-01-01, version 1")

    // A scenario of the commitment and the assumption sends `SetScenario`
    // naming both at the listings' basis, and the Scenarios list shows it.
    let both = ScenarioForm()
    (both.commitments, both.assumptions) = ([current.revision.identity], [assumption.revision.identity])
    let planned = try await save(.scenario(both))
    #expect(planned["kind"] as? String == "SetScenario")
    #expect(planned.value(forKeyPath: "value.commitments") as? [String] == [text(current.revision.identity)])
    #expect(planned.value(forKeyPath: "value.assumptions") as? [String] == [text(assumption.revision.identity)])
    await flow.approve()
    #expect(await model.afterCommand())
    let scenario = try #require(model.plan.value?.scenarios.first)
    #expect(scenario.commitments == [current.revision.identity] && scenario.assumptions == [assumption.revision.identity])
    #expect(model.line(scenario) == "Scenario of Expense of 1550.00 USD; \(spent), version 1")

    // Editing the assumption's amount to 650.00 sends a revision at version
    // 2 that names the listed revision as prior.
    let more = AssumptionForm(editing: assumption)
    #expect(more.account == checking && more.category == groceries && more.start == "2027-01-01" && more.amounts.base == "-600")
    more.amounts.base = "-650.00"
    let raisedSpending = try await save(.assumption(more))
    #expect(raisedSpending.value(forKeyPath: "value.revision.identity") as? String == text(assumption.revision.identity))
    #expect(raisedSpending.value(forKeyPath: "value.revision.version") as? Int == 2)
    #expect(raisedSpending.value(forKeyPath: "value.revision.prior") as? String == text(assumption.id))
    #expect(raisedSpending.value(forKeyPath: "value.amounts.value.coefficient") as? String == "-650")
    await flow.approve()
    #expect(await model.afterCommand())
    let revised = try #require(model.plan.value?.assumptions.first)
    #expect(model.line(revised) == "Synthetic checking, Synthetic groceries: -650.00 USD a month from 2027-01-01, version 2")

    // Another groceries assumption on checking from 1 February overlaps it:
    // the owner refuses at `dates`, the editor stays open and marks the
    // dates, and nothing is submitted.
    let overlapping = AssumptionForm()
    (overlapping.account, overlapping.category, overlapping.start, overlapping.amounts.base) = (checking, groceries, "2027-02-01", "-650.00")
    _ = try await save(.assumption(overlapping))
    #expect(model.refusedField == "dates")
    if case .assumption(let open)? = model.editor { #expect(open === overlapping) } else { Issue.record("the editor closed") }
    model.close()
    #expect(model.editor == nil && flow.state == .idle)
    #expect(await link.requests.compactMap(object) == pairs.compactMap { $0["request"] as? NSDictionary })

    // A new settlement rule reaches the legs that shared the old one. The
    // journey holds no answer to this preview.
    let settled = CommitmentForm(editing: current)
    settled.settlement = "NextWeekday"
    let moved = try await save(.commitment(settled))
    #expect(moved.value(forKeyPath: "value.settlement.kind") as? String == "NextWeekday")
    #expect(moved.value(forKeyPath: "value.legs.settlement.kind") as? [String] == ["NextWeekday"])
}
#endif
