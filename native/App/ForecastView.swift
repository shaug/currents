import CurrentsClient
import CurrentsTransport
import SwiftUI

/// The forecasts: the owner picks a listed scenario, a start date and 1, 3
/// or 12 months and runs it. The run shows each account's minimum and its
/// date with its daily balances, then the coverage, the unresolved matches,
/// the omitted accounts and the assumptions used. Save previews the run's
/// `SaveForecast`, and the approval sheet does the rest. The saved runs each
/// offer Compare, which shows each prediction beside its actual balance.
struct ForecastView: View {
    @Bindable var model: ForecastModel
    /// Whether the command flow holds no command, so Save can start one.
    let idle: Bool
    let today: CivilDate
    /// Runs the reading's action and reads the listings again.
    let perform: (ReadingAction) -> Void

    var body: some View {
        let plan = model.plan.value
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Picker("Scenario", selection: $model.scenario) {
                    ForEach(Array((plan?.scenarios ?? []).enumerated()), id: \.offset) { index, scenario in
                        Text("Scenario \(index + 1): \(scenario.commitments.count) commitments, \(scenario.assumptions.count) assumptions")
                            .tag(Optional(scenario.revision.identity))
                    }
                }
                DatePicker("Start", selection: start, displayedComponents: .date)
                Picker("Months", selection: $model.months) {
                    ForEach([1, 3, 12], id: \.self) { Text(String($0)).tag($0) }
                }
                Button("Run") { Task { await model.run() } }
                    .disabled(model.scenario == nil)
            }
            if let result = model.result {
                if let run = result.value {
                    ForEach(run.accounts) { account in
                        DisclosureGroup("\(account.name): minimum \(account.minimum)") {
                            lines(nil, account.days)
                        }
                    }
                    lines("Coverage", run.coverage)
                    lines("Unresolved matches", run.unresolved)
                    lines("Omitted accounts", run.omitted)
                    lines("Assumptions used", run.assumptions)
                    Button("Save") { Task { await model.save() } }
                        .disabled(!idle)
                }
                ReadingStateView(reading: result, perform: perform)
            }
            Text("Saved")
            List(plan?.runs ?? []) { saved in
                HStack {
                    let line = "From \(saved.request.start.text) for \(saved.request.months) months"
                    Text(line).accessibilityLabel(line)
                    Spacer()
                    Button("Compare") { Task { await model.compare(saved.id) } }
                }
            }
            if let comparison = model.comparison {
                lines("Predicted and actual", comparison.value ?? [])
                ReadingStateView(reading: comparison, perform: perform)
            }
            ReadingStateView(reading: model.plan, perform: perform)
        }
        .padding()
        .task { await model.load(effectiveEnd: today) }
    }

    /// `items` under `title`, each a line VoiceOver reads.
    @ViewBuilder private func lines(_ title: String?, _ items: [String]) -> some View {
        if let title, !items.isEmpty { Text(title).font(.headline) }
        ForEach(Array(items.enumerated()), id: \.offset) { Text($0.element).accessibilityLabel($0.element) }
    }

    /// The start date as a date in the owner's calendar.
    private var start: Binding<Date> {
        Binding {
            let day = model.start
            return Calendar.current.date(from: DateComponents(year: day.year, month: day.month, day: day.day)) ?? Date()
        } set: { date in
            let day = Calendar.current.dateComponents([.year, .month, .day], from: date)
            model.start = CivilDate(year: day.year ?? 1970, month: day.month ?? 1, day: day.day ?? 1)
        }
    }
}
