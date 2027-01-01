import Foundation
import Testing

@testable import PitonKit

/// The defaults' models as the host sends them, sent back in the same form.
@Test func settingModelsReadAndWriteTheHostsForm() throws {
    let work = #"{"kind":"profile","name":"work","choice":{"model":"p/a","reviewers":[{"kind":"follow"}]}}"#
    let own = #"{"kind":"own","choice":{"thinking":"high","model":"p/a","reviewers":[{"kind":"follow"}]}}"#
    let named = try JSONDecoder().decode(JSON.self, from: Data(work.utf8))
    let profile = try #require(SettingModels(named))
    #expect(profile == .profile(name: "work", choice: ModelChoice(model: .pattern("p/a"))))
    #expect(profile.profile == "work" && profile.json == named)
    let whole = try JSONDecoder().decode(JSON.self, from: Data(own.utf8))
    let models = try #require(SettingModels(whole))
    #expect(models == .own(ModelChoice(model: .pattern("p/a"), thinking: .high)))
    #expect(models.profile == nil && models.json == whole)
    #expect(SettingModels(.null) == nil, "unset")
}

/// A choice's title is the host's, else its name capitalized.
@Test func choiceTitles() throws {
    let json = #"[{"name":"new_worker","title":"New Worker"},{"name":"source"}]"#
    let choices = try JSONDecoder().decode([SettingChoice].self, from: Data(json.utf8))
    #expect(choices.map(\.title) == ["New Worker", "Source"])
}
