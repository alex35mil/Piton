import PitonKit
import SwiftUI

/// A shipped session's card under the next one (`ShippedPile`): its first line, as the whole card has it, with the bell
/// while it's unread.
struct CoveredCard: View {
    let session: SessionEntry
    let selected: Bool
    /// Where the list is: what a click does depends on it (`ActionHandler.press(covered:in:)`).
    let place: SessionListPlace
    @Environment(\.theme) private var theme
    @Environment(\.statusLabels) private var labels

    var body: some View {
        CardHead(word: labels.word(session), state: session.state) {
            SectionLabel(session.checkout.label, color: theme.secondary)
                .truncationMode(.middle)
        }
        .padding(.top, theme.space.s)
        // With the gap to the next card, as much as above it.
        .padding(.bottom, theme.space.s - ListRowSpacing.gap)
        .padding(.leading, theme.space.m + 2)
        .padding(.trailing, theme.space.m)
        .pitonCoveredTile(selected: selected)
        .unreadBell(session.unread)
        .accessibilityElement(children: .combine)
        .accessibilityHint(hint)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var hint: String {
        switch place {
        case .beside: "Opens the session and expands the shipped ones around it"
        case .alone: "Expands the shipped sessions"
        }
    }
}
