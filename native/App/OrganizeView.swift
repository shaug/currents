import CurrentsClient
import CurrentsTransport
import SwiftUI

/// The Organize sheet: sets the selected legs' party, category or tags,
/// clears one, or splits each leg's category by amounts or by shares. While
/// a change is out it shows the approval sheet in its place, and a refused
/// change keeps the editor open with the refusal.
struct OrganizeView: View {
    @Bindable var model: OrganizationModel
    let flow: CommandFlow
    let directory: Directory?
    let legName: (UUID) -> String
    let close: () -> Void
    @State private var field = OrganizeField.category
    @State private var choice: UUID?
    @State private var tags: Set<UUID> = []
    @State private var splitting = false

    var body: some View {
        if flow.state != .idle {
            ApprovalSheet(flow: flow, directory: directory, legName: legName)
        } else {
            Form {
                Text(verbatim: model.legs.count == 1 ? "1 leg selected" : "\(model.legs.count) legs selected")
                Picker("Field", selection: $field) {
                    ForEach(OrganizeField.allCases, id: \.self) { Text($0.rawValue).tag($0) }
                }
                if splitting {
                    splitEditor
                } else if field == .tag {
                    ForEach(names, id: \.id) { tag in
                        Toggle(tag.text, isOn: Binding { tags.contains(tag.id) } set: { on in
                            tags.remove(tag.id)
                            if on { tags.insert(tag.id) }
                        })
                    }
                } else {
                    Picker(field.rawValue, selection: $choice) {
                        Text("None").tag(UUID?.none)
                        ForEach(names, id: \.id) { Text($0.text).tag(Optional($0.id)) }
                    }
                }
                if let refusal = model.refusal {
                    Text(refusal)
                        .accessibilityLabel(refusal)
                }
                HStack {
                    Button("Done", action: close)
                        .keyboardShortcut(.cancelAction)
                    Button("Clear") { Task { await model.clear(field) } }
                    if field == .category {
                        Toggle("Split", isOn: $splitting)
                    }
                    Button(splitting ? "Split" : "Set") { Task { await apply() } }
                    .keyboardShortcut(.defaultAction)
                }
            }
            .padding()
            .onChange(of: field) { (choice, tags, splitting) = (nil, [], false) }
        }
    }

    /// Splits the selected legs, or sets the chosen names on them.
    private func apply() async {
        guard !splitting else {
            _ = await model.split()
            return
        }
        let chosen: [UUID] = field == .tag ? names.map(\.id).filter { tags.contains($0) } : choice.map { [$0] } ?? []
        await model.set(field, to: chosen)
    }

    /// One row per category: its category and its amount or share.
    @ViewBuilder private var splitEditor: some View {
        Toggle("By shares", isOn: $model.byShares)
        ForEach(model.portions.indices, id: \.self) { index in
            HStack {
                Picker("Category", selection: $model.portions[index].category) {
                    Text("None").tag(UUID?.none)
                    ForEach(directory?.categories ?? [], id: \.id) { Text($0.text).tag(Optional($0.id)) }
                }
                TextField(model.byShares ? "Share" : "Amount", text: $model.portions[index].text,
                          prompt: Text(model.byShares ? "Such as 1/2" : "Such as 60.00"))
            }
        }
        Button("Add Category") { model.portions.append(SplitPortion()) }
    }

    /// The directory's names for the chosen field.
    private var names: [DirectoryOrganization] {
        switch field {
        case .party: directory?.parties ?? []
        case .category: directory?.categories ?? []
        case .tag: directory?.tags ?? []
        }
    }
}
