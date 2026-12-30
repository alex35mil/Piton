import SwiftUI

/// One value a select offers: its title, an optional second line (a model's `provider/id`), and an optional sentence
/// saying what it does.
struct SelectOption<Value: Hashable>: Identifiable {
    let value: Value
    let title: String
    var subtitle: String?
    var description: String?
    /// An inherited value may be highlighted even though choosing it pins an explicit value.
    var highlighted: Bool?
    /// A symbol in a color of its own, before its title.
    var symbol: ColoredSymbol?

    var id: String { subtitle.map { "\(title)\n\($0)" } ?? title }
}

/// A system symbol in a color of its own: a flag, which its color tells from others.
struct ColoredSymbol: Equatable {
    let name: String
    let color: Color
}

/// Where a select's options come from: given, or loaded when it opens (the progress line sweeps meanwhile, and a
/// failure shows in its place).
enum SelectOptions<Value: Hashable> {
    case given([SelectOption<Value>])
    case loading
    case failed(String)
}

/// An open select's menu, as the window draws it (`ActionHandler.menu`, `.windowMenu`): the same `PitonMenuList` the
/// picker's ⌘K opens, over everything, anchored to the control that opened it (`anchor`, in the window's space): above
/// it (a prompt box's controls, at the window's bottom) or below it (a sidebar project header's `…`).
@MainActor
struct WindowMenu: Identifiable {
    /// Which side it asks for: one side always, or (`roomier`) the side of its control with more room (a select in the
    /// middle of a page).
    enum Placement {
        case side(AnchorSide)
        case roomier
    }

    /// How it lines up with its control across: leading edges together (a select's options), or centered on it (a
    /// bubble pointing at it).
    enum Alignment {
        case leading, centered
    }

    let id: UUID
    var anchor: CGRect
    var placement: Placement
    var alignment: Alignment = .leading
    let content: AnyView
    /// The keys it takes before the window's, when it has its own (a dialog stepping between pages).
    let keys: (any OverlayKeys)?

    /// `id`: a menu's own, to show new content in a menu already open (a recorder's bubble as keys come); else new.
    init(
        id: UUID = UUID(), anchor: CGRect, side: AnchorSide = .above, alignment: Alignment = .leading, content: AnyView,
        keys: (any OverlayKeys)? = nil
    ) {
        self.init(id: id, anchor: anchor, placement: .side(side), alignment: alignment, content: content, keys: keys)
    }

    init(
        id: UUID = UUID(), anchor: CGRect, placement: Placement, alignment: Alignment = .leading, content: AnyView,
        keys: (any OverlayKeys)? = nil
    ) {
        self.id = id
        self.anchor = anchor
        self.placement = placement
        self.alignment = alignment
        self.content = content
        self.keys = keys
    }
}

/// What a select's control shows: its value's text, its symbol alone where that says it (`name`: for the tooltip and VoiceOver), or a
/// spinner while nothing names the value yet.
enum SelectLabel: Equatable {
    case text(String)
    case symbol(ColoredSymbol, name: String)
    case loading
}

/// How a select's control looks, by what it's among: each caller says which.
enum SelectLook {
    /// In a prompt box's row, as its other buttons (`PitonButton(prompt:)`), in a role's color or neutral.
    case prompt(role: Role?)
    /// Among a page's fields and steppers: their surface, a stepper's height.
    case field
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
    let look: SelectLook
    var title: String?
    var open: () -> Void = {}
    /// A key's request to open it: each new value opens it.
    var opening: Int = 0

    init(
        selection: Binding<Value>, options: SelectOptions<Value>, label: SelectLabel, look: SelectLook,
        icon: PitonSymbol? = nil, title: String? = nil, opening: Int = 0,
        open: @escaping () -> Void = {}
    ) {
        _selection = selection
        self.options = options
        self.label = label
        self.look = look
        self.icon = icon
        self.title = title
        self.opening = opening
        self.open = open
    }

    /// A select over fixed options, showing the chosen one's title.
    init(
        selection: Binding<Value>, options: [(Value, String)], look: SelectLook, icon: PitonSymbol? = nil,
        opening: Int = 0
    ) {
        let given = options.map { SelectOption(value: $0.0, title: $0.1) }
        self.init(
            selection: selection, options: .given(given),
            label: .text(given.first { $0.value == selection.wrappedValue }?.title ?? ""), look: look, icon: icon,
            opening: opening)
    }

    var body: some View {
        SelectOpener(
            selection: $selection, options: options, title: title, open: open, opening: opening
        ) { isOpen, show in
            explained(isOpen: isOpen, show: show)
        }
    }

