import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// Whether a prompt box takes input. A disabled box keeps its text, dimmed, while what it sent runs (a session being
/// created); it takes no typing, sends nothing, and gives up focus.
enum PromptState: Equatable {
    case enabled
    case disabled
}

/// What a prompt box's send does: a new or failed session's first prompt, or a live session's message.
enum PromptSend {
    /// The first prompt: a new session's submit, or a failed first run's retry.
    case first((MessageText) -> Void)
    /// A live session's message: `working` shows Steer (Follow up in its menu) and Abort instead of Send. `editing` is
    /// the queued message open in the box, sent back to the queue as edited. `editLast` opens the queued message closest
    /// to the box (↑ in an empty box), when there is one.
    case live(
        working: Bool, send: (SendMode, MessageText) -> Void, abort: () -> Void, editing: QueueEditing?,
        editLast: (() -> Void)?)
}

/// A queued message open in the prompt box: shown above its text with Cancel, which leaves it as it was.
struct QueueEditing {
    let lane: Delivery
    let cancel: () -> Void
}

/// What a box says over the conversation, just above it.
enum BoxNote: Equatable {
    /// The host or the box refused a change (an image, the text).
    case refused(String)
    /// Another device's newer text replaced this box's.
    case replaced
}

/// A box's note: at the body size, in a card with a ✕. A refusal is outlined in the danger color.
private struct BoxNoteView: View {
    let note: BoxNote
    let close: () -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: theme.space.s) {
            switch note {
            case .refused(let message):
                Image(systemName: "exclamationmark.triangle").foregroundStyle(theme.danger.fg)
                Text(message).foregroundStyle(theme.text)
            case .replaced:
                Image(systemName: "arrow.triangle.2.circlepath").foregroundStyle(theme.dim)
                Text("Updated from another device").foregroundStyle(theme.secondary)
            }
            Spacer(minLength: theme.space.s)
            Button("Close", systemImage: "xmark", action: close)
                .buttonStyle(PitonButton(.glyph, role: .quiet, size: .s))
                .labelStyle(.iconOnly)
        }
        .font(theme.typography.content(.body))
        .fixedSize(horizontal: false, vertical: true)
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
        .pitonShape(.m, fill: theme.color("menu.background"), border: border)
        .shadow(color: .black.opacity(0.2), radius: 12, y: 4)
    }

    private var border: Color {
        switch note {
        case .refused: theme.danger.fg.opacity(0.55)
        case .replaced: theme.hairline
        }
    }
}

/// Every session screen's prompt box: one surface with its images (thumbnails, `AttachmentsRow`) and its text, which
/// grows with its content up to the theme's line count and then scrolls, above the buttons row: + (attach images), then
/// the `leading` controls (model and thinking, and a new session's where and sandbox or host) on the left, Send (or
/// Steer and Abort) on the right. Images also come by pasting (Paste with only images on the pasteboard; one that holds
/// text pastes the text) and dropping files on the box. Its text and images are a draft the host keeps (`PromptDraft`,
/// `DraftImages`): the text saved after a pause in typing and when the box goes, each image as it's added or removed, all
/// shown on every device.
///
/// On the Mac an enabled box holds keyboard focus whenever no modal is open: it takes it as it appears, back when the
/// last modal closes, and back when its window becomes key again (returning from another app), and a disabled box gives
/// it up. iOS keeps the keyboard down until a tap.
///
/// It opens over the whole window for a long draft (`ExpandedPrompt`), and is drawn there then: its screen keeps only its room.
struct PromptBox<Leading: View>: View {
    let store: Store
    /// Whose box it is: what it offers after a `/` or an `@` is listed for it.
    let place: PromptPlace
    let draft: PromptDraft
    let images: DraftImages
    let placeholder: String
    var state: PromptState = .enabled
    let send: PromptSend
    @ViewBuilder let leading: () -> Leading
    @State private var memory: PromptBoxMemory
    /// The box's height in its screen.
    @State private var room: CGFloat = 0
    @Environment(ActionHandler.self) private var actions

