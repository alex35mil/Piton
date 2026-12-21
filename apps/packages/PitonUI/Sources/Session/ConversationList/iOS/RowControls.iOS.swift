#if os(iOS)
    import PitonKit
    import SwiftUI
    import UIKit

    /// The agent's robot, drawn.
    @MainActor
    final class RobotView: UIView {
        private let shape = CAShapeLayer()
        private var side: CGFloat = 0

        init() {
            super.init(frame: .zero)
            isUserInteractionEnabled = false
            shape.fillRule = .evenOdd
            layer.addSublayer(shape)
            isAccessibilityElement = true
            accessibilityLabel = "Agent"
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(color: PlatformColor, side: CGFloat) {
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            shape.fillColor = color.cgColor
            if side != self.side {
                self.side = side
                // The shape's path is in a top-down space, as UIKit's own is.
                shape.path = RobotShape.cgPath(side: side)
                shape.frame = CGRect(x: 0, y: 0, width: side, height: side)
            }
            CATransaction.commit()
        }
    }

    /// A symbol at its own size, centered in its place; one with a tooltip shows it on a tap (`pitonTooltip` on touch).
    @MainActor
    final class RowSymbolView: UIImageView {
        private let tooltip = TouchTooltip()
        private lazy var tapper = UITapGestureRecognizer(target: self, action: #selector(tapped))

        init() {
            super.init(frame: .zero)
            contentMode = .center
            addGestureRecognizer(tapper)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(_ image: PlatformImage?, tooltip text: String?, actions: ActionHandler?) {
            self.image = image
            tooltip.text = text
            tooltip.actions = actions
            isUserInteractionEnabled = text != nil
            tapper.isEnabled = text != nil
            accessibilityLabel = text
        }

        @objc private func tapped() { tooltip.toggle(over: self) }
    }

    /// The faint copy symbol: copies, then shows its check for the toast's time (`PitonCopyButton`).
    @MainActor
    final class RowCopyButton: UIButton {
        private var copy: @MainActor () -> String = { "" }
        private var style: RowStyle?
        private var label = ""
        private(set) var copied = false

        init() {
            super.init(frame: .zero)
            addTarget(self, action: #selector(run), for: .touchUpInside)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(label: String, text: @escaping @MainActor () -> String, style: RowStyle) {
            copy = text
            let changed = label != self.label || style !== self.style
            self.label = label
            self.style = style
            if changed || image(for: .normal) == nil { showSymbol() }
        }

        private func showSymbol() {
            guard let style else { return }
            let size = style.typography.points(.label)
            setImage(
                symbolImage(
                    copied ? "checkmark" : "square.on.square", size: size,
                    color: copied ? style.color(.success) : style.dim.withAlphaComponent(0.55)),
                for: .normal)
            accessibilityLabel = copied ? "Copied" : label
        }

        @objc private func run() {
            Pasteboard.copy(copy())
            copied = true
            showSymbol()
            let toast = style?.theme.number("toast.duration") ?? 2
            Task { @MainActor [weak self] in
                try? await Task.sleep(for: .seconds(toast))
                self?.copied = false
                self?.showSymbol()
            }
        }
    }

    /// The ellipsis that opens a pending or queued message's menu in the window's menu. On touch it's the card's only
    /// menu: there's no right-click.
    @MainActor
    final class RowMenuButton: UIButton {
        private var entries: @MainActor () -> [MenuEntry] = { [] }
        private weak var actions: ActionHandler?
        private var style: RowStyle?

        init() {
            super.init(frame: .zero)
            accessibilityLabel = "Actions"
            addTarget(self, action: #selector(open), for: .touchUpInside)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(entries: @escaping @MainActor () -> [MenuEntry], actions: ActionHandler?, style: RowStyle) {
            self.entries = entries
            self.actions = actions
            if style !== self.style {
                self.style = style
                setImage(symbolImage("ellipsis", size: style.glyphSymbol, color: style.secondary), for: .normal)
            }
        }

        @objc private func open() {
            guard let actions, let anchor = windowSpaceFrame(of: bounds, in: self) else { return }
            let list = PitonMenuList(
                entries: entries(), width: .actions, close: { [weak actions] in actions?.menu = nil })
            actions.menu = WindowMenu(anchor: anchor, side: .below, content: AnyView(list))
        }
    }

    /// A label that runs an action when tapped (a message's sender opens its chat).
    @MainActor
    final class RowLinkButton: UIButton {
        private var run: @MainActor () -> Void = {}

        init() {
            super.init(frame: .zero)
            contentHorizontalAlignment = .leading
            addTarget(self, action: #selector(tapped), for: .touchUpInside)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        func show(_ text: NSAttributedString, action: @escaping @MainActor () -> Void) {
            run = action
            if attributedTitle(for: .normal)?.isEqual(to: text) != true { setAttributedTitle(text, for: .normal) }
        }

        @objc private func tapped() { run() }
    }

    /// A Piton outline button.
    @MainActor
    final class RowButton: UIButton {
        private var run: (@MainActor () -> Void)?
        private let surface = RowSurface()
        private var shown: (role: PitonUI.Role, style: RowStyle)?

        init() {
            super.init(frame: .zero)
            surface.install(in: layer)
            addTarget(self, action: #selector(tapped), for: .touchUpInside)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        /// `PitonUI.Role`: inside a `UIButton`, `Role` is the button's own.
        func show(_ title: String, role: PitonUI.Role, style: RowStyle, action: @escaping @MainActor () -> Void) {
            run = action
            shown = (role, style)
            setAttributedTitle(OutlineButtonMeasure.title(title, role: role, style: style), for: .normal)
            drawSurface()
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            drawSurface()
        }

        /// Its outline at its bounds, under its title.
        private func drawSurface() {
            guard let shown else { return }
            surface.show(
                bounds, corner: .s, style: shown.style, fill: shown.style.raised,
                border: shown.style.color(shown.role).withAlphaComponent(0.7))
            if let title = titleLabel { bringSubviewToFront(title) }
        }

        @objc private func tapped() { run?() }
    }

    /// A scroll box inside a row: its content scrolls up and down within it once it's taller (an expanded tool block).
    /// At its ends it doesn't bounce, so a drag past them is the conversation's next one.
    @MainActor
    final class RowScrollView: UIScrollView {
        let document = UIView()

        init() {
            super.init(frame: .zero)
            showsVerticalScrollIndicator = false
            showsHorizontalScrollIndicator = false
            bounces = false
            addSubview(document)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }
    }

    /// A message's images: the count, and the thumbnails in a sideways strip, each opening the viewer.
    @MainActor
    final class RowImagesView: UIView {
        private let count = UILabel()
        private let icon = UIImageView()
        private let strip = SidewaysScroll.make()
        private var thumbnails: [UIImageView] = []
        private var sources: [ImageSource] = []
        private weak var library: ImageLibrary?
        private weak var viewer: ImageViewerModel?
        private var spinners: [SpinnerView] = []
        /// The "Image unavailable" labels over failed thumbnails.
        private var unavailable: [UILabel] = []
        private var style: RowStyle?

        init() {
            super.init(frame: .zero)
            addSubview(count)
            icon.contentMode = .center
            addSubview(icon)
            addSubview(strip)
            strip.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        /// A tap on a thumbnail opens the viewer on the row of images at it: a loaded one opens, a failed one is fetched
        /// again, one still loading does nothing.
        @objc private func tapped(_ recognizer: UITapGestureRecognizer) {
            let point = recognizer.location(in: strip)
            guard let library, let index = thumbnails.firstIndex(where: { $0.frame.contains(point) }) else { return }
            viewer?.open(sources, at: index, library: library)
        }

        func show(_ sources: [ImageSource], library: ImageLibrary, viewer: ImageViewerModel?, style: RowStyle) {
            self.sources = sources
            self.library = library
            self.viewer = viewer
            // The count as SwiftUI's `Label` draws it: the symbol, then the text, centered on the line.
            let line = ImageStripMeasure.countLine(style)
            let symbol = symbolImage(ImageStripMeasure.symbol, size: style.caption.pointSize, color: style.dim)
            let symbolWidth = ceil(symbol?.size.width ?? 0)
            icon.image = symbol
            icon.frame = CGRect(x: 0, y: 8, width: symbolWidth, height: line)
            count.attributedText = ImageStripMeasure.count(sources.count, style: style)
            let gap = style.space.xs + 2
            count.frame = CGRect(
                x: symbolWidth + gap, y: 8 + (line - style.captionLine) / 2,
                width: max(bounds.width - symbolWidth - gap, 1), height: style.captionLine)
            let thumbnail = ImageStripMeasure.thumbnail
            strip.frame = CGRect(x: 0, y: 8 + line + 6, width: bounds.width, height: thumbnail.height)
            for view in thumbnails { view.removeFromSuperview() }
            thumbnails = sources.indices.map { index in
                let view = UIImageView()
                // Filled and clipped to the thumbnail.
                view.contentMode = .scaleAspectFill
                view.clipsToBounds = true
                view.backgroundColor = style.base
                view.layer.borderColor = style.hairline.cgColor
                view.layer.borderWidth = style.borderWidth
                view.frame = CGRect(
                    x: CGFloat(index) * (thumbnail.width + 8), y: 0, width: thumbnail.width, height: thumbnail.height)
                strip.addSubview(view)
                return view
            }
            SidewaysScroll.fit(
                strip,
                to: CGSize(
                    width: CGFloat(sources.count) * (thumbnail.width + 8) - 8, height: thumbnail.height))
            self.style = style
            refresh()
            for source in sources where library.loads[source] == nil {
                Task { await library.fetch(source) }
            }
        }

        /// Each thumbnail as its image's load stands: the image, a spinner while it loads, "Image unavailable" when it
        /// failed. Reads the library under observation, so a load that lands later (this view's fetch
        /// or another's) shows.
        private func refresh() {
            guard let library, let style else { return }
            for spinner in spinners { spinner.removeFromSuperview() }
            spinners = []
            for label in unavailable { label.removeFromSuperview() }
            unavailable = []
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
                        color: style.accent.cgColor, glow: style.glow, animated: !UIAccessibility.isReduceMotionEnabled)
                    strip.addSubview(spinner)
                    spinners.append(spinner)
                case .failed?:
                    view.image = nil
                    let label = UILabel()
                    label.attributedText = Self.unavailableText(style)
                    label.textAlignment = .center
                    let height = label.sizeThatFits(view.frame.size).height
                    label.frame = CGRect(
                        x: view.frame.minX, y: view.frame.midY - height / 2, width: view.frame.width, height: height)
                    strip.addSubview(label)
                    unavailable.append(label)
                }
            }
        }

        /// The photo symbol and "Image unavailable" in the text font at the caption size, dim: a failed image's label.
        private static func unavailableText(_ style: RowStyle) -> NSAttributedString {
            let font = style.typography.platformContent(.caption)
            let text = NSMutableAttributedString()
            if let photo = symbolImage("photo", size: font.pointSize, color: style.dim) {
                let attachment = NSTextAttachment()
                attachment.image = photo
                attachment.bounds = CGRect(x: 0, y: font.descender, width: photo.size.width, height: photo.size.height)
                text.append(NSAttributedString(attachment: attachment))
                text.append(NSAttributedString(string: " "))
            }
            text.append(
                NSAttributedString(string: "Image unavailable", attributes: [.font: font, .foregroundColor: style.dim]))
            // Centered in the thumbnail: the label's own alignment doesn't apply to attributed text without one.
            let centered = NSMutableParagraphStyle()
            centered.alignment = .center
            text.addAttribute(.paragraphStyle, value: centered, range: NSRange(location: 0, length: text.length))
            return text
        }
    }

    /// An area whose tooltip a tap shows (a divider's sentence), as `pitonTooltip` does on touch.
    @MainActor
    final class RowTooltipArea: UIView {
        var text: String {
            get { tooltip.text ?? "" }
            set { tooltip.text = newValue }
        }
        weak var actions: ActionHandler? {
            get { tooltip.actions }
            set { tooltip.actions = newValue }
        }
        private let tooltip = TouchTooltip()

        init() {
            super.init(frame: .zero)
            addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        @objc private func tapped() { tooltip.toggle(over: self) }
    }

    /// A tooltip a tap toggles, hiding by itself after a while (`pitonTooltip` on touch): only its own, so another
    /// view's shown since stays.
    @MainActor
    final class TouchTooltip {
        var text: String?
        weak var actions: ActionHandler?
        private var shown: UUID?
        private var pending: Task<Void, Never>?

        func toggle(over view: UIView) {
            pending?.cancel()
            if let shown, actions?.tooltip?.id == shown { return hide() }
            guard let text, let actions, let anchor = windowSpaceFrame(of: view.bounds, in: view) else { return }
            let tooltip = WindowTooltip(text: text, anchor: anchor)
            shown = tooltip.id
            actions.tooltip = tooltip
            pending = Task { @MainActor [weak self] in
                try? await Task.sleep(for: WindowTooltip.touchFor)
                if !Task.isCancelled { self?.hide() }
            }
        }

        private func hide() {
            if let shown, actions?.tooltip?.id == shown { actions?.tooltip = nil }
            shown = nil
        }
    }

    /// `rect`, in `view`'s space, in the space SwiftUI's window menus and tooltips take their anchors in: the window's
    /// (`.global` on iOS). Nil when the view isn't in a window.
    @MainActor
    func windowSpaceFrame(of rect: CGRect, in view: UIView) -> CGRect? {
        guard view.window != nil else { return nil }
        return view.convert(rect, to: nil)
    }
#endif
