import CryptoKit
import CurrentsTransport
import Foundation
import Observation

/// A file the owner imports: one format from those the engine lists, its
/// parameters and the source's name. Staging sends the file in
/// `StageEvidence` chunks; publishing previews one `PublishImport` of it
/// through `CommandFlow`, and the approval sheet does the rest. The model
/// stores no source settings and sends no row count.
@MainActor @Observable
public final class ImportModel {
    /// The coverage statuses an owner can state, as the engine names them.
    public enum CoverageStatus: String, CaseIterable, Sendable {
        case complete = "Complete", partial = "Partial", unknown = "Unknown"
    }

    /// The formats the picker offers: those the engine lists whose
    /// profile holds a unit or currencies, in its order.
    public private(set) var formats: [ImportFormatV1] = []
    /// The chosen format's kind, such as `SyntheticCsv`, or nil.
    public var kind: String?
    /// A `Unit` format's parser version.
    public var parserVersion: String?
    /// A `Unit` format's currency unit ID.
    public var currency: UUID?
    /// A `Rates` format's currency unit IDs.
    public var rateCurrencies: Set<UUID> = []
    /// The source's name, from which its connection ID follows.
    public var source = ""
    /// The coverage the owner states: a status, with an optional first and
    /// last day. With no status the import states no coverage.
    public var coverageStatus: CoverageStatus?
    public var coverageStart: CivilDate?
    public var coverageEnd: CivilDate?
    /// Why the last staging stopped, until the next one starts.
    public private(set) var problem: String?

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private let newID: () -> UUID
    /// The staged file's SHA-256 as lowercase hexadecimal.
    @ObservationIgnored private var staged: String?
    /// Whether the flow's command is this model's.
    @ObservationIgnored private var started = false

    /// The most bytes one `StageEvidence` chunk carries.
    public static let chunkBytes = 256 * 1024

    /// `newID` gives each import its receipt ID.
    public init(read: ReadClient, directory: DirectoryModel, flow: CommandFlow, newID: @escaping () -> UUID = UUID.init) {
        (self.read, self.directory, self.flow, self.newID) = (read, directory, flow, newID)
    }

    /// The chosen format, when the engine lists it.
    public var format: ImportFormatV1? { formats.first { $0.kind == kind } }

    /// The currency units the directory lists.
    public var currencies: [DirectoryUnit] {
        directory.reading.value?.units.filter { $0.kind == "Currency" } ?? []
    }

    /// Whether staging can start: a listed format with its parameters
    /// chosen from those listed, and a source name.
    public var ready: Bool {
        guard let format, !name.isEmpty else { return false }
        let listed = Set(currencies.map(\.unitID))
        return switch format.parameters {
        case .unit: parserVersion.map(format.parserVersions.contains) == true && currency.map(listed.contains) == true
        case .rates: !rateCurrencies.isEmpty && rateCurrencies.isSubset(of: listed)
        case .holdings: false
        }
    }

    /// Reads the formats the engine lists at a basis that ends on
    /// `effectiveEnd`, and keeps its `Unit` and `Rates` formats.
    public func loadFormats(effectiveEnd: CivilDate) async {
        let query = ReadQuery<ImportFormatsV1>(kind: "QueryImportFormats", fields: [:])
        let listed = await read.query(query, effectiveEnd: effectiveEnd).value?.formats ?? []
        formats = listed.filter { $0.parameters != .holdings }
    }

