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

/// A file goes to its diff and back, whatever the diff's layout is. It stays the same Inspector.
@Test func aFileInspectorTogglesItsDiff() throws {
    let text = SessionInspector(
        session: 7, subject: .file(InspectedFile(path: "src/a.rs", scope: .staged, page: .text)))
    #expect(text.file?.request == .text(path: "src/a.rs"))
    let diff = try #require(text.toggled())
    #expect(diff.file?.request == .diff(path: "src/a.rs", .staged))
    #expect(diff.toggled() == text)
    #expect(diff.id == text.id && text.copyText == nil)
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
            {"path": "/w/a", "diff": {"kind": "files", "blocks": [
                {"kind": "gap", "lines": 3}, {"kind": "same", "old": 4, "new": 4, "lines": 1},
                {"kind": "changed", "old": 5, "removed": 1, "new": 5, "added": 1}],
                "old": {"code": {"text": "b\\n"}}, "new": {"code": {"text": "a\\ncd\\n"}}}}
            """.utf8))
    let inspector = SessionInspector(session: 7, subject: .changes([change]))
    #expect(inspector.toggled() == nil)
    #expect(inspector.copyText == "⋯\n a\n-b\n+cd")
    let several = SessionInspector(session: 7, subject: .changes([change, change]))
    #expect(several.copyText == "/w/a\n⋯\n a\n-b\n+cd\n\n/w/a\n⋯\n a\n-b\n+cd")
}
