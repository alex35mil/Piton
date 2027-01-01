import PitonKit
import SwiftUI

/// Runs the window's actions (`AppAction`): menus, the command palette, buttons, and shortcuts all go through
/// `perform`. Owns the window state those actions change (the selected session, the new-session flow, the window's
/// dialog, the palette) and the key matching: the focus path and the pending sequence. `RootView` creates one and
/// publishes it to the menus (`focusedSceneValue`) and its views (the environment).
@MainActor
@Observable
public final class ActionHandler {
    let store: Store
    /// What the window's detail shows. Changing it closes the touch side panel of widgets, the Inspector, and the
    /// explorer: they were the old session's. The floating panel closes when the window comes to show what it has.
    var selected: SessionScreen? {
        didSet {
            guard selected != oldValue else { return }
            // Another screen starts in its prompt box.
            if selected?.isSame(as: oldValue) != true { heldAreas[nil] = nil }
            contextShown = false
            questionFocus = questionFocus.filter { $0.modal != nil }
            if let explorer, explorer.model.session != selection { self.explorer = nil }
            if let inspector, !inspector.belongs(to: selection) { self.inspector = nil }
            if let floating, floating.isSame(as: selected) { self.floating = nil }
            pruneFinders()
            if selected?.isSame(as: oldValue) != true {
                sessionFilter.closeDialog()
                keepOpenRow()
            }
        }
    }
    /// The Review Panels left open, by session: a session's comes back with it, until it's closed or the app quits.
    private var reviewPanels: [SessionKey: PreviewPanelModel] = [:]
    /// How the user left the conversation and the Review Panel beside it on this device, whatever room there is now; nil until
    /// they resize them.
    private(set) var chosenSplit: PreviewPanelSplit.Chosen? = {
        guard let kept = UserDefaults.standard.array(forKey: chosenSplitKey) as? [Double], kept.count == 2 else {
            return nil
        }
        return PreviewPanelSplit.Chosen(conversation: kept[0], panel: kept[1])
    }()
    private static let chosenSplitKey = "review_panel.split"
    /// How the conversation and the Review Panel share the room, or would, as the layout last measured (`roomMeasured`); nil
    /// where the panel doesn't fit beside it.
    private(set) var reviewPanelBeside: PreviewPanelSplit?
    /// Where the detail starts, from the window's top: under an iPad's navigation bar, and so does a panel beside the conversation.
    var reviewPanelTop: CGFloat = 0
    /// What the selected session's agent showed while the user was away from it, or this moment.
    @ObservationIgnored private var arrived: PreviewRevisionRef?
    /// The Inspector over the whole window, while one is open: one part of the selected session, looked into on its own
    /// (`RootView` shows it and hides the sidebar).
    var inspector: SessionInspector? {
        didSet {
            if inspector != oldValue { matcher.cancel() }
            if inspector?.subject != oldValue?.subject {
                inspectedText = nil
                inspectedDiff = nil
            }
            if inspector == nil { diffFoldings = [:] }
            // Out of the Inspector is back to the session: the explorer behind it goes too.
            if inspector == nil, explorer?.place == .behind { explorer = nil }
        }
    }
    /// The text of the file the Inspector shows, once it's read: what its copy gives. None on a diff's page.
    var inspectedText: String?
    /// The diff the Inspector shows, once it's read.
    var inspectedDiff: CodeDiff?
    /// How much of each diff shows, while the Inspector is open.
    var diffFoldings: [FileRequest: DiffFolding] = [:]
    /// How the Inspector lays out diffs: as the user last switched it here, for every file opened after it, else as the
    /// host's setting says. A change of the setting takes over from the switch. A phone has no room for two sides.
    var diffLayout: DiffLayout {
        get {
            switch store.device {
            case .iphone: return .inline
            case .mac, .ipad:
                if let switchedLayout, switchedLayout.from == diffPreference { return switchedLayout.layout }
                return diffPreference.layout(fits: sidesFit)
            }
        }
        set { switchedLayout = (newValue, from: diffPreference) }
    }
    /// Whether the window has room for a diff's two sides, as the Inspector last measured.
    var sidesFit = false
    /// The layout the user switched to, and the setting it was switched from.
    private var switchedLayout: (layout: DiffLayout, from: DiffLayoutPreference)?
    private var diffPreference: DiffLayoutPreference { LayoutPreferences().diffLayout(store.daemon) }
    /// Whether the Inspector shows a diff that can be laid out the other way.
    var layoutSwitches: Bool {
        switch (inspector?.file?.page, store.device) {
        case (.diff?, .mac), (.diff?, .ipad): true
        case (.diff?, .iphone), (.text?, _), (nil, _): false
        }
    }
    /// Scrolls the Inspector's file, or a question's changes, for the keys.
    let inspectorScroller = KeyScroller()
    /// The explorer, while one is open: the selected session's checkout.
    private(set) var explorer: OpenExplorer?
    /// The explorer, while it's on screen.
    var explorerShown: ExplorerPanelModel? {
        switch explorer?.place {
        case .front: explorer?.model
        case .behind, nil: nil
        }
    }
    /// On touch, the side panel of the session's widgets is slid in over the conversation (`SessionLayout`). The Mac's is always shown.
    var contextShown = false {
        didSet { if oldValue, !contextShown, heldAreas[nil] == .widgets { heldAreas[nil] = nil } }
    }
    /// Its modal id while it's slid in.
    let widgetsModal = UUID()
    /// The new-session flow's picker, while it's shown: the project it starts on. The floating panel closes: the flow and
    /// its prompt are the window's, under it.
    var picking: PickerStart? {
        didSet { if picking != nil { floating = nil } }
    }
    /// The chat whose memory editor is open.
    var editingMemory: ChatEntry?
    /// What the floating panel over the window shows, while it's open: never what the window does (`float`).
    private(set) var floating: SessionScreen? {
        didSet {
            guard floating != oldValue else { return }
            heldAreas = heldAreas.filter { $0.key == nil }
            questionFocus = questionFocus.filter { $0.modal == nil }
            pruneFinders()
        }
    }
    /// The dialog over the whole window, while one is open (`.modalDialog` draws it).
    var dialog: ModalDialog?
    /// The flag panel, while it's open.
    var flagging: FlagPanelModel?
    /// The flag's note being edited over the prompt box.
    var editingNote: FlagNoteEdit?
    /// A select's open menu, over the whole window (`.windowMenu` draws it).
    var menu: WindowMenu?
    /// The modal id of the open sheet with a prompt box's settings (`PromptSettingsButton`), while there's one: the menu, the tooltip,
    /// and the dialog are drawn in it then.
    var promptSettingsSheet: UUID?
    /// The tooltip shown, over the whole window (`.windowTooltip` draws it).
    var tooltip: WindowTooltip?
    /// The prompt box's keys: each run bumps its count, and the box on screen opens what it names.
    private(set) var promptRequests = PromptRequests()
    /// What the prompt box on screen allows, as it last said: whether ↑ opens a queued message (empty, and something
    /// queued to open). Observed: iOS registers ↑'s shortcut only while it does (`TouchKeyShortcuts`).
    var promptBox = PromptBoxState()
    /// What the prompt box with the focus offers over itself (`PromptSuggestionsLayer`), while it shows.
    var promptSuggestions: PromptSuggestions?
    /// The prompt box that's open over the whole window, while one is: a layer of the window, not a modal, so what can run is
    /// decided as with the box in its screen (`perform` closes it for what isn't the prompt's).
    private(set) var expandedPrompt: ExpandedPrompt?
    /// The conversation's keys: the last thing asked for, which the conversation on screen does.
    private(set) var conversationRequest: ConversationRequest?
    /// The questions on screen: the window's, and the floating panel's over it.
    private var questions: [QuestionCardModel] = []
    /// Where the questions have the keys rather than the prompt box: they stay there as one question follows another.
    private(set) var questionFocus: Set<QuestionPlace> = []
    /// The area that has the focus on each screen: the window's own (nil), and the floating panel's, by its modal. None
    /// held is the prompt box's. What's typed in over it (a question, the find bar, a comment being written) has the keys
    /// from there.
    private var heldAreas: [UUID?: FocusArea] = [:]
    /// The session list's row and the widget the keys went to, while their area has the focus: apart from what's open. None yet
    /// is where the area starts (`outlinedRow`, `outlinedWidget`).
    private var pointedRow: SessionScreen?
    private var pointedWidget: SessionWidget?
    /// The areas on screen, in the order they came.
    private var areaViews: [AreaView] = []
    @ObservationIgnored private var areaPlaces: [UUID: CGRect] = [:]
    /// The prompt boxes on screen, for a quote, and for what's typed while nothing that's typed in has the focus.
    @ObservationIgnored private var boxes: [PromptBoxLink] = []
    /// Scrolls the session list for the keys.
    let sidebar = KeyScroller()
    /// Projects whose stopped sessions the session list shows: the rows ⌥↓ and ⌥↑ move through follow it.
    private(set) var unfoldedProjects: Set<ProjectID> = []
    /// Whether the session list is on screen beside what's open; the window says.
    var listPlace = SessionListPlace.current
    /// The shipped sessions whose piles the session list shows expanded.
    private var expandedShipped: Set<SessionKey> = []
    /// What narrows the session list, and the field over it.
    @ObservationIgnored private(set) lazy var sessionFilter = SessionFilterModel(
        handler: self, preferences: filterPreferences)
    @ObservationIgnored private let filterPreferences: SessionFilterPreferences
    /// The open row, while the filter shows it: it stays in the list when it stops matching, until another opens.
    private var keptRow: SessionListRow?
    /// Grows each time a key needs the sidebar on screen: the window shows it.
    private(set) var sidebarRequests = 0
    /// The palette is open, with the focus path it was opened from: it lists and runs what that path allows.
    var palette: [KeymapContext]?
    /// The session picker (⌘T) is open.
    var switchingSession = false
    /// The search of every session (⇧⌘F) is on screen, over the window.
    private(set) var searchingSessions = false
    /// The search, kept while it's closed: it comes back as it was left.
    @ObservationIgnored private(set) lazy var searchBrowser = SearchBrowserModel(handler: self)
    /// Find in each conversation on screen, made when one is first asked for: gone once its conversation is.
    @ObservationIgnored private var finders: [SessionKey: FindBarModel] = [:]
    /// The session action picker (⌘K), while it's open: the session or chat it acts on.
    var choosingSessionAction: SessionMenuTarget?
    /// The innermost context keyboard focus is in (`app` when it's in none).
    var focused: KeymapContext = .app {
        didSet {
            guard focused != oldValue else { return }
            matcher.cancel()
            followFocus()
        }
    }
    /// The key sequence typed so far.
    private(set) var matcher = SequenceMatcher()
    /// The window's open modals: Esc and ⌘W close the topmost.
    let modals = ModalStack()
    /// The floating panel's modal id while it's open: its content is a screen of its own (a conversation, a prompt box),
    /// which takes focus and the keymap's keys while it's the topmost modal, as the window's content does with none.
    var floatingModal: UUID?

    /// Whether the screen that takes the keys is uncovered: no modal is open, or the topmost is the floating panel (its
    /// screen is the one in front then).
    var screenUncovered: Bool { modals.isClear(above: floatingModal) }

    /// Whether the screen a view is in (`inModal`: the modal it's inside, nil for the window's own) is in front: nothing
    /// is open over it. The window's own screen isn't while the floating panel or the Inspector is open, or the Review Panel
    /// covers it. No screen is while a prompt is expanded: only that prompt.
    func isFront(_ inModal: UUID?) -> Bool {
        if let expandedPrompt { return inModal == expandedPrompt.place && screenUncovered }
        return modals.isClear(above: inModal) && (inModal != nil || (inspector == nil && !reviewPanelCovers))
    }

    init(store: Store, filterPreferences: SessionFilterPreferences = SessionFilterPreferences()) {
        self.store = store
        self.filterPreferences = filterPreferences
    }

    var keymap: Keymap { store.keymap }

    /// From `app` to the focused context. While the Inspector shows, its context is the path's whatever keyboard focus
    /// says (it has nothing to focus, and the hidden session's views mustn't take its keys).
    var path: [KeymapContext] {
        // The Review Panel over the window, as the Inspector; or the focus in its mockup, which takes what's typed, or in
        // its comments. Choosing or writing a comment has the keys the same way.
        if modals.isEmpty, reviewPanelCovers || panelFocused { return KeymapContext.focusedReviewPanel.path }
        let path = pathInFront
        guard modals.isEmpty, reviewPanel != nil else { return path }
        // Beside the conversation: around it, so the conversation's own keys and the prompt box's win.
        return [.app, .reviewPanel] + path.filter { $0 != .app }
    }

    private var pathInFront: [KeymapContext] {
        if let answering {
            let around: [KeymapContext] = answering.place.modal == nil ? [.app] : [.app, .floatingPanel]
            return around + [.conversation, .question] + (answering.open.isTyping ? [] : [.questionRows])
        }
        if typedNote != nil { return floatingModal == nil ? [.app] : [.app, .floatingPanel] }
        if searchInFront != nil { return [.app, .search, .conversation] }
        // The floating panel in front: its context under whatever has focus inside it (its conversation, its box).
        if floatingModal != nil, screenUncovered, modals.topID == floatingModal {
            return finding(conversing([.app, .floatingPanel] + focusedContext.path.filter { $0 != .app }))
        }
        return finding(conversing((inspector?.actions.context ?? focusedContext).path))
    }

    /// The context of the area with the focus: in the sidebar and the widgets nothing in it needs to have it.
    private var focusedContext: KeymapContext {
        switch focusedArea(in: frontModal) {
        // Its field is typed in: a plain key bound in the list is a letter there.
        case .sidebar: sessionFilter.focused ? .app : .sessionList
        case .widgets: .app
        case .prompt, .mockup, .comments, nil: focused
        }
    }

    /// `path` with the conversation in front on it while nothing in it has the focus: one without a prompt box (a stopped
    /// session's) has nothing to focus, and takes its keys all the same.
    private func conversing(_ path: [KeymapContext]) -> [KeymapContext] {
        guard conversationInFront != nil, let last = path.last, [.app, .sessionList, .floatingPanel].contains(last)
        else { return path }
        return path + [.conversation]
    }

    /// `path` with `find` innermost while the conversation in front has matches looked for or marked, wherever the focus
    /// is: its Esc clears them. Not while a queued message is edited, whose Esc comes first.
    private func finding(_ path: [KeymapContext]) -> [KeymapContext] {
        guard finderInFront != nil, expandedPrompt == nil, !path.contains(.find) else { return path }
        if path.contains(.prompt), promptBox.editing { return path }
        return path + [.find]
    }

