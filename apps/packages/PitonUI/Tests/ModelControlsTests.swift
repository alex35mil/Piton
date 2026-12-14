import Foundation
import PitonKit
import Testing

@testable import PitonUI

@Test func promptTabsApplyCompleteChoicesAndPinDisplayedDefaults() throws {
    let list = try JSONDecoder().decode(
        ModelList.self,
        from: Data(
            """
            {
              "providers":["p"], "models":[{"provider":"p","id":"a","name":"A","thinking":["off","high"],"default_thinking":"high"}],
              "default":{"model":{"provider":"p","id":"a"},"thinking":"high"},
              "profiles":{"work":{"model":{"provider":"p","id":"a"},"thinking":"off","reviewer":{"kind":"follow","thinking":"high"},"titles":"p/title"}}
            }
            """.utf8))
    func menu(_ choice: ModelChoice) -> ModelMenu {
        let effective = list.effective(choice)
        return ModelMenu(
            source: .draft(NewSession(project: "/p").target), choice: choice, list: list,
            model: effective.model, thinking: effective.thinking)
    }
    let initial = menu(.defaults)
    guard case .tabs(let models, .always) = initial.models, case .tabs(let levels, .never) = initial.levels else {
        Issue.record("only model tabs should have search")
        return
    }
    #expect(models.map { $0.0 } == ["Main", "Reviewer", "Profiles"])
    #expect(levels.map { $0.0 } == ["Main", "Reviewer"])
    #expect(models[0].1[0].highlighted == true)
    #expect(models[0].1[0].value.model == .exact(list.models[0].ref))
    #expect(levels[0].1[1].highlighted == true)
    #expect(levels[0].1[1].value.thinking == .high)
    let work = models[2].1[0].value
    #expect(
        work
            == ModelChoice(
                model: .exact(list.models[0].ref), thinking: .off, reviewer: .follow(.high), titles: "p/title"))
    guard case .tabs(let profiles, .always) = menu(work).models else {
        Issue.record("missing model tabs")
        return
    }
    let fixed = profiles[1].1[1].value
    guard case .tabs(let fixedLevels, .never) = menu(fixed).levels else {
        Issue.record("missing levels")
        return
    }
    let pinned = fixedLevels[1].1[2].value
    #expect(pinned.reviewer == .fixed(.exact(list.models[0].ref), .high))
    #expect(pinned.titles == work.titles && pinned.thinking == work.thinking)
    guard case .tabs(let edited, .always) = menu(pinned).models else {
        Issue.record("missing model tabs")
        return
    }
    #expect(edited[1].1[0].value.reviewer == .follow(nil))
    #expect(levels[1].1[2].value.reviewer == .follow(.high))
}

@Test func configuredNamesSurviveThinkingEditsAndPicksKeepProviderBoundaries() throws {
    let short = ModelOption(provider: "p", id: "team/a", name: "Short", thinking: [.off])
    let long = ModelOption(provider: "p/team", id: "a", name: "Long", thinking: [.off, .high])
    let list = ModelList(
        providers: ["p", "p/team"], models: [short, long], defaults: .init(model: nil, thinking: .off))
    let input = #"{"model":"p/team/a","reviewer":{"kind":"fixed","model":"P/team/a","thinking":"high"}}"#
    let choice = try JSONDecoder().decode(ModelChoice.self, from: Data(input.utf8))
    let effective = list.effective(choice)
    #expect(effective.model == long)
    let signedOut = ModelList(providers: ["p", "p/team"], models: [short], defaults: list.defaults)
    #expect(signedOut.effective(choice).model == nil)
    let excluded = ModelList(providers: ["p"], models: [short], defaults: list.defaults)
    #expect(excluded.effective(choice).model == short)
    let menu = ModelMenu(
        source: .draft(NewSession(project: "/p").target), choice: choice, list: list,
        model: effective.model, thinking: effective.thinking)
    guard case .tabs(let models, _) = menu.models, case .tabs(let levels, _) = menu.levels else {
        Issue.record("missing model or thinking tabs")
        return
    }
    #expect(levels[0].1[1].value.model == .pattern("p/team/a"))
    #expect(levels[1].1[1].value.reviewer == .fixed(.pattern("P/team/a"), .off))
    #expect(models[1].1[2].highlighted == true)
    #expect(models[1].1[2].value.reviewer == .fixed(.exact(long.ref), .high))
    #expect(models[1].1[1].value.reviewer == .fixed(.exact(short.ref), nil))
    let picked = models[0].1[0].value
    #expect(list.effective(picked).model == short)
    let roundTrip = try JSONDecoder().decode(ModelChoice.self, from: JSONEncoder().encode(picked))
    #expect(roundTrip.model == .exact(short.ref))
    #expect(roundTrip.reviewer == choice.reviewer)
}

/// The model select never shows a configured name before a list says which model it is: it names what an earlier list
/// named, and shows nothing (a spinner) when no list has yet.
@Test func modelLabelWaitsForTheListAndNamesWhatItCan() {
    let opus = ModelOption(provider: "claude-code", id: "opus", name: "Opus", thinking: [.off])
    let list = ModelList(
        providers: ["claude-code"], models: [opus], defaults: .init(model: nil, thinking: .off))
    let configured = ModelChoice(model: .pattern("claude-code/opus"))
    let unlisted = ModelChoice(model: .pattern("other/model"))
    func label(_ load: ModelControls.Load, _ choice: ModelChoice, remembered: String? = nil) -> String? {
        ModelMenu.label(current: nil, list: load, choice: choice, remembered: remembered)
    }
    #expect(label(.idle, configured) == nil)
    #expect(label(.loading, configured) == nil)
    #expect(label(.loading, configured, remembered: "Opus") == "Opus")
    #expect(label(.loaded(list), configured) == "Opus")
    #expect(label(.loaded(list), unlisted) == "other/model")
    #expect(label(.loaded(list), .defaults) == "Default model")
    #expect(label(.failed("offline"), configured) == "claude-code/opus")
    #expect(label(.failed("offline"), configured, remembered: "Opus") == "Opus")
    #expect(label(.failed("offline"), .defaults) == "Default model")
    // A live session's own model shows before its list ever loads; a live state without one keeps the remembered name.
    #expect(ModelMenu.label(current: (opus, .off), list: .idle, choice: .defaults, remembered: nil) == "Opus")
    #expect(ModelMenu.label(current: (nil, nil), list: .idle, choice: configured, remembered: "Opus") == "Opus")
    // A live session before its state comes: nothing names it (it passes no remembered name), so the spinner shows.
    #expect(ModelMenu.label(current: nil, list: .idle, choice: .defaults, remembered: nil) == nil)
}