    /// Reads `file` and sends it in chunks of at most `chunkBytes`, in
    /// order, and answers whether the owner holds all of it. An answer that
    /// the owner holds the whole file, as it does for a file it staged
    /// before, ends staging early. When an answer's `received` is neither
    /// the file's length nor the count of bytes sent so far, or no answer
    /// comes, it sends nothing more and keeps why in `problem`.
    public func stage(_ file: URL) async -> Bool {
        (problem, staged) = (nil, nil)
        guard ready else { return false }
        guard let bytes = try? Data(contentsOf: file), !bytes.isEmpty else {
            problem = "Currents could not read this file, or it is empty. Nothing was imported."
            return false
        }
        let digest = ReadClient.hex(SHA256.hash(data: bytes))
        for offset in stride(from: 0, to: bytes.count, by: Self.chunkBytes) {
            let end = min(offset + Self.chunkBytes, bytes.count)
            let chunk = bytes.subdata(in: offset ..< end)
            switch await read.stage(file: digest, length: bytes.count, offset: offset, bytes: chunk) {
            case .success(let received) where received == UInt64(bytes.count):
                staged = digest
                return true
            case .success(let received) where received == UInt64(end):
                continue
            case .success(let received):
                problem = "Currents sent \(end) bytes of this file, but the owner holds \(received). Nothing was imported."
                return false
            case .failure(.refused(let refusal)):
                problem = "The owner refused this file (\(refusal.errorClass.rawValue)). Nothing was imported."
                return false
            case .failure:
                problem = "The owner gave no answer, so Currents stopped. Nothing was imported."
                return false
            }
        }
        staged = digest
        return true
    }

    /// Previews `PublishImport` of the staged file under a new receipt ID,
    /// with checkpoint `Absent`, the chosen profile and the context: the
    /// source's name and connection ID, the read client's instant as the
    /// capture instant, and the stated coverage. It sends nothing unless a
    /// file is staged.
    public func publish() async {
        guard let staged, ready, let profile else { return }
        let coverage: [Any] = coverageStatus.map { status in
            let scope: [String: Any] = [
                "start": coverageStart?.text ?? NSNull(), "end": coverageEnd?.text ?? NSNull(), "basis": "Effective"
            ]
            return [["scope": scope, "status": status.rawValue]]
        } ?? []
        let context: [String: Any] = [
            "source": ["source": name, "connection_id": text(Self.connectionID(name)), "device_id": NSNull()],
            "captured_at": read.now().formatted(.iso8601), "coverage": coverage
        ]
        let request: [String: Any] = [
            "staged_batch_digest": staged, "receipt": text(newID()), "checkpoint": ["state": "Absent"],
            "staged": ["profile": profile, "context": context]
        ]
        started = true
        let operation: [String: Any] = ["kind": "PublishImport", "value": request]
        await flow.preview((try? JSONSerialization.data(withJSONObject: operation)) ?? Data())
        await afterCommand()
    }

    /// Once this model's command commits, clears the form and the staged
    /// file, reads the directory again and answers true. Once the command
    /// ends without committing, it keeps the form and answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard started else { return false }
        switch flow.state {
        case .committed:
            (started, staged, source, coverageStatus, coverageStart, coverageEnd) = (false, nil, "", nil, nil, nil)
            await directory.load()
            return true
        case .idle, .stopped, .notCommitted, .unapproved:
            started = false
        default:
            break
        }
        return false
    }

    /// The connection ID of the source named `name`: the UUID version 5 of
    /// its UTF-8 bytes in the namespace `6f1d2c8e-4b7a-4e39-9a55-3c0e2d71b9a4`.
    public static func connectionID(_ name: String) -> UUID {
        let namespace = UUID(uuidString: "6f1d2c8e-4b7a-4e39-9a55-3c0e2d71b9a4")!
        var bytes = withUnsafeBytes(of: namespace.uuid) { Array($0) }
        bytes += Array(name.utf8)
        var hash = Array(Insecure.SHA1.hash(data: bytes).prefix(16))
        hash[6] = (hash[6] & 0x0f) | 0x50
        hash[8] = (hash[8] & 0x3f) | 0x80
        return hash.withUnsafeBytes { UUID(uuid: $0.load(as: uuid_t.self)) }
    }

    /// The source's name without surrounding spaces.
    private var name: String { source.trimmingCharacters(in: .whitespaces) }

    /// The chosen format's `ImportProfileV1`.
    private var profile: [String: Any]? {
        guard let format else { return nil }
        let value: [String: Any] = switch format.parameters {
        case .unit: ["parser_version": parserVersion ?? "", "unit": currency.map(text) ?? ""]
        case .rates: ["currencies": currencies.map(\.unitID).filter(rateCurrencies.contains).map(text)]
        case .holdings: [:]
        }
        return ["kind": format.kind, "value": value]
    }

    /// A UUID as the engine writes it.
    private func text(_ id: UUID) -> String { id.uuidString.lowercased() }
}
