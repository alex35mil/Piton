import Foundation

/// Where bindings apply. `app` is the window; the others are views inside it, active while keyboard focus is inside
/// them. They form a tree fixed here: a new context (a diff view, a picker) is a case under the one it lives in.
public enum KeymapContext: String, CaseIterable, Sendable, Hashable {
    case app
    case sessionList = "session_list"
    case conversation
    /// Any picker: a search over a list with its actions. The session picker (⌘T) is in it directly; the others have
    /// their own contexts inside it.
    case picker
    /// A prompt box with keyboard focus: a new session's, a failed first run's, a live session's (inside its
    /// conversation).
    case prompt
    /// Only while composing a session that doesn't exist yet. A failed first run already has a session.
    case newSessionPrompt = "new_session_prompt"
    /// A conversation with its find bar open, or with the words of a search's result marked: active wherever the focus is
    /// in it (`ActionHandler.path`).
    case find
    /// The find bar's field, while it has the focus.
    case findBar = "find_bar"
    /// The question a session asks, while it has the keys instead of the prompt box (`ActionHandler.answering`).
    case question
    /// The question's rows, while no text field in it is being typed in: keys that type run here.
    case questionRows = "question_rows"
    /// A message's diagram, open over the whole window. It, `explorer`, and `changes` are what the Inspector shows, one
    /// context for each kind: active while it shows, wherever keyboard focus is.
    case diagram
    /// A file of the session's checkout, or its diff, opened from the explorer over the whole window.
    case explorer
    /// The files a question would change, their whole diffs, open over the whole window.
    case changes
    /// The Review Panel, while it shows. Beside the conversation it's around it, so the conversation's and the prompt box's
    /// own keys win.
    case reviewPanel = "review_panel"
    /// The Review Panel, while the keys are its own: it's over the whole window, its mockup or its comments have the focus, or
    /// a comment is chosen or written.
    case focusedReviewPanel = "focused_review_panel"
    /// The search of every session (⇧⌘F), open over the whole window, with the conversation of the result it shows inside
    /// it: active while it shows, wherever keyboard focus is.
    case search
    /// The session picker (⌘T): chats, sessions, and drafts.
    case sessionPicker = "session_picker"
    /// The new-session flow's projects: its root, or Change Project over a step. Its rows are projects and folders.
    case projectPicker = "project_picker"
    /// The new-session flow's tracker step. Its rows are items, new or started (a worker is for them already).
    case trackerPicker = "tracker_picker"
    /// The new-session flow's existing workers.
    case workerPicker = "worker_picker"
    /// The command palette.
    case commandPalette = "command_palette"
    /// The session action picker (⌘K): what can be done to the session or chat in front.
    case sessionActionPicker = "session_action_picker"
    /// The floating panel, while it's the screen in front: inside it, the conversation and the box take their own keys
    /// too (the window puts it under them on the focus path).
    case floatingPanel = "floating_panel"

    public static func forPrompt(_ target: DraftTarget) -> KeymapContext {
        switch target {
        case .newSession: .newSessionPrompt
        case .session: .prompt
        }
    }

    public var parent: KeymapContext? {
        switch self {
        case .app: nil
        case .sessionList, .conversation, .picker, .diagram, .explorer, .changes, .reviewPanel, .search,
            .floatingPanel:
            .app
        // A live session's box is in its conversation; a new session's box has no conversation around it, and the
        // conversation's bindings apply to any box all the same.
        case .prompt: .conversation
        case .newSessionPrompt: .prompt
        case .find: .conversation
        case .findBar: .find
        case .question: .conversation
        case .questionRows: .question
        case .focusedReviewPanel: .reviewPanel
        case .sessionPicker, .projectPicker, .trackerPicker, .workerPicker, .commandPalette, .sessionActionPicker:
            .picker
        }
    }

    /// Where text typed or pasted goes while keyboard focus is in this context, for keys the keymap doesn't bind.
    public enum Typing: Sendable, Hashable {
        /// Whatever has the focus there takes it.
        case here
        /// The prompt box in front, which takes the focus with it when it hasn't got it: nothing else here is typed in.
        case prompt
        /// Nothing takes it.
        case nowhere
    }

    public var typing: Typing {
        switch self {
        // Nothing in the window has the focus, or something with no context of its own (a widget's text).
        case .app, .sessionList, .conversation, .find, .prompt, .newSessionPrompt, .floatingPanel: .prompt
        // A reason, a pattern.
        case .question: .here
        case .findBar, .search: .here
        // A mockup's fields, a comment's.
        case .reviewPanel, .focusedReviewPanel: .here
        case .picker, .sessionPicker, .projectPicker, .trackerPicker, .workerPicker, .commandPalette,
            .sessionActionPicker:
            .here
        // Its letters and digits are answers.
        case .questionRows: .nowhere
        // It covers the prompt box.
        case .diagram, .explorer, .changes: .nowhere
        }
    }

    /// The kinds its rows come in, when they differ: a key there can run each kind's own action.
    public var rowKinds: [PickerRowKind] { PickerRowKind.allCases.filter { $0.context == self } }

    /// From `app` down to this context.
    public var path: [KeymapContext] {
        var path = [self]
        while let parent = path.first?.parent { path.insert(parent, at: 0) }
        return path
    }

    /// Whether this context can hold a focused text field, which takes keys without ⌘, ⌃, or ⌥.
    public var acceptsText: Bool {
        switch self {
        // The window holds every field.
        case .app: true
        case .sessionList: false
        // The composer.
        case .conversation: true
        // Its search field has focus.
        case .picker, .sessionPicker, .projectPicker, .trackerPicker, .workerPicker, .commandPalette,
            .sessionActionPicker, .search, .find, .findBar:
            true
        // The box's text.
        case .prompt, .newSessionPrompt: true
        // Its text fields: a reason, a pattern.
        case .question: true
        case .questionRows: false
        // Nothing to type in.
        case .diagram, .explorer, .changes: false
        // A mockup's fields, a comment's.
        case .reviewPanel, .focusedReviewPanel: true
        // Its prompt box.
        case .floatingPanel: true
        }
    }

    /// Whether `self` is `other` or inside it.
    public func isWithin(_ other: KeymapContext) -> Bool { path.contains(other) }

    /// What a focused text field here would lose if `action` were bound to a sequence starting with `chord`, when
    /// that's refused: a key without ⌘, ⌃, or ⌥ that isn't a function key, ↩, or ⇥, where a field can have focus.
    /// Typing is never taken; a key that edits, moves (the caret, a picker's selection, folders, tabs), or dismisses
    /// may go to an action that gives it back when it can't run (↑ to edit a queued message, → to open a folder).
    public func refusal(_ chord: KeyChord, for action: AppAction) -> FieldUse? {
        guard !chord.hasCommandModifier, !chord.key.isFunctionKey, acceptsText,
            let use = chord.key.fieldUse
        else { return nil }
        switch use {
        case .types: return .types
        case .edits, .moves, .dismisses: return action.passesThroughWhenUnavailable ? nil : use
        }
    }

    public var title: String {
        switch self {
        case .app: "Everywhere"
        case .sessionList: "Session list"
        case .conversation: "Conversation"
        case .picker: "Pickers"
        case .prompt: "Prompt box"
        case .newSessionPrompt: "New session prompt"
        case .find: "Find"
        case .findBar: "Find bar"
        case .question: "Question"
        case .questionRows: "Question rows"
        case .diagram: "Diagram"
        case .explorer: "Explorer"
        case .changes: "Changes"
        case .reviewPanel: "Review Panel"
        case .focusedReviewPanel: "Focused Review Panel"
        case .search: "Search"
        case .sessionPicker: "Session picker"
        case .projectPicker: "Project picker"
        case .trackerPicker: "Tracker picker"
        case .workerPicker: "Worker picker"
        case .commandPalette: "Command palette"
        case .sessionActionPicker: "Session action picker"
        case .floatingPanel: "Floating panel"
        }
    }
}

/// What a focused text field does with a key that has no ⌘, ⌃, or ⌥: why a binding can't take it.
public enum FieldUse: Sendable, Hashable {
    /// Types a character (a letter, a digit, punctuation, Space).
    case types
    /// Edits the text (⌫, ⌦).
    case edits
    /// Moves the caret, a picker's selection, its folders, or its tabs (the arrows, Home, End, Page Up and Down).
    case moves
    /// Closes or cancels (Esc).
    case dismisses
}

