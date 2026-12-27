#if os(iOS)
    import PitonKit
    import UIKit

    /// A row of iOS's conversation list: it draws its row's placed parts (`PlacedPart`), the same placement its height
    /// came from. Each part keeps its view by its id, so a row whose content changes (a message streaming, a block
    /// expanding) updates its views in place; a reused cell takes another row's parts.
    ///
    /// Touch has no hover and no right-click: copy buttons always show, and a card's menu is its menu button's
    /// (`pitonContextMenu` and `PitonCopyButton` do the same on touch).
    @MainActor
    final class MessageRowView: UICollectionViewCell {
        private let surfaces = PartViews<RowSurface>()
        private let texts = PartViews<RowTextView>()
        private let lines = PartViews<RowLineView>()
        private let scrolls = PartViews<RowScrollView>()
        private let images = PartViews<RowImagesView>()
        private let buttons = PartViews<RowButton>()
        private let tooltips = PartViews<RowTooltipArea>()
        private let lights = PartViews<EdgeLightView>()
        private(set) var row: ConversationRow?

        override init(frame: CGRect) {
            super.init(frame: frame)
            backgroundColor = .clear
            contentView.backgroundColor = .clear
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        /// Draws a row's placed parts, its content `leading` from the row's left edge.
        func show(_ drawing: RowDrawing) {
            row = drawing.row
            let style = drawing.style
            surfaces.begin()
            texts.begin()
            lines.begin()
            scrolls.begin()
            images.begin()
            buttons.begin()
            tooltips.begin()
            lights.begin()
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            draw(
                drawing.parts, in: contentView, offset: CGPoint(x: drawing.leading, y: 0), style: style,
                marks: drawing.marks, context: drawing.context)
            CATransaction.commit()
            surfaces.end { $0.show(nil, corner: .l, style: style, fill: .clear, border: nil) }
            texts.end { $0.isHidden = true }
            lines.end { $0.isHidden = true }
            scrolls.end { $0.isHidden = true }
            images.end { $0.isHidden = true }
            buttons.end { $0.isHidden = true }
            tooltips.end { $0.isHidden = true }
            lights.end { $0.isHidden = true }
        }

        private func draw(
            _ parts: [PlacedPart], in parent: UIView, offset: CGPoint, style: RowStyle, marks: MatchMarks?,
            context: RowContext
        ) {
            let at = { (rect: CGRect) in rect.offsetBy(dx: offset.x, dy: offset.y) }
            func surface(_ id: String) -> RowSurface {
                surfaces.take(id) {
                    RowSurface()
                } install: { [weak parent] in
                    if let layer = parent?.layer { $0.install(in: layer) }
                }
            }
            for part in parts {
                switch part {
                case .card(let id, let look, let rect, let marker):
                    let frame = at(rect)
                    let card = surface(id)
                    card.show(
                        frame, corner: .l, style: style, fill: look.fill ?? .clear,
                        border: look.border, dashed: look.dashed, squareLeading: look.squareLeading,
                        marker: marker.map(at), markerColor: look.marker, opacity: look.opacity)
                    if look.light, let outline = card.fill.path {
                        for edge in LitEdge.allCases {
                            let light = lights.take("\(id).\(edge)") {
                                EdgeLightView()
                            } install: {
                                parent.addSubview($0)
                            }
                            light.isHidden = false
                            light.follow(edge, of: outline, thickness: style.borderWidth)
                            light.update(color: style.accent.cgColor, animated: !UIAccessibility.isReduceMotionEnabled)
                        }
                    }
                case .box(let id, let rect):
                    surface(id).show(at(rect), corner: nil, style: style, fill: style.base, border: .clear)
                case .rule(let id, let color, let rect), .bar(let id, let color, let rect):
                    surface(id).show(at(rect), corner: nil, style: style, fill: color, border: .clear, borderWidth: 0)
                case .text(let id, let text, let rect):
                    let view = texts.take(id) {
                        RowTextView()
                    } install: {
                        parent.addSubview($0)
                    }
                    view.isHidden = false
                    view.show(text, frame: at(rect), linkColor: style.accent, marks: marks)
                case .line(let id, let items, let rect, let tap, let tooltip):
                    let view = lines.take(id) {
                        RowLineView()
                    } install: {
                        parent.addSubview($0)
                    }
                    view.isHidden = false
                    // Its view covers all that its tap takes, the items where the line has them.
                    let area = tap?.frame ?? rect
                    view.frame = at(area)
                    view.show(
                        items.map { ($0.item, $0.frame.offsetBy(dx: -area.minX, dy: -area.minY)) }, tap: tap?.action,
                        tooltip: tooltip, style: style, context: context)
                case .scroll(let id, let rect, let content, let inner):
                    let view = scrolls.take(id) {
                        RowScrollView()
                    } install: {
                        parent.addSubview($0)
                    }
                    view.isHidden = false
                    view.frame = at(rect)
                    view.document.frame = CGRect(x: 0, y: 0, width: rect.width, height: content)
                    view.contentSize = CGSize(width: rect.width, height: content)
                    draw(inner, in: view.document, offset: .zero, style: style, marks: marks, context: context)
                case .images(let id, let sources, let rect):
                    let view = images.take(id) {
                        RowImagesView()
                    } install: {
                        parent.addSubview($0)
                    }
                    view.isHidden = false
                    view.frame = at(rect)
                    view.show(sources, library: context.images, viewer: context.viewer, style: style)
                case .button(let id, let title, let role, let action, let rect):
                    let view = buttons.take(id) {
                        RowButton()
                    } install: {
                        parent.addSubview($0)
                    }
                    view.isHidden = false
                    view.frame = at(rect)
                    view.show(title, role: role, style: style, action: action)
                case .tooltip(let id, let text, let rect):
                    let view = tooltips.take(id) {
                        RowTooltipArea()
                    } install: {
                        parent.addSubview($0)
                    }
                    view.isHidden = false
                    view.frame = at(rect)
                    view.text = text
                    view.actions = context.actions
                }
            }
        }
    }
#endif