    init(
        store: Store, place: PromptPlace, draft: PromptDraft, images: DraftImages, placeholder: String,
        state: PromptState = .enabled, send: PromptSend, @ViewBuilder leading: @escaping () -> Leading
    ) {
        self.store = store
        self.place = place
        self.draft = draft
        self.images = images
        self.placeholder = placeholder
        self.state = state
        self.send = send
        self.leading = leading
        _memory = State(initialValue: PromptBoxMemory(store: store))
    }

    private var expanded: ExpandedPrompt? {
        actions.expandedPrompt.flatMap { $0.owner === memory ? $0 : nil }
    }

    var body: some View {
        VStack(spacing: 0) {
            if expanded != nil {
                Color.clear.frame(height: room)
            } else {
                content(in: .screen)
                    .onGeometryChange(for: CGFloat.self) {
                        $0.size.height
                    } action: {
                        room = $0
                    }
            }
        }
        // What's drawn over the window is made of what this box is given, each time it's given something.
        .onChange(of: EachUpdate()) { expanded?.box = AnyView(content(in: .window)) }
        .onPromptRequest(\.expand) { _ in expand() }
        // The screen went (another session, the panel closed, a first run live): nothing's left to go back to.
        .onDisappear { if expanded != nil { actions.closeExpandedPrompt() } }
    }

    private func content(in surface: PromptBoxSurface) -> some View {
        PromptBoxContent(
            store: store, place: place, draft: draft, images: images, placeholder: placeholder, state: state,
            send: send,
            surface: surface, memory: memory,
            resize: {
                switch surface {
                case .screen: expand()
                case .window: actions.closeExpandedPrompt()
                }
            }, leading: leading)
    }

    private func expand() {
        guard actions.expandedPrompt == nil else { return }
        #if os(iOS)
            switch HardwareKeyboard.shared.state {
            case .connected: memory.takesFocusBack = true
            case .absent: memory.takesFocusBack = memory.editor.hasFocus
            }
        #endif
        actions.expand(ExpandedPrompt(owner: memory, box: AnyView(content(in: .window))))
    }
}

extension CoordinateSpaceProtocol where Self == NamedCoordinateSpace {
    /// A prompt box's own.
    fileprivate static var promptBox: NamedCoordinateSpace { .named("piton.prompt-box") }
}

/// Never the same as another: what changes with each update of the view that makes it.
private struct EachUpdate: Equatable {
    static func == (_: EachUpdate, _: EachUpdate) -> Bool { false }
}

/// What a prompt box is drawn on.
enum PromptBoxSurface {
    /// In its screen.
    case screen
    /// Over the whole window.
    case window
}

/// What a prompt box keeps wherever it's drawn.
@MainActor
@Observable
final class PromptBoxMemory {
    @ObservationIgnored let editor = PromptEditor()
    /// The attached images as fetched, for their thumbnails and the viewer.
    @ObservationIgnored let library: ImageLibrary
    /// The note the user closed: hidden until another one shows.
    var closedNote: BoxNote?
    #if os(iOS)
        /// Whether the text has the focus again once the box is back in its screen: it had it, or there's a keyboard for it.
        @ObservationIgnored var takesFocusBack = false
    #endif

    init(store: Store) { library = ImageLibrary(store: store) }
}

/// A prompt box as it's drawn, in its screen or over the window.
private struct PromptBoxContent<Leading: View>: View {
    let store: Store
    let place: PromptPlace
    let draft: PromptDraft
    let images: DraftImages
    let placeholder: String
    let state: PromptState
    let send: PromptSend
    let surface: PromptBoxSurface
    let memory: PromptBoxMemory
    /// To the other surface.
    let resize: () -> Void
    let leading: () -> Leading
    /// What it offers for what's typed. Its own: a list that's open closes as the box goes to the other surface.
    @State private var suggestions: PromptSuggestions
    /// The text's top in the box.
    @State private var textTop: CGFloat = 0
    @State private var saving: Task<Void, Never>?
    @FocusState private var focused: Bool
    /// The images selected by keyboard (`prompt.select_images`): while there's one, the keys are the selection's.
    @State private var imageSelection: ImageSelection?
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions
    /// The modal it's inside (the floating panel's), or none: the window's own.
    @Environment(\.inModal) private var inModal
    @Environment(ImageViewerModel.self) private var viewer: ImageViewerModel?
    /// What comes from elsewhere in the window: a quote, and on the Mac what's typed.
    @State private var link = PromptBoxLink()
    #if os(macOS)
        @Environment(\.controlActiveState) private var windowState
    #endif

