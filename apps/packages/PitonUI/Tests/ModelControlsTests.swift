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
              "models":[{"provider":"p","id":"a","name":"A","thinking":["off","high"],"default_thinking":"high"}],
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
    #expect(models[0].1[0].value.model == list.defaults.model)
    #expect(levels[0].1[1].highlighted == true)
    #expect(levels[0].1[1].value.thinking == .high)
    let work = models[2].1[0].value
    #expect(
        work == ModelChoice(model: list.defaults.model, thinking: .off, reviewer: .follow(.high), titles: "p/title"))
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
    #expect(pinned.reviewer == .fixed(list.models[0].ref, .high))
    #expect(pinned.titles == work.titles && pinned.thinking == work.thinking)
    guard case .tabs(let edited, .always) = menu(pinned).models else {
        Issue.record("missing model tabs")
        return
    }
    #expect(edited[1].1[0].value.reviewer == .follow(nil))
    #expect(levels[1].1[2].value.reviewer == .follow(.high))
}
