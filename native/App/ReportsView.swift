import CurrentsClient
import CurrentsTransport
import SwiftUI

/// A report: its kind, accounts, range, date basis and refund dating; a
/// trend's months; a table of its rows, then its rows without a date and a
/// trend's summaries; its incomplete ranges, its disclosure and the
/// reading's state and action. A trend's range is a pair of whole months.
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
                if model.kind.isTrend {
                    MonthPicker(label: "From", date: $model.start, edge: \.firstOfMonth)
                    MonthPicker(label: "To", date: $model.end, edge: \.lastOfMonth)
                } else {
                    DatePicker("From", selection: day(\.start), displayedComponents: .date)
                    DatePicker("To", selection: day(\.end), displayedComponents: .date)
                }
                ForEach(accounts) { account in
                    Toggle(account.displayName, isOn: Binding {
                        model.accounts.contains(account.id)
                    } set: { on in
                        if on { model.accounts.insert(account.id) } else { model.accounts.remove(account.id) }
                    })
                }
            }
            let page = model.reading.value
            if let months = page?.months, !months.isEmpty {
                HStack { ForEach(months, id: \.self) { Text($0).accessibilityLabel($0) } }
            }
            Table(page?.rows ?? []) {
                TableColumn("Row") { row in Text(row.text).accessibilityLabel(row.text) }
            }
            if let undated = page?.undated, !undated.isEmpty {
                Text("Rows without a date")
                Table(undated) {
                    TableColumn("Row") { row in Text(row.text).accessibilityLabel(row.text) }
                }
            }
            if let summaries = page?.summaries, !summaries.isEmpty {
                Text("Over complete months")
                Table(summaries) {
                    TableColumn("Summary") { row in Text(row.text).accessibilityLabel(row.text) }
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

/// A whole month: a month and a year, which set `date` to the month's
/// `edge`, its first or last day.
private struct MonthPicker: View {
    let label: String
    @Binding var date: CivilDate
    let edge: (CivilDate) -> CivilDate

    var body: some View {
        Picker(label, selection: Binding { date.month } set: { date = edge(CivilDate(year: date.year, month: $0, day: 1)) }) {
            ForEach(1...12, id: \.self) { Text(Calendar.current.monthSymbols[$0 - 1]).tag($0) }
        }
        Stepper(value: Binding { date.year } set: { date = edge(CivilDate(year: $0, month: date.month, day: 1)) }) {
            Text(String(date.year))
        }
        .accessibilityLabel("\(label) year")
    }
}

extension ReportKind {
    var title: String {
        switch self {
        case .spendingByParty: "Spending by party"
        case .spendingByCategory: "Spending by category"
        case .cashFlowByAccount: "Cash flow by account"
        case .partyTrend: "Monthly trend by party"
        case .categoryTrend: "Monthly trend by category"
        case .accountTrend: "Monthly trend by account"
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
