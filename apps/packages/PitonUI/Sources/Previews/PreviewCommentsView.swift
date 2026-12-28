import PitonKit
import SwiftUI

/// The comments on the shown mockup, in groups seen from the shown revision, with Send as their last line: a column beside
/// the page, or under it (`PreviewCommentsPlace`). A draft is written in its row. Folded, they're one line.
struct PreviewCommentsView: View {
    let model: PreviewPanelModel
    let place: PreviewCommentsPlace
    /// The most the list takes under the page.
    let room: CGFloat
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    private var commenting: PreviewCommenting { model.commenting }

    /// A row's text reads, and its Delete is close to it, however wide the panel is.
    private static let rowWidth: CGFloat = 720

    var body: some View {
        if let shown = model.panel.shown, model.listsComments {
            let comments = PreviewComments(of: shown)
            // One structure in both places: moving between them keeps the caret.
            VStack(alignment: .leading, spacing: 0) {
                switch place {
                case .below: PitonDivider()
                case .beside: EmptyView()
                }
                HStack(spacing: theme.space.s) {
                    heading(comments)
                    if model.showsCommentsFolded { send(comments) }
                }
                .frame(minHeight: 28)
                .padding(.horizontal, theme.space.l)
                .padding(.vertical, theme.space.xs)
                if !model.showsCommentsFolded {
                    list(comments, shown)
                    footer(comments)
                }
            }
            .frame(width: width, alignment: .topLeading)
            .background(theme.raised)
            .overlay(alignment: .leading) {
                switch place {
                case .below: EmptyView()
                case .beside: PitonDivider(axis: .vertical)
                }
            }
            .environment(\.surfaceLevel, .raised)
            .disabled(model.isSending)
            .focusArea(.comments)
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Comments")
        }
    }

    private var width: CGFloat? {
        switch place {
        case .beside: PreviewCommentsPlace.width
        case .below: nil
        }
    }

    private func heading(_ comments: PreviewComments) -> some View {
        HStack(spacing: 0) {
            PitonDisclosure(
                isExpanded: Binding(
                    get: { !model.showsCommentsFolded },
                    set: { _ in actions.perform(.reviewPanel(.toggleComments)) }),
                size: .callout
            ) {
                Text(comments.all.isEmpty ? "Comments" : "Comments (\(comments.all.count))")
            }
            Spacer(minLength: 0)
        }
    }

    // MARK: List

    private func list(_ comments: PreviewComments, _ shown: PreviewPanel.Shown) -> some View {
        ScrollViewReader { proxy in
            FittedScroll(min: 0, max: listHeight) {
                VStack(alignment: .leading, spacing: theme.space.s) {
                    ForEach(
                        CommentEntry.list(comments, writing: commenting.writing, olderShown: model.olderShown)
                    ) { entry in
                        switch entry {
                        case .heading(let group, let count): groupHeading(group, count)
                        case .comment(let listed): row(listed, comments, shown)
                        }
                    }
                }
                .frame(maxWidth: Self.rowWidth, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, theme.space.l)
                // The selected row's outline isn't cut off.
                .padding(.vertical, theme.space.xs)
            }
            .onChange(of: commenting.writing == nil ? model.selected.map(CommentEntry.ID.number) : .writing) {
                _, row in
                if let row { proxy.scrollTo(row) }
            }
        }
    }

    private var listHeight: CGFloat? {
        switch place {
        case .beside: nil
        case .below: room
        }
    }

    @ViewBuilder private func groupHeading(_ group: PreviewComments.Group, _ count: Int) -> some View {
        let title = HStack(spacing: theme.space.s) {
            Text(group.title).font(typography.content(.callout).weight(.semibold)).foregroundStyle(theme.text)
            Text("\(count)").font(typography.content(.callout)).foregroundStyle(theme.dim)
        }
        Group {
            switch group {
            case .thisRevision, .newer, .toCheck: title.accessibilityElement(children: .combine)
            case .older:
                PitonDisclosure(
                    isExpanded: Binding(get: { model.olderShown }, set: { model.olderShown = $0 }), size: .callout
                ) { title }
            }
        }
        .accessibilityAddTraits(.isHeader)
        .padding(.top, theme.space.s)
    }

