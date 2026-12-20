#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI

    /// A row of the Mac's conversation list: it draws its row's placed parts (`PlacedPart`), the same placement its
    /// height came from. Each part keeps its view by its id, so a row whose content changes (a message streaming, a block
    /// expanding) updates its views in place; a reused row takes another row's parts.
    @MainActor
    final class MessageRowView: NSTableCellView {
        override var isFlipped: Bool { true }

        private let surfaces = Pool<RowSurface>()
        private let texts = Pool<RowTextView>()
        private let lines = Pool<RowLineView>()
        private let scrolls = Pool<RowScrollView>()
        private let images = Pool<RowImagesView>()
        private let buttons = Pool<RowButton>()
        private let tooltips = Pool<RowTooltipArea>()
        private let lights = Pool<EdgeLightView>()
        private let menus = Pool<RowMenuArea>()
        private(set) var row: ConversationRow?
        /// Whether the pointer is over a card: its hover-revealed copy buttons show.
        private var hovering: Set<String> = []
        private var tracking: NSTrackingArea?
        private var cards: [(id: String, frame: CGRect, hover: Bool)] = []
        private var context: RowContext?

        init() {
            super.init(frame: .zero)
            wantsLayer = true
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        /// Draws `row`'s `parts`, `leading` from the row's left edge.
        func show(
            _ row: ConversationRow, parts: [PlacedPart], leading: CGFloat, style: RowStyle, context: RowContext
        ) {
            self.row = row
            self.context = context
            let start = (surfaces, texts, lines, scrolls, images, buttons, tooltips, lights, menus)
            start.0.begin()
            start.1.begin()
            start.2.begin()
            start.3.begin()
            start.4.begin()
            start.5.begin()
            start.6.begin()
            start.7.begin()
            start.8.begin()
            cards = []
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            draw(parts, in: self, offset: CGPoint(x: leading, y: 0), style: style, context: context)
            CATransaction.commit()
            surfaces.end { $0.show(nil, corner: .l, style: style, fill: .clear, border: nil) }
            texts.end { $0.isHidden = true }
            lines.end { $0.isHidden = true }
            scrolls.end { $0.isHidden = true }
            images.end { $0.isHidden = true }
            buttons.end { $0.isHidden = true }
            tooltips.end { $0.isHidden = true }
            lights.end { $0.isHidden = true }
            menus.end { $0.isHidden = true }
            showHover()
        }

        private func draw(
            _ parts: [PlacedPart], in parent: NSView, offset: CGPoint, style: RowStyle, context: RowContext
        ) {
            let at = { (rect: CGRect) in rect.offsetBy(dx: offset.x, dy: offset.y) }
            for part in parts {
                switch part {
                case .card(let id, let look, let rect, let marker):
                    let surface = surfaces.take(id) {
                        RowSurface()
                    } install: { [weak parent] in
                        if let layer = parent?.layer { $0.install(in: layer) }
                    }
                    let frame = at(rect)
                    surface.show(
                        frame, corner: .l, style: style, fill: look.fill ?? .clear,
                        border: look.border, dashed: look.dashed, squareLeading: look.squareLeading,
                        marker: marker.map(at), markerColor: look.marker,
                        opacity: look.opacity)
                    cards.append((id, frame, look.hover))
                    if look.light {
                        let light = lights.take(id) {
                            EdgeLightView()
                        } install: {
                            parent.addSubview($0)
                        }
                        light.isHidden = false
                        light.frame = CGRect(
                            x: frame.minX, y: frame.maxY - style.borderWidth, width: frame.width,
                            height: style.borderWidth)
                        light.update(
                            color: style.accent.cgColor,
                            animated: !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
                    }
                    if let menu = look.menu {
                        let area = menus.take(id) {
                            RowMenuArea()
                        } install: {
                            parent.addSubview($0, positioned: .below, relativeTo: nil)
                        }
                        area.isHidden = false
                        area.frame = frame
                        area.entries = menu
                        area.actions = context.actions
                    }
                case .box(let id, let rect):
                    let surface = surfaces.take(id) {
                        RowSurface()
                    } install: { [weak parent] in
                        if let layer = parent?.layer { $0.install(in: layer) }
                    }
                    surface.show(at(rect), corner: nil, style: style, fill: style.base, border: style.hairline)
                case .rule(let id, let color, let rect), .bar(let id, let color, let rect):
                    let surface = surfaces.take(id) {
                        RowSurface()
                    } install: { [weak parent] in
                        if let layer = parent?.layer { $0.install(in: layer) }
                    }
                    surface.show(at(rect), corner: nil, style: style, fill: color, border: .clear, borderWidth: 0)
                case .text(let id, let text, let rect):
                    let view = texts.take(id) {
                        RowTextView()
                    } install: {
                        parent.addSubview($0)
                    }
                    view.isHidden = false
                    view.show(text, frame: at(rect), linkColor: style.accent)
                case .line(let id, let items, let rect, let tap, let tooltip):
                    let view = lines.take(id) {
                        RowLineView()
                    } install: {
                        parent.addSubview($0)
                    }
                    view.isHidden = false
                    view.frame = at(rect)
                    view.show(
                        items.map { ($0.item, $0.frame.offsetBy(dx: -rect.minX, dy: -rect.minY)) }, tap: tap,
                        tooltip: tooltip, style: style, context: context, row: self)
                case .scroll(let id, let rect, let content, let inner):
                    let view = scrolls.take(id) {
                        RowScrollView()
                    } install: {
                        parent.addSubview($0)
                    }
                    view.isHidden = false
                    view.frame = at(rect)
                    view.document.frame = CGRect(x: 0, y: 0, width: rect.width, height: content)
                    draw(inner, in: view.document, offset: .zero, style: style, context: context)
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

        /// A right-click inside a card with a menu opens it; false when there's none there.
        func contextClick(at point: NSPoint) -> Bool {
            var found = false
            menus.each { area in if !found { found = area.open(at: point) } }
            return found
        }

        // MARK: Hover

        override func updateTrackingAreas() {
            super.updateTrackingAreas()
            if let tracking { removeTrackingArea(tracking) }
            let area = NSTrackingArea(
                rect: bounds, options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow], owner: self)
            addTrackingArea(area)
            tracking = area
        }

        override func mouseMoved(with event: NSEvent) {
            super.mouseMoved(with: event)
            hover(at: convert(event.locationInWindow, from: nil))
        }

        override func mouseEntered(with event: NSEvent) {
            super.mouseEntered(with: event)
            hover(at: convert(event.locationInWindow, from: nil))
        }

        override func mouseExited(with event: NSEvent) {
            super.mouseExited(with: event)
            hover(at: nil)
        }

        private func hover(at point: CGPoint?) {
            let now = Set(
                cards.filter { card in card.hover && point.map { card.frame.contains($0) } == true }.map(\.id))
            guard now != hovering else { return }
            hovering = now
            showHover()
        }

        /// The hover-revealed copy buttons show while the pointer is over their card: a line's card is the hovered card
        /// that holds it (the tail row holds several cards, each with its own copy).
        private func showHover() {
            let hovered = cards.filter { hovering.contains($0.id) }.map(\.frame)
            lines.each { line in
                let place = line.convert(line.bounds, to: self)
                line.reveal(hovered.contains { $0.contains(CGPoint(x: place.midX, y: place.midY)) })
            }
        }
    }

    /// A row's views of one kind, by part id: kept across shows, the ones a show didn't use hidden.
    @MainActor
    final class Pool<Item: AnyObject> {
        private var items: [String: Item] = [:]
        private var used: Set<String> = []

        func begin() { used = [] }

        func take(_ id: String, make: () -> Item, install: (Item) -> Void) -> Item {
            used.insert(id)
            if let kept = items[id] { return kept }
            let item = make()
            install(item)
            items[id] = item
            return item
        }

        func end(_ unused: (Item) -> Void) {
            for (id, item) in items where !used.contains(id) { unused(item) }
        }

        func each(_ body: (Item) -> Void) {
            for (id, item) in items where used.contains(id) { body(item) }
        }
    }
#endif
