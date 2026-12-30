import SwiftUI

/// How settings rows are laid out: a page sets it for its content from its width (`PitonPage`), so rows outside a page
/// (a dialog's) are always `regular`.
enum SettingRowLayout {
    /// The control and the scope on the row, the description and notes under them.
    case regular
    /// The phone's: a title, one short line at most, and one compact accessory; the rest is on the page the row opens
    /// (`SettingPage`).
    case compact
}

/// Where a setting's control is drawn: on its row, or on the page the row opens, where it may take the page's width.
enum SettingControlPlace {
    case row, page
}

extension SettingRowLayout {
    /// The layout for a page this wide.
    init(width: UserInterfaceSizeClass?) {
        switch width {
        case .compact?: self = .compact
        case .regular?, nil: self = .regular
        @unknown default: self = .regular
        }
    }
}

extension EnvironmentValues {
    @Entry var settingRowLayout = SettingRowLayout.regular
    @Entry var settingControlPlace = SettingControlPlace.row
}

/// The value a row shows for a control that isn't on it.
enum SettingSummary {
    case text(String)
    /// A color: its text after its swatch.
    case color(String, Color?)
}

/// What a settings row shows at its trailing edge.
enum SettingTrailing<Control: View> {
    /// A control that fits any row: a toggle, a button.
    case control(Control)
    /// One of a few values: a dropdown on a regular row; a compact one shows the value, and its page lists the options.
    case select(SettingSelect)
    /// A control too wide for a compact row (a stepper, a segmented control, a field, a color well): there, the row
    /// shows `value`, and the control is on the setting's page.
    case wide(Control, value: SettingSummary)
    /// A value to read, in the data font, selectable.
    case value(String)
    /// A row that opens something: an optional value, then a chevron; `open` runs on a click or tap anywhere on the row.
    case navigation(String?, open: () -> Void)
    /// A value chosen on a page of its own (a font), which the row pushes. A compact row with more to show opens the
    /// setting's page first, which leads there.
    case destination(String?, page: () -> AnyView)
    /// A row whose own page is `page` at every width: it shows the description, notes, and scope itself (a list's).
    case page(String?, page: () -> AnyView)
    /// One of several choices, checked when chosen: a click or tap anywhere on the row chooses it. `detail` is a short value
    /// before the check (how many there are).
    case choice(chosen: Bool, detail: String? = nil, choose: () -> Void)
    /// A row that is a button: its title in the role's color.
    case action(Role, run: () -> Void)
    /// Nothing: a row that only names something.
    case none
}

/// A setting's scope in its two forms: the icon in a regular row's last column, and the sections on the setting's page.
struct SettingRowScope<Icon: View> {
    let icon: () -> Icon
    /// Nil when there's nothing for a page: no file sets the value, so there's nothing to move, or the column holds
    /// something else (a list's Add).
    var sections: (() -> AnyView)?
}

/// The scope's column left empty.
struct BlankScopeIcon: View {
    var body: some View {
        Color.clear.frame(height: 1)
    }
}

extension SettingRowScope where Icon == BlankScopeIcon {
    /// For a row that has no scope among rows that do (Logging's live level): its control lines up with theirs.
    static var blank: SettingRowScope { SettingRowScope(icon: { BlankScopeIcon() }) }
}

/// Puts a setting back to what applies without the value in effect. The setting's page offers it; a regular row does
/// only with `onRow`.
struct SettingReset {
    var title = "Reset"
    var onRow = false
    let run: () -> Void
}

/// A note under a row's label: something to fix, or a change waiting for something.
enum SettingNote: Hashable {
    /// Something the user should fix, in the danger role: an integration enabled but not installed.
    case warning(String)
    /// A change that applies once the daemon restarts.
    case restartPending
    /// A line of detail: in a role's color, or dim with none.
    case note(String, Role?)
}

