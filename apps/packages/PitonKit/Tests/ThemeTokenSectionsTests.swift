import Foundation
import Testing

@testable import PitonKit

/// The daemon's state fixture, seen from a Mac: Piton with Midnight for dark and Light for light, and overrides for every
/// theme (`space.m`, 12 everywhere and 14 on the Mac), Piton (`control.icon.weight`), and Midnight (`color.accent.fg`).
private func theme() throws -> ThemeState {
    let url = try #require(Bundle.module.url(forResource: "daemon.json", withExtension: nil, subdirectory: "Fixtures"))
    guard case .daemon(let state) = try JSONDecoder().decode(Incoming.self, from: try Data(contentsOf: url)) else {
        throw CancellationError()
    }
    return state.theme
}

private func row(_ sections: ThemeTokenSections, _ key: String) throws -> ThemeTokenSections.Row {
    try #require(
        (sections.sections + sections.colorSections).flatMap { $0.basic + $0.advanced }.first { $0.token.key == key })
}

@Test func tokensAreListedBySectionWithTheCommonOnesShownAndColorsLast() throws {
    let sections = ThemeTokenSections(try theme(), appearance: .dark)
    #expect(
        sections.sections.map(\.title) == [
            "Text", "Spacing and Layout", "Controls", "Lists and Cards", "Overlays and Menus", "Prompt and Messages",
        ])
    #expect(
        sections.colorSections.map(\.title) == ["Surfaces and Text", "Role Colors", "Code Colors", "Component Colors"])
    #expect(sections.sections.allSatisfy { $0.basic.allSatisfy { !$0.token.tokenType.inPalette } })
    #expect(sections.colorSections.allSatisfy { ($0.basic + $0.advanced).allSatisfy { $0.token.tokenType.inPalette } })
    let roles = sections.colorSections[1]
    #expect(roles.basic.map(\.token.title) == ["Accent", "Success", "Info", "Warning", "Danger"])
    #expect(roles.advanced.contains { $0.token.key == "color.accent.fill" })
    #expect((sections.sections + sections.colorSections).allSatisfy { !$0.basic.isEmpty })
}

@Test func aRowShowsTheOverrideElseTheThemesValue() throws {
    let sections = ThemeTokenSections(try theme(), appearance: .dark)
    let spacing = try row(sections, "space.m")
    #expect(spacing.key == CustomizationTarget.everyTheme.key("space.m"))
    #expect(spacing.value == .integer(14) && spacing.isChanged)
    let base = try row(sections, "space.base")
    #expect(base.override == nil && !base.isChanged)
    #expect(base.value != nil, "the theme's value, resolved")
}

@Test func colorsFollowThePalettePicked() throws {
    let state = try theme()
    let dark = ThemeTokenSections(state, appearance: .dark)
    let light = ThemeTokenSections(state, appearance: .light)
    #expect(dark.appearances.map(\.name) == ["Midnight", "Light"])
    let darkAccent = try row(dark, "color.accent.fg")
    #expect(darkAccent.key == CustomizationTarget.palette(theme: "piton", palette: "midnight").key("color.accent.fg"))
    #expect(darkAccent.value == .string("#7AE7FF") && darkAccent.isChanged)
    let lightAccent = try row(light, "color.accent.fg")
    #expect(lightAccent.key == CustomizationTarget.palette(theme: "piton", palette: "light").key("color.accent.fg"))
    #expect(
        lightAccent.override == nil
            && lightAccent.value == .string(state.resolved?.light.colors["color.accent.fg"] ?? ""))
}

@Test func theThemesOwnValueIsShownBesideEveryThemes() throws {
    let sections = ThemeTokenSections(try theme(), appearance: .dark)
    let weight = try row(sections, "control.icon.weight")
    #expect(weight.key == CustomizationTarget.everyTheme.key("control.icon.weight"))
    #expect(weight.themeOverride?.value == .string("bold") && weight.override == nil)
}

@Test func thePageOpensOnTheAppearanceInUse() throws {
    let resolved = try #require(try theme().resolved)
    #expect(ThemeTokenSections.initial(resolved, systemAppearance: .light) == .light)
    #expect(ThemeTokenSections.initial(nil, systemAppearance: .dark) == .dark)
}

@Test func aTokenValueIsParsedForItsType() {
    let amount = SettingAmount(min: 0, max: nil, step: 1)
    #expect(TokenType.length(amount).parse("14") == .integer(14))
    #expect(TokenType.number(amount).parse("0.6") == .number(0.6))
    #expect(TokenType.length(amount).parse("{font.body.size} * 1.2") == .string("{font.body.size} * 1.2"))
    #expect(TokenType.length(amount).parse("wide") == nil)
    #expect(TokenType.color.parse(" #7AE7FF ") == .string("#7AE7FF"))
    #expect(TokenType.fontWeight(names: ["regular", "bold"]).parse("bold") == .string("bold"))
    #expect(TokenType.fontWeight(names: ["regular", "bold"]).parse("heavy") == nil)
}

@Test func aCustomizationIsChangedInTheSectionInEffectHere() throws {
    let url = try #require(Bundle.module.url(forResource: "daemon.json", withExtension: nil, subdirectory: "Fixtures"))
    guard case .daemon(let state) = try JSONDecoder().decode(Incoming.self, from: try Data(contentsOf: url)) else {
        Issue.record("not a daemon line")
        return
    }
    // The setting lookup (what `Store.sectionInEffect` reads) finds an override, so an edit stays in `mac`.
    let key = CustomizationTarget.everyTheme.key("space.m")
    #expect(
        state.setting(.client, key)?.location
            == .devices(sections: [.default: .integer(12), .mac: .integer(14)], section: .mac))
}
