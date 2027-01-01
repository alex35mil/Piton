import PitonKit
import SwiftUI

/// Where a prompt box's model and thinking level come from, and where a choice goes: a session not running yet saves
/// it with its launch (a new session's draft, a failed first run, a chat with no session running), a live session tells
/// its pi. Settings' defaults and profiles are written to the host's files.
enum ModelSource: Equatable {
    /// A new session's draft: the list is its project's; a choice retargets the draft.
    case draft(DraftTarget)
    /// A failed first run: the list is its project's; a choice is saved for its retry.
    case firstRun(SessionKey, SessionState)
    /// A chat before its first message: the list is where it runs; a choice is the chat's, for every session it starts.
    /// (A chat's live session is `live`: a choice there is the chat's too.)
    case chat(ChatID)
    /// A live session: the list is its pi's; a choice takes effect from the next turn.
    case live(SessionKey)
    /// Models kept in the host's files: the list is of no project.
    case settings(ModelSettings)

    /// Which of the files' models.
    enum ModelSettings: Equatable {
        /// What new sessions start with: a profile, or models of their own.
        case defaults
        /// One profile's.
        case profile
    }

    var listFor: ModelsFor {
        switch self {
        case .settings: .settings
        case .draft(let target): .prompt(.target(target))
        case .chat(let chat): .prompt(.chat(chat))
        case .firstRun(let key, _), .live(let key): .prompt(.session(key))
        }
    }
}

/// What the model dialog picked.
enum ModelPick: Equatable {
    /// One agent's setting changed: the whole choice with it. `over` is the default its other parts are from, for a chat
    /// that follows it.
    case models(ModelChoice, over: ModelChoice? = nil)
    /// A profile, with what it sets.
    case profile(name: String, choice: ModelChoice)

    var choice: ModelChoice {
        switch self {
        case .models(let choice, _), .profile(_, let choice): choice
        }
    }

    /// The followed default it changes a part of; a profile brings all of its parts.
    var over: ModelChoice? {
        switch self {
        case .models(_, let over): over
        case .profile: nil
        }
    }
}

/// Which models something has, and where a choice goes: what a model control shows and changes.
struct ModelSetting {
    let source: ModelSource
    /// The project the session is in: the default model an earlier list named is its own.
    let project: ProjectID?
    /// What's chosen: a session not running yet's. A live session passes its pi's model and level.
    let choice: ModelChoice
    /// A live session's model and level, from its view state: shown even before the list loads.
    var current: (model: ModelOption?, thinking: ThinkingLevel?)?
    /// A chat's box: its models beside the default, and following that default.
    var chat: (default: ModelMenu.ChatDefault, follow: () -> Void)?
    /// The profile Settings' defaults name.
    var profile: String?
    /// Gets a new choice: the caller saves or sends it.
    let choose: (ModelPick) -> Void
}

/// The model control, labeled with Main's model and level (`Opus / High`): one in a prompt box's row, or a field among
/// Settings' (`SettingModelControl`). It opens the model dialog (`ModelDialogOpener`).
struct ModelControls: View {
    let store: Store
    let setting: ModelSetting
    @Environment(\.settingControlPlace) private var place

    enum Load: Equatable {
        case idle
        case loading
        case loaded(ModelList)
        case failed(String)
    }

    var body: some View {
        switch setting.source {
        case .draft, .firstRun, .chat, .live:
            // Over the prompt box, at the window's bottom.
            ModelDialogOpener(store: store, setting: setting, placement: .side(.above)) { opener in
                Button {
                    opener.open(.overview)
                } label: {
                    SelectTriggerLabel(label: opener.shown.map { .text($0.label) } ?? .loading, icon: .robot)
                }
                .buttonStyle(PitonButton(prompt: .label))
            }
        case .settings:
            ModelDialogOpener(store: store, setting: setting, placement: .roomier) { opener in
                Button {
                    opener.open(.overview)
                } label: {
                    SelectTriggerLabel(
                        label: .text(
                            ModelMenu.settingLabel(setting.choice, profile: setting.profile, names: store.modelNames)),
                        fills: fills)
                }
                // A long name gives way before the level after it.
                .buttonStyle(SelectField(open: opener.isOpen)).truncationMode(.middle)
            }
        }
    }

