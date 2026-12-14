#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-037: the read layer over the Rust-recorded fixture and a scripted
// owner link. These tests open no dataset.

/// `fixtures/native/v1/<name>` in this checkout.
private func fixture(_ name: String) -> URL {
    URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../fixtures/native/v1/\(name)").standardized
}

/// The output a probe query reads.
private struct PositionProbe: QueryOutput, Equatable {
    static let kind = "Position"
    let amount: Amount
}

private let positionQuery = ReadQuery<PositionProbe>(kind: "QueryPosition", fields: ["scope": ["kind": "All"]])
private let readEnd = CivilDate(year: 2026, month: 11, day: 30)
private let readClock: @Sendable () -> Date = { Date(timeIntervalSince1970: 1_800_000_000) }
private let readDataset = "00000000-0000-0000-0000-0000000003e8"
private let readUSD = "00000000-0000-0000-0000-000000000001"

/// An owner link that answers each send with its next scripted answer,
/// `failed(99)` once the script runs out, and counts its connects.
private actor ScriptedLink: OwnerLink {
    private var answers: [OwnerAnswer]
    private(set) var sent: [Data] = []
    private(set) var connects = 0

    init(_ answers: [OwnerAnswer]) { self.answers = answers }

    func connect() -> UUID {
        connects += 1
        return UUID()
    }

    var session: UUID? { nil }

    func send(_ request: Data) -> OwnerAnswer {
        sent.append(request)
        return answers.isEmpty ? .failed(99) : answers.removeFirst()
    }

    func create() -> SetupCode { .ok }
    func unlock(reason: String) -> SetupCode { .ok }
}

/// A one-page `Directory` answer at `through`, with the owner at `head`,
/// that lists USD and one account in it.
private func directoryPage(through: Int, head: Int) -> OwnerAnswer {
    .response(Data("""
    {"kind": "Directory", "value": {"dataset_id": "\(readDataset)", "entries": [
     {"kind": "Unit", "value": {"exponent": 2, "kind": "Currency", "native_code": "USD", "unit_id": "\(readUSD)"}},
     {"kind": "Component", "value": {"account_class": "Asset", "account_id": "00000000-0000-0000-0000-000000000020",
      "component_id": "00000000-0000-0000-0000-000000000021", "display_name": "Synthetic savings",
      "lifecycle": "Open", "unit_id": "\(readUSD)"}}],
     "health": ["healthy"], "next_cursor": null, "processed_head": "\(head)",
     "query_semantics_version": 1, "selection_policy_version": 1, "through_commit": "\(through)",
     "unit_catalog_version": 1}}
    """.utf8))
}

/// A `Query` answer at `through`, with the owner at `head`, that reports
/// `health` and whose output of `kind` holds one amount.
private func positionAnswer(through: Int, head: Int, health: String = "healthy", kind: String = "Position") -> OwnerAnswer {
    .response(Data("""
    {"kind": "Query", "value": {"processed_head": "\(head)", "health": ["\(health)"],
     "basis": {"dataset_id": "\(readDataset)", "through_commit": "\(through)",
      "effective_scope": {"start": null, "end": "2026-11-30", "basis": "Effective"},
      "evaluation_instant": "2027-01-15T08:00:00Z", "query_semantics_version": 1,
      "selection_policy_version": 1, "unit_catalog_version": 1},
     "output": {"kind": "\(kind)", "value": {"amount": {"coefficient": "94125", "scale": 1, "unit_id": "\(readUSD)"}}}}}
    """.utf8))
}

/// An `Error` answer of `errorClass` with next action `next`.
private func refusalAnswer(_ errorClass: String, _ next: String) -> OwnerAnswer {
    .response(Data("""
    {"kind": "Error", "value": {"affected_scope": [], "class": "\(errorClass)", "detail": null,
     "field": null, "next_action": "\(next)"}}
    """.utf8))
}

/// The JSON object `data` holds.
private func jsonObject(_ data: Data) throws -> NSDictionary {
    try #require(JSONSerialization.jsonObject(with: data) as? NSDictionary)
}

