import CurrentsClient
import CurrentsTransport
import SwiftUI

/// A report: its kind, accounts, range, date basis and refund dating; a
/// table of its rows, then its rows without a date; its incomplete ranges,
/// its disclosure and the reading's state and action.
struct ReportsView: View {
    @Bindable var model: ReportModel
    let accounts: [Directory.Account]
    let today: CivilDate
    /// Runs the reading's action and reads the report again.
    let perform: (ReadingAction) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Picker("Report", selection: $model.kind) {
                    ForEach(ReportKind.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                Picker("Dates", selection: $model.dateBasis) {
                    ForEach(RegisterBasis.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                Picker("Refunds", selection: $model.refunds) {
                    ForEach(model.kind.refundDatings, id: \.self) { Text($0.title).tag($0) }
                }
            }
            HStack {
                DatePicker("From", selection: day(\.start), displayedComponents: .date)
                DatePicker("To", selection: day(\.end), displayedComponents: .date)
                ForEach(accounts) { account in
                    Toggle(account.displayName, isOn: Binding {
                        model.accounts.contains(account.id)
                    } set: { on in
                        if on { model.accounts.insert(account.id) } else { model.accounts.remove(account.id) }
                    })
                }
            }
            let page = model.reading.value
            Table(page?.rows ?? []) {
                TableColumn("Row") { row in Text(row.text).accessibilityLabel(row.text) }
            }
            if let undated = page?.undated, !undated.isEmpty {
                Text("Rows without a date")
                Table(undated) {
                    TableColumn("Row") { row in Text(row.text).accessibilityLabel(row.text) }
                }
            }
            ForEach(page?.incomplete ?? [], id: \.self) { Text($0).accessibilityLabel($0) }
            if let page {
                Text(page.disclosure).accessibilityLabel(page.disclosure)
                if let transfers = page.transfers { Text(transfers).accessibilityLabel(transfers) }
            }
            Button("Load more") { Task { await model.nextPage() } }
                .disabled(page?.nextCursor == nil)
            ReadingStateView(reading: model.reading, perform: perform)
        }
        .padding()
        .task(id: choices) { await model.load(effectiveEnd: today) }
    }

    /// The owner's choices; a change reads the report again.
    private var choices: [AnyHashable] {
        [model.kind, model.accounts, model.start, model.end, model.dateBasis, model.refunds]
    }

    /// The model's date at `path` as a date in the owner's calendar.
    private func day(_ path: ReferenceWritableKeyPath<ReportModel, CivilDate>) -> Binding<Date> {
        Binding {
            let day = model[keyPath: path]
            return Calendar.current.date(from: DateComponents(year: day.year, month: day.month, day: day.day)) ?? Date()
        } set: { date in
            let day = Calendar.current.dateComponents([.year, .month, .day], from: date)
            model[keyPath: path] = CivilDate(year: day.year ?? 1970, month: day.month ?? 1, day: day.day ?? 1)
        }
    }
}

extension ReportKind {
    var title: String {
        switch self {
        case .spendingByParty: "Spending by party"
        case .spendingByCategory: "Spending by category"
        case .cashFlowByAccount: "Cash flow by account"
        }
    }
}

extension RegisterBasis {
    /// The label the register and reports show.
    var title: String { self == .effective ? "Effective date" : "Posting date" }
}

extension RefundDating {
    var title: String { self == .actualDate ? "On their own date" : "On their purchase's date" }
}
