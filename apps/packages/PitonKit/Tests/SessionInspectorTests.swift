import Foundation
import Testing

@testable import PitonKit

private let diagram = MarkdownDiagram(source: "graph TD\n A --> B")

/// An Inspector belongs to the session it was opened from: showing another session, or none, leaves it.
@Test func anInspectorBelongsToItsSession() {
    let inspector = SessionInspector(session: 7, subject: .diagram(diagram, .drawing))
    #expect(inspector.belongs(to: 7))
    #expect(!inspector.belongs(to: 8))
    #expect(!inspector.belongs(to: nil))
}

/// A diagram's toggle goes to its other page and back, and stays the same Inspector; its copy is the source on either.
@Test func aDiagramInspectorTogglesItsPage() throws {
    let drawing = SessionInspector(session: 7, subject: .diagram(diagram, .drawing))
    let source = try #require(drawing.toggled())
    #expect(source.subject == .diagram(diagram, .source))
    #expect(source.toggled() == drawing)
    #expect(source.id == drawing.id)
    #expect(drawing.showing(.source) == source)
    #expect(drawing.copyText == diagram.source && source.copyText == diagram.source)
}

/// A change has one view, and copies as a diff's lines.
@Test func aChangeInspectorCopiesItsDiff() throws {
    let change = try JSONDecoder().decode(
        FileDiff.self,
        from: Data(
            """
            {"path": "/w/a", "diff": {"kind": "files", "lines": [
                {"kind": "gap", "lines": 3}, {"kind": "same", "old": 4, "new": 4, "runs": [{"text": "a"}]},
                {"kind": "removed", "old": 5, "runs": [{"text": "b"}]},
                {"kind": "added", "new": 5, "runs": [{"text": "c"}, {"text": "d"}]}]}}
            """.utf8))
    let inspector = SessionInspector(session: 7, subject: .changes([change]))
    #expect(inspector.toggled() == nil)
    #expect(inspector.copyText == "⋯\n a\n-b\n+cd")
    let several = SessionInspector(session: 7, subject: .changes([change, change]))
    #expect(several.copyText == "/w/a\n⋯\n a\n-b\n+cd\n\n/w/a\n⋯\n a\n-b\n+cd")
}
