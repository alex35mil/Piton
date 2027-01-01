import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit
@testable import PitonUI

private let profilesList = """
    {
      "providers":["p"],
      "models":[
        {"provider":"p","id":"a","name":"A","thinking":["off","high"],"default_thinking":"high"},
        {"provider":"p","id":"b","name":"B","thinking":["off","medium","high","xhigh"]}
      ],
      "default":{"model":{"provider":"p","id":"a"},"thinking":"high"},
      "profiles":{
        "work":{"model":{"provider":"p","id":"a"},"thinking":"off","reviewers":[{"kind":"follow","thinking":"high"}],"titles":"p/title"},
        "mixed":{"model":"p/a","thinking":"high","reviewers":[{"kind":"fixed","model":"p/b","thinking":"xhigh"}],"titles":"p/b"}
      }
    }
    """

private func decodeList(_ json: String) throws -> ModelList {
    try JSONDecoder().decode(ModelList.self, from: Data(json.utf8))
}

private func menu(
    _ list: ModelList, _ choice: ModelChoice, source: ModelSource? = nil, chat: ModelMenu.ChatDefault? = nil
) -> ModelMenu {
    let effective = list.effective(choice)
    return ModelMenu(
        source: source ?? .draft(NewSession(project: .at("/p/app")).target), choice: choice, list: list,
        model: effective.model, thinking: effective.thinking, chat: chat)
}

private func chatDefault(
    _ chosen: ChatModels, default configured: ModelChoice, subject: ChatSubject = .project(.at("/p"))
) -> ModelMenu.ChatDefault {
    .init(ChatEntry(chat: 1, subject: subject, name: "p's agent", models: .init(chosen: chosen, default: configured)))
}

private func spot(_ agent: ModelMenu.Agent, _ setting: ModelMenu.Setting) -> ModelMenu.Spot {
    ModelMenu.Spot(agent: agent, setting: setting)
}

private func option(_ menu: ModelMenu, _ agent: ModelMenu.Agent, _ setting: ModelMenu.Setting, _ title: String) throws
    -> ModelMenu.Option
{
    try #require(menu.options(spot(agent, setting)).first { $0.title == title })
}

@Test func agentsAndSettingsFollowTheSource() throws {
    let list = try decodeList(profilesList)
    let draft = menu(list, .defaults)
    #expect(draft.agents == [.main, .reviewer])
    #expect(draft.settings(.main) == [.model, .thinking])
    #expect(draft.profiles.map(\.title) == ["mixed", "work"])
    let failed = SessionState.failed(run: .first, step: .title, error: .title, message: "boom")
    let retry = menu(list, .defaults, source: .firstRun(1, failed))
    #expect(retry.agents == [.main, .reviewer, .titles])
    #expect(retry.settings(.titles) == [.model], "titles have no level")
    #expect(retry.profiles.count == 2, "a retry offers profiles too")
    #expect(menu(list, .defaults, source: .live(1)).agents == [.main, .reviewer])
}

@Test func valuesSayWhatEachAgentHasAndWhatItInherits() throws {
    let list = try decodeList(profilesList)
    let plain = menu(list, .defaults)
    #expect(plain.value(spot(.main, .model)) == .init(text: "A"))
    #expect(plain.value(spot(.main, .thinking)) == .init(text: "High"))
    #expect(plain.value(spot(.reviewer, .model)) == .init(text: "Follows Main", inherited: true))
    #expect(plain.value(spot(.reviewer, .thinking)) == .init(text: "As Main", inherited: true))
    let fixed = menu(list, ModelChoice(reviewer: .fixed(.pattern("p/b"), nil)))
    #expect(fixed.value(spot(.reviewer, .model)) == .init(text: "B"))
    #expect(fixed.value(spot(.reviewer, .thinking)) == .init(text: "Pi Default", inherited: true))
    let failed = SessionState.failed(run: .first, step: .title, error: .title, message: "boom")
    #expect(
        menu(list, .defaults, source: .firstRun(1, failed)).value(spot(.titles, .model))
            == .init(text: "Pi Default", inherited: true))
}

