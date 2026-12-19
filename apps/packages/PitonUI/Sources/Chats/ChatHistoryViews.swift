import PitonKit
import SwiftUI

/// Where a chat's conversation went on in a new session: a hairline either side of the new session's day and time, and
/// why in a word ("cleared" in the accent color, "long conversation", "after 2 h"). Its tooltip (on a hover, a click, or
/// a tap) says it in a sentence.
struct RotationDivider: View {
    let rotation: RotationItem
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        HStack(spacing: theme.space.s + 2) {
            PitonDivider()
            HStack(spacing: theme.space.s) {
                SectionLabel(Self.when(started), color: theme.secondary)
                if let why {
                    Text(why)
                        .font(typography.data(.caption))
                        .foregroundStyle(rotation.reason == .clear ? theme.accent.fg : theme.dim)
                }
            }
            .fixedSize()
            PitonDivider()
        }
        .padding(.vertical, theme.space.m)
        .pitonTooltip(sentence)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(sentence)
    }

    private var started: Date { Date(timeIntervalSince1970: TimeInterval(rotation.startedAt) / 1000) }

    /// The day and time the new session started: "Mon 14 Dec · 13:05".
    static func when(_ date: Date) -> String {
        "\(date.formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated))) \u{00b7} "
            + date.formatted(date: .omitted, time: .shortened)
    }

    /// Why, in a word; nil when the reason wasn't kept.
    private var why: String? {
        switch rotation.reason {
        case .clear?: "cleared"
        case .tokenBudget?: "long conversation"
        case .idleGap?: "after a pause"
        case .pi?: "new conversation"
        case nil: nil
        }
    }

    private var sentence: String { Self.sentence(rotation) }

    /// Why the conversation went on in a new session, in a sentence: the divider's tooltip.
    static func sentence(_ rotation: RotationItem) -> String {
        let at = when(Date(timeIntervalSince1970: TimeInterval(rotation.startedAt) / 1000))
        switch rotation.reason {
        case .clear?:
            return "You cleared the context at \(at). The agent started fresh with the last exchanges carried over."
        case .tokenBudget?:
            return
                "The conversation reached its size budget, so the agent started fresh at \(at), with the last exchanges carried over."
        case .idleGap?:
            return "After a pause, the agent started fresh at \(at), with the last exchanges carried over."
        case .pi?: return "The agent started a new conversation at \(at)."
        case nil: return "A new conversation started at \(at)."
        }
    }
}

/// What a chat's new session carried over: one folded line ("Carried over: 2 exchanges from Fri 11 Dec"), opening to
/// the exchanges the agent got.
struct CarryOverView: View {
    let carried: CarryOverItem
    @State private var expanded = false
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            PitonDisclosure(isExpanded: $expanded) { SectionLabel(title) }
            if expanded {
                ForEach(Array(carried.exchanges.enumerated()), id: \.offset) { _, exchange in
                    VStack(alignment: .leading, spacing: theme.space.xs) {
                        if !exchange.user.isEmpty { line("You", exchange.user) }
                        if !exchange.assistant.isEmpty { line("Agent", exchange.assistant) }
                    }
                    .padding(.leading, theme.space.s)
                    .overlay(alignment: .leading) {
                        Rectangle().fill(theme.hairline).frame(width: theme.markerWidth)
                    }
                }
            }
        }
        .pitonCard(fill: theme.raised.opacity(0.6))
    }

    private func line(_ who: String, _ text: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            SectionLabel(who)
            Text(text)
                .font(typography.content(.callout))
                .foregroundStyle(theme.secondary)
                .textSelection(.enabled)
        }
    }

    private var title: String { Self.title(carried) }

    /// The fold's line: "Carried over: 2 exchanges from Fri 11 Dec".
    static func title(_ carried: CarryOverItem) -> String {
        let count = carried.exchanges.count
        let what = count == 1 ? "1 exchange" : "\(count) exchanges"
        guard let ended = carried.ended else { return "Carried over: \(what)" }
        let date = Date(timeIntervalSince1970: TimeInterval(ended) / 1000)
        return "Carried over: \(what) from \(RotationDivider.when(date))"
    }
}