/// A kind of row in a picker whose rows differ: a key there can run each kind's own action (↩ chooses a project
/// and opens a folder).
public enum PickerRowKind: String, CaseIterable, Sendable, Hashable {
    case project
    case folder
    /// A tracker item no worker is for yet.
    case new
    /// A tracker item a worker is for already.
    case started

    /// The picker its rows are in.
    public var context: KeymapContext {
        switch self {
        case .project, .folder: .projectPicker
        case .new, .started: .trackerPicker
        }
    }

    public var title: String {
        switch self {
        case .project: "Projects"
        case .folder: "Folders"
        case .new: "New items"
        case .started: "Started items"
        }
    }
}

/// How a picker runs an action: not at all (a window, prompt, conversation, diagram, or explorer action), one of its own
/// moves, or the selected row's (or the page menu's) entry for it.
public enum PickerUse: Sendable, Hashable {
    case none
    case move(PickerMove)
    case entry
}

/// What a picker does itself, whatever its rows.
public enum PickerMove: Sendable, Hashable {
    case showActions
    case showMenu
    case openFolder
    case closeFolder
    case selectFolder
    case nextTab
    case previousTab
}

/// Every action the apps run. Every decision about one is an exhaustive switch, so a new case needs a title, a
/// context, devices, and a handler before it compiles. Default keys live in `Keymap.defaults`, not here.
public enum AppAction: RawRepresentable, Sendable, Hashable, Identifiable {
    /// The projects, then an empty prompt in a new worker for the one chosen.
    case startSession
    /// The projects, then the tracker issues of the one chosen.
    case startSessionFromTracker
    /// An empty prompt in a new worker for the project on screen, without the projects.
    case startSessionInCurrentProject
    /// The tracker issues of the project on screen, without the projects.
    case startSessionFromTrackerInCurrentProject
    /// Renames the session in front: the floating panel's, else the window's.
    case renameSession
    /// Marks the session or chat in front unread (the floating panel's, else the selected one), to keep it for later, and
    /// closes it. No default key.
    case markSessionUnread
    /// Flags the session or chat in front (the floating panel's, else the selected one) to come back to, with a note; edits
    /// its flag when it has one.
    case flagSession
    /// Clears the flag of the session or chat in front. No default key: the × over the prompt box does it too.
    case clearSessionFlag
    /// Flag Session with one of the host's kinds of flags chosen, by its key (`SessionFlagKind.key`). One per kind, so it's in
    /// no fixed list (`builtIn`): `all(flags:)` has them.
    case flagSessionAs(String)
    /// Stops the live session or chat in front.
    case stopSession
    /// Restarts the live session or chat in front on its conversation, so its pi reads extensions, settings, and
    /// environment again. No default key.
    case restartSession
    /// Has the live session or chat in front summarize its conversation now, between runs. No default key.
    case compactContext
    /// The chat in front starts a new session now, the last exchanges carried over: an app's or a project's chat.
    case clearContext
    /// The essential memory of the chat in front, in its editor.
    case editChatMemory
    /// A chat in the floating panel, over what's open: the nearest one to what's selected.
    case openFloatingChat
    /// The Assistant over the window: Piton's own helper, from anywhere.
    case openAssistant
    /// The chat of the project on screen over the window, from anywhere in it (an Epic's worker included).
    case openProjectChat
    /// The chat of the Epic or parent Task holding what's on screen, over the window. No default key.
    case openWorkstreamChat
    /// Picks up rotated credentials: the host clears the chosen secrets from its credential proxy's cache and restarts
    /// the sessions that use them, once they're idle.
    case refreshCredentials
    /// The explorer over the window: the files of the shown session's checkout.
    case openFiles
    /// The explorer on the checkout's unstaged and staged changes.
    case openChanges
    case openCommandPalette
    /// The session picker: the chats, live sessions, and drafts, the unread ones first (`Store.switchable`). It switches
    /// the screen in front: the floating panel while it's open, else the window.
    case switchSession
    /// The search view over the window: the messages of every session and chat, running or not, in every project.
    case searchSessions
    /// The caret in the field over the session list, which narrows it.
    case filterSidebar
    /// The session list whole again.
    case clearSidebarFilter
    /// The find bar over the conversation in front, its text selected when it's open already.
    case findInSession
    /// The match after the current one, or before it, wrapping.
    case findNext
    case findPrevious
    /// Closes the find bar, or clears the marks of a search's result.
    case closeFind
    /// The session action picker: what can be done to the session or chat in front (the floating panel's, else the
    /// selected one), as its menu lists it.
    case showSessionActions
    case selectNextSession
    case selectPreviousSession
    /// The keyboard focus to the nearest area that way (`FocusMap`); it stays where it is when there's none.
    case focus(FocusDirection)
    /// The session list, up or down by `AppAction.scrollStep` of the conversation's lines, wherever focus is.
    case scrollSidebarUp
    case scrollSidebarDown
    /// A picker's selected row: every action, in a menu.
    case showPickerActions
    /// A picker's own menu: what it offers besides the rows (filters, other places), when it has one.
    case showPickerMenu
    /// In the new-session flow, the projects over the current step: another project, then on with that step.
    case changeProject
    /// The session picker's row: shows the session, or opens the draft, in the screen in front.
    case showSession
    /// The session picker's row, in the floating panel, over what's in the window.
    case openFloating
    /// A project row: this project, then on with what the trigger asked for (an empty prompt, its tracker issues, the
    /// step Change Project was opened over).
    case chooseProject
    /// A project row: an empty prompt in a new worker.
    case openPromptInNewWorker
    /// A project row: an empty prompt in the source checkout.
    case openPromptInSource
    /// A project row: its tracker step, to pick an issue.
    case pickTrackerIssue
    /// A project row: a prompt in one of its existing workers.
    case openPromptInExistingWorker
    /// A project row: adds it to the favorites, or removes it.
    case toggleFavorite
    /// A project row in the folder tree: selects the folder it's in.
    case selectParentFolder
    /// A folder row: opens or closes it.
    case toggleFolder
    /// A folder row: opens it.
    case openFolder
    /// A folder row: closes it.
    case closeFolder
    /// A project's or folder's path, copied.
    case copyAbsolutePath
    /// The same from the home folder (`~/…`).
    case copyHomeRelativePath
    /// Its folder's name, copied.
    case copyFolderName
    /// A new tracker item: its session, created at once from its prompt.
    case startItemSession
    /// A new tracker item: its prompt, opened to edit first.
    case editItemPrompt
    /// A started tracker item: its worker's latest session.
    case switchToItemSession
    /// A started tracker item: a new session in its worker.
    case openPromptInItemWorker
    /// A tracker item's page (its issue's, pull request's, Linear item's), in the browser.
    case openItemPage
    /// A tracker item's page link, copied.
    case copyItemLink
    /// A tracker item's GitHub Project board pane, in the browser.
    case openItemBoardPage
    /// A tracker item's board pane link, copied.
    case copyItemBoardLink
    /// The tracker step's menu: an empty prompt for the project.
    case openTrackerPromptInNewWorker
    /// The tracker step's next or previous tab (Priority, Recent), wrapping.
    case selectNextTab
    case selectPreviousTab
    /// The existing workers' row: a prompt in that worker.
    case openPromptInWorker
    /// The command palette's row: runs its action.
    case runCommand
    /// The session action picker's row: runs its action.
    case runSessionAction
    /// The search view's selected result, in its session, in the window.
    case openSearchResult
    /// The prompt box's model control, opened on its overview (each agent's model and level, the profiles).
    case openModels
    /// The prompt box's gates control, opened: a switch per workflow gate.
    case openGates
    /// The prompt box's model control, opened in Main's model list.
    case changeModel
    /// The prompt box's model control, opened in Main's thinking list.
    case changeThinking
    case changeCheckout
    case changeRuntime
    /// The prompt box's file picker for images.
    case attachImages
    /// The prompt box's images, by keyboard: the first one selected, to move over and delete.
    case selectImages
    /// The long pasted text closest to the prompt box's caret, in a dialog.
    case openPaste
    /// The prompt box over the whole window, for a long draft, or back in its place.
    case toggleFullWindowPrompt
    /// Sends the prompt box: a steer while the agent works, a message when it's idle.
    case sendOrSteer
    /// Sends the prompt box as a follow-up while the agent works (after its run), a message when it's idle.
    case sendOrFollowUp
    /// A line break in the prompt box. With the two above, what ends a text being written: a question's text fields take
    /// the same keys (`ActionHandler.textKey`).
    case insertNewline
    /// In an empty prompt box: opens the queued message closest to the box for editing.
    case editLastQueued
    /// While a queued message is open in the prompt box: leaves it as it was, and the box gets back what it had.
    case cancelEdit
    /// The conversation on screen, up or down by one line (`ConversationMove`).
    case scrollLineUp
    case scrollLineDown
    /// The conversation on screen, up or down by `AppAction.scrollStep` lines.
    case scrollLinesUp
    case scrollLinesDown
    /// The conversation on screen to its end, following it again.
    case scrollToBottom
    /// The first or last agent response of the latest turn to the top of the conversation on screen.
    case scrollToFirstResponse
    case scrollToLastResponse
    /// The lowest long message of the user's on screen: opens it and its code, or folds them when nothing is folded.
    case toggleMessage
    /// The text selected in the conversation, into its prompt box as a Markdown quote.
    case quoteSelection
    /// Stops what the agent of the conversation on screen is doing: its run, not its session (`stopSession`). What's in the
    /// prompt box stays there.
    case stopAgent
    /// The keys to the question the session asks, from its prompt box.
    case answerQuestion
    /// The next or previous row; between the lines of a text first.
    case selectNextQuestionRow
    case selectPreviousQuestionRow
    /// The next or previous row, out of a text too.
    case selectNextQuestionField
    case selectPreviousQuestionField
    /// Sends a form from any of its fields, one that opens a step included.
    case sendQuestion
    /// The answer that says no: Deny, Skip, Dismiss.
    case refuseQuestion
    /// Back a step.
    case goBackInQuestion
    /// The question's one switch (Sandbox or Host), from any row.
    case flipQuestionSwitch
    /// Unfolds the question's lists, or folds them.
    case toggleQuestionDetails
    /// What the question says, up or down.
    case scrollQuestionUp
    case scrollQuestionDown
    /// Sends a form, or chooses the selected answer; in a form with a field that opens a step, chooses the field.
    case chooseQuestionRow
    /// Ticks the selected box, flips its switch, or opens its list.
    case toggleQuestionRow
    /// Into the selected row's list, and back out of it; a switch's options.
    case stepIntoQuestionRow
    case stepOutOfQuestionRow
    /// The question's answers by number.
    case chooseQuestionRow1
    case chooseQuestionRow2
    case chooseQuestionRow3
    case chooseQuestionRow4
    case chooseQuestionRow5
    case chooseQuestionRow6
    case chooseQuestionRow7
    case chooseQuestionRow8
    case chooseQuestionRow9
    /// Back to the session from an open diagram.
    case closeDiagram
    /// The diagram's drawing or its source.
    case toggleDiagramView
    /// Copies the diagram's source.
    case copyDiagram
    /// Back to the session from an open file.
    case closeFile
    /// The file or its diff.
    case toggleFileView
    /// A diff's other layout: inline or side by side. Not on a phone, whose diffs are inline.
    case toggleDiffLayout
    /// `DiffFolding.step` more or fewer unchanged lines around a diff's changes.
    case showMoreContext
    case showLessContext
    /// The file or its diff, up or down by `AppAction.scrollStep` lines.
    case scrollFileUp
    case scrollFileDown
    /// Copies the file's text.
    case copyFile
    /// Back to the question from its open changes.
    case closeChanges
    /// The changes, up or down by `AppAction.scrollStep` lines.
    case scrollChangesUp
    case scrollChangesDown
    /// Copies the changes, marked as a diff's are.
    case copyChanges
    /// Inside the floating panel: what it shows, in the window instead.
    case openFloatingInWindow
    /// The Review Panel on the newest mockup of the session on screen, or closed.
    case toggleReviewPanel
    /// What the open Review Panel does.
    case reviewPanel(ReviewPanelAction)