    /// The question on the screen in front.
    private var questionInFront: QuestionCardModel? { questions.last { isFront($0.place.modal) } }

    /// The flag's note being typed over the prompt box in front: what's typed is its text, so neither a question nor the
    /// prompt box has the keys.
    private var typedNote: FlagNoteEdit? {
        guard let editingNote, editingNote.focused, expandedPrompt == nil, screenUncovered,
            editingNote.session == sessionInFront?.key
        else { return nil }
        return editingNote
    }

    /// Whether the prompt box in front may have the focus: its area has it, and no question has the keys, no flag's note is
    /// being typed, and no find bar is open.
    var promptHasKeys: Bool {
        // Over all of those.
        if expandedPrompt != nil { return true }
        return focusedArea(in: frontModal) == .prompt && answering == nil && typedNote == nil && !finding
    }

    /// Whether the prompt box of the screen inside `modal` may have the focus now: that screen is in front, and the keys are its
    /// box's. One value, so what comes over the screen and where the focus goes can change in either order.
    func promptMayFocus(in modal: UUID?) -> Bool { isFront(modal) && promptHasKeys }

    /// The question that has the keys: the one in front, once it took them or the user moved them there. The prompt box
    /// has none then. While a flag's note is typed it hasn't either: a digit would answer it. Nor while the focus is in
    /// another area, and it has them again once it's back.
    var answering: QuestionCardModel? {
        guard typedNote == nil, let question = questionInFront, questionFocus.contains(question.place),
            focusedArea(in: question.place.modal) == .prompt
        else { return nil }
        return question
    }

    func register(question: QuestionCardModel) {
        questions.removeAll { $0 === question }
        questions.append(question)
    }

    /// A question went. The keys go back to the prompt once `noQuestion` says none follows.
    func unregister(question: QuestionCardModel) {
        questions.removeAll { $0 === question }
    }

    private func canPress(_ key: QuestionKey) -> Bool { menu == nil && answering?.canPress(key) ?? false }

    /// Moves the keys to the question at `place`.
    func answer(at place: QuestionPlace) {
        giveKeys(toQuestionAt: place)
        focus(.prompt, in: place.modal)
    }

    /// The question at `place` has the prompt box's keys, whenever the focus is there: one that comes doesn't move it.
    func giveKeys(toQuestionAt place: QuestionPlace) {
        if !questionFocus.contains(place) { questionFocus.insert(place) }
    }

    /// The keys go to the prompt box in front, from the question over it or from another area.
    func returnToPrompt() {
        if let question = questionInFront, questionFocus.contains(question.place) {
            questionFocus.remove(question.place)
        }
        focus(.prompt, in: frontModal)
    }

    /// Opens a prompt box over the whole window, with the keys.
    func expand(_ prompt: ExpandedPrompt) {
        returnToPrompt()
        expandedPrompt = prompt
    }

    /// Puts the expanded prompt, if there's one, back in its screen.
    func closeExpandedPrompt() { if expandedPrompt != nil { expandedPrompt = nil } }

    /// Esc and ⌘W: they put an expanded prompt back before anything under it has them (a queued message's edit, the find bar, the
    /// floating panel). Whether there was one, with nothing over it.
    func shrinkPrompt() -> Bool {
        guard expandedPrompt != nil, screenUncovered else { return false }
        closeExpandedPrompt()
        return true
    }

    /// Nothing is asked at `place` any more.
    func noQuestion(at place: QuestionPlace) { if questionFocus.contains(place) { questionFocus.remove(place) } }

    func register(box: PromptBoxLink) {
        // One for each text: a box drawn in another place (`ExpandedPrompt`) has another link there.
        boxes.removeAll { $0 === box || $0.editor === box.editor }
        // iOS's never say they're gone (`LinksPromptBox`).
        #if os(iOS)
            boxes.removeAll { $0.editor?.isOnScreen != true }
        #endif
        boxes.append(box)
    }

    func unregister(box: PromptBoxLink) { boxes.removeAll { $0 === box } }

    /// The prompt box that takes what's typed or pasted now, when what has the focus isn't typed in: where the focus is
    /// decides (`KeymapContext.typing`), so an area with typing of its own keeps it.
    var typingBox: PromptBoxLink? {
        guard dispatching, menu == nil, pending == nil else { return nil }
        switch (path.last ?? .app).typing {
        case .prompt: return boxes.last { $0.enabled && isFront($0.modal) }
        case .here, .nowhere: return nil
        }
    }

    #if os(macOS)
        /// A key while images are selected in a prompt box: the selection's before anything else's. Whether it took it.
        func pressImages(_ key: ImageKey) -> Bool {
            boxes.last { $0.pressImages != nil }?.pressImages?(key) ?? false
        }
    #endif

    // MARK: Quoting

    /// The prompt box a quote of the conversation in front goes to: the conversation's own, else, for one that's only read, the
    /// nearest under it, where the user is once what's over it closes. None under the Inspector or the Review Panel, which stay.
    private var quoteBox: PromptBoxLink? {
        var screens: [UUID?] = []
        if floating != nil, let floatingModal { screens.append(floatingModal) }
        if inspector == nil, !reviewPanelCovers { screens.append(nil) }
        for modal in screens {
            if let box = boxes.last(where: { $0.modal == modal && $0.takesQuotes }) { return box }
        }
        return nil
    }

    /// Whether text of the conversation in front can be quoted: nothing is open over it, and there's a box for it.
    var canQuote: Bool { menu == nil && (screenUncovered || searchInFront != nil) && quoteBox != nil }

    /// Puts `quote` in its prompt box, which gets the keys, and closes what's over that box.
    func quote(_ quote: Quote) {
        guard canQuote, let box = quoteBox else { return }
        closeSearch()
        if box.modal == nil { closeFloating() }
        for question in questions where question.place.modal == box.modal { noQuestion(at: question.place) }
        focus(.prompt, in: box.modal)
        box.insert(quote)
    }

    // MARK: Focus

    /// A view that's an area the focus can be in, inside `modal`.
    private struct AreaView {
        let id: UUID
        let area: FocusArea
        let modal: UUID?
    }

    /// The floating panel while its screen is the one in front; nil for the window's.
    private var frontModal: UUID? {
        guard let floatingModal, modals.topID == floatingModal else { return nil }
        return floatingModal
    }

    /// Whether the focus can move between areas now: not under a modal (but the floating panel, and the widgets the keys slid
    /// in), nor the Inspector.
    private var hasAreas: Bool {
        if widgetsSlidIn, modals.topID == widgetsModal { return true }
        return modals.topID == frontModal && (frontModal != nil || inspector == nil)
    }

    /// Whether the widgets are slid in over the conversation, with the keys.
    var widgetsSlidIn: Bool { contextShown && heldAreas[nil] == .widgets }

    func register(areaView id: UUID, _ area: FocusArea, in modal: UUID?) {
        guard !areaViews.contains(where: { $0.id == id }) else { return }
        areaViews.append(AreaView(id: id, area: area, modal: modal))
    }

    /// It's gone, and the focus with it when nothing else is that area.
    func unregister(areaView id: UUID) {
        guard let index = areaViews.firstIndex(where: { $0.id == id }) else { return }
        let gone = areaViews.remove(at: index)
        if heldAreas[gone.modal] == gone.area, !isOnScreen(gone.area, in: gone.modal) { heldAreas[gone.modal] = nil }
    }

    func measured(areaView id: UUID, _ place: CGRect) { areaPlaces[id] = place }

    private func isOnScreen(_ area: FocusArea, in modal: UUID?) -> Bool {
        areaViews.contains { $0.area == area && $0.modal == modal }
    }

    /// The area that has the focus on the screen inside `modal` (nil: the window's own); none while the Review Panel covers
    /// the window and nothing in it has the focus.
    func focusedArea(in modal: UUID?) -> FocusArea? {
        let held = heldAreas[modal] ?? .prompt
        guard modal == nil, let reviewPanel else { return held }
        // The part of the page, or the text, that has the keys.
        if reviewPanel.commenting.hasKeys { return reviewPanel.commenting.writing == nil ? .mockup : .comments }
        switch held {
        case .mockup, .comments: return held
        case .sidebar, .prompt, .widgets: return reviewPanelCovers ? nil : held
        }
    }

    /// Whether `area`, inside `modal`, is where the keys go.
    func showsFocus(_ area: FocusArea, in modal: UUID?) -> Bool {
        hasAreas && modal == frontModal && focusedArea(in: modal) == area
    }

    /// Moves the focus to `area` of the screen inside `modal`.
    func focus(_ area: FocusArea, in modal: UUID? = nil) {
        // What's written elsewhere is saved as it's left.
        if area != .prompt, let typedNote { typedNote.focused = false }
        // Each time from the start.
        if area != heldAreas[modal] {
            pointedRow = nil
            pointedWidget = nil
        }
        if area != .widgets, modal == nil, widgetsSlidIn {
            withAnimation(.easeOut(duration: 0.2)) { contextShown = false }
        }
        if modal == nil, let commenting = reviewPanel?.commenting, commenting.isActive {
            if area == .comments, let writing = commenting.writing {
                writing.focused = true
            } else {
                commenting.writing?.focused = false
                Task { await commenting.leave() }
            }
        }
        #if os(macOS)
            // A message's selected text is the first responder, which nothing in these takes from it: its selection goes, and
            // another is seen.
            switch area {
            case .sidebar, .widgets, .comments:
                if focused == .conversation { NSApp?.keyWindow?.makeFirstResponder(nil) }
            case .prompt, .mockup: break
            }
        #endif
        let held = area == .prompt ? nil : area
        if heldAreas[modal] != held { heldAreas[modal] = held }
    }

    /// Back to the prompt box's area in front, and to what had the keys there: a question over the box keeps them.
    func leaveArea() { focus(.prompt, in: frontModal) }

    private func moveFocus(_ direction: FocusDirection) {
        guard hasAreas else { return }
        let modal = frontModal
        var places: [FocusArea: CGRect] = [:]
        for view in areaViews where view.modal == modal {
            // What the panel's slide is taking away is still there for a moment.
            switch view.area {
            case .sidebar, .prompt: if modal == nil, reviewPanelCovers { continue }
            case .widgets: if reviewPanel != nil { continue }
            case .mockup, .comments: if reviewPanel == nil { continue }
            }
            places[view.area] = areaPlaces[view.id]
        }
        guard let from = focusedArea(in: modal) else {
            if places[.mockup] != nil { focus(.mockup) }
            return
        }
        if let next = FocusMap(places).nearest(from: from, toward: direction) {
            focus(next, in: modal)
        } else if from == .prompt, direction == .right, modal == nil, slidesWidgetsIn {
            withAnimation(.easeOut(duration: 0.2)) { contextShown = true }
            focus(.widgets)
        }
    }

    /// Whether the widgets are kept out of sight until they're slid in, and there are some.
    private var slidesWidgetsIn: Bool {
        switch store.device {
        case .mac: false
        case .iphone, .ipad: reviewPanel == nil && !(widgetsSession.map(widgets(of:)) ?? []).isEmpty
        }
    }

    /// A message's text takes the first responder as it's selected, from any area: the keys are the prompt box's then, which
    /// leaves the text its selection. A question's fields and a flag's note are in a conversation too, and there already.
    private func followFocus() {
        #if os(macOS)
            guard focused == .conversation, hasAreas, focusedArea(in: frontModal) != .prompt else { return }
            focus(.prompt, in: frontModal)
        #endif
    }

    // MARK: The session list's and the widgets' outlines

    /// The session list's row the keys are on, while the sidebar has the focus: the open one's until they move it.
    var outlinedRow: SessionScreen? {
        // While the filters' dialog is open, the keys are on its rows.
        guard showsFocus(.sidebar, in: nil), sessionFilter.page == nil else { return nil }
        let rows = sessionOrder
        let wanted = [pointedRow, selected].compactMap { $0 }
        return wanted.first { row in rows.contains { $0.isSame(as: row) } } ?? rows.first
    }

    /// Moves the outline, and opens nothing.
    func moveOutlinedRow(by offset: Int) {
        let rows = sessionOrder
        guard let index = rows.firstIndex(where: { $0.isSame(as: outlinedRow) }) else { return }
        pointedRow = rows[min(max(index + offset, 0), rows.count - 1)]
    }

    /// The pile of shipped sessions the outlined row is in.
    var outlinedPile: ShippedPile? {
        switch outlinedRow?.listRow {
        case .session(let key): sessionList.pile(holding: key)
        case .chat, .draft, nil: nil
        }
    }

    /// Opens the outlined row in the window, whose prompt box has the keys.
    func openOutlinedRow() {
        let row = outlinedRow
        leaveArea()
        // An open draft keeps its unsaved state.
        if let row, !row.isSame(as: selected) { selected = row }
    }

    /// The session whose widgets the window shows: the selected one while it's live.
    var widgetsSession: SessionKey? {
        watched.flatMap { watched in
            switch watched.kind {
            case .live: watched.session
            case .stopped: nil
            }
        }
    }

    /// `session`'s widgets on this device, in order: those with something to show.
    func widgets(of session: SessionKey) -> [SessionWidget] {
        guard let context = store.contexts[session] else { return [] }
        return SessionWidgetPreferences().widgets(store.daemon).widgets.filter { $0.shows(in: context) }
    }

    /// The widget the keys are on, while the widgets have the focus: the first until they move it.
    var outlinedWidget: SessionWidget? {
        guard showsFocus(.widgets, in: nil), let session = widgetsSession else { return nil }
        let shown = widgets(of: session)
        return pointedWidget.flatMap { shown.contains($0) ? $0 : nil } ?? shown.first
    }

    func moveOutlinedWidget(by offset: Int) {
        guard let session = widgetsSession, let outlinedWidget else { return }
        let shown = widgets(of: session)
        guard let index = shown.firstIndex(of: outlinedWidget) else { return }
        pointedWidget = shown[min(max(index + offset, 0), shown.count - 1)]
    }

    /// Expands or collapses the outlined widget, when it has another form.
    func toggleOutlinedWidget() {
        guard let session = widgetsSession, let outlinedWidget, let context = store.contexts[session],
            outlinedWidget.extends(in: context)
        else { return }
        let defaults = SessionWidgetPreferences().widgets(store.daemon).extended
        withAnimation(.snappy(duration: 0.2)) {
            store.widgetModes.toggle(outlinedWidget, in: session, defaults: defaults)
        }
    }