    /// On a setting's page, the control takes its width.
    private var fills: Bool {
        switch place {
        case .row: false
        case .page: true
        }
    }
}

/// What draws the model dialog's trigger needs: Main's model and level as they are now, and how to open the dialog.
struct ModelTrigger {
    /// Nil while nothing names the model yet.
    let shown: ModelMenu.Shown?
    let isOpen: Bool
    let open: (ModelDialog.Place) -> Void
    /// What the dialog shows, for a trigger that shows it otherwise.
    let read: ModelsRead
}

/// A model setting with its list as it is now: what `ModelListReader` gives its content.
struct ModelsRead {
    let load: ModelControls.Load
    /// Nil while nothing names the model yet.
    let shown: ModelMenu.Shown?
    /// The setting's options, once the list has loaded.
    let menu: ModelMenu?
    /// The same over the last list there was while another loads: for what shouldn't go and come back meanwhile.
    let lastMenu: ModelMenu?
    /// Loads the list unless it's there or on its way, or, `again`, whatever there is. What there is right after.
    let ask: (_ again: Bool) -> ModelControls.Load
}

/// Reads the list of a model setting for `content`. A session not running yet shows what it would start with, so its list loads at
/// once; a live session's state already says its model, and Settings' its own, so theirs load when `content` asks. Another source
/// (a new session's runtime or checkout) has its own list, which loads again.
struct ModelListReader<Content: View>: View {
    let store: Store
    let setting: ModelSetting
    @ViewBuilder let content: (ModelsRead) -> Content
    @State private var list: ModelControls.Load = .idle
    /// The last one that loaded, of this source or an earlier one.
    @State private var last: ModelList?
    /// The source `list` is for: a reply for another is dropped.
    @State private var listed: ModelSource?

    private var source: ModelSource { setting.source }

    var body: some View {
        content(
            ModelsRead(
                load: list, shown: shown, menu: menu, lastMenu: menu ?? last.map(menu(of:)),
                ask: ask(again:))
        )
        // Its list says what a chat's default is: a changed configuration needs it again.
        .onChange(of: setting.chat?.default.models.default) {
            let had = list != .idle
            list = .idle
            switch source {
            case .draft, .firstRun, .chat: load()
            case .live, .settings: if had { load() }
            }
        }
        .task(id: source) {
            // What `content` asked for as it appeared is on its way already.
            if listed != source { list = .idle }
            listed = source
            switch source {
            case .draft, .firstRun, .chat: load()
            case .live, .settings: break
            }
        }
    }

    private var shown: ModelMenu.Shown? {
        ModelMenu.shown(
            current: setting.current, list: list, choice: setting.choice,
            remembered: setting.project.flatMap { store.modelNames.name(for: setting.choice, project: $0) })
    }

    private var menu: ModelMenu? {
        guard case .loaded(let list) = list else { return nil }
        return menu(of: list)
    }

    private func menu(of list: ModelList) -> ModelMenu {
        let effective = list.effective(setting.choice)
        return ModelMenu(
            source: source, choice: setting.choice, list: list,
            model: setting.current.map(\.model) ?? effective.model,
            thinking: setting.current.map { $0.thinking ?? .off } ?? effective.thinking, chat: setting.chat?.default,
            profile: setting.profile)
    }

    private func ask(again: Bool) -> ModelControls.Load {
        if again { list = .idle }
        load()
        return list
    }

    private func load() {
        switch list {
        case .loading, .loaded: return
        case .idle, .failed: break
        }
        list = .loading
        let asked = source
        listed = asked
        Task {
            let loaded: ModelControls.Load
            do {
                let models = try await store.models(for: asked.listFor)
                if asked == listed { last = models }
                loaded = .loaded(models)
            } catch {
                loaded = .failed(String(describing: error))
            }
            // A reply for a source the box has left behind (the runtime changed meanwhile) is dropped.
            if asked == listed { list = loaded }
        }
    }
}

