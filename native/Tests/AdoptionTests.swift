#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: adopting imported rows and undoing an adoption over the adoption
// journey the Rust test `cur_038_adoption_fixture` records, and a fake
// helper. These tests open no dataset.

/// The adoption journey's file.
private let journey = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../fixtures/native/v1/adoption-journey.json").standardized

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

/// A gate that, once armed, holds the next caller until `open()`.
private actor Gate {
    private var armed = false
    private var waiter: CheckedContinuation<Void, Never>?
    var waiting: Bool { waiter != nil }
    func arm() { armed = true }
    func pass() async {
        guard armed else { return }
        armed = false
        await withCheckedContinuation { waiter = $0 }
    }
    func open() {
        waiter?.resume()
        waiter = nil
    }
}

/// A helper that approves every preview once `gate` lets its run pass.
private struct Launcher: ApprovalLauncher {
    let gate = Gate()
    func run(session: UUID, command: UUID) async -> HelperOutcome {
        await gate.pass()
        return .approved
    }
}

/// A link that passes every request to the journey's fixture, each
/// `Preview` once `gate` lets it pass. With `unknown`, each unadopted page
/// it answers gives its first row an unknown amount.
private actor JourneyLink: OwnerLink {
    let fixture: FixtureLink
    let gate = Gate()
    private let unknown: Bool

    init(unknown: Bool = false) throws { (fixture, self.unknown) = (try FixtureLink(contentsOf: journey), unknown) }

    func connect() async -> UUID { await fixture.connect() }
    var session: UUID? { get async { await fixture.session } }
    func create() -> SetupCode { .alreadyOpen }
    func unlock(reason: String) -> SetupCode { .alreadyOpen }

    func send(_ request: Data) async -> OwnerAnswer {
        if object(request)?["kind"] as? String == "Preview" { await gate.pass() }
        let answer = await fixture.send(request)
        guard unknown, case .response(let bytes) = answer,
              let json = try? JSONSerialization.jsonObject(with: bytes, options: .mutableContainers) as? NSDictionary,
              let row = (json.value(forKeyPath: "value.output.value.rows") as? NSArray)?.firstObject as? NSDictionary
        else { return answer }
        row.setValue(["state": "Unknown"], forKeyPath: "facet.amount")
        return .response((try? JSONSerialization.data(withJSONObject: json)) ?? bytes)
    }
}

/// The models over `link`, with the fixture's command and record IDs.
@MainActor private func models(_ link: JourneyLink, _ launcher: Launcher) -> (ImportedRowsModel, CommandFlow, HistoryModel, DirectoryModel) {
    let read = ReadClient(link: link, clock: { link.fixture.instant ?? Date() })
    let directory = DirectoryModel(read: read)
    var commands = link.fixture.commands.makeIterator(), records = link.fixture.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: launcher, newID: { commands.next() ?? UUID() })
    let rows = ImportedRowsModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    let register = HistoryModel(read: read, directory: directory, today: link.fixture.end ?? CivilDate(year: 2026, month: 11, day: 15))
    return (rows, flow, register, directory)
}

