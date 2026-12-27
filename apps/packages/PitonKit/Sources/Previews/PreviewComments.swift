import Foundation

/// A preview's comments as the Review Panel shows them on one page: the page's own, then the others.
public struct PreviewComments: Sendable, Hashable {
    /// On the shown revision's variant, by number.
    public let here: [PreviewComment]
    /// On other variants and revisions, the newest revision's first.
    public let elsewhere: [PreviewComment]
    /// What Send sends: every draft of the preview, wherever it is.
    public let drafts: Int

    public init(of shown: PreviewPanel.Shown) {
        let comments = shown.preview.comments
        here = comments.filter { $0.isOn(shown) }
        elsewhere = comments.filter { !$0.isOn(shown) }
            .sorted { ($1.revision, $0.variant, $0.number) < ($0.revision, $1.variant, $1.number) }
        drafts = comments.count { $0.isDraft }
    }

    /// In the order they're listed.
    public var all: [PreviewComment] { here + elsewhere }

    /// The one `by` places after `number` in the list, wrapping; without one, the first or the last.
    public func after(_ number: Int?, by: Int) -> PreviewComment? {
        let all = all
        guard !all.isEmpty else { return nil }
        guard let at = all.firstIndex(where: { $0.number == number }) else { return by > 0 ? all.first : all.last }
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

    func isOn(_ shown: PreviewPanel.Shown) -> Bool {
        revision == shown.revision.number && variant == shown.variant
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