/// Opens the model dialog (`ModelDialog`: each agent's model and thinking level, and the project's profiles) beside
/// `content`, which draws what opens it. A chat's dialog says whether the chat follows the configured default, and can choose
/// that. Its keys (a prompt box's only): `open_models` opens the overview, `change_model` and `change_thinking` Main's
/// model or level list.
struct ModelDialogOpener<Content: View>: View {
    let store: Store
    let setting: ModelSetting
    let placement: WindowMenu.Placement
    @ViewBuilder let content: (ModelTrigger) -> Content
    @State private var frame: CGRect = .zero
    /// The open dialog, while it's the window's menu.
    @State private var dialog: ModelDialog?
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        ModelListReader(store: store, setting: setting) { read in
            content(ModelTrigger(shown: read.shown, isOpen: isShown, open: { open(at: $0, read) }, read: read))
                .onGeometryChange(for: CGRect.self) {
                    $0.frame(in: .global)
                } action: {
                    frame = $0
                    if isShown { actions.menu?.anchor = $0 }
                }
                .onPromptRequest(\.models) { opening in
                    switch setting.source {
                    case .draft, .firstRun, .chat, .live: if let place = opening.place { open(at: place, read) }
                    // The keys are the prompt box's.
                    case .settings: break
                    }
                }
                // The open dialog follows the list as it loads, the choice as it changes, and the session's own state.
                .onChange(of: read.menu) { _, menu in dialog?.menu = menu }
                .onChange(of: read.load) { _, load in if isShown, let dialog { show(dialog, load) } }
        }
    }

    private var isShown: Bool { dialog != nil && actions.menu?.id == dialog?.menuID }

    /// Opens the dialog at `place`, loading the list first when it hasn't.
    private func open(at place: ModelDialog.Place, _ read: ModelsRead) {
        let load: ModelControls.Load
        let menu: ModelMenu?
        switch setting.source {
        case .draft, .firstRun, .chat, .live:
            load = read.ask(false)
            menu = read.menu
        // The profiles beside it may have changed since: the host keeps the models, so asking again is quick.
        case .settings:
            load = read.ask(true)
            menu = nil
        }
        let dialog = ModelDialog(
            place: place, menu: menu, choose: setting.choose, follow: { setting.chat?.follow() }, close: close)
        self.dialog = dialog
        show(dialog, load)
    }

    /// The dialog as the window's menu: its pages while the list is there, else the load's progress or failure.
    private func show(_ dialog: ModelDialog, _ load: ModelControls.Load) {
        let content: AnyView
        switch load {
        case .idle, .loading: content = AnyView(MenuLoading(title: "Models"))
        case .failed(let message): content = AnyView(MenuFailure(message: message))
        case .loaded: content = AnyView(ModelDialogView(dialog: dialog))
        }
        let menu = WindowMenu(anchor: frame, placement: placement, content: content, keys: dialog)
        dialog.menuID = menu.id
        actions.menu = menu
    }

    private func close() {
        if isShown { actions.menu = nil }
        dialog = nil
    }
}

/// What the dialog shows for a snapshot of the prompt: each agent's settings and their values, each setting's options,
/// and the profiles. Every option carries the complete choice it applies.
struct ModelMenu: Equatable {
    let source: ModelSource
    let choice: ModelChoice
    let list: ModelList
    /// Main's model and level as shown: a live session's, else the choice's effective ones.
    let model: ModelOption?
    let thinking: ThinkingLevel
    /// The configured default a chat can follow; nil for a session that isn't a chat's.
    var chat: ChatDefault?
    /// The profile Settings' defaults name; nil when they have models of their own, and everywhere else.
    var profile: String?

    /// A chat's models beside the configured default, and when a changed default reaches the chat.
    struct ChatDefault: Equatable {
        let models: ChatModelsView
        /// Whether the chat starts new conversations (the Assistant's and a project's); a parent's keeps one.
        let rotates: Bool

        init(_ chat: ChatEntry) {
            models = chat.models
            rotates = chat.subject.rotates
        }
    }

    /// Whose settings the dialog edits.
    enum Agent: CaseIterable {
        case main, reviewer, titles

        var title: String {
            switch self {
            case .main: "Main"
            case .reviewer: "Reviewer"
            case .titles: "Titles"
            }
        }
    }