    private func row(_ listed: ListedComment, _ comments: PreviewComments, _ shown: PreviewPanel.Shown) -> some View {
        let comment = listed.comment
        let writing = listed.id == .writing ? commenting.writing : nil
        return CommentRow(
            number: comment?.number, form: comment.map(PitonPin.Form.init) ?? .filled,
            title: (comment?.target ?? writing?.target)?.title ?? "",
            place: comment.flatMap(comments.place),
            standing: comment.map(comments.standing) ?? .unsent,
            isSelected: comment != nil && model.selected == comment?.number,
            select: { if let comment { Task { await model.select(comment) } } },
            delete: { delete(comment, shown) },
            content: {
                if let writing {
                    CommentField(writing: writing)
                } else if let comment {
                    Text(comment.text)
                        .font(typography.content(.callout))
                        .foregroundStyle(theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
            })
    }

    /// Deletes a draft; without a comment, the one being written that the host doesn't have yet.
    private func delete(_ comment: PreviewComment?, _ shown: PreviewPanel.Shown) {
        guard let comment else {
            Task { await commenting.discard() }
            return
        }
        let of = PreviewCommentRef(preview: shown.preview.id, number: comment.number)
        actions.run("Comment wasn't deleted") { try await commenting.delete(of) }
    }

    // MARK: Send

    /// How to choose a part, while one is chosen, and Send.
    @ViewBuilder private func footer(_ comments: PreviewComments) -> some View {
        let hints = commenting.isActive && commenting.writing == nil
        if hints || model.sendsComments {
            VStack(spacing: 0) {
                PitonDivider()
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: theme.space.m) {
                        if hints { hint.lineLimit(1) }
                        Spacer(minLength: 0)
                        send(comments)
                    }
                    VStack(alignment: .trailing, spacing: theme.space.s) {
                        if hints {
                            hint.fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        send(comments)
                    }
                }
                .padding(.horizontal, theme.space.l)
                .padding(.vertical, theme.space.s)
            }
        }
    }

    private var hint: some View {
        #if os(macOS)
            let text = "Click the part to comment on, or choose it with the arrows and \u{21a9}."
        #else
            let text = "Tap the part to comment on."
        #endif
        return Text(text).font(typography.content(.footnote)).foregroundStyle(theme.dim)
    }

    @ViewBuilder private func send(_ comments: PreviewComments) -> some View {
        if model.sendsComments {
            Button(comments.drafts == 1 ? "Send Comment" : "Send \(comments.drafts) Comments") {
                actions.perform(.reviewPanel(.sendComments))
            }
            .buttonStyle(PitonButton(.filled, size: .s))
            .fixedSize()
            .disabled(!model.canSend)
            // Its key wherever the focus is: it works once that's in the panel.
            .pitonTooltip(
                actions.help("Send to agent", .reviewPanel(.sendComments), on: KeymapContext.focusedReviewPanel.path),
                tap: .containerTaps)
        }
    }
}

/// The panel's last line while the agent waits for a variant to be picked: its question, and the pick, which takes the unsent
/// comments along in Send's place.
struct PreviewPickBar: View {
    let model: PreviewPanelModel
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        if let pick = model.pick, let shown = model.panel.shown {
            VStack(spacing: 0) {
                PitonDivider()
                HStack(alignment: .center, spacing: theme.space.s) {
                    VStack(alignment: .leading, spacing: 2) {
                        PitonInlineText(pick.question.title, size: .callout, weight: .semibold)
                            .foregroundStyle(theme.text)
                        if shown.preview.comments.contains(where: \.isDraft) {
                            Text("Your unsent comments go with it")
                                .font(typography.content(.caption))
                                .foregroundStyle(theme.dim)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: theme.space.s)
                    Button("Skip") { actions.perform(.reviewPanel(.skipPick)) }
                        .buttonStyle(PitonButton(.ghost, role: .quiet, size: .s))
                        .fixedSize()
                    if let variant = model.pickable {
                        Button("Pick \u{201c}\(variant.name)\u{201d}") { actions.perform(.reviewPanel(.pickVariant)) }
                            .buttonStyle(PitonButton(.filled, size: .s))
                            .fixedSize()
                            .pitonTooltip(
                                actions.help("Pick Shown Variant", .reviewPanel(.pickVariant)), tap: .containerTaps)
                    } else {
                        Button("Show Revision \(pick.on.revision)") {
                            model.change { $0.show(revision: pick.on.revision) }
                        }
                        .buttonStyle(PitonButton(.filled, size: .s))
                        .fixedSize()
                    }
                }
                .padding(.horizontal, theme.space.l)
                .padding(.vertical, theme.space.s)
            }
            .background(theme.raised)
            .environment(\.surfaceLevel, .raised)
            .disabled(model.isSending)
            .accessibilityElement(children: .contain)
            .accessibilityLabel("The agent asks: \(PitonInlineText.plain(pick.question.title))")
        }
    }
}

/// A line of the list: a group's heading, or a comment. All in one list, so a comment that moves to another group as another
/// revision is shown stays the same row.
enum CommentEntry: Identifiable, Equatable {
    case heading(PreviewComments.Group, count: Int)
    case comment(ListedComment)

    enum ID: Hashable {
        case heading(PreviewComments.Group)
        case writing
        case number(Int)
    }