@MainActor @Test func cur_037_read_parity() async throws {
    let url = fixture("directory.json")
    let link = try FixtureLink(contentsOf: url)
    let read = ReadClient(link: link)
    let model = DirectoryModel(read: read)
    #expect(model.reading == .loading)
    await model.load()
    guard case .current(let directory, let basis, let health) = model.reading else {
        Issue.record("reading \(model.reading)")
        return
    }
    #expect(health == [.healthy])
    #expect(basis.throughCommit == 5)
    #expect(basis.effectiveScope.end == nil)

    // The fixture's answer lists one component per account, so each
    // account's name and unit code are its component's.
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [NSDictionary])
    let response = try #require(pairs.first?["response"] as? NSDictionary)
    let entries = try #require(response.value(forKeyPath: "value.entries") as? [NSDictionary])
    var codes: [String: String] = [:]
    var names: [String] = []
    var units: [[String]] = []
    for entry in entries {
        guard let value = entry["value"] as? NSDictionary, let unit = value["unit_id"] as? String else { continue }
        if let code = value["native_code"] as? String {
            codes[unit] = code
        } else if let name = value["display_name"] as? String {
            names.append(name)
            units.append([codes[unit] ?? "?"])
        }
    }
    #expect(names.count == 3)
    let listedNames: [String] = directory.accounts.map(\.displayName)
    let listedUnits: [[String]] = directory.accounts.map { account in account.components.map(\.unitCode) }
    #expect(listedNames == names)
    #expect(listedUnits == units)
    let parties: [String] = directory.parties.map(\.text)
    let categories: [String] = directory.categories.map(\.text)
    #expect(parties == ["Corner Cafe"])
    #expect(categories == ["Dining"])

    let requests = pairs.compactMap { $0["request"] as? NSDictionary }
    let sent = await link.requests
    #expect(!sent.isEmpty)
    for request in sent {
        let object = try #require(JSONSerialization.jsonObject(with: request) as? NSDictionary)
        #expect(requests.contains(object))
    }

    let dollars = try #require(directory.units.first { $0.nativeCode == "USD" })
    let render = { (coefficient: String, scale: Int) in
        AmountText.render(try JSONDecoder().decode(Amount.self, from: Data("""
        {"coefficient": "\(coefficient)", "scale": \(scale), "unit_id": "\(dollars.unitID.uuidString)"}
        """.utf8)), unit: dollars)
    }
    #expect(try render("170141183460469231731687303715884105727", 2) == "1701411834604692317316873037158841057.27 USD")
    #expect(try render("-5", 2) == "-0.05 USD")
    #expect(try render("94125", 1) == "9412.50 USD")

    // The fixture holds no query, so the link answers `failed(1)`, and the
    // reading keeps only the earlier commit.
    let failed = await read.query(positionQuery, effectiveEnd: readEnd)
    #expect(failed == .notCurrent(.failed(1), lastCommit: 5))
    let all = await link.requests
    #expect(all.count == sent.count + 1)
}

