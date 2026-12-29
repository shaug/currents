#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import os
import Testing

// CUR-038: running, saving and comparing forecasts over the forecast journey
// the Rust test `cur_038_forecast_fixture` records, and a fake helper. These
// tests open no dataset.

/// The forecast journey's file.
private let journey = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../fixtures/native/v1/forecast-journey.json").standardized

/// A helper that approves every preview.
private struct Approves: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

@MainActor @Test func cur_038_forecast() async throws {
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: journey)) as? [NSDictionary])
    let link = try FixtureLink(contentsOf: journey)
    #expect(link.commands.count == 1 && link.records.isEmpty)
    // The journey reads on 1 January, then on 1 February.
    let clock = OSAllocatedUnfairLock(initialState: try #require(link.instant))
    let read = ReadClient(link: link, clock: { clock.withLock { $0 } })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approves(), newID: { commands.next() ?? UUID() })
    let model = ForecastModel(read: read, directory: directory, flow: flow)
    let january = try #require(link.end)
    #expect(january == CivilDate(year: 2027, month: 1, day: 1))
    await directory.load()
    await model.load(effectiveEnd: january)
    let plan = try #require(model.plan.value)
    #expect(plan.scenarios.count == 1 && plan.commitments.count == 2 && plan.assumptions.count == 1 && plan.runs.isEmpty)

    // One month from 1 January sends one `RunForecast` that names every
    // listed commitment and assumption version, and the view shows the
    // answer's minimum and its date, coverage and assumptions.
    #expect(model.start == january && model.scenario == plan.scenarios.first?.revision.identity)
    await model.run()
    var sent = await link.requests.compactMap(object)
    let runs = sent.filter { $0.value(forKeyPath: "value.kind") as? String == "RunForecast" }
    #expect(runs.count == 1)
    let request = try #require(runs.first?.value(forKeyPath: "value.value") as? NSDictionary)
    let named = { (key: String) in (request[key] as? [NSDictionary])?.map { "\($0["identity"] ?? "") \($0["version"] ?? "")" } }
    let listed = (plan.commitments.map(\.revision), plan.assumptions.map(\.revision))
    #expect(named("commitment_versions") == listed.0.map { "\($0.identity.uuidString.lowercased()) \($0.version)" })
    #expect(named("assumption_versions") == listed.1.map { "\($0.identity.uuidString.lowercased()) \($0.version)" })
    #expect(request["start"] as? String == "2027-01-01" && request["months"] as? Int == 1)
    let month = try #require(model.result?.value)
    #expect(month.accounts.map(\.name) == ["Synthetic checking"])
    #expect(month.accounts.first?.minimum == "900.00 USD on 2027-01-31")
    #expect(month.accounts.first?.days.count == 32)
    #expect(month.coverage == ["Partial from 2027-01-01 to 2027-02-01"])
    #expect(month.assumptions == ["Synthetic checking: -300.00 USD a month (Listed)"])

    // Save sends one `Preview` of `SaveForecast` of the run as the engine
    // wrote it, then one `Submit`, and the Saved list then shows the run.
    await model.save()
    #expect(flow.state == .previewed)
    await flow.approve()
    #expect(await model.afterCommand())
    sent = await link.requests.compactMap(object)
    let preview = try #require(sent.first { $0["kind"] as? String == "Preview" })
    #expect(preview.value(forKeyPath: "value.operation.kind") as? String == "SaveForecast")
    #expect(preview.value(forKeyPath: "value.operation.value") as? NSDictionary == pairs[5].value(forKeyPath: "response.value.output.value") as? NSDictionary)
    #expect(sent.filter { $0["kind"] as? String == "Submit" }.count == 1)
    #expect(model.plan.value?.runs.map(\.id) == [month.run.id])

    // Three months send one `RunForecast` from 1 January for 3 months, and
    // the view shows 91 days to 1 April under the one-month run's
    // assumption.
    model.months = 3
    await model.run()
    sent = await link.requests.compactMap(object)
    let three = sent.last(where: { $0.value(forKeyPath: "value.kind") as? String == "RunForecast" })
    #expect(three?.value(forKeyPath: "value.value.start") as? String == "2027-01-01")
    #expect(three?.value(forKeyPath: "value.value.months") as? Int == 3)
    let quarter = try #require(model.result?.value)
    #expect(quarter.accounts.map(\.name) == ["Synthetic checking"])
    #expect(quarter.accounts.first?.days.count == 91)
    #expect(quarter.accounts.first?.minimum == "-1700.00 USD on 2027-03-20")
    #expect(quarter.coverage == ["Partial from 2027-01-01 to 2027-04-01"])
    #expect(quarter.assumptions == month.assumptions)

    // Twelve months show the omitted account and the unresolved match the
    // answer lists.
    model.months = 12
    await model.run()
    let year = try #require(model.result?.value)
    #expect(year.omitted == ["Synthetic savings"])
    #expect(year.unresolved == ["Match 00000000-0000-0000-0000-000000009740"])
    #expect(year.accounts.first?.minimum == "-13400.00 USD on 2027-12-20")

    // A month later, Compare sends `CompareForecast` of the saved run and
    // shows each prediction beside its actual.
    clock.withLock { $0 = $0.addingTimeInterval(31 * 86_400) }
    let february = CivilDate(year: 2027, month: 2, day: 1)
    await directory.load()
    await model.load(effectiveEnd: february)
    await model.compare(month.run.id)
    sent = await link.requests.compactMap(object)
    #expect(sent.last?.value(forKeyPath: "value.value.run") as? String == month.run.id.uuidString.lowercased())
    #expect(model.comparison?.value == ["Base", "Downside", "Upside"].map {
        "\($0), Synthetic checking on 2027-01-31: predicted 900.00 USD, actual 1000.00 USD"
    })
    #expect(sent == pairs.compactMap { $0["request"] as? NSDictionary })
}
#endif