    /// The lines `scrollLinesUp` and `scrollLinesDown` move, as pi.nvim's history scroll, and the sidebar's actions too.
    public static let scrollStep = 15

    /// Every action but the ones that flag with a kind of the host's, in the order Settings lists them.
    public static let builtIn: [AppAction] =
        [
            .startSession, .startSessionFromTracker, .startSessionInCurrentProject,
            .startSessionFromTrackerInCurrentProject, .renameSession, .markSessionUnread, .flagSession,
            .clearSessionFlag,
            .stopSession,
            .restartSession, .compactContext, .clearContext, .editChatMemory, .openFloatingChat, .openAssistant,
            .openProjectChat, .openWorkstreamChat, .refreshCredentials, .openFiles, .openChanges, .toggleReviewPanel,
            .openCommandPalette, .switchSession, .searchSessions, .filterSidebar, .clearSidebarFilter, .findInSession,
            .findNext, .findPrevious, .closeFind,
            .showSessionActions,
            .selectNextSession, .selectPreviousSession, .scrollSidebarUp, .scrollSidebarDown, .focus(.left),
            .focus(.right), .focus(.up), .focus(.down), .showPickerActions,
            .showPickerMenu, .changeProject, .showSession, .openFloating,
            .chooseProject, .openPromptInNewWorker, .openPromptInSource, .pickTrackerIssue, .openPromptInExistingWorker,
            .toggleFavorite, .selectParentFolder, .toggleFolder, .openFolder, .closeFolder, .copyAbsolutePath,
            .copyHomeRelativePath,
            .copyFolderName, .startItemSession, .editItemPrompt, .switchToItemSession, .openPromptInItemWorker,
            .openItemPage, .copyItemLink, .openItemBoardPage, .copyItemBoardLink, .openTrackerPromptInNewWorker,
            .selectNextTab, .selectPreviousTab, .openPromptInWorker, .runCommand, .runSessionAction,
            .openSearchResult, .openModels,
            .openGates, .changeModel, .changeThinking, .changeCheckout, .changeRuntime, .attachImages, .selectImages,
            .openPaste, .sendOrSteer, .sendOrFollowUp, .insertNewline, .toggleFullWindowPrompt, .editLastQueued,
            .cancelEdit,
            .scrollLineUp, .scrollLineDown,
            .scrollLinesUp, .scrollLinesDown, .scrollToBottom, .scrollToFirstResponse, .scrollToLastResponse,
            .toggleMessage, .quoteSelection, .stopAgent,
            .answerQuestion, .selectNextQuestionRow, .selectPreviousQuestionRow, .selectNextQuestionField,
            .selectPreviousQuestionField, .sendQuestion, .refuseQuestion, .goBackInQuestion, .flipQuestionSwitch,
            .toggleQuestionDetails,
            .scrollQuestionUp, .scrollQuestionDown, .chooseQuestionRow, .toggleQuestionRow, .stepIntoQuestionRow,
            .stepOutOfQuestionRow, .chooseQuestionRow1, .chooseQuestionRow2, .chooseQuestionRow3, .chooseQuestionRow4,
            .chooseQuestionRow5, .chooseQuestionRow6, .chooseQuestionRow7, .chooseQuestionRow8, .chooseQuestionRow9,
            .closeDiagram, .toggleDiagramView, .copyDiagram, .closeFile, .toggleFileView, .toggleDiffLayout,
            .showMoreContext, .showLessContext, .scrollFileUp, .scrollFileDown, .copyFile, .closeChanges,
            .scrollChangesUp, .scrollChangesDown, .copyChanges,
        ] + ReviewPanelAction.allCases.map(AppAction.reviewPanel) + [.openFloatingInWindow]

    /// Every action there is with these kinds of flags: each kind's follows Flag Session. `bound`: kinds that have a shortcut (`Keymap.boundFlags`), listed whether or not
    /// the host still has them, so the shortcut can be deleted.
    public static func all(flags: [SessionFlagKind], bound: [String] = []) -> [AppAction] {
        let offered = flags.map(\.key)
        let keys = offered + bound.filter { !offered.contains($0) }
        return builtIn.flatMap { $0 == .flagSession ? [$0] + keys.map(AppAction.flagSessionAs) : [$0] }
    }