@Test func profileThenReviewerLevelKeepsMainAndTitles() throws {
    let list = try decodeList(profilesList)
    let profiles = menu(list, .defaults).profiles
    #expect(profiles.map(\.subtitle) == ["A · High", "A · Off"])
    #expect(profiles.allSatisfy { !$0.chosen })
    let mixed = profiles[0].choice
    let applied = menu(list, mixed)
    #expect(applied.profiles[0].chosen)
    #expect(
        applied.breakdown(mixed, unset: applied.profileUnset).map(\.text) == ["A · High", "B · Extra high", "B"])
    let lowered = try option(applied, .reviewer, .thinking, "Medium").choice
    #expect(lowered.reviewer == .fixed(.pattern("p/b"), .medium))
    #expect(lowered.model == mixed.model && lowered.thinking == mixed.thinking && lowered.titles == mixed.titles)
    #expect(ModelMenu.shown(current: nil, list: .loaded(list), choice: lowered, remembered: nil)?.label == "A / High")
}

@Test func optionsApplyCompleteChoicesAndPinDisplayedDefaults() throws {
    let list = try decodeList(profilesList)
    let plain = menu(list, .defaults)
    let main = plain.options(spot(.main, .model))
    #expect(main[0].chosen && main[0].choice.model == .exact(list.models[0].ref))
    let high = try option(plain, .main, .thinking, "High")
    #expect(high.chosen && high.choice.thinking == .high)
    #expect(try option(plain, .reviewer, .model, "Follow Main").chosen)
    #expect(try option(plain, .reviewer, .thinking, "High").choice.reviewer == .follow(.high))

    let fixed = try option(plain, .reviewer, .model, "A").choice
    #expect(fixed.reviewer == .fixed(.exact(list.models[0].ref), nil))
    let fixedMenu = menu(list, fixed)
    #expect(try option(fixedMenu, .reviewer, .thinking, "Pi Default").chosen)
    let pinned = try option(fixedMenu, .reviewer, .thinking, "High").choice
    #expect(pinned.reviewer == .fixed(.exact(list.models[0].ref), .high))
    // Picking the same reviewer model again keeps its level; Follow Main drops the fixed model.
    let again = menu(list, pinned)
    #expect(try option(again, .reviewer, .model, "A").choice.reviewer == pinned.reviewer)
    #expect(try option(again, .reviewer, .model, "Follow Main").choice.reviewer == .follow(nil))
    #expect(menu(list, .defaults).options(spot(.titles, .thinking)).isEmpty)
}

@Test func configuredNamesSurviveThinkingEditsAndPicksKeepProviderBoundaries() throws {
    let short = ModelOption(provider: "p", id: "team/a", name: "Short", thinking: [.off])
    let long = ModelOption(provider: "p/team", id: "a", name: "Long", thinking: [.off, .high])
    let list = ModelList(
        providers: ["p", "p/team"], models: [short, long], defaults: .init(model: nil, thinking: .off))
    let input = #"{"model":"p/team/a","reviewers":[{"kind":"fixed","model":"P/team/a","thinking":"high"}]}"#
    let choice = try JSONDecoder().decode(ModelChoice.self, from: Data(input.utf8))
    #expect(list.effective(choice).model == long)
    let signedOut = ModelList(providers: ["p", "p/team"], models: [short], defaults: list.defaults)
    #expect(signedOut.effective(choice).model == nil)
    let excluded = ModelList(providers: ["p"], models: [short], defaults: list.defaults)
    #expect(excluded.effective(choice).model == short)
    let shown = menu(list, choice)
    #expect(shown.options(spot(.main, .thinking))[1].choice.model == .pattern("p/team/a"))
    #expect(shown.options(spot(.reviewer, .thinking))[1].choice.reviewer == .fixed(.pattern("P/team/a"), .off))
    let reviewers = shown.options(spot(.reviewer, .model))
    #expect(reviewers[2].chosen)
    #expect(reviewers[2].choice.reviewer == .fixed(.exact(long.ref), .high))
    #expect(reviewers[1].choice.reviewer == .fixed(.exact(short.ref), nil))
    let picked = shown.options(spot(.main, .model))[0].choice
    #expect(list.effective(picked).model == short)
    let roundTrip = try JSONDecoder().decode(ModelChoice.self, from: JSONEncoder().encode(picked))
    #expect(roundTrip.model == .exact(short.ref))
    #expect(roundTrip.reviewer == choice.reviewer)
}