/// A settings row: a leading symbol (optional), a label with an optional description and notes under it, the trailing
/// control or value, and an optional scope at the end. The trailing control and the scope each take a fixed column, so
/// they line up across a section's rows. `elsewhere` lists values set for other places (a device's own value), each
/// after its symbol. Two columns: the title with its details under it (description, other places' values, notes), and
/// the control, centered on them; every settings row lays out this way (`PitonListEditor`'s entries and Keyboard's rows
/// too).
///
/// On a compact page (`SettingRowLayout`), the row is its title, one short line (a warning, `status`, or a note), and one
/// accessory; a tap opens the setting's page (`SettingPage`) with the rest. The row pushes its pages itself, so it needs
/// a navigation stack around it wherever it has one.
struct PitonSettingRow<Control: View, Scope: View>: View {
    let title: String
    var description: String?
    /// What it's doing now, in a few words: a regular row shows it in place of the description.
    var status: String?
    var symbol: PitonSymbol?
    /// The symbol's color: quiet, unless it says how something stands (`symbolRole(_:)`).
    private var symbolColor = Role.quiet
    /// The symbol's own color in place of its role's: a flag's (`symbolColor(_:)`).
    private var ownSymbolColor: Color?
    var notes: [SettingNote]
    var elsewhere: [(symbol: PitonSymbol, value: String)]
    let trailing: SettingTrailing<Control>
    var reset: SettingReset?
    /// The scope's column: present when the section's rows have scopes, so rows without one keep the alignment.
    var scope: SettingRowScope<Scope>?
    @State private var opened = false
    @Environment(\.theme) private var theme
    @Environment(\.settingRowLayout) private var layout

    init(
        _ title: String, description: String? = nil, status: String? = nil, symbol: PitonSymbol? = nil,
        notes: [SettingNote] = [], elsewhere: [(symbol: PitonSymbol, value: String)] = [],
        trailing: SettingTrailing<Control>, reset: SettingReset? = nil, scope: SettingRowScope<Scope>?
    ) {
        self.title = title
        self.description = description
        self.status = status
        self.symbol = symbol
        self.notes = notes
        self.elsewhere = elsewhere
        self.trailing = trailing
        self.reset = reset
        self.scope = scope
    }

    /// This row with its symbol in `role`'s color: a symbol that says how something stands (done, to fix, failed).
    func symbolRole(_ role: Role) -> Self {
        var row = self
        row.symbolColor = role
        return row
    }

    /// This row with its symbol in a color of its own, when there's one.
    func symbolColor(_ color: Color?) -> Self {
        var row = self
        row.ownSymbolColor = color
        return row
    }

    var body: some View {
        switch (layout, trailing) {
        // A choice opens nothing, so it has room for its whole description.
        case (.regular, _), (.compact, .choice): regular
        case (.compact, _): compact
        }
    }

    // MARK: Regular

    @ViewBuilder private var regular: some View {
        switch trailing {
        case .navigation(_, let run), .choice(_, _, let run), .action(_, let run):
            Button(action: run) { row }
                .buttonStyle(.plain)
        case .destination(_, let page), .page(_, let page):
            Button {
                opened = true
            } label: {
                row
            }
            .buttonStyle(.plain)
            .navigationDestination(isPresented: $opened) { page().pushedPage() }
        case .control, .select, .wide, .value, .none:
            row
        }
    }

    // MARK: Compact

    /// What a tap on a compact row does.
    enum CompactTap {
        /// Runs the row's own action.
        case run(() -> Void)
        /// Pushes the page the row was given.
        case page(() -> AnyView)
        /// Pushes the setting's page.
        case settingPage
        case nothing
    }

    var compactTap: CompactTap {
        switch trailing {
        case .navigation(_, let run), .choice(_, _, let run), .action(_, let run): .run(run)
        case .page(_, let page): .page(page)
        case .destination(_, let page): hasMore ? .settingPage : .page(page)
        case .select, .wide: .settingPage
        case .control, .value, .none: hasMore ? .settingPage : .nothing
        }
    }

    /// Whether there's more to the setting than a compact row shows.
    private var hasMore: Bool {
        description != nil || !notes.isEmpty || !elsewhere.isEmpty || scope?.sections != nil || reset != nil
    }

    @ViewBuilder private var compact: some View {
        let tap = compactTap
        Group {
            switch (tap, trailing) {
            case (.nothing, _):
                compactRow(opens: false)
            case (.run(let run), _):
                Button(action: run) { compactRow(opens: false) }
                    .buttonStyle(.plain)
            // The control takes its own taps; the rest of the row opens the page.
            case (_, .control):
                compactRow(opens: true)
                    .onTapGesture { opened = true }
                    .accessibilityAction(named: "Show Details") { opened = true }
            case (.page, _), (.settingPage, _):
                Button {
                    opened = true
                } label: {
                    compactRow(opens: true)
                }
                .buttonStyle(.plain)
            }
        }
        // On every compact row, whatever it opens now: a row whose last detail goes keeps the page it has open.
        .navigationDestination(isPresented: $opened) {
            switch tap {
            case .page(let page): page().pushedPage()
            case .settingPage, .run, .nothing: SettingPage(row: self).pushedPage()
            }
        }
    }

