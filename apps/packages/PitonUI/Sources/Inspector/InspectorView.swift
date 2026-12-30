import PitonKit
import SwiftUI

/// The Inspector on screen: the kind its subject is. `RootView` shows it over the whole window (no sidebar, no
/// conversation) while the window's `ActionHandler` has one open. Its keys are its kind's keymap context's (`SessionInspector.Actions`).
struct InspectorView: View {
    let inspector: SessionInspector

    var body: some View {
        switch inspector.subject {
        case .diagram(let diagram, let page): DiagramInspector(diagram: diagram, page: page)
        case .file(let file): FileInspector(session: inspector.session, file: file)
        case .changes(let files): ChangesInspector(files: files, copy: inspector.copyText ?? "")
        }
    }
}

/// What every kind of Inspector shares: a bar over the kind's content, on the canvas. The bar has a quiet back button at
/// the leading edge, then the kind's own (`leading`: a file's explorer button), its `center` in the middle of the window (a
/// file's name, a diagram's switch), and its `trailing` controls at the other edge (a file's switch, a diagram's copy).
struct InspectorFrame<Leading: View, Center: View, Trailing: View, Content: View>: View {
    let actions: SessionInspector.Actions
    @ViewBuilder var leading: () -> Leading
    @ViewBuilder var center: () -> Center
    @ViewBuilder var trailing: () -> Trailing
    @ViewBuilder var content: () -> Content
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var handler

    var body: some View {
        VStack(spacing: 0) {
            // The ends take the same room, so the center sits in the middle of the bar; it gives way (a long name)
            // before their controls do.
            HStack(spacing: theme.space.m) {
                HStack(spacing: theme.space.s) {
                    #if os(macOS)
                        // The window has no title bar: this is its top row, past the traffic lights (the sidebar is
                        // hidden).
                        Color.clear.frame(width: WindowHeader<EmptyView>.trafficLightsWidth - theme.space.m, height: 1)
                    #endif
                    Button(actions.close.title, systemImage: "chevron.left") { handler.perform(actions.close) }
                        .buttonStyle(PitonButton(.glyph, role: .quiet))
                        .help(closeHelp)
                    leading()
                }
                .fixedSize()
                .frame(maxWidth: .infinity, alignment: .leading)
                center()
                    .layoutPriority(1)
                HStack(spacing: theme.space.s) { trailing() }
                    .fixedSize()
                    .frame(maxWidth: .infinity, alignment: .trailing)
            }
            .padding(.horizontal, theme.space.m)
            #if os(macOS)
                // It drags the window.
                .frame(height: WindowHeader<EmptyView>.height)
                .contentShape(Rectangle())
                .gesture(WindowDragGesture())
            #else
                .padding(.vertical, theme.space.s)
            #endif
            // Its controls take clicks, never keyboard focus (no focus ring): every one has its key (Esc, ⇥, ⌘C), and
            // the Inspector's keys don't follow focus.
            .focusable(false)
            .focusEffectDisabled()
            PitonDivider()
            content()
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.base)
        .keymapContext(actions.context)
    }

    /// The close button's tooltip: its title, and the key that does it on this path.
    private var closeHelp: String {
        let chord = handler.keymap.menuChord(for: actions.close, on: handler.path)
        return chord.map { "\(actions.close.title) (\(KeyEquivalents.display($0)))" } ?? actions.close.title
    }
}

extension EnvironmentValues {
    /// Opens a part of the shown session in the Inspector (a diagram's expand button); does nothing outside a window.
    @Entry var openInspector = OpenInspector.none
}

/// Opens `subject` in the window's Inspector. Equal per window, so a view reading it isn't invalidated when the window
/// redraws.
struct OpenInspector: Equatable {
    let id: ObjectIdentifier?
    let open: @MainActor (SessionInspector.Subject) -> Void

    static let none = OpenInspector(id: nil) { _ in }

    @MainActor
    init(_ handler: ActionHandler) {
        id = ObjectIdentifier(handler)
        open = { [weak handler] subject in handler?.inspect(subject) }
    }

    /// The search view's: `search`'s shown result takes the window first, since the Inspector is one of its session's.
    @MainActor
    init(_ search: SearchBrowserModel) {
        id = ObjectIdentifier(search)
        open = { [weak search] subject in search?.inspect(subject) }
    }

    private init(id: ObjectIdentifier?, open: @escaping @MainActor (SessionInspector.Subject) -> Void) {
        self.id = id
        self.open = open
    }

    @MainActor func callAsFunction(_ subject: SessionInspector.Subject) { open(subject) }

    static func == (a: OpenInspector, b: OpenInspector) -> Bool { a.id == b.id }
}
