import PitonKit
import SwiftUI

/// One row of a question: a field, one of a choice's options, or an answer. With keys it has its number, and the row the
/// keys are on is highlighted; by touch it's as tall as a finger needs.
struct QuestionRow: View {
    let row: OpenQuestion.Row
    /// Its number in the list, for the keys that choose by number; nil by touch.
    let number: Int?
    let isHighlighted: Bool
    let model: QuestionCardModel
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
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
                .frame(maxWidth: .infinity, minHeight: number == nil ? 44 : 32, alignment: .leading)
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
                    mark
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
        if let number {
            Text(number <= 9 ? "\(number)" : " ")
                .font(typography.data(.caption))
                .foregroundStyle(theme.dim)
                .frame(width: typography.points(.caption))
                .accessibilityHidden(true)
        }
    }

    /// Whether it's chosen, for what can be.
    @ViewBuilder private var mark: some View {
        switch row.control {
        case .check(let on):
            Image(systemName: on ? "checkmark.square.fill" : "square").foregroundStyle(on ? theme.accent.fg : theme.dim)
        case .option(let chosen, _):
            if chosen { Image(systemName: "checkmark").foregroundStyle(theme.accent.fg) }
        case .action, .options, .value, .text: EmptyView()
        }
    }

    private var isChosen: Bool {
        switch row.control {
        case .check(let on): on
        case .option(let chosen, _): chosen
        case .action, .options, .value, .text: false
        }
    }

    private var label: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(row.label)
                .font(typography.content(.callout).weight(isPrimary ? .semibold : .regular))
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
        case .action, .options, .value, .check, .option, .text: row.description
        }
    }

    @ViewBuilder private var trailing: some View {
        switch row.control {
        case .value(let value):
            Text(value ?? "Choose…")
                .font(typography.content(.callout))
                .foregroundStyle(value == nil ? theme.warning.fg : theme.secondary)
                .multilineTextAlignment(.trailing)
            Image(systemName: "chevron.right")
                .font(.system(size: typography.points(.caption), weight: .semibold))
                .foregroundStyle(theme.dim)
        case .action, .options, .check, .option, .text: EmptyView()
        }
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
                ForEach(rest) { QuestionRow(row: $0, number: nil, isHighlighted: false, model: model) }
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
