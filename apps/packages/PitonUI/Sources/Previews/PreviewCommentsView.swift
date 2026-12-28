import PitonKit
import SwiftUI

/// What lies over the shown page: the outline of the part being chosen or written about, and the comments' pins.
struct CommentPins: View {
    let model: PreviewPanelModel
    @Environment(\.theme) private var theme

    /// Where each pin goes: its part's corner, beside the pins of earlier comments that have the same one.
    static func corners(_ places: [Int: CGRect]) -> [Int: CGPoint] {
        var corners: [Int: CGPoint] = [:]
        for (number, place) in places.sorted(by: { $0.key < $1.key }) {
            var corner = place.origin
            while corners.values.contains(where: {
                abs($0.x - corner.x) < PitonPin.size / 2 && abs($0.y - corner.y) < PitonPin.size / 2
            }) {
                corner.x += PitonPin.size + 2
            }
            corners[number] = corner
        }
        return corners
    }

    /// Whether the comment being written has no pin of its own yet.
    private var writingIsUnlisted: Bool {
        guard let number = model.commenting.writing?.number else { return true }
        return model.pins[number] == nil
    }

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.clear
            if let part = model.commenting.outlined, part.frame.width > 0 {
                Rectangle()
                    .strokeBorder(theme.accent.fg, lineWidth: 2)
                    .background(theme.accent.fg.opacity(0.08))
                    .frame(width: part.frame.width, height: part.frame.height)
                    .offset(x: part.frame.minX, y: part.frame.minY)
                    .allowsHitTesting(false)
            }
            let corners = Self.corners(model.pins)
            ForEach(model.panel.comments?.here ?? []) { comment in
                if let corner = corners[comment.number] {
                    Button {
                        Task { await model.select(comment) }
                    } label: {
                        PitonPin(
                            number: comment.number, role: comment.isDraft ? .accent : .quiet,
                            selected: model.selected == comment.number)
                    }
                    .buttonStyle(.plain)
                    .focusable(false)
                    .modifier(PinPlace(corner: corner))
                    .accessibilityLabel("Comment \(comment.number): \(comment.text)")
                }
            }
            if let part = model.commenting.writing?.part, writingIsUnlisted {
                PitonPin(number: nil, selected: true)
                    .modifier(PinPlace(corner: part.frame.origin))
                    .allowsHitTesting(false)
            }
        }
    }
}

/// Over its part's corner, never cut off by the page's top or leading edge.
private struct PinPlace: ViewModifier {
    let corner: CGPoint

    func body(content: Content) -> some View {
        let half = PitonPin.size / 2
        content.offset(x: max(corner.x - half, 2), y: max(corner.y - half, 2))
    }
}

/// The panel's bottom: the pick the agent waits for, then the comments on the shown mockup, the page's own first. A draft
/// is written in its row.
struct PreviewCommentsView: View {
    let model: PreviewPanelModel
    /// The most the list takes.
    let room: CGFloat
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions

    private var commenting: PreviewCommenting { model.commenting }

    var body: some View {
        if let shown = model.panel.shown {
            let comments = PreviewComments(of: shown)
            let listed = !comments.all.isEmpty || commenting.isActive
            if listed || model.pick != nil {
                VStack(spacing: 0) {
                    PitonDivider()
                    if let pick = model.pick { pickBar(pick, shown) }
                    if listed {
                        if model.pick != nil { PitonDivider() }
                        heading(comments)
                        if !model.commentsFolded || commenting.writing != nil { list(comments, shown) }
                    }
                }
                .background(theme.raised)
                .environment(\.surfaceLevel, .raised)
                .disabled(model.isSending)
            }
        }
    }

    // MARK: Pick

    private func pickBar(_ pick: PreviewPick, _ shown: PreviewPanel.Shown) -> some View {
        HStack(alignment: .center, spacing: theme.space.s) {
            VStack(alignment: .leading, spacing: 2) {
                PitonInlineText(pick.question.title, size: .callout, weight: .semibold).foregroundStyle(theme.text)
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
                    .pitonTooltip(help("Pick Shown Variant", .pickVariant), tap: .containerTaps)
            } else {
                Button("Show Revision \(pick.on.revision)") { model.change { $0.show(revision: pick.on.revision) } }
                    .buttonStyle(PitonButton(.filled, size: .s))
                    .fixedSize()
            }
        }
        .padding(.horizontal, theme.space.l)
        .padding(.vertical, theme.space.s)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("The agent asks: \(PitonInlineText.plain(pick.question.title))")
    }

    // MARK: List

    private func heading(_ comments: PreviewComments) -> some View {
        HStack(spacing: theme.space.s) {
            PitonDisclosure(
                isExpanded: Binding(
                    get: { !model.commentsFolded }, set: { _ in actions.perform(.reviewPanel(.toggleComments)) }),
                size: .callout
            ) {
                Text(comments.all.isEmpty ? "Comments" : "Comments (\(comments.all.count))")
            }
            Spacer(minLength: theme.space.s)
            if model.pick == nil, comments.drafts > 0 {
                Button(comments.drafts == 1 ? "Send Comment" : "Send \(comments.drafts) Comments") {
                    actions.perform(.reviewPanel(.sendComments))
                }
                .buttonStyle(PitonButton(.filled, size: .s))
                .fixedSize()
                .disabled(!model.canSend)
                .pitonTooltip(help("Send to agent", .sendComments), tap: .containerTaps)
            }
        }
        .frame(minHeight: 28)
        .padding(.horizontal, theme.space.l)
        .padding(.vertical, theme.space.xs)
    }

