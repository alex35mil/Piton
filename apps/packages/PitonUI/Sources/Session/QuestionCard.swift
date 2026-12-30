import PitonKit
import SwiftUI

/// The question the user is asked, whoever asks it, over the prompt box. The title and the answers stay in place and
/// what's between them scrolls; the card is never taller than `room`. When the title and the answers alone don't fit
/// there (a phone with its keyboard up), all of it scrolls. What it shows and does is `OpenQuestion`'s, through its
/// `QuestionCardModel`.
struct QuestionCard: View {
    let question: Question
    /// The height there is above the prompt box; nil until it's measured.
    let room: CGFloat?
    let diffs: () async throws -> [FileDiff]
    @State private var model: QuestionCardModel
    /// The parts' own heights, which don't change with what's pinned.
    @State private var heights = Heights()
    @State private var moreShown = false
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions
    #if os(iOS)
        @State private var keyboard = OnScreenKeyboard.shared
    #endif

    struct Heights: Equatable {
        var header: CGFloat = 0
        var content: CGFloat = 0
        var answers: CGFloat = 0
        var hints: CGFloat = 0

        /// The least of the content that's worth scrolling in.
        static let least: CGFloat = 88

        /// Whether the title and the answers stay in place in `room`.
        func pins(in room: CGFloat) -> Bool {
            header + answers + hints + min(content, Self.least) <= room
        }

        /// How tall the part that scrolls is.
        func scrolled(in room: CGFloat) -> CGFloat {
            if pins(in: room) { return min(content, room - header - answers - hints) }
            return min(header + content + answers, max(room - hints, 0))
        }
    }

    init(model: QuestionCardModel, question: Question, room: CGFloat?, diffs: @escaping () async throws -> [FileDiff]) {
        self.question = question
        self.room = room
        self.diffs = diffs
        _model = State(initialValue: model)
    }

