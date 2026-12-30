import Foundation

/// A preview's comments as the Review Panel lists them, seen from the shown page.
public struct PreviewComments: Sendable, Hashable {
    /// What a comment is to the shown revision, in the order they're listed.
    public enum Group: Sendable, Hashable, CaseIterable {
        /// On the shown revision, any variant of it.
        case thisRevision
        case newer
        /// On an earlier one, and the shown revision is where to look: it was answered there or later, never, or not sent.
        case toCheck
        /// Answered before the shown revision.
        case older

        public var title: String {
            switch self {
            case .thisRevision: "This revision"
            case .newer: "From newer revisions"
            case .toCheck: "To check from earlier revisions"
            case .older: "Older"
            }
        }
    }

    /// How far a comment is, seen from the shown revision.
    public enum Standing: Sendable, Hashable {
        case unsent
        case sent
        /// The agent has shown a revision since, and said nothing about it.
        case unanswered
        /// What the agent did, showing `revision`.
        case answered(revision: Int, text: String)
    }

    public struct Section: Sendable, Hashable {
        public let group: Group
        /// By number.
        public let comments: [PreviewComment]
    }

    /// The groups that have comments.
    public let sections: [Section]
    /// On the shown page itself, by number: the ones with a pin there.
    public let onPage: [PreviewComment]
    /// What Send sends: every draft of the preview, wherever it is.
    public let drafts: Int
    private let shown: PreviewPanel.Shown

    public init(of shown: PreviewPanel.Shown) {
        self.shown = shown
        let comments = shown.preview.comments.sorted { $0.number < $1.number }
        let groups = Dictionary(grouping: comments) { Self.group(of: $0, from: shown.revision.number) }
        sections = Group.allCases.compactMap { group in groups[group].map { Section(group: group, comments: $0) } }
        onPage = comments.filter { $0.revision == shown.revision.number && $0.variant == shown.variant }
        drafts = comments.count { $0.isDraft }
    }

    private static func group(of comment: PreviewComment, from revision: Int) -> Group {
        if comment.revision == revision { return .thisRevision }
        if comment.revision > revision { return .newer }
        switch comment.state {
        case .draft, .sent: return .toCheck
        case .answered(_, let answer, _): return answer >= revision ? .toCheck : .older
        }
    }

    /// In the order they're listed.
    public var all: [PreviewComment] { sections.flatMap(\.comments) }

    public func standing(of comment: PreviewComment) -> Standing {
        switch comment.state {
        case .draft: .unsent
        case .sent: comment.revision < shown.revision.number ? .unanswered : .sent
        case .answered(_, let revision, let text): .answered(revision: revision, text: text)
        }
    }

    /// Where a comment is, without what's the same as on the shown page: "Revision 3 · Cards"; nil when nothing differs.
    public func place(of comment: PreviewComment) -> String? {
        let variants = shown.preview.revisions.first { $0.number == comment.revision }?.variants ?? []
        let name = variants.indices.contains(comment.variant) ? variants[comment.variant].name : nil
        let parts = [
            comment.revision == shown.revision.number ? nil : "Revision \(comment.revision)",
            // The only variant there is says nothing.
            variants.count > 1 && name != shown.revision.variants[shown.variant].name ? name : nil,
        ].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " \u{b7} ")
    }

    /// The one `by` places after `number`, wrapping; without one, the first or the last listed. They're gone through from the
    /// newest revision to the oldest, each one's by number: not as listed, since going to one shows its revision, which
    /// groups the list anew, and the keys would go back and forth between two.
    public func after(_ number: Int?, by: Int) -> PreviewComment? {
        let all = shown.preview.comments.sorted { ($1.revision, $0.number) < ($0.revision, $1.number) }
        guard !all.isEmpty else { return nil }
        guard let at = all.firstIndex(where: { $0.number == number }) else {
            return by > 0 ? self.all.first : self.all.last
        }
        return all[((at + by) % all.count + all.count) % all.count]
    }
}

extension PreviewComment {
    public var isDraft: Bool {
        switch state {
        case .draft: true
        case .sent, .answered: false
        }
    }

    /// Whether its pin is on the page at `size`: an element is found at any, a position means another place at another one.
    public func hasPin(at size: PreviewSize) -> Bool {
        switch target {
        case .element: true
        case .position: self.size.name == size
        }
    }
}

extension PreviewPanel {
    /// The shown preview's comments.
    public var comments: PreviewComments? { shown.map(PreviewComments.init) }

    /// Shows the page a comment of the shown preview is on, at the size it was made at.
    public mutating func show(_ comment: PreviewComment) {
        show(revision: comment.revision)
        show(variant: comment.variant)
        size = comment.size.name
    }
}

/// A pick the agent waits for: which of a revision's variants the user wants.
public struct PreviewPick: Sendable, Hashable {
    public let question: Question
    public let on: PreviewRevisionRef
    /// The question's one field, whose options are the variants, by their names.
    private let field: String

    /// The pick `question` asks for; nil when it asks something else.
    public init?(_ question: Question?) {
        guard let question, case .preview(let on, _)? = question.subject else { return nil }
        let choice = question.fields.first { field in
            switch field.input {
            case .choice: true
            case .choices, .text, .settings: false
            }
        }
        guard let choice else { return nil }
        self.question = question
        self.on = on
        field = choice.id
    }

    public func picking(_ variant: String) -> QuestionAnswer {
        QuestionAnswer(.send, fields: [field: .picked(.option(variant))])
    }

    public var skipping: QuestionAnswer { QuestionAnswer(.dismiss) }
}
