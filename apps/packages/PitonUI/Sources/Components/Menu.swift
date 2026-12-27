import PitonKit
import SwiftUI

/// One entry of a Piton menu: a title, an optional symbol and keycap, and what it does. `role: .danger` colors it.
struct MenuEntry: Identifiable {
    let id: String
    let title: String
    /// A second line under the title (a model's `provider/id`), in the data font; searched with it.
    var subtitle: String?
    /// What it does, in words, under the title: wraps rather than truncates; searched too.
    var description: String?
    var systemImage: String?
    /// The symbol's own color, when that's what tells entries apart (a flag's); none, the row's.
    var symbolColor: Color?
    var shortcut: KeySequence?
    var role: Role = .quiet
    /// The section it's listed in; nil: a menu without sections.
    var section: MenuSection.Key?
    /// The current value of a select's menu: a check at the trailing edge, and the menu opens on it.
    var chosen = false
    let run: () -> Void

    /// What a search matches besides the title: the title, subtitle, and description as one text, so a word can run
    /// across them.
    var searched: String { [title, subtitle, description].compactMap { $0 }.joined(separator: " ") }
}

/// Neighboring entries of a menu in one section, apart from the next by a rule.
struct MenuSection: Identifiable {
    /// Which section it is: one only apart from its neighbors (named for telling it from them, never shown), or one under
    /// a title.
    enum Key: Hashable {
        case untitled(String)
        case titled(String)

        var title: String? {
            switch self {
            case .untitled: nil
            case .titled(let title): title
            }
        }
    }

    let id: Key?
    var entries: [MenuEntry]

    var title: String? { id?.title }

    /// `entries` by section, in their order.
    static func sections(_ entries: [MenuEntry]) -> [MenuSection] {
        entries.reduce(into: []) { sections, entry in
            if let last = sections.indices.last, sections[last].id == entry.section {
                sections[last].entries.append(entry)
            } else {
                sections.append(MenuSection(id: entry.section, entries: [entry]))
            }
        }
    }
}

extension EnvironmentValues {
    /// Height available beside a menu's anchor, including its header and search. A change resizes the list in place.
    @Entry var windowMenuRoom: CGFloat = .infinity
    /// Where the anchor's middle is from a window menu's leading edge: a bubble points its arrow there.
    @Entry var windowMenuAnchorX: CGFloat? = nil
    /// Which side of its control a window menu opened on: a bubble's arrow points the other way.
    @Entry var windowMenuSide: AnchorSide = .above
}

/// The keys something open over the window takes before the window's (its keymap, Esc and ⌘W closing it): a menu with
/// keys of its own, such as one that steps between its pages, or the explorer. The Mac's key monitor asks it first; iOS
/// registers `chords` as hidden shortcuts while it's the topmost modal.
@MainActor
protocol OverlayKeys: AnyObject {
    /// The chords it takes now.
    var chords: [KeyChord] { get }
    /// Runs a chord: true when it took it.
    func press(_ chord: KeyChord) -> Bool
}

/// A small searchable list over the content: the theme's menu surface (a step above the overlay it opens over, opaque),
/// a search field (`search`), rows with keycaps.
/// ↑↓ move, ↩ runs, typing searches. A select's options and the picker's ⌘K and ⇧⌘K menus are these. Closing
/// (Esc, ⌘W, a click outside) is its presenter's.
struct PitonMenuList: View {
    let entries: [MenuEntry]
    var title: String?
    /// A step back from the list, drawn as a chevron before its title (a page opened from another).
    var back: (() -> Void)?
    var search: MenuSearch = .whenLong
    /// The query, when its presenter keeps it; else the list's own.
    var query: Binding<String>?
    var height: MenuHeight = .standard
    /// How wide it is: the standard width, or its widest entry's within bounds.
    var width: MenuWidth = .standard
    /// ⌘↩'s: runs the highlighted entry otherwise than ↩ (and closes its presenter); none, ⌘↩ does nothing.
    var commit: ((MenuEntry) -> Void)?
    let close: () -> Void
    /// The widest entry's natural width, measured, for `.fitting`.
    @State private var widest: CGFloat = 0
    @State private var plainQuery = ""
    private var searchText: Binding<String> { query ?? $plainQuery }
    private var typed: String { searchText.wrappedValue }
    @State private var selected = 0
    /// The title's and the search field's heights, measured: what the list leaves room for.
    @State private var titleHeight: CGFloat = 0
    @State private var fieldHeight: CGFloat = 0
    @Environment(\.windowMenuRoom) private var windowRoom
    /// Where the keys go: the search field when there is one, else the list.
    @FocusState private var focus: MenuFocus?
    @Environment(\.theme) private var theme

    /// When a menu has a search field.
    enum MenuSearch {
        /// Pickers and model lists.
        case always
        /// A bounded set like thinking levels, even with an extra inherited choice.
        case never
        /// Above six entries: a plain select's options.
        case whenLong
    }

    private enum MenuFocus: Hashable {
        case list, field
    }

