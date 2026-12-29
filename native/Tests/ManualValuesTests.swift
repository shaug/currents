#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: recording and correcting a manual account's values over the
// manual journey the Rust test `cur_038_manual_fixture` records, and a fake
// helper. These tests open no dataset.

/// The manual journey's file.
private let journey = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../fixtures/native/v1/manual-journey.json").standardized

/// A helper that approves every preview.
private struct Approves: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

@MainActor @Test func cur_038_manual_values() async throws {
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: journey)) as? [NSDictionary])
    let link = try FixtureLink(contentsOf: journey)
    // Five values, one observation each.
    #expect(link.commands.count == 5 && link.records.count == 5)
    let read = ReadClient(link: link, clock: { link.instant ?? Date() })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator(), records = link.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approves(), newID: { commands.next() ?? UUID() })
    let model = ManualValuesModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    let end = try #require(link.end)
    await directory.load()
    let house = try #require(directory.reading.value?.accounts.first { $0.displayName == "Synthetic house" })
    let component = try #require(house.components.first?.id)
    await model.load(component: component, effectiveEnd: end)
    #expect(model.values.value == [])
    /// The sent requests' JSON objects.
    func sent() async -> [NSDictionary] { await link.requests.compactMap(object) }

    // With no share chosen, Record is disabled and sends nothing.
    (model.amount, model.asOf, model.method) = ("450000.00", "2026-11-01", "Synthetic appraisal")
    #expect(model.missing == "Choose a share from 0 to 1, or Unknown.")
    await model.record()
    #expect(await link.requests.count == 2 && flow.state == .idle)

    // Share 1/2: Record sends one `Preview` of `RecordManualPosition` with
    // the form's values and no prior observation, and approval sends one
    // `Submit`. The list then shows the value.
    model.share = "1/2"
    #expect(model.missing == nil)
    await model.record()
    #expect(flow.state == .previewed)
    await flow.approve()
    #expect(await model.afterCommand())
    var requests = await sent()
    #expect(requests.map { $0["kind"] as? String } == ["Directory", "Query", "Preview", "Submit", "Directory", "Query"])
    let first = try #require(requests[2].value(forKeyPath: "value.operation") as? NSDictionary)
    #expect(first["kind"] as? String == "RecordManualPosition")
    let value = try #require(first["value"] as? NSDictionary)
    #expect(value.value(forKeyPath: "amount.coefficient") as? String == "450000")
    #expect(value.value(forKeyPath: "as_of.civil") as? String == "2026-11-01")
    #expect(value["method"] as? String == "Synthetic appraisal")
    #expect(value.value(forKeyPath: "ownership_share.value.denominator") as? String == "2")
    #expect(value["prior_observation"] is NSNull)
    #expect(model.values.value?.map(\.text) == ["2026-11-01, 450000.00 USD, Synthetic appraisal, share 1/2"])
    let earlier = try #require(model.values.basis)
    let appraisal = try #require(model.values.value?.first)
    #expect(appraisal.id.uuidString.lowercased() == value["id"] as? String)

    // Correcting the value to 440,000.00 names the first as its prior
    // observation. The list then shows 440,000.00, and the list read at the
    // earlier basis shows 450,000.00.
    model.correct(appraisal)
    #expect(model.share == "1/2" && model.method == "Synthetic appraisal" && model.asOf == "2026-11-01")
    model.amount = "440000.00"
    await model.record()
    await flow.approve()
    #expect(await model.afterCommand())
    requests = await sent()
    #expect(requests[6].value(forKeyPath: "value.operation.value.prior_observation") as? String == value["id"] as? String)
    #expect(requests[6].value(forKeyPath: "value.operation.value.amount.coefficient") as? String == "440000")
    #expect(model.values.value?.map(\.text) == ["2026-11-01, 440000.00 USD, Synthetic appraisal, share 1/2"])
    await model.load(at: earlier)
    #expect(model.values.value?.map(\.text) == ["2026-11-01, 450000.00 USD, Synthetic appraisal, share 1/2"])
    #expect(model.values.action == .refresh)

    // Choosing "Unknown" sends an unknown share, and the list shows it.
    (model.amount, model.asOf, model.method) = ("445000.00", "2026-11-10", "Synthetic estimate")
    #expect(model.correcting == nil && model.missing != nil)
    model.shareUnknown = true
    await model.record()
    await flow.approve()
    #expect(await model.afterCommand())
    requests = await sent()
    #expect(requests[11].value(forKeyPath: "value.operation.value.ownership_share.state") as? String == "Unknown")
    #expect(model.values.value?.map(\.text) == [
        "2026-11-01, 440000.00 USD, Synthetic appraisal, share 1/2",
        "2026-11-10, 445000.00 USD, Synthetic estimate, share Unknown"
    ])

    // "Synthetic car loan", an External liability owned in full, takes a
    // value of 12,000.00 with share 1, then a correction to 11,800.00 that
    // names it as the prior observation. The list then shows 11,800.00, and
    // the list read at the earlier basis shows 12,000.00.
    let loan = try #require(directory.reading.value?.accounts.first { $0.displayName == "Synthetic car loan" })
    await model.load(component: try #require(loan.components.first?.id), effectiveEnd: end)
    #expect(model.values.value == [])
    (model.amount, model.asOf, model.method, model.share) = ("12000.00", "2026-11-01", "Synthetic payoff quote", "1")
    await model.record()
    await flow.approve()
    #expect(await model.afterCommand())
    /// The last `Preview`'s `RecordManualPosition` value.
    func previewed() async -> NSDictionary? {
        await sent().last(where: { $0["kind"] as? String == "Preview" })?.value(forKeyPath: "value.operation.value") as? NSDictionary
    }
    let quote = try #require(await previewed())
    #expect(quote.value(forKeyPath: "amount.coefficient") as? String == "12000")
    #expect(quote["prior_observation"] is NSNull)
    #expect(model.values.value?.map(\.text) == ["2026-11-01, 12000.00 USD, Synthetic payoff quote, share 1/1"])
    let quoted = try #require(model.values.basis)
    model.correct(try #require(model.values.value?.first))
    model.amount = "11800.00"
    await model.record()
    await flow.approve()
    #expect(await model.afterCommand())
    let requote = try #require(await previewed())
    #expect(requote["prior_observation"] as? String == quote["id"] as? String)
    #expect(requote.value(forKeyPath: "amount.coefficient") as? String == "11800")
    #expect(model.values.value?.map(\.text) == ["2026-11-01, 11800.00 USD, Synthetic payoff quote, share 1/1"])
    await model.load(at: quoted)
    #expect(model.values.value?.map(\.text) == ["2026-11-01, 12000.00 USD, Synthetic payoff quote, share 1/1"])
    requests = await sent()
    #expect(requests == pairs.compactMap { $0["request"] as? NSDictionary })
}
#endif