    /// With a tooltip for what its control doesn't say: what a symbol stands for, that it's loading, or a text that's cut off.
    @ViewBuilder private func explained(isOpen: Bool, show: @escaping () -> Void) -> some View {
        let trigger = trigger(isOpen: isOpen, show: show)
        switch label {
        case .symbol(_, let name): trigger.pitonTooltip(name, tap: .containerTaps)
        case .text(let text): trigger.tooltipWhenCut(text, tap: .containerTaps)
        case .loading: trigger.pitonTooltip(title ?? "Loading", tap: .containerTaps)
        }
    }

    @ViewBuilder private func trigger(isOpen: Bool, show: @escaping () -> Void) -> some View {
        let button = Button(action: show) { SelectTriggerLabel(label: label, icon: icon) }
        switch look {
        case .prompt(let role):
            button.buttonStyle(PitonButton(prompt: .label, tone: role.map { .role($0) } ?? .neutral))
        case .field: button.buttonStyle(SelectField(open: isOpen))
        }
    }
}

/// Opens a select's menu beside `content`, which draws what opens it from whether it's open and how to open it: `PitonSelect`'s
/// control, or another whose keys open the select too.
struct SelectOpener<Value: Hashable, Content: View>: View {
    @Binding var selection: Value
    let options: SelectOptions<Value>
    var title: String?
    var open: () -> Void = {}
    /// A key's request to open it: each new value opens it.
    var opening: Int = 0
    @ViewBuilder let content: (_ isOpen: Bool, _ show: @escaping () -> Void) -> Content
    @State private var frame: CGRect = .zero
    @Environment(\.isEnabled) private var isEnabled
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        content(isShown, show)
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

    private var isShown: Bool { shownID != nil && actions.menu?.id == shownID }

    /// What the options are now, to follow a load.
    private var optionsID: String {
        switch options {
        case .given(let options): options.map(\.id).joined(separator: "\u{1}")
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
                id: option.id, title: option.title, subtitle: option.subtitle, description: option.description,
                systemImage: option.symbol?.name, symbolColor: option.symbol?.color,
                chosen: option.highlighted ?? (option.value == selection), run: { selection = option.value })
        }
    }

    private func makeMenu() -> WindowMenu {
        switch options {
        case .given(let options):
            // As wide as its widest option, never narrower than its control: a short list (Allow, Deny) stays small.
            let list = PitonMenuList(
                entries: entries(options), title: title, height: .select,
                width: .fitting(min: max(frame.width, 160), max: 360), close: close)
            return WindowMenu(anchor: frame, placement: .roomier, content: AnyView(list))
        case .loading:
            return WindowMenu(anchor: frame, placement: .roomier, content: AnyView(MenuLoading(title: title)))
        case .failed(let message):
            return WindowMenu(anchor: frame, placement: .roomier, content: AnyView(MenuFailure(message: message)))
        }
    }
}

/// A select's control on a field's surface, a stepper's height; ringed as a focused field while its menu is open. The
/// model control's too, in Settings.
struct SelectField: ButtonStyle {
    let open: Bool

    func makeBody(configuration: Configuration) -> some View {
        Drawn(configuration: configuration, open: open)
    }

    private struct Drawn: View {
        let configuration: Configuration
        let open: Bool
        @Environment(\.theme) private var theme
        @Environment(\.isEnabled) private var isEnabled

        var body: some View {
            configuration.label
                .font(theme.typography.content(.footnote))
                .foregroundStyle(theme.text)
                .lineLimit(1)
                .padding(.horizontal, theme.length("field.padding.horizontal"))
                .frame(height: theme.fieldControlHeight)
                .fieldSurface(focused: open, padded: false)
                .contentShape(PitonShape(.s, in: theme))
                .opacity(
                    isEnabled ? (configuration.isPressed ? theme.control.pressed : 1) : theme.control.disabled)
        }
    }
}

extension Theme {
    /// The height of a control on a field's surface: a stepper, a select.
    var fieldControlHeight: CGFloat { typography.points(.footnote) * 2.25 }
}

