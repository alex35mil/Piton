import Foundation
import Testing

@testable import PitonKit

private let port = SettingValueType.integer(min: 1, max: 65535, step: 1, unit: nil)

@Test func emptyTextResetsEveryTextType() {
    let types: [SettingValueType] = [
        .bool, .text, port, .duration(never: true), .choice(options: [SettingChoice("a")]),
    ]
    for type in types {
        #expect(type.parse("  \n ") == .null, "\(type)")
    }
}

@Test func editsParseByType() {
    #expect(SettingValueType.text.parse(" ~/p ") == .string("~/p"))
    #expect(port.parse("9000") == .integer(9000))
    #expect(port.parse("-1") == nil)
    #expect(port.parse("12a") == nil)
    // Outside its range.
    #expect(port.parse("0") == nil)
    #expect(port.parse("70000") == nil)
    #expect(SettingValueType.bool.parse("true") == .bool(true))
    let modes = [SettingChoice("save-explicit", title: "Save Explicit"), SettingChoice("manual")]
    #expect(modes.map(\.title) == ["Save Explicit", "Manual"], "the host's title, else the name capitalized")
    #expect(modes.title("save-explicit") == "Save Explicit" && modes.title("other") == "Other")
    let levels = SettingValueType.choice(options: [SettingChoice("info"), SettingChoice("debug")])
    #expect(levels.parse("debug") == .string("debug"))
    #expect(levels.parse("loud") == nil)
    // Lists and maps have their own editors: no text edits them.
    #expect(SettingValueType.textList.parse("~/a") == nil)
    // A command goes to the host as typed, which splits it.
    #expect(SettingValueType.commandLine.parse(" pi --name 'a b' ") == .string("pi --name 'a b'"))
    #expect(SettingValueType.commandLine.parse(" ") == .null)
    #expect(SettingValueType.map(values: [SettingChoice("read")], placeholder: "").parse("~/a = read") == nil)
}

@Test func durationsParseInTheHostFilesGrammar() {
    let duration = SettingValueType.duration(never: false)
    for text in ["500ms", "10s", " 10m ", "1h", "05s"] {
        #expect(duration.parse(text) == .string(text.trimmingCharacters(in: .whitespaces)), "\(text)")
    }
    for text in ["10", "s", "0s", "00m", "1m30s", "1.5s", "-1s", "10 s", "10S", "10d", "never"] {
        #expect(duration.parse(text) == nil, "\(text)")
    }
    #expect(SettingValueType.duration(never: true).parse("never") == .string("never"))
    #expect(SettingValueType.duration(never: true).parse("0s") == nil)
    #expect(duration.text(.string("10m")) == "10m")
}

@Test func valuesShowAsText() {
    #expect(SettingValueType.textList.text(.array([.string("~/a"), .string("~/b")])) == "~/a\n~/b")
    #expect(port.text(.integer(7357)) == "7357")
    #expect(SettingValueType.text.text(.null) == "")
    let map: JSON = .object(["~/.cache/x": .string("write"), "~/secrets": .string("deny")])
    #expect(SettingValueType.textList.text(map) == "~/.cache/x = write\n~/secrets = deny")
    // A list item with options shows by its name.
    let presets: JSON = .array([
        .string("rust"), .object(["name": .string("pi-claude-code"), "login": .string("token")]),
    ])
    #expect(SettingValueType.textList.text(presets) == "rust\npi-claude-code")
}

@Test func describedTypesDecodeFromTheDaemon() throws {
    let map = try JSONDecoder().decode(
        SettingValueType.self,
        from: Data(
            #"{"kind":"map","values":[{"name":"read","description":"Read"},{"name":"deny"}],"placeholder":"~/path"}"#
                .utf8))
    #expect(
        map == .map(values: [SettingChoice("read", description: "Read"), SettingChoice("deny")], placeholder: "~/path"))
    let list = try JSONDecoder().decode(
        SettingValueType.self,
        from: Data(
            #"{"kind":"choice_list","choices":[{"name":"rust"},{"name":"pi-claude-code","options":[{"key":"login","title":"Login","values":[{"name":"token"},{"name":"keychain"}],"default":"token"}]}]}"#
                .utf8))
    guard case .choiceList(let choices) = list else {
        Issue.record("\(list)")
        return
    }
    #expect(choices.map(\.name) == ["rust", "pi-claude-code"])
    #expect(choices[1].options.first?.default == "token")
    for type in [map, list] {
        #expect(try JSONDecoder().decode(SettingValueType.self, from: try JSONEncoder().encode(type)) == type)
    }
}
