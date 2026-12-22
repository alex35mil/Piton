import PitonKit
import SwiftUI

/// Settings > Workspace's layout: how much a session card shows, and how wide the conversation column gets. The host's
/// (`config.client.toml`, `[layout]`), each written to the device section that's in effect here (every device when none
/// is yet), with its scope at the row's end. Each sits in the subsection the daemon places it in.
struct LayoutChoice: View {
    let store: Store

    var body: some View {
        if let cards = store.daemon?.setting(.client, LayoutPreferences.sessionCardsKey) {
            PitonSection(placing: cards, store: store) {
                PitonSettingRow(
                    cards, store: store,
                    trailing: .wide(
                        PitonSegmented(selection: cardsBinding, options: [(.normal, "Normal"), (.compact, "Compact")])
                            .fixedSizeOnRow(),
                        value: .text(cardsBinding.wrappedValue.rawValue.capitalized)))
            }
        }
        if let width = store.daemon?.setting(.client, LayoutPreferences.columnMaxWidthKey),
            let amount = width.valueType.amount
        {
            PitonSection(placing: width, store: store) {
                PitonSettingRow(
                    width, store: store,
                    trailing: .number(width.title, value: widthBinding, amount: amount),
                    resetTitle: "Use Default Width")
            }
        }
    }

    /// The host's cards for this device, or the default.
    private var cardsBinding: Binding<SessionCards> {
        Binding(
            get: { LayoutPreferences().sessionCards(store.daemon) },
            set: { write(.string($0.rawValue), to: LayoutPreferences.sessionCardsKey) })
    }

    /// The host's width, or the default the stepper starts from.
    private var widthBinding: Binding<Int> {
        Binding(
            get: { LayoutPreferences().columnMaxWidth(store.daemon) },
            set: { write(.integer(Int64($0)), to: LayoutPreferences.columnMaxWidthKey) })
    }

    private func write(_ value: JSON, to key: String) {
        Task { await store.setClientSetting(key, to: value) }
    }
}
