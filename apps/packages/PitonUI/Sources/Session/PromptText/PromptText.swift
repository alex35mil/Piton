import PitonKit
import SwiftUI

/// How tall a prompt's text is, before it scrolls.
enum PromptTextHeight: Equatable {
    /// As its lines, at least and at most this many.
    case lines(ClosedRange<Int>)
    /// All the room there is.
    case fill
}

/// A prompt box's text, in a native text view of Piton's own (`PromptTextView`), as tall as `height` says, then scrolling.
/// The view keeps its caret, selection, and scroll position while the focus is elsewhere. SwiftUI's focus follows it, so
/// it's focused and read as any other field.
///
/// The view is `editor`'s: another `PromptText` with the same editor takes it over as it is, its undo history included.
///
/// A `text` set from outside replaces everything in the view,
/// its caret at the end.
struct PromptText: View {
    let placeholder: String
    @Binding var text: MessageText
    let state: PromptState
    let height: PromptTextHeight
    let editor: PromptEditor
    /// Set, the text takes the focus as it's put here, and tells: SwiftUI's focus doesn't hear of it on iOS.
    var tookFocus: (@MainActor () -> Void)?
    let actions: PromptTextActions
    @Environment(\.theme) private var theme

    /// One line's height.
    static func line(_ theme: Theme) -> CGFloat {
        ceil(PromptTextMeasure.line(PromptTextStyle(theme: theme, state: .enabled)))
    }

    var body: some View {
        NativePromptText(
            placeholder: placeholder, text: $text, style: PromptTextStyle(theme: theme, state: state), height: height,
            editor: editor, tookFocus: tookFocus, actions: actions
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

/// What a prompt's text view keeps in view as its box grows, shrinks, wraps its text anew, or is drawn in another place.
enum PromptTextAnchor {
    /// The caret: since the text last changed.
    case caret
    /// What the user scrolled to, as far as it stays there by itself.
    case scrolled
    /// The line of this character, at the top: what the user had scrolled to as the box went to another place.
    case line(Int)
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
    let height: PromptTextHeight
    let editor: PromptEditor
    let tookFocus: (@MainActor () -> Void)?
    let actions: PromptTextActions

    @MainActor
    private func update(_ host: PromptTextHost) {
        let view = host.editor.view
        view.actions = actions
        view.changed = { text = $0 }
        view.label(placeholder)
        view.show(text, style: style)
    }

    @MainActor
    private func size(_ proposal: ProposedViewSize, _ host: PromptTextHost) -> CGSize? {
        guard let width = proposal.width, width.isFinite, width > PromptTextView.bleed * 2 else { return nil }
        switch height {
        case .lines(let lines):
            let height = PromptTextMeasure.height(
                of: host.editor.view.styledText, width: width - PromptTextView.bleed * 2, lines: lines, style: style)
            return CGSize(width: width, height: height)
        case .fill:
            // Asked for its ideal height, one line's: it's given its room.
            guard let height = proposal.height, height.isFinite else {
                return CGSize(width: width, height: PromptTextMeasure.line(style))
            }
            return CGSize(width: width, height: height)
        }
    }
}

/// How tall a prompt's text is at a width, laid out apart from its view: SwiftUI asks for several widths as it lays out a
/// screen, and the text on screen, its scroll position included, is laid out only at the one it gets.
@MainActor
private enum PromptTextMeasure {
    static func line(_ style: PromptTextStyle) -> CGFloat {
        height(of: NSAttributedString(string: "x", attributes: style.attributes), width: 100, limit: nil)
            + style.lineSpacing
    }

    /// As many lines as `lines` allows: what's past them isn't laid out.
    static func height(
        of text: NSAttributedString, width: CGFloat, lines: ClosedRange<Int>, style: PromptTextStyle
    ) -> CGFloat {
        let one = line(style)
        let limit = one * CGFloat(lines.upperBound)
        let least = one * CGFloat(lines.lowerBound)
        var text = text
        // An empty last line has no characters to give it the text's font: on iOS it came out shorter after another empty one.
        if text.string.hasSuffix("\n") {
            let filled = NSMutableAttributedString(attributedString: text)
            filled.append(NSAttributedString(string: "x", attributes: style.attributes))
            text = filled
        }
        return ceil(min(max(height(of: text, width: width, limit: limit) + style.lineSpacing, least), limit))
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
        func makeNSView(context: Context) -> PromptTextHost { PromptTextHost(editor, tookFocus: tookFocus) }
        func updateNSView(_ view: PromptTextHost, context: Context) { update(view) }

        func sizeThatFits(_ proposal: ProposedViewSize, nsView view: PromptTextHost, context: Context) -> CGSize? {
            size(proposal, view)
        }
    }
#else
    extension NativePromptText: UIViewRepresentable {
        func makeUIView(context: Context) -> PromptTextHost { PromptTextHost(editor, tookFocus: tookFocus) }
        func updateUIView(_ view: PromptTextHost, context: Context) { update(view) }

        func sizeThatFits(_ proposal: ProposedViewSize, uiView view: PromptTextHost, context: Context) -> CGSize? {
            size(proposal, view)
        }
    }
#endif