    /// The plain keys of the area in front, when nothing is typed in it.
    private var areaKeys: AreaKeys? {
        guard hasAreas, menu == nil else { return nil }
        switch focusedArea(in: frontModal) {
        case .sidebar: return AreaKeys(.sidebar, self)
        case .widgets: return AreaKeys(.widgets, self)
        case .comments: return AreaKeys(.comments, self)
        case .prompt: return onlyReads ? AreaKeys(.reading, self) : nil
        case .mockup, nil: return nil
        }
    }

    /// Whether the conversation in front has nothing under it that's typed in: a stopped one, with no find bar and no flag's
    /// note open.
    private var onlyReads: Bool {
        guard conversationInFront != nil, typedNote == nil, answering == nil, !finding else { return false }
        switch (floating == nil ? watched : floatingWatched)?.kind {
        case .stopped: return true
        case .live, nil: return false
        }
    }

    /// Whether Esc has somewhere to go from the area with the focus.
    var canLeaveArea: Bool {
        switch heldAreas[frontModal] {
        case .sidebar, .widgets, .mockup, .comments: true
        case .prompt, nil: false
        }
    }

    /// The single chords that do `action` in the window.
    func chords(for action: AppAction) -> [KeyChord] {
        keymap.sequences(for: action, on: [.app]).compactMap {
            $0.sequence.chords.count == 1 ? $0.sequence.first : nil
        }
    }

    /// The chords of a sequence waiting for its next key.
    var pending: [KeyChord]? {
        switch matcher.state {
        case .idle: nil
        case .pending(let chords): chords
        }
    }

    /// The session a screen shows: a chat's while it has one.
    func session(of screen: SessionScreen?) -> SessionKey? {
        switch screen {
        case .session(let key): key
        case .chat(let chat): store.chat(chat)?.session?.key
        case .past(let past): past.session
        case .newSession, nil: nil
        }
    }

    /// The selected session's key, when a session is selected: a chat's while it has one.
    var selection: SessionKey? { session(of: selected) }

    /// What the window watches: the conversation its screen shows, while it has one.
    var watched: WatchedConversation? { conversation(of: selected) }

    /// What the floating panel watches.
    var floatingWatched: WatchedConversation? { conversation(of: floating) }

    private func conversation(of screen: SessionScreen?) -> WatchedConversation? {
        switch screen {
        case .past(let past): WatchedConversation(session: past.session, kind: .stopped)
        case .session, .chat: WatchedConversation(session(of: screen).flatMap { store.entry($0) })
        case .newSession, nil: nil
        }
    }

    /// The search view, while nothing is open over it: the keys are its own then.
    private var searchInFront: SearchBrowserModel? {
        searchingSessions && modals.topID == searchBrowser.modal ? searchBrowser : nil
    }

    /// The session whose conversation is in front: the one the search view reads, else the floating panel's while it's
    /// open, else the window's, unless the Inspector covers it.
    var conversationInFront: SessionKey? {
        if let searchInFront { return searchInFront.reading?.result.session }
        if floating != nil { return floatingWatched?.session }
        return inspector == nil && !reviewPanelCovers ? watched?.session : nil
    }

    /// Find in `session`'s conversation.
    func finder(_ session: SessionKey) -> FindBarModel {
        if let kept = finders[session] { return kept }
        let made = FindBarModel(store: store, session: session)
        finders[session] = made
        return made
    }

    /// Find in the conversation in front, while its bar is open or a search's result is marked.
    private var finderInFront: FindBarModel? {
        if let searchInFront { return searchInFront.reading?.finder }
        return
            conversationInFront.map(finder).flatMap { $0.isActive ? $0 : nil }
    }

    /// Whether the conversation in front has its find bar open: the prompt box leaves it the focus.
    var finding: Bool { finderInFront?.isOpen ?? false }

    /// ⌘W before it closes the floating panel or the window: closes the find bar in front. Whether there was one.
    func closeFindBar() -> Bool {
        guard screenUncovered, let finderInFront, finderInFront.isOpen else { return false }
        finderInFront.close()
        return true
    }

    func closeSearch() { searchingSessions = false }

    /// What each screen watches: the window, the floating panel, and the search view. Two may show one session.
    var watchedConversations: [WatchedConversation?] { [watched, floatingWatched, searchWatched] }

    /// The screens show `new` in place of `old`. A conversation both have stays watched, whichever screen has it: one opened
    /// from the search keeps what's loaded. The others are all let go before any is watched anew: a session that stops is
    /// let go by the store for every screen at once, so one screen's letting go would take another's new watch.
    func watch(_ new: [WatchedConversation?], after old: [WatchedConversation?]) {
        var taken = new.compactMap { $0 }
        var left: [WatchedConversation] = []
        for conversation in old.compactMap({ $0 }) {
            if let kept = taken.firstIndex(of: conversation) {
                taken.remove(at: kept)
            } else {
                left.append(conversation)
            }
        }
        for conversation in left { store.unwatch(conversation.session) }
        for conversation in taken { store.watch(conversation.session, as: conversation.kind) }
    }

    /// The conversation the search view reads: the store watches it beside the window's and the panel's.
    var searchWatched: WatchedConversation? {
        guard searchingSessions, let reading = searchBrowser.reading else { return nil }
        return conversation(of: screen(of: reading.result))
    }

    private func pruneFinders() {
        let shown = Set([selection, session(of: floating)].compactMap { $0 })
        for (session, finder) in finders where !shown.contains(session) {
            finder.close()
            finders[session] = nil
        }
    }

    /// Shows a search's result in the window: its message in its session, the search's words marked. No agent starts.
    func open(_ result: SearchResult, words: [String]) {
        // Its message, not where the session was left.
        store.readingSpots[result.session] = nil
        selected = screen(of: result)
        floating = nil
        // The conversation, not what the Inspector shows over it.
        inspector = nil
        finder(result.session).show(result.message, words: words) { [weak self] why in
            self?.reportFailure("Message wasn't found", message: why)
        }
    }

    private func screen(of result: SearchResult) -> SessionScreen { screen(of: result.found, named: "Untitled") }

    /// The screen of a session the daemon found: its own, or, when the session list doesn't have it, its conversation's, called
    /// `name` when it has no title.
    private func screen(of result: FoundSession, named name: String) -> SessionScreen {
        let past = { (stopped: StoppedConversation) in
            PastConversation(
                session: result.session, title: result.title ?? name, project: result.project, stopped: stopped)
        }
        switch result.place {
        case .session: return .session(result.session)
        case .chat(let chat): return .chat(chat)
        case .archived: return .past(past(.archived))
        case .file(let file, let resumable):
            // One whose project the host can't say has nowhere to resume.
            let stopped = result.project.map { project in
                StoppedConversation.file(file, project: project.id, resumable: resumable)
            }
            return .past(past(stopped ?? .archived))
        }
    }

    /// The selected session, in any state: a chat's too (what's watched, scrolled, and stopped).
    var selectedSession: SessionEntry? {
        selection.flatMap { store.entry($0) }
    }

    /// What the user is looking at: the floating panel's screen while it's open, else the window's.
    private var inFront: SessionScreen? { floating ?? selected }

    /// The session the user is looking at: none in a chat that has none yet, or a new session's prompt.
    var sessionInFront: SessionEntry? {
        session(of: inFront).flatMap { store.entry($0) }
    }

    /// What the session action picker opens for: the session or chat in front.
    var sessionMenuTarget: SessionMenuTarget? {
        switch inFront {
        case .session(let key): return .session(key)
        case .chat(let chat): return .chat(chat)
        case .past(let past): return .past(past)
        case .newSession, nil: return nil
        }
    }

    /// The session in front, while it's live: what Stop Session, Restart Session, and Compact Context act on.
    private var liveInFront: (session: SessionEntry, live: LiveSession)? {
        sessionInFront.flatMap { session in session.live.map { (session, $0) } }
    }

    /// The standalone session in front: what the session-only actions act on (Rename). A chat's session is reached
    /// only through its chat, which the daemon names.
    private var standaloneSessionInFront: SessionEntry? {
        switch inFront {
        case .session: sessionInFront
        case .chat, .past, .newSession, nil: nil
        }
    }

    /// The chat in front, when it's a chat: what Clear Context and Chat Memory act on.
    private var chatInFront: ChatEntry? {
        switch inFront {
        case .chat(let chat): store.chat(chat)
        case .session, .past, .newSession, nil: nil
        }
    }

    /// The selected chat, when a chat is selected.
    var selectedChat: ChatEntry? {
        switch selected {
        case .chat(let chat): store.chat(chat)
        case .session, .past, .newSession, nil: nil
        }
    }

    /// The project of what's on screen, by its folder, as the picker that starts on it lists them: a session's, a chat's, or
    /// a new session's.
    var shownProject: String? {
        switch selected {
        case .session: selectedSession?.project?.path
        case .chat: selectedChat?.scope.project?.path
        case .past(let past): past.project?.path
        case .newSession(let prompt): prompt.session.project
        case nil: nil
        }
    }

    /// The screen `key` shows on: its chat's, when it's a chat's session.
    func screen(of key: SessionKey) -> SessionScreen {
        store.chat(running: key).map { .chat($0.chat) } ?? .session(key)
    }

    /// Shows `key` in the window: its chat, when it's a chat's session.
    func select(_ key: SessionKey) { selected = screen(of: key) }

    /// Shows `chat` in the window.
    func select(chat: ChatID) { selected = .chat(chat) }

    /// Shows `screen` where the user is: in the floating panel while it's open, else in the window.
    func show(_ screen: SessionScreen) {
        if floating == nil { selected = screen } else { float(screen) }
    }

    /// Shows `screen` in the floating panel, over what the window shows. What the window shows itself is never there
    /// twice: the panel closes instead, and it's in front.
    func float(_ screen: SessionScreen) {
        floating = screen.isSame(as: selected) ? nil : screen
    }

    func closeFloating() { floating = nil }

    /// Whether a chat's action opens it: connected, and it isn't in front already.
    private func canFloat(_ chat: ChatID?) -> Bool {
        guard store.link == .connected, let chat else { return false }
        return !SessionScreen.chat(chat).isSame(as: inFront)
    }

    /// Whether `screen` is on screen, in the window or in the floating panel.
    func isShown(_ screen: SessionScreen) -> Bool { screen.isSame(as: selected) || screen.isSame(as: floating) }

    /// The session or chat a new session's prompt in the floating panel became, in its place: unless the user closed the
    /// panel meanwhile, or shows something else in it.
    func floatCreated(_ created: SessionScreen, from prompt: NewPrompt) {
        if SessionScreen.newSession(prompt).isSame(as: floating) { float(created) }
    }

    /// Resumes the pi file whose conversation is read as `past`: the agent starts on it, and its session is shown there.
    func resume(file: String, of project: ProjectID, from past: SessionKey) async throws {
        showResumed(try await store.resume(project: project, file: file), from: past)
    }

    /// The session a pi file's conversation was resumed as takes its place where it's shown, the window or the floating
    /// panel; nowhere once the user shows something else there.
    func showResumed(_ session: SessionKey, from past: SessionKey) {
        if self.session(of: floating) == past {
            float(screen(of: session))
        } else if selection == past {
            select(session)
        }
    }

    /// What the floating panel shows, and whether the host lists it.
    struct FloatingListing: Equatable {
        let screen: SessionScreen
        let listed: Bool
    }

    var floatingListing: FloatingListing? {
        floating.map { screen in
            let listed =
                switch screen {
                case .session(let key): store.entry(key) != nil
                case .chat(let chat): store.chat(chat) != nil
                case .newSession, .past: true
                }
            return FloatingListing(screen: screen, listed: listed)
        }
    }

    /// The floating panel closes once what it shows is gone (deleted, discarded). One not listed yet, just created, waits.
    func floatingListingChanged(from old: FloatingListing?, to new: FloatingListing?) {
        if let old, let new, old.screen == new.screen, old.listed, !new.listed { floating = nil }
    }

    /// What the chats' actions go by: what the window shows, whatever is in the floating panel.
    private var chatFocus: Store.ChatFocus {
        switch selected {
        case .chat(let chat): .chat(chat)
        case .session(let key): .session(key)
        case .past(let past): past.project.map(Store.ChatFocus.project) ?? .nothing
        case .newSession(let prompt): store.project(at: prompt.session.project).map(Store.ChatFocus.project) ?? .nothing
        case nil: .nothing
        }
    }

    /// Opens the chat of the project on screen in the floating panel, saved first when it's the project's first.
    private func openProjectChat() {
        guard let project = store.projectOfChat(for: chatFocus) else { return }
        if let chat = store.chat(of: project) {
            float(.chat(chat.chat))
            return
        }
        run("Chat didn't open") { [weak self] in
            guard let self else { return }
            float(.chat(try await store.openChat(.project(project))))
        }
    }

    /// What the floating panel shows, in the window instead. A draft goes as the host has it now: its text and choices may
    /// have changed since it was opened.
    func openFloatingInWindow() {
        guard let shown = floating else { return }
        // In the window first: it's on screen throughout, so its find bar stays.
        switch shown {
        case .session, .chat, .past: selected = shown
        case .newSession(let prompt):
            let saved = store.drafts.first { $0.key == prompt.id }.flatMap(NewPrompt.init(draft:))
            selected = .newSession(saved ?? prompt.current(in: store.drafts))
        }
        floating = nil
    }

    /// Opens the chat of `scope` (found, or saved now) and shows it; a failure shows in the window's dialog.
    func openChat(_ scope: ChatScope) async {
        do {
            selected = .chat(try await store.openChat(scope))
        } catch {
            reportFailure("Chat didn't open", error)
        }
    }

    /// The selected session, while it's live.
    var activeSession: SessionEntry? {
        selectedSession.flatMap { $0.live != nil ? $0 : nil }
    }

