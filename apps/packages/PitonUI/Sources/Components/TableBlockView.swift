import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// A table too wide for its message, drawn natively inside its text view as a code block is (`CodeBlockView`): its rows
/// in a text view that doesn't wrap (`TableText`), scrolling sideways. The rows draw the table's own outline and lines,
/// so it has no panel or header. Its height comes from its rows (`TableText.height`), so the message lays it out before
/// it's made.
@MainActor
final class TableBlockView: PlatformView, EmbeddedBlockView {
    private let scroll = SidewaysScroll.make()
    private let text = TextKitView.make()
    private let state = TextState<TableText>()
    /// The rows' size: as wide as the table, as tall as its rows and their outline's room.
    private var fitted = CGSize.zero
    var markedText: TextKitView? { text }

    init(_ table: TableText) {
        super.init(frame: .zero)
        #if os(iOS)
            isOpaque = false
            backgroundColor = .clear
        #endif
        SidewaysScroll.hold(text, in: scroll)
        text.configure()
        addSubview(scroll)
        show(table)
    }

    required init?(coder: NSCoder) { fatalError("not from a coder") }

    /// Shows `table`, kept in this view as a streaming table grows or the theme changes: a sideways scroll stays where it
    /// is.
    func show(_ table: TableText) {
        #if os(macOS)
            text.linkTextAttributes = [.foregroundColor: table.style.accent, .cursor: NSCursor.pointingHand]
        #else
            text.linkTextAttributes = [.foregroundColor: table.style.accent]
        #endif
        fitted = state.size(table, proposal: .unspecified, view: text) ?? .zero
        place()
    }

    #if os(macOS)
        override var isFlipped: Bool { true }

        override func layout() {
            super.layout()
            place()
        }

        /// Scrolling up and down belongs to the conversation; sideways, to the table.
        override func scrollWheel(with event: NSEvent) {
            SidewaysScroll.route(event, from: self, to: scroll)
        }
    #else
        override func layoutSubviews() {
            super.layoutSubviews()
            place()
        }
    #endif

    private func place() {
        if scroll.frame != bounds { scroll.frame = bounds }
        let frame = CGRect(x: 0, y: 0, width: max(fitted.width, bounds.width), height: fitted.height)
        guard text.frame != frame else { return }
        text.frame = frame
        SidewaysScroll.fit(scroll, to: frame.size)
    }
}

/// A wide table's rows, as `TextKitView` text that doesn't wrap.
struct TableText: TextSource {
    let text: NSAttributedString
    let style: MarkdownStyle

    var wraps: Bool { false }
    /// The outline's room above the first row (its pad, which TextKit drops on a text's first paragraph) and below the
    /// last.
    var vertical: CGFloat { style.space.xs }

    static func == (a: TableText, b: TableText) -> Bool { a.text.isEqual(b.text) && a.style == b.style }

    func pieces(width: CGFloat) -> [TextPiece] {
        [TextPiece(key: ObjectIdentifier(text)) { [text] in text }]
    }

    /// The rows' height laid out unbounded, with the outline's room above and below.
    @MainActor
    var height: CGFloat {
        let storage = NSTextContentStorage()
        let manager = NSTextLayoutManager()
        let container = NSTextContainer(size: CGSize(width: 1_000_000, height: CGFloat.greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        manager.textContainer = container
        storage.addTextLayoutManager(manager)
        storage.attributedString = text
        manager.ensureLayout(for: manager.documentRange)
        return ceil(manager.usageBoundsForTextContainer.height) + vertical * 2
    }
}