    /// Its name in a binding and on the wire: `<context>.<verb>_<object>`, with the flag's key after it for a kind of
    /// flag's.
    public var rawValue: String {
        switch self {
        case .startSession: "app.start_session"
        case .startSessionFromTracker: "app.start_session_from_tracker"
        case .startSessionInCurrentProject: "app.start_session_in_current_project"
        case .startSessionFromTrackerInCurrentProject: "app.start_session_from_tracker_in_current_project"
        case .renameSession: "app.rename_session"
        case .markSessionUnread: "app.mark_session_unread"
        case .flagSession: "app.flag_session"
        case .clearSessionFlag: "app.clear_session_flag"
        case .stopSession: "app.stop_session"
        case .restartSession: "app.restart_session"
        case .compactContext: "app.compact_context"
        case .clearContext: "app.clear_context"
        case .editChatMemory: "app.edit_chat_memory"
        case .openFloatingChat: "app.open_floating_chat"
        case .openAssistant: "app.open_assistant"
        case .openProjectChat: "app.open_project_chat"
        case .openWorkstreamChat: "app.open_workstream_chat"
        case .refreshCredentials: "app.refresh_credentials"
        case .openFiles: "app.open_files"
        case .openChanges: "app.open_changes"
        case .openCommandPalette: "app.open_command_palette"
        case .switchSession: "app.switch_session"
        case .searchSessions: "app.search_sessions"
        case .filterSidebar: "app.filter_sidebar"
        case .clearSidebarFilter: "app.clear_sidebar_filter"
        case .findInSession: "app.find_in_session"
        case .findNext: "app.find_next"
        case .findPrevious: "app.find_previous"
        case .closeFind: "find.close"
        case .showSessionActions: "app.show_session_actions"
        case .selectNextSession: "app.select_next_session"
        case .selectPreviousSession: "app.select_previous_session"
        case .scrollSidebarUp: "app.scroll_sidebar_up"
        case .scrollSidebarDown: "app.scroll_sidebar_down"
        case .showPickerActions: "picker.show_actions"
        case .showPickerMenu: "picker.show_menu"
        case .changeProject: "picker.change_project"
        case .showSession: "session_picker.show_session"
        case .openFloating: "session_picker.open_floating"
        case .chooseProject: "project_picker.choose_project"
        case .openPromptInNewWorker: "project_picker.open_prompt_in_new_worker"
        case .openPromptInSource: "project_picker.open_prompt_in_source"
        case .pickTrackerIssue: "project_picker.pick_tracker_issue"
        case .openPromptInExistingWorker: "project_picker.open_prompt_in_existing_worker"
        case .toggleFavorite: "project_picker.toggle_favorite"
        case .selectParentFolder: "project_picker.select_parent_folder"
        case .toggleFolder: "project_picker.toggle_folder"
        case .openFolder: "project_picker.open_folder"
        case .closeFolder: "project_picker.close_folder"
        case .copyAbsolutePath: "project_picker.copy_absolute_path"
        case .copyHomeRelativePath: "project_picker.copy_home_relative_path"
        case .copyFolderName: "project_picker.copy_folder_name"
        case .startItemSession: "tracker_picker.start_item_session"
        case .editItemPrompt: "tracker_picker.edit_item_prompt"
        case .switchToItemSession: "tracker_picker.switch_to_item_session"
        case .openPromptInItemWorker: "tracker_picker.open_prompt_in_item_worker"
        case .openItemPage: "tracker_picker.open_item_page"
        case .copyItemLink: "tracker_picker.copy_item_link"
        case .openItemBoardPage: "tracker_picker.open_item_board_page"
        case .copyItemBoardLink: "tracker_picker.copy_item_board_link"
        case .openTrackerPromptInNewWorker: "tracker_picker.open_prompt_in_new_worker"
        case .selectNextTab: "tracker_picker.select_next_tab"
        case .selectPreviousTab: "tracker_picker.select_previous_tab"
        case .openPromptInWorker: "worker_picker.open_prompt"
        case .runCommand: "command_palette.run_command"
        case .runSessionAction: "session_action_picker.run_action"
        case .openSearchResult: "search.open_result"
        case .openModels: "prompt.open_models"
        case .openGates: "prompt.open_gates"
        case .changeModel: "prompt.change_model"
        case .changeThinking: "prompt.change_thinking"
        case .changeCheckout: "new_session_prompt.change_checkout"
        case .changeRuntime: "new_session_prompt.change_runtime"
        case .attachImages: "prompt.attach_images"
        case .selectImages: "prompt.select_images"
        case .openPaste: "prompt.open_paste"
        case .sendOrSteer: "prompt.send_or_steer"
        case .sendOrFollowUp: "prompt.send_or_follow_up"
        case .insertNewline: "prompt.insert_newline"
        case .toggleFullWindowPrompt: "prompt.toggle_full_window"
        case .editLastQueued: "prompt.edit_last_queued"
        case .cancelEdit: "prompt.cancel_edit"
        case .scrollLineUp: "conversation.scroll_line_up"
        case .scrollLineDown: "conversation.scroll_line_down"
        case .scrollLinesUp: "conversation.scroll_lines_up"
        case .scrollLinesDown: "conversation.scroll_lines_down"
        case .scrollToBottom: "conversation.scroll_to_bottom"
        case .scrollToFirstResponse: "conversation.scroll_to_first_response"
        case .scrollToLastResponse: "conversation.scroll_to_last_response"
        case .toggleMessage: "conversation.toggle_message"
        case .quoteSelection: "conversation.quote_selection"
        case .stopAgent: "conversation.stop_agent"
        case .answerQuestion: "conversation.answer_question"
        case .selectNextQuestionRow: "question.select_next_row"
        case .selectPreviousQuestionRow: "question.select_previous_row"
        case .selectNextQuestionField: "question.select_next_field"
        case .selectPreviousQuestionField: "question.select_previous_field"
        case .sendQuestion: "question.send"
        case .refuseQuestion: "question.refuse"
        case .goBackInQuestion: "question.go_back"
        case .flipQuestionSwitch: "question.flip_switch"
        case .toggleQuestionDetails: "question.toggle_details"
        case .scrollQuestionUp: "question.scroll_up"
        case .scrollQuestionDown: "question.scroll_down"
        case .chooseQuestionRow: "question_rows.choose"
        case .toggleQuestionRow: "question_rows.toggle"
        case .stepIntoQuestionRow: "question_rows.step_in"
        case .stepOutOfQuestionRow: "question_rows.step_out"
        case .chooseQuestionRow1: "question_rows.choose_1"
        case .chooseQuestionRow2: "question_rows.choose_2"
        case .chooseQuestionRow3: "question_rows.choose_3"
        case .chooseQuestionRow4: "question_rows.choose_4"
        case .chooseQuestionRow5: "question_rows.choose_5"
        case .chooseQuestionRow6: "question_rows.choose_6"
        case .chooseQuestionRow7: "question_rows.choose_7"
        case .chooseQuestionRow8: "question_rows.choose_8"
        case .chooseQuestionRow9: "question_rows.choose_9"
        case .closeDiagram: "diagram.close"
        case .toggleDiagramView: "diagram.toggle_view"
        case .copyDiagram: "diagram.copy"
        case .closeFile: "explorer.close"
        case .toggleFileView: "explorer.toggle_view"
        case .toggleDiffLayout: "explorer.toggle_diff_layout"
        case .showMoreContext: "explorer.show_more_context"
        case .showLessContext: "explorer.show_less_context"
        case .scrollFileUp: "explorer.scroll_lines_up"
        case .scrollFileDown: "explorer.scroll_lines_down"
        case .copyFile: "explorer.copy"
        case .closeChanges: "changes.close"
        case .scrollChangesUp: "changes.scroll_lines_up"
        case .scrollChangesDown: "changes.scroll_lines_down"
        case .copyChanges: "changes.copy"
        case .openFloatingInWindow: "floating_panel.open_in_window"
        case .toggleReviewPanel: "app.toggle_review_panel"
        case .focus(let direction): "app.focus_\(direction.rawValue)"
        case .reviewPanel(let action): "\(KeymapContext.reviewPanel.rawValue).\(action.rawValue)"
        case .flagSessionAs(let key): Self.flagPrefix + key
        }
    }

