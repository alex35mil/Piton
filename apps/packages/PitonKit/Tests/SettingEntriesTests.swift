import Foundation
import Testing

@testable import PitonKit

private func setting(_ type: SettingValueType, _ entries: [SettingEntry], key: String = "sandbox.filesystem") -> Setting
{
    Setting(
        key: key, scope: .project, value: .null, location: .entries(entries), valueType: type, applies: .live,
        place: SettingPlace(section: .sandbox, subsection: "S", advanced: false), title: "K",
        description: nil, warning: nil)
}

private let access = SettingValueType.map(
    values: [SettingChoice("read"), SettingChoice("write"), SettingChoice("deny")], placeholder: "~/path")

private let login = SettingChoiceOption(
    key: "login", title: "Login", values: [SettingChoice("token"), SettingChoice("keychain")], default: "token")
private let presets = SettingValueType.choiceList(choices: [
    SettingListChoice("rust", description: "Cargo"), SettingListChoice("pi-claude-code", options: [login]),
    SettingListChoice("swift"),
])

/// A key in both files is two rows, the local one first and in effect, the shared one overridden; each change goes to
/// the row's own file.
@Test func mapRowsKeepTheirFile() throws {
    let model = try #require(
        SettingEntries(
            setting(
                access,
                [
                    SettingEntry(entry: "~/a", value: .string("write"), placement: .local),
                    SettingEntry(entry: "~/a", value: .string("read"), placement: .shared, overridden: .whole),
                    SettingEntry(entry: "~/b", value: .string("deny"), placement: .shared),
                ])))
    #expect(model.rows.map(\.id) == ["local.~/a", "shared.~/a", "shared.~/b"])
    #expect(model.rows.map(\.isOverridden) == [false, true, false])

    let shared = model.rows[1]
    #expect(model.setValue(shared, to: "write") == .init(entry: "~/a", file: .shared, change: .set(.string("write"))))
    #expect(model.setValue(shared, to: "read") == nil, "unchanged")
    #expect(model.remove(model.rows[0]) == .init(entry: "~/a", file: .local, change: .remove))
    #expect(model.rename(model.rows[2], to: " ~/c ") == .init(entry: "~/b", file: .shared, change: .rename("~/c")))
    #expect(model.rename(model.rows[2], to: "~/a") == nil, "taken in the shared file")
    #expect(model.rename(model.rows[2], to: "  ") == nil)
    // Moving a key to a file that has it already would merge two rows: refused; the other way it's a move.
    #expect(model.move(shared, to: .local) == nil)
    #expect(model.move(model.rows[2], to: .local) == .init(entry: "~/b", file: .shared, change: .move))
    #expect(model.add("~/new") == .init(entry: "~/new", file: .shared, change: .set(.string("read"))))
    #expect(model.add("~/b") == nil, "already in the shared file")
}

/// Profiles: a new one sets nothing, a row's models are written whole in its own file, and its name can change.
@Test func profileRowsSetTheirModels() throws {
    let work = ModelChoice(model: .pattern("p/a"), thinking: .high)
    let model = try #require(
        SettingEntries(
            setting(
                .modelProfiles, [SettingEntry(entry: "work", value: work.json, placement: .local)],
                key: "models.profiles")))
    let row = model.rows[0]
    #expect(row.models == work)
    #expect(
        model.setModels(row, to: .defaults)
            == .init(entry: "work", file: .local, change: .set(ModelChoice.defaults.json)))
    #expect(model.rename(row, to: "job") == .init(entry: "work", file: .local, change: .rename("job")))
    #expect(model.add("home") == .init(entry: "home", file: .shared, change: .set(ModelChoice.defaults.json)))
}