    /// Whether `action` can run now on `path`.
    func canRun(_ action: AppAction, on path: [KeymapContext]) -> Bool {
        guard action.devices.contains(store.device), path.contains(action.context) else { return false }
        switch action {
        case .startSession, .startSessionFromTracker: return store.link == .connected
        // The project on screen's: none, nothing to start in.
        case .startSessionInCurrentProject, .startSessionFromTrackerInCurrentProject:
            return store.link == .connected && shownProject != nil
        case .renameSession: return store.link == .connected && standaloneSessionInFront != nil
        case .markSessionUnread: return store.link == .connected && sessionInFront?.unread == false
        case .flagSession, .flagSessionAs:
            return store.link == .connected && dialog == nil && flagging == nil && sessionInFront != nil
                && !store.flagKinds.isEmpty
        case .clearSessionFlag: return store.link == .connected && sessionInFront?.flag != nil
        case .stopSession: return liveInFront != nil
        case .restartSession: return store.link == .connected && liveInFront != nil
        // pi's compaction would abort a running turn: the host refuses it then.
        case .compactContext: return store.link == .connected && liveInFront?.live.status == .idle
        // The Assistant's or a project's chat that ran: a parent's keeps one session, and a chat that never ran has nothing to clear.
        case .clearContext:
            return screenUncovered && chatInFront.map { $0.scope.rotates && $0.session != nil } ?? false
        case .editChatMemory: return store.link == .connected && screenUncovered && chatInFront != nil
        case .openAssistant: return canFloat(store.appChat?.chat)
        case .openFloatingChat: return canFloat(store.floatingChat(for: chatFocus))
        case .openProjectChat:
            guard store.link == .connected, let project = store.projectOfChat(for: chatFocus) else { return false }
            // The project's first is saved as it opens.
            return store.chat(of: project).map { canFloat($0.chat) } ?? true
        case .openWorkstreamChat: return canFloat(store.parentChat(for: chatFocus))
        // The floating panel's, while it's in front.
        case .openFloatingInWindow: return floating != nil && screenUncovered
        case .refreshCredentials: return store.link == .connected
        // A live session on screen: its conversation, or a file of its checkout in the Inspector.
        case .openFiles, .openChanges:
            return store.link == .connected && activeSession != nil && explorerShown == nil && floating == nil
                && (inspector == nil || inspector?.file != nil)
        case .toggleReviewPanel: return canToggleReviewPanel
        case .reviewPanel(let action): return canRun(action)
        case .focus: return hasAreas && menu == nil
        case .openCommandPalette: return palette == nil
        case .switchSession: return !switchingSession && !store.switchable.isEmpty
        // Open already: its field takes the focus back.
        case .searchSessions: return store.link == .connected && (screenUncovered || searchingSessions)
        case .filterSidebar: return canFilter
        case .clearSidebarFilter: return sessionFilter.filter.isOn
        // The conversation in front, with nothing over it.
        case .findInSession: return screenUncovered && conversationInFront != nil
        case .findNext, .findPrevious:
            return (screenUncovered || searchInFront != nil) && finderInFront?.find.matches != nil
        case .closeFind: return screenUncovered && finderInFront != nil
        case .showSessionActions:
            guard choosingSessionAction == nil, let target = sessionMenuTarget else { return false }
            return !SessionMenu.entries(for: target, actions: self).isEmpty
        case .selectNextSession, .selectPreviousSession: return !sessionOrder.isEmpty
        // The search view's results, or the session list on screen with nothing over it.
        case .scrollSidebarUp, .scrollSidebarDown:
            if let searchInFront { return searchInFront.list.canScroll }
            return modals.isEmpty && inspector == nil && sidebar.canScroll
        // The open picker's, while it's the topmost modal: its own moves (menus, folders, tabs), or the selected row's
        // or the page menu's entry for it (a row without one does nothing).
        case .changeProject, .showPickerActions, .showPickerMenu, .showSession, .openFloating, .chooseProject,
            .openPromptInNewWorker,
            .openPromptInSource, .pickTrackerIssue, .openPromptInExistingWorker, .toggleFavorite,
            .selectParentFolder,
            .toggleFolder, .openFolder, .closeFolder, .copyAbsolutePath, .copyHomeRelativePath, .copyFolderName,
            .startItemSession, .editItemPrompt,
            .switchToItemSession, .openPromptInItemWorker, .openItemPage, .copyItemLink, .openItemBoardPage,
            .copyItemBoardLink, .openTrackerPromptInNewWorker, .selectNextTab, .selectPreviousTab, .openPromptInWorker,
            .runCommand, .runSessionAction:
            return activePicker?.model.canRun(action) ?? false
        // The box on the focus path: its selects and its file picker, unless a menu or a modal is open.
        // (The floating panel's box counts: it's the screen in front.)
        case .openGates, .openModels, .changeModel, .changeThinking, .attachImages, .selectImages:
            return screenUncovered
        case .toggleFullWindowPrompt, .openPaste: return screenUncovered && menu == nil
        case .changeCheckout, .changeRuntime:
            guard case .newSession = inFront else { return false }
            return screenUncovered
        // The box on the focus path sends, unless a menu or a modal is open.
        case .sendOrSteer, .sendOrFollowUp, .insertNewline: return screenUncovered && menu == nil
        // The box on the focus path is empty, and its session has a queued message to open.
        case .editLastQueued: return screenUncovered && menu == nil && promptBox.editable
        // The box on the focus path holds a queued message.
        case .cancelEdit: return screenUncovered && menu == nil && promptBox.editing
        // The conversation in front, a stopped one too, with no modal over it.
        case .scrollLineUp, .scrollLineDown, .scrollLinesUp, .scrollLinesDown, .scrollToBottom,
            .scrollToFirstResponse, .scrollToLastResponse, .toggleMessage:
            return (screenUncovered || searchInFront != nil) && conversationInFront != nil
        // Text of that conversation is selected, and there's a prompt box for it.
        case .quoteSelection: return TextKitView.focused?.selectionQuoting != nil
        // That conversation's agent works. The search view only reads it.
        case .stopAgent: return screenUncovered && menu == nil && conversationInFront.map(store.isWorking) ?? false
        case .openSearchResult: return searchInFront?.selected != nil
        // An Inspector is open, with no modal over it.
        case .closeDiagram, .toggleDiagramView, .closeFile, .toggleFileView, .closeChanges:
            return modals.isEmpty && inspects(action)
        case .copyDiagram, .copyFile, .copyChanges:
            return modals.isEmpty && inspects(action) && inspectedCopy != nil
        case .showMoreContext:
            guard modals.isEmpty, let shown = shownDiff else { return false }
            return shown.folding.folds(shown.diff)
        case .showLessContext: return modals.isEmpty && shownDiff?.folding.canShowLess == true
        case .toggleDiffLayout: return modals.isEmpty && layoutSwitches
        case .scrollFileUp, .scrollFileDown, .scrollChangesUp, .scrollChangesDown:
            return modals.isEmpty && inspects(action) && inspectorScroller.canScroll
        // The question in front, while the prompt box has the keys; then the question's own.
        case .answerQuestion: return menu == nil && questionInFront != nil && answering == nil
        case .selectNextQuestionRow: return canPress(.move(1))
        case .selectPreviousQuestionRow: return canPress(.move(-1))
        case .selectNextQuestionField: return canPress(.field(1))
        case .selectPreviousQuestionField: return canPress(.field(-1))
        case .refuseQuestion: return canPress(.refuse)
        case .sendQuestion: return canPress(.send)
        case .chooseQuestionRow: return canPress(.submit)
        case .toggleQuestionRow: return canPress(.toggle)
        case .stepIntoQuestionRow: return canPress(.sideways(1))
        case .stepOutOfQuestionRow: return canPress(.sideways(-1))
        case .goBackInQuestion: return canPress(.back)
        case .scrollQuestionUp: return canPress(.scroll(-1))
        case .scrollQuestionDown: return canPress(.scroll(1))
        case .flipQuestionSwitch: return canPress(.flip)
        case .toggleQuestionDetails: return canPress(.details)
        case .chooseQuestionRow1: return canPress(.row(1))
        case .chooseQuestionRow2: return canPress(.row(2))
        case .chooseQuestionRow3: return canPress(.row(3))
        case .chooseQuestionRow4: return canPress(.row(4))
        case .chooseQuestionRow5: return canPress(.row(5))
        case .chooseQuestionRow6: return canPress(.row(6))
        case .chooseQuestionRow7: return canPress(.row(7))
        case .chooseQuestionRow8: return canPress(.row(8))
        case .chooseQuestionRow9: return canPress(.row(9))
        }
    }

    func perform(_ action: AppAction, on path: [KeymapContext]) {
        guard canRun(action, on: path) else { return }
        if !Self.keepsPromptExpanded(action) { closeExpandedPrompt() }
        switch action {
        case .startSession:
            picking = PickerStart(goal: .defaults, start: .projects(selected: shownProject))
        case .startSessionFromTracker:
            picking = PickerStart(goal: .tracker, start: .projects(selected: shownProject))
        case .startSessionInCurrentProject:
            guard let project = shownProject else { return }
            picking = PickerStart(goal: .defaults, start: .currentProject(project))
        case .startSessionFromTrackerInCurrentProject:
            guard let project = shownProject else { return }
            picking = PickerStart(goal: .tracker, start: .currentProject(project))
        case .changeProject, .showPickerActions, .showPickerMenu, .showSession, .openFloating, .chooseProject,
            .openPromptInNewWorker,
            .openPromptInSource, .pickTrackerIssue, .openPromptInExistingWorker, .toggleFavorite,
            .selectParentFolder,
            .toggleFolder, .openFolder, .closeFolder, .copyAbsolutePath, .copyHomeRelativePath, .copyFolderName,
            .startItemSession, .editItemPrompt,
            .switchToItemSession, .openPromptInItemWorker, .openItemPage, .copyItemLink, .openItemBoardPage,
            .copyItemBoardLink, .openTrackerPromptInNewWorker, .selectNextTab, .selectPreviousTab, .openPromptInWorker,
            .runCommand, .runSessionAction:
            activePicker?.model.run(action)
        case .renameSession: if let session = standaloneSessionInFront { rename(session) }
        case .markSessionUnread: if let session = sessionInFront { markUnread(session.key) }
        case .flagSession: if let session = sessionInFront { flag(session) }
        case .flagSessionAs(let kind): if let session = sessionInFront { flag(session, as: kind) }
        case .clearSessionFlag: if let session = sessionInFront { clearFlag(session.key) }
        case .stopSession: if let front = liveInFront { confirmStop(front.session) }
        case .restartSession: if let front = liveInFront { restart(front.session) }
        case .compactContext: if let front = liveInFront { compact(front.session.key) }
        case .clearContext: if let chat = chatInFront { confirmClear(chat) }
        case .editChatMemory: editingMemory = chatInFront
        case .openFloatingChat: if let chat = store.floatingChat(for: chatFocus) { float(.chat(chat)) }
        case .openAssistant: if let chat = store.appChat { float(.chat(chat.chat)) }
        case .openProjectChat: openProjectChat()
        case .openWorkstreamChat: if let chat = store.parentChat(for: chatFocus) { float(.chat(chat)) }
        case .openFloatingInWindow: openFloatingInWindow()
        case .refreshCredentials: refreshCredentials()
        case .openFiles: explore(.files)
        case .openChanges: explore(.changes)
        case .toggleReviewPanel: toggleReviewPanel()
        case .reviewPanel(let action): perform(action)
        case .focus(let direction): moveFocus(direction)
        case .openCommandPalette: palette = path
        case .switchSession: switchingSession = true
        case .searchSessions:
            if searchingSessions { searchBrowser.appear() }
            // The iPhone's sheet would cover it.
            if PanelPresentation.current == .sheet { floating = nil }
            searchingSessions = true
        case .filterSidebar:
            sidebarRequests += 1
            // Pressed again in the field, it's the button beside it.
            if sessionFilter.focused { sessionFilter.toggleDialog() } else { sessionFilter.takeFocus() }
        case .clearSidebarFilter: sessionFilter.clear()
        case .findInSession:
            guard let conversationInFront else { return }
            focus(.prompt, in: frontModal)
            finder(conversationInFront).open()
        case .findNext: finderInFront?.step(forward: true)
        case .findPrevious: finderInFront?.step(forward: false)
        case .closeFind: finderInFront?.close()
        case .showSessionActions: choosingSessionAction = sessionMenuTarget
        case .selectNextSession: moveSelection(by: 1)
        case .selectPreviousSession: moveSelection(by: -1)
        case .scrollSidebarUp: (searchInFront?.list ?? sidebar).scroll(lines: -AppAction.scrollStep)
        case .scrollSidebarDown: (searchInFront?.list ?? sidebar).scroll(lines: AppAction.scrollStep)
        case .openGates: promptRequests.gates += 1
        case .openModels: promptRequests.models.open(.overview)
        case .changeModel: promptRequests.models.open(.list(ModelMenu.Spot(agent: .main, setting: .model)))
        case .changeThinking: promptRequests.models.open(.list(ModelMenu.Spot(agent: .main, setting: .thinking)))
        case .changeCheckout: promptRequests.checkout += 1
        case .changeRuntime: promptRequests.runtime += 1
        case .attachImages: promptRequests.images += 1
        case .selectImages: promptRequests.focusImages += 1
        case .openPaste: promptRequests.openPaste += 1
        case .toggleFullWindowPrompt:
            if expandedPrompt == nil { promptRequests.expand += 1 } else { closeExpandedPrompt() }
        case .editLastQueued: promptRequests.editQueued += 1
        case .cancelEdit: promptRequests.cancelEdit += 1
        case .sendOrSteer: promptRequests.send = PromptRequests.Send(mode: .steer, count: promptRequests.send.count + 1)
        case .sendOrFollowUp:
            promptRequests.send = PromptRequests.Send(mode: .followUp, count: promptRequests.send.count + 1)
        case .insertNewline: TextEditing.insertNewline()
        case .openSearchResult: searchInFront.map { search in search.selected.map(search.open) }
        case .scrollLineUp: askConversation(.lines(-1))
        case .scrollLineDown: askConversation(.lines(1))
        case .scrollLinesUp: askConversation(.lines(-AppAction.scrollStep))
        case .scrollLinesDown: askConversation(.lines(AppAction.scrollStep))
        case .scrollToBottom: askConversation(.bottom)
        case .scrollToFirstResponse: askConversation(.firstResponse)
        case .scrollToLastResponse: askConversation(.lastResponse)
        case .toggleMessage: askConversation(.toggleMessage)
        case .quoteSelection: TextKitView.focused?.selectionQuoting?()
        case .stopAgent: if let conversationInFront { stopAgent(of: conversationInFront) }
        case .answerQuestion: if let question = questionInFront { answer(at: question.place) }
        case .selectNextQuestionRow: answering?.press(.move(1))
        case .selectPreviousQuestionRow: answering?.press(.move(-1))
        case .selectNextQuestionField: answering?.press(.field(1))
        case .selectPreviousQuestionField: answering?.press(.field(-1))
        case .refuseQuestion: answering?.press(.refuse)
        case .sendQuestion: answering?.press(.send)
        case .chooseQuestionRow: answering?.press(.submit)
        case .toggleQuestionRow: answering?.press(.toggle)
        case .stepIntoQuestionRow: answering?.press(.sideways(1))
        case .stepOutOfQuestionRow: answering?.press(.sideways(-1))
        case .goBackInQuestion: answering?.press(.back)
        case .scrollQuestionUp: answering?.press(.scroll(-1))
        case .scrollQuestionDown: answering?.press(.scroll(1))
        case .flipQuestionSwitch: answering?.press(.flip)
        case .toggleQuestionDetails: answering?.press(.details)
        case .chooseQuestionRow1: answering?.press(.row(1))
        case .chooseQuestionRow2: answering?.press(.row(2))
        case .chooseQuestionRow3: answering?.press(.row(3))
        case .chooseQuestionRow4: answering?.press(.row(4))
        case .chooseQuestionRow5: answering?.press(.row(5))
        case .chooseQuestionRow6: answering?.press(.row(6))
        case .chooseQuestionRow7: answering?.press(.row(7))
        case .chooseQuestionRow8: answering?.press(.row(8))
        case .chooseQuestionRow9: answering?.press(.row(9))
        case .closeDiagram, .closeFile, .closeChanges: inspector = nil
        case .toggleDiagramView, .toggleFileView: if let toggled = inspector?.toggled() { inspector = toggled }
        case .toggleDiffLayout: diffLayout = diffLayout.toggled
        case .showMoreContext:
            if let request = shownDiff?.request { diffFoldings[request, default: DiffFolding()].showMore() }
        case .showLessContext:
            if let request = shownDiff?.request { diffFoldings[request, default: DiffFolding()].showLess() }
        case .scrollFileUp, .scrollChangesUp: inspectorScroller.scroll(lines: -AppAction.scrollStep)
        case .scrollFileDown, .scrollChangesDown: inspectorScroller.scroll(lines: AppAction.scrollStep)
        case .copyDiagram, .copyFile, .copyChanges:
            guard let inspectedCopy else { return }
            Pasteboard.copy(inspectedCopy)
            copiedInspected += 1
        }
    }