    public init?(rawValue: String) {
        if rawValue.hasPrefix(Self.flagPrefix), rawValue != Self.flagPrefix {
            self = .flagSessionAs(String(rawValue.dropFirst(Self.flagPrefix.count)))
        } else if let action = Self.byName[rawValue] {
            self = action
        } else {
            return nil
        }
    }

    private static let flagPrefix = "app.flag_session_as."
    private static let byName = Dictionary(uniqueKeysWithValues: builtIn.map { ($0.rawValue, $0) })

    public var id: Self { self }

    /// Its title, a kind of flag's by the kind's name; one that's gone, by its key.
    public func title(_ flags: [SessionFlagKind]) -> String {
        guard case .flagSessionAs(let key) = self, let kind = flags.first(where: { $0.key == key }) else {
            return title
        }
        return "Flag as \(kind.name)\u{2026}"
    }

    /// Its title where no kind of flag's action can be; elsewhere `title(_:)`.
    public var title: String {
        switch self {
        case .startSession: "New Session"
        case .startSessionFromTracker: "New Session from Tracker"
        case .startSessionInCurrentProject: "New Session in Current Project"
        case .startSessionFromTrackerInCurrentProject: "New Session from Tracker in Current Project"
        case .changeProject: "Change Project…"
        case .renameSession: "Rename Session"
        case .markSessionUnread: "Mark as Unread"
        case .flagSession: "Flag Session\u{2026}"
        case .clearSessionFlag: "Clear Flag"
        case .flagSessionAs(let key): "Flag as \(key)\u{2026}"
        case .stopSession: "Stop Session"
        case .restartSession: "Restart Session"
        case .compactContext: "Compact Context"
        case .clearContext: "Clear Context"
        case .editChatMemory: "Chat Memory…"
        case .openFloatingChat: "Floating Chat"
        case .openAssistant: "Assistant"
        case .openProjectChat: "Project's Chat"
        case .openWorkstreamChat: "Workstream Chat"
        case .openFloatingInWindow: "Open in Window"
        case .refreshCredentials: "Refresh Credentials…"
        case .openFiles: "Files"
        case .openChanges: "Changes"
        case .openCommandPalette: "Command Palette"
        case .switchSession: "Switch Session…"
        case .searchSessions: "Search Sessions…"
        case .filterSidebar: "Filter Sidebar"
        case .clearSidebarFilter: "Clear Sidebar Filter"
        case .findInSession: "Find in Session…"
        case .findNext: "Find Next"
        case .findPrevious: "Find Previous"
        case .closeFind: "Close Find"
        case .showSessionActions: "Session Actions…"
        case .selectNextSession: "Next Session"
        case .selectPreviousSession: "Previous Session"
        case .scrollSidebarUp: "Scroll Sidebar Up"
        case .scrollSidebarDown: "Scroll Sidebar Down"
        case .showPickerActions: "Show Actions"
        case .showPickerMenu: "Show Menu"
        case .showSession: "Show Session"
        case .openFloating: "Open Floating"
        case .chooseProject: "Choose Project"
        case .openPromptInNewWorker: "Empty Prompt in New Worker"
        case .openPromptInSource: "Empty Prompt in Source"
        case .pickTrackerIssue: "Pick Tracker Issue…"
        case .openPromptInExistingWorker: "Empty Prompt in Existing Worker…"
        case .toggleFavorite: "Toggle Favorite"
        case .selectParentFolder: "Select Parent Folder"
        case .toggleFolder: "Open or Close Folder"
        case .openFolder: "Open Folder"
        case .closeFolder: "Close Folder"
        case .copyAbsolutePath: "Copy Absolute Path"
        case .copyHomeRelativePath: "Copy Path from Home (~/…)"
        case .copyFolderName: "Copy Folder Name"
        case .startItemSession: "Start Session"
        case .editItemPrompt: "Edit Prompt"
        case .switchToItemSession: "Switch to Its Session"
        case .openPromptInItemWorker: "Empty Prompt in Its Worker"
        case .openItemPage: "Open Page"
        case .copyItemLink: "Copy Link"
        case .openItemBoardPage: "Open Project Board Page"
        case .copyItemBoardLink: "Copy Project Board Link"
        case .openTrackerPromptInNewWorker: "Empty Prompt in New Worker"
        case .selectNextTab: "Next Tab"
        case .selectPreviousTab: "Previous Tab"
        case .openPromptInWorker: "Empty Prompt Here"
        case .runCommand: "Run Command"
        case .runSessionAction: "Run Action"
        case .openSearchResult: "Open Result"
        case .openGates: "Gates…"
        case .openModels: "Models…"
        case .changeModel: "Change Model…"
        case .changeThinking: "Change Thinking Level…"
        case .changeCheckout: "Change Checkout…"
        case .changeRuntime: "Change Runtime…"
        case .attachImages: "Attach Images…"
        case .selectImages: "Select Images"
        case .openPaste: "Open Paste"
        case .sendOrSteer: "Send or Steer"
        case .sendOrFollowUp: "Send or Follow Up"
        case .insertNewline: "Insert New Line"
        case .toggleFullWindowPrompt: "Expand or Shrink Prompt"
        case .editLastQueued: "Edit Last Queued Message"
        case .cancelEdit: "Cancel Editing Queued Message"
        case .scrollLineUp: "Scroll Up One Line"
        case .scrollLineDown: "Scroll Down One Line"
        case .scrollLinesUp: "Scroll Up \(Self.scrollStep) Lines"
        case .scrollLinesDown: "Scroll Down \(Self.scrollStep) Lines"
        case .scrollToBottom: "Scroll to Bottom"
        case .scrollToFirstResponse: "Scroll to First Response"
        case .scrollToLastResponse: "Scroll to Last Response"
        case .toggleMessage: "Unfold or Fold Message"
        case .quoteSelection: "Quote in Prompt"
        case .stopAgent: "Stop Agent"
        case .answerQuestion: "Answer Question"
        case .selectNextQuestionRow: "Select Next Row"
        case .selectPreviousQuestionRow: "Select Previous Row"
        case .selectNextQuestionField: "Select Next Field"
        case .selectPreviousQuestionField: "Select Previous Field"
        case .sendQuestion: "Send Answer"
        case .refuseQuestion: "Deny or Skip"
        case .chooseQuestionRow: "Send or Choose"
        case .toggleQuestionRow: "Toggle or Open"
        case .stepIntoQuestionRow: "Open List"
        case .stepOutOfQuestionRow: "Leave List"
        case .goBackInQuestion: "Go Back"
        case .scrollQuestionUp: "Scroll Question Up"
        case .scrollQuestionDown: "Scroll Question Down"
        case .flipQuestionSwitch: "Flip Switch"
        case .toggleQuestionDetails: "Unfold or Fold Details"
        case .chooseQuestionRow1: "Choose Row 1"
        case .chooseQuestionRow2: "Choose Row 2"
        case .chooseQuestionRow3: "Choose Row 3"
        case .chooseQuestionRow4: "Choose Row 4"
        case .chooseQuestionRow5: "Choose Row 5"
        case .chooseQuestionRow6: "Choose Row 6"
        case .chooseQuestionRow7: "Choose Row 7"
        case .chooseQuestionRow8: "Choose Row 8"
        case .chooseQuestionRow9: "Choose Row 9"
        case .closeDiagram: "Close Diagram"
        case .toggleDiagramView: "Toggle Diagram and Source"
        case .copyDiagram: "Copy Diagram Source"
        case .closeFile: "Close File"
        case .toggleFileView: "Toggle File and Diff"
        case .toggleDiffLayout: "Toggle Diff Layout"
        case .showMoreContext: "Show More Context"
        case .showLessContext: "Show Less Context"
        case .scrollFileUp: "Scroll File Up \(Self.scrollStep) Lines"
        case .scrollFileDown: "Scroll File Down \(Self.scrollStep) Lines"
        case .copyFile: "Copy File"
        case .closeChanges: "Close Changes"
        case .scrollChangesUp: "Scroll Changes Up \(Self.scrollStep) Lines"
        case .scrollChangesDown: "Scroll Changes Down \(Self.scrollStep) Lines"
        case .copyChanges: "Copy Changes"
        case .toggleReviewPanel: "Review Panel"
        case .focus(let direction): direction.title
        case .reviewPanel(let action): action.title
        }
    }

