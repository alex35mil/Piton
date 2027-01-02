---
paths:
    - "apps/packages/**"
---

# Apps code structure

The app targets (`apps/ios/`, `apps/macos/`) stay thin. What only Piton Dev does on the Mac, beyond what `Instance` picks,
is in `apps/macos/Dev/`, with Piton's own in a file of the same name in `apps/macos/Installed/`: each app is built with one
folder, so Piton never carries Piton Dev's.

All other app code lives in two Swift packages: PitonKit (models, the daemon connection, no UI frameworks) and PitonUI
(SwiftUI). Both group their sources by the same feature folders, so one feature's model and its views sit under the
same folder name in each package. Swift packages pick up subfolders, so `apps/Package.swift` doesn't list them.

- **PitonKit:**
  - `Connection/`: the daemon connection and its transports, JSON, request generations, the hosts the app connects to
    as the device keeps them (`HostConnections`, `HostAddress`), and which Piton the
    app belongs to (`Instance`: the installed one or Piton Dev, with its socket and the app's own folders).
  - `Protocol/`: the `view` protocol's wire types, one file per area (`Sessions`, `Projects`, `Items`, `State`,
    `Changes`, `Incoming`, `Questions`, `Settings`, `Workspaces`, `Tracker`, `Creation`, `Requests`, `Code`, `Files`, `Chats`,
    `Notifications`, `Flags`, `Previews`, `Targets`, `SessionSearch`, `StatusLabels`, `ProjectApps`, `Commands`, `Agents`, `Work`: boards, items' pages, and search, `MessageText`: a message as it's composed, with its
    references). They mirror the daemon's
    protocol files and change with them, so they stay here rather than in each feature's folder.
  - `Sessions/`, `Drafts/`, `NewSession/`, `Picker/`, `Settings/`, `Theme/`, `Logging/`, `Keyboard/`, `Inspector/`,
    `Explorer/` (a session's checkout as trees, and its state, and finding files by name or path, `FileSearch`): each feature's models.
    A question as the user answers it (its rows, steps, and highlighted row) is `Sessions/OpenQuestion`,
    over what's filled in, `Sessions/QuestionForm`; what the session list shows, and the order the keys go through it, is
    `Sessions/SessionListContent`, which shipped sessions of a group are covered `Sessions/ShippedPile`, what narrows it `Sessions/SessionFilter` (its values, matching, and counts), and its field's states and keys
    `Sessions/SessionFilterInput`, drawn by PitonUI's `SessionList/SessionFilterField` (with `SessionFilterModel`) and `SessionFilterMenu`; PitonUI's `Session/QuestionCard` draws every question, with
    `QuestionCardModel` (its keys, timing, and sending), `QuestionContent`, and `QuestionRows`.
  - `Work/`: the user's work as the host sends it, kept up to date from its changes (`WorkFeed`, with `Board` and `ItemPage`), and a change
    the user makes, with its place in the queue of unsent work (`WorkChange`).
  - `Keyboard/` also has the areas the focus moves between by direction, and which is nearest (`FocusArea`).
  - `Search/`: Find in a conversation (`ConversationFind`: what's looked for, the matches, and the current one), where a search's
    matches are in a text (`TextMatcher`), and a search's results by session (`SearchGroups`).
  - `Previews/`: what a session's Review Panel shows, its moves, and where it is (`PreviewPanel`), how it shares the room with the
    conversation (`PreviewPanelSplit`), the sizes a page is looked at in
    (`PreviewSize`), a preview's comments in groups seen from the shown page, with the pick the agent waits for (`PreviewComments`), and
    whether they're beside the page or below it (`PreviewCommentsPlace`).
  - `Suggestions/`: what a prompt box offers to complete what's typed: the rows and their selection (`SuggestionList`), and when the
    text before the caret asks for commands (`CommandQuery`) or for files and sessions, ranked together (`ReferenceQuery`), and each place's last commands with the load underway (`CommandLists`). PitonUI's `Session/PromptSuggestions` is the box's side: loading, ranking, keys,
    choosing; its look is the `PitonSuggestions` component.
  - `Notifications/`: whether the user is looking at a session (`Presence`), and what a response to a notification does
    (`NotificationReply`), and the rest of a device's side on every platform (`DeviceNotifications`: permission,
    registering, the system's notification center). What only an app delegate hears is each app target's
    (`apps/ios/Sources/Notifications.swift`, `apps/macos/Sources/Notifications.swift`).
  - `Code/`: what code views draw (`CodeRow`, `SideBySide`), which of a diff's lines show (`DiffFolding`), where rows sit
    (`CodeRowMap`), what's selected (`CodeSelection`), and the cache of highlighted code (`CodeHighlights`), shared by every
    surface that shows code; its view is PitonUI's `PitonCode` component.
  - `Markdown/`: Markdown as blocks (`MarkdownDocument`), parsed by segment so a growing message parses only what
    changed; its view is PitonUI's `PitonMarkdown` component. Text as a Markdown quote is `Quote`; what a text view's selection
    gives it is PitonUI's `Components/QuotedText`. References in a user's message are `MarkdownReferences`; how a text view draws one, its
    click, and its tooltip are PitonUI's `Components/ReferenceText`. A long paste is a block of its own there (`MarkdownCode`, code or text).
- **PitonUI:**
  - `Components/` and `Theme/`: the component library and theme (`.agents/rules/apps-ui.md`).
  - `Session/`, `SessionList/`, `NewSession/`, `Settings/`, `Onboarding/`, `Actions/`, `Inspector/` (the full-window
    view, `InspectorFrame` every kind shares, and each kind's content), `Explorer/` (the panel, its keys, and its menu entries), `Chats/` (a chat's sidebar row and its
    parent group, the Assistant's button over the sidebar, the chat's screen and its history's dividers, the memory editor): the feature folders, matching PitonKit's where both packages have the feature.
    A chat's list and messages are the store's (`Sessions/Store.swift`) until the chat has models of its own. What the
    window's detail and the floating panel show is one type (`SessionScreen`, `Actions/ActionHandler.swift`), and opening
    one is the handler's; the panel's view is `Session/FloatingPanel`. What the actions open over the screen in front
    (menus, dialogs, pickers) is `Actions/WindowOverlays`. Which area has the focus is the handler's, and which card or widget in it; a view becomes one by
    `.focusArea(_:)` (`Actions/FocusAreas`, with an area's plain keys).
  - `Search/`: the find bar over a conversation (`FindBar`, with `FindBarModel`: asking the host, and what the list marks)
    and the view over the window that searches every session (`SearchBrowser`, with its model). Marking a text view's matches is the text component's
    (`Components/MatchMarks`).
  - `Previews/`: the Review Panel (`PreviewPanelView`, with `PreviewPanelModel`: what it reads from the host), a page's web
    view (`PageView`), and everything that keeps the page contained (`PageIsolation`). Comments: choosing a part and writing about it
    (`PreviewCommenting`), what's read of the page for that, in a script world of its own (`PageReader`), the view that takes the pointer
    meanwhile (`PagePointer`), the pins over the page (`CommentPins`), and the list with Send and the pick (`PreviewCommentsView`). Whether the panel is open, where, and its
    keys are the action handler's; `RootView` draws it, `Session/SessionLayout` measures its room and moves the conversation for it, and
    `PanelSlide` is how both move.
  - `Session/ConversationList/`: the conversation history, drawn in AppKit and UIKit (below). At its root, what both
    platforms share, one concept per file: `ConversationList` (the SwiftUI view `SessionView` hosts),
    `ConversationListController` (the list's rows, heights, and place, over either platform's view through
    `ConversationListView`), `ConversationRows` (a session's rows and what's kept for them), `PartViews` (a row's views
    of one kind, by part), `RowContext` (the rows' own state), `MessageFolds` (which of the user's long messages, and
    code in them, are open, and what a fold is as it's built and placed), `RowNode` (a row as a tree of
    parts), `RowBuilder` (the dispatch from a row to its tree, and parts several kinds share) with one extension file
    per kind of row (`MessageRows`, `ToolRows`, `HistoryRows`, `TailRows`), `RowPlacer` (placing a tree at a width),
    `TextMeasurer`, `RowLayout`, `RowMatches` (what a search marks in the rows), `RowStyle` (the theme's fonts and colors for rows), `RowSurface` and `RowMeasures`
    (the theme's shapes and the badges', banners', image strips', and buttons' measurements), and `Symbols`. `macOS/`
    holds the AppKit list and row views (`ConversationTable`, `MessageRowView`, `RowTextView`, `RowLineView`,
    `RowControls`); `iOS/` the UIKit ones (`ConversationCollection` with its `RowStackLayout`, and the same row views by
    the same names). A type both platforms have under one name keeps its name in both files, which take the platform
    as a suffix (`MessageRowView.macOS.swift`, `MessageRowView.iOS.swift`): a Swift package's target can't hold two files
    of one name. A new kind of row is a `RowBuilder` extension from parts `RowNode` has; a new kind of part goes in
    `RowNode`, `RowPlacer`, and each platform's row view.
  - `Session/PromptText/`: a prompt box's editable text (`PromptText`), what the box asks of it (`PromptEditor`), and its
    references as chips (`PromptChip`), with each platform's `PromptTextView` in `macOS/` and `iOS/`. What a paste's chip opens is `Session/PasteDialog`. Other text fields are
    `PitonTextField`. How the window reaches a prompt box for what comes from elsewhere (a quote, typing) is
    `Session/PromptBoxLink`. A box opened over the whole window is `Session/ExpandedPrompt`: the handler holds it, and
    `Session/PromptBox` draws its content in either place. The button at the end of a box's row is `Session/PromptSendButton`
    (Send, Stop, or Steer); what a box sets besides its text is `Session/PromptSettings` (what each caller gives it, how the row
    is laid out, and the row), with the sheet a narrow one opens in `Session/PromptSettingsSheet`.
  - `Shared/`: views and view behavior several features use that aren't components (`ScrollGlider`: smooth keyboard
    scrolling of any scroll view; `KeyScroller`: that for a SwiftUI one).
- **SwiftUI and AppKit/UIKit.** Where code lives and what it imports say which framework it uses; no name prefix says
  it.
  - **SwiftUI is the default.** Screens and the component library (`Components/`) are SwiftUI.
  - **A component backed by an AppKit/UIKit view** keeps that view in the component's own file, beside the SwiftUI
    form that wraps it (`SpinnerView` in `Spinner.swift`, `TextKitView` in `TextView.swift`). One whose AppKit and UIKit
    views are both large keeps each in a file with the platform as a suffix (`CodeCanvas.macOS.swift`,
    `CodeCanvas.iOS.swift`), beside the SwiftUI form (`CodeCanvas.swift`).
  - **A feature drawn in AppKit/UIKit** keeps its views in its feature folder: what both platforms share at its root,
    AppKit-only code in `macOS/`, UIKit-only code in `iOS/` (named by the OS, as `#if os(...)` and the app targets
    are). One SwiftUI file at the folder's edge hosts it
    (`NSViewRepresentable`, `UIViewRepresentable`); nothing else in the folder is SwiftUI. Today that's the
    prompt's text (`Session/PromptText/`) and the conversation history (`Session/ConversationList/`), which reuses the components' AppKit/UIKit views (the spinner, the
    text view, code blocks); views only it uses stay in the folder.
  - **Names say what a thing is, never its framework.** An AppKit/UIKit view takes the `View` suffix (`SpinnerView`,
    `RowLineView`) or its role (`CopyButton`). `Piton…` names a component of the design system. `Platform…` is only for
    type aliases that stand for the OS's type in shared code (`PlatformColor` is `NSColor` on the Mac, `UIColor` on
    iOS).
- **Mermaid** and **ElkSwift** (`apps/packages/Mermaid/`, `apps/packages/ElkSwift/`): vendored code, each with its
  `LICENSE` and `NOTICES.md` shipped as resources. Mermaid (beautiful-mermaid-swift) is owned: change it as needed,
  mark each change with a `Piton:` comment, and list it in its `NOTICES.md`; its public surface is only `MermaidDiagram`,
  `MermaidError`, `DiagramTheme`, and `DiagramFonts` (with the `BMColor` alias), everything else internal; its tests (`Mermaid/Tests/`) are Piton's style. ElkSwift (EPL-2.0)
  stays unmodified. Both keep their upstream style (format and lint skip them) and build in Swift 5 mode. Only PitonUI
  depends on Mermaid: it draws with UIKit/AppKit.
- **PitonBench** (`apps/packages/PitonBench/`): development tools that are never part of an app. `Fixture/` (the
  `PitonBenchFixture` target: the fixed long conversation and made-up projects, which PitonKit's tests also use) and `Bench/` (the
  `piton-bench` executable, `mise run apps:bench`). It uses PitonUI's public API only.
- **PitonRender** (`apps/packages/PitonRender/`): the `piton-render` executable (`mise run apps:render`), a development tool
  that draws PitonScreens' screens and drives them; never part of an app. `Stage/` the process as AppKit sees it
  (`RenderApp`, `SwappedAppKit`), the window, its elements and focus, and the driver; `Command/` the arguments
  and the run. It uses the other packages' internals with `@testable import`, so nothing becomes public for it. Its
  tests run it as a process of its own.
- **PitonScreens** (`apps/packages/PitonScreens/`): the app's screens in prepared states, for both platforms; never part of Piton.
  `Screens/` has them (`Screen`), one file per feature, what's done to one (`Step`), and one over its connected store
  (`OpenedScreen`); `Fixtures/` the in-process daemon and its data; `iOS/` what the app Piton Screens shows, its only public
  view (`apps/ios/Screens/` is that app, thin as the others). What only the Mac has is behind `#if os(macOS)`.
- **New code** goes in its feature's folder in each package. A new feature gets the same folder name in both. A file
  at a package's `Sources/` root is only the package's entry (`RootView.swift`).
- **One name per concept per layer.** The model in PitonKit takes the concept's name (`NewSessionFlow`). A PitonUI type
  that wraps it is named for what it adds (`NewSessionPickerModel`, the picker's pages and view state), never a second
  name for the same concept.
- **Tests** sit in `PitonKit/Tests/`, one file per model, named after it (`NewSessionFlowTests.swift`). PitonUI's
  window logic that needs no window (the action handler's keys) is tested in `PitonUI/Tests/`, the same way.
