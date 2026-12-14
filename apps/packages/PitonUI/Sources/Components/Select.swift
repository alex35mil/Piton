import SwiftUI

/// One value a select offers: its title, and an optional second line (a model's `provider/id`).
struct SelectOption<Value: Hashable>: Identifiable {
    let value: Value
    let title: String
    var subtitle: String?
    /// An inherited value may be highlighted even though choosing it pins an explicit value.
    var highlighted: Bool?

    var id: String { subtitle.map { "\(title)\n\($0)" } ?? title }
}

/// Where a select's options come from: given, or loaded when it opens (the progress line sweeps meanwhile, and a
/// failure shows in its place).
enum SelectOptions<Value: Hashable> {
    case given([SelectOption<Value>])
    /// One search policy for the entire select, not one decision per page.
    case tabs([(String, [SelectOption<Value>])], search: PitonMenuList.MenuSearch)
    case loading
    case failed(String)
}

/// An open select's menu, as the window draws it (`ActionHandler.menu`, `.windowMenu`): the same `PitonMenuList` the
/// picker's ⌘K opens, over everything, anchored to the control that opened it (`anchor`, in the window's space): above
/// it (a prompt box's controls, at the window's bottom) or below it (a sidebar project header's `…`).
@MainActor
struct WindowMenu: Identifiable {
    /// Which side of its control a menu opens on.
    enum Side {
        case above, below
    }

    let id = UUID()
    var anchor: CGRect
    var side: Side = .above
    let content: AnyView
    let tabs: PitonMenuList.Tabs?

    init(anchor: CGRect, side: Side = .above, content: AnyView) {
        self.anchor = anchor
        self.side = side
        self.content = content
        tabs = nil
    }

    init(anchor: CGRect, pages: [(String, [MenuEntry])], search: PitonMenuList.MenuSearch, close: @escaping () -> Void)
    {
        self.anchor = anchor
        let tabs = PitonMenuList.Tabs(pages.map { $0.0 })
        self.tabs = tabs
        content = AnyView(TabbedSelectMenu(pages: pages, tabs: tabs, search: search, close: close))
    }
}

/// What a select's control shows: its value's text, or a spinner while nothing names the value yet.
enum SelectLabel: Equatable {
    case text(String)
    case loading
}

/// Choose one of several values from a control showing the chosen one: Piton's select. Its options open in a
/// `PitonMenuList` over everything (`WindowMenu`), the one the picker's ⌘K opens: ↑↓ and ↩, Esc
/// closes. `label` is what the control shows (the chosen option's title, a default's, or a spinner), with an optional leading
/// symbol; `open` runs when it opens, to load the options. `opening` changes when a key asks to open it (the select's
/// keymap action). Disabled (`.disabled(true)`), it shows its value and doesn't open.
struct PitonSelect<Value: Hashable>: View {
    @Binding var selection: Value
    let options: SelectOptions<Value>
    let label: SelectLabel
    /// What the control leads with.
    var icon: PitonSymbol?
    var role: Role?
    var title: String?
    var open: () -> Void = {}
    /// A key's request to open it: each new value opens it.
    var opening: Int = 0
    @State private var frame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(\.isEnabled) private var isEnabled
    @Environment(ActionHandler.self) private var actions

    init(
        selection: Binding<Value>, options: SelectOptions<Value>, label: SelectLabel, icon: PitonSymbol? = nil,
        role: Role? = nil, title: String? = nil, opening: Int = 0, open: @escaping () -> Void = {}
    ) {
        _selection = selection
        self.options = options
        self.label = label
        self.icon = icon
        self.role = role
        self.title = title
        self.opening = opening
        self.open = open
    }

    /// A select over fixed options, showing the chosen one's title.
    init(
        selection: Binding<Value>, options: [(Value, String)], icon: PitonSymbol? = nil, role: Role? = nil,
        opening: Int = 0
    ) {
        let given = options.map { SelectOption(value: $0.0, title: $0.1) }
        self.init(
            selection: selection, options: .given(given),
            label: .text(given.first { $0.value == selection.wrappedValue }?.title ?? ""), icon: icon, role: role,
            opening: opening)
    }

    var body: some View {
        Button(action: show) {
            HStack(spacing: theme.space.xs) {
                // The symbol under its label, muted as the chevron is: the label is what's read.
                if let icon { icon.view(size: theme.typography.points(.footnote)).opacity(0.7) }
                switch label {
                case .text(let text): Text(text)
                case .loading: PitonSpinner(.inline, tone: .muted, label: "Loading")
                }
                if isEnabled {
                    Image(systemName: "chevron.up.chevron.down")
                        .font(.system(size: theme.typography.points(.caption) * 0.8, weight: .semibold))
                        .opacity(0.7)
                }
            }
        }
        .buttonStyle(PromptControl(role: role))
        .help(title ?? helpText)
        .onGeometryChange(for: CGRect.self) {
            $0.frame(in: .global)
        } action: {
            frame = $0
            // Moving the trigger (e.g. the keyboard appeared) must not reset the tab or search.
            if isShown { actions.menu?.anchor = $0 }
        }
        // The menu follows the options as they load.
        .onChange(of: optionsID) { if isShown { show() } }
        .onChange(of: opening) { if isEnabled { show() } }
    }

