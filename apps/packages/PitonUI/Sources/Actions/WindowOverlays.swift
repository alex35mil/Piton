import PitonKit
import SwiftUI

extension View {
    /// What the window's actions open over the screen in front: the expanded prompt, the memory editor, the palette and the pickers, a menu,
    /// a tooltip, a dialog, and iOS's image viewer. On the window's own content and on the floating panel's sheet (iPhone):
    /// a sheet covers whatever the window draws, so while it's up they open over it. `isFront`: this content is the one in
    /// front.
    func windowOverlays(store: Store, isFront: Bool) -> some View {
        modifier(WindowOverlays(store: store, isFront: isFront))
    }

    /// The window's open menu, tooltip, and dialog over this content, while it's the one in front: what `windowOverlays` has, and on
    /// its own in a prompt's settings sheet, which leaves the rest (an expanded prompt it's opened from) on the screen under it.
    func windowMenus(isFront: Bool) -> some View {
        modifier(WindowMenus(isFront: isFront))
    }
}

private struct WindowMenus: ViewModifier {
    let isFront: Bool
    @Environment(ActionHandler.self) private var actions

    func body(content: Content) -> some View {
        content
            // A select's menu (the prompt box's model, thinking, where it runs), over everything.
            .windowMenu(isFront ? actions.menu : nil) { actions.menu = nil }
            // A tooltip, over everything but never in the way of a click.
            .windowTooltip(isFront ? actions.tooltip : nil)
            // A question over everything (the trust question, a new worker's protected files): over the sidebar and any
            // picker too.
            .modalDialog(isFront ? actions.dialog : nil)
    }
}

private struct WindowOverlays: ViewModifier {
    let store: Store
    let isFront: Bool
    @Environment(ActionHandler.self) private var actions
    @Environment(ImageViewerModel.self) private var viewer

    private var editingMemory: ChatEntry? { isFront ? actions.editingMemory : nil }

    func body(content: Content) -> some View {
        overlaid(content)
            // The window's content and everything over it name a session's status as the host says.
            .environment(\.statusLabels, store.statusLabels)
    }

    private func overlaid(_ content: Content) -> some View {
        content
            // Under all the others: what the box opens (its menus, the palette, a dialog) is over it.
            .overlay {
                if isFront, let prompt = actions.expandedPrompt {
                    ExpandedPromptView(store: store, prompt: prompt).id(prompt.place)
                }
            }
            // The memory editor on the iPhone: a sheet.
            .sheet(
                item: Binding(
                    get: { PanelPresentation.current == .sheet ? editingMemory : nil },
                    set: { if $0 == nil { actions.editingMemory = nil } })
            ) { chat in
                MemoryEditorView(store: store, chat: chat, presentation: .sheet) { actions.editingMemory = nil }
                    .modalKeys()
            }
            .modalDismissal(isPresented: editingMemory != nil) { actions.editingMemory = nil }
            // Elsewhere: the same kind of panel as the floating panel, over it when both are open.
            .overlay {
                if let chat = editingMemory, PanelPresentation.current == .floating {
                    PitonPanel(
                        surface: .overlay, size: MemoryEditorView.size(in:), close: { actions.editingMemory = nil }
                    ) { _ in
                        MemoryEditorView(store: store, chat: chat, presentation: .floating) {
                            actions.editingMemory = nil
                        }
                    }
                    .transition(.opacity)
                }
            }
            .animation(.easeOut(duration: 0.15), value: editingMemory?.chat)
            .overlay {
                // It joins the modal stack itself (`PitonPicker`), under the id its key handling checks.
                if isFront, let path = actions.palette {
                    CommandPalette(handler: actions, path: path)
                }
            }
            .overlay {
                // The session picker (⌘T), a picker like the palette: it joins the modal stack itself.
                if isFront, actions.switchingSession {
                    SessionPicker(handler: actions)
                }
            }
            .overlay {
                // The session action picker (⌘K), over the floating panel when it acts on it.
                if isFront, let target = actions.choosingSessionAction {
                    SessionActionPicker(handler: actions, target: target)
                }
            }
            .overlay {
                // The flag panel (⌃F): it joins the modal stack itself, under the id its keys are asked by.
                if isFront, let panel = actions.flagging {
                    FlagPanel(model: panel).id(panel.modal)
                }
            }
            .windowMenus(isFront: isFront && actions.promptSettingsSheet == nil)
            #if os(iOS)
                // Over the whole app, without a sheet: the conversation shows through as a swipe down fades the backdrop.
                .overlay {
                    if isFront, let gallery = viewer.gallery {
                        ImageViewer(gallery: gallery) { viewer.close() }
                        .transition(.opacity)
                    }
                }
                .animation(.easeInOut(duration: 0.2), value: viewer.gallery == nil)
                .modalDismissal(isPresented: isFront && viewer.gallery != nil) { viewer.close() }
            #endif
    }
}
