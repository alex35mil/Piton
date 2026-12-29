import PitonKit
import SwiftUI

/// What a question says between its title and its answers: the agent's reason first, then what it's about, notes, and
/// lists.
struct QuestionContent: View {
    let model: QuestionCardModel
    /// The diffs of the files it would change, from the core.
    let diffs: () async throws -> [FileDiff]
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    private var question: Question { model.open.question }

    var body: some View {
        if let reason = question.asker.reason?.trimmingCharacters(in: .whitespacesAndNewlines), !reason.isEmpty {
            QuestionReason(reason, from: question.asker.kind)
        }
        if let subject = question.subject { subjectView(subject) } else { notes }
        ForEach(Array(model.open.form.details.enumerated()), id: \.offset) { _, detail in
            QuestionDetail(detail: detail, isUnfolded: model.open.isUnfolded(detail)) { model.toggle(detail) }
        }
    }

    private var notes: some View { QuestionNotes(model.open.form.notes) }

    /// What it's about, then its notes: before the diffs, which can be long, and under anything else.
    @ViewBuilder private func subjectView(_ subject: Question.Subject) -> some View {
        switch subject {
        case .command(let command):
            QuestionCode(command)
            notes
        case .changes(let files):
            // Several files' own notes sit with each: the question's come first, and how many there are, since the ones
            // below may be out of sight.
            if files.count > 1 {
                notes
                Text("\(files.count) files").font(typography.content(.caption)).foregroundStyle(theme.dim)
            }
            ChangeDiffs(files: files, more: files.count > 1 ? [] : model.open.form.notes, diffs: diffs)
        case .host(let host):
            QuestionCode(host)
            notes
        case .toolCall(let tool, let server, let arguments):
            let lines = arguments.sorted { $0.key < $1.key }.map { "\($0.key): \($0.value)" }
            QuestionCode(([server.map { "\(tool), on \($0)" } ?? tool] + lines).joined(separator: "\n"))
            notes
        case .preview(let shown, let title):
            QuestionMockup(title: title, shown: shown, session: model.place.session)
            notes
        case .text(let text):
            QuestionCode(text)
            notes
        }
    }
}

/// The mockup a question is about, with the way to it.
private struct QuestionMockup: View {
    let title: String
    let shown: PreviewRevisionRef
    let session: SessionKey
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        HStack(spacing: theme.space.s) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(typography.content(.callout)).foregroundStyle(theme.text)
                Text("Revision \(shown.revision)").font(typography.content(.caption)).foregroundStyle(theme.dim)
            }
            Spacer(minLength: theme.space.s)
            Button("Open Mockup", systemImage: "text.and.command.interface.window") {
                actions.openReviewPanel(.revision(shown), of: session)
            }
            .buttonStyle(PitonButton(.outline, size: .s))
            .focusable(false)
        }
        .padding(theme.space.m)
        .pitonShape(.s, fill: theme.base, border: theme.hairline)
    }
}

/// Why it's asked, in the asker's own words: a quiet block, set apart from what Piton says around it.
private struct QuestionReason: View {
    let reason: String
    let asker: Question.Asker.Kind
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    init(_ reason: String, from asker: Question.Asker.Kind) {
        self.reason = reason
        self.asker = asker
    }

    var body: some View {
        PitonDialogBlock(caption) {
            Text(reason)
                .font(typography.content(.callout))
                .foregroundStyle(theme.text)
                .lineSpacing(theme.lineSpacing)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
    }

    private var caption: String {
        switch asker {
        case .agent: "From agent"
        case .piton, .extension: "Why"
        }
    }
}

/// Sentences that help to answer.
private struct QuestionNotes: View {
    let notes: [Question.Note]
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    init(_ notes: [Question.Note]) { self.notes = notes }

    var body: some View {
        ForEach(Array(notes.enumerated()), id: \.offset) { _, note in
            Text(note.text)
                .font(typography.content(.callout))
                .foregroundStyle(color(note.tone))
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func color(_ tone: Question.Note.Tone) -> Color {
        switch tone {
        case .plain: theme.secondary
        case .warning: theme.warning.fg
        case .loss: theme.danger.fg
        }
    }
}

/// Text to read exactly, in the code font on a well of its own: a command, a path, an entry that's saved.
struct QuestionCode: View {
    let text: String
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .font(typography.data(.footnote))
            .foregroundStyle(theme.text)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.s)
            .frame(maxWidth: .infinity, alignment: .leading)
            .pitonShape(.s, fill: theme.base, border: theme.hairline)
    }
}

/// A list: folded until the user opens it, or whole, with nothing to fold, when a yes approves it.
private struct QuestionDetail: View {
    let detail: Question.Detail
    let isUnfolded: Bool
    let toggle: () -> Void
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            switch detail.role {
            case .approved:
                Text(detail.title).font(typography.content(.footnote)).foregroundStyle(theme.secondary)
            case .context:
                PitonDisclosure(
                    isExpanded: Binding(get: { isUnfolded }, set: { _ in toggle() }), size: .footnote
                ) {
                    Text("\(detail.title) (\(detail.lines.count))").foregroundStyle(theme.secondary)
                }
            }
            if isUnfolded { QuestionCode(detail.lines.joined(separator: "\n")) }
        }
    }
}

/// The files a question would change, one after another: each one's path, what to know about it, and its whole highlighted
/// diff. The question can be answered while they load or when they can't.
private struct ChangeDiffs: View {
    let files: [Question.ChangedFile]
    /// Notes after each file's own.
    let more: [Question.Note]
    let diffs: () async throws -> [FileDiff]
    @State private var loaded: Loaded = .loading
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    private enum Loaded {
        case loading
        /// Each file's, in order.
        case rows([[CodeRow]])
        case failed(String)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.l) {
            ForEach(Array(files.enumerated()), id: \.offset) { at, file in
                VStack(alignment: .leading, spacing: theme.space.s) {
                    QuestionCode(file.path)
                    QuestionNotes(file.notes + more)
                    diff(at)
                }
            }
        }
        .task {
            do {
                loaded = .rows(try await diffs().map { CodeRow.diff($0.diff) })
            } catch {
                loaded = .failed(String(describing: error))
            }
        }
    }

    private func diff(_ at: Int) -> some View {
        Group {
            switch loaded {
            case .loading:
                HStack(spacing: 0) {
                    PitonSpinner(.inline, tone: .accent, label: "Loading diff").padding(.leading, theme.space.s)
                    note("Loading diff…")
                }
            case .rows(let files):
                if files.indices.contains(at) { DiffRows(files[at]) } else { note("This file's diff is missing.") }
            case .failed(let error): note("Couldn't load the diff: \(error)")
            }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .fixedSize(horizontal: false, vertical: true)
        .pitonShape(.s, fill: theme.base, border: theme.hairline)
    }

    private func note(_ text: String) -> some View {
        Text(text).font(typography.data(.footnote)).foregroundStyle(theme.dim).padding(theme.space.s)
    }
}
