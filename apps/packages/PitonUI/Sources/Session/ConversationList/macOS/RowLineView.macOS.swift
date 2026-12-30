#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI

    /// A line of items: labels, badges, symbols, a spinner, a copy or menu button, a link. Clicks on the line run its
    /// `tap` (a fold's header).
    @MainActor
    final class RowLineView: NSView {
        override var isFlipped: Bool { true }
        /// The views the items show in, by what kind of view each is: the next show reuses them.
        private var views: [(kind: ItemView, view: NSView)] = []
        private var badgeSurfaces: [RowSurface] = []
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
            // A line that takes clicks is a button, named by its labels.
            setAccessibilityElement(tap != nil)
            setAccessibilityRole(tap == nil ? .group : .button)
            setAccessibilityLabel(tap == nil ? nil : LineItem.spoken(items.map(\.item)))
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
                case .label(let text, _, let truncates, let lines, let middle):
                    let shown: NSTextField
                    if lines > 1 {
                        // Wrapping lines as tall as the layout measured them (`RowStyle.height(of:)`).
                        shown = label(RowStyle.labelLines(text), lines: lines)
                        shown.lineBreakMode = .byWordWrapping
                        shown.cell?.truncatesLastVisibleLine = true
                    } else {
                        let mode: NSLineBreakMode =
                            truncates ? (middle ? .byTruncatingMiddle : .byTruncatingTail) : .byClipping
                        shown = label(Self.breaking(text, mode), lines: 1)
                        shown.lineBreakMode = mode
                    }
                    put(.label, shown, Self.labelFrame(frame))
                case .link(let text, let tooltip, let action):
                    let button = take(.link) { RowLinkButton() }
                    button.show(text, action: action)
                    button.toolTip = tooltip
                    put(.link, button, frame)
                case .badge(let text, let role):
                    let surface = spareSurfaces.popLast() ?? RowSurface()
                    surface.install(in: layer!)
                    surface.show(
                        frame, corner: .s, style: style, fill: style.tint(role), border: .clear, borderWidth: 0)
                    badgeSurfaces.append(surface)
                    let shown = label(BadgeMeasure.text(text, role: role, style: style), lines: 1)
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
                    let now = Date()
                    for (label, since, font, color) in elapsed {
                        label.attributedStringValue = RowStyle.elapsed(
                            since: since, now: now, font: font, color: color)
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

        /// `text` breaking its line by `mode`: a label draws an attributed text by the text's own paragraph style, which
        /// wraps unless it says otherwise, so a cut text would end at a word with no ….
        private static func breaking(_ text: NSAttributedString, _ mode: NSLineBreakMode) -> NSAttributedString {
            let broken = NSMutableAttributedString(attributedString: text)
            let paragraph = NSMutableParagraphStyle()
            paragraph.lineBreakMode = mode
            broken.addAttribute(.paragraphStyle, value: paragraph, range: NSRange(location: 0, length: text.length))
            return broken
        }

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

        override func accessibilityPerformPress() -> Bool {
            guard let tap else { return false }
            tap()
            return true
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
#endif