    /// The context it runs in: its name's prefix (`app.…` the window). It can be bound there or in any context inside
    /// it, never outside; the daemon refuses a binding elsewhere.
    public var context: KeymapContext {
        let prefix = String(rawValue.prefix { $0 != "." })
        // Every name starts with its context: a test reads each one, and the keyboard fixture checks them against the
        // daemon's. A name that doesn't is a programming error, never a window action by default.
        guard let context = KeymapContext(rawValue: prefix) else {
            preconditionFailure("action \(rawValue) doesn't start with a context")
        }
        return context
    }

    /// Where it applies; elsewhere it isn't offered, bound, or shown.
    public var devices: Set<ClientDevice> {
        switch self {
        case .flagSession, .flagSessionAs, .clearSessionFlag, .startSession, .startSessionInCurrentProject,
            .startSessionFromTracker,
            .startSessionFromTrackerInCurrentProject,
            .changeProject,
            .renameSession, .markSessionUnread, .stopSession, .restartSession, .compactContext,
            .clearContext, .editChatMemory, .openFloatingChat,
            .openAssistant,
            .openProjectChat, .openWorkstreamChat, .openFloatingInWindow,
            .refreshCredentials,
            .openCommandPalette, .switchSession, .searchSessions, .filterSidebar, .clearSidebarFilter, .findInSession,
            .findNext, .findPrevious, .closeFind,
            .selectNextSession,
            .selectPreviousSession, .scrollSidebarUp, .scrollSidebarDown, .showPickerActions, .showPickerMenu,
            .showSession, .openFloating, .chooseProject,
            .openPromptInNewWorker,
            .openPromptInSource, .pickTrackerIssue, .openPromptInExistingWorker, .toggleFavorite,
            .selectParentFolder,
            .toggleFolder, .openFolder, .closeFolder, .copyAbsolutePath, .copyHomeRelativePath, .copyFolderName,
            .startItemSession, .editItemPrompt,
            .switchToItemSession, .openPromptInItemWorker, .openItemPage, .copyItemLink, .openItemBoardPage,
            .copyItemBoardLink, .openTrackerPromptInNewWorker, .selectNextTab, .selectPreviousTab, .openPromptInWorker,
            .runCommand,
            .openGates, .openModels, .changeModel, .changeThinking, .changeCheckout, .changeRuntime, .attachImages,
            .selectImages, .openPaste, .toggleFullWindowPrompt, .sendQuestion,
            .sendOrSteer, .sendOrFollowUp, .editLastQueued, .cancelEdit,
            .insertNewline, .answerQuestion, .selectNextQuestionRow, .selectPreviousQuestionRow,
            .selectNextQuestionField, .selectPreviousQuestionField, .refuseQuestion, .goBackInQuestion,
            .flipQuestionSwitch, .toggleQuestionDetails, .scrollQuestionUp, .scrollQuestionDown, .chooseQuestionRow,
            .toggleQuestionRow, .stepIntoQuestionRow, .stepOutOfQuestionRow, .chooseQuestionRow1, .chooseQuestionRow2,
            .chooseQuestionRow3,
            .chooseQuestionRow4, .chooseQuestionRow5, .chooseQuestionRow6, .chooseQuestionRow7, .chooseQuestionRow8,
            .chooseQuestionRow9, .closeChanges, .scrollChangesUp, .scrollChangesDown, .copyChanges,
            .scrollLineUp, .scrollLineDown, .scrollLinesUp, .scrollLinesDown, .scrollToBottom,
            .scrollToFirstResponse, .scrollToLastResponse, .toggleMessage, .closeDiagram, .toggleDiagramView,
            .copyDiagram, .closeFile,
            .toggleFileView, .showMoreContext, .showLessContext, .copyFile,
            .openFiles, .openChanges, .scrollFileUp, .scrollFileDown, .showSessionActions, .runSessionAction,
            .openSearchResult, .toggleReviewPanel, .quoteSelection, .stopAgent:
            Set(ClientDevice.allCases)
        // The iPhone shows one at a time.
        case .toggleDiffLayout, .focus: [.mac, .ipad]
        case .reviewPanel(let action): action.devices
        }
    }

    /// The kinds of row it acts on, in a picker whose rows come in kinds; empty for every other action (a page's own,
    /// or one outside such a picker), which a binding applies to whatever row is selected.
    public var rowKinds: [PickerRowKind] {
        switch self {
        case .chooseProject, .openPromptInNewWorker, .openPromptInSource, .pickTrackerIssue,
            .openPromptInExistingWorker,
            .toggleFavorite, .selectParentFolder:
            [.project]
        case .toggleFolder, .openFolder, .closeFolder: [.folder]
        case .copyAbsolutePath, .copyHomeRelativePath, .copyFolderName: [.project, .folder]
        case .startItemSession, .editItemPrompt: [.new]
        case .switchToItemSession, .openPromptInItemWorker: [.started]
        case .openItemPage, .copyItemLink, .openItemBoardPage, .copyItemBoardLink: [.new, .started]
        case .flagSession, .flagSessionAs, .clearSessionFlag, .startSession, .startSessionInCurrentProject,
            .startSessionFromTracker,
            .startSessionFromTrackerInCurrentProject,
            .changeProject,
            .renameSession, .markSessionUnread, .stopSession, .restartSession, .compactContext,
            .clearContext, .editChatMemory, .openFloatingChat,
            .openAssistant,
            .openProjectChat, .openWorkstreamChat, .openFloatingInWindow,
            .refreshCredentials,
            .openCommandPalette, .switchSession, .searchSessions, .filterSidebar, .clearSidebarFilter, .findInSession,
            .findNext, .findPrevious, .closeFind,
            .selectNextSession,
            .selectPreviousSession, .scrollSidebarUp, .scrollSidebarDown, .showPickerActions, .showPickerMenu,
            .showSession, .openFloating, .openTrackerPromptInNewWorker,
            .selectNextTab,
            .selectPreviousTab, .openPromptInWorker, .runCommand, .openGates, .openModels, .changeModel,
            .changeThinking,
            .changeCheckout, .changeRuntime, .attachImages,
            .selectImages, .openPaste, .toggleFullWindowPrompt, .sendQuestion,
            .insertNewline, .answerQuestion, .selectNextQuestionRow, .selectPreviousQuestionRow,
            .selectNextQuestionField, .selectPreviousQuestionField, .refuseQuestion, .goBackInQuestion,
            .flipQuestionSwitch, .toggleQuestionDetails, .scrollQuestionUp, .scrollQuestionDown, .chooseQuestionRow,
            .toggleQuestionRow, .stepIntoQuestionRow, .stepOutOfQuestionRow, .chooseQuestionRow1, .chooseQuestionRow2,
            .chooseQuestionRow3,
            .chooseQuestionRow4, .chooseQuestionRow5, .chooseQuestionRow6, .chooseQuestionRow7, .chooseQuestionRow8,
            .chooseQuestionRow9, .closeChanges, .scrollChangesUp, .scrollChangesDown, .copyChanges,
            .sendOrSteer, .sendOrFollowUp, .editLastQueued, .cancelEdit, .scrollLineUp, .scrollLineDown, .scrollLinesUp,
            .scrollLinesDown, .scrollToBottom, .scrollToFirstResponse, .scrollToLastResponse, .toggleMessage,
            .closeDiagram,
            .toggleDiagramView, .copyDiagram, .closeFile,
            .toggleFileView, .showMoreContext, .showLessContext, .copyFile, .openFiles, .openChanges, .toggleDiffLayout,
            .scrollFileUp, .scrollFileDown, .showSessionActions, .runSessionAction,
            .openSearchResult, .toggleReviewPanel, .quoteSelection, .stopAgent, .focus, .reviewPanel:
            []
        }
    }

