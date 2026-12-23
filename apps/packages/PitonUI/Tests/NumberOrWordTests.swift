#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    extension FieldTypingTests {
        /// The control of a setting that's a number or a word: the number control only while it's a number, and nothing
        /// typed written over the word.
        @MainActor
        struct NumberOrWordTests {
            @Observable final class Model {
                var value = SettingNumberOrWord.word
            }

            private static let amount = SettingAmount(
                min: 10_000, max: 1_000_000, step: 10_000, unit: "tokens", whole: true)

            private struct Control: View {
                let model: Model

                var body: some View {
                    PitonNumberOrWord(
                        label: "Context Budget", value: Binding(get: { model.value }, set: { model.value = $0 }),
                        amount: NumberOrWordTests.amount, start: 100_000, numberTitle: "Tokens",
                        wordTitle: "Model's Window")
                }
            }

            private func show(_ model: Model, _ place: SettingControlPlace) async -> KeyWindow {
                await KeyWindow.showing(
                    Control(model: model).environment(\.settingControlPlace, place).frame(width: 390),
                    size: CGSize(width: 390, height: 200))
            }

            @Test(arguments: [SettingControlPlace.row, .page])
            func theNumberControlShowsOnlyForANumber(_ place: SettingControlPlace) async throws {
                let model = Model()
                let window = await show(model, place)
                #expect(window.fields.isEmpty)
                model.value = .number(100_000)
                await window.settle()
                #expect(window.fields.map(\.stringValue) == ["100000"])
                model.value = .word
                await window.settle()
                #expect(window.fields.isEmpty)
            }

            @Test func aHalfTypedNumberIsDroppedWhenTheWordIsChosen() async throws {
                let model = Model()
                model.value = .number(100_000)
                let window = await show(model, .row)
                try await window.type("200000", into: try #require(window.fields.first))
                #expect(model.value == .number(100_000), "not while it's typed")
                model.value = .word
                await window.settle()
                #expect(model.value == .word)
            }

            /// What a compact row shows for it.
            @Test func aRowShowsTheWordOrTheNumber() {
                func shown(_ value: SettingNumberOrWord) -> String? {
                    let trailing = SettingTrailing.numberOrWord(
                        "Context Budget", value: .constant(value), amount: Self.amount, start: 100_000,
                        numberTitle: "Tokens", wordTitle: "Model's Window")
                    guard case .wide(_, .text(let text)) = trailing else { return nil }
                    return text
                }
                #expect(shown(.word) == "Model's Window")
                #expect(shown(.number(50_000)) == "50000 tokens")
            }
        }
    }
#endif