/// A live session takes a profile whole: its breakdown leaves Titles out, it matches what the session has, and it
/// can't be chosen when it names a model the session's pi doesn't list.
@Test func liveProfilesMatchTheSessionAndRefuseMissingModels() throws {
    let list = try decodeList(profilesList)
    let narrow = try decodeList(
        profilesList.replacingOccurrences(of: #""default_thinking":"high"},"#, with: #""default_thinking":"high"}"#)
            .split(separator: "\n").filter { !$0.contains(#""id":"b""#) }.joined(separator: "\n"))
    #expect(narrow.models.count == 1 && narrow.profiles.count == 2)
    func live(_ list: ModelList, reviewer: Reviewer) -> ModelMenu {
        ModelMenu(
            source: .live(1), choice: ModelChoice(reviewer: reviewer), list: list, model: list.models[0],
            thinking: .high)
    }
    let session = live(list, reviewer: .fixed(.pattern("p/b"), .xhigh))
    #expect(session.profiles[0].chosen && session.profiles[0].unavailable == nil)
    #expect(!session.profiles[1].chosen)
    #expect(
        session.breakdown(session.profiles[0].choice, unset: session.profileUnset).map(\.agent) == [.main, .reviewer])
    let missing = live(narrow, reviewer: .follow(nil)).profiles
    #expect(missing[0].unavailable == "Not in this session: p/b")
    #expect(missing[1].unavailable == nil)
}

/// A chat's Default row names what the default is now and is checked while the chat follows it, even when a profile
/// is the same choice; a session that isn't a chat's has no such row.
@Test func aChatsDefaultRowSaysWhatItFollows() throws {
    let list = try decodeList(profilesList)
    #expect(menu(list, .defaults).followedDefault == nil)
    let mixed = try #require(list.profiles["mixed"])
    let following = menu(list, mixed, source: .chat(1), chat: chatDefault(.default, default: mixed))
    let row = try #require(following.followedDefault)
    #expect(row.title == "Default" && row.subtitle == "A · High" && row.chosen && row.unavailable == nil)
    #expect(following.profiles.allSatisfy { !$0.chosen }, "the chat follows the default, not a profile")

    let own = menu(list, mixed, source: .chat(1), chat: chatDefault(.own(mixed), default: ModelChoice(thinking: .off)))
    #expect(own.followedDefault?.chosen == false)
    #expect(own.followedDefault?.subtitle == "A · Off", "pi's default model, at the default's level")
    #expect(own.profiles[0].chosen)
}

/// A pick says which default its other parts are from, the one of the menu it's picked in: a dialog that was open while the
/// default changed doesn't name the one from when it opened.
@MainActor
@Test func aPickNamesTheDefaultItChangesAPartOf() throws {
    let list = try decodeList(profilesList)
    let before = ModelChoice(model: .pattern("p/a"), thinking: .high, reviewer: .follow(.high))
    let after = ModelChoice(model: .pattern("p/a"), thinking: .high)
    var picks: [ModelPick] = []
    let dialog = ModelDialog(
        place: .list(spot(.main, .thinking)),
        menu: menu(list, before, source: .chat(1), chat: chatDefault(.default, default: before)),
        choose: { picks.append($0) }, close: {})
    let now = menu(list, after, source: .chat(1), chat: chatDefault(.default, default: after))
    dialog.menu = now
    dialog.pick(try option(now, .main, .thinking, "Off"), closing: false)
    #expect(picks.last?.over == after && picks.last?.choice.reviewer == .follow(nil))
    // Its own models, chosen elsewhere meanwhile: nothing's followed.
    let own = menu(list, after, source: .chat(1), chat: chatDefault(.own(after), default: before))
    dialog.pick(try option(own, .main, .thinking, "Off"), closing: false)
    #expect(picks.last?.over == nil)
}

/// A running conversation stays on its model when the default changes: the row says when the chat takes the new one. A
/// default its pi doesn't have can't be chosen now.
@Test func aRunningChatsDefaultRowSaysWhenItApplies() throws {
    let list = try decodeList(profilesList)
    // The host's answer for what the configuration leaves unset.
    let answered = try decodeList(
        profilesList.replacingOccurrences(
            of: #""profiles":{"#,
            with: #""chat_default":{"model":{"provider":"p","id":"b"},"thinking":"medium"},"profiles":{"#))
    func live(
        _ chosen: ChatModels, _ configured: ModelChoice, subject: ChatSubject = .project(.at("/p")),
        in list: ModelList = list
    ) -> ModelMenu.Option? {
        ModelMenu(
            source: .live(1), choice: .defaults, list: list, model: list.models[0], thinking: .high,
            chat: chatDefault(chosen, default: configured, subject: subject)
        ).followedDefault
    }
    let changed = ModelChoice(model: .pattern("p/b"), thinking: .medium)
    let epic = ChatSubject.parent(.at("/p"), item: SessionItem(id: "github:o/r#1", reference: "#1", title: "Epic"))
    #expect(live(.default, changed)?.subtitle == "B · Medium, from next conversation")
    #expect(live(.default, changed, subject: epic)?.subtitle == "B · Medium, from next restart")
    #expect(live(.own(.defaults), changed)?.subtitle == "B · Medium", "not followed: nothing's coming")
    #expect(live(.default, ModelChoice(model: .pattern("p/a"), thinking: .high))?.subtitle == "A · High")
    #expect(
        live(.default, .defaults, in: answered)?.subtitle == "B · Medium, from next conversation",
        "nothing's configured: pi's own default, named")
    #expect(live(.default, .defaults)?.subtitle == "Pi Default · Pi Default", "the host couldn't say")
    let missing = ModelChoice(model: .pattern("p/gone"))
    #expect(live(.default, missing)?.unavailable == "Not in this session: p/gone")
}

/// Changing one part in a running chat keeps the others as they're shown: the model and level pi runs with, and the
/// chat's reviewer.
@Test func editingARunningChatKeepsWhatItShows() throws {
    let list = try decodeList(profilesList)
    let changed = ModelChoice(model: .pattern("p/b"), thinking: .medium, reviewer: .follow(.high), titles: "p/t")
    let models = ChatModelsView(chosen: .default, default: changed)
    let base = models.choice(running: list.models[0], thinking: .high)
    #expect(
        base == ModelChoice(model: .exact(list.models[0].ref), thinking: .high, reviewer: .follow(.high), titles: "p/t")
    )
    #expect(models.choice(running: nil, thinking: nil) == changed, "before its state arrives")
    let edited = try option(menu(list, base, source: .live(1)), .reviewer, .model, "B").choice
    #expect(edited.model == base.model && edited.thinking == base.thinking && edited.titles == base.titles)
}

/// The default is a stop between the agents and the profiles; ↩ follows it and closes, and one the session can't run
/// does nothing.
@MainActor
@Test func theDialogFollowsTheDefault() throws {
    let list = try decodeList(profilesList)
    var followed = 0
    var closed = 0
    let own = chatDefault(.own(.defaults), default: ModelChoice(model: .pattern("p/b")))
    let dialog = ModelDialog(
        place: .overview, menu: menu(list, .defaults, source: .chat(1), chat: own),
        choose: { _ in Issue.record("following isn't a choice") }, follow: { followed += 1 }, close: { closed += 1 })
    #expect(dialog.press(KeyChord(.down)) && dialog.press(KeyChord(.down)))
    #expect(dialog.isFocused(.followedDefault))
    #expect(dialog.press(KeyChord(.return)) && followed == 1 && closed == 1)
    #expect(dialog.press(KeyChord(.down)) && dialog.isFocused(.profile("profile:mixed")))
    dialog.menu = menu(
        list, .defaults, source: .live(1),
        chat: chatDefault(.own(.defaults), default: ModelChoice(model: .pattern("p/x"))))
    dialog.activate(.followedDefault)
    #expect(followed == 1 && closed == 1, "a model this session doesn't have")
}

/// The dialog's places and keys: the overview moves by row and cell and opens a cell's list; a pick returns to the
/// overview where it left, a closing pick (⌘↩) closes, ← and Esc go back; ↩ on a profile applies it and closes. (A
/// list's ↑↓, ↩, ⌘↩, and search are its `PitonMenuList`'s.)
@MainActor
@Test func dialogStepsBetweenTheOverviewAndASettingsList() throws {
    let list = try decodeList(profilesList)
    var choice = ModelChoice.defaults
    var closed = 0
    let dialog = ModelDialog(
        place: .overview, menu: menu(list, choice), choose: { choice = $0.choice }, close: { closed += 1 })
    #expect(dialog.isFocused(.cell(spot(.main, .model))))
    #expect(dialog.press(KeyChord(.right)) && dialog.isFocused(.cell(spot(.main, .thinking))))
    #expect(dialog.press(KeyChord(.down)) && dialog.isFocused(.cell(spot(.reviewer, .thinking))))
    #expect(dialog.press(KeyChord(.return)) && dialog.place == .list(spot(.reviewer, .thinking)))
    #expect(!dialog.press(KeyChord(.down)), "a list's own keys are the menu list's")
    dialog.pick(try option(menu(list, choice), .reviewer, .thinking, "High"), closing: false)
    #expect(choice.reviewer == .follow(.high))
    #expect(dialog.place == .overview && dialog.isFocused(.cell(spot(.reviewer, .thinking))), "back where it left")
    #expect(closed == 0)

    // ← only goes back with nothing typed; a closing pick closes.
    dialog.menu = menu(list, choice)
    dialog.open(spot(.main, .model))
    dialog.query = "b"
    #expect(!dialog.press(KeyChord(.left)), "← moves the caret while something's typed")
    dialog.pick(try option(menu(list, choice), .main, .model, "B"), closing: true)
    #expect(choice.model == .exact(list.models[1].ref) && closed == 1)

    // Esc goes back from a list, and closes from the overview.
    dialog.open(spot(.main, .thinking))
    #expect(dialog.query.isEmpty, "a list opens with nothing typed")
    #expect(dialog.press(KeyChord(.escape)) && dialog.place == .overview && closed == 1)
    #expect(dialog.press(KeyChord(.escape)) && closed == 2)

    // ↓ past the agents reaches the profiles; ↩ applies one and closes.
    dialog.menu = menu(list, .defaults)
    #expect(dialog.press(KeyChord(.down)) && dialog.press(KeyChord(.down)))
    #expect(dialog.isFocused(.profile("profile:mixed")))
    #expect(dialog.press(KeyChord(.return)))
    #expect(choice == list.profiles["mixed"] && closed == 3)
}

/// A shortcut opens straight into Main's list, even before the models load; going back lands on that cell.
@MainActor
@Test func aShortcutOpensMainsListAndGoesBackToItsCell() throws {
    let list = try decodeList(profilesList)
    let dialog = ModelDialog(place: .list(spot(.main, .thinking)), menu: nil, choose: { _ in }, close: {})
    #expect(dialog.place == .list(spot(.main, .thinking)))
    dialog.menu = menu(list, .defaults)
    #expect(dialog.press(KeyChord(.left)) && dialog.isFocused(.cell(spot(.main, .thinking))))
}

/// Settings edits every agent, and each part of Main can be left to pi. A level needs a model in the file, so choosing one
/// saves the model it's shown for, and leaving the model to pi leaves the level too.
@Test func settingsLeaveMainToPiAndSaveLevelsWithTheirModel() throws {
    let list = try decodeList(profilesList)
    let plain = menu(list, .defaults, source: .settings(.profile))
    #expect(plain.agents == [.main, .reviewer, .titles])
    #expect(plain.profiles.isEmpty, "a profile can't name another")
    #expect(plain.value(spot(.main, .model)) == .init(text: "Pi Default", inherited: true))
    #expect(plain.value(spot(.main, .thinking)) == .init(text: "Pi Default", inherited: true))
    #expect(plain.options(spot(.main, .model)).filter(\.chosen).map(\.title) == ["Pi Default"])
    #expect(plain.options(spot(.main, .thinking)).filter(\.chosen).map(\.title) == ["Pi Default"])
    let level = try option(plain, .main, .thinking, "High").choice
    #expect(level.model == .exact(list.models[0].ref) && level.thinking == .high)

    let picked = try option(plain, .main, .model, "B").choice
    #expect(picked.model == .exact(list.models[1].ref) && picked.thinking == nil)
    let set = menu(list, level, source: .settings(.profile))
    #expect(try option(set, .main, .model, "B").choice.thinking == .high, "another model keeps the level")
    #expect(try option(set, .main, .model, "Pi Default").choice == .defaults)
    #expect(try option(set, .main, .thinking, "Pi Default").choice.model == level.model)
}

/// A file reads what follows a name's last colon as a level, so such a model is saved with one, as Main and as Reviewer.
@Test func settingsSaveAColonModelWithALevel() throws {
    let free = ModelOption(provider: "openrouter", id: "x:free", name: "Free", thinking: [.off, .low])
    let list = ModelList(
        providers: ["openrouter"], models: [free], defaults: .init(model: nil, thinking: .high))
    let plain = menu(list, .defaults, source: .settings(.profile))
    let main = try option(plain, .main, .model, "Free").choice
    #expect(main.model == .exact(free.ref) && main.thinking == .low, "pi's level, within the model's")
    let reviewer = try option(plain, .reviewer, .model, "Free").choice
    #expect(reviewer.reviewer == .fixed(.exact(free.ref), .low))
    #expect(
        menu(list, main, source: .settings(.profile)).options(spot(.main, .thinking)).map(\.title) == ["Off", "Low"])
    #expect(
        menu(list, reviewer, source: .settings(.profile)).options(spot(.reviewer, .thinking)).map(\.title)
            == ["Off", "Low"])
    // A prompt box's choice isn't written to a file: it names no level it wasn't given.
    #expect(
        try option(menu(list, .defaults), .reviewer, .model, "Free").choice.reviewer == .fixed(.exact(free.ref), nil))
}

