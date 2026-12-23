import PitonKit
import SwiftUI

/// A number, or a word that stands for none of its own (a context budget: a number of tokens, or the model's window): a
/// segmented control chooses which, with the number control (`PitonStepper`) while it's a number. Choosing a number
/// starts at `start`. On a row, the segmented control stays at the trailing edge, so it doesn't move from under the
/// pointer as the number control comes and goes; on a setting's page, both take the page's width, the number under it.
struct PitonNumberOrWord: View {
    /// What VoiceOver calls the number.
    let label: String
    @Binding var value: SettingNumberOrWord
    let amount: SettingAmount
    let start: Int
    let numberTitle: String
    let wordTitle: String
    @Environment(\.theme) private var theme
    @Environment(\.settingControlPlace) private var place

    private enum Kind {
        case word, number
    }

    var body: some View {
        switch place {
        case .row:
            HStack(spacing: theme.space.s) {
                stepper
                kinds.fixedSize()
            }
        case .page:
            VStack(spacing: theme.space.s) {
                kinds
                stepper
            }
        }
    }

    private var kinds: some View {
        PitonSegmented(selection: kind, options: [(.word, wordTitle), (.number, numberTitle)])
    }

    private var kind: Binding<Kind> {
        Binding(
            get: {
                switch value {
                case .word: .word
                case .number: .number
                }
            },
            set: { kind in
                switch (kind, value) {
                case (.word, .number): value = .word
                case (.number, .word): value = .number(start)
                case (.word, .word), (.number, .number): break
                }
            })
    }

    @ViewBuilder private var stepper: some View {
        switch value {
        case .number(let number):
            PitonStepper(
                label,
                value: Binding(
                    get: { Double(number) },
                    set: { new in
                        // The number control takes what's typed as it goes away: too late once the word is chosen.
                        switch value {
                        case .number: value = .number(Int(new))
                        case .word: break
                        }
                    }),
                amount: amount)
        case .word:
            EmptyView()
        }
    }
}

extension SettingTrailing where Control == PitonNumberOrWord {
    /// The control of a setting that's a number or a word (`SettingValueType.integerOrWord`).
    static func numberOrWord(
        _ label: String, value: Binding<SettingNumberOrWord>, amount: SettingAmount, start: Int, numberTitle: String,
        wordTitle: String
    ) -> SettingTrailing {
        let shown =
            switch value.wrappedValue {
            case .number(let number): amount.text(Double(number))
            case .word: wordTitle
            }
        return .wide(
            PitonNumberOrWord(
                label: label, value: value, amount: amount, start: start, numberTitle: numberTitle,
                wordTitle: wordTitle),
            value: .text(shown))
    }
}
