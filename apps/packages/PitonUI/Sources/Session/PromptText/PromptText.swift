import PitonKit
import SwiftUI

/// A prompt box's text, in a native text view of Piton's own (`PromptTextView`): it grows with its lines up to `lines`, then
/// scrolls. The view keeps its caret, selection, and scroll position while the focus is elsewhere. SwiftUI's focus follows
/// it, so it's focused and read as any other field.
///
/// A `text` set from outside replaces everything in the view,
/// its caret at the end.
struct PromptText: View {
    let placeholder: String
    @Binding var text: MessageText
    let state: PromptState
    let lines: Int
    let editor: PromptEditor
    let actions: PromptTextActions
    @Environment(\.theme) private var theme

    var body: some View {
        NativePromptText(
            placeholder: placeholder, text: $text, style: PromptTextStyle(theme: theme, state: state), lines: lines,
            editor: editor, actions: actions
        )
        .padding(.horizontal, -PromptTextView.bleed)
        .background(alignment: .topLeading) {
            if text.isEmpty {
                Text(placeholder)
                    .foregroundStyle(theme.dim)
                    .font(theme.typography.content())
                    .lineLimit(1)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
        }
    }
}

/// What a prompt's text view hands to its box.
struct PromptTextActions {
    /// Return on a hardware keyboard, when the keymap has nothing on it.
    let submit: @MainActor () -> Void
    /// Images pasted or dropped on the text.
    let attach: @MainActor ([(mimeType: String, data: Data)]) -> Void
    /// Return and Tab on a hardware keyboard, before the text takes them; false when the keymap has nothing on them. iOS
    /// only: the Mac's key monitor sees every key first.
    let press: @MainActor (KeyChord) -> Bool
    /// The user changed the text, or the caret moved: what's before it is the editor's (`PromptEditor.beforeCaret`).
    let caret: @MainActor (PromptCaretChange) -> Void
    /// What a click on a chip opens, and where its tooltip shows.
    let references: ReferenceOffer
}

/// Why what's before a prompt's caret may be another text.
enum PromptCaretChange {
    /// The user typed, pasted, or deleted.
    case typed
    case moved
}

private struct NativePromptText {
    let placeholder: String
    @Binding var text: MessageText
    let style: PromptTextStyle
    let lines: Int
    let editor: PromptEditor
    let actions: PromptTextActions

    @MainActor
    private func update(_ view: PromptTextView) {
        editor.view = view
        view.actions = actions
        view.changed = { text = $0 }
        view.label(placeholder)
        view.show(text, style: style)
    }

    /// As tall as its text at the proposed width, up to `lines` of them.
    @MainActor
    private func size(_ proposal: ProposedViewSize, _ view: PromptTextView) -> CGSize? {
        guard let width = proposal.width, width.isFinite, width > PromptTextView.bleed * 2 else { return nil }
        let height = PromptTextMeasure.height(
            of: view.styledText, width: width - PromptTextView.bleed * 2, lines: lines, style: style)
        return CGSize(width: width, height: height)
    }
}

/// How tall a prompt's text is at a width, laid out apart from its view: SwiftUI asks for several widths as it lays out a
/// screen, and the text on screen, its scroll position included, is laid out only at the one it gets.
@MainActor
private enum PromptTextMeasure {
    /// Up to `lines` lines: what's past them isn't laid out.
    static func height(of text: NSAttributedString, width: CGFloat, lines: Int, style: PromptTextStyle) -> CGFloat {
        let one =
            height(of: NSAttributedString(string: "x", attributes: style.attributes), width: width, limit: nil)
            + style.lineSpacing
        let limit = one * CGFloat(lines)
        var text = text
        // An empty last line has no characters to give it the text's font: on iOS it came out shorter after another empty one.
        if text.string.hasSuffix("\n") {
            let filled = NSMutableAttributedString(attributedString: text)
            filled.append(NSAttributedString(string: "x", attributes: style.attributes))
            text = filled
        }
        return ceil(min(max(height(of: text, width: width, limit: limit) + style.lineSpacing, one), limit))
    }

    private static func height(of text: NSAttributedString, width: CGFloat, limit: CGFloat?) -> CGFloat {
        let content = NSTextContentStorage()
        let manager = NSTextLayoutManager()
        let container = NSTextContainer(size: CGSize(width: width, height: .greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        content.addTextLayoutManager(manager)
        manager.textContainer = container
        content.attributedString = text
        var height: CGFloat = 0
        manager.enumerateTextLayoutFragments(
            from: manager.documentRange.location, options: [.ensuresLayout, .ensuresExtraLineFragment]
        ) { fragment in
            height = fragment.layoutFragmentFrame.maxY
            return limit.map { height < $0 } ?? true
        }
        return height
    }
}

#if os(macOS)
    extension NativePromptText: NSViewRepresentable {
        func makeNSView(context: Context) -> PromptScrollView { PromptScrollView() }
        func updateNSView(_ view: PromptScrollView, context: Context) { update(view.text) }

        func sizeThatFits(_ proposal: ProposedViewSize, nsView view: PromptScrollView, context: Context) -> CGSize? {
            size(proposal, view.text)
        }
    }
#else
    extension NativePromptText: UIViewRepresentable {
        func makeUIView(context: Context) -> PromptTextView { PromptTextView.make() }
        func updateUIView(_ view: PromptTextView, context: Context) { update(view) }

        func sizeThatFits(_ proposal: ProposedViewSize, uiView view: PromptTextView, context: Context) -> CGSize? {
            size(proposal, view)
        }
    }
#endif
