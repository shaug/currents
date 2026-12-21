import CurrentsClient
import SwiftUI

/// An opened holding's lots, each with its quantity, acquisition date,
/// remaining quantity and remaining cost or "Unknown basis", and its
/// unrealized amount, which reads "Unavailable" with the reason when a lot's
/// cost or the holding's value is unknown.
struct LotsView: View {
    let opened: OpenedHolding
    /// Runs the reading's action and reads the holdings again.
    let perform: (ReadingAction) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Lots of \(opened.name)").font(.headline)
            ForEach(Array((opened.lots.value ?? []).enumerated()), id: \.offset) {
                Text($0.element).accessibilityLabel($0.element)
            }
            ReadingStateView(reading: opened.lots, perform: perform)
            if let unrealized = opened.unrealized.value {
                Text(unrealized).accessibilityLabel(unrealized)
            }
            ReadingStateView(reading: opened.unrealized, perform: perform)
        }
    }
}
