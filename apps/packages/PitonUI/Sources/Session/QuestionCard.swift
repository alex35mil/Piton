import PitonKit
import SwiftUI

/// The question the user is asked, whoever asks it: what it's about, what it needs filled in, and its answers. The title
/// and the answers stay in place; what's between them scrolls once it's taller than its room.
struct QuestionCard: View {
    let question: Question
    /// The diff of the change it's about, from the core.
    let diff: () async throws -> FileDiff
    let answer: (QuestionAnswer) -> Void
    @State private var form: QuestionForm
    /// The answer whose own step is open: where "always" saves, or why not.
    @State private var step: QuestionAnswer.Kind?
    @State private var reason = ""
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    init(question: Question, diff: @escaping () async throws -> FileDiff, answer: @escaping (QuestionAnswer) -> Void) {
        self.question = question
        self.diff = diff
        self.answer = answer
        _form = State(initialValue: QuestionForm(question))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                SectionLabel(question.waiting == 0 ? "Needs Input" : "1 of \(question.waiting + 1)", color: color)
                Spacer(minLength: theme.space.s)
                if let deadline = question.deadline {
                    Text(timerInterval: Date.now...max(deadline, .now), countsDown: true)
                        .font(typography.data(.label)).foregroundStyle(theme.dim)
                        .accessibilityLabel("Time left")
                }
            }
            Text(form.title).font(typography.content(.headline)).fixedSize(horizontal: false, vertical: true)
            FittedScroll(min: 0, max: RowMetrics(theme: theme).height(rows: 9)) {
                VStack(alignment: .leading, spacing: 10) { content }
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let offered = question.answers.first(where: { $0.id == step }) {
                stepButtons(offered)
            } else {
                answers
            }
        }
        .pitonCard(border: color.opacity(0.7), fill: theme.overlay, marker: color)
    }

    /// Red is only for losing work.
    private var color: Color { losesWork ? theme.danger.fg : theme.accent.fg }

    private var losesWork: Bool {
        question.answers.contains {
            if case .once(let losesWork) = $0.offer { losesWork } else { false }
        }
    }

    // MARK: What it says

    @ViewBuilder private var content: some View {
        if let reason = question.asker.reason {
            Text(reason).font(typography.content()).textSelection(.enabled)
        }
        if let subject = question.subject { subjectView(subject) }
        ForEach(form.notes, id: \.self) { note in
            Text(note.text).font(typography.content(.callout)).foregroundStyle(noteColor(note.tone))
        }
        ForEach(form.details, id: \.self) { QuestionDetail(detail: $0) }
        if let link = question.link {
            // The address is shown too: the button alone wouldn't say where it goes.
            code(link)
            Button("Open Link") { Browser.open(link) }.buttonStyle(PitonButton(.filled))
        }
        if let choice = question.onlyChoice {
            // A question that's one choice is answered by choosing.
            ForEach(choice.options) { option in
                Button(option.label) { choose(option, in: choice.field) }
                    .buttonStyle(PitonButton(option.recommended ? .filled : .outline))
            }
        } else {
            fields(question.fields)
        }
        if let offered = question.answers.first(where: { $0.id == step }) { stepFields(offered) }
    }

    @ViewBuilder private func subjectView(_ subject: Question.Subject) -> some View {
        switch subject {
        case .command(let command): code(command)
        case .change(let path, _):
            code(path)
            ChangeDiff(diff: diff)
        case .host(let host): code(host)
        case .toolCall(let tool, let server, let arguments):
            let lines = arguments.sorted { $0.key < $1.key }.map { "\($0.key): \($0.value)" }
            code(([server.map { "\(tool), on \($0)" } ?? tool] + lines).joined(separator: "\n"))
        case .text(let text): code(text)
        }
    }

    private func code(_ text: String) -> some View {
        Text(text).font(typography.data(.callout)).textSelection(.enabled)
    }

    private func noteColor(_ tone: Question.Note.Tone) -> Color {
        switch tone {
        case .plain: theme.secondary
        case .warning: theme.warning.fg
        case .loss: theme.danger.fg
        }
    }

    private func fields(_ fields: [Question.Field]) -> some View {
        ForEach(form.visible(fields)) { QuestionField(field: $0, form: $form) }
    }

    /// What an answer's own step asks: where "always" saves and what for, or why not.
    @ViewBuilder private func stepFields(_ offered: Question.Offered) -> some View {
        switch offered.offer {
        case .always(let own):
            DashedRule()
            SectionLabel(offered.label)
            fields(own)
            if let saves = form.saves(own) {
                code(saves.entry)
                Text("Saved in \(saves.file)").font(typography.content(.footnote)).foregroundStyle(theme.dim)
            }
        case .deny:
            DashedRule()
            PitonTextField("Reason, for the agent", text: $reason, axis: .vertical, lines: 1...4, focusOnAppear: true)
        case .once, .untilSettled, .session, .yes, .no, .send, .dismiss: EmptyView()
        }
    }

    // MARK: Answering

    /// Gives `offered`, with the reason only while its field shows: one the user went back from isn't sent.
    private func give(_ offered: Question.Offered) {
        guard let given = form.answer(offered, reason: step == .deny ? reason : "") else { return }
        answer(given)
    }

    private func choose(_ option: Question.Option, in field: String) {
        form.set(field, .picked(.option(option.id)))
        if let send = question.answers.first(where: { $0.id == .send }) { give(send) }
    }

    private var answers: some View {
        PitonFlow(spacing: theme.space.s, lineSpacing: theme.space.s) {
            ForEach(question.answers) { offered in
                if question.onlyChoice == nil || offered.id != .send { answerButtons(offered) }
            }
        }
    }

    @ViewBuilder private func answerButtons(_ offered: Question.Offered) -> some View {
        switch offered.offer {
        case .once(let losesWork):
            button(offered, role: losesWork ? .danger : .accent)
        case .untilSettled, .session, .yes, .send:
            button(offered, role: .accent)
        case .no, .dismiss:
            button(offered, role: .quiet)
        case .always:
            Button("\(offered.label)…") { step = .always }.buttonStyle(PitonButton(.outline))
        case .deny(let takesReason):
            button(offered, role: .quiet)
            if takesReason {
                Button("\(offered.label) with Reason…") { step = .deny }
                    .buttonStyle(PitonButton(.outline, role: .quiet))
            }
        }
    }

    /// Gives `offered`: filled when it's the question's first answer. Off until the fields it needs are filled in.
    private func button(_ offered: Question.Offered, role: Role) -> some View {
        Button(offered.label) { give(offered) }
            .buttonStyle(PitonButton(offered.id == question.answers.first?.id ? .filled : .outline, role: role))
            .disabled(form.answer(offered) == nil)
    }

    private func stepButtons(_ offered: Question.Offered) -> some View {
        HStack {
            Button(offered.id == .always ? "Save and Allow" : offered.label) { give(offered) }
                .buttonStyle(PitonButton(.filled, role: offered.id == .always ? .accent : .quiet))
                .disabled(form.answer(offered, reason: reason) == nil)
            Button("Back") { step = nil }.buttonStyle(PitonButton(.outline, role: .quiet))
        }
    }
}

