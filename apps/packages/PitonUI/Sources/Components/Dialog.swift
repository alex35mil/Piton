import SwiftUI

/// Where a dialog's keyboard focus starts.
enum DialogFocus {
    /// On the primary action, so ↩ runs it.
    case primaryAction
    /// In the content, which takes it itself (a field, where ↩ submits).
    case content
}

/// A dialog's dismissing button: its title (Cancel, Hide, Close) and what it, Esc, ⌘W, and a click outside do.
struct DialogCancel {
    var title = "Cancel"
    let run: () -> Void
}

/// What a dialog's question is about: its name, and where it is (a folder), as data.
struct DialogSubject {
    let name: String
    let location: String
}

/// A question over everything, centered on the theme's scrim: a title, what it's about, a message, optional content (a list of grants,
/// of files, sections of rows), and its buttons: the dismissing one, then the actions, the primary one filled and
/// answering ↩. Focus starts on the primary action, or in the content (`focus`). The content sits on the overlay
/// surface (`surfaceLevel`), so a section in it outlines its panel. A `footer` (a switch about the whole question) stays
/// under a hairline while the content scrolls, by ↑ ↓ and Page Up and Page Down too. Present it with `.modalDialog`, which joins the
/// window's modal stack, so Esc and ⌘W cancel, as every modal does. A click on the scrim cancels.
struct PitonDialog<Content: View, Footer: View>: View {
    let title: String
    /// Kept out of the title, which stays short whatever the name's length.
    var subject: DialogSubject?
    var message: String?
    let actions: [DialogAction]
    var focus: DialogFocus
    let content: Content
    let footer: Footer
    let cancel: DialogCancel
    @FocusState private var focused: String?
    @State private var scrollKeys = FittedScrollKeys()
    @Environment(\.theme) private var theme

    init(
        title: String, subject: DialogSubject? = nil, message: String? = nil, actions: [DialogAction],
        focus: DialogFocus = .primaryAction, content: Content, footer: Footer, cancel: DialogCancel
    ) {
        self.title = title
        self.subject = subject
        self.message = message
        self.actions = actions
        self.focus = focus
        self.content = content
        self.footer = footer
        self.cancel = cancel
    }

