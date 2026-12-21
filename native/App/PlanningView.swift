import CurrentsClient
import SwiftUI

/// The plan under Forecasts: the commitments, with New and, on each row,
/// Edit, which open the commitment editor. Save in the editor previews the
/// commitment; once the owner previews it, the editor closes and the
/// approval sheet does the rest. When the owner refuses it, the editor stays
/// open, says why and marks the field the refusal names.
struct PlanningView: View {
    let model: PlanningModel
    let accounts: [Directory.Account]
    /// Whether the command flow holds no command, so New and Edit can open.
    let idle: Bool
    let today: CivilDate
    /// Runs the reading's action and reads the listings again.
    let perform: (ReadingAction) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            List {
                Section("Commitments") {
                    ForEach(model.plan.value?.commitments ?? [], id: \.id) { listed in
                        HStack {
                            let line = model.line(listed)
                            Text(line).accessibilityLabel(line)
                            Spacer()
                            Button("Edit") { model.open(CommitmentForm(editing: listed)) }.disabled(!idle)
                        }
                    }
                    Button("New Commitment…") { model.open(CommitmentForm()) }.disabled(!idle)
                }
            }
            ReadingStateView(reading: model.plan, perform: perform)
        }
        .padding()
        .task { await model.load(effectiveEnd: today) }
        .sheet(isPresented: Binding { model.editor != nil } set: { if !$0 { model.close() } }) {
            if let form = model.editor { CommitmentEditor(form: form, model: model, accounts: accounts) }
        }
    }
}

/// The commitment editor: the kind, the amounts, each leg's account and
/// amounts, the due date, the settlement rule, the recurrence, which a
/// listed commitment keeps, the start and the end, then what it still needs,
/// why the owner stopped its last preview, Cancel and Save.
private struct CommitmentEditor: View {
    @Bindable var form: CommitmentForm
    let model: PlanningModel
    let accounts: [Directory.Account]

    var body: some View {
        Form {
            picker("Kind", $form.kind, CommitmentForm.kinds)
            amounts("Amount", $form.amounts, "amounts")
            ForEach(form.legs.indices, id: \.self) { index in
                Picker("Leg \(index + 1) account", selection: $form.legs[index].account) {
                    Text("None").tag(UUID?.none)
                    ForEach(accounts) { Text($0.displayName).tag(Optional($0.id)) }
                }
                amounts("Leg \(index + 1) amount", $form.legs[index].amounts, "legs.amounts")
            }
            Button("Add Leg") { form.legs.append(PlanningLeg()) }
            field("Due date", $form.dueDate, "due_date")
            picker("Settlement", $form.settlement, CommitmentForm.settlements)
            Group {
                picker("Recurrence", $form.cadence, CommitmentForm.cadences)
                field("Interval", $form.interval, "recurrence.interval")
                field("Day of the month", $form.day, "recurrence.day")
            }
            .disabled(form.listed != nil)
            field("Start", $form.start, "start")
            field("End", $form.end, "end")
            if let missing = form.missing { Text(missing) }
            if let stopped = model.stopped { Text(Self.words(stopped)) }
            HStack {
                Button("Cancel") { model.close() }
                    .keyboardShortcut(.cancelAction)
                Button("Save") { Task { await model.save() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(form.missing != nil)
            }
        }
        .padding()
    }

    /// A text field titled `title`, marked refused when the refusal names
    /// `path` or a field inside it.
    private func field(_ title: String, _ text: Binding<String>, _ path: String) -> some View {
        let refused = model.refusedField.map { $0 == path || $0.hasPrefix(path + ".") } ?? false
        return TextField(refused ? "\(title) (refused)" : title, text: text)
    }

    /// A picker of `options`.
    private func picker(_ title: String, _ selection: Binding<String>, _ options: [String]) -> some View {
        Picker(title, selection: selection) { ForEach(options, id: \.self) { Text($0).tag($0) } }
    }

    /// Amounts as a base, a low and a high, each marked refused at `path`.
    @ViewBuilder private func amounts(_ title: String, _ amounts: Binding<PlanningAmounts>, _ path: String) -> some View {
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
        return "The owner refused this commitment (\(refusal.errorClass.rawValue)\(field)). Nothing was saved."
    }
}