@Test func cur_037_4() async throws {
    let reasons: [(OwnerAnswer, NotCurrent)] = [
        (.locked, .locked),
        (.connectionLost, .offline(.connectionLost)),
        (.disconnected, .offline(.disconnected)),
        (.resultUnknown, .resultUnknown),
        (.failed(4), .failed(4)),
        (positionAnswer(through: 3, head: 3, health: "integrity_failed"), .integrityFailed),
        (positionAnswer(through: 3, head: 3, health: "recovery_in_progress"), .recovering),
        (refusalAnswer("integrity_failure", "recover"), .integrityFailed),
        (positionAnswer(through: 3, head: 3, kind: "Unheard"), .unreadable),
    ]
    for (failure, reason) in reasons {
        let link = ScriptedLink([directoryPage(through: 3, head: 3), positionAnswer(through: 3, head: 3), failure])
        let read = ReadClient(link: link, clock: readClock)
        let first = await read.query(positionQuery, effectiveEnd: readEnd)
        guard case .current(let value, let basis, let health) = first else {
            Issue.record("first reading \(first)")
            continue
        }
        #expect(value.amount.coefficient == "94125" && basis.throughCommit == 3 && health == [.healthy])
        let second = await read.query(positionQuery, effectiveEnd: readEnd)
        #expect(second == .notCurrent(reason, lastCommit: 3))
        #expect(second.value == nil)
        #expect(second.action == (reason == .locked ? .unlock : .retry))
    }

    // An answer at a basis before its `processed_head` is historical. The
    // query's basis names the directory's dataset, commit and versions, the
    // effective end and the clock's instant.
    let link = ScriptedLink([directoryPage(through: 4, head: 5), positionAnswer(through: 4, head: 5)])
    let older = await ReadClient(link: link, clock: readClock).query(positionQuery, effectiveEnd: readEnd)
    guard case .historical(_, let basis, let head) = older else {
        Issue.record("reading \(older)")
        return
    }
    #expect(basis.throughCommit == 4 && head == 5 && older.action == .refresh)
    let expected = Data("""
    {"kind": "Query", "value": {"kind": "QueryPosition", "value": {"scope": {"kind": "All"},
     "basis": {"dataset_id": "\(readDataset)", "through_commit": "4",
      "effective_scope": {"start": null, "end": "2026-11-30", "basis": "Effective"},
      "evaluation_instant": "2027-01-15T08:00:00Z", "query_semantics_version": 1,
      "selection_policy_version": 1, "unit_catalog_version": 1}}}}
    """.utf8)
    let sent = await link.sent
    #expect(sent.count == 2)
    #expect(try jsonObject(sent[1]) == jsonObject(expected))
}

@Test func cur_037_capability_renewal() async throws {
    // A renewed session answers the same query once more.
    let renewed = ScriptedLink([
        directoryPage(through: 3, head: 3), refusalAnswer("unauthorized", "authenticate"),
        positionAnswer(through: 3, head: 3),
    ])
    let reading = await ReadClient(link: renewed, clock: readClock).query(positionQuery, effectiveEnd: readEnd)
    guard case .current = reading else {
        Issue.record("reading \(reading)")
        return
    }
    let (renewedSent, renewedConnects) = (await renewed.sent, await renewed.connects)
    #expect(renewedConnects == 1 && renewedSent.count == 3 && renewedSent[2] == renewedSent[1])

    // A second refusal ends the read with no third send.
    let refused = ScriptedLink([
        directoryPage(through: 3, head: 3), refusalAnswer("unauthorized", "authenticate"),
        refusalAnswer("unauthorized", "authenticate"),
    ])
    let denied = await ReadClient(link: refused, clock: readClock).query(positionQuery, effectiveEnd: readEnd)
    guard case .notCurrent(.refused(let error), let commit) = denied else {
        Issue.record("reading \(denied)")
        return
    }
    #expect(error.errorClass == .unauthorized && error.nextAction == .authenticate)
    #expect(commit == 3 && denied.value == nil && denied.action == .refresh)
    let (refusedSent, refusedConnects) = (await refused.sent, await refused.connects)
    #expect(refusedConnects == 1 && refusedSent.count == 3)

    // A stale basis reads the directory once and queries once at its head.
    let stale = ScriptedLink([
        directoryPage(through: 3, head: 3), refusalAnswer("stale_basis", "refresh_basis"),
        directoryPage(through: 4, head: 4), positionAnswer(through: 4, head: 4),
    ])
    let moved = await ReadClient(link: stale, clock: readClock).query(positionQuery, effectiveEnd: readEnd)
    guard case .current(_, let basis, _) = moved else {
        Issue.record("reading \(moved)")
        return
    }
    let (staleSent, staleConnects) = (await stale.sent, await stale.connects)
    #expect(basis.throughCommit == 4 && staleSent.count == 4 && staleConnects == 0)
    #expect(try jsonObject(staleSent[2]) == jsonObject(DirectoryRequest.encoded(pageCursor: nil)))
    #expect(try jsonObject(staleSent[3]).value(forKeyPath: "value.value.basis.through_commit") as? String == "4")
}
#endif
