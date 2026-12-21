#if os(macOS)
import CurrentsClient
import CurrentsTransport
import Foundation
import Testing

// CUR-038: a file import over the import journey the Rust test
// `cur_038_import_fixture` records, and over a fake link that answers each
// staged chunk itself. These tests open no dataset.

/// A helper that approves every preview.
private struct Approving: ApprovalLauncher {
    func run(session: UUID, command: UUID) async -> HelperOutcome { .approved }
}

/// The JSON object in `data`.
private func object(_ data: Data) -> NSDictionary? {
    try? JSONSerialization.jsonObject(with: data) as? NSDictionary
}

/// The import journey's file.
private let journey = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../fixtures/native/v1/import-journey.json").standardized

/// A new file in the temporary folder that holds `bytes`.
private func file(_ bytes: Data) throws -> URL {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("cur-038-import-\(UUID().uuidString).csv")
    try bytes.write(to: url)
    return url
}

/// A link that answers each `StageEvidence` with the bytes sent so far, or
/// the `held` bytes it kept from an earlier try when those are more, or
/// with `short` once a chunk after the first arrives. It answers each
/// `Preview` with `preview` when one is given, and passes every other
/// request to the import journey's fixture. It records what it sends.
private actor StagingLink: OwnerLink {
    private let fixture: FixtureLink
    private let short: UInt64?
    private let held: UInt64
    private let preview: Data?
    private(set) var sent: [Data] = []

    init(short: UInt64? = nil, held: UInt64 = 0, preview: String? = nil) throws {
        (fixture, self.short, self.held) = (try FixtureLink(contentsOf: journey), short, held)
        self.preview = preview.map { Data($0.utf8) }
    }

    func connect() async throws -> UUID { await fixture.connect() }
    var session: UUID? { get async { await fixture.session } }
    func create() -> SetupCode { .alreadyOpen }
    func unlock(reason: String) -> SetupCode { .alreadyOpen }

    func send(_ request: Data) async -> OwnerAnswer {
        sent.append(request)
        let kind = object(request)?["kind"] as? String
        if kind == "Preview", let preview { return .response(preview) }
        guard kind == "StageEvidence", let chunk = object(request)?["value"] as? NSDictionary,
              let file = chunk["file"] as? String, let offset = UInt64(chunk["offset"] as? String ?? ""),
              let bytes = chunk["bytes"] as? String
        else { return await fixture.send(request) }
        let received = offset > 0 && short != nil ? short! : max(held, offset + UInt64(bytes.count / 2))
        return .response(Data(#"{"kind":"Staged","value":{"file":"\#(file)","received":"\#(received)"}}"#.utf8))
    }
}

/// The `value` of each request of `kind` in `sent`, in order.
private func values(_ sent: [Data], _ kind: String) -> [NSDictionary] {
    sent.compactMap(object).filter { $0["kind"] as? String == kind }.compactMap { $0["value"] as? NSDictionary }
}

/// A directory read over `link`, and an import model whose CSV form
/// names parser version 1, USD and `source`.
@MainActor private func csvImport(_ link: any OwnerLink, source: String) async throws -> (ImportModel, CommandFlow) {
    let read = ReadClient(link: link, clock: { Date(timeIntervalSince1970: 1_794_744_000) })
    let directory = DirectoryModel(read: read)
    let flow = CommandFlow(read: read, link: link, launcher: Approving())
    let model = ImportModel(read: read, directory: directory, flow: flow)
    await directory.load()
    let usd = try #require(model.currencies.first { $0.nativeCode == "USD" })
    await model.loadFormats(effectiveEnd: CivilDate(year: 2026, month: 11, day: 15))
    (model.kind, model.parserVersion, model.currency, model.source) = ("SyntheticCsv", "1", usd.unitID, source)
    return (model, flow)
}

@MainActor @Test func cur_038_import() async throws {
    let pairs = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: journey)) as? [NSDictionary])
    let recorded = pairs.compactMap { $0["request"] as? NSDictionary }
    let link = try FixtureLink(contentsOf: journey)
    // The import's receipt ID, then the connection ID it names.
    #expect(link.commands.count == 1 && link.records.count == 2)
    let instant = try #require(link.instant)
    let read = ReadClient(link: link, clock: { instant })
    let directory = DirectoryModel(read: read)
    var commands = link.commands.makeIterator(), records = link.records.makeIterator()
    let flow = CommandFlow(read: read, link: link, launcher: Approving(), newID: { commands.next() ?? UUID() })
    let model = ImportModel(read: read, directory: directory, flow: flow, newID: { records.next() ?? UUID() })
    let end = try #require(link.end)
    await directory.load()

    // The picker lists the `Unit` and `Rates` formats in the answer's order
    // and no `Holdings` format.
    await model.loadFormats(effectiveEnd: end)
    #expect(model.formats.map(\.kind) == ["SyntheticCsv", "SyntheticManual", "InertText", "SyntheticRates"])
    #expect(model.formats.map(\.parameters) == [.unit, .unit, .unit, .rates])
    #expect(model.formats.first?.parserVersions == ["1", "2"])

    // Importing the CSV as SyntheticCsv, parser version 1, USD, source
    // "synthetic" sends one chunk, one `Preview` and, once the helper
    // approves, one `Submit`.
    let usd = try #require(model.currencies.first { $0.nativeCode == "USD" })
    (model.kind, model.parserVersion, model.currency, model.source) = ("SyntheticCsv", "1", usd.unitID, "synthetic")
    #expect(model.ready)
    let staged = try #require(recorded.first { $0["kind"] as? String == "StageEvidence" }?.value(forKeyPath: "value.bytes") as? String)
    let csv = Data(stride(from: 0, to: staged.count, by: 2).map { i in
        UInt8(staged[staged.index(staged.startIndex, offsetBy: i) ..< staged.index(staged.startIndex, offsetBy: i + 2)], radix: 16)!
    })
    #expect(await model.stage(try file(csv)))
    await model.publish()
    #expect(flow.state == .previewed)
    await flow.approve()
    #expect(flow.state == .committed(2))
    #expect(await model.afterCommand())
    let publish = try #require(await link.requests.compactMap(object).first { $0["kind"] as? String == "Preview" })
    let operation = try #require(publish.value(forKeyPath: "value.operation.value") as? NSDictionary)
    #expect(operation.value(forKeyPath: "staged.context.source.connection_id") as? String == "0e51f370-b039-5566-9cb3-605cc992ad1e")
    // It names no row count.
    #expect(Set(operation.allKeys as? [String] ?? []) == ["staged_batch_digest", "receipt", "checkpoint", "staged"])
    let context = try #require(operation.value(forKeyPath: "staged.context") as? NSDictionary)
    #expect(Set(context.allKeys as? [String] ?? []) == ["source", "captured_at", "coverage"])

    // `QueryUnadopted` afterwards lists the file's row.
    let unadopted = ReadQuery<Unadopted>(kind: "QueryUnadopted", fields: ["page_cursor": String?.none as any Sendable])
    let rows = try #require(await read.query(unadopted, effectiveEnd: end).value?.rows)
    #expect(rows.count == 1)
    let sent = await link.requests.compactMap(object)
    #expect(sent.map { $0["kind"] as? String } == ["Directory", "Query", "StageEvidence", "Preview", "Submit", "Directory", "Query"])
    #expect(sent == recorded)
    #expect(model.source.isEmpty)

    try await connections()
    try await chunks()
    try await refused()
}

