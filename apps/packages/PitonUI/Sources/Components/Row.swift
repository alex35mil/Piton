import PitonKit
import SwiftUI

/// What a row shows on its trailing side.
enum RowAccessory: Hashable {
    case text(String)
    case badge(String, Role)
    case symbol(String)
}

/// How large a row's text is: a list's or picker's (the body text), a menu's (`menu.row.text.size`), or Settings' section
/// list (`settings.text.size`).
enum RowText {
    case list, menu, settings

    var title: TextSize {
        switch self {
        case .list: .body
        case .menu: .menuRow(.title)
        case .settings: .settings(.text)
        }
    }

    var subtitle: TextSize {
        switch self {
        case .list: .caption
        case .menu: .menuRow(.detail)
        case .settings: .settings(.detail)
        }
    }
}

/// A list row: a leading symbol, a primary line with an optional secondary line under it, and trailing accessories.
/// Selected and hovered states are the theme's state layers (`row.selected.*`, `row.hover.*`), drawn as a highlight
/// inset from the list's edges (`row.inset`) in the theme's control shape; `highlight` and `subtitleHighlight` mark the
/// characters a search matched in each line.
struct PitonRow<Trailing: View>: View {
    let title: String
    var subtitle: String?
    /// What it does, in words, under the title (and subtitle): the content font, wrapping.
    var description: String?
    var symbol: PitonSymbol?
    var accessories: [RowAccessory]
    var selected: Bool
    var highlight: [String.Index]
    var subtitleHighlight: [String.Index]
    var text: RowText = .list
    /// Where a subtitle too long for the row is cut: a path or an id in its middle; prose (`subtitleCut(_:)`) at its end.
    private var cut: Text.TruncationMode = .middle
    /// The symbol's own color (`symbolColor(_:)`); none, the row's.
    private var symbolColor: Color?
    /// The title's and the symbol's color for what the row does (`role(_:)`); quiet, the row's own.
    private var role = Role.quiet
    /// How many lines the title may take (`titleLines(_:)`).
    private var titleLines = 1
    @ViewBuilder var trailing: () -> Trailing
    /// Where it sits in a tree (`tree(_:toggle:)`); nil for a flat list.
    private var tree: PickerTreePlace?
    private var toggle: (() -> Void)?
    /// The pointer over the row, as hovering shows it (`RowHover`).
    @State private var hover = RowHover.outside
    @Environment(\.theme) private var theme

    init(
        _ title: String, subtitle: String? = nil, description: String? = nil, systemImage: String? = nil,
        accessories: [RowAccessory] = [], selected: Bool = false, highlight: [String.Index] = [],
        subtitleHighlight: [String.Index] = [], @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.init(
            title, subtitle: subtitle, description: description, symbol: systemImage.map(PitonSymbol.system),
            accessories: accessories, selected: selected, highlight: highlight, subtitleHighlight: subtitleHighlight,
            trailing: trailing)
    }

    init(
        _ title: String, subtitle: String? = nil, description: String? = nil, symbol: PitonSymbol?,
        accessories: [RowAccessory] = [], selected: Bool = false, highlight: [String.Index] = [],
        subtitleHighlight: [String.Index] = [], @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.title = title
        self.subtitle = subtitle
        self.description = description
        self.symbol = symbol
        self.accessories = accessories
        self.selected = selected
        self.highlight = highlight
        self.subtitleHighlight = subtitleHighlight
        self.trailing = trailing
    }

    /// The row, its subtitle cut there when it's too long.
    func subtitleCut(_ cut: Text.TruncationMode) -> Self {
        var row = self
        row.cut = cut
        return row
    }

    /// The row, a long title on up to `lines` lines: a message's text, which is read rather than recognized.
    func titleLines(_ lines: Int) -> Self {
        var row = self
        row.titleLines = lines
        return row
    }

    /// The row, its symbol always in this color, when there's one: a flag's, which is what tells it apart.
    func symbolColor(_ color: Color?) -> Self {
        var row = self
        row.symbolColor = color
        return row
    }

    /// This row colored by what it does: a menu's Delete, in the danger color. A quiet one has the row's own colors.
    func role(_ role: Role) -> Self {
        var row = self
        row.role = role
        return row
    }

    private var roleColor: Color? {
        switch role {
        case .quiet: nil
        case .accent, .success, .warning, .danger, .info: role.colors(theme).fg
        }
    }

