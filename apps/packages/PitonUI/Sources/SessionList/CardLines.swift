import PitonKit
import SwiftUI

/// A card's first line: what it is, and its word with the dot and color saying whether the agent runs.
struct CardHead<Place: View>: View {
    let word: String
    let state: SessionState
    @ViewBuilder var place: () -> Place
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.s) {
            place().layoutPriority(1)
            Spacer(minLength: theme.space.s)
            StatusDot(state: state)
            SectionLabel(word, color: theme.state(state))
                .fixedSize(horizontal: true, vertical: false)
        }
    }
}

/// A card's three lines in the session list, a session's and an Epic's or a parent Task's alike: what it is and its word,
/// with the dot and color saying whether the agent runs; its title; then its reference, marks, and flag, with when it last
/// moved on the right. A flag's badge and note sit beside the reference, so the card isn't taller.
struct CardLines<Place: View, Marks: View, Trailing: View>: View {
    let word: String
    let state: SessionState
    let title: String
    let reference: String?
    let flag: SessionFlag?
    let at: UInt64?
    /// What it is, at the first line's start: a session's worker, a parent's kind.
    @ViewBuilder var place: () -> Place
    /// After the reference.
    @ViewBuilder var marks: () -> Marks
    /// Before when it last moved.
    @ViewBuilder var trailing: () -> Trailing
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs + 2) {
            CardHead(word: word, state: state, place: place)
            Text(title)
                .font(typography.content(.sessionCardTitle))
                .foregroundStyle(isStopped ? theme.secondary : theme.text)
                .lineLimit(1)
            HStack(spacing: theme.space.s + 2) {
                if let reference { Text(reference).fixedSize() }
                marks()
                if let flag {
                    // Close to both: a separator, not an item of its own.
                    if reference != nil {
                        Text(verbatim: "\u{00b7}").padding(.horizontal, -theme.space.xs)
                    }
                    FlagLine(flag: flag).keepsLineHeight()
                }
                Spacer(minLength: flag == nil ? theme.space.s : 0)
                trailing()
                if let at { LastMessage(at: at).fixedSize() }
            }
            .foregroundStyle(theme.dim)
            .marksKeepLineHeight()
            // After the wrapper, so its hidden line is caption-size too.
            .font(typography.data(.caption))
        }
    }

    private var isStopped: Bool {
        switch state {
        case .stopped: true
        case .creating, .live, .failed, .deleting, .deleteFailed, .clearFailed: false
        }
    }
}
