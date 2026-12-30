#if os(iOS)
    import PitonKit
    import UIKit

    /// A line of items: labels, badges, symbols, a spinner, a copy or menu button, a link. A tap on the line runs its
    /// `tap` (a fold's header); its buttons keep their own taps.
    @MainActor
    final class RowLineView: UIView {
        /// The views the items show in, by what kind of view each is: the next show reuses them.
        private var views: [(kind: ItemView, view: UIView)] = []
        private var badgeSurfaces: [RowSurface] = []
        private(set) var tap: (@MainActor () -> Void)?
        private var timer: Timer?
        private lazy var tapper = UITapGestureRecognizer(target: self, action: #selector(tapped))

        init() {
            super.init(frame: .zero)
            addGestureRecognizer(tapper)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(
            _ items: [(item: LineItem, frame: CGRect)], tap: (@MainActor () -> Void)?, tooltip: String?,
            style: RowStyle, context: RowContext
        ) {
            self.tap = tap
            tapper.isEnabled = tap != nil
            // A line that takes taps is a button, named by its labels.
            isAccessibilityElement = tap != nil
            accessibilityTraits = tap == nil ? .none : .button
            accessibilityLabel = tap == nil ? nil : LineItem.spoken(items.map(\.item))
            // The last show's views, to reuse by kind: a line shown again as a tool streams changes what its views
            // show instead of making them anew (a spinner keeps its animation).
            var spare = Dictionary(grouping: views, by: \.kind).mapValues { $0.map(\.view) }
            var spareSurfaces = badgeSurfaces
            views = []
            badgeSurfaces = []
            timer?.invalidate()
            timer = nil
            func take<View: UIView>(_ kind: ItemView, _ make: () -> View) -> View {
                if let last = spare[kind]?.last as? View {
                    spare[kind]?.removeLast()
                    return last
                }
                let made = make()
                addSubview(made)
                return made
            }
            func put(_ kind: ItemView, _ view: UIView, _ frame: CGRect) {
                view.transform = .identity
                view.frame = frame
                view.isHidden = false
                views.append((kind, view))
            }
            func label(_ text: NSAttributedString, lines: Int) -> UILabel {
                let label = take(.label) { UILabel() }
                label.attributedText = text
                label.numberOfLines = lines
                label.textAlignment = .natural
                return label
            }
            func image(_ shown: PlatformImage?, tooltip: String?) -> RowSymbolView {
                let view = take(.image) { RowSymbolView() }
                view.show(shown, tooltip: tooltip, actions: context.actions)
                return view
            }
            func fill(_ color: PlatformColor, corner: CGFloat) -> UIView {
                let view = take(.fill) { Self.fillView() }
                view.backgroundColor = color
                view.layer.cornerRadius = corner
                return view
            }
            var elapsed: [(UILabel, Int64, PlatformFont, PlatformColor)] = []
            for (item, frame) in items {
                switch item {
                case .label(let text, _, let truncates, let lines, let middle):
                    // Wrapping lines as tall as the layout measured them (`RowStyle.height(of:)`).
                    let shown = label(lines > 1 ? RowStyle.labelLines(text) : text, lines: lines)
                    shown.lineBreakMode = truncates ? (middle ? .byTruncatingMiddle : .byTruncatingTail) : .byClipping
                    if lines > 1 { shown.lineBreakMode = .byTruncatingTail }
                    put(.label, shown, frame)
                case .link(let text, _, let action):
                    // Its tooltip is the Mac's hover alone: a tap is the link's (`TooltipTap.containerTaps`).
                    let button = take(.link) { RowLinkButton() }
                    button.show(text, action: action)
                    put(.link, button, frame)
                case .badge(let text, let role):
                    let surface = spareSurfaces.popLast() ?? RowSurface()
                    surface.install(in: layer)
                    surface.show(
                        frame, corner: .s, style: style, fill: style.tint(role), border: .clear, borderWidth: 0)
                    badgeSurfaces.append(surface)
                    let shown = label(BadgeMeasure.text(text, role: role, style: style), lines: 1)
                    shown.lineBreakMode = .byClipping
                    let size = shown.sizeThatFits(CGSize(width: CGFloat.greatestFiniteMagnitude, height: frame.height))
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
                        color: style.accent.cgColor, glow: style.glow, animated: !UIAccessibility.isReduceMotionEnabled)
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
                    put(.label, shown, frame)
                    elapsed.append((shown, since, font, color))
                case .copy(let label, _, let text):
                    // Always shown on touch: there's no hover to reveal it (`PitonCopyButton`).
                    let button = take(.copy) { RowCopyButton() }
                    button.show(label: label, text: text, style: style)
                    put(.copy, button, Self.glyphRoom(frame, style: style))
                case .menu(_, let entries):
                    let button = take(.menu) { RowMenuButton() }
                    button.show(entries: entries, actions: context.actions, style: style)
                    put(.menu, button, Self.glyphRoom(frame, style: style))
                case .chevron(let chevron, let expanded, let size):
                    let symbol = LineItem.chevronSymbol(chevron, expanded: expanded)
                    let shown = image(
                        symbolImage(symbol.name, size: size, color: style.dim, weight: symbol.weight), tooltip: nil)
                    put(.image, shown, frame)
                    // A disclosure's turns down when open (`PitonDisclosure`), around its middle: clockwise on screen.
                    let turn = LineItem.chevronTurn(chevron, expanded: expanded)
                    if turn != 0 { shown.transform = CGAffineTransform(rotationAngle: turn) }
                }
            }
            for view in spare.values.joined() { view.removeFromSuperview() }
            for surface in spareSurfaces { surface.remove() }
            if !elapsed.isEmpty {
                let tick = { @MainActor in
                    let now = Date()
                    for (label, since, font, color) in elapsed {
                        label.attributedText = RowStyle.elapsed(since: since, now: now, font: font, color: color)
                    }
                }
                tick()
                timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in
                    MainActor.assumeIsolated { tick() }
                }
            }
        }

        /// A glyph button's frame: the button's square (`style.glyph`) centered on its symbol's place, reaching past the
        /// line as SwiftUI's `glyphEdge` does.
        private static func glyphRoom(_ symbol: CGRect, style: RowStyle) -> CGRect {
            let room = max(style.glyph - symbol.width, 0) / 2
            return symbol.insetBy(dx: -room, dy: -room)
        }

        /// What kind of view an item shows in: a line keeps its views by kind and reuses them.
        private enum ItemView: Hashable {
            case label, link, image, robot, spinner, fill, copy, menu
        }

        /// A plain fill: a status dot, a hairline.
        private static func fillView() -> UIView {
            let view = UIView()
            view.isUserInteractionEnabled = false
            return view
        }

        @objc private func tapped() { tap?() }

        override func accessibilityActivate() -> Bool {
            guard let tap else { return false }
            tap()
            return true
        }

        /// A glyph button reaches past the line (`glyphRoom`): touches there are its.
        override func point(inside point: CGPoint, with event: UIEvent?) -> Bool {
            super.point(inside: point, with: event)
                || subviews.contains { !$0.isHidden && $0 is UIControl && $0.frame.contains(point) }
        }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            if window == nil {
                timer?.invalidate()
                timer = nil
            }
        }
    }
#endif
