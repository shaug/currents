import CurrentsClient
import CurrentsTransport
import SwiftUI

/// The holdings: the owner selects one or more accounts, such as a
/// brokerage's cash and quantity accounts, and sees them valued together in
/// the reporting currency: each cash balance, each holding's quantity and
/// value or why its value is unknown, the known total, the holdings of
/// unknown value and the allocation by known value. A holding opens to its
/// lots and unrealized amount. The view shows no return or tax figure.
struct InvestmentView: View {
    let model: InvestmentModel
    let accounts: [Directory.Account]
    let today: CivilDate
    /// Runs the reading's action and reads the holdings again.
    let perform: (ReadingAction) -> Void
    @State private var selection = Set<UUID>()

    var body: some View {
        HStack(alignment: .top, spacing: 16) {
            List(accounts, selection: $selection) { account in
                Text(account.displayName).accessibilityLabel(account.displayName)
            }
            .frame(width: 240)
            .onChange(of: selection) {
                let selected = accounts.map(\.id).filter(selection.contains)
                Task { await model.select(selected) }
            }
            VStack(alignment: .leading, spacing: 8) {
                if let holdings = model.holdings {
                    if let shown = holdings.value {
                        lines("Cash", shown.cash.map(\.text))
                        if !shown.holdings.isEmpty { Text("Holdings").font(.headline) }
                        ForEach(shown.holdings) { row in
                            Button(row.text) { Task { await model.open(row) } }
                                .accessibilityLabel(row.text)
                                .accessibilityHint("Shows the holding's lots and unrealized amount")
                        }
                        lines(nil, ["Known total: \(shown.known)"])
                        lines("Unknown value", shown.unknown)
                        lines("Allocation by known value", shown.allocation)
                    }
                    ReadingStateView(reading: holdings, perform: perform)
                }
                if let opened = model.opened {
                    LotsView(opened: opened, perform: perform)
                }
                if model.currency.value == .some(nil) {
                    Text("The reporting currency is unknown, so nothing is valued.")
                }
                ReadingStateView(reading: model.currency, perform: perform)
            }
            Spacer()
        }
        .padding()
        .task { await model.load(effectiveEnd: today) }
    }

    /// `items` under `title`, each a line VoiceOver reads.
    @ViewBuilder private func lines(_ title: String?, _ items: [String]) -> some View {
        if let title, !items.isEmpty { Text(title).font(.headline) }
        ForEach(Array(items.enumerated()), id: \.offset) { Text($0.element).accessibilityLabel($0.element) }
    }
}