    init(
        store: Store, place: PromptPlace, draft: PromptDraft, images: DraftImages, placeholder: String,
        state: PromptState, send: PromptSend, surface: PromptBoxSurface, memory: PromptBoxMemory,
        resize: @escaping () -> Void, leading: @escaping () -> Leading
    ) {
        self.store = store
        self.place = place
        self.draft = draft
        self.images = images
        self.placeholder = placeholder
        self.state = state
        self.send = send
        self.surface = surface
        self.memory = memory
        self.resize = resize
        self.leading = leading
        _suggestions = State(
            initialValue: PromptSuggestions(editor: memory.editor, source: .init(store: store, place: place)))
    }

    private var editor: PromptEditor { memory.editor }
    private var library: ImageLibrary { memory.library }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.length("prompt.gap")) {
            if case .live(_, _, _, let editing?, _) = send {
                EditingBar(editing: editing)
            }
            if !images.isEmpty {
                AttachmentsRow(
                    images: images, library: library, enabled: state == .enabled, selection: imageSelection,
                    open: preview)
            }
            text
            HStack(spacing: theme.space.xs) {
                AttachButton(images: images)
                leading()
                Spacer(minLength: theme.space.s)
                buttons
            }
            .disabled(state == .disabled)
        }
        .padding(theme.length("prompt.padding"))
        // A quiet outline, focused or not. Over the window, the window is its surface.
        .pitonShape(
            .m, fill: surface == .screen ? theme.raised : .clear,
            border: surface == .screen ? theme.color("prompt.border.color") : .clear
        )
        // Over the conversation's last lines, just above the box: it moves nothing.
        .overlay(alignment: .top) { noteLayer }
        .onChange(of: place) { _, place in suggestions.list(from: .init(store: store, place: place)) }
        // Another text from outside: what was typed of a command or a file may be gone.
        .onChange(of: draft.text) { suggestions.moved() }
        // Once it's over, the same note can show again.
        .onChange(of: note) { _, now in if now == nil { memory.closedNote = nil } }
        .contentShape(Rectangle())
        // Its keys (⇧⌘M, ⇧⌘U, ⇧⌘I by default) while focus is in it.
        .keymapContext(.forPrompt(draft.target))
        // ↩ and ⌥↩ (the keymap's `steer` and `follow_up`) while focus is in it.
        .onChange(of: actions.promptRequests.send) { _, request in
            if focused { submit(request.mode) }
        }
        // ↑ in an empty box (the keymap's `prompt.edit_last_queued`): the queued message closest to it opens here.
        .onChange(of: actions.promptRequests.editQueued) {
            if focused, case .live(_, _, _, _, let editLast?) = send { editLast() }
        }
        // Whether ↑ opens a queued message: the keys read it before the text sees the key.
        .onChange(of: upEdits, initial: true) { _, edits in
            if focused, actions.promptBox.editable != edits { actions.promptBox.editable = edits }
        }
        .onChange(of: focused) { _, now in
            #if os(macOS)
                // The question or another area has the keys, and only a press in the box takes them back (`PressMonitor`): a
                // focus nobody asked for (the window gives its field one as it becomes key again) is given up.
                if now, actions.answering != nil || actions.focusedArea(in: inModal) != .prompt {
                    focused = false
                    return
                }
            #else
                // A tap in the box takes the keys back from the question.
                if now { actions.returnToPrompt() }
            #endif
            let edits = now && upEdits
            if actions.promptBox.editable != edits { actions.promptBox.editable = edits }
            let editing = now && holdsQueued
            if actions.promptBox.editing != editing { actions.promptBox.editing = editing }
        }
        // Whether Esc cancels: a queued message is open here.
        .onChange(of: holdsQueued, initial: true) { _, holds in
            if focused, actions.promptBox.editing != holds { actions.promptBox.editing = holds }
        }
        // Esc (the keymap's `cancel_edit`) while a queued message is open here: Cancel.
        .onChange(of: actions.promptRequests.cancelEdit) {
            if focused, case .live(_, _, _, let editing?, _) = send { editing.cancel() }
        }
        // ⇧⌘I: the first image selected; the selection takes the keys until it ends.
        .onPromptRequest(\.focusImages) { _ in
            guard state == .enabled else { return }
            imageSelection = ImageSelection(count: images.attached.count)
            AppLogging.shared.record(
                "images.select count=\(images.attached.count) selected=\(imageSelection != nil)", category: "prompt",
                detail: .info)
        }
        // ⇧⌘E: the paste closest to the caret.
        .onPromptRequest(\.openPaste) { _ in
            if state == .enabled, let paste = editor.closestPaste { references.open(.paste(paste)) }
        }
        // Another device removed some: the selection stays inside what's left.
        .onChange(of: images.attached.count) { _, count in
            imageSelection = imageSelection?.clamped(count: count)
        }
        #if os(macOS)
            // Only while the selection owns the keyboard: no menu or modal open, and the text (which keeps focus) not
            // left for something else.
            .onChange(
                of: imageSelection != nil && state == .enabled && actions.isFront(inModal) && actions.menu == nil
                    && focused
            ) { _, selecting in link.pressImages = selecting ? { key in pressImages(key) } : nil }
            // A press in the box takes the keys back from the question, before the text sees it and takes the focus.
            .background(
                PressMonitor {
                    if state == .enabled, actions.isFront(inModal), actions.menu == nil { actions.returnToPrompt() }
                })
        #endif
        // A menu or a modal over the box, or focus leaving it, ends the selection: its keys are someone else's then.
        .onChange(of: actions.isFront(inModal)) { _, front in if !front { endImageSelection("modal") } }
        .onChange(of: actions.menu?.id) { _, menu in if menu != nil { endImageSelection("menu") } }
        .onChange(of: focused) { _, now in if !now { endImageSelection("focus") } }
        // A click anywhere on the box (between its controls too) puts the caret in the text, and ends an image selection.
        .simultaneousGesture(
            TapGesture().onEnded {
                endImageSelection("click")
                // On the Mac the text always has focus anyway; so does it on iOS with a hardware keyboard. Touch-only,
                // a tap on a control (+, a select) isn't a tap on the text: raising the on-screen keyboard there would
                // push the box up while the control's menu opens.
                #if os(macOS)
                    if state == .enabled { focused = true }
                #else
                    switch HardwareKeyboard.shared.state {
                    case .connected: if state == .enabled { focused = true }
                    case .absent: break
                    }
                #endif
            }
        )
        // Image files dropped on the box are attached.
        .dropDestination(for: URL.self) { urls, _ in
            guard state == .enabled else { return false }
            let files = urls.compactMap(AttachableImages.read(url:))
            guard !files.isEmpty else { return false }
            Task { await images.add(files) }
            return true
        }
        // Outside the box's own shape and gestures, which end at its edge.
        .modifier(
            PromptSuggestionsLayer(model: suggestions, edge: suggestionsEdge, active: state == .enabled && focused)
        )
        .coordinateSpace(.promptBox)
        .onDisappear { saveNow() }
        .modifier(LinksPromptBox(link: link, editor: editor, enabled: state == .enabled))
        #if os(macOS)
            .onAppear {
                link.takeFocus = takeTyping
                takeFocus()
            }
            .onChange(of: state) { takeFocus() }
            // The Inspector over the window's box, or a modal: the box gives up focus, so typing never reaches it hidden,
            // and takes it back when that closes.
            .onChange(of: actions.isFront(inModal)) { takeFocus() }
            // The question over the box takes the keys (⇥), as a flag's note being edited and the find bar do, and gives
            // them back. A message's text just selected brings them back from another area, and keeps its selection: what's typed
            // comes here all the same (`PromptBoxLink`).
            .onChange(of: actions.promptHasKeys) { _, has in
                if !has || !readsText { takeFocus() }
            }
            // Back in the window (from another app or window): whatever took the first responder while it was away (the
            // window itself, the hosting view), the box takes focus again. Not over an open menu, and not from another
            // field being edited (a question's pattern), which keeps its focus.
            .onChange(of: windowState) { _, now in
                switch now {
                case .key:
                    guard actions.menu == nil, !otherFieldEditing else { return }
                    if !focused, state == .enabled, actions.isFront(inModal) {
                        let holder = NSApp.keyWindow?.firstResponder.map { "\(type(of: $0))" } ?? "none"
                        AppLogging.shared.record(
                            "focus.window_key retake from=\(holder)", category: "prompt", detail: .info)
                    }
                    takeFocus()
                case .active, .inactive: break
                @unknown default: break
                }
            }
            // A click in the session list takes no focus (the Mac's is a plain stack); if it gets focus anyway (iOS's native
            // list), the box takes it back. Questions' fields and menus elsewhere keep theirs.
            .onChange(of: actions.focused) { _, context in
                switch context {
                case .sessionList: takeFocus()
                case .app, .conversation, .prompt, .newSessionPrompt, .question, .questionRows, .picker, .diagram,
                    .explorer, .changes, .reviewPanel, .focusedReviewPanel, .sessionPicker,
                    .projectPicker, .trackerPicker, .workerPicker, .commandPalette, .sessionActionPicker,
                    .search, .find, .findBar, .floatingPanel:
                    break
                }
            }
        #else
            // The same with a hardware keyboard; without one, the question has no keys to take.
            // Given up as soon as the keys go elsewhere, whatever is over the box by then (the widgets slid in), and taken back
            // once nothing is.
            .onChange(of: actions.promptHasKeys) { _, has in
                switch HardwareKeyboard.shared.state {
                case .connected: if !has { focused = false }
                case .absent: break
                }
            }
            .onChange(of: actions.promptMayFocus(in: inModal)) { _, may in
                switch HardwareKeyboard.shared.state {
                case .connected: if may { focused = state == .enabled }
                case .absent: break
                }
            }
        #endif
    }

    private func endImageSelection(_ why: String) {
        guard imageSelection != nil else { return }
        imageSelection = nil
        AppLogging.shared.record("images.end reason=\(why)", category: "prompt", detail: .info)
    }

    /// A key while images are selected: it moves, extends, selects all, removes, previews, or ends the selection.
    private func pressImages(_ key: ImageKey) -> Bool {
        guard let current = imageSelection else { return false }
        let attached = images.attached
        let outcome = current.press(key, count: attached.count)
        imageSelection = outcome.selection
        AppLogging.shared.record(
            "images.key \(key) range=\(current.range) -> \(outcome.selection.map { "\($0.range)" } ?? "none") "
                + "action=\(outcome.action.map { "\($0)" } ?? "none") count=\(attached.count)",
            category: "prompt", detail: .info)
        switch outcome.action {
        case .remove(let range)?:
            let removed = range.filter(attached.indices.contains).map { attached[$0] }
            Task { await images.remove(removed) }
        case .preview(let index)?:
            preview(index)
        case nil:
            break
        }
        return outcome.handled
    }

    /// Opens the viewer on the attached images, at `index`: a click on a thumbnail, or Space on the selection.
    private func preview(_ index: Int) {
        let sources = images.attached.map { ImageSource.draft(key: images.key, image: $0.id) }
        viewer?.open(sources, at: index, library: library)
    }

    private var text: some View {
        PromptText(
            placeholder: placeholder, text: Binding(get: { draft.text }, set: { edit($0) }), state: state,
            height: textHeight, editor: editor, tookFocus: tookFocus,
            actions: PromptTextActions(
                // The keymap's `steer` (↩) and `follow_up` (⌥↩) take Return first (`promptRequests.send`); this is for a
                // Return no binding took.
                submit: { submit(.steer) },
                attach: { [images] pasted in Task { await images.add(pasted) } },
                press: { [actions] chord in
                    if actions.promptSuggestions?.press(chord) == true { return true }
                    return switch actions.press(chord) {
                    case .passThrough: false
                    case .run, .pending, .cancelled, .off: true
                    }
                },
                caret: { [suggestions] change in
                    switch change {
                    case .typed: suggestions.typed()
                    case .moved: suggestions.moved()
                    }
                },
                references: references)
        )
        .focused($focused)
        .disabled(state == .disabled)
        .padding(.trailing, theme.control.iconSize)
        .overlay(alignment: .topTrailing) { resizeButton }
        .onGeometryChange(for: CGFloat.self) {
            $0.frame(in: .promptBox).minY
        } action: {
            textTop = $0
        }
        // In line with the controls' text below it; off the box's top edge as before when it's first.
        .padding(.horizontal, theme.space.xs)
        .padding(.top, images.isEmpty ? theme.space.xs : 0)
    }

    private var references: ReferenceOffer {
        actions.references(of: session) { [editor] paste in editor.unfold(paste) }
    }

    /// The session it's for, once it's made.
    private var session: SessionKey? {
        switch draft.target {
        case .session(let key): key
        case .newSession: nil
        }
    }

    private var tookFocus: (@MainActor () -> Void)? {
        guard takesFocus else { return nil }
        return { focused = true }
    }

    /// Whether the text has the focus as it's drawn here: over the window it's to be typed in, and back in its screen it's as it
    /// was there. (On the Mac an enabled box takes it anyway, `takeFocus`.)
    private var takesFocus: Bool {
        switch surface {
        case .window: actions.promptMayFocus(in: inModal)
        case .screen:
            #if os(macOS)
                false
            #else
                memory.takesFocusBack && actions.promptMayFocus(in: inModal)
            #endif
        }
    }

    private var suggestionsEdge: PromptSuggestionsEdge {
        switch surface {
        case .screen: .aboveBox
        case .window:
            .inBox { [editor, textTop, theme] in
                let line = editor.caretLine ?? 0...PromptText.line(theme)
                return textTop + line.lowerBound...textTop + line.upperBound
            }
        }
    }

    private var textHeight: PromptTextHeight {
        switch surface {
        case .screen:
            let least = max(Int(theme.number("prompt.lines.min")), 1)
            return .lines(least...max(Int(theme.number("prompt.lines.max")), least))
        case .window: return .fill
        }
    }

    /// Over the whole window, or back in its screen: beside the text's first line, taking no room from its height.
    private var resizeButton: some View {
        let (title, symbol) =
            switch surface {
            case .screen: ("Expand", "arrow.up.left.and.arrow.down.right")
            case .window: ("Shrink", "arrow.down.right.and.arrow.up.left")
            }
        return Button(title, systemImage: symbol, action: resize)
            .buttonStyle(PitonButton(.glyph, role: .quiet))
            .font(.system(size: theme.typography.points(.caption)))
            .glyphEdge(glyph: theme.typography.points(.caption))
            .pitonTooltip(
                actions.help(title, .toggleFullWindowPrompt, on: KeymapContext.forPrompt(draft.target).path),
                tap: .containerTaps
            )
            .frame(height: PromptText.line(theme))
    }

    /// What the box has to say: an image change that didn't happen, the host's refusal of the text, or that another
    /// device's text replaced it. A text save lost with the connection isn't one: the store sends it again.
    private var note: BoxNote? {
        if let problem = images.problem { return .refused(problem.description) }
        if let refusal = draft.refusal { return .refused(refusal.message) }
        if draft.replaced { return .replaced }
        return nil
    }

    /// The note, floating just above the box, or over its top in the window, until closed (or, for another device's text, for
    /// the theme's toast duration); a new note shows again.
    @ViewBuilder private var noteLayer: some View {
        if let note, note != memory.closedNote {
            // The guide's closure is Sendable: it takes the gap as a value, not the main actor's theme.
            let gap = theme.space.s
            let surface = surface
            BoxNoteView(note: note) { memory.closedNote = note }
                .alignmentGuide(VerticalAlignment.top) { dimensions in
                    switch surface {
                    case .screen: dimensions[VerticalAlignment.bottom] + gap
                    case .window: dimensions[VerticalAlignment.top]
                    }
                }
                .transition(.opacity)
                .task(id: note) {
                    switch note {
                    case .refused: return
                    case .replaced:
                        try? await Task.sleep(for: .seconds(theme.number("toast.duration")))
                        if !Task.isCancelled { memory.closedNote = note }
                    }
                }
        }
    }

    /// ↑ opens the queued message closest to the box: the box is empty (no text, no images) and one can be edited.
    private var upEdits: Bool {
        guard state == .enabled, draft.text.isEmpty, images.isEmpty else { return false }
        switch send {
        case .live(_, _, _, nil, _?): return true
        case .live, .first: return false
        }
    }

    /// A queued message is open in the box.
    private var holdsQueued: Bool {
        if case .live(_, _, _, _?, _) = send { return true }
        return false
    }

    /// Nothing to send yet. A live session's message waits in the store's queue behind the box's images still on their
    /// way, so they count. A first prompt (a new session, a failed run's retry) is made from the host's draft at once,
    /// so it waits until they're there. A queued message open in the box always sends: sent empty, the core removes it
    /// from the queue.
    private var empty: Bool {
        switch send {
        case .live(_, _, _, _?, _): return false
        case .live: break
        case .first: if !images.waiting.isEmpty { return true }
        }
        return draft.text.isBlank && images.isEmpty
    }

    @ViewBuilder private var buttons: some View {
        switch send {
        case .first:
            Button("Send", systemImage: "arrow.up") { submit(.prompt) }
                .buttonStyle(PitonButton(prompt: .icon, tone: .send))
                .disabled(empty)
        case .live(let working, _, let abort, _, _):
            if working {
                Button("Abort", systemImage: "stop.fill", action: abort)
                    .buttonStyle(PitonButton(prompt: .icon, tone: .role(.danger)))
                SteerButton(disabled: empty) { mode in submit(mode) }
            } else {
                Button("Send", systemImage: "arrow.up") { submit(.prompt) }
                    .buttonStyle(PitonButton(prompt: .icon, tone: .send))
                    .disabled(empty)
            }
        }
    }

    #if os(macOS)
        /// Whether another text in the key window is being edited: it's the first responder while this box doesn't have
        /// focus.
        private var otherFieldEditing: Bool {
            guard !focused, let editor = NSApp.keyWindow?.firstResponder as? NSTextView else { return false }
            return editor.isEditable
        }

        /// Whether text that's only read has the first responder: a message's, being selected.
        private var readsText: Bool {
            switch NSApp.keyWindow?.firstResponder {
            case let text as NSTextView: !text.isEditable
            case is CodeCanvasView: true
            default: false
            }
        }

        /// Whether the focus is the box's to have: its screen is in front (no modal or Inspector over the
        /// one it's in), and neither the question over it, a flag's note, nor an open find bar has the keys.
        private var mayFocus: Bool { actions.promptMayFocus(in: inModal) }

        /// Gives the text the focus for a key pressed elsewhere, which goes on to it; false when it can't have it.
        private func takeTyping() -> Bool {
            // From another area, which keeps the box from it.
            actions.returnToPrompt()
            return mayFocus && editor.takeFocus()
        }

        /// An enabled box takes focus while it may (`mayFocus`); a disabled one, or one under the Inspector, a modal, or a
        /// question with the keys, gives it up.
        private func takeFocus() {
            switch state {
            case .enabled where mayFocus:
                // After the modal's own focus has gone, and unless a question that came with the box took the keys meanwhile.
                Task {
                    await Task.yield()
                    if state == .enabled, mayFocus { focused = true }
                }
            case .enabled, .disabled:
                focused = false
            }
        }
    #endif

    private func edit(_ text: MessageText) {
        draft.edit(text)
        saving?.cancel()
        let draft = draft
        saving = Task {
            try? await Task.sleep(for: .milliseconds(600))
            guard !Task.isCancelled else { return }
            await draft.commit()
        }
    }

    private func saveNow() {
        guard saving != nil else { return }
        saving?.cancel()
        saving = nil
        let draft = draft
        Task { await draft.commit() }
    }

    /// Sends the box: while the agent works as `mode` (a steer or a follow-up); when it's idle, as a message.
    private func submit(_ mode: SendMode) {
        let text = draft.text.trimmed
        guard state == .enabled, !empty else { return }
        saving?.cancel()
        saving = nil
        switch send {
        case .first(let first): first(draft.text)
        case .live(let working, let live, _, _, _): live(working ? mode : .prompt, text)
        }
        // Sent, there's nothing left to write.
        actions.closeExpandedPrompt()
    }
}

