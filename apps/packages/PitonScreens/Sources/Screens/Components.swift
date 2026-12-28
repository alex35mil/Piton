import PitonKit
import SwiftUI

@testable import PitonUI

/// The base surface a component is drawn on.
private struct Canvas<Content: View>: View {
    let content: Content
    @Environment(\.theme) private var theme

    var body: some View {
        content.padding(theme.space.l)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(theme.surface(.base))
    }
}

private func component(
    _ name: String, _ about: String, _ sizes: ScreenSizes, content: @escaping @MainActor (Screen.Stage) -> some View
) -> Screen {
    Screen("components/\(name)", about, sizes) { Canvas(content: content($0)).inAppWindow($0) }
}

/// Every kind of button in every role, enabled and disabled.
private struct Buttons: View {
    @Environment(\.theme) private var theme
    private let kinds: [(String, ButtonKind)] = [
        ("Filled", .filled), ("Outline", .outline), ("Ghost", .ghost), ("Hover", .hover), ("Bare", .bare),
    ]
    private let roles: [(String, Role)] = [
        ("Accent", .accent), ("Success", .success), ("Info", .info), ("Warning", .warning), ("Danger", .danger),
        ("Quiet", .quiet),
    ]

    var body: some View {
        Grid(alignment: .leading, horizontalSpacing: theme.space.l, verticalSpacing: theme.space.m) {
            ForEach(kinds, id: \.0) { name, kind in
                GridRow {
                    ForEach(roles, id: \.0) { title, role in
                        Button("\(name) \(title)") {}.buttonStyle(PitonButton(kind, role: role))
                    }
                    Button("Disabled") {}.buttonStyle(PitonButton(kind)).disabled(true)
                }
            }
        }
        .fixedSize()
    }
}

/// Fields, a select, and a switch, to type and click in.
private struct Fields: View {
    @Environment(\.theme) private var theme
    @State private var name = ""
    @State private var notes = "Two\nlines"
    @State private var model = 1
    @State private var on = true

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.l) {
            PitonTextField("Name", text: $name)
            PitonTextField("Notes", text: $notes, axis: .vertical, lines: 2...4)
            PitonSelect(
                selection: $model, options: [(1, "Claude Opus"), (2, "Claude Sonnet"), (3, "GPT Mini")], look: .field)
            Toggle("Keep Mac Awake", isOn: $on).toggleStyle(PitonToggle())
        }
        .frame(maxWidth: 320)
    }
}

/// Components on their own, on the base surface.
let componentScreens: [Screen] = [
    component("buttons", "Every kind of button in every role", .mac(1100, 320)) { _ in Buttons() },
    component("fields", "Text fields, a select, and a switch", .both(400, 320, phone: 320)) { _ in Fields() },
    component("markdown", "A message's Markdown", .both(760, 760, phone: 900)) { stage in
        PitonMarkdown(
            document: MarkdownDocument(Fixtures.answer, streaming: false),
            highlighter: CodeHighlighter(stage.store))
    },
    component("diagram", "A message's Mermaid diagram", .both(760, 320, phone: 320)) { stage in
        PitonMarkdown(
            document: MarkdownDocument(Fixtures.diagram, streaming: false),
            highlighter: CodeHighlighter(stage.store))
    },
]
