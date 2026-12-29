import CurrentsTransport
import Foundation
import Observation

/// One page of a rules listing, which a `QueryRules` answers. Only the
/// vector of the listing the query named holds items.
public struct RulesPageV1: QueryOutput {
    public static let kind = "Rules"
    public let rules: [RuleV1]
    public let grants: [RuleGrantV1]
    public let nextCursor: String?

    private enum CodingKeys: String, CodingKey { case rules, grants, nextCursor = "next_cursor" }
}

/// A rule's current revision: in one account, or the whole dataset when
/// `account` is nil, legs whose source reports every `predicate` field get
/// `adoptedValue` for `field`, and a higher priority wins. A revision or a
/// copy sends the record back as the engine wrote it, changing only what it
/// changes.
public struct RuleV1: Decodable, Sendable {
    public let id: UUID, revision: RevisionV1, account: UUID?, priority: Int
    public let predicate: [UnadoptedRowV1.ReportedField]
    public let field: OrganizeField, adoptedValue: UUID
    let wire: JSONValue

    private enum Key: String, CodingKey { case id, revision, scope, priority, predicate, field, adoptedValue = "adopted_value" }
    private enum Scope: String, CodingKey { case value }

    public init(from decoder: any Decoder) throws {
        let rule = try decoder.container(keyedBy: Key.self)
        (id, revision) = (try rule.decode(UUID.self, forKey: .id), try rule.decode(RevisionV1.self, forKey: .revision))
        account = try rule.nestedContainer(keyedBy: Scope.self, forKey: .scope).decodeIfPresent(UUID.self, forKey: .value)
        priority = try rule.decode(Int.self, forKey: .priority)
        predicate = try rule.decode([UnadoptedRowV1.ReportedField].self, forKey: .predicate)
        guard let field = OrganizeField(rawValue: try rule.decode(String.self, forKey: .field)) else {
            throw DecodingError.dataCorruptedError(forKey: .field, in: rule, debugDescription: "unknown field")
        }
        (self.field, adoptedValue) = (field, try rule.decode(UUID.self, forKey: .adoptedValue))
        wire = try JSONValue(from: decoder)
    }
}

/// A grant's current revision: it lets the rule evaluator adopt version
/// `ruleVersion` of rule `rule` on legs of `accounts`. Its second revision
/// revokes it.
public struct RuleGrantV1: Decodable, Sendable {
    public let id: UUID, revision: RevisionV1, rule: UUID, ruleVersion: Int, accounts: [UUID]
    let wire: JSONValue

    public var revoked: Bool { revision.version > 1 }

    private enum Key: String, CodingKey { case id, revision, rule = "rule_id", ruleVersion = "rule_version", accounts }

    public init(from decoder: any Decoder) throws {
        let grant = try decoder.container(keyedBy: Key.self)
        (id, revision) = (try grant.decode(UUID.self, forKey: .id), try grant.decode(RevisionV1.self, forKey: .revision))
        (rule, ruleVersion) = (try grant.decode(UUID.self, forKey: .rule), try grant.decode(Int.self, forKey: .ruleVersion))
        accounts = try grant.decode([UUID].self, forKey: .accounts)
        wire = try JSONValue(from: decoder)
    }
}

/// Lists the owner's organization rules and grants, and makes, revises,
/// copies, grants and revokes them. Each change previews one `SetRule` or
/// `SetRuleGrant` through `CommandFlow`, and the approval sheet does the
/// rest. A revision changes only a rule's value (C10), so another priority
/// is a copy: a new rule, which leaves the old one in place.
@MainActor @Observable
public final class RulesModel {
    /// Every rule and grant, read at one basis.
    public private(set) var listing: Reading<RulesPageV1> = .loading
    /// The register leg a new rule starts from: its account and the
    /// description its source reported.
    public var leg: HistoryItemV1?

    @ObservationIgnored private let read: ReadClient
    @ObservationIgnored private let directory: DirectoryModel
    @ObservationIgnored private let flow: CommandFlow
    @ObservationIgnored private let newID: () -> UUID
    @ObservationIgnored private var end: CivilDate?
    @ObservationIgnored private var pending = false

    /// `newID` gives each new rule and grant revision its ID.
    public init(read: ReadClient, directory: DirectoryModel, flow: CommandFlow, newID: @escaping () -> UUID = UUID.init) {
        (self.read, self.directory, self.flow, self.newID) = (read, directory, flow, newID)
    }