/// What a prompt control shows: an optional leading symbol, its value (or a spinner while nothing names it), and the
/// chevron saying it opens a menu. A select's control, and the model control's.
struct SelectTriggerLabel: View {
    let label: SelectLabel
    var icon: PitonSymbol?
    /// Takes the width it's given, the chevron at the end.
    var fills = false
    @Environment(\.theme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        HStack(spacing: theme.space.xs) {
            // The symbol under its label, muted as the chevron is: the label is what's read.
            if let icon { icon.view(size: theme.typography.points(.footnote)).opacity(0.7) }
            switch label {
            case .text(let text): Text(text)
            case .symbol(let symbol, let name):
                // One width whatever the symbol, so selects under each other line up.
                Image(systemName: symbol.name).foregroundStyle(symbol.color)
                    .frame(width: theme.typography.points(.footnote) * 1.25)
                    .accessibilityLabel(name)
            case .loading: PitonSpinner(.inline, tone: .muted, label: "Loading")
            }
            if fills { Spacer(minLength: 0) }
            if isEnabled {
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: theme.typography.points(.caption) * 0.8, weight: .semibold))
                    .opacity(0.7)
            }
        }
    }
}

/// A menu whose entries are loading: its title, and the progress line sweeping.
struct MenuLoading: View {
    var title: String?
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            if let title {
                Text(title).font(theme.typography.content(.menuRow(.title))).foregroundStyle(theme.dim)
            }
            PitonProgressBar(active: true)
        }
        .padding(theme.space.m)
        .frame(width: 240)
        .pitonShape(.m, fill: theme.color("menu.background"))
    }
}

/// A menu whose entries didn't load: why.
struct MenuFailure: View {
    let message: String
    @Environment(\.theme) private var theme

    var body: some View {
        Text(message)
            .font(theme.typography.data(.caption))
            .foregroundStyle(theme.danger.fg)
            .padding(theme.space.m)
            .frame(maxWidth: 320, alignment: .leading)
            .pitonShape(.m, fill: theme.color("menu.background"))
    }
}

/// The open menu over the window: beside its control's frame (`anchor`), with leading edges lined up.
private struct WindowMenuLayer: View {
    let menu: WindowMenu
    /// The window's frame, in the same space as the anchor.
    let window: CGRect
    @State private var size: CGSize = .zero

    var body: some View {
        ZStack(alignment: .topLeading) {
            menu.content
                .environment(\.windowMenuRoom, room)
                .environment(\.windowMenuAnchorX, menu.anchor.midX - window.minX - origin.x)
                .environment(\.windowMenuSide, side)
                .fixedSize()
                .onGeometryChange(for: CGSize.self) {
                    $0.size
                } action: {
                    size = $0
                }
                .offset(x: origin.x, y: origin.y)
                // Placed by its size: until that's measured it would show at the wrong side and jump.
                .opacity(size == .zero ? 0 : 1)
                .animation(nil, value: size)
        }
        .frame(width: window.width, height: window.height, alignment: .topLeading)
    }

    private let margin: CGFloat = 8
    private let gap: CGFloat = 6

    /// The side it opens on: the one asked for (a centered bubble the other side when it doesn't fit there), or the
    /// side with more room.
    private var side: AnchorSide {
        let above = menu.anchor.minY - window.minY - gap - margin
        let below = window.maxY - menu.anchor.maxY - gap - margin
        switch (menu.alignment, menu.placement) {
        case (.leading, .side(let side)): return side
        case (.centered, .side(.above)): return above >= size.height ? .above : .below
        case (.centered, .side(.below)): return below >= size.height ? .below : .above
        case (.leading, .roomier), (.centered, .roomier): return above >= below ? .above : .below
        }
    }

    /// The space for the menu on its side of the control, excluding the gap and window margin.
    private var room: CGFloat {
        let space =
            switch side {
            case .above: menu.anchor.minY - window.minY
            case .below: window.maxY - menu.anchor.maxY
            }
        return max(0, space - gap - margin)
    }

    /// Where the menu's top-leading corner goes, in the window.
    private var origin: CGPoint {
        let wanted =
            switch menu.alignment {
            case .leading: menu.anchor.minX - window.minX
            case .centered: menu.anchor.midX - window.minX - size.width / 2
            }
        let x = min(max(wanted, margin), max(window.width - size.width - margin, margin))
        let y: CGFloat =
            switch side {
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
                ZStack {
                    // The whole window, the safe area too: the Mac's top row sits in the title bar's, and a click there
                    // (on the control that opened the menu, say) closes it as one anywhere else does.
                    Color.clear.contentShape(Rectangle()).ignoresSafeArea().onTapGesture(perform: close)
                    GeometryReader { window in
                        WindowMenuLayer(menu: menu, window: window.frame(in: .global))
                    }
                }
                .modalDismissal(isPresented: true, id: menu.id, close: close)
                .id(menu.id)
            }
        }
    }
}
