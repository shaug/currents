import CurrentsClient
import CurrentsTransport
import SwiftUI

/// The Rules sheet: a new rule from the register's leg, each rule with a
/// new value, a copy at another priority or a grant on chosen accounts, and
/// each grant with Revoke. While a command is out it shows the approval
/// sheet in its place, which lists the legs a rule leaves alone and the
/// legs where it meets another rule of equal priority.
struct RulesView: View {
    @Bindable var model: RulesModel
    let flow: CommandFlow
    let directory: Directory?
    let legName: (UUID) -> String
    /// Runs the reading's action and reads the listings again.
    let perform: (ReadingAction) -> Void
    let close: () -> Void
    @State private var field = OrganizeField.category
    @State private var value: UUID?
    @State private var priority = "10"
    @State private var wholeDataset = false
    /// The rule the Change, Copy and Grant controls act on, and the accounts
    /// a grant covers.
    @State private var chosen: UUID?
    @State private var accounts: Set<UUID> = []

    var body: some View {
        if flow.state != .idle {
            ApprovalSheet(flow: flow, directory: directory, legName: legName)
        } else {
            Form {
                if let leg = model.leg {
                    Section("New rule") { newRule(leg) }
                }
                Section("Rules") {
                    ForEach(listing?.rules ?? [], id: \.id) { Text(line($0)) }
                    if let rule = listing?.rules.first(where: { $0.id == chosen }) { edit(rule) }
                    Picker("Rule", selection: $chosen) {
                        Text("None").tag(UUID?.none)
                        ForEach(listing?.rules ?? [], id: \.id) { Text(line($0)).tag(Optional($0.id)) }
                    }
                }
                Section("Grants") {
                    ForEach(listing?.grants ?? [], id: \.id) { grant in
                        HStack {
                            Text(line(grant))
                            if !grant.revoked {
                                Button("Revoke") { Task { _ = await model.revoke(grant) } }
                            }
                        }
                    }
                }
                ReadingStateView(reading: model.listing, perform: perform)
                Button("Done", action: close)
                    .keyboardShortcut(.cancelAction)
            }
            .padding()
        }
    }

    /// The listings, once read.
    private var listing: RulesPageV1? { model.listing.value }

    /// The field, value, priority and scope of a rule from `leg`.
    @ViewBuilder private func newRule(_ leg: HistoryItemV1) -> some View {
        Text("Legs whose description reads \"\(leg.values.description.known ?? "unknown")\"")
        Picker("Field", selection: $field) {
            ForEach(OrganizeField.allCases, id: \.self) { Text($0.rawValue).tag($0) }
        }
        .onChange(of: field) { value = nil }
        valuePicker(field)
        TextField("Priority", text: $priority)
        Toggle("Whole dataset", isOn: $wholeDataset)
        Button("Make Rule") {
            guard let value, let priority = Int(priority) else { return }
            Task { _ = await model.make(field, value: value, priority: priority, wholeDataset: wholeDataset) }
        }
        .keyboardShortcut(.defaultAction)
        .disabled(value == nil || Int(priority) == nil || leg.values.description.known == nil)
    }

    /// Change the chosen rule's value, make a copy of it at another priority,
    /// or grant it on the chosen accounts.
    @ViewBuilder private func edit(_ rule: RuleV1) -> some View {
        valuePicker(rule.field)
        Button("Change Value") {
            guard let value else { return }
            Task { _ = await model.revise(rule, value: value) }
        }
        .disabled(value == nil || value == rule.adoptedValue)
        TextField("Priority", text: $priority)
        Button("Make a Copy with Priority \(priority)") {
            guard let priority = Int(priority) else { return }
            Task { _ = await model.copy(rule, priority: priority) }
        }
        .disabled(Int(priority).map { $0 == rule.priority } ?? true)
        ForEach(directory?.accounts ?? []) { account in
            Toggle(account.displayName, isOn: Binding { accounts.contains(account.id) } set: { on in
                accounts.remove(account.id)
                if on { accounts.insert(account.id) }
            })
        }
        Button("Grant") {
            let chosen = (directory?.accounts ?? []).map(\.id).filter { accounts.contains($0) }
            Task { _ = await model.grant(rule, on: chosen) }
        }
        .disabled(accounts.isEmpty)
    }

    /// A picker of the directory's names for `field`.
    private func valuePicker(_ field: OrganizeField) -> some View {
        Picker("Value", selection: $value) {
            Text("None").tag(UUID?.none)
            ForEach(names(field), id: \.id) { Text($0.text).tag(Optional($0.id)) }
        }
    }

    /// The directory's names for `field`.
    private func names(_ field: OrganizeField) -> [DirectoryOrganization] {
        switch field {
        case .party: directory?.parties ?? []
        case .category: directory?.categories ?? []
        case .tag: directory?.tags ?? []
        }
    }

    /// A rule as one line, such as "Category Synthetic groceries when
    /// description is SYNTHETIC MARKET, in Synthetic checking, priority 10,
    /// version 1".
    private func line(_ rule: RuleV1) -> String {
        let value = names(rule.field).first { $0.id == rule.adoptedValue }?.text ?? rule.adoptedValue.uuidString.lowercased()
        let when = rule.predicate.map { "\($0.name) is \($0.value.known ?? "unknown")" }.joined(separator: " and ")
        return "\(rule.field.rawValue) \(value) when \(when), in \(rule.account.map(account) ?? "the whole dataset"), "
            + "priority \(rule.priority), version \(rule.revision.version)"
    }

    /// A grant as one line: its rule, version, accounts and whether it is
    /// revoked.
    private func line(_ grant: RuleGrantV1) -> String {
        let rule = listing?.rules.first { $0.revision.identity == grant.rule }.map(line) ?? grant.rule.uuidString.lowercased()
        let state = grant.revoked ? "Revoked" : "Active"
        return "\(state): version \(grant.ruleVersion) of \(rule), on \(grant.accounts.map(account).joined(separator: ", "))"
    }

    /// The account's name, or its ID when the directory does not list it.
    private func account(_ id: UUID) -> String {
        directory?.accounts.first { $0.id == id }?.displayName ?? id.uuidString.lowercased()
    }
}