    /// One of an agent's settings.
    enum Setting: CaseIterable {
        case model, thinking

        var title: String {
            switch self {
            case .model: "Model"
            case .thinking: "Thinking"
            }
        }
    }

    /// An agent's setting: a cell on the overview, a list of its own.
    struct Spot: Hashable {
        let agent: Agent
        let setting: Setting
    }

    /// An agent's setting as the overview shows it: its value's text, and whether it's inherited (Follows Main, Pi
    /// Default), drawn apart from a chosen one.
    struct Value: Equatable {
        let text: String
        var inherited = false
    }

    /// One option of a setting's list, or a profile.
    struct Option: Identifiable, Equatable {
        let id: String
        let title: String
        var subtitle: String?
        var chosen: Bool
        /// Why it can't be chosen now (a profile naming a model the session's pi doesn't have).
        var unavailable: String?
        let choice: ModelChoice
        /// The default a chat follows that `choice` changes a part of.
        var over: ModelChoice?

        /// Picking it from its setting's list.
        var pick: ModelPick { .models(choice, over: over) }
    }

    /// The agents this edits: a prompt's Titles only for a first run whose title failed (its retry uses it).
    var agents: [Agent] {
        Agent.allCases.filter { agent in
            switch agent {
            case .main, .reviewer: true
            case .titles:
                switch source {
                case .firstRun(_, let state):
                    if case .failed(.first, .title, _, _) = state { true } else { false }
                case .settings: true
                case .draft, .chat, .live: false
                }
            }
        }
    }

    /// An agent's settings: Titles has no level (its run uses its model's default).
    func settings(_ agent: Agent) -> [Setting] {
        switch agent {
        case .main, .reviewer: Setting.allCases
        case .titles: [.model]
        }
    }

    func value(_ spot: Spot) -> Value {
        switch (spot.agent, spot.setting) {
        case (.main, .model):
            if isSettings, choice.model == nil { return Value(text: Self.piDefault, inherited: true) }
            return Value(text: model?.name ?? choice.model?.qualifiedName ?? "Default model")
        case (.main, .thinking):
            if isSettings, choice.thinking == nil { return Value(text: Self.piDefault, inherited: true) }
            return Value(text: Self.title(thinking))
        case (.reviewer, .model):
            switch choice.reviewer {
            case .follow: return Value(text: "Follows Main", inherited: true)
            case .fixed(let selection, _): return Value(text: name(selection))
            }
        case (.reviewer, .thinking):
            switch choice.reviewer {
            case .follow(let level?), .fixed(_, let level?): return Value(text: Self.title(level))
            case .follow(nil): return Value(text: "As Main", inherited: true)
            case .fixed(_, nil): return Value(text: "Pi Default", inherited: true)
            }
        case (.titles, .model):
            return choice.titles.map { Value(text: titlesName($0)) } ?? Value(text: "Pi Default", inherited: true)
        case (.titles, .thinking): return Value(text: "", inherited: true)
        }
    }

