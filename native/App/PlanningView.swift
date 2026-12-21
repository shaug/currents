import CurrentsClient
import SwiftUI

/// The plan under Forecasts: the commitments, the forecast assumptions and
/// the scenarios, each list with New and each row with Edit, which open its
/// editor. Save in an editor previews the record; once the owner previews
/// it, the editor closes and the approval sheet does the rest. When the
/// owner refuses it, the editor stays open, says why and marks the field the
/// refusal names.
struct PlanningView: View {
    let model: PlanningModel
    let directory: Directory?
    /// Whether the command flow holds no command, so New and Edit can open.
    let idle: Bool
    let today: CivilDate
    /// Runs the reading's action and reads the listings again.
    let perform: (ReadingAction) -> Void

    var body: some View {
        let plan = model.plan.value
        VStack(alignment: .leading, spacing: 8) {
            List {
                Section("Commitments") {
                    ForEach(plan?.commitments ?? [], id: \.id) { listed in
                        row(model.line(listed)) { model.open(.commitment(CommitmentForm(editing: listed))) }
                    }
                    Button("New Commitment…") { model.open(.commitment(CommitmentForm())) }.disabled(!idle)
                }
                Section("Assumptions") {
                    ForEach(plan?.assumptions ?? [], id: \.id) { listed in
                        row(model.line(listed)) { model.open(.assumption(AssumptionForm(editing: listed))) }
                    }
                    Button("New Assumption…") { model.open(.assumption(AssumptionForm())) }.disabled(!idle)
                }
                Section("Scenarios") {
                    ForEach(Array((plan?.scenarios ?? []).enumerated()), id: \.element.id) { index, listed in
                        let line = "Scenario \(index + 1): \(listed.commitments.count) commitments, \(listed.assumptions.count) assumptions"
                        row(line) { model.open(.scenario(ScenarioForm(editing: listed))) }
                    }
                    Button("New Scenario…") { model.open(.scenario(ScenarioForm())) }.disabled(!idle)
                }
            }
            ReadingStateView(reading: model.plan, perform: perform)
        }
        .padding()
        .task { await model.load(effectiveEnd: today) }
        .sheet(isPresented: Binding { model.editor != nil } set: { if !$0 { model.close() } }) {
            PlanningEditorView(model: model, directory: directory, plan: plan)
        }
    }

    /// A listed record's line and its Edit button.
    private func row(_ line: String, edit: @escaping () -> Void) -> some View {
        HStack {
            Text(line).accessibilityLabel(line)
            Spacer()
            Button("Edit", action: edit).disabled(!idle)
        }
    }
}

/// The open planning editor, its Cancel and Save, what it still needs and
/// why the owner stopped its last preview.
private struct PlanningEditorView: View {
    let model: PlanningModel
    let directory: Directory?
    let plan: PlanningPageV1?