    // MARK: Review Panel

    /// The selected session's Review Panel, while it's on screen: not one put away for lack of room (`PreviewPanel.Place`), nor
    /// while the Inspector is over the window. It comes back with the conversation.
    var reviewPanel: PreviewPanelModel? {
        guard inspector == nil, let model = selection.flatMap({ reviewPanels[$0] }),
            model.panel.place.shows(reviewPanelBeside != nil)
        else { return nil }
        return model
    }

    /// Whether the Review Panel takes the whole window: the user gave it that, or opened it with no room beside the conversation.
    var reviewPanelCovers: Bool { reviewPanel?.panel.place.covers ?? false }

    /// The layout measured how the conversation and the Review Panel share the room now; nil: there's none for both. A panel
    /// beside the conversation goes as there's none, and comes back once there is.
    func roomMeasured(_ beside: PreviewPanelSplit?) {
        guard beside != reviewPanelBeside else { return }
        guard (beside == nil) != (reviewPanelBeside == nil) else {
            reviewPanelBeside = beside
            return
        }
        if beside == nil, let model = reviewPanel, !reviewPanelCovers { leavePanel(model) }
        PanelSlide.run {
            reviewPanelBeside = beside
            for model in reviewPanels.values {
                let place = model.panel.place.measured(beside != nil)
                if place != model.panel.place { model.change { $0.place = place } }
            }
        }
    }

    /// The panel goes out of sight, and stays open: the keys go back to the prompt box, and a comment being written is saved.
    private func leavePanel(_ model: PreviewPanelModel) {
        givePanelsKeysBack()
        model.commenting.writing?.focused = false
        Task { await model.commenting.leave() }
    }

    private func givePanelsKeysBack() {
        switch heldAreas[nil] {
        case .mockup, .comments: heldAreas[nil] = nil
        case .sidebar, .prompt, .widgets, nil: break
        }
    }

    /// Whether the page is to have the keyboard focus, or its next one as soon as it's here. It keeps it under a modal until
    /// something there takes it.
    var mockupHoldsFocus: Bool { reviewPanel != nil && heldAreas[nil] == .mockup }

    /// Whether the keyboard focus is in the Review Panel's mockup: not with a modal over the window, whose own the keys are.
    var mockupFocused: Bool { modals.isEmpty && mockupHoldsFocus }

    /// Whether the keys are the Review Panel's own: its mockup or its comments have the focus.
    private var panelFocused: Bool {
        guard modals.isEmpty, reviewPanel != nil else { return false }
        switch focusedArea(in: nil) {
        case .mockup, .comments: return true
        case .sidebar, .prompt, .widgets, nil: return false
        }
    }

    /// The page took the focus (a click in it), or lost it.
    func mockupFocusChanged(_ has: Bool) {
        if has { focus(.mockup) } else { mockupLeft() }
    }

    /// The page gives the focus back: it can't have it any more, or Esc had no use there.
    private func mockupLeft() { if heldAreas[nil] == .mockup { heldAreas[nil] = nil } }

    /// The comment being chosen or written on the mockup, while it has the keys: not with a modal over the window.
    private var commentKeys: PreviewCommenting? {
        guard modals.isEmpty, let commenting = reviewPanel?.commenting, commenting.hasKeys else { return nil }
        return commenting
    }

    /// Answers a question `session` asks, on its card. A pick goes through the session's open panel, which has the comment
    /// being written; any other question has nothing to do with it.
    func answer(_ question: Question, with answer: QuestionAnswer, in session: SessionKey) async throws {
        if let pick = PreviewPick(question), let panel = reviewPanels[session] {
            try await panel.answer(pick, with: answer)
        } else {
            try await store.answer(session, question: question.id, with: answer)
        }
    }

    /// Opens `session`'s Review Panel on a revision its conversation shows. From the search view or the floating panel, its
    /// screen takes the window first: the panel is the window's.
    func openReviewPanel(_ wanted: PreviewPanel.Wanted, of session: SessionKey) {
        if searchingSessions, let result = searchBrowser.reading?.result, result.session == session {
            searchBrowser.open(result)
        }
        if selection != session || floating != nil {
            selected =
                [floating, selected].compactMap { $0 }.first { self.session(of: $0) == session }
                ?? screen(of: session)
            floating = nil
        }
        inspector = nil
        contextShown = false
        if let open = reviewPanels[session] {
            open.open(wanted)
            bringBack(open)
        } else {
            let model = PreviewPanelModel(store: store, session: session, wanted)
            model.pageLeft = { [weak self, weak model] in
                guard let self, let model, reviewPanel === model else { return }
                mockupLeft()
            }
            model.change { $0.place = PreviewPanel.Place(opened: reviewPanelBeside != nil) }
            // They go as it comes.
            if heldAreas[nil] == .widgets { heldAreas[nil] = nil }
            PanelSlide.run { reviewPanels[session] = model }
        }
    }

    /// Shows a panel that was put away for lack of room, over the window.
    private func bringBack(_ model: PreviewPanelModel) {
        guard !model.panel.place.shows(reviewPanelBeside != nil) else { return }
        PanelSlide.run { model.change { $0.place = .untilRoom } }
    }

    /// The selected session's newest mockup, and whether the user is looking at the session: what opens the panel by itself.
    struct NewestMockup: Equatable {
        let session: SessionKey
        let newest: PreviewRevisionRef?
        let isLookedAt: Bool
    }

    var newestMockup: NewestMockup? {
        selection.flatMap { store.entry($0) }.map {
            NewestMockup(
                session: $0.key, newest: $0.previews?.newest, isLookedAt: store.presence.session == $0.key)
        }
    }

    /// What the session list says of the open panel's previews, while the user looks at its session; the panel reads them again
    /// whenever this changes. Not while they're away: a revision it goes on to counts as seen on every device.
    var previewsLookedAt: PreviewsMark? {
        guard let session = reviewPanel?.panel.session, store.presence.session == session else { return nil }
        return store.entry(session)?.previews
    }

    /// The agent showed something in the selected session, or the user came back to it: what they haven't seen opens beside
    /// the conversation, which keeps the focus. Never over anything, nor in place of what an open panel shows.
    func newestMockupChanged(from old: NewestMockup?, to now: NewestMockup?) {
        guard let now, now.session == old?.session else {
            // What another session has isn't new.
            arrived = nil
            return
        }
        if let newest = now.newest, newest != old?.newest { arrived = newest }
        guard now.isLookedAt, let mockup = arrived else { return }
        arrived = nil
        guard isFront(nil), reviewPanelBeside != nil, reviewPanels[now.session] == nil,
            store.entry(now.session)?.previews?.unseen == true
        else { return }
        openReviewPanel(.revision(mockup), of: now.session)
    }

    private func closeReviewPanel() {
        guard let selection, let model = reviewPanels[selection] else { return }
        givePanelsKeysBack()
        PanelSlide.run { reviewPanels[selection] = nil }
        run("Comment wasn't saved") { try await model.commenting.settle() }
    }

    private var canToggleReviewPanel: Bool {
        guard screenUncovered, floating == nil, inspector == nil else { return false }
        // One that's open, put away too, has read what it shows.
        if let selection, reviewPanels[selection] != nil { return true }
        return store.link == .connected && selectedSession?.previews != nil
    }

    private func toggleReviewPanel() {
        if reviewPanel != nil {
            closeReviewPanel()
        } else if let away = selection.flatMap({ reviewPanels[$0] }) {
            // On what it showed.
            bringBack(away)
        } else if let selection {
            openReviewPanel(.newest, of: selection)
        }
    }

    /// The conversation is `width` wide beside the panel from now on, as far as there's room; nil: as wide as without it, as
    /// before the user resized them.
    func resizeBesidePanel(to width: Double?) {
        chosenSplit = width.flatMap { reviewPanelBeside?.resized(to: $0) }
        if let chosenSplit {
            UserDefaults.standard.set([chosenSplit.conversation, chosenSplit.panel], forKey: Self.chosenSplitKey)
        } else {
            UserDefaults.standard.removeObject(forKey: Self.chosenSplitKey)
        }
    }

    private func resizeBesidePanel(by step: Double) {
        if let reviewPanelBeside { resizeBesidePanel(to: reviewPanelBeside.conversation + step) }
    }

    private func canRun(_ action: ReviewPanelAction) -> Bool {
        guard modals.isEmpty, menu == nil, let model = reviewPanel else { return false }
        switch action {
        // The page's own while it has the focus, and first out of the comments.
        case .close:
            guard reviewPanelCovers else { return false }
            switch (heldAreas[nil], model.page) {
            case (.comments, _), (.mockup, .loaded), (.mockup, .replacing): return false
            case (.mockup, .loading), (.mockup, .failed), (.sidebar, _), (.widgets, _), (.prompt, _), (nil, _):
                return true
            }
        case .toggleFullWindow: return reviewPanelBeside != nil
        case .toggleFocus:
            switch model.page {
            case .loaded, .replacing: return true
            case .loading, .failed: return mockupFocused
            }
        case .selectNextVariant, .selectPreviousVariant, .selectNewerRevision, .selectOlderRevision,
            .selectNextMockup, .selectPreviousMockup:
            return action.move.flatMap(model.panel.after) != nil
        case .showPanelSize, .showWideSize, .showTabletSize, .showMobileSize: return model.panel.shown != nil
        case .comment:
            switch model.page {
            case .loaded: return true
            case .loading, .replacing, .failed: return model.commenting.isActive
            }
        case .sendComments: return model.canSend
        case .selectNextComment, .selectPreviousComment, .toggleComments:
            return !(model.panel.comments?.all.isEmpty ?? true)
        case .pickVariant: return model.pickable != nil && !model.isSending
        case .skipPick: return model.pick != nil && !model.isSending
        case .widen, .narrow: return !reviewPanelCovers
        }
    }

    private func perform(_ action: ReviewPanelAction) {
        guard let model = reviewPanel else { return }
        switch action {
        case .close:
            if reviewPanelBeside != nil { model.change { $0.place = .beside } } else { closeReviewPanel() }
        case .toggleFullWindow: model.change { $0.place = $0.place.covers ? .beside : .wholeWindow }
        case .toggleFocus:
            // The page has the keys next, not a comment on it.
            guard model.commenting.isActive else { return focus(mockupFocused ? .prompt : .mockup) }
            Task { if await model.commenting.leave() { focus(.mockup) } }
        case .selectNextVariant, .selectPreviousVariant, .selectNewerRevision, .selectOlderRevision,
            .selectNextMockup, .selectPreviousMockup:
            if let move = action.move { model.change { $0.make(move) } }
        case .showPanelSize: model.change { $0.size = .panel }
        case .showWideSize: model.change { $0.size = .wide }
        case .showTabletSize: model.change { $0.size = .tablet }
        case .showMobileSize: model.change { $0.size = .mobile }
        case .comment:
            mockupLeft()
            model.commenting.toggle()
        case .sendComments: run("Comments weren't sent") { try await model.sendComments() }
        case .selectNextComment: if let next = model.comment(after: 1) { Task { await model.select(next) } }
        case .selectPreviousComment: if let next = model.comment(after: -1) { Task { await model.select(next) } }
        case .toggleComments: model.commentsFolded.toggle()
        case .pickVariant: run("Pick wasn't sent") { try await model.answerPick(skipping: false) }
        case .skipPick: run("Answer wasn't sent") { try await model.answerPick(skipping: true) }
        case .widen:
            resizeBesidePanel(by: -PreviewPanelSplit.step)
        case .narrow:
            resizeBesidePanel(by: PreviewPanelSplit.step)
        }
    }

    /// ⌘W while the Review Panel covers the window, before the window's menu has it: as Esc.
    func pressInReviewPanel(_ chord: KeyChord) -> Bool {
        guard modals.isEmpty, reviewPanelCovers, chord == KeyChord(.w, [.command]) else { return false }
        perform(ReviewPanelAction.close)
        return true
    }

    /// Whether the Inspector shows the kind `action` is for.
    private func inspects(_ action: AppAction) -> Bool { inspector?.actions.context == action.context }

