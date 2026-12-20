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

        private let surfaces = Pool<NativeSurface>()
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
                        NativeSurface()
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
                        NativeSurface()
                    } install: { [weak parent] in
                        if let layer = parent?.layer { $0.install(in: layer) }
                    }
                    surface.show(at(rect), corner: nil, style: style, fill: style.base, border: style.hairline)
                case .rule(let id, let color, let rect), .bar(let id, let color, let rect):
                    let surface = surfaces.take(id) {
                        NativeSurface()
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

    // MARK: Parts

    /// A row's text: one TextKit 2 text view, selectable, as tall as its layout measured it. Text that doesn't wrap
    /// (code, tool output) sits in a sideways scroll view.
    @MainActor
    final class RowTextView: NSView {
        override var isFlipped: Bool { true }
        private let text = TextKitView.make()
        private var scroll: NSScrollView?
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

        func show(_ source: RowTextSource, frame: CGRect, linkColor: PlatformColor) {
            self.frame = frame
            text.linkTextAttributes = [.foregroundColor: linkColor, .cursor: NSCursor.pointingHand]
            // The text wraps at the part's width; its view takes the bleed on each side as well.
            let bleed = source.bleed
            let proposal = ProposedViewSize(width: frame.width + bleed * 2, height: nil)
            let size: CGSize?
            switch source {
            case .markdown(let source): size = markdown.size(source, proposal: proposal, view: text)
            case .plain(let source): size = plain.size(source, proposal: proposal, view: text)
            case .code(let source): size = code.size(source, proposal: proposal, view: text)
            }
            if source.wraps {
                scroll?.isHidden = true
                if text.superview !== self { addSubview(text) }
                text.frame = CGRect(x: -bleed, y: 0, width: frame.width + bleed * 2, height: frame.height)
            } else {
                let scroll = sideways()
                scroll.isHidden = false
                scroll.frame = bounds
                let width = max(size?.width ?? frame.width, frame.width)
                text.frame = CGRect(x: 0, y: 0, width: width, height: frame.height)
            }
        }

        private func sideways() -> NSScrollView {
            if let scroll { return scroll }
            let made = SidewaysScroll.make()
            made.documentView = text
            addSubview(made)
            scroll = made
            return made
        }
    }

    /// A line of items: labels, badges, symbols, a spinner, a copy or menu button, a link. Clicks on the line run its
    /// `tap` (a fold's header).
    @MainActor
    final class RowLineView: NSView {
        override var isFlipped: Bool { true }
        /// The views the items show in, by what kind of view each is: the next show reuses them.
        private var views: [(kind: ItemView, view: NSView)] = []
        private var badgeSurfaces: [NativeSurface] = []
        private(set) var tap: (@MainActor () -> Void)?
        private var copies: [(button: RowCopyButton, hover: Bool)] = []
        private var tooltipText: String?
        private weak var actions: ActionHandler?
        private var timer: Timer?

        init() {
            super.init(frame: .zero)
            wantsLayer = true
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(
            _ items: [(item: LineItem, frame: CGRect)], tap: (@MainActor () -> Void)?, tooltip: String?,
            style: RowStyle,
            context: RowContext, row: NSView
        ) {
            self.tap = tap
            tooltipText = tooltip
            actions = context.actions
            // The last show's views, to reuse by kind: a line shown again as a tool streams changes what its views
            // show instead of making them anew (a spinner keeps its animation).
            var spare = Dictionary(grouping: views, by: \.kind).mapValues { $0.map(\.view) }
            var spareSurfaces = badgeSurfaces
            views = []
            badgeSurfaces = []
            copies = []
            timer?.invalidate()
            timer = nil
            func take<View: NSView>(_ kind: ItemView, _ make: () -> View) -> View {
                if let last = spare[kind]?.last as? View {
                    spare[kind]?.removeLast()
                    return last
                }
                let made = make()
                addSubview(made)
                return made
            }
            func put(_ kind: ItemView, _ view: NSView, _ frame: CGRect) {
                view.frame = frame
                view.isHidden = false
                views.append((kind, view))
            }
            func label(_ text: NSAttributedString, lines: Int) -> NSTextField {
                let label = take(.label) { Self.label() }
                label.attributedStringValue = text
                label.maximumNumberOfLines = lines
                label.alignment = .natural
                label.cell?.truncatesLastVisibleLine = false
                return label
            }
            func image(_ shown: PlatformImage?, tooltip: String?) -> NSImageView {
                let view = take(.image) { Self.imageView() }
                view.frameCenterRotation = 0
                view.image = shown
                view.toolTip = tooltip
                return view
            }
            func fill(_ color: PlatformColor, corner: CGFloat) -> NSView {
                let view = take(.fill) { Self.fillView() }
                view.layer?.backgroundColor = color.cgColor
                view.layer?.cornerRadius = corner
                return view
            }
            var elapsed: [(NSTextField, Int64, PlatformFont, PlatformColor)] = []
            for (item, frame) in items {
                switch item {
                case .label(let text, let truncates, let lines, let middle):
                    // Wrapping lines as tall as the layout measured them (`RowStyle.height(of:)`).
                    let shown = label(lines > 1 ? RowStyle.labelLines(text) : text, lines: lines)
                    shown.lineBreakMode = truncates ? (middle ? .byTruncatingMiddle : .byTruncatingTail) : .byClipping
                    if lines > 1 {
                        shown.lineBreakMode = .byWordWrapping
                        shown.cell?.truncatesLastVisibleLine = true
                    }
                    put(.label, shown, Self.labelFrame(frame))
                case .link(let text, let tooltip, let action):
                    let button = take(.link) { RowLinkButton() }
                    button.show(text, action: action)
                    button.toolTip = tooltip
                    put(.link, button, frame)
                case .badge(let text, let role):
                    let surface = spareSurfaces.popLast() ?? NativeSurface()
                    surface.install(in: layer!)
                    surface.show(
                        frame, corner: .s, style: style, fill: style.tint(role), border: .clear, borderWidth: 0)
                    badgeSurfaces.append(surface)
                    let shown = label(NativeBadge.text(text, role: role, style: style), lines: 1)
                    shown.lineBreakMode = .byClipping
                    let size = shown.fittingSize
                    put(
                        .label, shown,
                        CGRect(
                            x: frame.midX - size.width / 2, y: frame.midY - size.height / 2, width: size.width,
                            height: size.height))
                case .symbol(let name, let size, let color):
                    put(.image, image(symbolImage(name, size: size, color: color), tooltip: nil), frame)
                case .marked(let name, let size, let color, let tooltip):
                    put(.image, image(symbolImage(name, size: size, color: color), tooltip: tooltip), frame)
                case .robot(let size, let color):
                    let robot = take(.robot) { RobotView() }
                    robot.show(color: color, side: size)
                    put(.robot, robot, frame)
                case .spinner:
                    let spinner = take(.spinner) { SpinnerView() }
                    spinner.update(
                        color: style.accent.cgColor, glow: style.glow,
                        animated: !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
                    put(.spinner, spinner, frame)
                case .dot(let color, _):
                    put(.fill, fill(color, corner: frame.width / 2), frame)
                case .spacer:
                    break
                case .hairline(let color):
                    put(.fill, fill(color, corner: 0), frame)
                case .elapsed(let since, let font, let color):
                    let shown = label(style.line("", font: font, color: color), lines: 1)
                    shown.alignment = .right
                    shown.lineBreakMode = .byClipping
                    put(.label, shown, Self.labelFrame(frame))
                    elapsed.append((shown, since, font, color))
                case .copy(let label, let hover, let text):
                    let button = take(.copy) { RowCopyButton() }
                    button.show(label: label, text: text, style: style)
                    put(.copy, button, Self.glyphRoom(frame, style: style))
                    copies.append((button, hover))
                    button.alphaValue = hover && !button.copied ? 0 : 1
                case .menu(let help, let entries):
                    let button = take(.menu) { RowMenuButton() }
                    button.show(help: help, entries: entries, actions: context.actions, style: style)
                    put(.menu, button, Self.glyphRoom(frame, style: style))
                case .chevron(let chevron, let expanded, let size):
                    let symbol = LineItem.chevronSymbol(chevron, expanded: expanded)
                    let shown = image(
                        symbolImage(symbol.name, size: size, color: style.dim, weight: symbol.weight), tooltip: nil)
                    put(.image, shown, frame)
                    // A disclosure's turns down when open (`PitonDisclosure`), around its middle: clockwise on screen,
                    // which in this flipped view is a positive angle.
                    let turn = LineItem.chevronTurn(chevron, expanded: expanded)
                    if turn != 0 {
                        shown.frameCenterRotation = turn * 180 / .pi
                    }
                }
            }
            for view in spare.values.joined() { view.removeFromSuperview() }
            for surface in spareSurfaces { surface.remove() }
            if !elapsed.isEmpty {
                let tick = { @MainActor in
                    let now = Int64(Date().timeIntervalSince1970 * 1000)
                    for (label, since, font, color) in elapsed {
                        label.attributedStringValue = NSAttributedString(
                            string: Durations.human(milliseconds: now - since),
                            attributes: [.font: font, .foregroundColor: color])
                    }
                }
                tick()
                timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in
                    MainActor.assumeIsolated { tick() }
                }
            }
        }

        /// The hover-revealed copy buttons show or hide.
        func reveal(_ shown: Bool) {
            for copy in copies where copy.hover { copy.button.alphaValue = shown || copy.button.copied ? 1 : 0 }
        }

        /// A glyph button's frame: the button's square (`style.glyph`) centered on its symbol's place, reaching past the
        /// line as SwiftUI's `glyphEdge` does.
        private static func glyphRoom(_ symbol: CGRect, style: RowStyle) -> CGRect {
            let room = max(style.glyph - symbol.width, 0) / 2
            return symbol.insetBy(dx: -room, dy: -room)
        }

        /// A label's cell pads its text 2 pt on each side: its view reaches that far past the text's place, so the text
        /// sits where the line placed it and its last letters aren't cut.
        private static func labelFrame(_ text: CGRect) -> CGRect {
            text.insetBy(dx: -labelPadding, dy: 0)
        }

        private static let labelPadding: CGFloat = 2

        /// What kind of view an item shows in: a line keeps its views by kind and reuses them.
        private enum ItemView: Hashable {
            case label, link, image, robot, spinner, fill, copy, menu
        }

        /// A label: one line through its count and break mode, not `usesSingleLineMode`, which draws the text 3 pt
        /// lower in its frame than a label (and SwiftUI's `Text`) does.
        private static func label() -> NSTextField {
            let label = NSTextField(labelWithString: "")
            label.drawsBackground = false
            label.isBordered = false
            return label
        }

        /// A symbol at its own size, centered in its place.
        private static func imageView() -> NSImageView {
            let view = NSImageView()
            view.imageAlignment = .alignCenter
            view.imageScaling = .scaleNone
            return view
        }

        /// A plain fill: a status dot, a hairline.
        private static func fillView() -> NSView {
            let view = NSView()
            view.wantsLayer = true
            return view
        }

        /// A line with a tap takes clicks on its labels, badges, and symbols itself; its buttons keep theirs.
        override func hitTest(_ point: NSPoint) -> NSView? {
            let hit = super.hitTest(point)
            guard tap != nil, let hit, hit !== self else { return hit }
            return hit is NSButton ? hit : self
        }

        /// A fold opens on the click that brings its window forward, as SwiftUI's buttons do.
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { tap != nil }

        override func mouseDown(with event: NSEvent) {
            guard tap == nil else { return }
            super.mouseDown(with: event)
        }

        override func mouseUp(with event: NSEvent) {
            if let tap, bounds.contains(convert(event.locationInWindow, from: nil)) {
                tap()
                return
            }
            super.mouseUp(with: event)
        }

        override func resetCursorRects() {
            if tap != nil { addCursorRect(bounds, cursor: .pointingHand) }
        }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if window == nil {
                timer?.invalidate()
                timer = nil
            }
        }
    }

    /// The agent's robot, drawn.
    @MainActor
    final class RobotView: NSView {
        override var isFlipped: Bool { true }
        private let shape = CAShapeLayer()
        private var side: CGFloat = 0

        init() {
            super.init(frame: .zero)
            wantsLayer = true
            shape.fillRule = .evenOdd
            layer?.addSublayer(shape)
            setAccessibilityLabel("Agent")
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(color: PlatformColor, side: CGFloat) {
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            shape.fillColor = color.cgColor
            if side != self.side {
                self.side = side
                shape.path = RobotShape.cgPath(side: side)
                // The shape's path is in a top-down space, as the view's own (flipped) is.
                shape.frame = CGRect(x: 0, y: 0, width: side, height: side)
            }
            CATransaction.commit()
        }
    }

    /// The faint copy symbol: copies, then shows its check for the toast's time (`PitonCopyButton`).
    @MainActor
    final class RowCopyButton: NSButton {
        private var copy: @MainActor () -> String = { "" }
        private var style: RowStyle?
        private var label = ""
        private(set) var copied = false

        init() {
            super.init(frame: .zero)
            isBordered = false
            bezelStyle = .regularSquare
            imagePosition = .imageOnly
            target = self
            action = #selector(run)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(label: String, text: @escaping @MainActor () -> String, style: RowStyle) {
            copy = text
            let changed = label != self.label || style !== self.style
            self.label = label
            self.style = style
            if changed || image == nil { showSymbol() }
        }

        private func showSymbol() {
            guard let style else { return }
            let size = style.typography.points(.label)
            image = symbolImage(
                copied ? "checkmark" : "square.on.square", size: size,
                color: copied ? style.color(.success) : style.dim.withAlphaComponent(0.55))
            toolTip = copied ? "Copied" : label
            setAccessibilityLabel(copied ? "Copied" : label)
        }

        @objc private func run() {
            Pasteboard.copy(copy())
            copied = true
            alphaValue = 1
            showSymbol()
            let toast = style?.theme.number("toast.duration") ?? 2
            Task { @MainActor [weak self] in
                try? await Task.sleep(for: .seconds(toast))
                self?.copied = false
                self?.showSymbol()
            }
        }
    }

    /// The ellipsis that opens a message's menu in the window's menu (`PendingMenuButton`, a queued message's).
    @MainActor
    final class RowMenuButton: NSButton {
        private var entries: @MainActor () -> [MenuEntry] = { [] }
        private weak var actions: ActionHandler?
        private var style: RowStyle?

        init() {
            super.init(frame: .zero)
            isBordered = false
            bezelStyle = .regularSquare
            imagePosition = .imageOnly
            setAccessibilityLabel("Actions")
            target = self
            action = #selector(open)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(
            help: String, entries: @escaping @MainActor () -> [MenuEntry], actions: ActionHandler?, style: RowStyle
        ) {
            self.entries = entries
            self.actions = actions
            toolTip = help
            if style !== self.style {
                self.style = style
                image = symbolImage("ellipsis", size: style.glyphSymbol, color: style.secondary)
            }
        }

        @objc private func open() {
            guard let actions, let window, let content = window.contentView else { return }
            let frame = convert(bounds, to: content)
            // In SwiftUI's space: from the window content's top-left.
            let anchor = CGRect(
                x: frame.minX, y: content.bounds.height - frame.maxY, width: frame.width, height: frame.height)
            let list = PitonMenuList(
                entries: entries(), width: .actions, close: { [weak actions] in actions?.menu = nil })
            actions.menu = WindowMenu(anchor: anchor, side: .below, content: AnyView(list))
        }
    }

    /// A card's right-click: its menu in Piton's window menu at the pointer (`pitonContextMenu`).
    @MainActor
    final class RowMenuArea: NSView {
        var entries: (@MainActor () -> [MenuEntry])?
        weak var actions: ActionHandler?

        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        /// A context click inside its card, from the row: opens the menu there.
        func open(at point: NSPoint) -> Bool {
            guard !isHidden, let make = entries, let actions, actions.menu == nil, let window,
                let content = window.contentView, frame.contains(point)
            else { return false }
            let entries = make()
            guard !entries.isEmpty else { return false }
            let inContent = superview?.convert(point, to: content) ?? point
            let anchor = CGRect(x: inContent.x, y: content.bounds.height - inContent.y, width: 0, height: 0)
            let list = PitonMenuList(
                entries: entries, width: .actions, close: { [weak actions] in actions?.menu = nil })
            actions.menu = WindowMenu(anchor: anchor, side: .below, content: AnyView(list))
            return true
        }
    }

    /// A label that runs an action when clicked (a message's sender opens its chat).
    @MainActor
    final class RowLinkButton: NSButton {
        private var run: @MainActor () -> Void = {}

        init() {
            super.init(frame: .zero)
            isBordered = false
            bezelStyle = .regularSquare
            target = self
            self.action = #selector(tapped)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(_ text: NSAttributedString, action: @escaping @MainActor () -> Void) {
            run = action
            if !attributedTitle.isEqual(to: text) { attributedTitle = text }
        }

        @objc private func tapped() { run() }

        override func resetCursorRects() { addCursorRect(bounds, cursor: .pointingHand) }
    }

    /// A Piton outline button.
    @MainActor
    final class RowButton: NSButton {
        private var run: (@MainActor () -> Void)?
        private let surface = NativeSurface()

        init() {
            super.init(frame: .zero)
            wantsLayer = true
            isBordered = false
            bezelStyle = .regularSquare
            surface.install(in: layer!)
            target = self
            action = #selector(tapped)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(_ title: String, role: Role, style: RowStyle, action: @escaping @MainActor () -> Void) {
            run = action
            attributedTitle = NativeOutlineButton.title(title, role: role, style: style)
            surface.show(
                bounds, corner: .s, style: style, fill: style.raised, border: style.color(role).withAlphaComponent(0.7))
        }

        override func layout() {
            super.layout()
            surface.fill.frame = .zero
        }

        @objc private func tapped() { run?() }
    }

    /// A scroll box inside a row: its content scrolls up and down within it once it's taller (an expanded tool block).
    @MainActor
    final class RowScrollView: NSScrollView {
        let document = FlippedDocument()

        init() {
            super.init(frame: .zero)
            drawsBackground = false
            hasVerticalScroller = false
            hasHorizontalScroller = false
            documentView = document
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        /// A wheel scrolls it while it has room to scroll that way; at its ends, the conversation scrolls.
        override func scrollWheel(with event: NSEvent) {
            let clip = contentView.bounds
            let top = clip.minY <= 0
            let bottom = clip.maxY >= document.frame.height - 1
            let down = event.scrollingDeltaY < 0
            if document.frame.height <= bounds.height || (down && bottom) || (!down && top) {
                nextResponder?.scrollWheel(with: event)
            } else {
                super.scrollWheel(with: event)
            }
        }

        final class FlippedDocument: NSView {
            override var isFlipped: Bool { true }
        }
    }

    /// A message's images: the count, and the thumbnails, each opening the viewer.
    @MainActor
    final class RowImagesView: NSView {
        override var isFlipped: Bool { true }
        private let count = NSTextField(labelWithString: "")
        private let icon = NSImageView()
        private var thumbnails: [NSImageView] = []
        private var sources: [ImageSource] = []
        private weak var library: ImageLibrary?
        private weak var viewer: ImageViewerModel?

        init() {
            super.init(frame: .zero)
            addSubview(count)
            icon.imageScaling = .scaleNone
            icon.imageAlignment = .alignCenter
            addSubview(icon)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        /// A click on a thumbnail opens the viewer on the row of images at it (`ImageStrip`): a loaded one opens, a
        /// failed one is fetched again, one still loading does nothing.
        override func mouseUp(with event: NSEvent) {
            let point = convert(event.locationInWindow, from: nil)
            guard let library, let index = thumbnails.firstIndex(where: { $0.frame.contains(point) }) else {
                super.mouseUp(with: event)
                return
            }
            viewer?.open(sources, at: index, library: library)
        }

        override func mouseDown(with event: NSEvent) {
            let point = convert(event.locationInWindow, from: nil)
            guard thumbnails.contains(where: { $0.frame.contains(point) }) else {
                super.mouseDown(with: event)
                return
            }
        }

        /// Thumbnails take the click themselves, not the views under them.
        override func hitTest(_ point: NSPoint) -> NSView? {
            let hit = super.hitTest(point)
            return hit is NSImageView ? self : hit
        }

        override func resetCursorRects() {
            for view in thumbnails { addCursorRect(view.frame, cursor: .pointingHand) }
        }

        func show(_ sources: [ImageSource], library: ImageLibrary, viewer: ImageViewerModel?, style: RowStyle) {
            self.sources = sources
            self.library = library
            self.viewer = viewer
            // The count as SwiftUI's `Label` draws it: the symbol, then the text, centered on the line.
            let line = NativeImageStrip.countLine(style)
            let symbol = symbolImage(NativeImageStrip.symbol, size: style.caption.pointSize, color: style.dim)
            let symbolWidth = ceil(symbol?.size.width ?? 0)
            icon.image = symbol
            icon.frame = CGRect(x: 0, y: 8, width: symbolWidth, height: line)
            count.attributedStringValue = NativeImageStrip.count(sources.count, style: style)
            let gap = style.space.xs + 2
            count.frame = CGRect(
                x: symbolWidth + gap - 2, y: 8 + (line - style.captionLine) / 2,
                width: max(bounds.width - symbolWidth - gap + 2, 1), height: style.captionLine)
            for view in thumbnails { view.removeFromSuperview() }
            for spinner in spinners { spinner.removeFromSuperview() }
            spinners = []
            thumbnails = sources.enumerated().map { index, _ in
                let view = NSImageView()
                // Filled and clipped to the thumbnail, as `ImageThumbnail` draws it.
                view.imageScaling = .scaleProportionallyUpOrDown
                view.wantsLayer = true
                view.layer?.contentsGravity = .resizeAspectFill
                view.layer?.masksToBounds = true
                view.layer?.backgroundColor = style.base.cgColor
                view.layer?.borderColor = style.hairline.cgColor
                view.layer?.borderWidth = style.borderWidth
                view.frame = CGRect(
                    x: CGFloat(index) * (NativeImageStrip.thumbnail.width + 8), y: 8 + line + 6,
                    width: NativeImageStrip.thumbnail.width, height: NativeImageStrip.thumbnail.height)
                addSubview(view)
                return view
            }
            self.style = style
            refresh()
            for source in sources where library.loads[source] == nil {
                Task { await library.fetch(source) }
            }
        }

        private var spinners: [SpinnerView] = []
        private var style: RowStyle?

        /// Each thumbnail as its image's load stands: the image, a spinner while it loads, nothing when it failed.
        /// Reads the library under observation, so a load that lands later (this view's fetch or another's) shows.
        private func refresh() {
            guard let library, let style else { return }
            for spinner in spinners { spinner.removeFromSuperview() }
            spinners = []
            let loads = withObservationTracking {
                sources.map { library.loads[$0] }
            } onChange: { [weak self] in
                Task { @MainActor in self?.refresh() }
            }
            for (index, load) in loads.enumerated() where thumbnails.indices.contains(index) {
                let view = thumbnails[index]
                switch load {
                case .loaded(let image)?:
                    view.image = image
                case .loading?, nil:
                    view.image = nil
                    let spinner = SpinnerView()
                    let side = style.typography.points(.label) * 1.4
                    spinner.frame = CGRect(
                        x: view.frame.midX - side / 2, y: view.frame.midY - side / 2, width: side, height: side)
                    spinner.update(
                        color: style.accent.cgColor, glow: style.glow,
                        animated: !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
                    addSubview(spinner)
                    spinners.append(spinner)
                case .failed?:
                    view.image = nil
                }
            }
        }
    }

    /// An area that shows a Piton tooltip after the pointer rests on it (a divider's sentence).
    @MainActor
    final class RowTooltipArea: NSView {
        var text = ""
        weak var actions: ActionHandler?
        private var pending: Task<Void, Never>?
        private var shown: UUID?

        override func updateTrackingAreas() {
            super.updateTrackingAreas()
            for area in trackingAreas { removeTrackingArea(area) }
            addTrackingArea(
                NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeInKeyWindow], owner: self))
        }

        override func mouseEntered(with event: NSEvent) {
            pending?.cancel()
            pending = Task { @MainActor [weak self] in
                try? await Task.sleep(for: .milliseconds(350))
                guard let self, !Task.isCancelled, let actions, let window, let content = window.contentView else {
                    return
                }
                let frame = convert(bounds, to: content)
                let tooltip = WindowTooltip(
                    text: text,
                    anchor: CGRect(
                        x: frame.minX, y: content.bounds.height - frame.maxY, width: frame.width, height: frame.height))
                shown = tooltip.id
                actions.tooltip = tooltip
            }
        }

        override func mouseExited(with event: NSEvent) {
            pending?.cancel()
            if let shown, actions?.tooltip?.id == shown { actions?.tooltip = nil }
            shown = nil
        }

        override func hitTest(_ point: NSPoint) -> NSView? { nil }
    }
#endif
