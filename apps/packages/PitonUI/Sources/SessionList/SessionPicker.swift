import PitonKit
import SwiftUI

/// The session picker (⌘T): one list of the chats, live sessions, and drafts (`Store.switchable`): the unread ones first,
/// with the session list's bell, then those with a flag of high priority, then the rest, then those with one of low
/// priority. Within each, what needs the user comes first (needing input, then
/// drafts), then working, then idle, then the chats that aren't running, the latest activity first within each. A row is
/// its title (a draft's first line, a chat's name) over its project and, when it's for one, its tracker item's reference
/// (`app · #12`), with its kind tag, status, and bell on the right; a search matches each of its words in the title, the
/// project, the checkout, or the reference (`FuzzyMatch`). The flagged ones are listed running or not, with
/// the flag before the bell and its note after the project; a search matches the flag's name and note too. ↩ shows
/// it in the screen in front: the window, or the floating panel while that's open. ⌘↩ shows it in the floating panel.
/// The list is taken as the picker opens, so rows don't move under the user while they choose.
struct SessionPicker: View {
    let handler: ActionHandler
    @State private var model: PickerModel

    init(handler: ActionHandler) {
        self.handler = handler
        _model = State(initialValue: PickerModel(Self.page(handler: handler), keymap: handler.keymap))
    }

    var body: some View {
        PickerOverlay(model: model, limit: .shared) { handler.switchingSession = false }
    }

    @MainActor
    static func page(handler: ActionHandler) -> PickerPage {
        let items = handler.store.switchable.map { row in item(row, handler: handler) }
        return PickerPage(
            context: .sessionPicker, title: "Switch", placeholder: "Search chats and sessions",
            sections: [PickerSection(nil, items: items)], empty: "No chats, running sessions, or drafts")
    }

    @MainActor
    private static func item(_ row: Switchable, handler: ActionHandler) -> PickerItem {
        let project = row.project.map { URL(fileURLWithPath: $0).lastPathComponent }
        let labels = handler.store.statusLabels
        switch row {
        case .chat(let chat):
            let reference: String? = if case .parent(_, let item) = chat.scope { item.reference } else { nil }
            let status: [PickerAccessory] =
                chat.live.map { live in
                    [.badge(chat.session.map(labels.word) ?? labels.word(live.status), tone(live.status))]
                } ?? []
            return PickerItem(
                id: row.id, title: chat.name, subtitle: subtitle(project ?? "app", reference, row.flag),
                subtitleIsProse: row.flag?.summary != nil,
                accessories: [.badge(kind(chat), .quiet)] + status + marks(row),
                keywords: [project, reference].compactMap { $0 } + words(row.flag),
                actions: actions(.chat(chat.chat), show: "Show", handler: handler))
        case .session(let session, let live):
            return item(row, session, project, .badge(labels.word(session), tone(live.status)), handler: handler)
        case .flagged(let session):
            return item(row, session, project, .badge(labels.word(session), .quiet), handler: handler)
        case .draft(let draft, _):
            let prompt = NewPrompt(draft: draft)
            let reference = prompt?.session.item?.reference
            return PickerItem(
                id: row.id, title: draft.text.firstLine ?? "New session",
                subtitle: subtitle(project ?? "", reference), accessories: [.badge("Draft", .quiet)],
                keywords: [project, prompt?.session.checkout.label, reference].compactMap { $0 },
                actions: prompt.map { actions(.newSession($0), show: "Open", handler: handler) } ?? [])
        }
    }

    /// What a row does with its screen: ↩ shows it in the screen in front (the window, or the floating panel while it's
    /// open), ⌘↩ in the floating panel.
    @MainActor
    private static func actions(_ screen: SessionScreen, show: String, handler: ActionHandler) -> [PickerAction] {
        [
            PickerAction(.showSession, title: show, systemImage: "arrow.right") { [weak handler] in
                handler?.switchingSession = false
                handler?.show(screen)
            },
            PickerAction(.openFloating, systemImage: "rectangle.stack") { [weak handler] in
                handler?.switchingSession = false
                handler?.float(screen)
            },
        ]
    }

    /// A session's row, with `status` after its kind.
    @MainActor
    private static func item(
        _ row: Switchable, _ session: SessionEntry, _ project: String?, _ status: PickerAccessory,
        handler: ActionHandler
    ) -> PickerItem {
        let reference = session.item?.reference
        return PickerItem(
            id: row.id, title: session.displayTitle, subtitle: subtitle(project ?? "", reference, session.flag),
            subtitleIsProse: session.flag?.summary != nil,
            accessories: [.badge(kind(session), .quiet), status] + marks(row),
            keywords: [project, session.checkout.label, reference].compactMap { $0 } + words(session.flag),
            actions: actions(.session(session.key), show: "Show", handler: handler))
    }

    /// A row's flag, then its bell, after its tags: they vary in width, so only at the end do the marks line up.
    private static func marks(_ row: Switchable) -> [PickerAccessory] {
        (row.flag.map { [.flag($0)] } ?? []) + (row.unread ? [.unread] : [])
    }

    /// What a search finds a flagged row by.
    private static func words(_ flag: SessionFlag?) -> [String] {
        [flag?.kind?.name, flag?.kind?.short, flag?.note].compactMap { $0 }
    }

    /// A session's kind tag: Thread at the project's source, else Session.
    private static func kind(_ session: SessionEntry) -> String {
        switch session.kind {
        case .thread: "Thread"
        case .session, .chat: "Session"
        }
    }

    /// A chat's kind tag: Assistant, Project, or its parent's kind.
    private static func kind(_ chat: ChatEntry) -> String {
        switch chat.scope {
        case .app: "Assistant"
        case .project: "Project"
        case .parent: chat.parentKind?.label ?? "Chat"
        }
    }

    /// The project, the tracker item's reference when there's one, and its flag's note: `app · #12`.
    private static func subtitle(_ project: String, _ reference: String?, _ flag: SessionFlag? = nil) -> String {
        [project, reference, flag?.summary].compactMap { $0 }.joined(separator: " \u{00b7} ")
    }

    /// A status's color, as the sidebar's cards show it: needing input in the warning color, working in the accent,
    /// idle quiet.
    private static func tone(_ status: SessionStatus) -> PickerTone {
        switch status {
        case .needsInput: .warning
        case .working: .accent
        case .idle, .stopping: .quiet
        }
    }
}