    enum MenuHeight {
        /// The theme's maximum row count.
        case standard
        /// Every entry, as far as the window has room beside its control: a list of actions hides none behind a scroll.
        case whole
        /// A select must fit between its trigger and the window edge, even with the keyboard up.
        case select
        /// A picker reserves enough space to see two rows while scrolling.
        case picker(CGFloat)
    }

    /// A menu's width.
    enum MenuWidth {
        /// A short list of choices: about 300 pt, never under 240.
        case standard
        /// As wide as its widest entry (title and keycaps in full), from `min` to `max`.
        case fitting(min: CGFloat, max: CGFloat)
        /// A given width: a page of a dialog as wide as its other pages.
        case fixed(CGFloat)

        /// A few actions on one thing (a card's `…`, a right-click): as wide as its widest entry, never much wider.
        static var actions: MenuWidth { .fitting(min: 200, max: 320) }
    }

    private var searchable: Bool {
        switch search {
        case .always: true
        case .never: false
        case .whenLong: entries.count > 6
        }
    }

    var body: some View {
        sized(
            VStack(alignment: .leading, spacing: 0) {
                if let title {
                    HStack(spacing: theme.space.s) {
                        if let back {
                            Button("Back", systemImage: "chevron.left", action: back)
                                .labelStyle(.iconOnly)
                                .buttonStyle(PitonButton(.bare, role: .quiet))
                        }
                        Text(title)
                    }
                    .font(theme.typography.content(.menuRow(.title)))
                    .foregroundStyle(theme.dim)
                    .padding(.horizontal, theme.space.m)
                    .padding(.top, theme.space.s)
                    .padding(.bottom, theme.space.xs)
                    .onGeometryChange(for: CGFloat.self) {
                        $0.size.height
                    } action: {
                        titleHeight = $0
                    }
                }
                ScrollViewReader { proxy in
                    FittedScroll(min: 0, max: listMax, indicators: false) {
                        // Ranked once here, not for every row.
                        let shown = shown
                        VStack(alignment: .leading, spacing: 0) {
                            ForEach(Array(shown.enumerated()), id: \.element.id) { index, entry in
                                // A new group: a rule after the one before it, as far from the rows as their highlight is
                                // from the menu's sides (`row.inset`), then its title when it has one.
                                if index > 0, shown[index - 1].section != entry.section {
                                    PitonDivider(weight: .separator)
                                        .padding(.vertical, theme.length("row.inset"))
                                        .padding(.horizontal, theme.length("row.inset"))
                                }
                                if let title = entry.section?.title,
                                    index == 0 || shown[index - 1].section != entry.section
                                {
                                    SectionLabel(title)
                                        .padding(.horizontal, theme.space.m)
                                        .padding(.bottom, theme.length("row.inset"))
                                }
                                Button {
                                    run(entry)
                                } label: {
                                    row(entry, selected: index == selected)
                                }
                                .buttonStyle(.plain)
                                // Its own id, apart from the ForEach's: that one also covers the group's rule and title
                                // above the row, so scrolling to it stopped once they showed.
                                .id(Self.rowID(entry.id))
                            }
                            if shown.isEmpty {
                                Text("No matches")
                                    .font(theme.typography.content(.menuRow(.title)))
                                    .foregroundStyle(theme.dim)
                                    .padding(theme.space.m)
                            }
                        }
                        .padding(.vertical, theme.length("row.inset"))
                    }
                    // The selected entry stays in view as ↑↓ move past the visible ones.
                    .onChange(of: selected) { _, index in
                        guard shown.indices.contains(index) else { return }
                        proxy.scrollTo(Self.rowID(shown[index].id))
                    }
                }
                if searchable {
                    PitonDivider(weight: .separator)
                        .padding(.horizontal, theme.length("row.inset"))
                    PitonSearchField(placeholder: "Search…", text: searchText, focus: $focus, equals: .field)
                        .onSubmit {
                            if shown.indices.contains(selected) { run(shown[selected]) }
                        }
                        .padding(.horizontal, theme.space.m)
                        .padding(.vertical, theme.space.s)
                        .onGeometryChange(for: CGFloat.self) {
                            $0.size.height
                        } action: {
                            fieldHeight = $0
                        }
                }
            }
        )
        .menuSurface()
        // Without a field the list itself takes the keys. With one, the list stays out of focus: `.focusable(false)`
        // here would also keep the field inside from taking it.
        .modifier(ListFocus(enabled: !searchable && takesKeys, focus: $focus))
        .task {
            // Touch-only with no search field, nothing types into the menu: taking focus would only drop the keyboard of
            // the field behind it (the prompt box jumping down and back up).
            guard takesKeys else { return }
            // The field joins the window a moment after the menu appears, and setting the same value again is no
            // change: ask after it's in, and once more from no focus in case the first ask came too early.
            let target: MenuFocus = searchable ? .field : .list
            await Task.yield()
            focus = target
            try? await Task.sleep(for: .milliseconds(60))
            guard !Task.isCancelled else { return }
            focus = nil
            await Task.yield()
            focus = target
        }
        .onChange(of: typed) { selected = 0 }
        .onAppear { selected = typed.isEmpty ? (entries.firstIndex(where: \.chosen) ?? 0) : 0 }
        .onKeyPress(.downArrow) { move(1) }
        .onKeyPress(.upArrow) { move(-1) }
        // Esc closes the menu only, wherever its focus is (on iOS the focused list or field sees it first).
        .onKeyPress(.escape) {
            close()
            return .handled
        }
        .onKeyPress(keys: [.return]) { press in
            guard shown.indices.contains(selected) else { return .handled }
            if press.modifiers.contains(.command) {
                guard let commit else { return .ignored }
                commit(shown[selected])
            } else {
                run(shown[selected])
            }
            return .handled
        }
    }

