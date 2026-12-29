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

/// A prompt's text with chips among it, and none; and a disabled one.
private struct PromptTexts: View {
    @Environment(\.theme) private var theme
    @State private var chips = "Compare "
    @State private var empty = ""
    @State private var editor = PromptEditor()

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.l) {
            text($chips, .enabled, editor)
            text($empty, .enabled, PromptEditor())
            text(.constant("Sent, and waiting for its session."), .disabled, PromptEditor())
        }
        .frame(maxWidth: 420)
        .onAppear {
            editor.insert(PromptChip(label: "Row.swift", systemImage: "doc", text: "Sources/Row.swift"))
            editor.insert(" with ")
            editor.insert(PromptChip(label: "RowTests.swift", systemImage: "doc", text: "Tests/RowTests.swift"))
            editor.insert(", then ask ")
            editor.insert(PromptChip(label: "Keep the reading spot", systemImage: "bubble", text: "session 7"))
            editor.insert(" what's left.")
        }
    }

    private func text(_ text: Binding<String>, _ state: PromptState, _ editor: PromptEditor) -> some View {
        PromptText(
            placeholder: "Message", text: text, state: state, height: .lines(10), editor: editor,
            actions: PromptTextActions(submit: {}, attach: { _ in }, press: { _ in false }, caret: { _ in })
        )
        .padding(theme.space.m)
        .pitonShape(.m, fill: theme.raised, border: theme.color("prompt.border.color"))
    }
}

/// Segmented switches on every surface: with two options and with more, disabled, and with a switch inside an option.
private struct SegmentedSwitches: View {
    @Environment(\.theme) private var theme
    @State private var place = 1
    @State private var size = 2
    @State private var page = 1
    @State private var layout = 2

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.l) {
            ForEach([SurfaceLevel.base, .raised, .overlay], id: \.self) { level in
                VStack(alignment: .leading, spacing: theme.space.m) {
                    HStack(spacing: theme.space.m) {
                        places
                        places.disabled(true)
                    }
                    PitonSegmented(
                        selection: $size, options: [(1, "Panel"), (2, "Wide"), (3, "Tablet"), (4, "Mobile")]
                    )
                    .fixedSize()
                    PitonNestedSegmented(
                        selection: $page,
                        options: [
                            (1, SegmentLabel(title: "File", systemImage: "text.rectangle")),
                            (2, SegmentLabel(title: "Diff", systemImage: "rectangle.split.2x1")),
                        ],
                        nested: 2, inner: $layout,
                        innerOptions: [
                            (1, SegmentLabel(title: "Split", systemImage: "rectangle.split.2x1")),
                            (2, SegmentLabel(title: "Inline", systemImage: "rectangle.split.1x2")),
                        ])
                }
                .padding(theme.space.m)
                .frame(maxWidth: .infinity, alignment: .leading)
                .pitonShape(.m, fill: theme.surface(level))
            }
        }
    }

    private var places: some View {
        PitonSegmented(selection: $place, options: [(1, "Sandbox"), (2, "Host")]).fixedSize()
    }
}

/// Components on their own, on the base surface.
let componentScreens: [Screen] = [
    component("buttons", "Every kind of button in every role", .mac(1100, 320)) { _ in Buttons() },
    component("fields", "Text fields, a select, and a switch", .both(400, 320, phone: 320)) { _ in Fields() },
    component("prompt-text", "A prompt's text with chips, empty, and disabled", .both(460, 280, phone: 320)) { _ in
        PromptTexts()
    },
    component("segmented", "Segmented switches on every surface", .both(400, 520, phone: 520)) { _ in
        SegmentedSwitches()
    },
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