    @State private var shownID: UUID?

    /// The tooltip's text, with no title: the label's, or that it's loading.
    private var helpText: String {
        switch label {
        case .text(let text): text
        case .loading: "Loading"
        }
    }

    private var isShown: Bool { shownID != nil && actions.menu?.id == shownID }

    /// What the options are now, to follow a load.
    private var optionsID: String {
        switch options {
        case .given(let options): options.map(\.id).joined(separator: "\u{1}")
        case .tabs(let tabs, let search):
            "\(search):"
                + tabs.map { name, rows in name + rows.map(\.id).joined(separator: "\u{1}") }.joined(separator: "\u{2}")
        case .loading: "loading"
        case .failed(let message): "failed:" + message
        }
    }

    private func show() {
        if !isShown { open() }
        let menu = makeMenu()
        shownID = menu.id
        actions.menu = menu
    }

    private func close() {
        if isShown { actions.menu = nil }
        shownID = nil
    }

    private func entries(_ options: [SelectOption<Value>]) -> [MenuEntry] {
        options.map { option in
            MenuEntry(
                id: option.id, title: option.title, subtitle: option.subtitle,
                chosen: option.highlighted ?? (option.value == selection), run: { selection = option.value })
        }
    }

    private func makeMenu() -> WindowMenu {
        switch options {
        case .given(let options):
            let list = PitonMenuList(entries: entries(options), title: title, height: .select, close: close)
            return WindowMenu(anchor: frame, content: AnyView(list))
        case .tabs(let tabs, let search):
            return WindowMenu(anchor: frame, pages: tabs.map { ($0.0, entries($0.1)) }, search: search, close: close)
        case .loading:
            let loading = VStack(alignment: .leading, spacing: theme.space.s) {
                if let title {
                    Text(title).font(theme.typography.content(.footnote)).foregroundStyle(theme.dim)
                }
                PitonProgressBar(active: true)
            }
            .padding(theme.space.m)
            .frame(width: 240)
            .pitonShape(.m, fill: theme.color("menu.background"))
            return WindowMenu(anchor: frame, content: AnyView(loading))
        case .failed(let message):
            let failure = Text(message)
                .font(theme.typography.data(.caption))
                .foregroundStyle(theme.danger.fg)
                .padding(theme.space.m)
                .frame(maxWidth: 320, alignment: .leading)
                .pitonShape(.m, fill: theme.color("menu.background"))
            return WindowMenu(anchor: frame, content: AnyView(failure))
        }
    }
}

/// Keep the menu and its search field mounted as the active page changes.
private struct TabbedSelectMenu: View {
    let pages: [(String, [MenuEntry])]
    let tabs: PitonMenuList.Tabs
    let search: PitonMenuList.MenuSearch
    let close: () -> Void

    var body: some View {
        PitonMenuList(entries: pages[tabs.selection].1, tabs: tabs, search: search, height: .select, close: close)
    }
}

/// The open menu over the window: beside its control's frame (`anchor`), with leading edges lined up.
private struct WindowMenuLayer: View {
    let menu: WindowMenu
    /// The window's frame, in the same space as the anchor.
    let window: CGRect
    let close: () -> Void
    @State private var size: CGSize = .zero

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.clear.contentShape(Rectangle()).onTapGesture(perform: close)
            menu.content
                .environment(\.windowMenuRoom, room)
                .fixedSize()
                .onGeometryChange(for: CGSize.self) {
                    $0.size
                } action: {
                    size = $0
                }
                .offset(x: origin.x, y: origin.y)
        }
        .frame(width: window.width, height: window.height, alignment: .topLeading)
    }

    private let margin: CGFloat = 8
    private let gap: CGFloat = 6

    /// The space for the menu on its side of the control, excluding the gap and window margin.
    private var room: CGFloat {
        let space =
            switch menu.side {
            case .above: menu.anchor.minY - window.minY
            case .below: window.maxY - menu.anchor.maxY
            }
        return max(0, space - gap - margin)
    }

    /// Where the menu's top-leading corner goes, in the window.
    private var origin: CGPoint {
        let x = min(max(menu.anchor.minX - window.minX, margin), max(window.width - size.width - margin, margin))
        let y: CGFloat =
            switch menu.side {
            case .above: max(menu.anchor.minY - window.minY - size.height - gap, margin)
            case .below: min(menu.anchor.maxY - window.minY + gap, max(window.height - size.height - margin, margin))
            }
        return CGPoint(x: x, y: y)
    }
}

extension View {
    /// Draws the window's open menu beside its control, whether clicked or invoked by key.
    /// A click outside closes it; so do Esc and ⌘W (the modal stack).
    func windowMenu(_ menu: WindowMenu?, close: @escaping () -> Void) -> some View {
        overlay {
            if let menu {
                GeometryReader { window in
                    WindowMenuLayer(
                        menu: menu, window: window.frame(in: .global), close: close)
                }
                .modalDismissal(isPresented: true, id: menu.id, close: close)
                .id(menu.id)
            }
        }
    }
}
