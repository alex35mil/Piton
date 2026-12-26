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
@Test func aFileInspectorTogglesItsDiff() {
    let text = SessionInspector(
        session: 7, subject: .file(InspectedFile(path: "src/a.rs", scope: .staged, page: .text)))
    #expect(text.file?.request == .text(path: "src/a.rs"))
    let diff = text.toggled()
    #expect(diff.file?.request == .diff(path: "src/a.rs", .staged))
    #expect(diff.toggled() == text)
    #expect(diff.id == text.id && text.copyText == nil)
}

/// A diagram's toggle goes to its other page and back, and stays the same Inspector; its copy is the source on either.
@Test func aDiagramInspectorTogglesItsPage() {
    let drawing = SessionInspector(session: 7, subject: .diagram(diagram, .drawing))
    let source = drawing.toggled()
    #expect(source.subject == .diagram(diagram, .source))
    #expect(source.toggled() == drawing)
    #expect(source.id == drawing.id)
    #expect(drawing.showing(.source) == source)
    #expect(drawing.copyText == diagram.source && source.copyText == diagram.source)
}