    private static func rowID(_ id: String) -> String { "row:" + id }

    /// Whether the menu takes keyboard focus: on the Mac, and on iOS with a hardware keyboard (its arrows and ↩ work the
    /// menu), or with a search field (it's typed into). Touch-only, a short menu leaves the on-screen keyboard where it
    /// is.
    private var takesKeys: Bool {
        #if os(macOS)
            true
        #else
            switch HardwareKeyboard.shared.state {
            case .connected: true
            case .absent: searchable
            }
        #endif
    }

    /// One entry as a row: its title, symbol, keycap, and check, in its role's color.
    private func row(_ entry: MenuEntry, selected: Bool) -> some View {
        PitonRow(
            entry.title, subtitle: entry.subtitle, description: entry.description, systemImage: entry.systemImage,
            selected: selected
        ) {
            if let shortcut = entry.shortcut { PitonKeycap(shortcut) }
            if entry.chosen { MenuCheck() }
        }
        .text(.menu)
        .symbolColor(entry.symbolColor)
        .foregroundStyle(entry.role == .quiet ? theme.text : entry.role.colors(theme).fg)
    }

    /// The menu at its width: the standard one, or (`.fitting`) its widest row's natural width within the bounds,
    /// measured from every entry's row laid out unconstrained (hidden), so a search that narrows the list keeps it.
    @ViewBuilder private func sized(_ content: some View) -> some View {
        switch width {
        case .standard:
            content.frame(minWidth: 240, idealWidth: 300)
        case .fixed(let width):
            content.frame(width: width)
        case .fitting(let min, let max):
            content
                .frame(width: Swift.min(Swift.max(widest, min), max))
                .background(alignment: .topLeading) {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(entries) { entry in row(entry, selected: false).fixedSize() }
                    }
                    .fixedSize()
                    .hidden()
                    .accessibilityHidden(true)
                    .onGeometryChange(for: CGFloat.self) {
                        $0.size.width
                    } action: {
                        widest = $0
                    }
                }
        }
    }

    /// The theme caps the list, not the title or search field.
    private var listMax: CGFloat {
        let metrics = RowMetrics(theme: theme, text: .menu)
        let inset = 2 * theme.length("row.inset")
        let rows = metrics.height(rows: theme.number("menu.rows.max")) + inset
        let chrome = titleHeight + (searchable ? fieldHeight + theme.borderWidth : 0)
        switch height {
        case .standard: return rows
        case .whole: return Swift.max(0, windowRoom - chrome)
        case .select: return Swift.min(rows, Swift.max(0, windowRoom - chrome))
        case .picker(let room): return Swift.min(rows, Swift.max(metrics.height(rows: 2) + inset, room - chrome))
        }
    }

    private var shown: [MenuEntry] {
        typed.isEmpty || !searchable
            ? entries : FuzzyMatch.rank(entries, query: typed, title: \.title, keywords: { [$0.searched] })
    }

    private func move(_ offset: Int) -> KeyPress.Result {
        guard !shown.isEmpty else { return .handled }
        selected = min(max(selected + offset, 0), shown.count - 1)
        return .handled
    }

    private func run(_ entry: MenuEntry) {
        close()
        entry.run()
    }

    /// The list as a focus target, only when it has no field.
    private struct ListFocus: ViewModifier {
        let enabled: Bool
        var focus: FocusState<MenuFocus?>.Binding

        func body(content: Content) -> some View {
            if enabled {
                content.focusable().focusEffectDisabled().focused(focus, equals: .list)
            } else {
                content
            }
        }
    }
}

extension View {
    /// A menu's surface: the theme's menu background in its shape, with its shadow; at `width` when given.
    func menuSurface(width: CGFloat? = nil) -> some View {
        modifier(MenuSurface(width: width))
    }
}

private struct MenuSurface: ViewModifier {
    let width: CGFloat?
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content
            .environment(\.surfaceLevel, .overlay)
            .frame(width: width)
            .pitonShape(.m, fill: theme.color("menu.background"), border: theme.color("menu.border.color"))
            .compositingGroup()
            .shadow(color: .black.opacity(0.35), radius: 16, y: 6)
    }
}

/// A menu entry's check: what's chosen.
struct MenuCheck: View {
    @Environment(\.theme) private var theme

    var body: some View {
        Image(systemName: "checkmark")
            .font(.system(size: theme.typography.points(.menuRow(.detail)), weight: .semibold))
            .foregroundStyle(theme.accent.fg)
    }
}