    /// How a picker runs it.
    public var pickerUse: PickerUse {
        switch self {
        case .showPickerActions: .move(.showActions)
        case .showPickerMenu: .move(.showMenu)
        case .openFolder: .move(.openFolder)
        case .closeFolder: .move(.closeFolder)
        case .selectParentFolder: .move(.selectFolder)
        case .selectNextTab: .move(.nextTab)
        case .selectPreviousTab: .move(.previousTab)
        case .changeProject, .showSession, .openFloating, .chooseProject, .openPromptInNewWorker, .openPromptInSource,
            .pickTrackerIssue,
            .openPromptInExistingWorker, .toggleFavorite, .toggleFolder, .copyAbsolutePath,
            .copyHomeRelativePath,
            .copyFolderName, .startItemSession,
            .editItemPrompt, .switchToItemSession, .openPromptInItemWorker, .openItemPage, .copyItemLink,
            .openItemBoardPage, .copyItemBoardLink, .openTrackerPromptInNewWorker, .openPromptInWorker, .runCommand,
            .runSessionAction:
            .entry
        case .flagSession, .flagSessionAs, .clearSessionFlag, .startSession, .startSessionInCurrentProject,
            .startSessionFromTracker,
            .startSessionFromTrackerInCurrentProject,
            .renameSession,
            .markSessionUnread, .stopSession, .restartSession, .compactContext, .clearContext, .editChatMemory,
            .openFloatingChat, .openAssistant,
            .openProjectChat,
            .openWorkstreamChat, .openFloatingInWindow, .refreshCredentials,
            .openCommandPalette,
            .switchSession, .searchSessions, .filterSidebar, .clearSidebarFilter, .findInSession, .findNext,
            .findPrevious, .closeFind,
            .selectNextSession, .selectPreviousSession, .scrollSidebarUp, .scrollSidebarDown,
            .openGates, .openModels, .changeModel, .changeThinking, .changeCheckout, .changeRuntime, .attachImages,
            .selectImages, .openPaste, .toggleFullWindowPrompt, .sendQuestion,
            .insertNewline, .answerQuestion, .selectNextQuestionRow, .selectPreviousQuestionRow,
            .selectNextQuestionField, .selectPreviousQuestionField, .refuseQuestion, .goBackInQuestion,
            .flipQuestionSwitch, .toggleQuestionDetails, .scrollQuestionUp, .scrollQuestionDown, .chooseQuestionRow,
            .toggleQuestionRow, .stepIntoQuestionRow, .stepOutOfQuestionRow, .chooseQuestionRow1, .chooseQuestionRow2,
            .chooseQuestionRow3,
            .chooseQuestionRow4, .chooseQuestionRow5, .chooseQuestionRow6, .chooseQuestionRow7, .chooseQuestionRow8,
            .chooseQuestionRow9, .closeChanges, .scrollChangesUp, .scrollChangesDown, .copyChanges,
            .sendOrSteer,
            .sendOrFollowUp, .editLastQueued, .cancelEdit,
            .scrollLineUp, .scrollLineDown, .scrollLinesUp, .scrollLinesDown, .scrollToBottom,
            .scrollToFirstResponse, .scrollToLastResponse, .toggleMessage, .closeDiagram, .toggleDiagramView,
            .copyDiagram, .closeFile,
            .toggleFileView, .showMoreContext, .showLessContext, .copyFile,
            .openFiles, .openChanges, .toggleDiffLayout, .scrollFileUp, .scrollFileDown, .showSessionActions,
            .openSearchResult, .toggleReviewPanel, .quoteSelection, .stopAgent, .focus, .reviewPanel:
            .none
        }
    }

    /// Whether its key goes on to the focused view when it can't run, instead of being taken: an action bound to a key
    /// the view has its own meaning for (↑ moves the caret in a box with text; Esc ends an input method's composition, and
    /// on iOS hides the keyboard; → and ← move a picker field's caret while a query is typed; ⇥ in a box whose session asks
    /// nothing; ↑ and ↓ between a question's text's lines).
    public var passesThroughWhenUnavailable: Bool {
        switch self {
        case .editLastQueued, .cancelEdit, .openFolder, .closeFolder, .selectParentFolder, .selectNextTab,
            .selectPreviousTab, .answerQuestion, .selectNextQuestionRow, .selectPreviousQuestionRow, .goBackInQuestion,
            .scrollQuestionUp, .scrollQuestionDown, .closeFind,
            // Only where there are no areas (the Inspector): with none that way, the key is still taken.
            .focus:
            true
        case .flagSession, .flagSessionAs, .clearSessionFlag, .startSession, .startSessionInCurrentProject,
            .startSessionFromTracker,
            .startSessionFromTrackerInCurrentProject,
            .changeProject,
            .renameSession, .markSessionUnread, .stopSession, .restartSession, .compactContext,
            .clearContext, .editChatMemory, .openFloatingChat,
            .openAssistant,
            .openProjectChat, .openWorkstreamChat, .openFloatingInWindow,
            .refreshCredentials,
            .openCommandPalette, .switchSession, .searchSessions, .filterSidebar, .clearSidebarFilter, .findInSession,
            .findNext, .findPrevious,
            .selectNextSession,
            .selectPreviousSession, .scrollSidebarUp, .scrollSidebarDown, .showPickerActions, .showPickerMenu,
            .showSession, .openFloating, .chooseProject,
            .openPromptInNewWorker,
            .openPromptInSource, .pickTrackerIssue, .openPromptInExistingWorker, .toggleFavorite,
            .toggleFolder, .copyAbsolutePath,
            .copyHomeRelativePath, .copyFolderName, .startItemSession, .editItemPrompt, .switchToItemSession,
            .openPromptInItemWorker,
            .openItemPage, .copyItemLink, .openItemBoardPage, .copyItemBoardLink, .openTrackerPromptInNewWorker,
            .openPromptInWorker, .runCommand, .openGates, .openModels, .changeModel, .changeThinking, .changeCheckout,
            .insertNewline, .selectNextQuestionField, .selectPreviousQuestionField, .refuseQuestion,
            .flipQuestionSwitch, .chooseQuestionRow, .toggleQuestionRow, .stepIntoQuestionRow, .stepOutOfQuestionRow,
            .toggleQuestionDetails, .chooseQuestionRow1, .chooseQuestionRow2, .chooseQuestionRow3, .chooseQuestionRow4,
            .chooseQuestionRow5, .chooseQuestionRow6, .chooseQuestionRow7, .chooseQuestionRow8, .chooseQuestionRow9,
            .changeRuntime, .attachImages, .selectImages, .openPaste, .toggleFullWindowPrompt, .sendQuestion,
            .sendOrSteer,
            .sendOrFollowUp, .scrollLineUp, .scrollLineDown, .scrollLinesUp, .scrollLinesDown, .scrollToBottom,
            .scrollToFirstResponse, .scrollToLastResponse, .toggleMessage, .closeDiagram, .toggleDiagramView,
            .copyDiagram, .closeFile,
            .toggleFileView, .showMoreContext, .showLessContext, .copyFile,
            .openFiles, .openChanges, .toggleDiffLayout, .scrollFileUp, .scrollFileDown, .showSessionActions,
            .runSessionAction, .closeChanges, .scrollChangesUp, .scrollChangesDown, .copyChanges,
            .openSearchResult, .toggleReviewPanel, .quoteSelection, .stopAgent:
            false
        // Beside the conversation, Esc is whatever has the focus's.
        case .reviewPanel(let action): action == .close
        }
    }