    /// The diff on screen, once it's read, and how much of it shows; nil on a file's text.
    private var shownDiff: (request: FileRequest, diff: CodeDiff, folding: DiffFolding)? {
        guard let file = inspector?.file, file.page == .diff, let inspectedDiff else { return nil }
        return (file.request, inspectedDiff, diffFoldings[file.request] ?? DiffFolding())
    }

    /// What the Inspector's copy gives; nil when there's nothing to.
    private var inspectedCopy: String? { inspector?.copyText ?? inspectedText }

    /// Shows the explorer on the selected session's checkout: the one behind the Inspector, on the file that's open there,
    /// or a new one.
    func explore(_ mode: Explorer.Mode) {
        guard let selection else { return }
        if let explorer {
            explorer.model.explorer.show(mode)
            if let file = inspector?.file { explorer.model.explorer.reveal(file) }
            self.explorer?.place = .front
            return
        }
        let source = Explorer.Source(
            files: { [store] in try await store.files(of: selection) },
            changes: { [store] in try await store.changes(selection) })
        show(Explorer(mode: mode, source: source), of: selection)
    }

    /// Shows `explorer`, of `session`'s checkout. A file opened from it takes its place, in the Inspector.
    func show(_ explorer: Explorer, of session: SessionKey) {
        let model = ExplorerPanelModel(session: session, explorer: explorer) { [weak self] file in
            guard let self else { return }
            let open = {
                self.explorer?.place = .behind
                self.inspect(.file(file))
            }
            switch PanelPresentation.current {
            case .floating:
                // At once: the panel's fade, the sidebar's slide, and the Inspector's push together kept the main thread
                // busy, and the file's layout stopped them midway.
                var transaction = Transaction(animation: nil)
                transaction.disablesAnimations = true
                withTransaction(transaction, open)
            case .sheet: open()
            }
        }
        self.explorer = OpenExplorer(model: model, place: .front)
    }

    /// Closes the explorer on screen: over the Inspector, back to the file, keeping its place for the next time.
    func closeExplorer() {
        if inspector == nil { explorer = nil } else { explorer?.place = .behind }
    }

    /// What the references in `session`'s messages and prompt box do; nil for a box whose session isn't made yet. `unfold` puts
    /// a paste's text in the box in its chip's place: only a box has chips for pastes, a message shows their text.
    func references(of session: SessionKey?, unfold: (@MainActor (Paste) -> Void)? = nil) -> ReferenceOffer {
        ReferenceOffer(
            canOpen: { [weak self] reference in
                self?.canOpen(reference, of: session, unfold: unfold) ?? false
            },
            open: { [weak self] reference in
                guard let self, canOpen(reference, of: session, unfold: unfold) else { return }
                show(reference, of: session, unfold: unfold)
            },
            actions: { [weak self] in self })
    }

    /// Whether what `reference` points at can be shown: a file, while its session is live, as the explorer's are; another
    /// agent, any time; a paste, in the box that has it.
    private func canOpen(
        _ reference: Reference, of session: SessionKey?, unfold: (@MainActor (Paste) -> Void)?
    ) -> Bool {
        switch reference {
        case .file: store.link == .connected && session.flatMap { store.entry($0) }?.live != nil
        case .agent: store.link == .connected
        case .paste: unfold != nil
        }
    }

    /// Shows what `reference` points at.
    func show(_ reference: Reference, of session: SessionKey?, unfold: (@MainActor (Paste) -> Void)? = nil) {
        switch reference {
        case .file(let path):
            guard let session else { return }
            // Over the window as the expanded prompt is, which it would open under.
            closeExpandedPrompt()
            inspect(.file(InspectedFile(path: path, scope: .uncommitted, page: .text)), of: session)
        case .agent(let agent, let name):
            if let listed = listedScreen(of: agent) { return bringUp(listed) }
            let store = store
            run("Session didn't open") { [weak self] in
                let found = try await store.find(agent)
                self?.show(found, named: name)
            }
        case .paste(let paste):
            guard let unfold else { return }
            tooltip = nil
            showDialog { close in
                PasteDialog(paste: paste, close: close) {
                    close()
                    unfold(paste)
                }
            }
        }
    }

    /// Shows a referenced agent the session list doesn't have, as the daemon `found` it; nil: it was deleted.
    func show(_ found: FoundSession?, named name: String) {
        if let found {
            bringUp(screen(of: found, named: name))
        } else {
            reportFailure("Session is gone", message: "“\(name)” was deleted, with its conversation.")
        }
    }

    /// The screen of an agent the session list has.
    private func listedScreen(of agent: AgentAddress) -> SessionScreen? {
        switch agent {
        case .chat(let chat): store.chat(chat).map { .chat($0.chat) }
        case .session(let key): store.entry(key).map { screen(of: $0.key) }
        }
    }

    /// Shows `screen` where the user is, with what covers it out of the way: the search view, an expanded prompt, and, in the
    /// window, the Inspector.
    private func bringUp(_ screen: SessionScreen) {
        closeSearch()
        closeExpandedPrompt()
        show(screen)
        if floating == nil { inspector = nil }
    }

    /// Opens `subject` of the session in front in the Inspector.
    func inspect(_ subject: SessionInspector.Subject) {
        guard let session = session(of: inFront) else { return }
        inspect(subject, of: session)
    }

    /// Opens `subject` of `session` in the Inspector. From the floating panel, its screen takes the window first: the
    /// Inspector is the window's.
    func inspect(_ subject: SessionInspector.Subject, of session: SessionKey) {
        let shown = [floating, selected].compactMap { $0 }.first { self.session(of: $0) == session }
        if selection != session || floating != nil {
            selected = shown ?? screen(of: session)
            floating = nil
        }
        inspector = SessionInspector(session: session, subject: subject)
    }

    /// The keys the window and Edit menus own (reserved: no binding may take them) that the Inspector answers while it's
    /// open and no modal is over it: ⌘W closes it, ⌘C copies what it shows unless text is selected (part of a
    /// diagram's source), which the Edit menu's Copy copies. The window's key handling asks here before the menus, as it
    /// asks the modals; false lets the key go on.
    func pressInInspector(_ chord: KeyChord, textSelected: Bool) -> Bool {
        guard modals.isEmpty, let actions = inspector?.actions else { return false }
        switch chord {
        case KeyChord(.w, [.command]): perform(actions.close, on: path)
        case KeyChord(.c, [.command]) where !textSelected: perform(actions.copy, on: path)
        default: return false
        }
        return true
    }

    /// Bumped by each copy of what the Inspector shows (⌘C): the Inspector's copy button shows its check.
    private(set) var copiedInspected = 0

    private func askConversation(_ ask: ConversationRequest.Ask) {
        guard let conversationInFront else { return }
        conversationRequest = ConversationRequest(
            session: conversationInFront, ask: ask, count: (conversationRequest?.count ?? 0) + 1)
    }

    /// Runs `action` from a button or menu in the focused path.
    func perform(_ action: AppAction) { perform(action, on: path) }

    /// A control's tooltip: `title`, with the key `action` has where the focus is, or on `path`.
    func help(_ title: String, _ action: AppAction, on path: [KeymapContext]? = nil) -> String {
        let chord = keymap.menuChord(for: action, on: path ?? self.path)
        return chord.map { "\(title) (\(KeyEquivalents.display($0)))" } ?? title
    }

    func canRun(_ action: AppAction) -> Bool { canRun(action, on: path) }

    /// Whether an expanded prompt stays open as `action` runs: the prompt's own, Stop, which its box has too, and what opens a
    /// picker of actions over it or works in one. Any other is about the window under it.
    private static func keepsPromptExpanded(_ action: AppAction) -> Bool {
        action == .openCommandPalette || action == .stopAgent || action.context.isWithin(.prompt)
            || action.context.isWithin(.picker)
    }

    /// Asks before Clear Context, then clears: the chat starts a new session, the last exchanges carried over. A running
    /// chat refuses it until its run is done; the reason shows in the window's dialog.
    func confirmClear(_ chat: ChatEntry) {
        showDialog(
            title: "Clear context of \(chat.name)?",
            message: "The agent starts fresh, with the last exchanges carried over. The conversation stays here, "
                + "and the agent can still search it.",
            actions: [DialogAction(title: "Clear Context", primary: true) { [weak self] in self?.clear(chat) }])
    }

    private func clear(_ chat: ChatEntry) {
        dialog = nil
        Task {
            do {
                try await store.clearChat(chat.chat)
            } catch {
                reportFailure("Clear Context didn't run", error)
            }
        }
    }

    /// Runs `request`, an action that has no place of its own to show a failure (a menu entry, a toolbar control): a
    /// failure shows in the window's dialog, titled `title`.
    func run(_ title: String, _ request: @escaping @MainActor () async throws -> Void) {
        Task {
            do {
                try await request()
            } catch {
                reportFailure(title, error)
            }
        }
    }

    /// Says in the window's dialog that a request failed, and why.
    func reportFailure(_ title: String, _ error: any Error) {
        reportFailure(title, message: String(describing: error))
    }

    /// Says in the window's dialog that a request didn't happen: the daemon's refusal. Its only button closes it.
    func reportFailure(_ title: String, message: String) {
        showDialog(title: title, message: message, actions: [], dismiss: "Close")
    }

    /// A message in the window's dialog, with `actions` beside its dismissing button (`dismiss`).
    private func showDialog(title: String, message: String, actions: [DialogAction], dismiss: String = "Cancel") {
        let close: () -> Void = { [weak self] in self?.dialog = nil }
        dialog = ModalDialog(
            PitonDialog(
                title: title, message: message, actions: actions, content: EmptyView(),
                cancel: DialogCancel(title: dismiss, run: close)),
            cancel: close)
    }

    /// The window's dialog showing `content`, closed by its cancel, Esc, ⌘W, or a click outside.
    private func showDialog<Content: View>(_ content: (_ close: @escaping () -> Void) -> Content) {
        // Only this dialog: one that closes itself once the host answered may be gone by then, and another open.
        var own: UUID?
        let close: () -> Void = { [weak self] in
            if self?.dialog?.id == own { self?.dialog = nil }
        }
        let shown = ModalDialog(content(close), cancel: close)
        own = shown.id
        dialog = shown
    }

    /// Asks before stopping a session (the active one, or a list row's): it stops for every client attached to it,
    /// pi.nvim included; the conversation stays in its file and can be resumed.
    func confirmStop(_ session: SessionEntry) {
        let store = store
        showDialog(
            title: "Stop this session?",
            message: "\(session.quotedTitle) stops for every client attached to it, Neovim included. "
                + "The session stays in the list, stopped, and resumes where it left off.",
            actions: [
                DialogAction(title: "Stop Session", role: .danger, primary: true) { [weak self] in
                    self?.dialog = nil
                    self?.run("Session didn't stop") { try await store.stopSession(session.key) }
                }
            ])
    }

    /// Stops what `session`'s agent is doing: its run, not the session. What's queued waits for the user, and the prompt box
    /// keeps what's in it.
    func stopAgent(of session: SessionKey) {
        let store = store
        run("Agent didn't stop") { try await store.abort(session) }
    }

    /// Restarts a live session on its conversation: its extensions, settings, and environment are read again. When that would
    /// lose something, the host says what and changes nothing, and the user is asked first.
    func restart(_ session: SessionEntry) {
        let store = store
        run("Session didn't restart") { [weak self] in
            switch try await store.restartSession(session.key, interrupt: false) {
            case .restarted: break
            case .unfinished(let unfinished): self?.confirmRestart(session, losing: unfinished)
            }
        }
    }

    /// Asks before a restart that loses `unfinished`.
    func confirmRestart(_ session: SessionEntry, losing unfinished: Unfinished) {
        let store = store
        showDialog(
            title: "Restart this session now?",
            message: "\(session.quotedTitle) keeps its conversation, but \(unfinished.losses).",
            actions: [
                DialogAction(title: "Restart Session", role: .danger, primary: true) { [weak self] in
                    self?.dialog = nil
                    self?.run("Session didn't restart") {
                        _ = try await store.restartSession(session.key, interrupt: true)
                    }
                }
            ])
    }

    /// Has pi summarize a session's conversation now. Its progress and how it ends show in the conversation.
    func compact(_ session: SessionKey) {
        let store = store
        run("Context wasn't compacted") { try await store.compactSession(session) }
    }

    /// Asks for a session's new title. Any session the host keeps can be renamed, in any state; a live one's pi gets the
    /// name too.
    func rename(_ session: SessionEntry) {
        let store = store
        showDialog { close in
            RenameSessionDialog(session: session, close: close) { [weak self] title in
                close()
                self?.run("Rename didn't run") { try await store.rename(session.key, title: title) }
            }
        }
    }

    /// Marks a session unread, to keep it for later. Closed where it's on screen: left there, coming back to the app would
    /// read it again.
    func markUnread(_ session: SessionKey) {
        if self.session(of: floating) == session { floating = nil }
        if selection == session { selected = nil }
        let store = store
        run("Session wasn't marked unread") { try await store.markUnread(session) }
    }

    /// Asks what a session (a chat's too) is flagged with, or edits its flag, in the flag panel; `kind`: the one that's
    /// chosen as it opens. The flag stays until it's cleared, whatever happens in the session.
    func flag(_ session: SessionEntry, as kind: String? = nil) {
        let store = store
        // The note being edited over the prompt box goes on in the panel.
        let typed = editingNote.flatMap { $0.session == session.key ? $0.note : nil }
        endNoteEdit(of: session.key)
        let panel = FlagPanelModel(
            name: store.chat(running: session.key)?.name ?? session.displayTitle, current: session.flag,
            kinds: store.flagKinds, kind: kind,
            save: { kind, note in try await store.flag(session.key, kind: kind, note: note) },
            clear: { [weak self] in self?.clearFlag(session.key) },
            close: { [weak self] in self?.flagging = nil })
        if let typed { panel.note = typed }
        flagging = panel
    }

    /// Edits a flagged session's note in place, over its prompt box.
    func editNote(of session: SessionEntry) {
        guard let flag = session.flag else { return }
        leaveArea()
        // One whose note was refused is still there, with what was typed.
        if let editingNote, editingNote.session == session.key {
            editingNote.focused = true
            return
        }
        let store = store
        var own: FlagNoteEdit?
        let edit = FlagNoteEdit(
            session: session.key, flag: flag,
            save: { note in
                try await store.flag(session.key, kind: flag.key, note: note)
                // The field stays until the list has the note, a moment later: the old one would show in between.
                for _ in 0..<50 where store.entry(session.key)?.flag == flag {
                    try? await Task.sleep(for: .milliseconds(10))
                }
            },
            // Only this edit: another may have started while the host answered.
            close: { [weak self] in if self?.editingNote === own { self?.editingNote = nil } })
        own = edit
        editingNote = edit
    }