@MainActor @Test func cur_038_adoption() async throws {
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: journey)) as? [NSDictionary])
    let recorded = pairs.compactMap { $0["request"] as? NSDictionary }
    let (link, launcher) = (try JourneyLink(), Launcher())
    // The adoption, the Undo and the refused adoption; seven records for each
    // adoption and the Undo's revision.
    #expect(link.fixture.commands.count == 3 && link.fixture.records.count == 15)
    let (model, flow, register, directory) = models(link, launcher)
    let end = try #require(link.fixture.end)
    await directory.load()
    await model.load(effectiveEnd: end)

    // The list shows both rows in the answer's order, with each date, amount
    // and reported field.
    let rows = try #require(model.reading.value)
    #expect(rows.map(\.date) == ["2026-11-02", "2026-11-05"])
    #expect(rows.map(\.amount) == ["-12.50 USD", "-40.00 USD"])
    #expect(rows.map(\.source) == ["synthetic", "synthetic"])
    for row in rows {
        #expect(row.fields.map(\.name) == ["original_id", "amount", "unit", "effective", "description"])
    }
    #expect(rows[0].fields.map(\.text) == ["syn-1", "-12.50", "USD", "2026-11-02", "synthetic coffee"])
    #expect(rows[1].fields.map(\.text) == ["syn-2", "-40.00", "USD", "2026-11-05", "synthetic groceries"])
    let accounts = try #require(directory.reading.value?.accounts)
    let checking = try #require(accounts.first { $0.displayName == "Synthetic checking" }?.id)
    let dining = try #require(accounts.first { $0.displayName == "Synthetic dining" }?.id)
    #expect(!model.canUndo)
    await model.undo()

    // Adopt sends one `Preview` and, once the helper approves, one `Submit`;
    // a second press from the preview's request until the flow ends sends
    // nothing.
    await link.gate.arm()
    let adopting = Task { await model.adopt(rows[0], account: checking, against: dining) }
    while !(await link.gate.waiting) { try await Task.sleep(for: .milliseconds(1)) }
    await model.adopt(rows[0], account: checking, against: dining)
    await link.gate.open()
    await adopting.value
    #expect(flow.state == .previewed)
    await model.adopt(rows[1], account: checking, against: dining)
    await launcher.gate.arm()
    let approving = Task { await flow.approve() }
    while !(await launcher.gate.waiting) { try await Task.sleep(for: .milliseconds(1)) }
    await model.adopt(rows[0], account: checking, against: dining)
    await launcher.gate.open()
    await approving.value
    #expect(flow.state == .committed(5))
    #expect(await model.afterCommand())
    var sent = await link.fixture.requests.compactMap(object)
    #expect(sent.map { $0["kind"] as? String } == ["Directory", "Query", "Query", "Preview", "Submit", "Directory", "Query", "Query"])

    // The adoption binds the row's observation, parse product and facet, and
    // names the policies `QueryDataset` answered.
    let adoption = try #require(sent[3].value(forKeyPath: "value.operation") as? NSDictionary)
    #expect(adoption["kind"] as? String == "AdoptActivity")
    let listed = try #require(pairs[2].value(forKeyPath: "response.value.output.value.rows") as? [NSDictionary])
    let binding = try #require((adoption.value(forKeyPath: "value.legs.sources") as? [[NSDictionary]])?.first?.first)
    #expect(binding["observation"] as? String == listed[0]["observation"] as? String)
    #expect(binding["parse_product"] as? String == listed[0]["parse_product"] as? String)
    #expect(binding["facet"] as? String == listed[0].value(forKeyPath: "facet.lineage_key") as? String)
    let dataset = try #require(pairs[1].value(forKeyPath: "response.value.output.value") as? NSDictionary)
    #expect(adoption.value(forKeyPath: "value.governing_policy") as? NSDictionary == dataset["dataset_policy"] as? NSDictionary)
    let terms = try #require(adoption.value(forKeyPath: "value.status.value.terms") as? NSDictionary)
    #expect(terms["date_policy"] as? NSDictionary == dataset["date_conversion_policy"] as? NSDictionary)

    // The list then shows one row, and checking's register lists the new leg.
    #expect(model.reading.value?.map(\.date) == ["2026-11-05"])
    register.filter.ids[.account] = [checking]
    await register.load()
    let legs = try #require(register.reading.value?.dated)
    #expect(legs.count == 1 && legs[0].text.hasPrefix("2026-11-02, Synthetic checking, -12.50 USD"))
    #expect(model.canUndo)

    // Undo sends one `Preview` of the adoption's `Withdraw` and one `Submit`;
    // the list then shows both rows again, the register no leg, and Undo is
    // disabled.
    await model.undo()
    await flow.approve()
    #expect(flow.state == .committed(6))
    #expect(await model.afterCommand())
    sent = await link.fixture.requests.compactMap(object)
    let undo = try #require(sent[9].value(forKeyPath: "value.operation") as? NSDictionary)
    #expect(undo["kind"] as? String == "CorrectRecognition")
    #expect(undo.value(forKeyPath: "value.change.kind") as? String == "Withdraw")
    #expect(undo.value(forKeyPath: "value.correction.active_recognition") as? String == terms["recognition_id"] as? String)
    #expect((undo.value(forKeyPath: "value.correction.replacement") as? [Any])?.isEmpty == true)
    #expect(model.reading.value?.map(\.date) == ["2026-11-02", "2026-11-05"])
    await register.load()
    #expect(register.reading.value?.dated.isEmpty == true && register.reading.value?.unknownDate.isEmpty == true)
    #expect(!model.canUndo)
    let count = await link.fixture.requests.count
    await model.undo()
    #expect(await link.fixture.requests.count == count)

    // When the owner refuses the preview, the flow stops with the refusal and
    // the list keeps both rows.
    let again = try #require(model.reading.value)
    await model.adopt(again[0], account: dining, against: checking)
    guard case .stopped(.refused(let refusal)) = flow.state else {
        Issue.record("the preview was not refused: \(flow.state)")
        return
    }
    #expect(refusal.errorClass == .invalidReference && refusal.field == "legs.leg.account_id")
    #expect(await model.afterCommand() == false)
    #expect(model.reading.value?.count == 2)
    #expect(await link.fixture.requests.compactMap(object) == recorded)

    try await unknownAmount()
}

/// A row whose amount the owner does not know, over a fake link.
@MainActor private func unknownAmount() async throws {
    // That row says "Unknown amount" and offers no Adopt.
    let link = try JourneyLink(unknown: true)
    let (model, _, _, directory) = models(link, Launcher())
    await directory.load()
    await model.load(effectiveEnd: try #require(link.fixture.end))
    let rows = try #require(model.reading.value)
    #expect(rows.map(\.amount) == ["Unknown amount", "-40.00 USD"])
    #expect(rows.map(\.adoptable) == [false, true])
    let accounts = try #require(directory.reading.value?.accounts.map(\.id))
    await model.adopt(rows[0], account: accounts[0], against: accounts[1])
    #expect(await link.fixture.requests.compactMap(object).map { $0["kind"] as? String } == ["Directory", "Query", "Query"])
}
#endif
