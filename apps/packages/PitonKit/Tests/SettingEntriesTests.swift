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

/// Flags: the defaults are listed whether or not a file has them, then the user's in the file's order. A change to one is
/// written under the key it has; a default is removed by turning it off, and comes back when that entry goes.
@Test func flagsAreTheDefaultsWithTheFilesOverThem() throws {
    let flag = { (name: String, short: String?, color: String) in
        var fields: [String: JSON] = ["name": .string(name), "color": .string(color)]
        fields["short"] = short.map(JSON.string)
        return JSON.object(fields)
    }
    let defaults = [
        SessionFlagKind(key: "on_hold", name: "On Hold", color: .gray, priority: .low),
        SessionFlagKind(key: "needs_decision", name: "Needs Decision", color: .purple),
        SessionFlagKind(key: "monitoring", name: "Monitoring", color: .blue),
    ]
    let model = try #require(
        FlagEntries(
            setting(
                .flags(colors: [SettingChoice("red"), SettingChoice("yellow")], priorities: [], defaults: defaults),
                [
                    SettingEntry(entry: "zebra", value: flag("Zebra", nil, "red"), placement: .shared),
                    SettingEntry(entry: "blocked", value: flag("Blocked by CI", "CI", "red"), placement: .local),
                    SettingEntry(entry: "needs_decision", value: flag("Decide", nil, "red"), placement: .local),
                    SettingEntry(entry: "monitoring", value: .bool(false), placement: .shared),
                ], key: "sessions.flags")))
    #expect(model.rows.map(\.key) == ["on_hold", "needs_decision", "monitoring", "zebra", "blocked"])
    #expect(model.rows.map(\.name) == ["On Hold", "Decide", "Monitoring", "Zebra", "Blocked by CI"])
    let (hold, decide, monitoring, blocked) = (model.rows[0], model.rows[1], model.rows[2], model.rows[4])
    #expect(hold.placement == nil && monitoring.state == .removed)
    #expect(hold.id == "shared.on_hold" && Set(model.rows.map(\.id)).count == 5, "the same row once a file has it")

    #expect(
        model.rename(hold, to: " On Hold ", short: "Hold")
            == .init(entry: "on_hold", file: .shared, change: .set(flag("On Hold", "Hold", "gray"))))
    #expect(model.rename(hold, to: "On Hold", short: "") == nil && model.rename(hold, to: " ", short: "x") == nil)
    #expect(
        model.rename(blocked, to: "Blocked by CI", short: "")
            == .init(entry: "blocked", file: .local, change: .set(flag("Blocked by CI", nil, "red"))))
    #expect(
        model.setColor(blocked, to: .yellow)
            == .init(entry: "blocked", file: .local, change: .set(flag("Blocked by CI", "CI", "yellow"))))
    #expect(
        model.add("Later", short: " ", color: .red, priority: .normal)
            == .init(entry: "Later", file: .shared, change: .add(flag("Later", nil, "red"))))
    #expect(model.add("  ", short: "", color: .red, priority: .normal) == nil)
    // A priority is written when it isn't the flag's own.
    let written = { (change: SettingEntries.Change?) -> JSON? in
        switch change?.change {
        case .set(let value)?, .add(let value)?: value["priority"]
        case .rename?, .remove?, .move?, nil: nil
        }
    }
    #expect(written(model.setPriority(hold, to: .high)) == .string("high"))
    #expect(written(model.setPriority(hold, to: .normal)) == .string("normal"))
    #expect(model.setPriority(hold, to: .low) == nil)
    #expect(written(model.setPriority(blocked, to: .low)) == .string("low"))
    #expect(written(model.add("Later", short: "", color: .red, priority: .high)) == .string("high"))

    #expect(model.remove(hold) == .init(entry: "on_hold", file: .shared, change: .set(.bool(false))))
    #expect(model.remove(decide) == .init(entry: "needs_decision", file: .local, change: .set(.bool(false))))
    #expect(model.remove(blocked) == .init(entry: "blocked", file: .local, change: .remove))
    #expect(model.isGoneWithout(hold) && model.isGoneWithout(blocked) && !model.isGoneWithout(monitoring))
    #expect(model.restore(monitoring) == .init(entry: "monitoring", file: .shared, change: .remove))
    // The user's order: the flags it names first. Dragged, all of them are named, once each.
    let ordered = try #require(
        FlagEntries(
            setting(.flags(colors: [], priorities: [], defaults: defaults), [], key: "sessions.flags"),
            order: .array([.string("monitoring"), .string("gone")])))
    #expect(ordered.rows.map(\.key) == ["monitoring", "on_hold", "needs_decision"])
    #expect(
        ordered.ordered(["shared.needs_decision", "shared.monitoring", "shared.on_hold"])
            == .array([.string("needs_decision"), .string("monitoring"), .string("on_hold")]))
    #expect(model.restore(hold) == nil && model.move(hold, to: .local) == nil)
    #expect(model.move(blocked, to: .shared) == .init(entry: "blocked", file: .local, change: .move))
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
