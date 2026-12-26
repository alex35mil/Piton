import PitonKit
import SwiftUI

/// The session action picker (⌘K): what can be done to the session or chat it was opened for, each entry of its menu
/// (`SessionMenu`) a row, in the menu's order and sections; ↩ runs it. It closes before the action runs, so a dialog
/// opens over the window, not over the picker. The rows are taken as the picker opens.
struct SessionActionPicker: View {
    let handler: ActionHandler
    @State private var model: PickerModel

    init(handler: ActionHandler, target: SessionMenuTarget) {
        self.handler = handler
        _model = State(
            initialValue: PickerModel(Self.page(handler: handler, target: target), keymap: handler.keymap))
    }

    var body: some View {
        PickerOverlay(model: model, limit: .shared) { handler.choosingSessionAction = nil }
    }

    @MainActor
    static func page(handler: ActionHandler, target: SessionMenuTarget) -> PickerPage {
        let entries = SessionMenu.entries(for: target, actions: handler)
        let sections = MenuSection.sections(entries).map { section in
            PickerSection(section.title, items: section.entries.map { item($0, handler: handler) })
        }
        return PickerPage(
            context: .sessionActionPicker, title: title(target, handler.store), placeholder: "Search actions",
            sections: sections, empty: "No matching actions")
    }

    @MainActor
    private static func item(_ entry: MenuEntry, handler: ActionHandler) -> PickerItem {
        PickerItem(
            id: entry.id, title: entry.title, systemImage: entry.systemImage,
            keywords: [entry.section].compactMap { $0 },
            actions: [
                PickerAction(.runSessionAction, destructive: entry.role == .danger) { [weak handler] in
                    handler?.choosingSessionAction = nil
                    entry.run()
                }
            ])
    }

    /// The session or chat it acts on, by name: with the floating chat open, not the one the window's heading names.
    @MainActor
    private static func title(_ target: SessionMenuTarget, _ store: Store) -> String {
        switch target {
        case .session(let key): store.entry(key)?.displayTitle ?? "Session"
        case .chat(let chat): store.chat(chat)?.name ?? "Chat"
        }
    }
}
