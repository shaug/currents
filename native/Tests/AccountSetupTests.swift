#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: a new account over the accounts journey the Rust test
// `cur_038_accounts_fixture` records, and a fake helper. These tests open no
// dataset.

/// A helper that approves every preview.
private struct Approving: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

@MainActor @Test func cur_038_accounts() async throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/accounts-journey.json").standardized
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let recorded = pairs.compactMap { $0["request"] as? NSDictionary }
    let link = try FixtureLink(contentsOf: url)
    // The new account's, component's and catalog revision's IDs.
    #expect(link.commands.count == 1 && link.records.count == 3)
    let read = ReadClient(link: link, clock: { Date(timeIntervalSince1970: 1_794_744_000) })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator(), records = link.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approving(), newID: { commands.next() ?? UUID() })
    let accounts = AccountSetupModel(directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    let positions = PositionModel(read: read, directory: directory)
    await directory.load()

    // The currency picker offers only the directory's currency units.
    let units = try #require(directory.reading.value?.units)
    #expect(accounts.currencies == units.filter { $0.kind == "Currency" })
    #expect(accounts.currencies.map(\.nativeCode) == ["EUR", "USD"])
    let usd = try #require(accounts.currencies.first { $0.nativeCode == "USD" })
    (accounts.name, accounts.accountClass, accounts.share) = ("Synthetic checking", .asset, "1")
    accounts.currency = UUID()
    #expect(!accounts.ready)
    accounts.currency = usd.unitID
    #expect(accounts.ready)

    // With no share, or one outside 0 to 1, Create is disabled and sends
    // nothing.
    for share in ["", "1.5", "3/2", "-1", "1/0", "half"] {
        accounts.share = share
        #expect(accounts.fraction == nil && !accounts.ready)
        await accounts.create()
    }
    #expect(await link.requests.count == 1 && flow.state == .idle)
    for (share, numerator, denominator) in [("0", 0, 1), ("0.25", 1, 4), ("2/6", 1, 3), ("1", 1, 1)] {
        accounts.share = share
        #expect(accounts.fraction?.numerator == numerator && accounts.fraction?.denominator == denominator && accounts.ready)
    }

    // Create sends one `Preview` of `SetAccountCatalog` with the form's
    // values and, once the helper approves, one `Submit`.
    await accounts.create()
    #expect(flow.state == .previewed)
    await flow.approve()
    #expect(flow.state == .committed(2))
    #expect(await accounts.afterCommand())
    let sent = await link.requests.compactMap(object)
    #expect(sent.map { $0["kind"] as? String } == ["Directory", "Preview", "Submit", "Directory"])
    let request = try #require(sent[1].value(forKeyPath: "value.operation") as? NSDictionary)
    #expect(request["kind"] as? String == "SetAccountCatalog")
    let catalog = try #require(request.value(forKeyPath: "value.catalog") as? NSDictionary)
    #expect(catalog["display_name"] as? String == "Synthetic checking" && catalog["account_class"] as? String == "Asset")
    #expect(catalog["unit_id"] as? String == usd.unitID.uuidString.lowercased())
    #expect(request.value(forKeyPath: "value.ownership.share") as? NSDictionary == ["numerator": "1", "denominator": "1"])
    #expect(request.value(forKeyPath: "value.origin.kind") as? String == "External")

    // The sidebar then lists the account, and its position row names the
    // unknown opening.
    #expect(directory.reading.value?.accounts.map(\.displayName) == ["Synthetic checking"])
    await positions.load(effectiveEnd: CivilDate(year: 2026, month: 11, day: 15))
    let rows = try #require(positions.reading.value)
    let account = try #require(directory.reading.value?.accounts.first?.components.first)
    let row = try #require(rows.first { $0.component == account.id })
    #expect(row.text.contains("Unknown opening"))
    #expect(await link.requests.compactMap(object) == recorded)
    #expect(accounts.name.isEmpty && accounts.share.isEmpty && accounts.currency == nil)
}
#endif
