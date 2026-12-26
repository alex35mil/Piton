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

/// A question over everything, centered on the theme's scrim: a title, a message, optional content (a list of grants,
/// of files, sections of rows), and its buttons: the dismissing one, then the actions, the primary one filled and
/// answering ↩. Focus starts on the primary action, or in the content (`focus`). The content sits on the overlay
/// surface (`surfaceLevel`), so a section in it outlines its panel. Present it with `.modalDialog`, which joins the
/// window's modal stack, so Esc and ⌘W cancel, as every modal does. A click on the scrim cancels.
struct PitonDialog<Content: View>: View {
    let title: String
    var message: String?
    let actions: [DialogAction]
    var focus: DialogFocus
    let content: Content
    let cancel: DialogCancel
    @FocusState private var focused: String?
    @Environment(\.theme) private var theme

    init(
        title: String, message: String? = nil, actions: [DialogAction], focus: DialogFocus = .primaryAction,
        content: Content, cancel: DialogCancel
    ) {
        self.title = title
        self.message = message
        self.actions = actions
        self.focus = focus
        self.content = content
        self.cancel = cancel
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

    var body: some View {
        ZStack {
            theme.scrim
                .ignoresSafeArea()
                .onTapGesture(perform: cancel.run)
            VStack(alignment: .leading, spacing: theme.space.m) {
                Text(title)
                    .font(theme.typography.content(.headline))
                    .foregroundStyle(theme.text)
                if let message {
                    Text(message)
                        .font(theme.typography.content(.callout))
                        .foregroundStyle(theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                FittedScroll(min: 0, max: theme.length("overlay.width") * 0.6) {
                    content
                        .environment(\.surfaceLevel, .overlay)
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
            .pitonShape(.m, fill: theme.color("overlay.background"))
            .shadow(color: .black.opacity(0.25), radius: 24, y: 8)
            .padding(theme.space.l)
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

/// A captioned list in a dialog's content (grants, files, sessions), straight on the dialog, with no panel around it.
/// The caption takes a role's color when what's listed is a warning or a loss.
struct PitonDialogList<Rows: View>: View {
    let caption: String
    let role: Role?
    let note: String?
    let rows: Rows
    @Environment(\.theme) private var theme

    init(_ caption: String, role: Role? = nil, note: String? = nil, @ViewBuilder rows: () -> Rows) {
        self.caption = caption
        self.role = role
        self.note = note
        self.rows = rows()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            SectionLabel(caption, color: role?.colors(theme).fg)
            rows
            if let note {
                Text(note).font(theme.typography.content(.footnote)).foregroundStyle(theme.dim)
            }
        }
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