/// Settings' defaults name a profile: it's the checked one whatever others set, and picking one says its name.
@MainActor
@Test func settingsDefaultsPickAProfileByName() throws {
    let list = try decodeList(profilesList)
    let mixed = try #require(list.profiles["mixed"])
    func defaults(_ profile: String?) -> ModelMenu {
        ModelMenu(
            source: .settings(.defaults), choice: mixed, list: list, model: list.models[0], thinking: .high,
            profile: profile)
    }
    #expect(defaults("mixed").profiles.map(\.chosen) == [true, false])
    #expect(defaults(nil).profiles.allSatisfy { !$0.chosen }, "the same models, but its own")
    var picks: [ModelPick] = []
    let dialog = ModelDialog(place: .overview, menu: defaults(nil), choose: { picks.append($0) }, close: {})
    dialog.activate(.profile("profile:mixed"))
    let edited = try option(defaults("mixed"), .main, .thinking, "Off")
    dialog.pick(edited, closing: false)
    #expect(picks == [.profile(name: "mixed", choice: mixed), .models(edited.choice)])

    var names = ModelNames()
    #expect(ModelMenu.settingLabel(mixed, profile: "mixed", names: names) == "mixed")
    #expect(ModelMenu.settingLabel(mixed, profile: nil, names: names) == "p/a / High")
    names.remember(list, project: nil)
    #expect(ModelMenu.settingLabel(mixed, profile: nil, names: names) == "A / High")
    #expect(ModelMenu.settingLabel(.defaults, profile: nil, names: names) == "Pi Default")
}