    var id: ID {
        switch self {
        case .heading(let group, _): .heading(group)
        case .comment(let listed):
            switch listed.id {
            case .writing: .writing
            case .number(let number): .number(number)
            }
        }
    }

    @MainActor static func list(
        _ comments: PreviewComments, writing: CommentWriting?, olderShown: Bool
    ) -> [CommentEntry] {
        let isListed = writing == nil || comments.all.contains { $0.number == writing?.number }
        // One the host doesn't have, or the list doesn't show yet, is about the shown revision.
        let new = isListed ? [] : [ListedComment(id: .writing, comment: nil)]
        return PreviewComments.Group.allCases.flatMap { group -> [CommentEntry] in
            var rows = (comments.sections.first { $0.group == group }?.comments ?? []).map { comment in
                ListedComment(
                    id: writing != nil && writing?.number == comment.number ? .writing : .number(comment.number),
                    comment: comment)
            }
            var shows = true
            switch group {
            case .thisRevision: rows += new
            case .newer, .toCheck: break
            case .older: shows = olderShown
            }
            guard !rows.isEmpty else { return [] }
            return [.heading(group, count: rows.count)] + (shows ? rows.map(CommentEntry.comment) : [])
        }
    }
}

/// A comment's row. The one being written is the same row all along: a new comment gets its number while its text is
/// typed, and another row would take the caret with it.
struct ListedComment: Equatable {
    enum ID: Hashable {
        case writing
        case number(Int)
    }

    let id: ID
    /// None for a new one the host doesn't have, or the list doesn't show yet.
    let comment: PreviewComment?
}

/// One comment in the list, on a surface of its own: its pin, what it's about, and where when that's elsewhere; what's said,
/// or the field it's written in; and how far it is, with Delete while it's unsent.
private struct CommentRow<Content: View>: View {
    let number: Int?
    let form: PitonPin.Form
    let title: String
    let place: String?
    let standing: PreviewComments.Standing
    let isSelected: Bool
    let select: () -> Void
    let delete: () -> Void
    @ViewBuilder let content: () -> Content
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(\.surfaceLevel) private var level

    var body: some View {
        HStack(alignment: .top, spacing: theme.space.m) {
            PitonPin(number: number, form: form, selected: isSelected)
            VStack(alignment: .leading, spacing: theme.space.xs) {
                HStack(spacing: theme.space.s) {
                    Text(title)
                        .font(typography.content(.caption))
                        .foregroundStyle(theme.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Spacer(minLength: 0)
                    if let place { PitonBadge(place, lettering: .verbatim, form: .outlined).layoutPriority(1) }
                }
                .frame(minHeight: PitonPin.size)
                content()
                state
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(theme.space.m)
        .pitonShape(.m, fill: theme.surface(level.next), border: isSelected ? theme.accent.fg : nil)
        .contentShape(Rectangle())
        .onTapGesture(perform: select)
        .accessibilityElement(children: .contain)
        .accessibilityAction(.default, select)
    }

    @ViewBuilder private var state: some View {
        switch standing {
        case .unsent:
            HStack(spacing: theme.space.s) {
                caption("Not sent yet", theme.dim)
                Spacer(minLength: 0)
                Button(action: delete) {
                    // Room to hit it, which the line doesn't take.
                    Text("Delete").padding(.vertical, theme.space.m).padding(.leading, theme.space.l)
                }
                .buttonStyle(PitonButton(.bare, role: .danger))
                .font(typography.content(.caption))
                .padding(.vertical, -theme.space.m)
                .focusable(false)
                .accessibilityLabel(number.map { "Delete Comment \($0)" } ?? "Delete Comment")
            }
        case .sent: caption("Sent", theme.dim)
        case .unanswered: caption("No answer from the agent yet", theme.warning.fg)
        case .answered(let revision, let text):
            HStack(alignment: .firstTextBaseline, spacing: theme.space.xs) {
                Image(systemName: "arrow.turn.down.right").foregroundStyle(theme.dim)
                Text("\(Text("Revision \(revision):").foregroundStyle(theme.dim)) \(text)")
                    .foregroundStyle(theme.secondary)
            }
            .font(typography.content(.footnote))
            .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func caption(_ text: String, _ color: Color) -> some View {
        Text(text).font(typography.content(.caption)).foregroundStyle(color)
    }
}

private struct CommentField: View {
    @Bindable var writing: CommentWriting
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            PitonTextField(
                "What should change?", text: $writing.text, axis: .vertical, lines: 1...6, focus: $writing.focused)
            if let failure = writing.failure {
                Text("Not saved: \(failure). Leave comment mode, or press Esc, to discard the change.")
                    .font(typography.content(.caption))
                    .foregroundStyle(theme.danger.fg)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}