    /// Asks what the sessions with a flag that's being removed get instead, then removes it with `remove` (whether it
    /// took) and gives it to them.
    func removeFlag(_ key: String, name: String, sessions: Int, remove: @escaping @MainActor () async -> Bool) {
        let store = store
        showDialog { close in
            RemoveFlagDialog(
                name: name, sessions: sessions, others: store.flagKinds.filter { $0.key != key }, close: close
            ) { [weak self] instead in
                close()
                self?.run("Flags weren't changed") {
                    guard await remove() else { return }
                    switch instead {
                    case .note: break
                    case .nothing: try await store.replaceFlag(key, with: nil)
                    case .flag(let other): try await store.replaceFlag(key, with: other)
                    }
                }
            }
        }
    }

    private func endNoteEdit(of session: SessionKey) {
        if let editingNote, editingNote.session == session { editingNote.end() }
    }

    func clearFlag(_ session: SessionKey) {
        let store = store
        endNoteEdit(of: session)
        run("Flag wasn't cleared") { try await store.clearFlag(session) }
    }

    /// Asks before deleting a session for good: its record and pi's conversation file.
    func confirmDelete(_ session: SessionEntry) {
        let store = store
        showDialog(
            title: "Delete this session?",
            message: "\(session.quotedTitle) and its conversation are deleted for good. This can't be undone.",
            actions: [
                DialogAction(title: "Delete Session", role: .danger, primary: true) { [weak self] in
                    self?.dialog = nil
                    self?.run("Session wasn't deleted") { try await store.deleteSession(session.key) }
                }
            ])
    }

    /// Opens the worker deletion's confirmation for the worker a session runs in (a parent's chat's session included);
    /// none for a session outside a worker.
    func confirmDeleteWorker(of session: SessionEntry) {
        guard let workspace = session.workspace, case .worker = session.checkout else { return }
        let current = selection
        showDialog { [store] close in
            let flow = DeleteWorkerFlow(
                fetch: { try await store.workerDeleteCheck(workspace) },
                send: { try await store.deleteWorker($0, deleteSessions: $1) }, close: close,
                report: { [weak self] title, message in self?.reportFailure(title, message: message) })
            return DeleteWorkerDialog(path: workspace, current: current, flow: flow, close: close)
        }
    }

    /// Keeps the worker of a session whose deletion failed.
    func keepWorker(of session: SessionEntry) {
        guard let workspace = session.workspace else { return }
        let store = store
        run("Worker's failed deletion wasn't dismissed") { try await store.keepWorker(workspace) }
    }

    /// Tries again to remove what's left of a deleted worker's files.
    func clearWorker(of session: SessionEntry) {
        guard let workspace = session.workspace else { return }
        let store = store
        run("Worker's files weren't tried again") { try await store.clearWorker(workspace) }
    }

    /// Opens Refresh Credentials.
    func refreshCredentials() {
        showDialog { [store] close in CredentialRefreshDialog(store: store, done: close) }
    }

    /// Opens the new-session flow on `project`.
    func create(in project: String?) {
        picking = PickerStart(goal: .defaults, start: .projects(selected: project))
    }

    /// Opens a new session's prompt in `worker`.
    func newPrompt(in worker: String, project: String) {
        picking = PickerStart(goal: .prompt(.worker(worker)), start: .currentProject(project))
    }

    /// The open pickers, in the order they opened, each with its modal id: the topmost one, while no other modal is
    /// over it, takes the picker's keys.
    private var pickers: [(id: UUID, model: PickerModel, close: () -> Void)] = []

    /// The own keys of the open menu or the explorer, while it's the topmost modal: one underneath another never takes
    /// them.
    var activeOverlayKeys: (any OverlayKeys)? {
        guard !ShortcutRecording.shared.isRecording else { return nil }
        if let typedNote { return typedNote }
        guard let top = modals.topID else {
            guard menu == nil else { return nil }
            if let open: any OverlayKeys = promptSuggestions ?? commentKeys { return open }
            return sessionFilter.focused ? sessionFilter : areaKeys
        }
        if top == frontModal { return promptSuggestions ?? areaKeys }
        if top == widgetsModal { return areaKeys }
        if let menu, top == menu.id { return menu.keys }
        if top == sessionFilter.sheet { return sessionFilter }
        if let explorer = explorerShown, top == explorer.modal { return explorer }
        if let flagging, top == flagging.modal { return flagging }
        if searchingSessions, top == searchBrowser.modal { return searchBrowser }
        return nil
    }

    /// The picker the keys go to: the last opened, when it's the topmost modal.
    var activePicker: (model: PickerModel, close: () -> Void)? {
        guard let top = pickers.last, modals.topID == top.id else { return nil }
        return (top.model, top.close)
    }

    /// A picker opening (its modal id is the one it joined the modal stack with).
    func register(picker model: PickerModel, id: UUID, close: @escaping () -> Void) {
        pickers.removeAll { $0.id == id }
        pickers.append((id, model, close))
    }

    func unregister(picker id: UUID) {
        pickers.removeAll { $0.id == id }
    }

    /// Runs a command chosen in the palette, which closes first: off the window's modals now, not once its view goes, so what
    /// needs the screen under it uncovered (the prompt box's actions) runs too.
    func runFromPalette(_ action: AppAction, on path: [KeymapContext]) {
        if palette != nil, let open = pickers.last {
            modals.remove(open.id)
            unregister(picker: open.id)
        }
        palette = nil
        perform(action, on: path)
    }

    /// A key while a picker is on top, before the modal stack and the keymap: Esc closes its menu, else steps back,
    /// else closes it; ⌘W closes its menu, else closes it; any other key runs what it's bound to on the picker's page and
    /// selected row (`PickerModel.boundAction`). A bound action the row doesn't have takes the key and does nothing,
    /// except one that gives its key back (→ and ← while a query is typed: the caret's). True when the key was the
    /// picker's.
    func pressInPicker(_ chord: KeyChord) -> Bool {
        guard let picker = activePicker, !ShortcutRecording.shared.isRecording else { return false }
        if chord == KeyChord(.escape) {
            switch picker.model.back() {
            case .closedMenu, .steppedBack: break
            case .close: picker.close()
            }
            return true
        }
        if chord == KeyChord(.w, [.command]) {
            switch picker.model.menu {
            case .some: picker.model.closeMenu()
            case nil: picker.close()
            }
            return true
        }
        guard let action = picker.model.boundAction(chord) else { return false }
        switch action.pickerUse {
        // The window's, the prompt's, the conversation's: not the picker's to run.
        case .none: return false
        case .move, .entry:
            if picker.model.run(action) { return true }
            return !action.passesThroughWhenUnavailable
        }
    }

    /// Whether the window's keys go to the keymap: not while Settings records a shortcut or a modal is open (but the
    /// floating panel, whose screen takes them while it's in front).
    var dispatching: Bool { !ShortcutRecording.shared.isRecording && screenUncovered }

    /// Whether `chord` is an input method's while it composes: Esc cancels the composition, and in a question's text field
    /// every plain key is its own (↩ commits, the arrows pick), so an unfinished reason is never sent.
    func leavesToComposition(_ chord: KeyChord) -> Bool {
        chord == KeyChord(.escape) || (answering != nil && !chord.hasCommandModifier)
    }

    /// Esc before it closes the topmost modal: the keys of what's open over the window, or of a flag's note being typed in
    /// the floating panel, then the panel's own. Whether something took it.
    func escapeBeforeModal() -> Bool {
        activeOverlayKeys?.press(KeyChord(.escape)) == true || shrinkPrompt() || escapeInFloatingPanel()
    }

    /// ⌘W before it closes the topmost modal, or the window: what has the keys over it (a prompt's suggestions), an expanded
    /// prompt, then the find bar in front.
    func closeBeforeModal() -> Bool {
        activeOverlayKeys?.press(KeyChord(.w, [.command])) == true || shrinkPrompt() || closeFindBar()
    }

    /// Esc inside the floating panel, before it closes the panel: a step back in its question, or its find bar closing
    /// or a result's marks going.
    func escapeInFloatingPanel() -> Bool {
        let stepsBack = answering.map { $0.place.modal != nil && $0.open.step != nil } ?? false
        let closesFind = floatingModal != nil && canRun(.closeFind, on: path)
        guard stepsBack || closesFind else { return false }
        switch press(KeyChord(.escape)) {
        case .run, .pending, .cancelled, .off: return true
        case .passThrough: return false
        }
    }

    /// The chords iOS registers as shortcuts for the keymap: the first ones of the active bindings, except those something else
    /// registers, since of two only the first would run: a menu item (`AppCommands`), or what's open over the window, whose keys
    /// come first (`activeOverlayKeys`), as on the Mac. A binding whose action passes its key on when it can't run (↑ to edit a
    /// queued message) is registered only while it can: a shortcut takes its key whatever it returns, so otherwise ↑ would never
    /// reach the text's caret.
    var keymapShortcuts: [KeyChord] {
        guard dispatching, pending == nil else { return [] }
        let path = path
        var taken = Set(AppCommands.menuActions.compactMap { keymap.menuChord(for: $0, on: path) })
        taken.formUnion(activeOverlayKeys?.chords ?? [])
        // Esc in the floating panel and an expanded prompt is registered with theirs (`ModalKeyButtons`).
        if !modals.isEmpty || expandedPrompt != nil { taken.insert(KeyChord(.escape)) }
        let bound = keymap.active(on: path).filter { binding in
            guard case .action(let action) = binding.binding, action.passesThroughWhenUnavailable else { return true }
            return canRun(action, on: path)
        }.map(\.sequence.first)
        return (bound + textChords).filter { chord in !chord.key.isFunctionKey && taken.insert(chord).inserted }
    }

    /// A pressed chord: what the matcher decides for the focus path. An action runs only when it can; one that can't
    /// still takes the key, so it never falls through to a menu item the keymap gave another meaning. `held`: it's down since an
    /// earlier press, and only repeats it.
    func press(_ chord: KeyChord, held: Bool = false) -> SequenceMatcher.Outcome {
        guard dispatching else { return .passThrough }
        // What sends the question wins over the prompt box's keys: in some forms those only go to the next field.
        if pending == nil, let answering, answering.open.isTyping, menu == nil,
            keymap.resolve(KeySequence(chord), on: path) != .action(.sendQuestion), let (key, action) = textKey(chord)
        {
            switch key {
            case .submit: answering.press(.submit)
            // Not through `perform`: the action is the prompt box's, which isn't on the question's path.
            case .newline: if answering.open.takesNewline { TextEditing.insertNewline() }
            }
            return .run(action)
        }
        let outcome = matcher.press(chord, keymap: keymap, path: path)
        if case .run(let action) = outcome {
            // A key that only sometimes means an action (↑ edits a queued message only in an empty box) goes on to the
            // focused view when it can't run.
            if action.passesThroughWhenUnavailable, !canRun(action, on: path) { return .passThrough }
            if held, !action.runsWhileHeld { return outcome }
            perform(action, on: path)
        }
        return outcome
    }

    /// What ends a line in a text being written.
    enum TextKey: CaseIterable {
        case submit, newline

        /// The prompt box's actions that do it.
        var actions: [AppAction] {
            switch self {
            case .submit: [.sendOrSteer, .sendOrFollowUp]
            case .newline: [.insertNewline]
            }
        }

        init?(_ action: AppAction) {
            guard let key = Self.allCases.first(where: { $0.actions.contains(action) }) else { return nil }
            self = key
        }
    }

    /// What `chord` does in a text being written, in the prompt box or in a question's field: the prompt box's bindings
    /// decide for both, so rebinding what sends and what breaks the line changes both.
    func textKey(_ chord: KeyChord) -> (key: TextKey, action: AppAction)? {
        switch keymap.resolve(KeySequence(chord), on: KeymapContext.prompt.path) {
        case .action(let action): TextKey(action).map { ($0, action) }
        case .off, .prefix, .unbound: nil
        }
    }

    /// The chords `textKey` takes while a question's text is typed in: iOS registers them.
    var textChords: [KeyChord] {
        guard let answering, answering.open.isTyping else { return [] }
        return keymap.active(on: KeymapContext.prompt.path).compactMap { binding in
            guard binding.sequence.chords.count == 1, case .action(let action) = binding.binding,
                TextKey(action) != nil
            else { return nil }
            return binding.sequence.first
        }
    }

    func cancelPending() {
        matcher.cancel()
    }

    /// What the session list shows.
    var sessionList: SessionListContent {
        let shipped: ShippedCards =
            switch LayoutPreferences().sessionCards(store.daemon) {
            case .normal: .piled(expanded: expandedShipped)
            // One line already: there's nothing to cover.
            case .compact: .whole
            }
        return SessionListContent(
            store.projects, unfolded: unfoldedProjects, shipped: shipped, filter: sessionFilter.filter,
            keeping: keptRow)
    }

    /// The open row stays in the list from now on, if the filter shows it.
    func keepOpenRow() {
        guard sessionFilter.filter.isOn else {
            keptRow = nil
            return
        }
        let row = selected?.listRow.flatMap { sessionList.matches($0) ? $0 : nil }
        if row != keptRow { keptRow = row }
    }

    /// The filter changed: an open row that doesn't match goes at once, and the keys start at the first row a text finds.
    func sessionFilterChanged() {
        keptRow = nil
        keepOpenRow()
        pointedRow = sessionFilter.filter.words.isEmpty ? nil : sessionOrder.first
    }

    /// Whether the sidebar's field can take the caret: nothing covers the window's own screen, and there's a list to narrow.
    private var canFilter: Bool {
        modals.isEmpty && inspector == nil && !reviewPanelCovers && !store.projects.isEmpty
    }

    /// The rows the session list opens, in its order.
    private var sessionOrder: [SessionScreen] { sessionList.order.compactMap(screen(of:)) }

    /// The screen a row of the session list opens; none for a draft the host no longer has.
    func screen(of row: SessionListRow) -> SessionScreen? {
        switch row {
        case .session(let key): .session(key)
        case .chat(let chat): .chat(chat)
        case .draft(let key):
            store.drafts.first { $0.key == key }.flatMap(NewPrompt.init(draft:)).map(SessionScreen.newSession)
        }
    }

