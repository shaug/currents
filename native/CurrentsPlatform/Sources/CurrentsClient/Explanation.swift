import Foundation
import Observation

/// The explanation the evidence view shows. Only `load(component:at:)`
/// changes `reading`.
@MainActor @Observable
public final class ExplanationModel {
    public private(set) var reading: Reading<ExplanationV1> = .loading

    @ObservationIgnored private let read: ReadClient

    public init(read: ReadClient) {
        self.read = read
    }

    /// Sends `Explain` for `component` at `basis`, the basis of the position
    /// the owner opened it from.
    public func load(component: UUID, at basis: ReadBasis) async {
        reading = .loading
        let query = ReadQuery<ExplanationV1>(kind: "Explain", fields: ["component": component.uuidString.lowercased()])
        reading = await read.query(query, at: basis)
    }
}

extension ExplanationV1 {
    /// The nodes one relationship joins, in node order. The last group, with
    /// no relationship, holds the nodes no edge joins.
    public struct Group: Identifiable, Sendable {
        public let relationship: Edge.Relationship?
        public let nodes: [Node]

        public var id: String { relationship?.rawValue ?? "unjoined" }
    }

    /// A group for each relationship, in the order of its first edge.
    public var groups: [Group] {
        var groups: [Group] = []
        for edge in edges where !groups.contains(where: { $0.relationship == edge.relationship }) {
            let joined = Set(edges.filter { $0.relationship == edge.relationship }.flatMap { [$0.from, $0.to] })
            groups.append(Group(relationship: edge.relationship, nodes: nodes.filter { joined.contains($0.id) }))
        }
        let unjoined = nodes.filter { node in !edges.contains { $0.from == node.id || $0.to == node.id } }
        return unjoined.isEmpty ? groups : groups + [Group(relationship: nil, nodes: unjoined)]
    }
}

extension ExplanationV1.Node {
    /// The node's kind and summary, such as "Evidence: selected balance as of
    /// 2026-11-05".
    public var text: String { "\(kind.rawValue): \(summary)" }
}