    /// Whether a key held down runs it again and again, as scrolling does. Stopping the agent takes a press of its own: the key
    /// may be held since it answered a question, and a run that starts under it would end at once.
    public var runsWhileHeld: Bool {
        switch self {
        case .stopAgent: false
        case .filterSidebar, .clearSidebarFilter, .reviewPanel, .startSession, .startSessionFromTracker,
            .startSessionInCurrentProject,
            .startSessionFromTrackerInCurrentProject, .renameSession, .markSessionUnread, .flagSession,
            .clearSessionFlag, .stopSession, .restartSession, .compactContext, .clearContext, .editChatMemory,
            .openFloatingChat, .openAssistant, .openProjectChat, .openWorkstreamChat, .refreshCredentials,
            .openFiles, .openChanges, .openCommandPalette, .switchSession, .searchSessions, .findInSession,
            .findNext, .findPrevious, .closeFind, .showSessionActions, .selectNextSession, .selectPreviousSession,
            .scrollSidebarUp, .scrollSidebarDown, .showPickerActions, .showPickerMenu, .changeProject, .showSession,
            .openFloating, .chooseProject, .openPromptInNewWorker, .openPromptInSource, .pickTrackerIssue,
            .openPromptInExistingWorker, .toggleFavorite, .selectParentFolder, .toggleFolder, .openFolder,
            .closeFolder, .copyAbsolutePath, .copyHomeRelativePath, .copyFolderName, .startItemSession,
            .editItemPrompt, .switchToItemSession, .openPromptInItemWorker, .openItemPage, .copyItemLink,
            .openItemBoardPage, .copyItemBoardLink, .openTrackerPromptInNewWorker, .selectNextTab,
            .selectPreviousTab, .openPromptInWorker, .runCommand, .runSessionAction, .openSearchResult, .openModels,
            .openGates, .changeModel, .changeThinking, .changeCheckout, .changeRuntime, .attachImages, .selectImages,
            .openPaste, .sendOrSteer, .sendOrFollowUp, .insertNewline, .toggleFullWindowPrompt, .editLastQueued,
            .cancelEdit, .scrollLineUp, .scrollLineDown, .scrollLinesUp, .scrollLinesDown, .scrollToBottom,
            .scrollToFirstResponse, .scrollToLastResponse, .toggleMessage, .quoteSelection, .answerQuestion,
            .selectNextQuestionRow, .selectPreviousQuestionRow, .selectNextQuestionField,
            .selectPreviousQuestionField, .sendQuestion, .refuseQuestion, .goBackInQuestion, .flipQuestionSwitch,
            .toggleQuestionDetails, .scrollQuestionUp, .scrollQuestionDown, .chooseQuestionRow, .toggleQuestionRow,
            .stepIntoQuestionRow, .stepOutOfQuestionRow, .chooseQuestionRow1, .chooseQuestionRow2,
            .chooseQuestionRow3, .chooseQuestionRow4, .chooseQuestionRow5, .chooseQuestionRow6, .chooseQuestionRow7,
            .chooseQuestionRow8, .chooseQuestionRow9, .closeDiagram, .toggleDiagramView, .copyDiagram, .closeFile,
            .toggleFileView, .toggleDiffLayout, .showMoreContext, .showLessContext, .scrollFileUp, .scrollFileDown,
            .copyFile, .closeChanges, .scrollChangesUp, .scrollChangesDown, .copyChanges, .openFloatingInWindow,
            .toggleReviewPanel, .focus, .flagSessionAs:
            true
        }
    }

    /// The actions that can run with `path` as the focus path, on `device`, with these kinds of flags, in list order.
    public static func available(
        on path: [KeymapContext], device: ClientDevice, flags: [SessionFlagKind] = []
    ) -> [AppAction] {
        all(flags: flags).filter { $0.devices.contains(device) && path.contains($0.context) }
    }
}

/// What the keys do in the open Review Panel, named as after `review_panel.` in a binding.
public enum ReviewPanelAction: String, CaseIterable, Sendable, Hashable {
    /// While it covers the window: back beside the conversation where it fits, else closed.
    case close
    case toggleFullWindow = "toggle_full_window"
    /// The keyboard focus into the mockup, or back out.
    case toggleFocus = "toggle_focus"
    case selectNextVariant = "select_next_variant"
    case selectPreviousVariant = "select_previous_variant"
    case selectNewerRevision = "select_newer_revision"
    case selectOlderRevision = "select_older_revision"
    case selectNextMockup = "select_next_mockup"
    case selectPreviousMockup = "select_previous_mockup"
    case showPanelSize = "show_panel_size"
    case showWideSize = "show_wide_size"
    case showTabletSize = "show_tablet_size"
    case showMobileSize = "show_mobile_size"
    /// Comment mode: the next click or ↩ chooses a part of the mockup to write about.
    case comment
    /// Every draft on the shown mockup, to the agent.
    case sendComments = "send_comments"
    case selectNextComment = "select_next_comment"
    case selectPreviousComment = "select_previous_comment"
    /// Folds the list of comments, or unfolds it.
    case toggleComments = "toggle_comments"
    /// The shown variant, where the agent waits for one to be picked.
    case pickVariant = "pick_variant"
    case skipPick = "skip_pick"
    /// Its width beside the conversation, by `PreviewPanelSplit.step`.
    case widen
    case narrow

    var title: String {
        switch self {
        case .close: "Leave Whole Window"
        case .toggleFullWindow: "Toggle Whole Window"
        case .toggleFocus: "Focus Mockup"
        case .selectNextVariant: "Next Variant"
        case .selectPreviousVariant: "Previous Variant"
        case .selectNewerRevision: "Newer Revision"
        case .selectOlderRevision: "Older Revision"
        case .selectNextMockup: "Next Mockup"
        case .selectPreviousMockup: "Previous Mockup"
        case .showPanelSize: "Panel Size"
        case .showWideSize: "Wide Screen Size"
        case .showTabletSize: "Tablet Size"
        case .showMobileSize: "Mobile Size"
        case .comment: "Comment on Mockup"
        case .sendComments: "Send Comments"
        case .selectNextComment: "Next Comment"
        case .selectPreviousComment: "Previous Comment"
        case .toggleComments: "Toggle Comments"
        case .pickVariant: "Pick Shown Variant"
        case .skipPick: "Skip Pick"
        case .widen: "Widen Review Panel"
        case .narrow: "Narrow Review Panel"
        }
    }

    /// The iPhone's always takes the whole screen.
    var devices: Set<ClientDevice> {
        switch self {
        case .close, .toggleFocus, .selectNextVariant, .selectPreviousVariant, .selectNewerRevision,
            .selectOlderRevision, .selectNextMockup, .selectPreviousMockup, .showPanelSize, .showWideSize,
            .showTabletSize, .showMobileSize, .comment, .sendComments, .selectNextComment, .selectPreviousComment,
            .toggleComments, .pickVariant, .skipPick:
            Set(ClientDevice.allCases)
        case .toggleFullWindow, .widen, .narrow: [.mac, .ipad]
        }
    }
}

/// Who owns a chord on a device before any binding does.
public enum ChordOwner: Sendable, Hashable {
    /// The system keeps it from the app on iPhone and iPad (⌘Space, ⌘Tab, text editing's): a binding would never run.
    /// Never on the Mac: a shortcut macOS or another app holds never reaches the recorder, and one that reaches it is
    /// free, whatever macOS's defaults are.
    case system
    /// A standard command the app's menus or text editing give it (⌘M Minimize, ⌘C Copy). On the Mac the
    /// app's key handler sees every key first, so a binding takes the key over; without one, the command has it again.
    case standard(String)
}

extension ClientDevice {
    /// Who owns `chord` on this device before the keymap: the system, a standard command, or nobody (nil).
    public func owner(of chord: KeyChord) -> ChordOwner? {
        let tables = ChordTables.shared
        switch self {
        case .mac:
            return (tables.macMenus[chord] ?? tables.editing[chord]).map(ChordOwner.standard)
        case .iphone, .ipad:
            // The window registers its shortcuts with the system, which keeps text editing's: they stay the system's
            // until a device shows a binding can take them.
            return tables.mobileSystem.contains(chord) || tables.editing[chord] != nil ? .system : nil
        }
    }
}

/// The chords `ClientDevice.owner(of:)` knows, built once: resolution asks about every binding on every path.
private struct ChordTables: Sendable {
    static let shared = ChordTables()

    let editing: [KeyChord: String]
    let macMenus: [KeyChord: String]
    let mobileSystem: Set<KeyChord>

    private init() {
        let cmd: Set<Modifier> = [.command]
        let shiftCmd: Set<Modifier> = [.shift, .command]
        editing = [
            KeyChord(.z, cmd): "Undo", KeyChord(.z, shiftCmd): "Redo", KeyChord(.x, cmd): "Cut",
            KeyChord(.c, cmd): "Copy", KeyChord(.v, cmd): "Paste", KeyChord(.a, cmd): "Select All",
        ]
        macMenus = [
            KeyChord(.q, cmd): "Quit", KeyChord(.h, cmd): "Hide", KeyChord(.h, [.option, .command]): "Hide Others",
            KeyChord(.comma, cmd): "Settings", KeyChord(.w, cmd): "Close", KeyChord(.m, cmd): "Minimize",
            KeyChord(.f, [.control, .command]): "Full Screen",
        ]
        mobileSystem = [
            KeyChord(.h, cmd), KeyChord(.space, cmd), KeyChord(.tab, cmd), KeyChord(.digit3, shiftCmd),
            KeyChord(.digit4, shiftCmd),
        ]
    }
}
