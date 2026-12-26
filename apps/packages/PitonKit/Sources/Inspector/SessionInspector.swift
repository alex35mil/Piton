import Foundation

/// What the window's Inspector shows: one part of a session, looked into on its own, in a view that takes the whole
/// window (no sidebar, no conversation). The session stays watched under it; closing it returns to the session.
public struct SessionInspector: Sendable, Hashable, Identifiable {
    /// What it inspects, and how it shows it. A new kind is a new case: every view and action that handles an Inspector
    /// must handle it to compile.
    public enum Subject: Sendable, Hashable {
        /// A message's Mermaid diagram, on one of its pages.
        case diagram(MarkdownDiagram, MarkdownDiagram.Page)
        /// A file of the session's checkout, or its diff.
        case file(InspectedFile)
        /// The files a question would change: their whole diffs.
        case changes([FileDiff])
    }

    /// The session it belongs to.
    public let session: SessionKey
    public private(set) var subject: Subject

    public init(session: SessionKey, subject: Subject) {
        self.session = session
        self.subject = subject
    }

    /// The same part of the session, on its other page: a diagram's drawing or source, a file's text or its diff. Nil for
    /// what has only one.
    public func toggled() -> SessionInspector? {
        switch subject {
        case .diagram(_, let page): showing(page.toggled)
        case .file(let file): showing(file.page.toggled)
        case .changes: nil
        }
    }

    /// The same diagram, on `page`.
    public func showing(_ page: MarkdownDiagram.Page) -> SessionInspector {
        var next = self
        switch subject {
        case .diagram(let diagram, _): next.subject = .diagram(diagram, page)
        case .file, .changes: break
        }
        return next
    }

    /// The same file, on `page`.
    public func showing(_ page: InspectedFile.Page) -> SessionInspector {
        var next = self
        switch subject {
        case .file(var file):
            file.page = page
            next.subject = .file(file)
        case .diagram, .changes: break
        }
        return next
    }

    /// The file it shows; nil for anything else.
    public var file: InspectedFile? {
        switch subject {
        case .file(let file): file
        case .diagram, .changes: nil
        }
    }

    /// Its kind's keymap context, and the kind's own form of the actions every kind has: the Inspector has no name of its
    /// own in the keymap, which users see.
    public struct Actions: Sendable, Hashable {
        public let context: KeymapContext
        public let close: AppAction
        /// Nil for a kind with one page.
        public let toggle: AppAction?
        public let copy: AppAction

        public static let diagram = Actions(
            context: .diagram, close: .closeDiagram, toggle: .toggleDiagramView, copy: .copyDiagram)
        public static let file = Actions(
            context: .explorer, close: .closeFile, toggle: .toggleFileView, copy: .copyFile)
        public static let changes = Actions(
            context: .changes, close: .closeChanges, toggle: nil, copy: .copyChanges)
    }

    public var actions: Actions {
        switch subject {
        case .diagram: .diagram
        case .file: .file
        case .changes: .changes
        }
    }

    /// What a copy of it gives: a diagram's source, whichever page shows; the changes' lines, marked as a diff's are, each
    /// file's under its path when there are several. Nil for a file, whose text is copied once the window has read it.
    public var copyText: String? {
        switch subject {
        case .diagram(let diagram, _): diagram.source
        case .file: nil
        case .changes(let files):
            files.map { file in
                let text = CodeRow.patch(CodeRow.diff(file.diff))
                return files.count == 1 ? text : "\(file.path)\n\(text)"
            }
            .joined(separator: "\n\n")
        }
    }

    /// Identified by what it inspects, not how it shows it: switching pages keeps the same Inspector on screen.
    public var id: Identity { Identity(inspector: self) }

    public struct Identity: Hashable, Sendable {
        private enum Subject: Hashable {
            case diagram(source: String)
            case file(path: String, DiffScope)
            case changes([FileDiff])
        }

        let session: SessionKey
        private let subject: Subject

        init(inspector: SessionInspector) {
            session = inspector.session
            subject =
                switch inspector.subject {
                case .diagram(let diagram, _): .diagram(source: diagram.source)
                case .file(let file): .file(path: file.path, file.scope)
                case .changes(let files): .changes(files)
                }
        }
    }

    /// Whether it still belongs to what the window shows: an Inspector is the shown session's, and showing another
    /// session (or none) closes it.
    public func belongs(to shown: SessionKey?) -> Bool { shown == session }
}

/// A file of the session's checkout in the Inspector: which changes its diff shows (those of the list it was opened from,
/// or all of them), and the page it's on.
public struct InspectedFile: Sendable, Hashable {
    public enum Page: Sendable, Hashable {
        /// The file itself.
        case text
        /// Its diff, in the window's layout (`DiffLayout`).
        case diff

        public var toggled: Page {
            switch self {
            case .text: .diff
            case .diff: .text
            }
        }
    }

    public let path: String
    public let scope: DiffScope
    public var page: Page

    public init(path: String, scope: DiffScope, page: Page) {
        self.path = path
        self.scope = scope
        self.page = page
    }

    /// What its page reads.
    public var request: FileRequest {
        switch page {
        case .text: .text(path: path)
        case .diff: .diff(path: path, scope)
        }
    }
}

/// How the Inspector lays out a diff: a choice of its own, apart from the file and its page, so every diff opens in the
/// same one.
public enum DiffLayout: Sendable, Hashable {
    /// One column, each change's removed lines over its added ones.
    case inline
    /// The two versions, one beside the other.
    case sideBySide

    public var toggled: DiffLayout {
        switch self {
        case .inline: .sideBySide
        case .sideBySide: .inline
        }
    }
}