    /// Shows or hides a project's stopped sessions in the list.
    func toggleStopped(in project: ProjectID) {
        if unfoldedProjects.contains(project) {
            unfoldedProjects.remove(project)
        } else {
            unfoldedProjects.insert(project)
        }
    }

    /// A click or a tap on a covered card expands its pile, and opens its session as on any other card. Where opening it takes
    /// the list away, it only expands: the user sees the pile first, and the next tap opens one.
    func press(covered session: SessionKey, in pile: ShippedPile) {
        expand(pile)
        switch listPlace {
        case .beside: select(session)
        case .alone: break
        }
    }

    /// Shows each of a pile's cards whole.
    func expand(_ pile: ShippedPile) { expandedShipped.formUnion(pile.sessions) }

    /// Covers a pile's cards again.
    func collapse(_ pile: ShippedPile) { expandedShipped.subtract(pile.sessions) }

    /// The next or previous row the list shows, stopping at the ends; the first when the selection isn't shown.
    private func moveSelection(by offset: Int) {
        let rows = sessionOrder
        guard !rows.isEmpty else { return }
        let index = rows.firstIndex { $0.isSame(as: selected) }
        let next = rows[index.map { min(max($0 + offset, 0), rows.count - 1) } ?? 0]
        // The open draft keeps its unsaved state.
        guard !next.isSame(as: selected) else { return }
        selected = next
    }
}

/// Where the window has the session list: beside what's open, or alone in its one column (an iPhone, a narrow iPad window),
/// where opening something takes its place.
enum SessionListPlace {
    case beside, alone

    /// The device's, until the window says.
    @MainActor static var current: SessionListPlace {
        switch ClientDevice.current {
        case .mac, .ipad: .beside
        case .iphone: .alone
        }
    }
}

/// The window's explorer, and whether it's on screen or behind the Inspector showing a file opened from it: kept there
/// only so it comes back over the file where it was.
struct OpenExplorer {
    enum Place {
        case front, behind
    }

    let model: ExplorerPanelModel
    var place: Place
}

extension ReviewPanelAction {
    /// The step it takes through the mockups; nil for what isn't one.
    fileprivate var move: PreviewPanel.Move? {
        switch self {
        case .selectNextVariant: .variant(1)
        case .selectPreviousVariant: .variant(-1)
        case .selectNewerRevision: .revision(1)
        case .selectOlderRevision: .revision(-1)
        case .selectNextMockup: .preview(1)
        case .selectPreviousMockup: .preview(-1)
        case .close, .toggleFullWindow, .toggleFocus, .showPanelSize, .showWideSize, .showTabletSize, .showMobileSize,
            .comment, .sendComments, .selectNextComment, .selectPreviousComment, .toggleComments, .pickVariant,
            .skipPick, .widen, .narrow:
            nil
        }
    }
}

extension SessionScreen {
    /// Its row in the session list; none for a conversation the list doesn't have.
    var listRow: SessionListRow? {
        switch self {
        case .session(let key): .session(key)
        case .chat(let chat): .chat(chat)
        case .newSession(let prompt): .draft(prompt.id)
        case .past: nil
        }
    }
}

/// A session's, a chat's, or a draft's screen: what the window's detail and the floating panel show, and what a row of the
/// session list opens.
enum SessionScreen: Hashable {
    case session(SessionKey)
    /// A chat: its session's conversation once it has one, else its empty state.
    case chat(ChatID)
    /// A session not created yet: its prompt, saved as a draft once it has text.
    case newSession(NewPrompt)
    /// A conversation the session list doesn't have, opened from a search: only to be read.
    case past(PastConversation)

    /// Whether `other` is the same session, chat, draft, or conversation, whatever a draft's text and choices are.
    func isSame(as other: SessionScreen?) -> Bool {
        switch (self, other) {
        case (.session(let key), .session(let shown)?): key == shown
        case (.chat(let chat), .chat(let shown)?): chat == shown
        case (.newSession(let prompt), .newSession(let shown)?): prompt.id == shown.id
        case (.past(let past), .past(let shown)?): past.session == shown.session
        case (.session, .chat?), (.session, .newSession?), (.session, .past?), (.session, nil), (.chat, .session?),
            (.chat, .newSession?), (.chat, .past?), (.chat, nil), (.newSession, .session?), (.newSession, .chat?),
            (.newSession, .past?), (.newSession, nil), (.past, .session?), (.past, .chat?), (.past, .newSession?),
            (.past, nil):
            false
        }
    }
}

/// A conversation on screen the store watches: a live session's view, or a stopped one's file.
struct WatchedConversation: Hashable {
    let session: SessionKey
    let kind: Store.WatchKind

    init(session: SessionKey, kind: Store.WatchKind) {
        self.session = session
        self.kind = kind
    }

    /// `entry`'s, while its screen shows its conversation; nil for its other states, which show a screen of their own.
    init?(_ entry: SessionEntry?) {
        switch entry?.state {
        case .live?: self.init(session: entry!.key, kind: .live)
        case .stopped?: self.init(session: entry!.key, kind: .stopped)
        case .creating?, .failed?, .deleting?, .deleteFailed?, .clearFailed?, nil: return nil
        }
    }
}

/// A new session's prompt box: its draft key (the box's own id, or a saved draft's), its choices, and the text it
/// starts with.
struct NewPrompt: Hashable, Identifiable {
    let id: String
    var session: NewSession
    var text: MessageText
    /// Whether the host has it as a draft already (opened from the sidebar), or it's new (its text, like an item's
    /// prompt, is saved once the user types or submits).
    let saved: Bool
    /// Sent as it opens (a tracker item's Start), or when the user submits it. Once sent, it's `afterEditing`
    /// (`sent`): a view built again for it (a failed send, the screen rebuilt) doesn't send it twice.
    private(set) var sending: ChosenPrompt.Sending

    /// The same prompt, sent already: from here on, the user's submit sends it again.
    var sent: NewPrompt {
        var prompt = self
        prompt.sending = .afterEditing
        return prompt
    }

    init(session: NewSession, text: MessageText = "", sending: ChosenPrompt.Sending = .afterEditing) {
        self.id = UUID().uuidString
        self.session = session
        self.text = text
        self.saved = false
        self.sending = sending
    }

    /// A prompt the new-session flow chose.
    init(_ chosen: ChosenPrompt) {
        self.init(session: chosen.session, text: MessageText(chosen.text), sending: chosen.sending)
    }

    /// A saved new-session draft.
    init?(draft: Draft) {
        guard case .newSession(let session) = draft.target else { return nil }
        self.id = draft.key
        self.session = session
        self.text = draft.text
        self.saved = true
        self.sending = .afterEditing
    }

    /// A saved prompt as `drafts`, the host's, have it now: without its text once the draft is gone. One that isn't saved
    /// yet stays as it is.
    func current(in drafts: [Draft]) -> NewPrompt {
        guard saved else { return self }
        if let now = drafts.first(where: { $0.key == id }).flatMap(NewPrompt.init(draft:)) { return now }
        var gone = self
        gone.text = ""
        return gone
    }
}

/// What the keys asked of `session`'s conversation. `count` tells a repeat of the same from the last one.
struct ConversationRequest: Equatable {
    /// Moves, which the conversation works out into a `ConversationMove` (a line is its body text's), and what it does to
    /// its messages.
    enum Ask: Equatable {
        /// Down by this many lines, up when negative.
        case lines(Int)
        case bottom
        case firstResponse
        case lastResponse
        /// Opens or folds the lowest long message on screen.
        case toggleMessage
    }

    let session: SessionKey
    let ask: Ask
    let count: Int
}

/// What the prompt box on screen allows the keys.
struct PromptBoxState: Equatable {
    /// ↑ opens the queued message closest to it: the box is empty, and its session has one that can be edited.
    var editable = false
    /// Esc cancels: a queued message is open in it.
    var editing = false
}

/// Requests from the keys for the prompt box on screen: each count's change opens that control.
struct PromptRequests: Equatable {
    /// The model control's dialog: its overview, or one of Main's lists.
    var models = ModelMenuOpening()
    /// The gates control's dialog.
    var gates = 0
    var checkout = 0
    var runtime = 0
    var images = 0
    var focusImages = 0
    /// The box shows the paste closest to its caret.
    var openPaste = 0
    /// The box opens over the whole window.
    var expand = 0
    /// The box sends: as a steer or a follow-up while the agent works, a message when it's idle.
    var send = Send(mode: .steer, count: 0)
    /// The box opens the queued message closest to it.
    var editQueued = 0
    /// The box leaves the queued message open in it as it was.
    var cancelEdit = 0

    struct Send: Equatable {
        let mode: SendMode
        let count: Int
    }
}

/// A key's request to open the prompt's model control: each new count opens it at `place`.
struct ModelMenuOpening: Equatable {
    private(set) var count = 0
    private(set) var place: ModelDialog.Place?

    mutating func open(_ place: ModelDialog.Place) {
        self.place = place
        count += 1
    }
}

/// The new-session flow opening: how it was entered, and the project on screen, if any.
struct PickerStart: Identifiable, Hashable {
    /// Where the trigger goes once there's a project: an empty prompt (New Session), or the tracker step.
    let goal: NewSessionFlow.Goal
    let start: Start
    let id = UUID()

    /// Where the flow starts: on the projects (the one on screen, if any, selected), or straight on the project on
    /// screen (the "in current project" triggers).
    enum Start: Hashable {
        case projects(selected: String?)
        case currentProject(String)
    }

    /// The project the flow starts with: the one it opens, or the one selected on the projects.
    var project: String? {
        switch start {
        case .projects(let selected): selected
        case .currentProject(let project): project
        }
    }
}

extension View {
    /// Makes a presented modal closable with Esc and ⌘W: while `isPresented`, it's on the window's modal stack, and
    /// those keys run `close`. Put it where the modal is presented (a sheet, an alert, an overlay); a sheet's own
    /// content adds `.modalKeys()` too, for iOS.
    func modalDismissal(isPresented: Bool, close: @escaping () -> Void) -> some View {
        modifier(ModalDismissal(isPresented: isPresented, given: nil, close: close))
    }

    /// The same, under the modal id the caller holds: a picker registers that id with the handler, which hands it
    /// keys only while it's the topmost modal.
    func modalDismissal(isPresented: Bool, id: UUID, close: @escaping () -> Void) -> some View {
        modifier(ModalDismissal(isPresented: isPresented, given: id, close: close))
    }

    /// iOS: Esc and ⌘W as hidden shortcuts in a modal's own content (a sheet is outside the window's view tree), closing
    /// the window's topmost modal. The Mac's window key monitor already sees a sheet's keys.
    func modalKeys() -> some View {
        modifier(ModalKeys())
    }
}

private struct ModalDismissal: ViewModifier {
    let isPresented: Bool
    let given: UUID?
    let close: () -> Void
    @Environment(ActionHandler.self) private var handler: ActionHandler?
    @State private var own = UUID()

    private var id: UUID { given ?? own }

    func body(content: Content) -> some View {
        content
            .onChange(of: isPresented, initial: true) { _, presented in
                if presented { handler?.modals.push(id, close: close) } else { handler?.modals.remove(id) }
            }
            .onDisappear { handler?.modals.remove(id) }
    }
}

private struct ModalKeys: ViewModifier {
    @Environment(ActionHandler.self) private var handler: ActionHandler?

    func body(content: Content) -> some View {
        #if os(iOS)
            content.background {
                if let handler {
                    ModalKeyButtons(
                        modals: handler.modals, escape: handler.escapeBeforeModal, close: handler.closeBeforeModal)
                }
            }
        #else
            content
        #endif
    }
}

/// Hidden Esc and ⌘W buttons that close the topmost modal.
struct ModalKeyButtons: View {
    let modals: ModalStack
    /// What takes Esc before the modal does; true when it did.
    var escape: () -> Bool = { false }
    /// The same for ⌘W.
    var close: () -> Bool = { false }

    var body: some View {
        ZStack {
            Button("") { if !escape() { modals.closeTop() } }.keyboardShortcut(.escape, modifiers: [])
            Button("") { if !close() { modals.closeTop() } }.keyboardShortcut("w", modifiers: .command)
        }
        .opacity(0)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

/// Whether Settings is recording a shortcut: the app's shortcuts are suspended meanwhile, so a bound chord reaches
/// the recorder instead of running its action.
@MainActor
@Observable
public final class ShortcutRecording {
    public static let shared = ShortcutRecording()
    public internal(set) var isRecording = false
}

extension EnvironmentValues {
    /// The modal a view is inside (the floating panel's id), or nil for the window's own screen: `ActionHandler.isFront`
    /// tells whether that screen is in front.
    @Entry var inModal: UUID?
}

extension FocusedValues {
    /// The focused window's action handler, for the menus.
    @Entry var actionHandler: ActionHandler?
    /// The innermost keymap context keyboard focus is in; nil: only the window's.
    @Entry var keymapContext: KeymapContext?
}

extension Unfinished {
    /// What a restart does to it, for the question before one.
    var losses: String {
        var losses: [String] = []
        if working { losses.append("the agent's current work stops") }
        if needsInput { losses.append("its open question closes") }
        if queued > 0 {
            losses.append(queued == 1 ? "a queued message is dropped" : "\(queued) queued messages are dropped")
        }
        return losses.formatted(.list(type: .and).locale(Locale(identifier: "en_US")))
    }
}

extension View {
    /// Makes this view a keymap context: while keyboard focus is inside it, it's on the focus path.
    func keymapContext(_ context: KeymapContext) -> some View {
        focusedValue(\.keymapContext, context)
    }

    /// Runs `perform` with the request's new value each time a key asks for it (`request` changes), if the screen this
    /// view is in is in front then: the window's own box is still there under the floating panel. Only the request
    /// changing runs it: a modal opening or closing over the box doesn't.
    func onPromptRequest<Request: Equatable>(
        _ request: KeyPath<PromptRequests, Request>, perform: @escaping (Request) -> Void
    ) -> some View {
        modifier(PromptRequestHandler(request: request, perform: perform))
    }
}

private struct PromptRequestHandler<Request: Equatable>: ViewModifier {
    let request: KeyPath<PromptRequests, Request>
    let perform: (Request) -> Void
    @Environment(ActionHandler.self) private var actions
    @Environment(\.inModal) private var inModal

    func body(content: Content) -> some View {
        content.onChange(of: actions.promptRequests[keyPath: request]) { _, now in
            if actions.isFront(inModal) { perform(now) }
        }
    }
}