    /// A setting's options, the current one chosen.
    func options(_ spot: Spot) -> [Option] {
        switch (spot.agent, spot.setting) {
        case (.main, .model):
            if isSettings { return settingsModels }
            return list.models.map { candidate in
                option(candidate.name, subtitle: pattern(candidate), chosen: model?.ref == candidate.ref) {
                    $0.model = .exact(candidate.ref)
                }
            }
        case (.main, .thinking):
            if isSettings { return settingsLevels }
            return (model?.thinking ?? [thinking]).map { level in
                option(Self.title(level), chosen: level == thinking) { $0.thinking = level }
            }
        case (.reviewer, .model):
            let fixed: ModelOption?
            switch choice.reviewer {
            case .follow: fixed = nil
            case .fixed(let selection, _): fixed = list.option(for: selection)
            }
            let follows = fixed == nil && { if case .follow = choice.reviewer { true } else { false } }()
            return [
                option("Follow Main", subtitle: "Main's model at each review", chosen: follows) {
                    $0.reviewer = .follow(nil)
                }
            ]
                + list.models.map { candidate in
                    let same = fixed?.ref == candidate.ref
                    return option(candidate.name, subtitle: pattern(candidate), chosen: same) {
                        // The same model again keeps its level; another starts at pi's default.
                        let kept: ThinkingLevel? =
                            if same, case .fixed(_, let level) = $0.reviewer { level } else { nil }
                        $0.reviewer = .fixed(.exact(candidate.ref), savedLevel(kept, for: candidate))
                    }
                }
        case (.reviewer, .thinking):
            switch choice.reviewer {
            case .follow(let pinned):
                return [
                    option("As Main", subtitle: "Main's level at each review", chosen: pinned == nil) {
                        $0.reviewer = .follow(nil)
                    }
                ]
                    + (model?.thinking ?? [thinking]).map { level in
                        option(Self.title(level), chosen: pinned == level) { $0.reviewer = .follow(level) }
                    }
            case .fixed(let selection, let pinned):
                let unset = option("Pi Default", subtitle: "The model's own default", chosen: pinned == nil) {
                    $0.reviewer = .fixed(selection, nil)
                }
                return (needsLevel(selection) ? [] : [unset])
                    + (list.option(for: selection)?.thinking ?? []).map { level in
                        option(Self.title(level), chosen: pinned == level) { $0.reviewer = .fixed(selection, level) }
                    }
            }
        case (.titles, .model):
            let chosen = choice.titles.flatMap(list.option(forTitles:))
            return [
                option("Pi Default", subtitle: "pi's own selection", chosen: choice.titles == nil) { $0.titles = nil }
            ]
                + list.models.map { candidate in
                    option(candidate.name, subtitle: pattern(candidate), chosen: chosen?.ref == candidate.ref) {
                        $0.titles = pattern(candidate)
                    }
                }
        case (.titles, .thinking): return []
        }
    }

    // MARK: Settings

    /// Whether these are the files' models, where each part can be left to pi, and a level is written after its model.
    private var isSettings: Bool {
        switch source {
        case .settings: true
        case .draft, .firstRun, .chat, .live: false
        }
    }

    /// Main's models in Settings: pi's default (which leaves the level to pi too: a file has nowhere to write it), then
    /// the listed ones.
    private var settingsModels: [Option] {
        let chosen = choice.model.flatMap { list.option(for: $0) }
        return [
            option(Self.piDefault, subtitle: "pi's own selection", chosen: choice.model == nil) {
                $0.model = nil
                $0.thinking = nil
            }
        ]
            + list.models.map { candidate in
                option(candidate.name, subtitle: pattern(candidate), chosen: chosen?.ref == candidate.ref) {
                    $0.model = .exact(candidate.ref)
                    $0.thinking = savedLevel($0.thinking, for: candidate)
                }
            }
    }

    /// Main's levels in Settings. With no model chosen, a level is saved with the model it's shown for.
    private var settingsLevels: [Option] {
        let unset = option(Self.piDefault, subtitle: "The model's own default", chosen: choice.thinking == nil) {
            $0.thinking = nil
        }
        let levels = (model?.thinking ?? []).map { level in
            option(Self.title(level), chosen: level == choice.thinking) {
                $0.model = $0.model ?? model.map { .exact($0.ref) }
                $0.thinking = level
            }
        }
        return (choice.model.map(needsLevel) == true ? [] : [unset]) + levels
    }

    /// Whether a file can only name `selection` with a level after it: it reads what follows the last colon as one
    /// (`openrouter/x:free`).
    private func needsLevel(_ selection: ModelSelection) -> Bool {
        isSettings && selection.qualifiedName.contains(":")
    }

    /// The level saved with `candidate`: `level` as it is, or, for a model the files can't name without one, a level it
    /// supports.
    private func savedLevel(_ level: ThinkingLevel?, for candidate: ModelOption) -> ThinkingLevel? {
        guard needsLevel(.exact(candidate.ref)) else { return level }
        return ModelList.clamp(
            level ?? candidate.defaultThinking ?? list.defaults.thinking, to: candidate.thinking)
    }

