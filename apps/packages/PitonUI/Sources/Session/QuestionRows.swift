import PitonKit
import SwiftUI

/// One row of a question: a field, one of a choice's options, or an answer. In a list with keys the answers have their
/// number, and the row the keys are on is highlighted; by touch it's as tall as a finger needs.
struct QuestionRow: View {
    let row: OpenQuestion.Row
    /// What stands before it.
    enum Lead: Hashable {
        case none
        /// The number that chooses it.
        case number(Int)
    }

    let lead: Lead
    let isHighlighted: Bool
    let model: QuestionCardModel
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions
    @State private var hover = RowHover.outside

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            if let heading = row.heading {
                Text(heading)
                    .font(typography.content(.footnote))
                    .foregroundStyle(theme.dim)
                    .padding(.horizontal, theme.space.s)
                    .padding(.top, theme.space.xs)
            }
            line
                .padding(.horizontal, theme.space.s)
                .padding(.vertical, theme.space.xs)
                .frame(maxWidth: .infinity, minHeight: model.layout == .touch ? 44 : 32, alignment: .leading)
                .stateLayers(layers, radius: theme.length("row.radius"))
                .contentShape(Rectangle())
                #if os(macOS)
                    .onContinuousHover(coordinateSpace: .global) { phase in
                        switch phase {
                        case .active(let location): hover = hover.pointer(at: location)
                        case .ended: hover = .outside
                        }
                    }
                #endif
        }
    }

    @ViewBuilder private var line: some View {
        switch row.control {
        case .action, .value, .check, .option:
            Button {
                model.press(row.id)
            } label: {
                HStack(spacing: theme.space.s) {
                    key
                    checkbox
                    label
                    Spacer(minLength: theme.space.s)
                    trailing
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .focusable(false)
            .accessibilityAddTraits(isChosen ? .isSelected : [])
        case .options(let options, let chosen):
            HStack(spacing: theme.space.s) {
                key
                label
                Spacer(minLength: theme.space.s)
                PitonSegmented(
                    selection: Binding(get: { chosen }, set: { model.pick($0, in: row.id) }),
                    options: options.map { ($0.id, $0.label) }
                )
                .fixedSize()
                if model.hasKeys, model.open.switchRow == row.id, !model.open.isTyping {
                    PitonActionKeycap(action: .flipQuestionSwitch, path: actions.path)
                }
            }
        case .link(let address):
            HStack(spacing: theme.space.s) {
                Button {
                    model.press(row.id)
                } label: {
                    HStack(spacing: theme.space.s) {
                        key
                        Image(systemName: "arrow.up.right.square").foregroundStyle(theme.accent.fg)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(row.label)
                                .font(typography.content(.callout).weight(.semibold))
                                .foregroundStyle(theme.accent.fg)
                            // The address too: a button alone wouldn't say where it goes.
                            Text(address)
                                .font(typography.data(.footnote))
                                .foregroundStyle(theme.secondary)
                                .lineLimit(3)
                                .multilineTextAlignment(.leading)
                        }
                        Spacer(minLength: theme.space.s)
                        if model.hasKeys, isHighlighted {
                            PitonActionKeycap(action: .chooseQuestionRow, path: actions.path)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .focusable(false)
                PitonCopyButton("Copy link", look: .control) { address }
            }
        case .text(let text):
            VStack(alignment: .leading, spacing: theme.space.xs) {
                if !row.label.isEmpty {
                    HStack(spacing: theme.space.s) {
                        key
                        label
                    }
                }
                HStack(alignment: .firstTextBaseline, spacing: theme.space.s) {
                    if row.label.isEmpty { key }
                    PitonTextField(
                        text.placeholder ?? "Answer", text: model.text(row.id), axis: .vertical,
                        lines: text.multiline ? 3...8 : 1...4, mono: text.placeholder == nil && !row.label.isEmpty,
                        focus: model.caret(in: row.id)
                    )
                    .tabNavigation { model.pressTab($0) }
                }
            }
        }
    }

    @ViewBuilder private var key: some View {
        switch lead {
        case .none: EmptyView()
        case .number(let number): digit(number <= 9 ? "\(number)" : " ")
        }
    }

    private func digit(_ text: String) -> some View {
        Text(text)
            .font(typography.data(.caption))
            .foregroundStyle(theme.dim)
            .frame(width: typography.points(.caption))
            .accessibilityHidden(true)
    }

    /// The box of what's turned on and off; a choice's chosen option has its checkmark at the trailing edge, as in a menu.
    @ViewBuilder private var checkbox: some View {
        switch row.control {
        case .check(let on):
            Image(systemName: on ? "checkmark.square.fill" : "square").foregroundStyle(on ? theme.accent.fg : theme.dim)
        case .action, .options, .value, .option, .text, .link: EmptyView()
        }
    }

    private var isChosen: Bool {
        switch row.control {
        case .check(let on): on
        case .option(let chosen, _): chosen
        case .action, .options, .value, .text, .link: false
        }
    }

    private var label: some View {
        VStack(alignment: .leading, spacing: 1) {
            PitonInlineText(row.label, size: .callout, weight: isPrimary ? .semibold : .regular)
                .foregroundStyle(losesWork ? theme.danger.fg : theme.text)
                .fixedSize(horizontal: false, vertical: true)
            if let description {
                Text(description)
                    .font(typography.content(.footnote))
                    .foregroundStyle(theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .multilineTextAlignment(.leading)
    }

    private var description: String? {
        switch row.control {
        case .option(_, recommended: true): ["Recommended", row.description].compactMap(\.self).joined(separator: ": ")
        case .action, .options, .value, .check, .option, .text, .link: row.description
        }
    }

    @ViewBuilder private var trailing: some View {
        switch row.control {
        case .value(let value):
            Text(value ?? "Choose…")
                .font(typography.content(.callout))
                .foregroundStyle(value == nil ? theme.warning.fg : theme.secondary)
                .multilineTextAlignment(.trailing)
            chevron
        case .action:
            if model.hasKeys, model.open.refusalRow == row.id {
                PitonActionKeycap(action: .refuseQuestion, path: actions.path)
            }
            if model.open.opens(row.id) { chevron }
        case .option(let chosen, _):
            if chosen {
                Image(systemName: "checkmark")
                    .font(.system(size: typography.points(.footnote), weight: .semibold))
                    .foregroundStyle(theme.accent.fg)
            }
        case .options, .check, .text, .link: EmptyView()
        }
    }

    /// It opens a step.
    private var chevron: some View {
        Image(systemName: "chevron.right")
            .font(.system(size: typography.points(.caption), weight: .semibold))
            .foregroundStyle(theme.dim)
    }

    private var isPrimary: Bool {
        switch row.place {
        case .answers(.primary): true
        case .answers(.refusal), .answers(.other), .content: false
        }
    }

    /// Red is only for losing work.
    private var losesWork: Bool { row.place == .answers(.primary(losesWork: true)) }

    private var layers: StateLayers {
        // A field's own ring says the keys are in it.
        if case .text = row.control { return StateLayers() }
        if isHighlighted { return .read("row.selected", from: theme, indicator: true) }
        switch hover {
        case .moving: return .read("row.hover", from: theme)
        case .outside, .resting: return StateLayers()
        }
    }
}

/// A form's answers with keys: buttons, each with its key, placed as a dialog's (`PitonDialog`): at the trailing edge, the
/// one that says no first and the form's own last. The one \u{21A9} presses now is filled, or the form's own, with its key,
/// where \u{21A9} chooses a field.
struct FormAnswers: View {
    let rows: [OpenQuestion.Row]
    let model: QuestionCardModel
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        let ordered = rows.sorted { Self.order($0) < Self.order($1) }
        ViewThatFits(in: .horizontal) {
            HStack(spacing: theme.space.s) { ForEach(ordered, content: button) }
            // Stacked, the form's own is on top.
            VStack(alignment: .trailing, spacing: theme.space.s) { ForEach(ordered.reversed(), content: button) }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
    }

    /// Its place from the leading edge; ones of the same place keep the question's order.
    private static func order(_ row: OpenQuestion.Row) -> Int {
        switch row.place {
        case .answers(.refusal): 0
        case .answers(.other), .content: 1
        case .answers(.primary): 2
        }
    }

    private func button(_ row: OpenQuestion.Row) -> some View {
        Button {
            model.press(row.id)
        } label: {
            HStack(spacing: theme.space.s) {
                Text(row.label).fixedSize()
                // In the button's own color: a keycap doesn't read on a filled one.
                if let key = key(row) { Text(key).opacity(0.65).accessibilityHidden(true) }
            }
        }
        .buttonStyle(style(row))
        .focusable(false)
    }

    private func style(_ row: OpenQuestion.Row) -> PitonButton {
        if submits(row) { return PitonButton(.filled) }
        switch row.place {
        case .answers(.refusal): return PitonButton(.ghost, role: .quiet)
        case .answers(.primary), .answers(.other), .content: return PitonButton(.outline, role: .quiet)
        }
    }

    private func submits(_ row: OpenQuestion.Row) -> Bool {
        switch model.open.arrangement {
        case .form(.choosesRow): model.open.sendRow == row.id
        case .form(.sends), .list: model.open.submitRow == row.id
        }
    }

    /// The key that presses the filled button.
    private var submitKey: (action: AppAction, path: [KeymapContext]) {
        switch model.open.arrangement {
        case .form(.choosesRow): (.sendQuestion, actions.path)
        // In a text it's what sends the prompt box.
        case .form(.sends), .list:
            model.open.isTyping ? (.sendOrSteer, KeymapContext.prompt.path) : (.chooseQuestionRow, actions.path)
        }
    }

    private func key(_ row: OpenQuestion.Row) -> String? {
        guard model.hasKeys else { return nil }
        let shortcut: (action: AppAction, path: [KeymapContext])? =
            if submits(row) {
                submitKey
            } else if model.open.refusalRow == row.id {
                (.refuseQuestion, actions.path)
            } else {
                nil
            }
        return shortcut.flatMap { actions.keymap.sequences(for: $0.action, on: $0.path).first }
            .map { KeyEquivalents.display($0.sequence) }
    }
}

/// A question's answers by touch: the first and the one that says no as two large buttons, side by side while they fit,
/// and the rest as rows. While the on-screen keyboard takes the room, the question's own rest is folded.
struct TouchAnswers: View {
    let rows: [OpenQuestion.Row]
    /// Whether the rest is folded behind More Answers.
    let isFolded: Bool
    let unfold: () -> Void
    let model: QuestionCardModel
    @Environment(\.theme) private var theme

    var body: some View {
        let primary = rows.first { isPrimary($0) }
        let refusal = rows.first { $0.place == .answers(.refusal) }
        let large = [refusal, primary].compactMap(\.self)
        let rest = rows.filter { !large.contains($0) }
        VStack(spacing: theme.space.xs) {
            if !large.isEmpty {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: theme.space.s) { ForEach(large, content: button) }
                    VStack(spacing: theme.space.s) { ForEach(large.reversed(), content: button) }
                }
            }
            if isFolded, !rest.isEmpty {
                Button("More answers", action: unfold)
                    .buttonStyle(PitonButton(.ghost, role: .quiet))
                    .frame(maxWidth: .infinity, minHeight: 44)
            } else {
                ForEach(rest) { QuestionRow(row: $0, lead: .none, isHighlighted: false, model: model) }
            }
        }
    }

    private func isPrimary(_ row: OpenQuestion.Row) -> Bool {
        switch row.place {
        case .answers(.primary): true
        case .answers(.refusal), .answers(.other), .content: false
        }
    }

    private func button(_ row: OpenQuestion.Row) -> some View {
        Button {
            model.press(row.id)
        } label: {
            // Never cut: when both don't fit side by side, they're stacked.
            Text(row.label).fixedSize().frame(maxWidth: .infinity, minHeight: 32)
        }
        .buttonStyle(style(row))
    }

    private func style(_ row: OpenQuestion.Row) -> PitonButton {
        switch row.place {
        case .answers(.primary(losesWork: true)): PitonButton(.filled, role: .danger)
        case .answers(.primary(losesWork: false)): PitonButton(.filled)
        case .answers(.refusal), .answers(.other), .content: PitonButton(.outline, role: .quiet)
        }
    }
}
