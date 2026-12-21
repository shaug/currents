import CurrentsClient
import SwiftUI
import UniformTypeIdentifiers

/// An import: a file, a format the engine lists and its parameters, the
/// source's name and the coverage the owner states, if any. Import stages
/// the file, then closes and previews it; the approval sheet does the rest.
/// When staging stops, the sheet stays open and says why.
struct ImportView: View {
    @Bindable var model: ImportModel
    let close: () -> Void
    @State private var file: URL?
    @State private var choosing = false
    @State private var staging = false

    var body: some View {
        Form {
            HStack {
                Text(file?.lastPathComponent ?? "No file chosen")
                Button("Choose File…") { choosing = true }
            }
            Picker("Format", selection: $model.kind) {
                Text("None").tag(String?.none)
                ForEach(model.formats, id: \.kind) { Text($0.kind).tag(Optional($0.kind)) }
            }
            switch model.format?.parameters {
            case .unit:
                Picker("Parser version", selection: $model.parserVersion) {
                    Text("None").tag(String?.none)
                    ForEach(model.format?.parserVersions ?? [], id: \.self) { Text($0).tag(Optional($0)) }
                }
                Picker("Currency", selection: $model.currency) {
                    Text("None").tag(UUID?.none)
                    ForEach(model.currencies, id: \.unitID) { Text($0.nativeCode).tag(Optional($0.unitID)) }
                }
            case .rates:
                Section("Currencies") {
                    ForEach(model.currencies, id: \.unitID) { unit in
                        Toggle(unit.nativeCode, isOn: Binding { model.rateCurrencies.contains(unit.unitID) } set: {
                            if $0 { model.rateCurrencies.insert(unit.unitID) } else { model.rateCurrencies.remove(unit.unitID) }
                        })
                    }
                }
            case .holdings, nil:
                EmptyView()
            }
            TextField("Source", text: $model.source)
            Picker("Coverage", selection: $model.coverageStatus) {
                Text("None stated").tag(ImportModel.CoverageStatus?.none)
                ForEach(ImportModel.CoverageStatus.allCases, id: \.self) { Text($0.rawValue).tag(Optional($0)) }
            }
            if model.coverageStatus != nil {
                TextField("Covers from", text: day(\.coverageStart), prompt: Text("YYYY-MM-DD"))
                TextField("Covers through", text: day(\.coverageEnd), prompt: Text("YYYY-MM-DD"))
            }
            if let problem = model.problem {
                Text(problem)
            }
            HStack {
                Button("Cancel", action: close)
                    .keyboardShortcut(.cancelAction)
                Button("Import") { Task { await importFile() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(file == nil || !model.ready || staging)
            }
        }
        .padding()
        .fileImporter(isPresented: $choosing, allowedContentTypes: [.data]) { file = try? $0.get() }
    }

    /// Stages the chosen file and, once the owner holds all of it, closes
    /// and previews the import.
    private func importFile() async {
        guard let file else { return }
        staging = true
        let scoped = file.startAccessingSecurityScopedResource()
        let held = await model.stage(file)
        if scoped { file.stopAccessingSecurityScopedResource() }
        staging = false
        guard held else { return }
        close()
        await model.publish()
    }

    /// A coverage day's text: the date as the engine writes it, which only
    /// a valid date sets.
    private func day(_ path: ReferenceWritableKeyPath<ImportModel, CivilDate?>) -> Binding<String> {
        Binding { model[keyPath: path]?.text ?? "" } set: { model[keyPath: path] = CivilDate(text: $0) }
    }
}