/// One page of unadopted rows, by observation.
private struct Unadopted: QueryOutput {
    static let kind = "Unadopted"
    struct Row: Decodable, Sendable { let observation: UUID }
    let rows: [Row]
}

/// Two imports from "Synthetic bank" over a fake link.
@MainActor private func connections() async throws {
    // Two imports from "Synthetic bank" send the same connection ID: the
    // UUID version 5 of that name in Currents' namespace.
    let link = try StagingLink()
    let (model, _) = try await csvImport(link, source: "Synthetic bank")
    let url = try file(Data("original_id,amount,unit,effective,description\n".utf8))
    for _ in 0 ..< 2 {
        #expect(await model.stage(url))
        await model.publish()
    }
    let previews = values(await link.sent, "Preview")
    let ids = previews.map { $0.value(forKeyPath: "operation.value.staged.context.source.connection_id") as? String }
    #expect(ids == ["707f508f-2429-5955-a9e4-d1e5595fb321", "707f508f-2429-5955-a9e4-d1e5595fb321"])
    #expect(ImportModel.connectionID("Synthetic bank") == UUID(uuidString: "707f508f-2429-5955-a9e4-d1e5595fb321"))
}

/// A 600 KiB file over fake links.
@MainActor private func chunks() async throws {
    // A 600 KiB file goes in three chunks at offsets 0, 262,144 and 524,288.
    let link = try StagingLink()
    let (model, _) = try await csvImport(link, source: "Synthetic bank")
    #expect(await model.stage(try file(Data(repeating: 0x41, count: 600 * 1024))))
    let chunks = values(await link.sent, "StageEvidence")
    #expect(chunks.map { $0["offset"] as? String } == ["0", "262144", "524288"])
    #expect(chunks.map { ($0["bytes"] as? String ?? "").count / 2 } == [262_144, 262_144, 90_112])

    // When the second chunk's answer says the owner holds 100,000 bytes,
    // the app sends no third chunk and no preview, and says why.
    let short = try StagingLink(short: 100_000)
    let (stopped, flow) = try await csvImport(short, source: "Synthetic bank")
    #expect(await stopped.stage(try file(Data(repeating: 0x41, count: 600 * 1024))) == false)
    await stopped.publish()
    #expect(values(await short.sent, "StageEvidence").count == 2)
    #expect(values(await short.sent, "Preview").isEmpty)
    #expect(flow.state == .idle)
    #expect(stopped.problem == "Currents sent 524288 bytes of this file, but the owner holds 100000. Nothing was imported.")

    // When the owner already holds the whole file, as after a refused
    // preview, the first chunk's answer ends staging; when it kept part of
    // the file from an interrupted try, the next chunk starts where that
    // part ends. Either way the import goes on to its preview.
    for (kept, offsets) in [(614_400 as UInt64, ["0"]), (524_288, ["0", "524288"])] {
        let held = try StagingLink(held: kept)
        let (again, _) = try await csvImport(held, source: "Synthetic bank")
        #expect(await again.stage(try file(Data(repeating: 0x41, count: 600 * 1024))))
        #expect(values(await held.sent, "StageEvidence").map { $0["offset"] as? String } == offsets)
        await again.publish()
        #expect(values(await held.sent, "Preview").count == 1 && again.problem == nil)
    }
}

/// A preview the owner refuses over a fake link.
@MainActor private func refused() async throws {
    // When the owner refuses the preview, the approval sheet shows the
    // refusal and nothing is submitted.
    let refusal = #"{"kind":"Error","value":{"class":"invalid_reference","next_action":"correct_input","field":"profile","affected_scope":[],"detail":null}}"#
    let link = try StagingLink(preview: refusal)
    let (model, flow) = try await csvImport(link, source: "Synthetic bank")
    #expect(await model.stage(try file(Data("original_id,amount,unit,effective,description\n".utf8))))
    await model.publish()
    guard case .stopped(.refused(let refused)) = flow.state else {
        Issue.record("the preview was not refused: \(flow.state)")
        return
    }
    #expect(refused.errorClass == .invalidReference && refused.field == "profile")
    await flow.approve()
    #expect(values(await link.sent, "Submit").isEmpty)
    #expect(await model.afterCommand() == false)
    #expect(model.source == "Synthetic bank")
}
#endif