    var body: some View {
        let layers = layers
        HStack(spacing: theme.space.m) {
            if let tree {
                // Indented by depth; a branch's chevron (a click toggles it), a leaf's room for one.
                HStack(spacing: 0) {
                    Color.clear.frame(width: CGFloat(tree.depth) * theme.typography.points(.body))
                    Group {
                        switch tree.kind {
                        case .branch(let open):
                            Image(systemName: "chevron.right")
                                .rotationEffect(.degrees(open ? 90 : 0))
                                .foregroundStyle(theme.dim)
                                .contentShape(Rectangle())
                                .onTapGesture { toggle?() }
                        case .leaf:
                            Color.clear
                        }
                    }
                    .font(.system(size: theme.typography.points(.caption), weight: .semibold))
                    .frame(width: theme.typography.points(.body))
                }
                .padding(.trailing, -theme.space.s)
            }
            if let symbol {
                symbolView(symbol)
                    .foregroundStyle(symbolColor ?? roleColor ?? (selected ? theme.accent.fg : theme.secondary))
                    .frame(width: theme.rowSymbolWidth(text))
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(marked(title, highlight))
                    .font(theme.typography.content(text.title))
                    .foregroundStyle(roleColor ?? layers.text ?? theme.text)
                    .lineLimit(titleLines)
                if let subtitle {
                    Text(marked(subtitle, subtitleHighlight))
                        .font(theme.typography.data(text.subtitle))
                        .foregroundStyle(theme.secondary)
                        .lineLimit(1)
                        .truncationMode(cut)
                }
                if let description {
                    Text(description)
                        .font(theme.typography.content(text.subtitle))
                        .foregroundStyle(theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: theme.space.s)
            ForEach(accessories, id: \.self) { accessory($0) }
            trailing()
        }
        .padding(.horizontal, theme.length("row.padding.horizontal"))
        .padding(.vertical, theme.length("row.padding.vertical"))
        .frame(maxWidth: .infinity, alignment: .leading)
        .stateLayers(layers, radius: theme.length("row.radius"))
        .padding(.horizontal, theme.length("row.inset"))
        .contentShape(Rectangle())
        #if os(macOS)
            // In the window's space: a row that moves under a still pointer sees the same location, so it doesn't
            // count as hovered.
            .onContinuousHover(coordinateSpace: .global) { phase in
                switch phase {
                case .active(let location): hover = hover.pointer(at: location)
                case .ended: hover = .outside
                }
            }
        #endif
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    @ViewBuilder private func symbolView(_ symbol: PitonSymbol) -> some View {
        switch symbol {
        case .system(let name): Image(systemName: name).modifier(RowSymbolSize(text: text))
        case .robot, .pi, .work, .clearFlag, .funnel: symbol.view(size: theme.typography.points(text.title))
        }
    }

    private var layers: StateLayers {
        if selected { return .read("row.selected", from: theme, indicator: true, text: true) }
        switch hover {
        case .moving: return .read("row.hover", from: theme)
        case .outside, .resting: return StateLayers()
        }
    }

    /// `string` with the characters at `indices` in the accent.
    private func marked(_ string: String, _ indices: [String.Index]) -> AttributedString {
        var text = AttributedString(string)
        for index in indices {
            guard let start = AttributedString.Index(index, within: text) else { continue }
            let range = start..<text.index(afterCharacter: start)
            text[range].foregroundColor = theme.accent.fg
        }
        return text
    }

    @ViewBuilder private func accessory(_ accessory: RowAccessory) -> some View {
        switch accessory {
        case .text(let text):
            Text(text).font(theme.typography.data(.caption)).foregroundStyle(theme.dim).lineLimit(1)
        case .badge(let text, let role):
            PitonBadge(text, role: role)
        case .symbol(let name):
            Image(systemName: name).foregroundStyle(theme.dim)
        }
    }
}

/// The pointer over a row: hovering shows only while the pointer moves over it. A pointer that rests where rows appear
/// or shift (results arriving, a folder opening) hovers nothing until it moves.
enum RowHover: Equatable {
    case outside
    /// Over the row, but it hasn't moved since it got there: where it entered, for the first move.
    case resting(at: CGPoint)
    /// Over the row, and it moved there.
    case moving

    /// The pointer seen at `location` over the row.
    func pointer(at location: CGPoint) -> RowHover {
        switch self {
        case .outside: .resting(at: location)
        case .resting(let entered): location == entered ? self : .moving
        case .moving: .moving
        }
    }
}

/// A row's symbol at its text's size in Settings' section list; elsewhere at the size it has always had.
private struct RowSymbolSize: ViewModifier {
    let text: RowText
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        switch text {
        case .settings: content.font(.system(size: theme.typography.points(text.title)))
        case .list, .menu: content
        }
    }
}

extension Theme {
    /// A row's symbol column (`PitonRow`'s `symbol`), at its text's size.
    func rowSymbolWidth(_ text: RowText) -> CGFloat { typography.points(text.title) * 1.25 }
}

extension PitonRow {
    /// The row in a tree: indented to `place.depth`, with a disclosure chevron for a branch (a click runs `toggle`).
    func tree(_ place: PickerTreePlace?, toggle: (() -> Void)? = nil) -> PitonRow {
        var row = self
        row.tree = place
        row.toggle = toggle
        return row
    }

    /// The row at a menu's or Settings' text size.
    func text(_ text: RowText) -> PitonRow {
        var row = self
        row.text = text
        return row
    }
}

extension PitonRow where Trailing == EmptyView {
    init(_ title: String, symbol: PitonSymbol, selected: Bool = false) {
        self.init(title, symbol: symbol, selected: selected) { EmptyView() }
    }

    init(
        _ title: String, subtitle: String? = nil, systemImage: String? = nil, accessories: [RowAccessory] = [],
        selected: Bool = false, highlight: [String.Index] = []
    ) {
        self.init(
            title, subtitle: subtitle, systemImage: systemImage, accessories: accessories, selected: selected,
            highlight: highlight
        ) { EmptyView() }
    }
}