    /// What a settings row shows: the profile's name, or Main's model and level, named as an earlier list did.
    static func settingLabel(_ choice: ModelChoice, profile: String?, names: ModelNames) -> String {
        if let profile { return profile }
        guard let model = choice.model else { return piDefault }
        let name = names.name(of: model) ?? model.qualifiedName
        return choice.thinking.map { "\(name) / \(title($0))" } ?? name
    }

    /// Following the configured default, for a chat: what the default is now, and, when the chat follows it but its
    /// running conversation is on another model, when it takes it.
    var followedDefault: Option? {
        guard let chat else { return nil }
        let configured = chat.models.default
        let follows: Bool
        switch chat.models.chosen {
        case .default: follows = true
        case .own: follows = false
        }
        // What the configuration leaves unset is pi's own default: a list from before the chat runs names it, and a live
        // one, which is the running pi's, carries the host's answer.
        var shown = configured
        if isLive {
            shown.model = configured.model ?? list.chatDefault.map { .exact($0.model) }
            shown.thinking = configured.thinking ?? list.chatDefault?.thinking
        } else {
            let effective = list.effective(configured)
            shown.model = configured.model ?? effective.model.map { .exact($0.ref) }
            shown.thinking = effective.thinking
        }
        var subtitle = summary(shown, unset: Self.piDefault)
        if follows, isLive, !runs(shown) {
            subtitle += chat.rotates ? ", from next conversation" : ", from next restart"
        }
        return Option(
            id: "default", title: "Default", subtitle: subtitle, chosen: follows, unavailable: unavailable(shown),
            choice: shown)
    }

    /// The project's profiles, by name: each applies its whole choice. A live session can't take one naming a model
    /// its pi doesn't have: it's shown, but can't be chosen. None is checked while the chat follows the default. A
    /// profile in Settings has none: it can't name another.
    var profiles: [Option] {
        switch source {
        case .settings(.profile): return []
        case .settings(.defaults), .draft, .firstRun, .chat, .live: break
        }
        return list.profiles.sorted { $0.key < $1.key }.map { name, profile in
            Option(
                id: "profile:" + name, title: name, subtitle: summary(profile, unset: profileUnset),
                chosen: followedDefault?.chosen != true && applied(name, profile),
                unavailable: unavailable(profile), choice: profile)
        }
    }

    static let piDefault = "Pi Default"

    /// What a profile leaves unset: a live session keeps what it has.
    var profileUnset: String { isLive ? "Current" : Self.piDefault }

    /// The highlighted profile's or default's breakdown: each agent and what it sets for it (`unset` for what it
    /// doesn't). Titles only before a session runs (a live session's title is made).
    func breakdown(_ profile: ModelChoice, unset: String) -> [(agent: Agent, text: String)] {
        let main = "\(profile.model.map(name) ?? unset) · \(profile.thinking.map(Self.title) ?? unset)"
        let reviewer: String
        switch profile.reviewer {
        case .follow(let level): reviewer = "Follows Main" + (level.map { " · \(Self.title($0))" } ?? "")
        case .fixed(let model, let level): reviewer = "\(name(model)) · \(level.map(Self.title) ?? "Pi Default")"
        }
        let rows: [(agent: Agent, text: String)] = [(.main, main), (.reviewer, reviewer)]
        if isLive { return rows }
        return rows + [(.titles, profile.titles.map(titlesName) ?? "Pi Default")]
    }

    /// Main's model and level as a control shows them.
    struct Shown: Equatable {
        let model: String
        /// Nil until it's known.
        let level: ThinkingLevel?

        /// A select's: `Claude Opus / High`.
        var label: String { level.map { "\(model) / \(ModelMenu.title($0))" } ?? model }

        /// Where there's little room: `Opus · High`.
        var shortLabel: String {
            let name = ModelNames.short(model)
            return level.map { "\(name) · \(ModelMenu.title($0))" } ?? name
        }
    }

    /// Main's model name (`modelName`), and its level once known. Nil while nothing names the model yet (a spinner shows).
    static func shown(
        current: (model: ModelOption?, thinking: ThinkingLevel?)?, list: ModelControls.Load, choice: ModelChoice,
        remembered: String?
    ) -> Shown? {
        guard let name = modelName(current: current, list: list, choice: choice, remembered: remembered) else {
            return nil
        }
        let level: ThinkingLevel?
        if let current {
            level = current.thinking
        } else {
            switch list {
            case .loaded(let list): level = list.effective(choice).thinking
            case .idle, .loading, .failed: level = choice.thinking
            }
        }
        return Shown(model: name, level: level)
    }