/// A profile's dialog stays open over several picks, each sent: the last one puts back what the row had when it opened.
@MainActor
@Test func aProfilesDialogSendsAPickThatUndoesTheLast() throws {
    let list = try decodeList(profilesList)
    let setting = Setting(
        key: "models.profiles", scope: .project, value: .null,
        location: .entries([SettingEntry(entry: "new", value: ModelChoice.defaults.json, placement: .shared)]),
        valueType: .modelProfiles, applies: .live,
        place: SettingPlace(section: .sessions, subsection: "Model Profiles", advanced: false), title: "Profiles",
        description: nil, warning: nil)
    let entries = try #require(SettingEntries(setting))
    var sent: [SettingEntryChange?] = []
    let dialog = ModelDialog(
        place: .overview, menu: menu(list, .defaults, source: .settings(.profile)),
        choose: { sent.append(entries.setModels(entries.rows[0], to: $0.choice)?.change) }, close: {})
    let picked = try option(menu(list, .defaults, source: .settings(.profile)), .main, .model, "B")
    dialog.pick(picked, closing: false)
    let undone = try option(menu(list, picked.choice, source: .settings(.profile)), .main, .model, "Pi Default")
    dialog.pick(undone, closing: false)
    #expect(sent == [.set(picked.choice.json), .set(ModelChoice.defaults.json)])
}

