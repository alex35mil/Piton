#if os(iOS)
    import PitonKit
    import SwiftUI
    import UIKit

    /// A row's text: one TextKit 2 text view, selectable, as tall as its layout measured it. Text that doesn't wrap
    /// (code, tool output) sits in a sideways scroll view. A folded message's text is all there, cut by the row's frame.
    @MainActor
    final class RowTextView: UIView {
        private let text = TextKitView.make()
        private var scroll: UIScrollView?
        private let markdown = TextState<MarkdownText>()
        private let plain = TextState<PlainText>()
        private let code = TextState<CodeText>()

        init() {
            super.init(frame: .zero)
            text.configure()
            addSubview(text)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(_ source: RowTextSource, frame: CGRect, linkColor: PlatformColor, marks: MatchMarks?) {
            defer { text.marks = marks }
            text.linkTextAttributes = [.foregroundColor: linkColor]
            // The text wraps at the part's width; its view takes the bleed on each side as well.
            let bleed = source.bleed
            let proposal = ProposedViewSize(width: frame.width + bleed * 2, height: nil)
            let size: CGSize?
            switch source {
            case .markdown(let source): size = markdown.size(source, proposal: proposal, view: text)
            case .plain(let source): size = plain.size(source, proposal: proposal, view: text)
            case .code(let source): size = code.size(source, proposal: proposal, view: text)
            }
            // The bleed is inside this view, so a cut leaves it.
            self.frame = source.wraps ? frame.insetBy(dx: -bleed, dy: 0) : frame
            if source.wraps {
                scroll?.isHidden = true
                if text.superview !== self { addSubview(text) }
                let whole = max(size?.height ?? frame.height, frame.height)
                clipsToBounds = whole > frame.height
                text.frame = CGRect(x: 0, y: 0, width: bounds.width, height: whole)
            } else {
                clipsToBounds = false
                let scroll = sideways()
                scroll.isHidden = false
                scroll.frame = bounds
                let width = max(size?.width ?? frame.width, frame.width)
                text.frame = CGRect(x: 0, y: 0, width: width, height: frame.height)
                SidewaysScroll.fit(scroll, to: text.frame.size)
            }
        }

        private func sideways() -> UIScrollView {
            if let scroll { return scroll }
            let made = SidewaysScroll.make()
            SidewaysScroll.hold(text, in: made)
            addSubview(made)
            scroll = made
            return made
        }
    }
#endif
