#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: a new account over the accounts journey the Rust test
// `cur_038_accounts_fixture` records, new internal accounts over the
// internal accounts journey `cur_038_internal_accounts_fixture` records, and
// a rename and a close over the account revisions journey
// `cur_038_account_revisions_fixture` records, each with a fake helper.
// These tests open no dataset.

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
    let accounts = AccountSetupModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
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

@MainActor @Test func cur_038_internal_accounts() async throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/internal-accounts-journey.json").standardized
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let recorded = pairs.compactMap { $0["request"] as? NSDictionary }
    let link = try FixtureLink(contentsOf: url)
    // Each new account's, component's and catalog revision's IDs.
    #expect(link.commands.count == 3 && link.records.count == 9)
    let read = ReadClient(link: link, clock: { Date(timeIntervalSince1970: 1_794_744_000) })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator(), records = link.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approving(), newID: { commands.next() ?? UUID() })
    let accounts = AccountSetupModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    await directory.load()
    let usd = try #require(accounts.currencies.first { $0.nativeCode == "USD" })

    // An Internal account offers every class. With no role or no share,
    // Create is disabled and sends nothing.
    accounts.kind = .internal
    #expect(accounts.classes.map(\.rawValue) == ["Asset", "Liability", "Equity", "Income", "Expense"])
    (accounts.name, accounts.accountClass, accounts.currency, accounts.start) = ("Synthetic dining", .expense, usd.unitID, "2026-01-01")
    #expect(accounts.role == nil && accounts.share.isEmpty)
    for (role, share) in [(nil, ""), (.expenseFlow, ""), (nil, "1")] as [(AccountSetupModel.ControlRole?, String)] {
        (accounts.role, accounts.share) = (role, share)
        #expect(!accounts.ready)
        await accounts.create()
    }
    #expect(await link.requests.count == 1 && flow.state == .idle)

    // Create previews the form's account, and once the helper approves,
    // submits it. It answers the preview's operation.
    func create(_ name: String, _ role: AccountSetupModel.ControlRole, _ type: AccountSetupModel.AccountClass) async throws -> NSDictionary {
        (accounts.kind, accounts.name, accounts.role, accounts.accountClass) = (.internal, name, role, type)
        (accounts.currency, accounts.share, accounts.start) = (usd.unitID, "1", "2026-01-01")
        #expect(accounts.ready)
        let before = await link.requests.count
        await accounts.create()
        let sent = await link.requests.compactMap(object)
        #expect(sent.count == before + 1 && sent.last?["kind"] as? String == "Preview")
        return try #require(sent.last?.value(forKeyPath: "value.operation") as? NSDictionary)
    }

    // "Synthetic dining" and "Synthetic unresolved" each send one `Preview`
    // of `SetAccountCatalog` with origin `Internal` and the form's values,
    // then one `Submit`, and the sidebar then lists them.
    for (name, role, type, sign) in [
        ("Synthetic dining", .expenseFlow, .expense, "Debit"), ("Synthetic unresolved", .unresolvedEquity, .equity, "Credit")
    ] as [(String, AccountSetupModel.ControlRole, AccountSetupModel.AccountClass, String)] {
        let request = try await create(name, role, type)
        #expect(flow.state == .previewed)
        await flow.approve()
        #expect(await accounts.afterCommand())
        #expect(await link.requests.compactMap(object).suffix(2).map { $0["kind"] as? String } == ["Submit", "Directory"])
        #expect(request["kind"] as? String == "SetAccountCatalog")
        let catalog = try #require(request.value(forKeyPath: "value.catalog") as? NSDictionary)
        #expect(catalog["display_name"] as? String == name && catalog["account_class"] as? String == type.rawValue)
        #expect(catalog["normal_sign"] as? String == sign && catalog["unit_id"] as? String == usd.unitID.uuidString.lowercased())
        #expect(request.value(forKeyPath: "value.ownership.share") as? NSDictionary == ["numerator": "1", "denominator": "1"])
        #expect(request.value(forKeyPath: "value.origin") as? NSDictionary == [
            "kind": "Internal",
            "value": ["role": role.rawValue, "created_at": ["kind": "Date", "civil": "2026-01-01", "original_text": "2026-01-01"]]
        ])
        #expect(directory.reading.value?.accounts.contains { $0.displayName == name } == true)
        #expect(accounts.name.isEmpty && accounts.role == nil && accounts.share.isEmpty && accounts.start.isEmpty)
    }
    #expect(directory.reading.value?.accounts.map(\.displayName) == ["Synthetic dining", "Synthetic unresolved"])

    // `ExpenseFlow` with class Asset gets the owner's refusal at
    // `catalog.account_class`: the form stays, marks the class field and
    // sends no `Submit`. Dismissing it drops the refused preview.
    let refused = try await create("Synthetic misfiled", .expenseFlow, .asset)
    #expect(refused.value(forKeyPath: "value.origin.value.role") as? String == "ExpenseFlow")
    guard case .stopped(.refused(let refusal)) = flow.state else { return #expect(Bool(false), "the owner refuses") }
    #expect(refusal.field == "catalog.account_class" && accounts.refusedField == "catalog.account_class")
    #expect(accounts.name == "Synthetic misfiled" && accounts.role == .expenseFlow && accounts.accountClass == .asset)
    accounts.dismiss()
    #expect(flow.state == .idle && accounts.stopped == nil)
    #expect(await link.requests.compactMap(object) == recorded)
}

