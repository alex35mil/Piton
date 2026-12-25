import PitonKit
import SwiftUI

/// A number: a field to type it in, its unit after it, between a − and a + that change it a step at a time, all in one
/// shape. Every number setting uses it, whatever its range (`SettingAmount`), so they're all edited the same way. The −
/// and + are plain symbols in the secondary color: they adjust a value, they aren't the page's action. One is disabled
/// at its end of the range; the whole control dims when disabled.
///
/// A typed number is taken with Return or when the field loses focus, kept in the range; anything else goes back to the
/// value, unless `other` takes it (a theme token's expression). The number shown is the last one asked for, not the last
/// one the host confirmed, so quick taps add up; it goes back to `value` when the host doesn't take it. On a setting's
/// page, the control takes the page's width, larger, straight on the page's panel: a shape of its own there would be a
/// box in a box.
///
/// With `live`, a number typed is taken as it's typed: for a draft that a button beside it saves (a port), since a tap on
/// the button doesn't take the focus from the field.
struct PitonStepper: View {
    /// What VoiceOver calls it.
    let label: String
    @Binding var value: Double
    let amount: SettingAmount
    /// Text that isn't a number: whether it was taken.
    var other: ((String) -> Bool)?
    let live: Bool
    @State private var draft = ""
    /// The number asked for, until `value` says it.
    @State private var asked: Double?
    @FocusState private var focused: Bool
    @Environment(\.theme) private var theme
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.settingControlPlace) private var place

    init(
        _ label: String, value: Binding<Double>, amount: SettingAmount, live: Bool = false,
        other: ((String) -> Bool)? = nil
    ) {
        self.label = label
        _value = value
        self.amount = amount
        self.live = live
        self.other = other
    }

    /// A whole number in `range`.
    init(
        _ label: String, value: Binding<Int>, in range: ClosedRange<Int>, step: Int = 1, unit: String? = nil,
        live: Bool = false
    ) {
        self.init(
            label, value: Binding(get: { Double(value.wrappedValue) }, set: { value.wrappedValue = Int($0) }),
            amount: SettingAmount(
                min: Double(range.lowerBound), max: Double(range.upperBound), step: Double(step), unit: unit,
                whole: true), live: live)
    }

    private var shown: Double { asked ?? value }

    var body: some View {
        surface
            // Even while it's edited: a value changed elsewhere (Reset) replaces what's typed, or leaving the field would
            // write the old number back. Confirming the number asked for changes nothing here.
            .onChange(of: shown, initial: true) { _, new in draft = SettingAmount.digits(new) }
            .onChange(of: draft) { _, typed in
                // Only a number as it would be shown, so nothing half typed (`0.`) is replaced.
                if live, let number = amount.parse(typed), SettingAmount.digits(number) == typed { ask(number) }
            }
            .onChange(of: value) { _, new in
                if new == asked { asked = nil }
            }
            .onChange(of: focused) { _, focused in
                if !focused { commit() }
            }
            // Going back with a number typed takes it, as leaving the field does.
            .onDisappear(perform: commit)
            // Not confirmed in a while: refused, or lost.
            .task(id: asked) {
                guard asked != nil else { return }
                try? await Task.sleep(for: .seconds(4))
                if !Task.isCancelled { asked = nil }
            }
    }

    private func button(_ title: String, _ symbol: String, _ direction: SettingAmount.Direction) -> some View {
        Button("\(title) \(label)", systemImage: symbol) {
            commit()
            ask(amount.stepped(shown, direction))
            draft = SettingAmount.digits(shown)
        }
        .buttonStyle(StepButton(width: side.width, height: side.height, glyph: side.glyph))
        .disabled(amount.stepped(shown, direction) == shown)
    }

    @ViewBuilder private var surface: some View {
        let control = HStack(spacing: 0) {
            button("Decrease", "minus", .down)
            field
            button("Increase", "plus", .up)
        }
        switch place {
        // Never squeezed by the title beside it: a long number would run under the buttons.
        case .row: control.fixedSize(horizontal: true, vertical: false).fieldSurface(focused: focused, padded: false)
        // The symbols at the panel's margins, where its text is; their hit areas reach past them.
        case .page: control.padding(.horizontal, -(side.width - side.glyph) / 2)
        }
    }

    /// A step button's hit area and its symbol: a finger's on a setting's page.
    private var side: (width: CGFloat, height: CGFloat, glyph: CGFloat) {
        switch place {
        case .row: (theme.fieldControlHeight, theme.fieldControlHeight, theme.typography.points(.footnote) * 0.85)
        case .page: (44, 44, theme.typography.points(.body))
        }
    }

    private var size: TextSize {
        switch place {
        case .row: .footnote
        case .page: .body
        }
    }

    private var field: some View {
        HStack(spacing: theme.space.xs) {
            TextField("", text: $draft)
                .textFieldStyle(.plain)
                .multilineTextAlignment(amount.unit == nil ? .center : .trailing)
                .monospacedDigit()
                .foregroundStyle(theme.text)
                .focused($focused)
                .onSubmit(commit)
                .accessibilityLabel(label)
                // As wide as the number: the unit stays beside it.
                .frame(minWidth: theme.typography.points(size))
                .fixedSize(horizontal: true, vertical: false)
                #if os(iOS)
                    // The number pads have no Return to finish with.
                    .keyboardType(.numbersAndPunctuation)
                    .submitLabel(.done)
                #endif
            if let unit = amount.unit {
                // Never squeezed out by a long title beside the control.
                Text(unit).foregroundStyle(theme.dim).fixedSize()
            }
        }
        .font(theme.typography.data(size))
        // One width on every row, so the controls line up down a section.
        .frame(minWidth: theme.typography.points(size) * 4.5, maxWidth: width, maxHeight: side.height)
        .contentShape(Rectangle())
        .onTapGesture { focused = true }
        // The buttons fade themselves (`StepButton`); the field fades with them.
        .opacity(isEnabled ? 1 : theme.control.disabled)
    }

    private var width: CGFloat? {
        switch place {
        case .row: nil
        case .page: .infinity
        }
    }

    /// Takes what's typed.
    private func commit() {
        guard draft != SettingAmount.digits(shown) else { return }
        if let number = amount.parse(draft) {
            ask(number)
        } else if let other, other(draft) {
            return
        }
        draft = SettingAmount.digits(shown)
    }

    private func ask(_ number: Double) {
        guard number != shown else { return }
        asked = number
        value = number
    }
}