    var body: some View {
        let room = room ?? .infinity
        let pinned = heights.pins(in: room)
        let rows = model.open.rows
        VStack(spacing: 0) {
            if pinned { header }
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(spacing: 0) {
                        if !pinned { header }
                        content(rows)
                        if !pinned { answers(rows) }
                    }
                }
                .scrollBounceBehavior(.basedOnSize)
                .scrolls(by: model.scroll) { model.overflows = $0 }
                .onChange(of: model.open.highlighted) { _, row in
                    guard let row, model.hasKeys else { return }
                    proxy.scrollTo(row)
                }
            }
            .frame(height: heights.scrolled(in: room))
            if pinned { answers(rows) }
            if model.layout == .keys { hints.measured { heights.hints = $0 } }
        }
        .frame(maxWidth: .infinity)
        .pitonShape(.l, fill: theme.overlay, border: model.hasKeys ? theme.accent.fg : theme.hairline)
        .clipShape(PitonShape(.l, in: theme))
        .environment(\.surfaceLevel, .overlay)
        .disabled(model.isSending)
        .opacity(model.isSending ? theme.control.disabled : 1)
        .onAppear { model.appear() }
        .onDisappear { model.disappear() }
        .onChange(of: question) { _, now in model.update(now) }
        .onChange(of: model.hasKeys) { model.keysMoved() }
        #if os(iOS)
            .onChange(of: keyboard.isUp) { moreShown = false }
        #endif
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Question: \(PitonInlineText.plain(model.open.title))")
    }

    // MARK: Title

    private var header: some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            if question.waiting > 0 || question.deadline != nil {
                HStack {
                    if question.waiting > 0 { Text("1 of \(question.waiting + 1)") }
                    Spacer(minLength: theme.space.s)
                    if let deadline = question.deadline { TimeLeft(deadline: deadline) }
                }
                .font(typography.content(.caption))
                .foregroundStyle(theme.dim)
            }
            HStack(alignment: .firstTextBaseline, spacing: theme.space.s) {
                if model.open.step != nil {
                    Button("Back", systemImage: "chevron.left") { model.back() }
                        .buttonStyle(PitonButton(.glyph, role: .quiet))
                        .glyphEdge([.leading, .trailing, .vertical])
                        .focusable(false)
                }
                PitonInlineText(model.open.title, size: .headline, weight: .semibold)
                    .foregroundStyle(theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, theme.space.l)
        .padding(.top, theme.space.m)
        .padding(.bottom, theme.space.s)
        .measured { heights.header = $0 }
    }

    // MARK: Between

    private func content(_ rows: [OpenQuestion.Row]) -> some View {
        let fields = rows.filter { $0.place == .content }
        return VStack(alignment: .leading, spacing: theme.space.s) {
            if model.open.step == nil { QuestionContent(model: model, diffs: diffs) }
            if !fields.isEmpty {
                VStack(spacing: 2) { ForEach(fields) { row($0) } }
                    // A row's own room reaches past the text's edge, so its label lines up with it.
                    .padding(.horizontal, -theme.space.s)
            }
            if let saves = model.open.saves {
                QuestionCode(saves.entry)
                Text("Saved in \(saves.file)")
                    .font(typography.content(.footnote))
                    .foregroundStyle(theme.dim)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, theme.space.l)
        .padding(.bottom, theme.space.m)
        .measured { heights.content = $0 }
    }

    private func row(_ row: OpenQuestion.Row) -> some View {
        QuestionRow(
            row: row,
            lead: lead(row),
            isHighlighted: model.hasKeys && model.open.highlighted == row.id, model: model
        )
        .id(row.id)
    }

    private func lead(_ row: OpenQuestion.Row) -> QuestionRow.Lead {
        switch (model.layout, model.open.arrangement) {
        case (.touch, .form), (.touch, .list), (.keys, .form): .none
        case (.keys, .list): model.open.numbered.firstIndex(of: row).map { .number($0 + 1) } ?? .none
        }
    }

    // MARK: Answers

    private func answers(_ rows: [OpenQuestion.Row]) -> some View {
        let answers = rows.filter { $0.place != .content }
        return VStack(spacing: 0) {
            if !answers.isEmpty {
                PitonDivider()
                Group {
                    switch (model.layout, model.open.arrangement) {
                    case (.keys, .list): VStack(spacing: 2) { ForEach(answers) { row($0) } }
                    case (.keys, .form): FormAnswers(rows: answers, model: model).padding(theme.space.s)
                    case (.touch, .list), (.touch, .form):
                        TouchAnswers(rows: answers, isFolded: foldsAnswers, unfold: unfold, model: model)
                    }
                }
                .padding(theme.space.s)
            }
        }
        .measured { heights.answers = $0 }
    }

    /// The question's own answers past the first two, while the on-screen keyboard takes the room. A step's never are.
    private var foldsAnswers: Bool {
        #if os(iOS)
            keyboard.isUp && model.open.step == nil && !moreShown
        #else
            false
        #endif
    }

    private func unfold() { moreShown = true }

    // MARK: Keys

    /// The keys that work now, as the keymap has them.
    private var hints: some View {
        PitonFlow(spacing: theme.space.m, lineSpacing: theme.space.xs) {
            if model.hasKeys {
                let open = model.open
                if open.stops.count > 1 { hint(.selectNextQuestionRow, "Move") }
                switch open.arrangement {
                case .list: hint(.chooseQuestionRow, "Choose")
                // Its buttons say their keys, and the page's row its own.
                case .form(.choosesRow):
                    if !open.isTyping, open.highlighted != .link, let row = open.highlighted {
                        hint(.chooseQuestionRow, open.opens(row) ? "Open" : "Toggle")
                    }
                case .form(.sends): EmptyView()
                }
                if open.highlighted == .link {
                    // Its row says what ↩ does.
                    #if os(macOS)
                        hint(KeyChord(.c, [.command]), "Copy link")
                    #endif
                } else if open.arrangement != .form(.choosesRow), open.canToggle, let row = open.highlighted {
                    hint(.toggleQuestionRow, open.opens(row) ? "Open" : "Toggle")
                }
                if open.takesNewline { hint(.insertNewline, "New line", on: KeymapContext.prompt.path) }
                if open.hasFolds { hint(.toggleQuestionDetails, "Details") }
                if model.overflows { hint(.scrollQuestionDown, "Scroll") }
                if open.step != nil { hint(.goBackInQuestion, "Back") }
            } else {
                hint(.answerQuestion, "Answer", on: KeymapContext.prompt.path)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, theme.space.l)
        .padding(.bottom, theme.space.s)
        .padding(.top, theme.space.xs)
        .accessibilityHidden(true)
    }

    /// A key that's no binding: the Edit menu's.
    private func hint(_ chord: KeyChord, _ title: String) -> some View {
        HStack(spacing: theme.space.xs) {
            PitonKeycap(chord)
            Text(title).font(typography.content(.caption)).foregroundStyle(theme.dim)
        }
    }

    private func hint(_ action: AppAction, _ title: String, on path: [KeymapContext]? = nil) -> some View {
        HStack(spacing: theme.space.xs) {
            PitonActionKeycap(action: action, path: path ?? actions.path)
            Text(title).font(typography.content(.caption)).foregroundStyle(theme.dim)
        }
    }
}

/// How long the user has: whole minutes, then the last one's seconds.
private struct TimeLeft: View {
    let deadline: Date

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            Text(Self.text(deadline.timeIntervalSince(context.date)))
        }
        .monospacedDigit()
    }

    static func text(_ seconds: TimeInterval) -> String {
        let seconds = max(Int(seconds.rounded(.up)), 0)
        return seconds >= 60 ? "\(seconds / 60) min left" : "\(seconds) s left"
    }
}

extension View {
    fileprivate func measured(_ height: @escaping (CGFloat) -> Void) -> some View {
        onGeometryChange(for: CGFloat.self) {
            $0.size.height
        } action: {
            height($0)
        }
    }
}