extension Question {
    /// The one choice the question is, when choosing answers it: nothing else to fill in, nothing chosen yet, and no
    /// answer of the user's own.
    fileprivate var onlyChoice: (field: String, options: [Question.Option])? {
        guard fields.count == 1, let field = fields.first, case .choice(let choice) = field.input,
            choice.chosen == nil, !choice.own, choice.options.allSatisfy(\.reveals.fields.isEmpty)
        else { return nil }
        return (field.id, choice.options)
    }
}

/// A list: folded until the user opens it, or open from the start when a yes approves it.
private struct QuestionDetail: View {
    let detail: Question.Detail
    @State private var isExpanded: Bool
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    init(detail: Question.Detail) {
        self.detail = detail
        _isExpanded = State(initialValue: detail.role == .approved)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            PitonDisclosure(isExpanded: $isExpanded, size: .footnote) {
                Text("\(detail.title) (\(detail.lines.count))").foregroundStyle(theme.secondary)
            }
            if isExpanded {
                Text(detail.lines.joined(separator: "\n"))
                    .font(typography.data(.footnote)).foregroundStyle(theme.secondary).textSelection(.enabled)
                    .padding(.leading, theme.space.m)
            }
        }
    }
}

/// One field of a question.
private struct QuestionField: View {
    let field: Question.Field
    @Binding var form: QuestionForm
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if !field.label.isEmpty { label(field.label) }
            switch field.input {
            case .choice(let choice):
                ChoiceInput(choice: choice, picked: form.picked(field.id)) { form.set(field.id, .picked($0)) }
            case .choices(let options, _):
                ForEach(options) { option in
                    Toggle(isOn: isChosen(option.id, among: options)) { OptionLabel(option: option) }
                        .toggleStyle(PitonToggle())
                }
            case .text(let text):
                PitonTextField(
                    text.placeholder ?? "Answer",
                    text: Binding(get: { form.text(field.id) }, set: { form.set(field.id, .text($0)) }),
                    axis: .vertical, lines: text.multiline ? 4...12 : 1...3)
            case .settings(let settings):
                ForEach(settings) { setting in
                    label(setting.label)
                    if let description = setting.description {
                        Text(description).font(typography.content(.footnote)).foregroundStyle(theme.dim)
                    }
                    ChoiceInput(choice: setting.choice, picked: form.settings(field.id)[setting.id]) {
                        form.set(field.id, .settings(form.settings(field.id).merging([setting.id: $0]) { $1 }))
                    }
                }
            }
        }
    }

    private func label(_ text: String) -> some View {
        Text(text).font(typography.content(.footnote)).foregroundStyle(theme.dim)
    }

    /// The chosen options stay in the question's order.
    private func isChosen(_ option: String, among options: [Question.Option]) -> Binding<Bool> {
        Binding(
            get: { form.chosen(field.id).contains(option) },
            set: { on in
                let chosen = form.chosen(field.id).filter { $0 != option } + (on ? [option] : [])
                form.set(field.id, .chosen(options.map(\.id).filter(chosen.contains)))
            })
    }
}