    /// Main's model name: a live session's model; else the listed model the choice starts with; while the list loads,
    /// the name an earlier list gave it (`remembered`), never a configured name before a list says what it is. A chosen
    /// model no list names (or a failed load) shows its qualified name, the only name there is.
    static func modelName(
        current: (model: ModelOption?, thinking: ThinkingLevel?)?, list: ModelControls.Load, choice: ModelChoice,
        remembered: String?
    ) -> String? {
        let fallback = remembered ?? choice.model?.qualifiedName ?? "Default model"
        if let current { return current.model?.name ?? fallback }
        switch list {
        case .idle, .loading: return remembered
        case .loaded(let list): return list.effective(choice).model?.name ?? fallback
        case .failed: return fallback
        }
    }

    static func title(_ level: ThinkingLevel) -> String {
        switch level {
        case .off: "Off"
        case .minimal: "Minimal"
        case .low: "Low"
        case .medium: "Medium"
        case .high: "High"
        case .xhigh: "Extra high"
        case .max: "Max"
        }
    }

    private var isLive: Bool {
        switch source {
        case .live: true
        case .draft, .firstRun, .chat, .settings: false
        }
    }

    private func option(
        _ title: String, subtitle: String? = nil, chosen: Bool, change: (inout ModelChoice) -> Void
    ) -> Option {
        var next = choice
        change(&next)
        return Option(
            id: subtitle.map { "\(title)\n\($0)" } ?? title, title: title, subtitle: subtitle, chosen: chosen,
            choice: next, over: chat?.models.followed)
    }

    private func pattern(_ model: ModelOption) -> String { "\(model.provider)/\(model.id)" }

    /// A configured model's listed name, else the name configured.
    private func name(_ selection: ModelSelection) -> String {
        list.option(for: selection)?.name ?? selection.qualifiedName
    }

    /// A title pattern's listed model name (its thinking suffix dropped), else the pattern configured.
    private func titlesName(_ pattern: String) -> String {
        list.option(forTitles: pattern)?.name ?? pattern
    }

    /// A choice's line under its name: Main's model and level, `unset` for what it doesn't name.
    private func summary(_ profile: ModelChoice, unset: String) -> String {
        return "\(profile.model.map(name) ?? unset) · \(profile.thinking.map(Self.title) ?? unset)"
    }

    /// Whether a profile is what the prompt has: a new prompt's or a first run's choice is the profile itself; a live
    /// session's is its pi's model and level (what the profile leaves unset stays) and its reviewer. Settings' defaults
    /// name one.
    private func applied(_ name: String, _ profile: ModelChoice) -> Bool {
        switch source {
        case .settings: return name == self.profile
        case .draft, .firstRun, .chat: return profile == choice
        case .live: return runs(profile) && profile.reviewer == choice.reviewer
        }
    }

    /// Whether a live session's Main runs on what a choice names; what it leaves unset doesn't count.
    private func runs(_ choice: ModelChoice) -> Bool {
        let sameModel = choice.model.map { list.option(for: $0)?.ref == model?.ref } ?? true
        let sameLevel = choice.thinking.map { wanted in
            // pi clamps a level its model doesn't have.
            (model.map { ModelList.clamp(wanted, to: $0.thinking) } ?? wanted) == thinking
        }
        return sameModel && (sameLevel ?? true)
    }

    /// Why a live session can't take a profile, or the default: a model it names that the session's pi doesn't list.
    private func unavailable(_ profile: ModelChoice) -> String? {
        guard isLive else { return nil }
        var models = [profile.model].compactMap { $0 }
        if case .fixed(let reviewer, _) = profile.reviewer { models.append(reviewer) }
        let missing = models.filter { list.option(for: $0) == nil }.map(\.qualifiedName)
        guard !missing.isEmpty else { return nil }
        return "Not in this session: \(missing.joined(separator: ", "))"
    }
}
