#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: register corrections over the organization journey the Rust test
// `cur_038_organization_fixture` records, and a fake helper. These tests open
// no dataset.

/// A helper that approves every preview.
private struct Approving: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

/// A UUID as the engine writes it.
private func text(_ id: UUID) -> String { id.uuidString.lowercased() }

@MainActor @Test func cur_038_organization() async throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/organization-journey.json").standardized
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let recorded = pairs.compactMap { $0["request"] as? NSDictionary }
    let link = try FixtureLink(contentsOf: url)
    #expect(link.commands.count == 5 && link.records.isEmpty)
    let read = ReadClient(link: link, clock: { Date(timeIntervalSince1970: 1_794_744_000) })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approving(), newID: { commands.next() ?? UUID() })
    let organization = OrganizationModel(directory: directory, flow: flow)
    let register = HistoryModel(read: read, directory: directory, today: CivilDate(year: 2026, month: 11, day: 15))
    await directory.load()
    await register.load()
    let names = try #require(directory.reading.value)
    let named = { (list: [DirectoryOrganization], name: String) in list.first { $0.text == name }?.id ?? UUID() }
    let (groceries, dining) = (named(names.categories, "Synthetic groceries"), named(names.categories, "Synthetic dining"))
    let (household, grocer) = (named(names.categories, "Synthetic household"), named(names.parties, "Synthetic grocer"))
    let row = { (leg: UUID) in register.reading.value?.dated.first { $0.id == leg }?.text ?? "" }
    let leg = { (amount: String) in register.reading.value?.dated.first { $0.text.contains(", \(amount) USD, ") }?.id ?? UUID() }
    let (bread, lamp, refund) = (leg("-30.00"), leg("-42.00"), leg("100.00"))
    // The requests sent so far, as the link holds them.
    let requested = { await link.requests }
    let values = { (request: NSDictionary) in request.value(forKeyPath: "value.operation.value.values") as? [NSDictionary] }

    // Setting a category on two selected legs sends one `Preview` naming
    // both. Selecting another leg while the preview waits leaves the
    // `Submit` body equal to the previewed one.
    organization.legs = register.legs([bread, lamp])
    await organization.set(.category, to: [groceries])
    #expect(flow.state == .previewed)
    organization.legs = register.legs([refund])
    await flow.approve()
    #expect(flow.state == .committed(8))
    var requests = await requested().compactMap(object)
    let (preview, submit) = (requests[requests.count - 2], requests[requests.count - 1])
    #expect([preview["kind"], submit["kind"]] as? [String] == ["Preview", "Submit"])
    #expect(submit.value(forKeyPath: "value.body") as? NSDictionary == preview["value"] as? NSDictionary)
    let previewed: [[String]] = values(preview)?.map { $0["legs"] as? [String] ?? [] } ?? []
    #expect(previewed == [[text(bread), text(lamp)]])
    #expect(await organization.afterCommand() && organization.canUndo)
    await register.load()
    #expect(row(bread).contains("Synthetic groceries") && row(lamp).contains("Synthetic groceries"))

    // Undo previews one change that gives the first leg its earlier
    // category and clears the second, which had none.
    await organization.undo()
    requests = await requested().compactMap(object)
    let definition: NSDictionary = ["kind": "Definition", "value": text(dining)]
    let set: NSDictionary = ["kind": "Set", "value": ["value": definition, "action": "Replace"] as NSDictionary]
    let clear: NSDictionary = ["kind": "Clear"]
    let restored: NSDictionary = ["field": "Category", "legs": [text(bread)], "change": set, "adopts": NSNull()]
    let cleared: NSDictionary = ["field": "Category", "legs": [text(lamp)], "change": clear, "adopts": NSNull()]
    #expect(values(requests[requests.count - 1]) == [restored, cleared])
    await flow.approve()
    #expect(flow.state == .committed(9))
    #expect(await organization.afterCommand() && !organization.canUndo)
    await register.load()
    #expect(row(bread).contains("Synthetic dining") && !row(lamp).contains("Synthetic groceries"))

    // A split row without a category sends nothing. Amounts that add up to
    // less or more than the 100.00 USD leg send nothing, keep the editor's
    // rows, and give both totals as the register writes amounts.
    organization.legs = register.legs([refund])
    organization.portions = [SplitPortion(category: groceries, text: "60.00"), SplitPortion(text: "40.00")]
    let before = await link.requests.count
    let incomplete = await organization.split()
    #expect(!incomplete && organization.refusal != nil)
    organization.portions[1] = SplitPortion(category: household, text: "30.00")
    let under = await organization.split()
    #expect(!under && organization.refusal == "The parts add up to 90.00 USD, but the leg is 100.00 USD.")
    organization.portions[1].text = "50.00"
    let over = await organization.split()
    #expect(!over && organization.refusal == "The parts add up to 110.00 USD, but the leg is 100.00 USD.")
    #expect(organization.portions.map(\.text) == ["60.00", "50.00"])
    #expect(await link.requests.count == before)
    // The journey also records the owner's refusal of the 60.00 and 30.00
    // split, which the app does not send, so its command ID goes unused.
    let skipped = commands.next()
    let unsent = text(try #require(skipped))

    // Splitting the 100.00 USD leg into 60.00 and 40.00 sends `Amounts`
    // with both portions.
    organization.portions[1].text = "40.00"
    let even = await organization.split()
    #expect(even)
    requests = await requested().compactMap(object)
    let usd = text(try #require(register.legs([refund]).first?.amount.known?.unitID))
    let portion = { (category: UUID, coefficient: String) -> NSDictionary in
        let amount: NSDictionary = ["coefficient": coefficient, "scale": 0, "unit_id": usd]
        return ["category": text(category), "amount": amount]
    }
    let amounts: NSDictionary = ["kind": "Amounts", "value": [portion(groceries, "60"), portion(household, "40")]]
    let split = values(requests[requests.count - 1])?.first?.value(forKeyPath: "change.value.value") as? NSDictionary
    #expect(split == amounts)
    await flow.approve()
    #expect(await organization.afterCommand())
    await register.load()
    #expect(row(refund).contains("Split"))
    // The selection then holds the values the commit left, which the next
    // change's inverse starts from.
    #expect(organization.legs.first?.values.category.owned == false)
    organization.reselect(from: register)
    #expect(organization.legs.map(\.leg) == [refund] && organization.legs.first?.values.category.owned == true)

    // The sheet shows the preview's party-change count and lists those
    // legs.
    organization.legs = register.legs([bread, lamp])
    await organization.set(.party, to: [grocer])
    let shown = try #require(flow.preview)
    #expect(shown.partyChangesCount == 2 && shown.partyChanges == [bread, lamp])
    let lines = shown.legLines { row($0) }
    #expect(lines == ["Party changes: 2", "  " + row(bread), "  " + row(lamp)])
    flow.cancel()
    let all = await requested().compactMap(object)
    #expect(all == recorded.filter { $0.value(forKeyPath: "value.command_id") as? String != unsent })
}
#endif
