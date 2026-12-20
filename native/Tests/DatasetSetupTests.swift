#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: a new dataset's setup and an added currency over the setup
// journey the Rust test `cur_038_setup_fixture` records, and a fake helper.
// These tests open no dataset.

/// `fixtures/native/v1/setup-journey.json` and each pair's parsed request.
private func setupJourney() throws -> (URL, [NSDictionary]) {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/setup-journey.json").standardized
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    return (url, pairs.compactMap { $0["request"] as? NSDictionary })
}

/// A helper that answers `outcome`.
private struct Helper: ApprovalLauncher {
    let outcome: HelperOutcome

    func run(session: UUID, command: UUID) async -> HelperOutcome { outcome }
}

/// The window's models over `link` and a helper that answers `outcome`, on
/// a Mac in Chicago whose locale currency is USD. The flow draws `commands`
/// and the setup draws `records`, as the Debug app draws the fixture's.
@MainActor private func window(
    _ link: FixtureLink, _ outcome: HelperOutcome, commands: [UUID], records: [UUID]
) -> (DirectoryModel, CommandFlow, DatasetSetupModel) {
    let read = ReadClient(link: link)
    let directory = DirectoryModel(read: read)
    var commands = commands.makeIterator(), records = records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Helper(outcome: outcome), newID: { commands.next() ?? UUID() })
    let setup = DatasetSetupModel(
        directory: directory, flow: flow, timezone: "America/Chicago", currency: "USD", newID: { records.next() ?? UUID() }
    )
    return (directory, flow, setup)
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

/// Chooses USD and EUR, reporting in USD, in `timezone`.
@MainActor private func choose(_ setup: DatasetSetupModel, timezone: String) {
    setup.timezone = timezone
    setup.choose("USD", true)
    setup.choose("EUR", true)
    setup.report("USD")
}

@MainActor @Test func cur_038_setup() async throws {
    let (url, requests) = try setupJourney()
    let link = try FixtureLink(contentsOf: url)
    // The setup's and GBP's IDs come first, the refused setup's last.
    #expect(link.commands.count == 3 && link.records.count == 12)
    let (directory, flow, setup) = window(link, .approved, commands: link.commands, records: link.records)
    await directory.load()
    // The directory lists no currency unit, so the window shows the setup
    // in place of the accounts.
    #expect(setup.needed)

    // The setup starts in the Mac's zone with its locale currency chosen,
    // and the search narrows the currency list.
    #expect(setup.timezone == "America/Chicago" && setup.currencies == ["USD"] && setup.reporting == "USD")
    #expect(setup.offered == Locale.commonISOCurrencyCodes.sorted())
    setup.search = "EUR"
    #expect(setup.offered == ["EUR"])

    // The reporting currency picker offers only the chosen currencies.
    choose(setup, timezone: "America/New_York")
    #expect(setup.currencies == ["EUR", "USD"] && setup.reporting == "USD")
    setup.report("GBP")
    #expect(setup.reporting == "USD")
    setup.choose("USD", false)
    #expect(setup.currencies == ["EUR"] && setup.reporting == nil)
    choose(setup, timezone: "America/New_York")

    // Set Up sends one `Preview` and, once the helper approves, one
    // `Submit`. Until the `Submit` commits, the accounts stay hidden; then
    // the directory reads again and the setup is gone.
    await setup.setUp()
    #expect(flow.state == .previewed && setup.needed)
    await flow.approve()
    #expect(flow.state == .committed(1) && setup.needed)
    await setup.afterCommand()
    #expect(!setup.needed && setup.failure == nil)
    let sent = await link.requests.compactMap(object)
    #expect(sent == Array(requests[0 ... 3]))
    #expect(sent.map { $0["kind"] as? String } == ["Directory", "Preview", "Submit", "Directory"])
    let define = try #require(sent[1].value(forKeyPath: "value.operation") as? NSDictionary)
    #expect(define["kind"] as? String == "DefineDataset")
    #expect(define.value(forKeyPath: "value.household_timezone") as? String == "America/New_York")
    let currencies = try #require(define.value(forKeyPath: "value.currencies") as? [NSDictionary])
    #expect(currencies.map { $0["native_code"] as? String } == ["EUR", "USD"])
    #expect(currencies.allSatisfy { $0["exponent"] as? Int == 2 && $0["kind"] as? String == "Currency" })
    #expect(define.value(forKeyPath: "value.reporting_currency") as? String == currencies[1]["id"] as? String)

    // Add Currency with GBP sends one `Preview` and one `Submit`, and the
    // directory then lists GBP.
    await setup.addCurrency("GBP")
    #expect(flow.state == .previewed)
    await flow.approve()
    await setup.afterCommand()
    #expect(flow.state == .committed(2))
    #expect(setup.declared.contains("GBP") && !setup.needed)
    let added = await link.requests.compactMap(object)
    #expect(added[4...] == requests[4 ... 6])
    #expect(added[4].value(forKeyPath: "value.operation.kind") as? String == "DeclareCurrency")
    #expect(added[4].value(forKeyPath: "value.operation.value.unit.native_code") as? String == "GBP")

    // The owner refuses a timezone it does not know: the setup stays, the
    // accounts stay hidden, nothing is submitted, and the timezone's
    // accessibility value names the refusal.
    let refusing = try FixtureLink(contentsOf: url)
    let (emptyDirectory, _, refused) = window(
        refusing, .approved, commands: Array(refusing.commands.suffix(1)), records: Array(refusing.records.suffix(5))
    )
    await emptyDirectory.load()
    choose(refused, timezone: "Synthetic/Nowhere")
    await refused.setUp()
    guard case .stopped(.refused(let refusal)) = refused.failure else {
        Issue.record("the owner refused nothing")
        return
    }
    #expect(refusal.field == "household_timezone" && refused.needed)
    #expect(refused.timezoneValue == "Synthetic/Nowhere. The owner refused this timezone.")
    #expect(await refusing.requests.compactMap(object) == [requests[0], requests[7]])

    // A helper that declines keeps the setup and where it stopped, and
    // sends no `Submit`.
    let declining = try FixtureLink(contentsOf: url)
    let (declinedDirectory, declinedFlow, declined) = window(
        declining, .declined, commands: declining.commands, records: declining.records
    )
    await declinedDirectory.load()
    choose(declined, timezone: "America/New_York")
    await declined.setUp()
    await declinedFlow.approve()
    await declined.afterCommand()
    #expect(declined.failure == .unapproved(.declined) && declined.needed)
    #expect(await declining.requests.compactMap(object) == Array(requests[0 ... 1]))
}
#endif