/// Flags: one is added by its name, for the host to make its key; renaming or recoloring one writes its value under the
/// key it has.
@Test func flagRowsKeepTheirKey() throws {
    let flag = { (name: String, color: String) in
        JSON.object(["name": .string(name), "color": .string(color)])
    }
    let model = try #require(
        SettingEntries(
            setting(
                .flags(colors: [SettingChoice("red"), SettingChoice("yellow")]),
                [
                    SettingEntry(entry: "on_hold", value: flag("On Hold", "yellow"), placement: .local),
                    SettingEntry(entry: "blocked", value: flag("Stuck", "red"), placement: .shared),
                ], key: "sessions.flags")))
    let row = model.rows[0]
    #expect(row.flagName == "On Hold" && row.flagColor == "yellow")
    #expect(
        model.rename(row, to: " Paused ")
            == .init(entry: "on_hold", file: .local, change: .set(flag("Paused", "yellow"))))
    #expect(model.rename(row, to: "On Hold") == nil)
    #expect(
        model.setColor(row, to: "red") == .init(entry: "on_hold", file: .local, change: .set(flag("On Hold", "red"))))
    #expect(
        model.add("Needs Decision", value: "red")
            == .init(entry: "Needs Decision", file: .shared, change: .add(flag("Needs Decision", "red"))))
    #expect(model.add("Later")?.change == .add(flag("Later", "red")), "the first color")
    #expect(model.add("blocked")?.change == .add(flag("blocked", "red")), "another flag's key, since renamed")
    #expect(model.add("  ") == nil)
}

/// Presets: Add offers those in neither file; an option is written in the row's own table, and not setting any writes
/// the plain name.
@Test func presetRowsSetTheirOptions() throws {
    let model = try #require(
        SettingEntries(
            setting(
                presets,
                [
                    SettingEntry(
                        entry: "pi-claude-code", value: .string("pi-claude-code"), placement: .local,
                        options: [SettingEffectiveOption(key: "login", set: nil, value: "keychain", source: .shared)]),
                    SettingEntry(
                        entry: "pi-claude-code",
                        value: .object(["name": .string("pi-claude-code"), "login": .string("keychain")]),
                        placement: .shared,
                        options: [
                            SettingEffectiveOption(key: "login", set: "keychain", value: "keychain", source: .shared)
                        ]),
                ], key: "sandbox.presets")))
    #expect(model.available.map(\.name) == ["rust", "swift"])
    #expect(model.rows[0].choice?.options == [login])

    let local = model.rows[0]
    #expect(
        model.setOption(local, "login", to: "token")
            == .init(
                entry: "pi-claude-code", file: .local,
                change: .set(.object(["name": .string("pi-claude-code"), "login": .string("token")]))))
    #expect(model.setOption(local, "login", to: nil) == nil, "already not set")
    #expect(
        model.setOption(model.rows[1], "login", to: nil)
            == .init(entry: "pi-claude-code", file: .shared, change: .set(.string("pi-claude-code"))))
    #expect(model.rename(local, to: "rust") == nil, "a preset isn't renamed")
    #expect(model.add("rust") == .init(entry: "rust", file: .shared, change: .set(.string("rust"))))
}

@Test func onlyPerEntrySettingsHaveRows() {
    let whole = Setting(
        key: "projects.folders", scope: .host, value: .array([]), location: .file(placement: nil), valueType: .textList,
        applies: .live, place: SettingPlace(section: .sessions, subsection: "S", advanced: false),
        title: "K", description: nil, warning: nil)
    #expect(SettingEntries(whole) == nil)
    #expect(SettingReach(setting(access, []), on: .mac).options.isEmpty)
}

@Test func entriesDecodeFromTheDaemon() throws {
    let json = #"""
        {"kind":"entries","entries":[
          {"entry":"pi-claude-code","value":{"name":"pi-claude-code","login":"keychain"},"placement":"shared",
           "overridden":{"kind":"options","keys":["login"]},
           "options":[{"key":"login","set":"keychain","value":"token","source":"local"}]},
          {"entry":"~/x","value":"read","placement":"local","overridden":{"kind":"no"}}
        ]}
        """#
    let location = try JSONDecoder().decode(SettingLocation.self, from: Data(json.utf8))
    guard case .entries(let entries) = location else {
        Issue.record("\(location)")
        return
    }
    #expect(entries[0].overridden == .options(["login"]))
    #expect(entries[0].options.first?.source == .local)
    #expect(entries[1].options.isEmpty)
    #expect(try JSONDecoder().decode(SettingLocation.self, from: try JSONEncoder().encode(location)) == location)
}