/// The label never shows a configured name before a list says which model it is: it names what an earlier list named,
/// and shows nothing (a spinner) when no list has yet. The level follows once known.
@Test func labelWaitsForTheListAndNamesWhatItCan() {
    let opus = ModelOption(provider: "claude-code", id: "opus", name: "Opus", thinking: [.off, .high])
    let list = ModelList(
        providers: ["claude-code"], models: [opus], defaults: .init(model: nil, thinking: .off))
    let configured = ModelChoice(model: .pattern("claude-code/opus"))
    let unlisted = ModelChoice(model: .pattern("other/model"))
    func label(_ load: ModelControls.Load, _ choice: ModelChoice, remembered: String? = nil) -> String? {
        ModelMenu.shown(current: nil, list: load, choice: choice, remembered: remembered)?.label
    }
    #expect(label(.idle, configured) == nil)
    #expect(label(.loading, configured) == nil)
    #expect(label(.loading, configured, remembered: "Opus") == "Opus")
    #expect(label(.loading, ModelChoice(model: configured.model, thinking: .high), remembered: "Opus") == "Opus / High")
    #expect(label(.loaded(list), configured) == "Opus / Off")
    #expect(label(.loaded(list), unlisted) == "other/model / Off")
    #expect(label(.loaded(list), .defaults) == "Default model / Off")
    #expect(label(.failed("offline"), configured) == "claude-code/opus")
    #expect(label(.failed("offline"), configured, remembered: "Opus") == "Opus")
    #expect(label(.failed("offline"), .defaults) == "Default model")
    // A live session's own model shows before its list ever loads; a live state without one keeps the remembered name.
    #expect(
        ModelMenu.shown(current: (opus, .high), list: .idle, choice: .defaults, remembered: nil)?.label == "Opus / High"
    )
    #expect(ModelMenu.shown(current: (nil, nil), list: .idle, choice: configured, remembered: "Opus")?.label == "Opus")
    // A live session before its state comes: nothing names it (it passes no remembered name), so the spinner shows.
    #expect(ModelMenu.shown(current: nil, list: .idle, choice: .defaults, remembered: nil)?.label == nil)
}

/// Where there's little room, a name loses what says whose it is, and nothing that tells two models apart.
@Test(arguments: [
    ("Claude Opus", "Opus"), ("Claude Opus 4.5 (latest)", "Opus 4.5"), ("Anthropic: Claude Sonnet 4.5", "Sonnet 4.5"),
    ("GPT-5.2 Codex", "GPT-5.2 Codex"), ("claude-code/opus", "opus"), ("Default model", "Default model"),
    ("Claude ", "Claude "),
])
func aModelsShortName(name: String, short: String) {
    #expect(ModelNames.short(name) == short)
    #expect(ModelMenu.Shown(model: name, level: .high).shortLabel == "\(short) · High")
    #expect(ModelMenu.Shown(model: name, level: nil).shortLabel == short)
}