    private func list(_ comments: PreviewComments, _ shown: PreviewPanel.Shown) -> some View {
        ScrollViewReader { proxy in
            FittedScroll(min: 0, max: room) {
                VStack(alignment: .leading, spacing: theme.space.m) {
                    ForEach(ListedComment.rows(comments, writing: commenting.writing)) { row($0, shown) }
                    if commenting.writing == nil, commenting.isActive { hint }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, theme.space.l)
                .padding(.top, theme.space.xs)
                .padding(.bottom, theme.space.m)
            }
            .onChange(of: commenting.writing == nil ? model.selected.map(ListedComment.ID.number) : .writing) {
                _, row in
                if let row { proxy.scrollTo(row) }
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

    private func row(_ row: ListedComment, _ shown: PreviewPanel.Shown) -> some View {
        let comment = row.comment
        return CommentRow(
            number: comment?.number, role: comment?.isDraft ?? true ? .accent : .quiet,
            title: (comment?.target ?? commenting.writing?.target)?.title ?? "",
            place: comment.flatMap { row.isHere ? nil : place(of: $0, shown) },
            isSelected: comment != nil && model.selected == comment?.number,
            select: { if let comment { Task { await model.select(comment) } } },
            delete: comment.flatMap { deletion(of: $0, shown) },
            content: {
                if row.id == .writing, let writing = commenting.writing {
                    CommentField(writing: writing)
                } else if let comment {
                    said(comment)
                }
            })
    }

    /// Deletes a draft; none for a comment the agent has.
    private func deletion(of comment: PreviewComment, _ shown: PreviewPanel.Shown) -> (() -> Void)? {
        guard comment.isDraft else { return nil }
        return {
            let of = PreviewCommentRef(preview: shown.preview.id, number: comment.number)
            actions.run("Comment wasn't deleted") { try await commenting.delete(of) }
        }
    }

    /// Where a comment of another page is.
    private func place(of comment: PreviewComment, _ shown: PreviewPanel.Shown) -> String {
        let revision = shown.preview.revisions.first { $0.number == comment.revision }
        let variants = revision?.variants ?? []
        let name =
            variants.count > 1 && variants.indices.contains(comment.variant) ? variants[comment.variant].name : nil
        return ["Revision \(comment.revision)", name].compactMap { $0 }.joined(separator: " \u{b7} ")
    }

    @ViewBuilder private func said(_ comment: PreviewComment) -> some View {
        Text(comment.text)
            .font(typography.content(.callout))
            .foregroundStyle(theme.text)
            .fixedSize(horizontal: false, vertical: true)
        switch comment.state {
        case .draft: EmptyView()
        case .sent:
            Text("Sent").font(typography.content(.caption)).foregroundStyle(theme.dim)
        case .answered(_, let revision, let text):
            HStack(alignment: .firstTextBaseline, spacing: theme.space.xs) {
                Image(systemName: "arrow.turn.down.right").foregroundStyle(theme.dim)
                Text("\(Text("Revision \(revision):").foregroundStyle(theme.dim)) \(text)")
                    .foregroundStyle(theme.secondary)
            }
            .font(typography.content(.footnote))
            .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func help(_ title: String, _ action: ReviewPanelAction) -> String {
        let chord = actions.keymap.menuChord(for: .reviewPanel(action), on: actions.path)
        return chord.map { "\(title) (\(KeyEquivalents.display($0)))" } ?? title
    }
}

/// A row of the list. The one being written is the same row all along: a new comment gets its number while its text is
/// typed, and another row would take the caret with it.
struct ListedComment: Identifiable, Equatable {
    enum ID: Hashable {
        case writing
        case number(Int)
    }

    let id: ID
    /// None for a new one the host doesn't have, or the list doesn't show yet.
    let comment: PreviewComment?
    /// Whether it's on the shown page.
    let isHere: Bool

    @MainActor static func rows(_ comments: PreviewComments, writing: CommentWriting?) -> [ListedComment] {
        func row(_ comment: PreviewComment, isHere: Bool) -> ListedComment {
            ListedComment(
                id: writing != nil && writing?.number == comment.number ? .writing : .number(comment.number),
                comment: comment, isHere: isHere)
        }
        let here = comments.here.map { row($0, isHere: true) }
        let elsewhere = comments.elsewhere.map { row($0, isHere: false) }
        let isListed = writing == nil || (here + elsewhere).contains { $0.id == .writing }
        return here + (isListed ? [] : [ListedComment(id: .writing, comment: nil, isHere: true)]) + elsewhere
    }
}

/// One comment in the list: its pin, what it's about, and what's said, or the field it's written in.
private struct CommentRow<Content: View>: View {
    let number: Int?
    let role: Role
    let title: String
    var place: String?
    var isSelected = false
    var select: () -> Void = {}
    var delete: (() -> Void)?
    @ViewBuilder let content: () -> Content
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    var body: some View {
        HStack(alignment: .top, spacing: theme.space.m) {
            PitonPin(number: number, role: role, selected: isSelected)
            VStack(alignment: .leading, spacing: theme.space.xs) {
                HStack(spacing: theme.space.s) {
                    Text(title).foregroundStyle(theme.secondary).lineLimit(1).truncationMode(.tail)
                    if let place { Text(place).foregroundStyle(theme.dim).lineLimit(1).layoutPriority(1) }
                }
                .font(typography.content(.caption))
                .frame(minHeight: PitonPin.size)
                content()
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if let delete {
                Button("Delete Comment", systemImage: "trash", action: delete)
                    .buttonStyle(PitonButton(.glyph, role: .quiet))
                    .glyphEdge([.trailing, .vertical])
                    .focusable(false)
                    .pitonTooltip("Delete Comment", tap: .containerTaps)
            }
        }
        .contentShape(Rectangle())
        .onTapGesture(perform: select)
        .accessibilityElement(children: .contain)
        .accessibilityAction(.default, select)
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
