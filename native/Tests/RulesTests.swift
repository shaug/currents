#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: organization rules over the rules journey the Rust test
// `cur_038_rules_fixture` records, and a fake helper. This test opens no
// dataset.

/// A helper that approves every preview.
private struct Approving: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}

/// A UUID as the engine writes it.
private func text(_ id: UUID) -> String { id.uuidString.lowercased() }

@MainActor @Test func cur_038_rules() async throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/rules-journey.json").standardized
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let recorded = pairs.compactMap { $0["request"] as? NSDictionary }
    let link = try FixtureLink(contentsOf: url)
    // Five commands, each with one new rule or grant revision.
    #expect(link.commands.count == 5 && link.records.count == 5)
    let read = ReadClient(link: link, clock: { Date(timeIntervalSince1970: 1_794_744_000) })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator(), records = link.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approving(), newID: { commands.next() ?? UUID() })
    let rules = RulesModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    let register = HistoryModel(read: read, directory: directory, today: CivilDate(year: 2026, month: 11, day: 15))
    await directory.load()
    await rules.load(effectiveEnd: CivilDate(year: 2026, month: 11, day: 15))
    await register.load()
    let names = try #require(directory.reading.value)
    let named = { (name: String) in names.categories.first { $0.text == name }?.id ?? UUID() }
    let checking = try #require(names.accounts.first { $0.displayName == "Synthetic checking" }?.id)
    let row = { (leg: UUID) in register.reading.value?.dated.first { $0.id == leg }?.text ?? "" }
    let leg = { (amount: String) in register.reading.value?.dated.first { $0.text.contains(", \(amount) USD, ") }?.id ?? UUID() }
    let (stall, market) = (leg("-18.00"), leg("-26.00"))
    // The requests sent so far, as the link holds them.
    func sent() async -> [NSDictionary] {
        await link.requests.compactMap { try? JSONSerialization.jsonObject(with: $0) as? NSDictionary }
    }
    // The operation of the last `Preview`.
    func previewed() async -> NSDictionary? {
        await sent().last { $0["kind"] as? String == "Preview" }?.value(forKeyPath: "value.operation") as? NSDictionary
    }
    // Approves the waiting preview, which sends one `Submit` of the
    // previewed body, and reads what its commit changed.
    func commit() async {
        await flow.approve()
        let last = await sent().suffix(2)
        #expect(last.map { $0["kind"] as? String } == ["Preview", "Submit"])
        #expect(last.last?.value(forKeyPath: "value.body") as? NSDictionary == last.first?["value"] as? NSDictionary)
        #expect(await rules.afterCommand())
        await register.load()
    }

    // The list reads the `Rules` and `Grants` listings at one basis: the
    // owner's rule and no grant.
    let queries = recorded.filter { $0.value(forKeyPath: "value.kind") as? String == "QueryRules" }.prefix(2)
    #expect(queries.map { $0.value(forKeyPath: "value.value.listing") as? String } == ["Rules", "Grants"])
    #expect(Set(queries.compactMap { $0.value(forKeyPath: "value.value.basis") as? NSDictionary }).count == 1)
    #expect(rules.listing.value?.rules.count == 1 && rules.listing.value?.grants.isEmpty == true)

    // Make Rule from the leg whose description reads "SYNTHETIC MARKET"
    // sends one `Preview` of `SetRule` with that predicate. Its sheet
    // shows the one leg where the owner's rule of equal priority meets it,
    // and approving it sends one `Submit`.
    rules.leg = register.legs([market]).first
    #expect(rules.leg?.values.description.known == "SYNTHETIC MARKET")
    #expect(await rules.make(.category, value: named("Synthetic groceries"), priority: 10, wholeDataset: false))
    let made = try #require(await previewed())
    let predicate: NSDictionary = ["name": "description", "value": ["state": "Known", "value": "SYNTHETIC MARKET"] as NSDictionary]
    #expect(made["kind"] as? String == "SetRule" && made.value(forKeyPath: "value.predicate") as? [NSDictionary] == [predicate])
    #expect(made.value(forKeyPath: "value.scope.value") as? String == text(checking))
    let preview = try #require(flow.preview)
    #expect(preview.conflictsCount == 1 && preview.conflicts == [stall])
    #expect(preview.legLines { row($0) } == ["Conflicts: 1", "  " + row(stall)])
    await commit()
    #expect(row(market).contains("Synthetic groceries") && rules.leg == nil)

    // Granting the rule sends `SetRuleGrant` naming its version and the
    // chosen account.
    let rule = try #require(rules.listing.value?.rules.first { $0.adoptedValue == named("Synthetic groceries") })
    #expect(await rules.grant(rule, on: [checking]))
    let granted = try #require(await previewed())
    #expect(granted["kind"] as? String == "SetRuleGrant")
    #expect(granted.value(forKeyPath: "value.rule_id") as? String == text(rule.revision.identity))
    #expect(granted.value(forKeyPath: "value.rule_version") as? Int == 1)
    #expect(granted.value(forKeyPath: "value.accounts") as? [String] == [text(checking)])
    await commit()

    // Changing the listed rule's value sends a revision whose prior is the
    // listed revision, with the same scope, priority, predicate and field.
    #expect(await rules.revise(rule, value: named("Synthetic household")))
    let revised = try #require(await previewed()?["value"] as? NSDictionary)
    let listed = try #require(made["value"] as? NSDictionary)
    #expect(revised.value(forKeyPath: "revision.prior") as? String == text(rule.id))
    #expect(revised.value(forKeyPath: "revision.identity") as? String == text(rule.revision.identity))
    #expect(revised.value(forKeyPath: "revision.version") as? Int == 2)
    for field in ["scope", "priority", "predicate", "field"] {
        #expect(revised[field] as? NSObject == listed[field] as? NSObject)
    }
    await commit()

    // A copy at priority 20 sends a new rule: a new ID and no prior.
    let current = try #require(rules.listing.value?.rules.first { $0.revision.identity == rule.revision.identity })
    #expect(current.revision.version == 2 && current.adoptedValue == named("Synthetic household"))
    #expect(await rules.copy(current, priority: 20))
    let copied = try #require(await previewed()?["value"] as? NSDictionary)
    let id = try #require(copied["id"] as? String)
    #expect(id != text(rule.id) && id != text(current.id) && copied.value(forKeyPath: "revision.identity") as? String == id)
    #expect(copied.value(forKeyPath: "revision.prior") is NSNull && copied["priority"] as? Int == 20)
    await commit()
    #expect(rules.listing.value?.rules.count == 3)

    // Revoke sends the grant's revoking revision, and the list then shows
    // the grant as revoked.
    let grant = try #require(rules.listing.value?.grants.first)
    #expect(!grant.revoked)
    #expect(await rules.revoke(grant))
    let revoking = try #require(await previewed()?["value"] as? NSDictionary)
    #expect(revoking.value(forKeyPath: "revision.prior") as? String == text(grant.id))
    #expect(revoking.value(forKeyPath: "revision.version") as? Int == 2)
    await commit()
    #expect(rules.listing.value?.grants.map(\.revoked) == [true])
    #expect(await sent() == recorded)
}
#endif
