import SwiftUI

/// What a settings row shows at its trailing edge.
enum SettingTrailing<Control: View> {
    /// A control: a toggle, a select, a stepper, a field, a button.
    case control(Control)
    /// A value to read, in the data font, selectable.
    case value(String)
    /// A row that opens something: an optional value, then a chevron; `open` runs on a click or tap anywhere on the row.
    case navigation(String?, open: () -> Void)
    /// Nothing: a row that only names something (a worker, a session a dialog lists).
    case none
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
/// after its symbol. The title shares the line with the control, and the details (description, other places' values,
/// notes) take the row's whole width under them, so neither squeezes the other; every settings row lays out this way
/// (`PitonListEditor`'s entries and Keyboard's rows too).
struct PitonSettingRow<Control: View, Scope: View>: View {
    let title: String
    var description: String?
    var symbol: PitonSymbol?
    var notes: [SettingNote]
    var elsewhere: [(symbol: PitonSymbol, value: String)]
    let trailing: SettingTrailing<Control>
    /// The scope's column: present when the section's rows have scopes, so rows without one keep the alignment.
    var scope: (() -> Scope)?
    @Environment(\.theme) private var theme

    init(
        _ title: String, description: String? = nil, symbol: PitonSymbol? = nil, notes: [SettingNote] = [],
        elsewhere: [(symbol: PitonSymbol, value: String)] = [], trailing: SettingTrailing<Control>,
        scope: (() -> Scope)?
    ) {
        self.title = title
        self.description = description
        self.symbol = symbol
        self.notes = notes
        self.elsewhere = elsewhere
        self.trailing = trailing
        self.scope = scope
    }

    var body: some View {
        switch trailing {
        case .navigation(_, let open):
            Button(action: open) { row }
                .buttonStyle(.plain)
        case .control, .value, .none:
            row
        }
    }

    private var hasDetails: Bool { description != nil || !elsewhere.isEmpty || !notes.isEmpty }

    private var row: some View {
        VStack(alignment: .leading, spacing: 2) {
            line { titleText }
            if hasDetails {
                details
                    .padding(.leading, symbol == nil ? 0 : theme.settingSymbolWidth + theme.space.m)
            }
        }
        .settingRowFrame()
    }

    /// The symbol, `label`, the control, and the scope, on one line.
    private func line(@ViewBuilder _ label: () -> some View) -> some View {
        HStack(alignment: .center, spacing: theme.space.m) {
            if let symbol {
                symbol.view(size: theme.typography.points(.settings(.text)))
                    .foregroundStyle(theme.secondary)
                    .frame(width: theme.settingSymbolWidth)
            }
            label()
            Spacer(minLength: theme.space.s)
            trailingView
            if let scope {
                scope()
                    .frame(width: Self.scopeWidth)
            }
        }
    }

    private var titleText: some View {
        Text(title)
            .font(theme.typography.content(.settings(.text)))
            .foregroundStyle(theme.text)
    }

    /// The description, other places' values, and notes, across the row.
    @ViewBuilder private var details: some View {
        VStack(alignment: .leading, spacing: 2) {
            if let description {
                Text(description)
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
        case .control(let control):
            control
        case .value(let value):
            Text(value)
                .font(theme.typography.data(.settings(.detail)))
                .foregroundStyle(theme.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .textSelection(.enabled)
        case .navigation(let value, _):
            HStack(spacing: theme.space.xs) {
                if let value {
                    Text(value)
                        .font(theme.typography.content(.settings(.detail)))
                        .foregroundStyle(theme.secondary)
                        .lineLimit(1)
                }
                Image(systemName: "chevron.right")
                    .font(.system(size: theme.typography.points(.settings(.detail)), weight: .semibold))
                    .foregroundStyle(theme.dim)
            }
        case .none:
            EmptyView()
        }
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
        _ title: String, description: String? = nil, symbol: PitonSymbol? = nil, notes: [SettingNote] = [],
        trailing: SettingTrailing<Control>
    ) {
        self.init(
            title, description: description, symbol: symbol, notes: notes, trailing: trailing, scope: nil)
    }
}

extension PitonSettingRow where Control == EmptyView, Scope == EmptyView {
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
