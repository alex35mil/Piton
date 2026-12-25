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
    let diff: () async throws -> FileDiff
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

    init(model: QuestionCardModel, question: Question, room: CGFloat?, diff: @escaping () async throws -> FileDiff) {
        self.question = question
        self.room = room
        self.diff = diff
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
                    withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo(row) }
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
        .accessibilityLabel("Question: \(model.open.title)")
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
                Text(model.open.title)
                    .font(typography.content(.headline).weight(.semibold))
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
            if model.open.step == nil { QuestionContent(model: model, diff: diff) }
            if !fields.isEmpty {
                VStack(spacing: 2) { ForEach(fields) { row($0, in: rows) } }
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

    private func row(_ row: OpenQuestion.Row, in rows: [OpenQuestion.Row]) -> some View {
        QuestionRow(
            row: row,
            number: {
                switch model.layout {
                case .keys: rows.firstIndex(of: row).map { $0 + 1 }
                case .touch: nil
                }
            }(),
            isHighlighted: model.hasKeys && model.open.highlighted == row.id, model: model
        )
        .id(row.id)
    }

    // MARK: Answers

    private func answers(_ rows: [OpenQuestion.Row]) -> some View {
        let answers = rows.filter { $0.place != .content }
        return VStack(spacing: 0) {
            if !answers.isEmpty {
                PitonDivider()
                Group {
                    switch model.layout {
                    case .keys: VStack(spacing: 2) { ForEach(answers) { row($0, in: rows) } }
                    case .touch:
                        TouchAnswers(rows: answers, isFolded: foldsAnswers, unfold: unfold, model: model)
                    }
                }
                .padding(theme.space.s)
            }
        }
        .measured { heights.answers = $0 }
    }

    /// The question's own answers past the first two, while the on-screen keyboard takes the room. A step's never are:
    /// Stop the run is one of two.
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
                hint(.selectNextQuestionRow, "Move")
                if open.highlighted != nil { hint(.chooseQuestionRow, "Choose") }
                if open.hasSwitch, !open.isTyping { hint(.nextQuestionOption, "Switch") }
                if open.hasFolds, !open.isTyping { hint(.toggleQuestionDetails, "Details") }
                if model.overflows { hint(.scrollQuestionDown, "Scroll") }
                if open.canAccept { hint(.acceptQuestion, open.step == nil ? "Send" : "Done") }
                hint(.goBackInQuestion, open.step == nil ? "Prompt" : "Back")
            } else {
                hint(.answerQuestion, "Answer")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, theme.space.l)
        .padding(.bottom, theme.space.s)
        .padding(.top, theme.space.xs)
        .accessibilityHidden(true)
    }

    private func hint(_ action: AppAction, _ title: String) -> some View {
        HStack(spacing: theme.space.xs) {
            PitonActionKeycap(
                action: action, path: model.hasKeys ? actions.path : KeymapContext.prompt.path)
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