/// A choice's options, and a field for the user's own answer when it takes one.
private struct ChoiceInput: View {
    let choice: Question.Choice
    let picked: Question.Picked?
    let pick: (Question.Picked) -> Void
    @Environment(\.theme) private var theme

    /// Few and short enough to sit side by side.
    private var isSwitch: Bool {
        picked != nil && !choice.own && (2...3).contains(choice.options.count)
            && choice.options.allSatisfy { $0.label.count <= 18 && $0.description == nil }
    }

    var body: some View {
        if isSwitch, let picked {
            PitonSegmented(
                selection: Binding(get: { picked }, set: { pick($0) }),
                options: choice.options.map { (.option($0.id), $0.label) })
        } else {
            ForEach(choice.options) { option in
                Button {
                    pick(.option(option.id))
                } label: {
                    OptionLabel(option: option)
                }
                .buttonStyle(PitonButton(picked == .option(option.id) ? .filled : .outline))
                .accessibilityAddTraits(picked == .option(option.id) ? .isSelected : [])
            }
        }
        if choice.own {
            PitonTextField("Something else", text: Binding(get: { own }, set: { pick(.own($0)) }))
        }
    }

    private var own: String {
        if case .own(let text) = picked { text } else { "" }
    }
}

private struct OptionLabel: View {
    let option: Question.Option
    @Environment(\.typography) private var typography

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(option.label)
            if let description = option.description {
                Text(description).font(typography.content(.footnote)).opacity(0.75)
            }
        }
    }
}

/// The highlighted diff of the change a question is about. The question can be answered while it loads or when it can't.
private struct ChangeDiff: View {
    let diff: () async throws -> FileDiff
    @State private var loaded: Loaded = .loading
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    private enum Loaded {
        case loading
        case rows([CodeRow])
        case failed(String)
    }

    var body: some View {
        Group {
            switch loaded {
            case .loading:
                HStack(spacing: 0) {
                    PitonSpinner(.inline, tone: .accent, label: "Loading diff").padding(.leading, theme.space.s)
                    note("Loading diff…")
                }
            case .rows(let rows): PitonCode(rows)
            case .failed(let error): note("Couldn't load the diff: \(error)")
            }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .fixedSize(horizontal: false, vertical: true)
        .background(theme.base)
        .overlay(Rectangle().stroke(theme.hairline, lineWidth: theme.borderWidth))
        .task {
            do {
                loaded = .rows(CodeRow.diff(try await diff().diff))
            } catch {
                loaded = .failed(String(describing: error))
            }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(typography.data(.footnote)).foregroundStyle(theme.dim).padding(8)
    }
}