    var body: some View {
        ZStack {
            theme.scrim
                .ignoresSafeArea()
                .onTapGesture(perform: cancel.run)
            VStack(alignment: .leading, spacing: theme.space.m) {
                Text(title)
                    .font(theme.typography.content(.headline))
                    .foregroundStyle(theme.text)
                if let subject {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(subject.name)
                            .font(theme.typography.content(.callout).weight(.semibold))
                            .foregroundStyle(theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                        Text(subject.location)
                            .font(theme.typography.data(.caption))
                            .foregroundStyle(theme.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                if let message {
                    Text(message)
                        .font(theme.typography.content(.callout))
                        .foregroundStyle(theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                FittedScroll(min: 0, max: theme.length("overlay.width") * 0.6, keys: scrollKeys) {
                    content
                        .environment(\.surfaceLevel, .overlay)
                }
                Group(subviews: footer) { rows in
                    if !rows.isEmpty {
                        PitonDivider(weight: .rule)
                        rows
                    }
                }
                HStack(spacing: theme.space.s) {
                    Spacer()
                    Button(cancel.title, action: cancel.run)
                        .buttonStyle(PitonButton(.ghost, role: .quiet))
                        .keyboardShortcut(.cancelAction)
                    ForEach(actions) { action in
                        Button(action.title, action: action.run)
                            .buttonStyle(PitonButton(action.primary ? .filled : .outline, role: action.role))
                            .disabled(action.disabled)
                            .focused($focused, equals: action.id)
                            .modifier(DialogDefaultAction(primary: action.primary))
                    }
                }
            }
            .padding(theme.space.l)
            .frame(maxWidth: theme.length("overlay.width") * 0.8)
            // The theme's outline for what opens over the window, as a picker's: its own fill by default.
            .pitonShape(.m, fill: theme.color("overlay.background"), border: theme.color("overlay.border.color"))
            .shadow(color: .black.opacity(0.25), radius: 24, y: 8)
            .padding(theme.space.l)
        }
        .onKeyPress(keys: FittedScrollKeys.keys, phases: [.down, .repeat]) { press in
            scrollKeys.press(press.key) ? .handled : .ignored
        }
        .task {
            switch focus {
            case .primaryAction:
                // The primary button joins the window a moment after the dialog appears.
                await Task.yield()
                focused = actions.first(where: \.primary)?.id
            case .content:
                break
            }
        }
    }
}

extension PitonDialog where Footer == EmptyView {
    init(
        title: String, message: String? = nil, actions: [DialogAction], focus: DialogFocus = .primaryAction,
        content: Content, cancel: DialogCancel
    ) {
        self.init(
            title: title, message: message, actions: actions, focus: focus, content: content, footer: EmptyView(),
            cancel: cancel)
    }

    /// A dialog whose dismissing button reads Cancel.
    init(
        title: String, message: String? = nil, actions: [DialogAction], focus: DialogFocus = .primaryAction,
        content: Content, cancel: @escaping () -> Void
    ) {
        self.init(
            title: title, message: message, actions: actions, focus: focus, content: content,
            cancel: DialogCancel(run: cancel))
    }
}

/// A block of what a dialog's question is about (work that would be lost, sessions): a caption and rows between
/// hairlines, on a panel in a role's tint, with the role's symbol when it's more than information.
struct PitonDialogBlock<Rows: View>: View {
    let caption: String
    let role: Role
    let rows: Rows
    @Environment(\.theme) private var theme

    init(_ caption: String, role: Role = .quiet, @ViewBuilder rows: () -> Rows) {
        self.caption = caption
        self.role = role
        self.rows = rows()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: theme.space.xs) {
                if role != .quiet {
                    Image(systemName: role.symbol)
                        .font(theme.typography.content(.footnote))
                        .foregroundStyle(role.colors(theme).fg)
                }
                SectionLabel(caption, color: role.colors(theme).fg)
            }
            .padding(.vertical, theme.space.s)
            ForEach(subviews: rows) { row in
                PitonDivider(weight: .separator)
                row.padding(.vertical, theme.space.s)
            }
        }
        .padding(.horizontal, theme.space.m)
        .frame(maxWidth: .infinity, alignment: .leading)
        .pitonShape(.s, fill: role.tint(theme), border: .clear)
    }
}

/// A row of a dialog's block: what it is on the left, what it is or becomes on the right in a role's color, and lines
/// under it.
struct PitonDialogRow: View {
    /// The title: a name, which wraps, or data (a path) in the code font, shortened in its middle.
    enum Title {
        case name(String)
        case data(String)
    }

    struct Detail: Hashable {
        let text: String
        var role = Role.quiet
    }

    let title: Title
    var note: String?
    var role = Role.quiet
    var details: [Detail] = []
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(alignment: .firstTextBaseline, spacing: theme.space.m) {
                switch title {
                case .name(let name):
                    Text(name)
                        .font(theme.typography.content(.callout))
                        .foregroundStyle(theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                case .data(let data):
                    Text(data)
                        .font(theme.typography.data(.caption))
                        .foregroundStyle(theme.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer(minLength: 0)
                if let note {
                    Text(note)
                        .font(theme.typography.content(.footnote))
                        .foregroundStyle(role.colors(theme).fg)
                        .layoutPriority(1)
                }
            }
            ForEach(Array(details.enumerated()), id: \.offset) { _, detail in
                Text(detail.text)
                    .font(theme.typography.content(.footnote))
                    .foregroundStyle(detail.role.colors(theme).fg)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// A dialog's primary action answers ↩.
private struct DialogDefaultAction: ViewModifier {
    let primary: Bool

    func body(content: Content) -> some View {
        if primary { content.keyboardShortcut(.defaultAction) } else { content }
    }
}

/// One of a dialog's buttons: the primary one is filled and answers ↩. A disabled one can't run yet (nothing chosen,
/// a request running).
struct DialogAction: Identifiable {
    let title: String
    var role: Role = .accent
    var primary = false
    var disabled = false
    let run: () -> Void

    var id: String { title }
}

/// A dialog to draw over a view (`.modalDialog`): the window's (`ActionHandler.dialog`, drawn once by the window, over the
/// sidebar too), or a sheet's own, over its content. `content` is the dialog; `cancel` is what Esc, ⌘W, and a click
/// outside do.
@MainActor
struct ModalDialog: Identifiable {
    let id = UUID()
    let content: AnyView
    let cancel: () -> Void

    init<Content: View>(_ content: Content, cancel: @escaping () -> Void) {
        self.cancel = cancel
        self.content = AnyView(content)
    }
}

extension View {
    /// Draws `dialog` over this view (the window's root, a sheet's content) while one is open, on the modal stack.
    func modalDialog(_ dialog: ModalDialog?) -> some View {
        overlay {
            if let dialog {
                dialog.content
                    .id(dialog.id)
                    .transition(.opacity)
            }
        }
        .animation(.easeInOut(duration: 0.15), value: dialog?.id)
        .modalDismissal(isPresented: dialog != nil) { dialog?.cancel() }
    }
}
