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
    /// The find bar over a conversation, while its field has the focus.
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
    /// The search picker (⇧⌘F): the messages of every session.
    case searchPicker = "search_picker"
    /// The floating chat, while it's the screen in front: inside it, the conversation and the box take their own keys
    /// too (the window puts it under them on the focus path).
    case floatingChat = "floating_chat"

    public static func forPrompt(_ target: DraftTarget) -> KeymapContext {
        switch target {
        case .newSession: .newSessionPrompt
        case .session: .prompt
        }
    }

    public var parent: KeymapContext? {
        switch self {
        case .app: nil
        case .sessionList, .conversation, .picker, .diagram, .explorer, .changes, .floatingChat: .app
        // A live session's box is in its conversation; a new session's box has no conversation around it, and the
        // conversation's bindings apply to any box all the same.
        case .prompt: .conversation
        case .newSessionPrompt: .prompt
        case .findBar: .conversation
        case .question: .conversation
        case .questionRows: .question
        case .sessionPicker, .projectPicker, .trackerPicker, .workerPicker, .commandPalette, .sessionActionPicker,
            .searchPicker:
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
        case .app, .sessionList, .conversation, .prompt, .newSessionPrompt, .floatingChat: .prompt
        // A reason, a pattern.
        case .question: .here
        case .findBar: .here
        case .picker, .sessionPicker, .projectPicker, .trackerPicker, .workerPicker, .commandPalette,
            .sessionActionPicker, .searchPicker:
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
            .sessionActionPicker, .searchPicker, .findBar:
            true
        // The box's text.
        case .prompt, .newSessionPrompt: true
        // Its text fields: a reason, a pattern.
        case .question: true
        case .questionRows: false
        // Nothing to type in.
        case .diagram, .explorer, .changes: false
        // Its prompt box.
        case .floatingChat: true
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
        case .findBar: "Find bar"
        case .question: "Question"
        case .questionRows: "Question rows"
        case .diagram: "Diagram"
        case .explorer: "Explorer"
        case .changes: "Changes"
        case .sessionPicker: "Session picker"
        case .projectPicker: "Project picker"
        case .trackerPicker: "Tracker picker"
        case .workerPicker: "Worker picker"
        case .commandPalette: "Command palette"
        case .sessionActionPicker: "Session action picker"
        case .searchPicker: "Search picker"
        case .floatingChat: "Floating chat"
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
public enum AppAction: String, CaseIterable, Sendable, Hashable, Identifiable {
    /// The projects, then an empty prompt in a new worker for the one chosen.
    case startSession = "app.start_session"
    /// The projects, then the tracker issues of the one chosen.
    case startSessionFromTracker = "app.start_session_from_tracker"
    /// An empty prompt in a new worker for the project on screen, without the projects.
    case startSessionInCurrentProject = "app.start_session_in_current_project"
    /// The tracker issues of the project on screen, without the projects.
    case startSessionFromTrackerInCurrentProject = "app.start_session_from_tracker_in_current_project"
    /// Renames the active session.
    case renameSession = "app.rename_session"
    /// Marks the session or chat in front unread (the floating chat's, else the selected one), to keep it for later, and
    /// closes it. No default key.
    case markSessionUnread = "app.mark_session_unread"
    /// Stops the active session: the one selected and shown.
    case stopSession = "app.stop_session"
    /// Restarts the live session or chat in front on its conversation, so its pi reads extensions, settings, and
    /// environment again. No default key.
    case restartSession = "app.restart_session"
    /// Has the live session or chat in front summarize its conversation now, between runs. No default key.
    case compactContext = "app.compact_context"
    /// The selected chat starts a new session now, the last exchanges carried over: an app's or a project's chat.
    case clearContext = "app.clear_context"
    /// The selected chat's essential memory, in its editor.
    case editChatMemory = "app.edit_chat_memory"
    /// A chat over what's open, without leaving it: the chat for what's selected, switchable to any other.
    case openFloatingChat = "app.open_floating_chat"
    /// The Assistant over the window: Piton's own helper, from anywhere.
    case openAssistant = "app.open_assistant"
    /// The chat of the project on screen over the window, from anywhere in it (an Epic's worker included).
    case openProjectChat = "app.open_project_chat"
    /// The chat of the Epic or parent Task holding what's on screen, over the window. No default key.
    case openWorkstreamChat = "app.open_workstream_chat"
    /// Picks up rotated credentials: the host clears the chosen secrets from its credential proxy's cache and restarts
    /// the sessions that use them, once they're idle.
    case refreshCredentials = "app.refresh_credentials"
    /// The explorer over the window: the files of the shown session's checkout.
    case openFiles = "app.open_files"
    /// The explorer on the checkout's unstaged and staged changes.
    case openChanges = "app.open_changes"
    case openCommandPalette = "app.open_command_palette"
    /// The session picker: the chats, live sessions, and drafts, the unread ones first (`Store.switchable`).
    case switchSession = "app.switch_session"
    /// The search picker: the messages of every session and chat, running or not, in every project.
    case searchSessions = "app.search_sessions"
    /// The find bar over the conversation in front, its text selected when it's open already.
    case findInSession = "app.find_in_session"
    /// The match after the current one, or before it, wrapping.
    case findNext = "app.find_next"
    case findPrevious = "app.find_previous"
    /// Closes the find bar.
    case closeFind = "find_bar.close"
    /// The session action picker: what can be done to the session or chat in front (the floating chat's, else the
    /// selected one), as its menu lists it.
    case showSessionActions = "app.show_session_actions"
    case selectNextSession = "app.select_next_session"
    case selectPreviousSession = "app.select_previous_session"
    /// The session list, up or down by `AppAction.scrollStep` of the conversation's lines, wherever focus is.
    case scrollSidebarUp = "app.scroll_sidebar_up"
    case scrollSidebarDown = "app.scroll_sidebar_down"
    /// A picker's selected row: every action, in a menu.
    case showPickerActions = "picker.show_actions"
    /// A picker's own menu: what it offers besides the rows (filters, other places), when it has one.
    case showPickerMenu = "picker.show_menu"
    /// In the new-session flow, the projects over the current step: another project, then on with that step.
    case changeProject = "picker.change_project"
    /// The session picker's row: shows the session, or opens the draft.
    case showSession = "session_picker.show_session"
    /// A project row: this project, then on with what the trigger asked for (an empty prompt, its tracker issues, the
    /// step Change Project was opened over).
    case chooseProject = "project_picker.choose_project"
    /// A project row: an empty prompt in a new worker.
    case openPromptInNewWorker = "project_picker.open_prompt_in_new_worker"
    /// A project row: an empty prompt in the source checkout.
    case openPromptInSource = "project_picker.open_prompt_in_source"
    /// A project row: its tracker step, to pick an issue.
    case pickTrackerIssue = "project_picker.pick_tracker_issue"
    /// A project row: a prompt in one of its existing workers.
    case openPromptInExistingWorker = "project_picker.open_prompt_in_existing_worker"
    /// A project row: adds it to the favorites, or removes it.
    case toggleFavorite = "project_picker.toggle_favorite"
    /// A project row in the folder tree: selects the folder it's in.
    case selectParentFolder = "project_picker.select_parent_folder"
    /// A folder row: opens or closes it.
    case toggleFolder = "project_picker.toggle_folder"
    /// A folder row: opens it.
    case openFolder = "project_picker.open_folder"
    /// A folder row: closes it.
    case closeFolder = "project_picker.close_folder"
    /// A project's or folder's path, copied.
    case copyAbsolutePath = "project_picker.copy_absolute_path"
    /// The same from the home folder (`~/…`).
    case copyHomeRelativePath = "project_picker.copy_home_relative_path"
    /// Its folder's name, copied.
    case copyFolderName = "project_picker.copy_folder_name"
    /// A new tracker item: its session, created at once from its prompt.
    case startItemSession = "tracker_picker.start_item_session"
    /// A new tracker item: its prompt, opened to edit first.
    case editItemPrompt = "tracker_picker.edit_item_prompt"
    /// A started tracker item: its worker's latest session.
    case switchToItemSession = "tracker_picker.switch_to_item_session"
    /// A started tracker item: a new session in its worker.
    case openPromptInItemWorker = "tracker_picker.open_prompt_in_item_worker"
    /// A tracker item's page (its issue's, pull request's, Linear item's), in the browser.
    case openItemPage = "tracker_picker.open_item_page"
    /// A tracker item's page link, copied.
    case copyItemLink = "tracker_picker.copy_item_link"
    /// A tracker item's GitHub Project board pane, in the browser.
    case openItemBoardPage = "tracker_picker.open_item_board_page"
    /// A tracker item's board pane link, copied.
    case copyItemBoardLink = "tracker_picker.copy_item_board_link"
    /// The tracker step's menu: an empty prompt for the project.
    case openTrackerPromptInNewWorker = "tracker_picker.open_prompt_in_new_worker"
    /// The tracker step's next or previous tab (Priority, Recent), wrapping.
    case selectNextTab = "tracker_picker.select_next_tab"
    case selectPreviousTab = "tracker_picker.select_previous_tab"
    /// The existing workers' row: a prompt in that worker.
    case openPromptInWorker = "worker_picker.open_prompt"
    /// The command palette's row: runs its action.
    case runCommand = "command_palette.run_command"
    /// The session action picker's row: runs its action.
    case runSessionAction = "session_action_picker.run_action"
    /// The search picker's row: shows its message in its session.
    case openSearchResult = "search_picker.open_result"
    /// The prompt box's model control, opened on its overview (each agent's model and level, the profiles).
    case openModels = "prompt.open_models"
    /// The prompt box's gates control, opened: a switch per workflow gate.
    case openGates = "prompt.open_gates"
    /// The prompt box's model control, opened in Main's model list.
    case changeModel = "prompt.change_model"
    /// The prompt box's model control, opened in Main's thinking list.
    case changeThinking = "prompt.change_thinking"
    case changeCheckout = "new_session_prompt.change_checkout"
    case changeRuntime = "new_session_prompt.change_runtime"
    /// The prompt box's file picker for images.
    case attachImages = "prompt.attach_images"
    /// The prompt box's images, by keyboard: the first one selected, to move over and delete.
    case selectImages = "prompt.select_images"
    /// Sends the prompt box: a steer while the agent works, a message when it's idle.
    case sendOrSteer = "prompt.send_or_steer"
    /// Sends the prompt box as a follow-up while the agent works (after its run), a message when it's idle.
    case sendOrFollowUp = "prompt.send_or_follow_up"
    /// A line break in the prompt box. With the two above, what ends a text being written: a question's text fields take
    /// the same keys (`ActionHandler.textKey`).
    case insertNewline = "prompt.insert_newline"
    /// In an empty prompt box: opens the queued message closest to the box for editing.
    case editLastQueued = "prompt.edit_last_queued"
    /// While a queued message is open in the prompt box: leaves it as it was, and the box gets back what it had.
    case cancelEdit = "prompt.cancel_edit"
    /// The conversation on screen, up or down by one line (`ConversationMove`).
    case scrollLineUp = "conversation.scroll_line_up"
    case scrollLineDown = "conversation.scroll_line_down"
    /// The conversation on screen, up or down by `AppAction.scrollStep` lines.
    case scrollLinesUp = "conversation.scroll_lines_up"
    case scrollLinesDown = "conversation.scroll_lines_down"
    /// The conversation on screen to its end, following it again.
    case scrollToBottom = "conversation.scroll_to_bottom"
    /// The first or last agent response of the latest turn to the top of the conversation on screen.
    case scrollToFirstResponse = "conversation.scroll_to_first_response"
    case scrollToLastResponse = "conversation.scroll_to_last_response"
    /// The keys to the question the session asks, from its prompt box.
    case answerQuestion = "conversation.answer_question"
    /// The next or previous row; between the lines of a text first.
    case selectNextQuestionRow = "question.select_next_row"
    case selectPreviousQuestionRow = "question.select_previous_row"
    /// The next or previous row, out of a text too.
    case selectNextQuestionField = "question.select_next_field"
    case selectPreviousQuestionField = "question.select_previous_field"
    /// The answer that says no: Deny, Skip, Dismiss.
    case refuseQuestion = "question.refuse"
    /// Back a step.
    case goBackInQuestion = "question.go_back"
    /// The question's one switch (Sandbox or Host), from any row.
    case flipQuestionSwitch = "question.flip_switch"
    /// Unfolds the question's lists, or folds them.
    case toggleQuestionDetails = "question.toggle_details"
    /// What the question says, up or down.
    case scrollQuestionUp = "question.scroll_up"
    case scrollQuestionDown = "question.scroll_down"
    /// Sends a form, or chooses the selected answer.
    case chooseQuestionRow = "question_rows.choose"
    /// Ticks the selected box, flips its switch, or opens its list.
    case toggleQuestionRow = "question_rows.toggle"
    /// Into the selected row's list, and back out of it; a switch's options.
    case stepIntoQuestionRow = "question_rows.step_in"
    case stepOutOfQuestionRow = "question_rows.step_out"
    /// The question's answers by number.
    case chooseQuestionRow1 = "question_rows.choose_1"
    case chooseQuestionRow2 = "question_rows.choose_2"
    case chooseQuestionRow3 = "question_rows.choose_3"
    case chooseQuestionRow4 = "question_rows.choose_4"
    case chooseQuestionRow5 = "question_rows.choose_5"
    case chooseQuestionRow6 = "question_rows.choose_6"
    case chooseQuestionRow7 = "question_rows.choose_7"
    case chooseQuestionRow8 = "question_rows.choose_8"
    case chooseQuestionRow9 = "question_rows.choose_9"
    /// Back to the session from an open diagram.
    case closeDiagram = "diagram.close"
    /// The diagram's drawing or its source.
    case toggleDiagramView = "diagram.toggle_view"
    /// Copies the diagram's source.
    case copyDiagram = "diagram.copy"
    /// Back to the session from an open file.
    case closeFile = "explorer.close"
    /// The file or its diff.
    case toggleFileView = "explorer.toggle_view"
    /// A diff's other layout: inline or side by side. Not on a phone, whose diffs are inline.
    case toggleDiffLayout = "explorer.toggle_diff_layout"
    /// `DiffFolding.step` more or fewer unchanged lines around a diff's changes.
    case showMoreContext = "explorer.show_more_context"
    case showLessContext = "explorer.show_less_context"
    /// The file or its diff, up or down by `AppAction.scrollStep` lines.
    case scrollFileUp = "explorer.scroll_lines_up"
    case scrollFileDown = "explorer.scroll_lines_down"
    /// Copies the file's text.
    case copyFile = "explorer.copy"
    /// Back to the question from its open changes.
    case closeChanges = "changes.close"
    /// The changes, up or down by `AppAction.scrollStep` lines.
    case scrollChangesUp = "changes.scroll_lines_up"
    case scrollChangesDown = "changes.scroll_lines_down"
    /// Copies the changes, marked as a diff's are.
    case copyChanges = "changes.copy"
    /// Inside the floating chat: a picker of the chats, nearest first, to switch it to another.
    case switchFloatingChat = "floating_chat.switch_chat"
    /// Inside the floating chat: the chat it shows, in the window instead.
    case openFloatingChatInWindow = "floating_chat.open_in_window"

    /// The lines `scrollLinesUp` and `scrollLinesDown` move, as pi.nvim's history scroll, and the sidebar's actions too.
    public static let scrollStep = 15

    public var id: Self { self }

    public var title: String {
        switch self {
        case .startSession: "New Session"
        case .startSessionFromTracker: "New Session from Tracker"
        case .startSessionInCurrentProject: "New Session in Current Project"
        case .startSessionFromTrackerInCurrentProject: "New Session from Tracker in Current Project"
        case .changeProject: "Change Project…"
        case .renameSession: "Rename Session"
        case .markSessionUnread: "Mark as Unread"
        case .stopSession: "Stop Session"
        case .restartSession: "Restart Session"
        case .compactContext: "Compact Context"
        case .clearContext: "Clear Context"
        case .editChatMemory: "Chat Memory…"
        case .openFloatingChat: "Floating Chat"
        case .openAssistant: "Assistant"
        case .openProjectChat: "Project's Chat"
        case .openWorkstreamChat: "Workstream Chat"
        case .switchFloatingChat: "Switch Chat…"
        case .openFloatingChatInWindow: "Open in Window"
        case .refreshCredentials: "Refresh Credentials…"
        case .openFiles: "Files"
        case .openChanges: "Changes"
        case .openCommandPalette: "Command Palette"
        case .switchSession: "Switch Session…"
        case .searchSessions: "Search Sessions…"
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
        case .sendOrSteer: "Send or Steer"
        case .sendOrFollowUp: "Send or Follow Up"
        case .insertNewline: "Insert New Line"
        case .editLastQueued: "Edit Last Queued Message"
        case .cancelEdit: "Cancel Editing Queued Message"
        case .scrollLineUp: "Scroll Up One Line"
        case .scrollLineDown: "Scroll Down One Line"
        case .scrollLinesUp: "Scroll Up \(Self.scrollStep) Lines"
        case .scrollLinesDown: "Scroll Down \(Self.scrollStep) Lines"
        case .scrollToBottom: "Scroll to Bottom"
        case .scrollToFirstResponse: "Scroll to First Response"
        case .scrollToLastResponse: "Scroll to Last Response"
        case .answerQuestion: "Answer Question"
        case .selectNextQuestionRow: "Select Next Row"
        case .selectPreviousQuestionRow: "Select Previous Row"
        case .selectNextQuestionField: "Select Next Field"
        case .selectPreviousQuestionField: "Select Previous Field"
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
        case .startSession, .startSessionInCurrentProject, .startSessionFromTracker,
            .startSessionFromTrackerInCurrentProject,
            .changeProject,
            .renameSession, .markSessionUnread, .stopSession, .restartSession, .compactContext,
            .clearContext, .editChatMemory, .openFloatingChat,
            .openAssistant,
            .openProjectChat, .openWorkstreamChat, .switchFloatingChat, .openFloatingChatInWindow,
            .refreshCredentials,
            .openCommandPalette, .switchSession, .searchSessions, .findInSession, .findNext, .findPrevious, .closeFind,
            .openSearchResult, .selectNextSession,
            .selectPreviousSession, .scrollSidebarUp, .scrollSidebarDown, .showPickerActions, .showPickerMenu,
            .showSession, .chooseProject,
            .openPromptInNewWorker,
            .openPromptInSource, .pickTrackerIssue, .openPromptInExistingWorker, .toggleFavorite,
            .selectParentFolder,
            .toggleFolder, .openFolder, .closeFolder, .copyAbsolutePath, .copyHomeRelativePath, .copyFolderName,
            .startItemSession, .editItemPrompt,
            .switchToItemSession, .openPromptInItemWorker, .openItemPage, .copyItemLink, .openItemBoardPage,
            .copyItemBoardLink, .openTrackerPromptInNewWorker, .selectNextTab, .selectPreviousTab, .openPromptInWorker,
            .runCommand,
            .openGates, .openModels, .changeModel, .changeThinking, .changeCheckout, .changeRuntime, .attachImages,
            .selectImages,
            .sendOrSteer, .sendOrFollowUp, .editLastQueued, .cancelEdit,
            .insertNewline, .answerQuestion, .selectNextQuestionRow, .selectPreviousQuestionRow,
            .selectNextQuestionField, .selectPreviousQuestionField, .refuseQuestion, .goBackInQuestion,
            .flipQuestionSwitch, .toggleQuestionDetails, .scrollQuestionUp, .scrollQuestionDown, .chooseQuestionRow,
            .toggleQuestionRow, .stepIntoQuestionRow, .stepOutOfQuestionRow, .chooseQuestionRow1, .chooseQuestionRow2,
            .chooseQuestionRow3,
            .chooseQuestionRow4, .chooseQuestionRow5, .chooseQuestionRow6, .chooseQuestionRow7, .chooseQuestionRow8,
            .chooseQuestionRow9, .closeChanges, .scrollChangesUp, .scrollChangesDown, .copyChanges,
            .scrollLineUp, .scrollLineDown, .scrollLinesUp, .scrollLinesDown, .scrollToBottom,
            .scrollToFirstResponse, .scrollToLastResponse, .closeDiagram, .toggleDiagramView, .copyDiagram, .closeFile,
            .toggleFileView, .showMoreContext, .showLessContext, .copyFile,
            .openFiles, .openChanges, .scrollFileUp, .scrollFileDown, .showSessionActions, .runSessionAction:
            Set(ClientDevice.allCases)
        case .toggleDiffLayout: [.mac, .ipad]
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
        case .startSession, .startSessionInCurrentProject, .startSessionFromTracker,
            .startSessionFromTrackerInCurrentProject,
            .changeProject,
            .renameSession, .markSessionUnread, .stopSession, .restartSession, .compactContext,
            .clearContext, .editChatMemory, .openFloatingChat,
            .openAssistant,
            .openProjectChat, .openWorkstreamChat, .switchFloatingChat, .openFloatingChatInWindow,
            .refreshCredentials,
            .openCommandPalette, .switchSession, .searchSessions, .findInSession, .findNext, .findPrevious, .closeFind,
            .openSearchResult, .selectNextSession,
            .selectPreviousSession, .scrollSidebarUp, .scrollSidebarDown, .showPickerActions, .showPickerMenu,
            .showSession, .openTrackerPromptInNewWorker,
            .selectNextTab,
            .selectPreviousTab, .openPromptInWorker, .runCommand, .openGates, .openModels, .changeModel,
            .changeThinking,
            .changeCheckout, .changeRuntime, .attachImages,
            .selectImages,
            .insertNewline, .answerQuestion, .selectNextQuestionRow, .selectPreviousQuestionRow,
            .selectNextQuestionField, .selectPreviousQuestionField, .refuseQuestion, .goBackInQuestion,
            .flipQuestionSwitch, .toggleQuestionDetails, .scrollQuestionUp, .scrollQuestionDown, .chooseQuestionRow,
            .toggleQuestionRow, .stepIntoQuestionRow, .stepOutOfQuestionRow, .chooseQuestionRow1, .chooseQuestionRow2,
            .chooseQuestionRow3,
            .chooseQuestionRow4, .chooseQuestionRow5, .chooseQuestionRow6, .chooseQuestionRow7, .chooseQuestionRow8,
            .chooseQuestionRow9, .closeChanges, .scrollChangesUp, .scrollChangesDown, .copyChanges,
            .sendOrSteer, .sendOrFollowUp, .editLastQueued, .cancelEdit, .scrollLineUp, .scrollLineDown, .scrollLinesUp,
            .scrollLinesDown, .scrollToBottom, .scrollToFirstResponse, .scrollToLastResponse, .closeDiagram,
            .toggleDiagramView, .copyDiagram, .closeFile,
            .toggleFileView, .showMoreContext, .showLessContext, .copyFile, .openFiles, .openChanges, .toggleDiffLayout,
            .scrollFileUp, .scrollFileDown, .showSessionActions, .runSessionAction:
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
        case .changeProject, .showSession, .chooseProject, .openPromptInNewWorker, .openPromptInSource,
            .pickTrackerIssue,
            .openPromptInExistingWorker, .toggleFavorite, .toggleFolder, .copyAbsolutePath,
            .copyHomeRelativePath,
            .copyFolderName, .startItemSession,
            .editItemPrompt, .switchToItemSession, .openPromptInItemWorker, .openItemPage, .copyItemLink,
            .openItemBoardPage, .copyItemBoardLink, .openTrackerPromptInNewWorker, .openPromptInWorker, .runCommand,
            .runSessionAction, .openSearchResult:
            .entry
        case .startSession, .startSessionInCurrentProject, .startSessionFromTracker,
            .startSessionFromTrackerInCurrentProject,
            .renameSession,
            .markSessionUnread, .stopSession, .restartSession, .compactContext, .clearContext, .editChatMemory,
            .openFloatingChat, .openAssistant,
            .openProjectChat,
            .openWorkstreamChat, .switchFloatingChat, .openFloatingChatInWindow, .refreshCredentials,
            .openCommandPalette,
            .switchSession, .searchSessions, .findInSession, .findNext, .findPrevious, .closeFind,
            .selectNextSession, .selectPreviousSession, .scrollSidebarUp, .scrollSidebarDown,
            .openGates, .openModels, .changeModel, .changeThinking, .changeCheckout, .changeRuntime, .attachImages,
            .selectImages,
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
            .scrollToFirstResponse, .scrollToLastResponse, .closeDiagram, .toggleDiagramView, .copyDiagram, .closeFile,
            .toggleFileView, .showMoreContext, .showLessContext, .copyFile,
            .openFiles, .openChanges, .toggleDiffLayout, .scrollFileUp, .scrollFileDown, .showSessionActions:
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
            .scrollQuestionUp, .scrollQuestionDown, .closeFind:
            true
        case .startSession, .startSessionInCurrentProject, .startSessionFromTracker,
            .startSessionFromTrackerInCurrentProject,
            .changeProject,
            .renameSession, .markSessionUnread, .stopSession, .restartSession, .compactContext,
            .clearContext, .editChatMemory, .openFloatingChat,
            .openAssistant,
            .openProjectChat, .openWorkstreamChat, .switchFloatingChat, .openFloatingChatInWindow,
            .refreshCredentials,
            .openCommandPalette, .switchSession, .searchSessions, .findInSession, .findNext, .findPrevious,
            .openSearchResult, .selectNextSession,
            .selectPreviousSession, .scrollSidebarUp, .scrollSidebarDown, .showPickerActions, .showPickerMenu,
            .showSession, .chooseProject,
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
            .changeRuntime, .attachImages, .selectImages, .sendOrSteer,
            .sendOrFollowUp, .scrollLineUp, .scrollLineDown, .scrollLinesUp, .scrollLinesDown, .scrollToBottom,
            .scrollToFirstResponse, .scrollToLastResponse, .closeDiagram, .toggleDiagramView, .copyDiagram, .closeFile,
            .toggleFileView, .showMoreContext, .showLessContext, .copyFile,
            .openFiles, .openChanges, .toggleDiffLayout, .scrollFileUp, .scrollFileDown, .showSessionActions,
            .runSessionAction, .closeChanges, .scrollChangesUp, .scrollChangesDown, .copyChanges:
            false
        }
    }

    /// The actions that can run with `path` as the focus path, on `device`, in list order.
    public static func available(on path: [KeymapContext], device: ClientDevice) -> [AppAction] {
        allCases.filter { $0.devices.contains(device) && path.contains($0.context) }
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