#if os(macOS)
    /// Runs `press` as the mouse goes down over the view it's behind, before any view sees the event, which goes on.
    private struct PressMonitor: NSViewRepresentable {
        let press: () -> Void

        func makeNSView(context: Context) -> MonitorView {
            let view = MonitorView()
            view.press = press
            return view
        }

        func updateNSView(_ view: MonitorView, context: Context) { view.press = press }

        final class MonitorView: NSView {
            var press: () -> Void = {}
            private var monitor: Any?

            override func viewDidMoveToWindow() {
                super.viewDidMoveToWindow()
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                guard let window else { return }
                monitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown]) {
                    [weak self, weak window] event in
                    guard let self, event.window === window else { return event }
                    MainActor.assumeIsolated {
                        if self.bounds.contains(self.convert(event.locationInWindow, from: nil)) { self.press() }
                    }
                    return event
                }
            }

            override func removeFromSuperview() {
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
                super.removeFromSuperview()
            }
        }
    }
#endif

/// Steer, with Follow up in its menu: one solid button with two sides, the symbol on the left (steers now) and a caret on
/// the right (the menu: Steer now, Follow up after), a rule between them. What Send is while the agent works.
private struct SteerButton: View {
    let disabled: Bool
    let send: (SendMode) -> Void
    @State private var frame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        let height = theme.length("prompt.control.height")
        // One surface under both sides: the send button's.
        let colors = ButtonColors(.prompt(.icon, .send), enabled: !disabled, theme: theme)
        HStack(spacing: 0) {
            Button("Steer", systemImage: "arrow.turn.up.right") { send(.steer) }
                .buttonStyle(PitonButton(prompt: .side(width: height), tone: .send))
            Rectangle()
                .fill(colors.text.opacity(0.35))
                .frame(width: theme.borderWidth, height: height * 0.55)
            Button {
                openMenu()
            } label: {
                Label("More", systemImage: "chevron.down")
                    .font(.system(size: theme.typography.points(.caption) * 0.8, weight: .semibold))
            }
            .buttonStyle(PitonButton(prompt: .side(width: height * 0.75), tone: .send))
        }
        .background(colors.fill, in: PitonShape(.s, in: theme))
        .disabled(disabled)
        .onGeometryChange(for: CGRect.self) {
            $0.frame(in: .global)
        } action: {
            frame = $0
        }
    }

    private func openMenu() {
        let list = PitonMenuList(
            entries: [
                MenuEntry(id: "steer", title: "Steer now", systemImage: "arrow.turn.up.right") { send(.steer) },
                MenuEntry(id: "follow", title: "Follow up after", systemImage: "text.append") { send(.followUp) },
            ], close: { actions.menu = nil })
        actions.menu = WindowMenu(anchor: frame, content: AnyView(list))
    }
}

/// Above an edited queued message's text: what it is (it isn't sent while it's here, nor what's after it in its lane),
/// and Cancel. Sending the box (↩ or ⌥↩) saves it in its place and lane.
private struct EditingBar: View {
    let editing: QueueEditing
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.s) {
            Image(systemName: "pencil").foregroundStyle(theme.dim)
            Text(editing.lane == .steer ? "Editing a queued steer" : "Editing a queued follow-up")
                .font(theme.typography.data(.caption))
                .foregroundStyle(theme.secondary)
                .lineLimit(1)
            Spacer(minLength: theme.space.s)
            Button("Cancel", action: editing.cancel)
                .buttonStyle(PitonButton(.ghost, role: .quiet, size: .s))
        }
    }
}