    var body: some View {
        Form {
            switch model.editor {
            case .commitment(let form): CommitmentFields(form: form, fields: self)
            case .assumption(let form): AssumptionFields(form: form, fields: self)
            case .scenario(let form): ScenarioFields(form: form, model: model, plan: plan)
            case nil: EmptyView()
            }
            if let missing { Text(missing) }
            if let stopped = model.stopped { Text(Self.words(stopped)) }
            HStack {
                Button("Cancel") { model.close() }
                    .keyboardShortcut(.cancelAction)
                Button("Save") { Task { await model.save() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(missing != nil)
            }
        }
        .padding()
    }

    /// What the open form still needs, or nil.
    private var missing: String? {
        switch model.editor {
        case .commitment(let form): form.missing
        case .assumption(let form): form.missing
        case .scenario, nil: nil
        }
    }

    /// A text field titled `title`, marked refused when the refusal names
    /// `path` or a field inside it.
    func field(_ title: String, _ text: Binding<String>, _ path: String) -> some View {
        let refused = model.refusedField.map { $0 == path || $0.hasPrefix(path + ".") } ?? false
        return TextField(refused ? "\(title) (refused)" : title, text: text)
    }

    /// A picker of the directory's accounts, or none.
    func account(_ title: String, _ selection: Binding<UUID?>) -> some View {
        Picker(title, selection: selection) {
            Text("None").tag(UUID?.none)
            ForEach(directory?.accounts ?? []) { Text($0.displayName).tag(Optional($0.id)) }
        }
    }

    /// Amounts as a base, a low and a high, each marked refused at `path`.
    @ViewBuilder func amounts(_ title: String, _ amounts: Binding<PlanningAmounts>, _ path: String) -> some View {
        field(title, amounts.base, path)
        HStack {
            field("Low", amounts.low, path)
            field("High", amounts.high, path)
        }
    }

    /// Why the owner stopped the preview, naming a refused field.
    private static func words(_ stopped: NotCurrent) -> String {
        guard case .refused(let refusal) = stopped else { return stopped.sentence + " Nothing was saved." }
        let field = refusal.field.map { " at \($0)" } ?? ""
        return "The owner refused this change (\(refusal.errorClass.rawValue)\(field)). Nothing was saved."
    }
}

/// The commitment editor's fields. A listed commitment's recurrence is
/// fixed.
private struct CommitmentFields: View {
    @Bindable var form: CommitmentForm
    let fields: PlanningEditorView

    var body: some View {
        Picker("Kind", selection: $form.kind) { ForEach(CommitmentForm.kinds, id: \.self) { Text($0).tag($0) } }
        fields.amounts("Amount", $form.amounts, "amounts")
        ForEach(form.legs.indices, id: \.self) { index in
            fields.account("Leg \(index + 1) account", $form.legs[index].account)
            fields.amounts("Leg \(index + 1) amount", $form.legs[index].amounts, "legs.amounts")
        }
        Button("Add Leg") { form.legs.append(PlanningLeg()) }
        fields.field("Due date", $form.dueDate, "due_date")
        Picker("Settlement", selection: $form.settlement) { ForEach(CommitmentForm.settlements, id: \.self) { Text($0).tag($0) } }
        Group {
            Picker("Recurrence", selection: $form.cadence) { ForEach(CommitmentForm.cadences, id: \.self) { Text($0).tag($0) } }
            fields.field("Interval", $form.interval, "recurrence.interval")
            fields.field("Day of the month", $form.day, "recurrence.day")
        }
        .disabled(form.listed != nil)
        fields.field("Start", $form.start, "start")
        fields.field("End", $form.end, "end")
    }
}

/// The assumption editor's fields.
private struct AssumptionFields: View {
    @Bindable var form: AssumptionForm
    let fields: PlanningEditorView

    var body: some View {
        fields.account("Account", $form.account)
        Picker("Category", selection: $form.category) {
            Text("None").tag(UUID?.none)
            ForEach(fields.directory?.categories ?? [], id: \.id) { Text($0.text).tag(Optional($0.id)) }
        }
        fields.amounts("Monthly amount", $form.amounts, "amounts")
        fields.field("From", $form.start, "dates")
        fields.field("To", $form.end, "dates")
    }
}

/// The scenario editor's fields: a toggle for each listed commitment and
/// assumption.
private struct ScenarioFields: View {
    @Bindable var form: ScenarioForm
    let model: PlanningModel
    let plan: PlanningPageV1?

    var body: some View {
        ForEach(plan?.commitments ?? [], id: \.id) { listed in
            Toggle(model.line(listed), isOn: member($form.commitments, listed.revision.identity))
        }
        ForEach(plan?.assumptions ?? [], id: \.id) { listed in
            Toggle(model.line(listed), isOn: member($form.assumptions, listed.revision.identity))
        }
    }

    /// Whether `set` holds `id`.
    private func member(_ set: Binding<Set<UUID>>, _ id: UUID) -> Binding<Bool> {
        Binding { set.wrappedValue.contains(id) } set: { chosen in
            if chosen { set.wrappedValue.insert(id) } else { set.wrappedValue.remove(id) }
        }
    }
}
