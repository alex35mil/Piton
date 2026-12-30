import PitonKit
import SwiftUI

/// What a suggestion list has to show.
enum SuggestionContent: Equatable {
    case rows(SuggestionList)
    /// Nothing yet: what's loading, in a word or two.
    case loading(String)
    case failed(String)
}

/// The list a text field completes from: a menu's surface with a row per suggestion, the matched letters marked, as tall as
/// its rows up to the theme's (`menu.rows.max`) and never taller than `room`. It takes no focus: the caret stays in the text, and
/// whoever has the text moves the selection with its keys. A click or a tap chooses.
struct PitonSuggestions: View {
    let content: SuggestionContent
    /// The height there is for it.
    let room: CGFloat
    /// Whether the selection shows: where keys move it.
    let showsSelection: Bool
    let choose: (Suggestion) -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        Group {
            switch content {
            case .rows(let list): rows(list)
            case .loading(let text):
                HStack(spacing: theme.space.s) {
                    PitonSpinner(.standalone, tone: .accent, label: text)
                    Text(text).foregroundStyle(theme.secondary)
                }
                .message(theme)
            case .failed(let message):
                HStack(alignment: .firstTextBaseline, spacing: theme.space.s) {
                    Image(systemName: "exclamationmark.triangle").foregroundStyle(theme.danger.fg)
                    Text(message).foregroundStyle(theme.text).lineLimit(4)
                }
                .message(theme)
            }
        }
        .menuSurface()
    }

    private func rows(_ list: SuggestionList) -> some View {
        ScrollViewReader { proxy in
            FittedScroll(min: 0, max: height, indicators: false) {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(list.rows) { row in
                        Button {
                            choose(row)
                        } label: {
                            let detail = Self.detail(row)
                            PitonRow(
                                row.title, subtitle: detail?.text, accessories: [.text(row.kind)],
                                selected: showsSelection && row.id == list.selected.id, highlight: row.matched
                            )
                            .subtitleCut(detail?.cut ?? .tail)
                            .text(.menu)
                        }
                        .buttonStyle(.plain)
                        .id(row.id)
                    }
                }
                .padding(.vertical, theme.length("row.inset"))
            }
            // The selection stays in view as the keys move it past the visible rows, and a new list shows from its top.
            .onChange(of: list.selected.id) { _, id in proxy.scrollTo(id) }
        }
        .onChange(of: list.selected.title) { _, title in
            if showsSelection { AccessibilityNotification.Announcement(title).post() }
        }
    }

    /// What a row says under its title, and where that's cut when it's too long.
    private static func detail(_ row: Suggestion) -> (text: String, cut: Text.TruncationMode)? {
        switch row.detail {
        case .prose(let text)?: (text, .tail)
        case .path(let path)?: (path, .middle)
        case nil: nil
        }
    }

    private var height: CGFloat { max(min(Self.tallest(theme), room), 0) }

    /// Its height with all the rows it shows at most.
    static func tallest(_ theme: Theme) -> CGFloat {
        RowMetrics(theme: theme, text: .menu).height(rows: theme.number("menu.rows.max")) + 2
            * theme.length("row.inset")
    }
}

extension View {
    /// A line in place of the rows.
    fileprivate func message(_ theme: Theme) -> some View {
        font(theme.typography.content(.menuRow(.title)))
            .padding(theme.space.m)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}