    private func compactRow(opens: Bool) -> some View {
        HStack(spacing: theme.space.m) {
            symbolView
            switch trailing {
            case .control(let control):
                compactText(nil)
                control.layoutPriority(1)
            case .value where !opens, .choice, .action:
                compactText(nil)
                trailingView
            case .select(let select):
                compactText(.text(select.label))
                chevron
            case .wide(_, let value):
                compactText(value)
                chevron
            case .value(let value):
                compactText(.text(value))
                chevron
            case .navigation(let value, _), .destination(let value, _), .page(let value, _):
                compactText(value.map(SettingSummary.text))
                chevron
            case .none:
                compactText(nil)
                if opens { chevron }
            }
        }
        .settingRowFrame()
    }

    /// The title with the short line under it, and the value centered on them.
    private func compactText(_ value: SettingSummary?) -> some View {
        HStack(spacing: theme.space.s) {
            VStack(alignment: .leading, spacing: 2) {
                titleText
                shortLine
            }
            Spacer(minLength: 0)
            switch value {
            case .text(let text)?:
                accessoryText(text)
            case .color(let text, let color)?:
                accessoryText(text)
                ColorSwatch(color: color)
            case nil:
                EmptyView()
            }
        }
    }

    /// The compact row's one line: a warning first, then what the setting is doing, then any other note.
    @ViewBuilder private var shortLine: some View {
        let warning = notes.first {
            switch $0 {
            case .warning: true
            case .restartPending, .note: false
            }
        }
        if let warning {
            SettingNoteView(note: warning).lineLimit(1).truncationMode(.tail)
        } else if let status {
            SettingNoteView(note: .note(status, nil)).lineLimit(1)
        } else if let note = notes.first {
            SettingNoteView(note: note).lineLimit(1)
        }
    }

    private func accessoryText(_ text: String) -> some View {
        Text(text)
            .font(theme.typography.content(.settings(.detail)))
            .foregroundStyle(theme.secondary)
            .lineLimit(1)
            .truncationMode(.middle)
            // Room for a few characters whatever the title's length.
            .frame(minWidth: theme.typography.points(.settings(.detail)) * 4, alignment: .trailing)
    }

    // MARK: Parts

    /// What a regular row says under its title.
    private var detail: String? { status ?? description }

    private var hasDetails: Bool { detail != nil || !elsewhere.isEmpty || !notes.isEmpty }

    private var row: some View {
        HStack(alignment: .center, spacing: theme.space.m) {
            symbolView
            VStack(alignment: .leading, spacing: 2) {
                titleText
                if hasDetails { details }
            }
            Spacer(minLength: theme.space.s)
            HStack(spacing: theme.space.s) {
                if let reset, reset.onRow {
                    PitonRowAction(title: reset.title, systemImage: PitonRowAction.resetSymbol, action: reset.run)
                }
                trailingView
            }
            if let scope {
                scope.icon()
                    .frame(width: Self.scopeWidth)
            }
        }
        .settingRowFrame()
    }

    @ViewBuilder private var symbolView: some View {
        if let symbol {
            symbol.view(size: theme.typography.points(.settings(.text)))
                .foregroundStyle(ownSymbolColor ?? symbolColor.colors(theme).fg)
                .frame(width: theme.settingSymbolWidth)
        }
    }

    private var titleText: some View {
        let color: Color =
            switch trailing {
            case .action(let role, _): role.colors(theme).fg
            case .control, .select, .wide, .value, .navigation, .destination, .page, .choice, .none: theme.text
            }
        return Text(title)
            .font(theme.typography.content(.settings(.text)))
            .foregroundStyle(color)
    }

