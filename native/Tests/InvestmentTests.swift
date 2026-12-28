#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: holdings, lots and unrealized amounts over the investments
// journey the Rust test `cur_038_investments_fixture` records. These tests
// open no dataset.

/// The investments journey's file.
private let journey = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../fixtures/native/v1/investments-journey.json").standardized

/// A link to the journey that, once `hold(_:)` arms it, holds the next
/// `QueryValuation` naming that account until `release()`, so a test can act
/// while that answer is out.
private actor HoldingLink: OwnerLink {
    let fixture: FixtureLink
    private var held: String?
    private var waiting: CheckedContinuation<Void, Never>?

    init(_ fixture: FixtureLink) { self.fixture = fixture }

    /// Whether a held request is waiting.
    var holding: Bool { waiting != nil }

    func hold(_ account: UUID) { held = account.uuidString.lowercased() }

    func release() {
        waiting?.resume()
        waiting = nil
    }

    func send(_ request: Data) async -> OwnerAnswer {
        let text = String(decoding: request, as: UTF8.self)
        if let held, text.contains("QueryValuation"), text.contains(held) {
            self.held = nil
            await withCheckedContinuation { waiting = $0 }
        }
        return await fixture.send(request)
    }

    func connect() async -> UUID { await fixture.connect() }
    var session: UUID? { get async { await fixture.session } }
    func create() async -> SetupCode { await fixture.create() }
    func unlock(reason: String) async -> SetupCode { await fixture.unlock(reason: reason) }
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

@MainActor @Test func cur_038_investments() async throws {
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: journey)) as? [NSDictionary])
    let fixture = try FixtureLink(contentsOf: journey)
    let instant = try #require(fixture.instant)
    let directory = DirectoryModel(read: ReadClient(link: fixture, clock: { instant }))
    await directory.load()
    let names = try #require(directory.reading.value)
    let account = { (name: String) in names.accounts.first { $0.displayName == name }?.id }
    let cash = try #require(account("Synthetic brokerage cash"))
    let (syna, synb, y) = try (#require(account("Synthetic SYNA")), #require(account("Synthetic SYNB")), #require(account("Synthetic SYNA at Y")))
    let link = HoldingLink(fixture)
    let read = ReadClient(link: link, clock: { instant })
    let model = InvestmentModel(read: read, directory: directory)
    let day = try #require(fixture.end)
    #expect(day == CivilDate(year: 2026, month: 11, day: 30))
    await model.load(effectiveEnd: day)

    // The brokerage's cash, SYNA and SYNB: the rows are the answer's
    // positions in its order, each value through `AmountText`, and SYNB's
    // price is on basis 1 while it is on basis 2 after its split.
    await model.select([cash, syna, synb])
    let brokerage = try #require(model.holdings?.value)
    let answer = try #require(pairs[2].value(forKeyPath: "response.value.output.value") as? NSDictionary)
    let positions = try #require(answer["positions"] as? [NSDictionary])
    #expect(brokerage.holdings.map { $0.id.uuidString.lowercased() } == positions.map { $0["position"] as? String })
    #expect(brokerage.cash.map(\.text) == ["Synthetic brokerage cash: 3000.00 USD"])
    #expect(brokerage.holdings.map(\.text) == [
        "Synthetic SYNA: 10.0000 SCA, 1110.00 USD",
        "Synthetic SYNB: 12.0000 SCB, Unknown value: the latest price is for basis 1 and the holding is on basis 2"
    ])
    let unknown = try #require(answer["unknown"] as? [String])
    #expect(brokerage.holdings.filter { unknown.contains($0.id.uuidString.lowercased()) }.map(\.name) == brokerage.unknown)
    #expect(brokerage.unknown == ["Synthetic SYNB"] && brokerage.known == "4110.00 USD")
    #expect(brokerage.allocation == ["SCA: 1110.00 USD, 27.01%", "SCB: unknown value"])

    // SYNA's one lot has a known cost, so its unrealized amount is known.
    await model.open(brokerage.holdings[0])
    #expect(model.opened?.lots.value == ["10.0000 SCA acquired on 2026-11-03, 10.0000 SCA remaining, remaining cost 1000.00 USD"])
    #expect(model.opened?.unrealized.value == "Unrealized 110.00 USD: value 1110.00 USD less remaining cost 1000.00 USD")

    // Selecting Y while the brokerage's answer is out shows only Y's rows.
    await link.hold(cash)
    let brokerageAgain = Task { await model.select([cash, syna, synb]) }
    while await !link.holding { await Task.yield() }
    await model.select([y])
    await link.release()
    await brokerageAgain.value
    let atY = try #require(model.holdings?.value)
    #expect(atY.cash.isEmpty && atY.holdings.map(\.text) == ["Synthetic SYNA at Y: 25.0000 SCA, 2775.00 USD"])
    #expect(atY.allocation == ["SCA: 2775.00 USD, 100.00%"])

    // Y's lot opened with an unknown cost, so its unrealized amount is
    // unavailable rather than partial.
    await model.open(atY.holdings[0])
    #expect(model.opened?.lots.value == ["25.0000 SCA acquired on an unknown date, 25.0000 SCA remaining, Unknown basis"])
    #expect(model.opened?.unrealized.value == "Unavailable: a lot has an unknown cost")

    // Every valuation query names the reporting currency `QueryDataset`
    // answered.
    let currency = try #require(pairs[1].value(forKeyPath: "response.value.output.value.reporting_currency.value") as? String)
    let sent = await fixture.requests.compactMap(object)
    let valuing = sent.filter { ["QueryValuation", "QueryAllocation", "QueryUnrealized"].contains($0.value(forKeyPath: "value.kind") as? String) }
    #expect(valuing.count == 8)
    #expect(valuing.allSatisfy { $0.value(forKeyPath: "value.value.currency") as? String == currency })
}
#endif