/// Checks that `request` is a `SetAccountCatalog` revision of `entry`, a
/// catalog entry the owner answered: it names the entry's revision and
/// keeps its ownership, origin and catalog, aliases included, except for
/// the name and the lifecycle.
private func expectRevision(_ request: NSDictionary, of entry: NSDictionary, name: String, lifecycle: String) throws {
    #expect(request["kind"] as? String == "SetAccountCatalog")
    let value = try #require(request["value"] as? NSDictionary)
    #expect(value["prior_revision"] as? String == entry["revision"] as? String)
    #expect(value["ownership"] as? NSDictionary == entry["ownership"] as? NSDictionary)
    #expect(value["origin"] as? NSDictionary == entry["origin"] as? NSDictionary)
    let catalog = try #require((entry["catalog"] as? NSDictionary)?.mutableCopy() as? NSMutableDictionary)
    #expect((catalog["aliases"] as? NSArray)?.count == 1)
    (catalog["display_name"], catalog["lifecycle"]) = (name, lifecycle)
    #expect(value["catalog"] as? NSDictionary == catalog)
}

@MainActor @Test func cur_038_account_revisions() async throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/account-revisions-journey.json").standardized
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let recorded = pairs.compactMap { $0["request"] as? NSDictionary }
    let link = try FixtureLink(contentsOf: url)
    // The rename's, the close's and the refused rename's revision IDs.
    #expect(link.commands.count == 3 && link.records.count == 3)
    let end = try #require(link.end)
    let read = ReadClient(link: link, clock: { link.instant ?? Date() })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator(), records = link.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approving(), newID: { commands.next() ?? UUID() })
    let accounts = AccountSetupModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    let register = HistoryModel(read: read, directory: directory, today: end)
    await directory.load()
    await accounts.loadCatalog(effectiveEnd: end)
    let checking = try #require(directory.reading.value?.accounts.first { $0.displayName == "Synthetic checking" }?.id)
    // Checking's entry in the catalog answer of pair `index`.
    let entry = { (index: Int) throws -> NSDictionary in
        let entries = try #require(pairs[index].value(forKeyPath: "response.value.output.value.entries") as? [NSDictionary])
        return try #require(entries.first { $0.value(forKeyPath: "catalog.account_id") as? String == checking.uuidString.lowercased() })
    }

    // Renaming sends one `Preview` of a revision of checking's catalog
    // entry and, once the helper approves, one `Submit`. The sidebar then
    // shows the new name.
    #expect(accounts.entry(checking)?.displayName == "Synthetic checking")
    await accounts.rename(checking, to: "Synthetic joint checking")
    #expect(flow.state == .previewed)
    await flow.approve()
    #expect(flow.state == .committed(6))
    #expect(await accounts.afterCommand())
    var sent = await link.requests.compactMap(object)
    #expect(sent.map { $0["kind"] as? String } == ["Directory", "Query", "Preview", "Submit", "Directory", "Query"])
    let rename = try #require(sent[2].value(forKeyPath: "value.operation") as? NSDictionary)
    try expectRevision(rename, of: try entry(1), name: "Synthetic joint checking", lifecycle: "Open")
    #expect(directory.reading.value?.accounts.map(\.displayName) == ["Synthetic joint checking", "Synthetic dining"])

    // Close sends lifecycle `Closed` the same way, and checking's register
    // still lists its leg.
    await accounts.close(checking)
    #expect(flow.state == .previewed)
    await flow.approve()
    #expect(flow.state == .committed(7))
    #expect(await accounts.afterCommand())
    sent = await link.requests.compactMap(object)
    #expect(sent.count == 10 && sent[6]["kind"] as? String == "Preview" && sent[7]["kind"] as? String == "Submit")
    let close = try #require(sent[6].value(forKeyPath: "value.operation") as? NSDictionary)
    try expectRevision(close, of: try entry(5), name: "Synthetic joint checking", lifecycle: "Closed")
    #expect(accounts.entry(checking)?.lifecycle == "Closed")
    register.filter.ids[.account] = [checking]
    await register.load()
    let legs = try #require(register.reading.value?.dated)
    #expect(legs.count == 1 && legs[0].text.hasPrefix("2026-11-02, Synthetic joint checking, -12.50 USD"))

    // Another client renames checking. When the owner refuses the app's
    // rename on `prior_revision`, the app reads the catalog again and says
    // the account changed.
    await directory.load()
    #expect(accounts.changed == nil)
    await accounts.rename(checking, to: "Synthetic shared checking")
    guard case .stopped(.refused(let refusal)) = flow.state else { return #expect(Bool(false), "the owner refuses") }
    #expect(refusal.field == "prior_revision")
    #expect(accounts.changed == "The account changed after Currents read it. Check it and make the change again.")
    #expect(accounts.entry(checking)?.displayName == "Synthetic old checking")
    #expect(await link.requests.compactMap(object) == recorded)
}
#endif