    /// The description, other places' values, and notes, under the title.
    @ViewBuilder private var details: some View {
        VStack(alignment: .leading, spacing: 2) {
            if let detail {
                Text(detail)
                    .font(theme.typography.content(.settings(.detail)))
                    .foregroundStyle(theme.dim)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !elsewhere.isEmpty {
                HStack(spacing: theme.space.s) {
                    ForEach(Array(elsewhere.enumerated()), id: \.offset) { _, other in
                        HStack(spacing: 3) {
                            other.symbol.view(size: theme.typography.points(.settings(.detail)))
                            Text(other.value).lineLimit(1)
                        }
                    }
                }
                .font(theme.typography.content(.settings(.detail)))
                .foregroundStyle(theme.dim)
            }
            ForEach(notes, id: \.self) { SettingNoteView(note: $0) }
        }
    }

    @ViewBuilder private var trailingView: some View {
        switch trailing {
        case .control(let control), .wide(let control, _):
            control
        case .select(let select):
            SettingSelectMenu(select: select)
        case .value(let value):
            Text(value)
                .font(theme.typography.data(.settings(.detail)))
                .foregroundStyle(theme.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
        case .navigation(let value, _), .destination(let value, _), .page(let value, _):
            HStack(spacing: theme.space.xs) {
                if let value {
                    Text(value)
                        .font(theme.typography.content(.settings(.detail)))
                        .foregroundStyle(theme.secondary)
                        .lineLimit(1)
                }
                chevron
            }
        case .choice(let chosen, let detail, _):
            if let detail {
                Text(detail)
                    .font(theme.typography.data(.settings(.detail)))
                    .foregroundStyle(theme.dim)
            }
            // After a detail it keeps its room: the details line up.
            if chosen || detail != nil {
                Image(systemName: "checkmark")
                    .font(.system(size: theme.typography.points(.settings(.detail)), weight: .semibold))
                    .foregroundStyle(theme.accent.fg)
                    .opacity(chosen ? 1 : 0)
                    .accessibilityLabel("Chosen")
                    .accessibilityHidden(!chosen)
            }
        case .action, .none:
            EmptyView()
        }
    }

    private var chevron: some View {
        Image(systemName: "chevron.right")
            .font(.system(size: theme.typography.points(.settings(.detail)), weight: .semibold))
            .foregroundStyle(theme.dim)
    }

    /// The scope column: an icon button's square.
    static var scopeWidth: CGFloat { 28 }
}

/// A note under a settings row's label, in its role's color.
struct SettingNoteView: View {
    let note: SettingNote
    @Environment(\.theme) private var theme

    var body: some View {
        switch note {
        case .warning(let text):
            Label(text, systemImage: "exclamationmark.triangle")
                .font(theme.typography.content(.settings(.detail)))
                .foregroundStyle(theme.danger.fg)
                .fixedSize(horizontal: false, vertical: true)
        case .restartPending:
            Text("Restart the daemon to apply")
                .font(theme.typography.content(.settings(.detail)))
                .foregroundStyle(theme.warning.fg)
        case .note(let text, let role):
            Text(text)
                .font(theme.typography.content(.settings(.detail)))
                .foregroundStyle(role?.colors(theme).fg ?? theme.dim)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

extension View {
    /// A settings row's margins and height: `PitonSettingRow`'s, and an editor's entry rows', so they line up in one
    /// section.
    func settingRowFrame() -> some View {
        modifier(SettingRowFrame())
    }
}

private struct SettingRowFrame: ViewModifier {
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content
            // The same margin on both sides, whatever ends the row (a scope, a row action, a control), so every
            // settings surface (Keyboard's included) has one edge.
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.s)
            .frame(minHeight: theme.typography.points(.settings(.text)) * 2.75)
            .contentShape(Rectangle())
    }
}

extension Theme {
    /// A settings row's symbol column.
    var settingSymbolWidth: CGFloat { typography.points(.settings(.text)) * 1.25 }

    /// Where a settings row with a symbol starts its title, from the panel's edge: the hairlines between such rows start
    /// here (`PitonSection.dividers(.underTitle(_:))`).
    var settingTitleLeading: CGFloat { space.m + settingSymbolWidth + space.m }
}

extension PitonSettingRow where Scope == EmptyView {
    init(
        _ title: String, description: String? = nil, status: String? = nil, symbol: PitonSymbol? = nil,
        notes: [SettingNote] = [], trailing: SettingTrailing<Control>
    ) {
        self.init(
            title, description: description, status: status, symbol: symbol, notes: notes, trailing: trailing,
            scope: nil)
    }
}

extension PitonSettingRow where Control == EmptyView, Scope == EmptyView {
    /// A row with no control of its own: a choice, an action, or one that opens a page.
    init(
        _ title: String, status: String? = nil, symbol: PitonSymbol? = nil, notes: [SettingNote] = [],
        trailing: SettingTrailing<EmptyView>
    ) {
        self.init(title, status: status, symbol: symbol, notes: notes, trailing: trailing, scope: nil)
    }

    /// A row with a value or a navigation arrow, no control and no scope.
    init(_ title: String, description: String? = nil, symbol: PitonSymbol? = nil, value: String) {
        self.init(title, description: description, symbol: symbol, trailing: .value(value), scope: nil)
    }

    init(
        _ title: String, description: String? = nil, symbol: PitonSymbol? = nil, navigation value: String? = nil,
        open: @escaping () -> Void
    ) {
        self.init(
            title, description: description, symbol: symbol, trailing: .navigation(value, open: open), scope: nil)
    }

    /// A row that only names something, with its notes.
    init(_ title: String, description: String? = nil, symbol: PitonSymbol? = nil, notes: [SettingNote] = []) {
        self.init(title, description: description, symbol: symbol, notes: notes, trailing: .none, scope: nil)
    }
}
