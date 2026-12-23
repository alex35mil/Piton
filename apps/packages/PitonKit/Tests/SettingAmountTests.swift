import Foundation
import Testing

@testable import PitonKit

@Test func aStepStaysInTheRangeAndExact() {
    let opacity = SettingAmount(min: 0, max: 1, step: 0.05)
    #expect(opacity.stepped(0.6, .up) == 0.65)
    #expect(opacity.stepped(0.98, .up) == 1)
    #expect(opacity.stepped(0.02, .down) == 0)
    // No noise from adding fractions.
    #expect(SettingAmount(min: 0, max: nil, step: 0.1).stepped(0.2, .up) == 0.3)
}

@Test func aTypedNumberIsKeptInTheRange() {
    let size = SettingAmount(min: 6, max: nil, step: 1, unit: "pt")
    #expect(size.parse(" 400 ") == 400 && size.parse("2") == 6)
    #expect(size.parse("12,5") == 12.5, "a comma is a decimal point")
    #expect(size.parse("wide") == nil && size.parse("") == nil && size.parse("inf") == nil)
    #expect(SettingAmount(min: 1, max: 100, step: 1, whole: true).parse("12.6") == 13)
}

@Test func aWholeNumberSettingsAmountIsTheHosts() {
    let type = SettingValueType.integer(min: 480, max: 2400, step: 20, unit: "pt")
    #expect(type.amount == SettingAmount(min: 480, max: 2400, step: 20, unit: "pt", whole: true))
    #expect(SettingValueType.text.amount == nil)
}

@Test func aNumberOrWordReadsAndWritesWhatTheHostTakes() {
    let window = SettingChoice("window", title: "Model's Window")
    #expect(SettingNumberOrWord(.string("window")) == .word)
    #expect(SettingNumberOrWord(.integer(50_000)) == .number(50_000))
    #expect(SettingNumberOrWord.word.json(word: window) == .string("window"))
    #expect(SettingNumberOrWord.number(50_000).json(word: window) == .integer(50_000))
}

@Test func anAmountReadsWithItsUnit() {
    #expect(SettingAmount(min: 0, max: nil, step: 1, unit: "pt").text(16) == "16 pt")
    #expect(SettingAmount(min: 0, max: 1, step: 0.05).text(0.35) == "0.35")
}