extension SettingTrailing where Control == PitonStepper {
    /// A whole-number setting's control, changed as the host says (`SettingValueType.amount`).
    @MainActor static func number(_ label: String, value: Binding<Int>, amount: SettingAmount) -> SettingTrailing {
        let number = Binding(get: { Double(value.wrappedValue) }, set: { value.wrappedValue = Int($0) })
        return .wide(
            PitonStepper(label, value: number, amount: amount), value: .text(amount.text(number.wrappedValue)))
    }
}

/// A step button: its symbol alone, dimmed under a press and while disabled.
private struct StepButton: ButtonStyle {
    let width: CGFloat
    let height: CGFloat
    let glyph: CGFloat

    func makeBody(configuration: Configuration) -> some View {
        Drawn(configuration: configuration, style: self)
    }

    private struct Drawn: View {
        let configuration: Configuration
        let style: StepButton
        @Environment(\.theme) private var theme
        @Environment(\.isEnabled) private var isEnabled

        var body: some View {
            configuration.label
                .labelStyle(.iconOnly)
                .font(.system(size: style.glyph, weight: .medium))
                .foregroundStyle(theme.secondary)
                .frame(width: style.width, height: style.height)
                .contentShape(Rectangle())
                .opacity(
                    isEnabled ? (configuration.isPressed ? theme.control.pressed : 1) : theme.control.disabled)
        }
    }
}
