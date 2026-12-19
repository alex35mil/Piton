#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI

    /// A row of the Mac's conversation list: an `NSTableCellView` that draws its row from its layout (`RowLayout`), the
    /// same layout its height came from. One class draws every kind; its parts show or hide by kind, and a reused row
    /// takes another row's content.
    @MainActor
    final class MessageRowView: NSTableCellView {
        override var isFlipped: Bool { true }

        private let surface = NativeSurface()
        private let robot = CAShapeLayer()
        private let header = NSTextField(labelWithString: "")
        private let time = NSTextField(labelWithString: "")
        private let badge = NSTextField(labelWithString: "")
        private let badgeSurface = NativeSurface()
        private let line = NSTextField(labelWithString: "")
        private let bannerSurface = NativeSurface()
        private let bannerIcon = NSImageView()
        private let bannerText = NSTextField(wrappingLabelWithString: "")
        private var text: TextKitView?
        private var state = TextState<MarkdownText>()
        private(set) var row: ConversationRow?
        /// Where the row's content starts across the list: the column's leading edge plus its inset.
        private var leading: CGFloat = 0

        init() {
            super.init(frame: .zero)
            wantsLayer = true
            guard let layer else { return }
            surface.install(in: layer)
            badgeSurface.install(in: layer)
            bannerSurface.install(in: layer)
            layer.addSublayer(robot)
            for field in [header, time, badge, line] {
                field.isHidden = true
                field.lineBreakMode = .byTruncatingTail
                field.maximumNumberOfLines = 1
                field.drawsBackground = false
                field.isBordered = false
                addSubview(field)
            }
            bannerText.isHidden = true
            bannerText.isSelectable = true
            bannerText.drawsBackground = false
            addSubview(bannerText)
            bannerIcon.isHidden = true
            addSubview(bannerIcon)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        /// Draws `row` from `layout`, its content `leading` from the row's left edge.
        func show(
            _ row: ConversationRow, layout: RowLayout, leading: CGFloat, style: RowStyle, source: MarkdownText?,
            linkColor: PlatformColor
        ) {
            self.row = row
            self.leading = leading
            let at = { (rect: CGRect) in rect.offsetBy(dx: leading, dy: 0) }
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            defer { CATransaction.commit() }
            switch row {
            case .entry(.user, _):
                let accent = style.accent
                surface.show(
                    layout.card.map(at), corner: .l, style: style, fill: accent.withAlphaComponent(0.08),
                    border: accent.withAlphaComponent(0.45), marker: layout.marker.map(at), markerColor: accent)
            case .entry(.assistant, _), .entry(.run, _), .entry(.notice, _), .end:
                surface.show(nil, corner: .l, style: style, fill: style.raised, border: nil)
            case .entry(.tools, _), .entry(.summary, _), .entry(.other, _), .entry(.rotation, _),
                .entry(.carryOver, _), .entry(.agentMessage, _), .tail:
                surface.show(layout.card.map(at), corner: .l, style: style, fill: style.raised, border: nil)
            }
            showHeader(row, layout: layout, at: at, style: style)
            showLine(row, layout: layout, at: at, style: style)
            showBanner(row, layout: layout, at: at, style: style)
            showText(source, layout: layout, at: at, style: style, linkColor: linkColor)
        }

        private func showHeader(
            _ row: ConversationRow, layout: RowLayout, at: (CGRect) -> CGRect, style: RowStyle
        ) {
            robot.isHidden = true
            time.isHidden = true
            badge.isHidden = true
            badgeSurface.show(nil, corner: .s, style: style, fill: style.raised, border: nil)
            guard let rect = layout.header.map(at) else {
                header.isHidden = true
                return
            }
            header.isHidden = false
            var x = rect.minX
            let center = rect.midY
            let stamp: Int64?
            switch row {
            case .entry(.assistant(let message), _):
                let side = RowLayouts.robotSize(style)
                robot.isHidden = false
                robot.path = RobotShape.cgPath(side: side)
                robot.fillRule = .evenOdd
                robot.fillColor = style.dim.cgColor
                robot.frame = CGRect(x: x, y: center - side / 2, width: side, height: side)
                robot.isGeometryFlipped = true
                x += side + style.space.s
                header.attributedStringValue = style.sectionLabel("Agent")
                stamp = message.item.timestamp
            case .entry(.user(let user), _):
                header.attributedStringValue = style.sectionLabel("You", color: style.accent)
                stamp = user.item.timestamp
                switch user.item.delivery {
                case .steer?: showBadge("Steered", role: .accent, style: style)
                case .followUp?: showBadge("Follow-up", role: .info, style: style)
                case nil: break
                }
            case .entry, .tail, .end:
                header.isHidden = true
                return
            }
            x = Self.place(header, x: x, center: center) + style.space.s
            if let stamp {
                time.isHidden = false
                time.attributedStringValue = style.line(
                    MessageTime.header(stamp, now: .now), font: style.label, color: style.dim)
                x = Self.place(time, x: x, center: center) + style.space.s
            }
            if !badge.isHidden {
                let width = NativeBadge.width(badge.attributedStringValue, style: style)
                let height = NativeBadge.height(style)
                let frame = CGRect(x: x, y: center - height / 2, width: width, height: height)
                badgeSurface.show(
                    frame, corner: .s, style: style, fill: style.tint(badgeRole), border: .clear, borderWidth: 0)
                let size = badge.fittingSize
                badge.frame = CGRect(
                    x: frame.midX - size.width / 2, y: frame.midY - size.height / 2, width: size.width,
                    height: size.height)
            }
        }

        /// Puts a one-line label at `x`, centered on `center`, at its own fitting size (a text field draws its text
        /// inside a little padding of its own: sized to the text alone, it cut the last letters). Returns its right edge.
        private static func place(_ field: NSTextField, x: CGFloat, center: CGFloat) -> CGFloat {
            let size = field.fittingSize
            field.frame = CGRect(x: x, y: center - size.height / 2, width: size.width, height: size.height)
            return x + size.width
        }

        private var badgeRole: Role = .accent

        private func showBadge(_ title: String, role: Role, style: RowStyle) {
            badge.isHidden = false
            badgeRole = role
            badge.attributedStringValue = NativeBadge.text(title, role: role, style: style)
        }

        private func showLine(_ row: ConversationRow, layout: RowLayout, at: (CGRect) -> CGRect, style: RowStyle) {
            guard let rect = layout.line.map(at) else {
                line.isHidden = true
                return
            }
            line.isHidden = false
            line.frame = rect
            switch row {
            case .entry(.run(let run), _):
                let color: PlatformColor =
                    switch run.outcome {
                    case .done: style.dim
                    case .aborted: style.color(.warning)
                    case .failed: style.color(.danger)
                    }
                line.attributedStringValue = style.line(run.text, font: style.caption, color: color)
            case .entry(let entry, _):
                line.attributedStringValue = style.sectionLabel(Self.placeholderTitle(entry))
            case .tail:
                line.attributedStringValue = style.sectionLabel("Pending")
            case .end:
                line.isHidden = true
            }
        }

        private static func placeholderTitle(_ entry: ConversationEntry) -> String {
            switch entry {
            case .tools(let run): "Tool calls \(run.calls.count)"
            case .summary: "Compacted"
            case .other(let other): other.role
            case .rotation: "New session"
            case .carryOver: "Carried over"
            case .agentMessage: "Message"
            case .assistant, .user, .run, .notice: ""
            }
        }

        private func showBanner(_ row: ConversationRow, layout: RowLayout, at: (CGRect) -> CGRect, style: RowStyle) {
            let message: (String, Role)? =
                switch row {
                case .entry(.notice(let notice), _): (notice.text, Role(notice.level))
                case .entry(.assistant(let message), _): message.item.error.map { ($0, .danger) }
                case .entry, .tail, .end: nil
                }
            guard let rect = layout.banner.map(at), let (text, role) = message else {
                bannerSurface.show(nil, corner: .s, style: style, fill: style.raised, border: nil)
                bannerIcon.isHidden = true
                bannerText.isHidden = true
                return
            }
            let color = style.color(role)
            bannerSurface.show(
                rect, corner: .s, style: style, fill: style.tint(role), border: color.withAlphaComponent(0.25),
                marker: CGRect(x: rect.minX, y: rect.minY, width: style.markerWidth, height: rect.height),
                markerColor: color)
            let icon = NativeBanner.icon(style)
            bannerIcon.isHidden = false
            bannerIcon.image = roleSymbol(role, size: icon, color: color)
            bannerIcon.frame = CGRect(
                x: rect.minX + style.space.m, y: rect.minY + style.space.s, width: icon, height: style.calloutLine)
            bannerText.isHidden = false
            bannerText.attributedStringValue = NativeBanner.text(text, style: style)
            bannerText.frame = CGRect(
                x: rect.minX + style.space.m + icon + style.space.s, y: rect.minY + style.space.s,
                width: NativeBanner.textWidth(rect.width, style: style), height: rect.height - style.space.s * 2)
        }

        private func showText(
            _ source: MarkdownText?, layout: RowLayout, at: (CGRect) -> CGRect, style: RowStyle,
            linkColor: PlatformColor
        ) {
            guard let source, let rect = layout.text.map(at) else {
                text?.isHidden = true
                return
            }
            let view = textView()
            view.isHidden = false
            view.linkTextAttributes = [.foregroundColor: linkColor, .cursor: NSCursor.pointingHand]
            // The text view reaches `bleed` past the text on each side, as `PitonTextView` does.
            let bleed = source.bleed
            view.frame = rect.insetBy(dx: -bleed, dy: 0)
            state.apply(source, width: rect.width, to: view)
            view.inset(vertical: source.vertical, horizontal: bleed)
        }

        private func textView() -> TextKitView {
            if let text { return text }
            let view = TextKitView.make()
            view.configure()
            addSubview(view)
            text = view
            return view
        }

        /// A context click on the row's own space (not its text, which has its own menu) goes on to the list.
        override func hitTest(_ point: NSPoint) -> NSView? {
            super.hitTest(point)
        }
    }
#endif