    /// Reads every page of the `Rules` listing and then of the `Grants`
    /// listing, all at the first page's basis, whose effective scope ends on
    /// `effectiveEnd`.
    public func load(effectiveEnd: CivilDate) async {
        end = effectiveEnd
        var pages: [RulesPageV1] = []
        var last: Reading<RulesPageV1> = .loading
        listings: for listed in ["Rules", "Grants"] {
            var cursor: String?
            repeat {
                let query = ReadQuery<RulesPageV1>(kind: "QueryRules", fields: ["listing": listed, "page_cursor": cursor as any Sendable])
                last = if let basis = last.basis { await read.query(query, at: basis) } else {
                    await read.query(query, effectiveEnd: effectiveEnd)
                }
                guard let page = last.value else { break listings }
                pages.append(page)
                cursor = page.nextCursor
            } while cursor != nil
        }
        listing = last.map { _ in RulesPageV1(rules: pages.flatMap(\.rules), grants: pages.flatMap(\.grants), nextCursor: nil) }
    }

    /// Previews a new rule from `leg`: legs whose source reports the same
    /// description, in its account or the whole dataset, get `value` for
    /// `field` at `priority`. It sends nothing without a leg whose
    /// description is known. It answers whether the preview waits for
    /// approval.
    public func make(_ field: OrganizeField, value: UUID, priority: Int, wholeDataset: Bool) async -> Bool {
        guard let leg, let description = leg.values.description.known else { return false }
        let id = newID()
        let scope: [String: Any] = wholeDataset ? ["kind": "Dataset"] : ["kind": "Account", "value": Self.text(leg.account)]
        let predicate: [String: Any] = ["name": "description", "value": ["state": "Known", "value": description]]
        return await send("SetRule", [
            "id": Self.text(id), "revision": Self.revision(id, 1, prior: nil), "scope": scope, "priority": priority,
            "predicate": [predicate], "field": field.rawValue, "adopted_value": Self.text(value)
        ])
    }

    /// Previews the revision of `rule` that gives `value` instead, naming
    /// `rule` as its prior. It keeps every other field.
    public func revise(_ rule: RuleV1, value: UUID) async -> Bool {
        let id = newID()
        let revision = Self.revision(rule.revision.identity, rule.revision.version + 1, prior: rule.id)
        return await send("SetRule", Self.edit(rule.wire, ["id": Self.text(id), "revision": revision, "adopted_value": Self.text(value)]))
    }

    /// Previews a new rule with `rule`'s scope, predicate, field and value
    /// at `priority`.
    public func copy(_ rule: RuleV1, priority: Int) async -> Bool {
        let id = newID()
        return await send("SetRule", Self.edit(rule.wire, ["id": Self.text(id), "revision": Self.revision(id, 1, prior: nil), "priority": priority]))
    }

    /// Previews a grant of `rule`'s listed version on `accounts`, for its
    /// field.
    public func grant(_ rule: RuleV1, on accounts: [UUID]) async -> Bool {
        let id = newID()
        return await send("SetRuleGrant", [
            "id": Self.text(id), "revision": Self.revision(id, 1, prior: nil), "rule_id": Self.text(rule.revision.identity),
            "rule_version": rule.revision.version, "accounts": accounts.map(Self.text), "conditions": [Any](),
            "operation_kinds": [rule.field.rawValue]
        ])
    }

    /// Previews the revision that revokes `grant` and changes nothing else.
    public func revoke(_ grant: RuleGrantV1) async -> Bool {
        let id = newID()
        let revision = Self.revision(grant.revision.identity, grant.revision.version + 1, prior: grant.id)
        return await send("SetRuleGrant", Self.edit(grant.wire, ["id": Self.text(id), "revision": revision]))
    }

    /// Once this model's command commits, drops the leg, reads the directory
    /// and the listings again and answers true. Once it ends without
    /// committing, it answers false.
    @discardableResult public func afterCommand() async -> Bool {
        guard pending else { return false }
        switch flow.state {
        case .committed:
            (pending, leg) = (false, nil)
            await directory.load()
            if let end { await load(effectiveEnd: end) }
            return true
        case .idle, .stopped, .notCommitted, .unapproved:
            pending = false
        default:
            break
        }
        return false
    }

    /// Previews the operation `kind` with `value`, and answers whether the
    /// preview waits for approval.
    private func send(_ kind: String, _ value: [String: Any]) async -> Bool {
        guard ![.sending, .approving, .pending, .outcomeUnknown].contains(flow.state) else { return false }
        pending = true
        await flow.preview((try? JSONSerialization.data(withJSONObject: ["kind": kind, "value": value])) ?? Data())
        return flow.state == .previewed
    }

    /// The record `wire` as the engine wrote it, with `changes` in place of
    /// its fields.
    private static func edit(_ wire: JSONValue, _ changes: [String: Any]) -> [String: Any] {
        ((wire.json as? [String: Any]) ?? [:]).merging(changes) { $1 }
    }

    /// A `RevisionV1` of the record `identity` names.
    private static func revision(_ identity: UUID, _ version: Int, prior: UUID?) -> [String: Any] {
        ["identity": text(identity), "version": version, "prior": prior.map(text) ?? NSNull()]
    }

    /// A UUID as the engine writes it.
    private static func text(_ id: UUID) -> String { id.uuidString.lowercased() }
}
