import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// Code columns in one scroll view that lays out and draws only the rows in view (`CodeColumn`): a file, an inline diff, or
/// a diff's two sides. Opening one and scrolling it cost the same at any length. Without a height it's as tall as its rows.
struct CodeCanvas {
    let columns: [[CodeRow]]
    let style: CodeStyle
    let layout: CodeCanvasLayout
    /// Room before the gutter and after the longest line; above the first row and below the last.
    let horizontal: CGFloat
    let vertical: CGFloat
    /// The color and width of the lines beside a page and between two sides.
    let edge: (color: CGColor, width: CGFloat)
    /// Opens a fold (`DiffFolding.open`); nil when they don't open.
    var open: ((Int) -> Void)?

    /// What the view shows, so an update that changes nothing builds nothing.
    @MainActor
    final class Shown {
        fileprivate(set) var columns: [CodeColumn] = []
        fileprivate var rows: [[CodeRow]] = []
        fileprivate var layout: CodeCanvasLayout?
    }

    func makeCoordinator() -> Shown { Shown() }

    @MainActor
    private func update(_ canvas: CodeCanvasView, _ shown: Shown) {
        canvas.open = open
        guard shown.rows != columns || shown.layout != layout || shown.columns.first?.style != style else { return }
        shown.columns = columns.map { CodeColumn($0, style: style, inset: horizontal) }
        shown.rows = columns
        shown.layout = layout
        canvas.show(shown.columns, layout: layout, vertical: vertical, edge: edge)
    }

    @MainActor
    private func size(_ proposal: ProposedViewSize, _ shown: Shown) -> CGSize {
        let whole = (shown.columns.map(\.height).max() ?? 0) + vertical * 2
        func fit(_ proposed: CGFloat?, else own: CGFloat) -> CGFloat {
            proposed.flatMap { $0.isFinite ? $0 : nil } ?? own
        }
        return CGSize(
            width: fit(proposal.width, else: shown.columns.map(\.width).reduce(0, +)),
            height: fit(proposal.height, else: whole))
    }
}

#if os(macOS)
    extension CodeCanvas: NSViewRepresentable {
        func makeNSView(context: Context) -> CodeScrollView { CodeScrollView() }
        func updateNSView(_ view: CodeScrollView, context: Context) { update(view.canvas, context.coordinator) }
        func sizeThatFits(_ proposal: ProposedViewSize, nsView: CodeScrollView, context: Context) -> CGSize? {
            size(proposal, context.coordinator)
        }
    }
#else
    extension CodeCanvas: UIViewRepresentable {
        func makeUIView(context: Context) -> CodeCanvasView { CodeCanvasView() }
        func updateUIView(_ view: CodeCanvasView, context: Context) { update(view, context.coordinator) }
        func sizeThatFits(_ proposal: ProposedViewSize, uiView: CodeCanvasView, context: Context) -> CGSize? {
            size(proposal, context.coordinator)
        }
    }
#endif

/// How a canvas sets its columns.
enum CodeCanvasLayout: Equatable {
    /// One column across the view.
    case full
    /// One column at most this wide, in the middle, with a line down each side once the view is wider.
    case page(CGFloat)
    /// Two columns, half the view each, with a line between them.
    case sides
}
