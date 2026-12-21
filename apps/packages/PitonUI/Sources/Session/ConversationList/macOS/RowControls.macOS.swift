#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI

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

    /// The ellipsis that opens a pending or queued message's menu in the window's menu.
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
            guard let actions, let anchor = windowSpaceFrame(of: bounds, in: self) else { return }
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
            guard !isHidden, let make = entries, let actions, actions.menu == nil, frame.contains(point),
                let superview, let anchor = windowSpaceFrame(of: CGRect(origin: point, size: .zero), in: superview)
            else { return false }
            let entries = make()
            guard !entries.isEmpty else { return false }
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
        private let surface = RowSurface()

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
            attributedTitle = OutlineButtonMeasure.title(title, role: role, style: style)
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

        /// A click on a thumbnail opens the viewer on the row of images at it: a loaded one opens, a failed one is
        /// fetched again, one still loading does nothing.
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
            let line = ImageStripMeasure.countLine(style)
            let symbol = symbolImage(ImageStripMeasure.symbol, size: style.caption.pointSize, color: style.dim)
            let symbolWidth = ceil(symbol?.size.width ?? 0)
            icon.image = symbol
            icon.frame = CGRect(x: 0, y: 8, width: symbolWidth, height: line)
            count.attributedStringValue = ImageStripMeasure.count(sources.count, style: style)
            let gap = style.space.xs + 2
            count.frame = CGRect(
                x: symbolWidth + gap - 2, y: 8 + (line - style.captionLine) / 2,
                width: max(bounds.width - symbolWidth - gap + 2, 1), height: style.captionLine)
            for view in thumbnails { view.removeFromSuperview() }
            for spinner in spinners { spinner.removeFromSuperview() }
            spinners = []
            thumbnails = sources.enumerated().map { index, _ in
                let view = NSImageView()
                // Filled and clipped to the thumbnail.
                view.imageScaling = .scaleProportionallyUpOrDown
                view.wantsLayer = true
                view.layer?.contentsGravity = .resizeAspectFill
                view.layer?.masksToBounds = true
                view.layer?.backgroundColor = style.base.cgColor
                view.layer?.borderColor = style.hairline.cgColor
                view.layer?.borderWidth = style.borderWidth
                view.frame = CGRect(
                    x: CGFloat(index) * (ImageStripMeasure.thumbnail.width + 8), y: 8 + line + 6,
                    width: ImageStripMeasure.thumbnail.width, height: ImageStripMeasure.thumbnail.height)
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
        /// The "Image unavailable" labels over failed thumbnails.
        private var unavailable: [NSTextField] = []
        private var style: RowStyle?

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
                        color: style.accent.cgColor, glow: style.glow,
                        animated: !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
                    addSubview(spinner)
                    spinners.append(spinner)
                case .failed?:
                    view.image = nil
                    let label = NSTextField(labelWithAttributedString: Self.unavailableText(style))
                    label.alignment = .center
                    let height = label.fittingSize.height
                    label.frame = CGRect(
                        x: view.frame.minX, y: view.frame.midY - height / 2, width: view.frame.width, height: height)
                    addSubview(label)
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

    /// `rect`, in `view`'s space, in the space SwiftUI's window menus and tooltips take their anchors in: the window
    /// content's, from its top-left (`windowMenu` reads the window's `.global` frame). The content view is SwiftUI's host,
    /// which is flipped, so converting into it gives that space as it is. Nil when the view isn't in a window.
    @MainActor
    func windowSpaceFrame(of rect: CGRect, in view: NSView) -> CGRect? {
        guard let content = view.window?.contentView else { return nil }
        let frame = view.convert(rect, to: content)
        // A content view that isn't flipped (none today) counts from its bottom-left.
        guard !content.isFlipped else { return frame }
        return CGRect(x: frame.minX, y: content.bounds.height - frame.maxY, width: frame.width, height: frame.height)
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
                try? await Task.sleep(for: WindowTooltip.delay)
                guard let self, !Task.isCancelled, let actions, let anchor = windowSpaceFrame(of: bounds, in: self)
                else { return }
                let tooltip = WindowTooltip(text: text, anchor: anchor)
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
