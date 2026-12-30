import PitonKit
import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// A long code block's fold: folded, it shows its first lines, and a row under them opens it (`BlockFooter`).
struct CodeFold {
    /// How many lines a folded block shows, and the most one has without folding.
    static let shown = 16
    static let most = 24

    let isOpen: Bool
    let toggle: @MainActor () -> Void

    static func isLong(_ code: MarkdownCode) -> Bool { code.lineCount > most }
}

extension MarkdownCode {
    var lineCount: Int { code.split(separator: "\n", omittingEmptySubsequences: false).count }

    fileprivate var title: String {
        switch kind {
        case .code: language ?? ""
        case .text: "text"
        }
    }

    fileprivate var copyLabel: String {
        switch kind {
        case .code: "Copy code"
        case .text: "Copy text"
        }
    }
}

/// A message's code block drawn natively inside its text view, with no SwiftUI view to host (a hosted SwiftUI view per
/// block made loading history 15% dearer): its panel in the theme's shape, a header (`BlockHeader`) with its language,
/// an optional note, and a copy button, a divider, and its code (`CodeBody`). Its height comes from its line count
/// (`CodeBlockLook.height`), so the message lays it out before it's made. With a `fold`, a footer opens and folds it: its
/// code is all there, cut by its page. A pasted text that isn't code shows the same way, its long lines wrapped.
@MainActor
final class CodeBlockView: PlatformView, EmbeddedBlockView {
    private var look: CodeBlockLook
    private let header: BlockHeader
    private let body: CodeBody
    /// Made for a block that folds.
    private var footer: BlockFooter?
    private var code: MarkdownCode
    private var fold: CodeFold?
    var markedText: TextKitView? { body.text }

    init(
        code: MarkdownCode, note: String? = nil, fold: CodeFold? = nil, look: CodeBlockLook,
        highlighter: CodeHighlighter
    ) {
        self.code = code
        self.look = look
        header = BlockHeader(look: look)
        body = CodeBody(look: look, highlighter: highlighter)
        super.init(frame: .zero)
        #if os(macOS)
            wantsLayer = true
        #else
            // Drawn over what's behind it: its panel has rounded corners.
            isOpaque = false
            backgroundColor = .clear
            // A new size (code still streaming, a turned iPad) draws the panel again instead of stretching it.
            contentMode = .redraw
        #endif
        addSubview(header)
        addSubview(body)
        show(code, note: note, fold: fold, look: look)
    }

    required init?(coder: NSCoder) { fatalError("not from a coder") }

    /// Shows `code`, kept in this view as a streaming block grows; `note` follows its language (why a diagram shows as
    /// code). `look` is the theme's now: a new one (the theme changed) redraws the panel, the header, and the code.
    func show(_ code: MarkdownCode, note: String? = nil, fold: CodeFold? = nil, look: CodeBlockLook) {
        self.code = code
        if look != self.look || (fold == nil) != (self.fold == nil) {
            self.look = look
            setNeedsDisplayCompat()
            setNeedsLayoutCompat()
        }
        self.fold = fold
        if let fold {
            let footer = self.footer ?? BlockFooter()
            if self.footer == nil {
                self.footer = footer
                addSubview(footer)
            }
            footer.show(
                fold.isOpen ? "Show less" : "Show all \(code.lineCount) lines", isOpen: fold.isOpen, look: look,
                press: fold.toggle)
        } else {
            footer?.removeFromSuperview()
            footer = nil
        }
        header.show(
            title: code.title, note: note,
            actions: [.init(kind: .copy(label: code.copyLabel, text: { [weak self] in self?.code.code ?? "" }))],
            look: look)
        body.show(code, look: look)
    }

    #if os(macOS)
        override var isFlipped: Bool { true }

        override func layout() {
            super.layout()
            place()
        }

        override func draw(_ dirtyRect: NSRect) {
            guard let context = NSGraphicsContext.current?.cgContext else { return }
            look.drawPanel(in: bounds, folds: fold != nil, context: context)
        }

        /// Scrolling up and down belongs to the conversation; sideways, to the code (over the header too).
        override func scrollWheel(with event: NSEvent) {
            body.scrollWheel(with: event)
        }
    #else
        override func layoutSubviews() {
            super.layoutSubviews()
            place()
        }

        override func draw(_ rect: CGRect) {
            guard let context = UIGraphicsGetCurrentContext() else { return }
            look.drawPanel(in: bounds, folds: fold != nil, context: context)
        }
    #endif

    private func place() {
        header.frame = CGRect(x: 0, y: 0, width: bounds.width, height: look.header)
        body.frame = look.page(in: bounds, folds: fold != nil)
        footer?.frame = CGRect(
            x: 0, y: bounds.height - look.border - look.header, width: bounds.width, height: look.header)
    }
}

/// A block's code under its header (a code block's, a diagram's source): a text view (`CodeText`) that scrolls
/// sideways, as wide as its longest line; text that isn't code wraps at the block's width instead. Highlighted when the core answers, as `PitonCode` is; code still streaming
/// stays plain.
@MainActor
final class CodeBody: PlatformView {
    private var look: CodeBlockLook
    private let scroll = SidewaysScroll.make()
    fileprivate let text = TextKitView.make()
    private let state = TextState<CodeText>()
    private var code: MarkdownCode?
    private var highlighted: HighlightedCode?
    private var highlighting: Task<Void, Never>?
    private let highlighter: CodeHighlighter
    /// The code's text view's size: as wide as its longest line, as tall as its lines and their room.
    private var fitted = CGSize.zero
    /// The width wrapped text was laid out at.
    private var wrapped: CGFloat?

    init(look: CodeBlockLook, highlighter: CodeHighlighter) {
        self.look = look
        self.highlighter = highlighter
        super.init(frame: .zero)
        #if os(iOS)
            isOpaque = false
            backgroundColor = .clear
        #endif
        SidewaysScroll.hold(text, in: scroll)
        text.configure()
        addSubview(scroll)
    }

    required init?(coder: NSCoder) { fatalError("not from a coder") }

    /// Shows `code` in `look`, highlighting it once it's closed. A new look (the theme changed) sets the code again in
    /// its fonts and colors.
    func show(_ code: MarkdownCode, look: CodeBlockLook) {
        let changed = code != self.code
        self.code = code
        self.look = look
        if changed { highlighted = nil }
        apply()
        if changed || highlighting == nil { highlight() }
    }

    /// Puts the code (highlighted or plain) into the text view, sized to its lines.
    private func apply() {
        guard let code else { return }
        let rows: [CodeRow] =
            if let highlighted { CodeRow.lines(highlighted) } else { CodeRow.plain(code.code) }
        let source = look.source(rows, of: code)
        // Its whole size, room above and below included (the state keeps the text's own).
        switch code.kind {
        case .code:
            wrapped = nil
            fitted = state.size(source, proposal: .unspecified, view: text) ?? .zero
            text.frame = CGRect(x: 0, y: 0, width: max(fitted.width, bounds.width), height: fitted.height)
        case .text:
            let width = look.textWidth(page: bounds.width)
            wrapped = bounds.width
            fitted = state.size(source, proposal: ProposedViewSize(width: width, height: nil), view: text) ?? .zero
            text.frame = CGRect(x: 0, y: 0, width: width, height: fitted.height)
        }
        setNeedsLayoutCompat()
    }

    private func highlight() {
        highlighting?.cancel()
        guard let code, code.closed, code.kind == .code else {
            highlighting = nil
            return
        }
        highlighting = Task { [weak self, highlighter] in
            let result: HighlightedCode?
            if let kept = await highlighter.cached(code.language, code.code) {
                result = kept
            } else {
                result = try? await highlighter.highlight(code.language, code.code)
            }
            guard let self, !Task.isCancelled, self.code == code, let result else { return }
            self.highlighted = result
            self.apply()
        }
    }

    #if os(macOS)
        override var isFlipped: Bool { true }

        override func layout() {
            super.layout()
            place()
        }

        /// Scrolling up and down belongs to the conversation; sideways, to the code.
        override func scrollWheel(with event: NSEvent) {
            SidewaysScroll.route(event, from: self, to: scroll)
        }
    #else
        override func layoutSubviews() {
            super.layoutSubviews()
            place()
        }
    #endif

    private func place() {
        scroll.frame = bounds
        if let wrapped, wrapped != bounds.width { apply() }
        let width = wrapped == nil ? max(fitted.width, bounds.width) : look.textWidth(page: bounds.width)
        if text.frame.width != width {
            text.frame = CGRect(x: 0, y: 0, width: width, height: text.frame.height)
        }
        // All of its lines laid out: a block whose top is off screen as it first draws had the ones that show placed among
        // estimates, two lines off (seen in a folded block).
        text.textLayoutManager.map { $0.ensureLayout(for: $0.documentRange) }
        // Never taller than what shows: a folded block's hidden lines aren't scrolled to.
        SidewaysScroll.fit(scroll, to: CGSize(width: width, height: min(text.frame.height, bounds.height)))
    }
}

/// What a code block draws with, built once per theme: its fonts, colors, and room, and its panel.
struct CodeBlockLook: Equatable {
    let theme: Theme
    let code: CodeStyle
    let label: PlatformFont
    /// The section label's letter spacing.
    let tracking: CGFloat
    let dim: PlatformColor
    let success: PlatformColor
    /// How long the copy button shows its check (the toast's duration).
    let toast: Double
    let fill: CGColor
    let line: CGColor
    let border: CGFloat
    /// The theme's panel corners, as `MarkdownCodeView` had them (`.m`).
    let shape: PitonShape
    /// Room around the code and the header's contents (the theme's `.roomy` inset).
    let pad: CGFloat
    let header: CGFloat

    @MainActor
    init(theme: Theme, typography: Typography) {
        self.theme = theme
        code = CodeStyle.cached(theme: theme, typography: typography, size: .conversationCode(.text))
        label = typography.platformData(.label)
        tracking = theme.labelTracking
        dim = theme.platformColor("color.text.tertiary")
        success = theme.platformColor("color.success.fg")
        toast = theme.number("toast.duration")
        fill = theme.resolvedColor("color.surface.raised")
        line = theme.resolvedColor("color.border")
        border = theme.borderWidth
        shape = PitonShape(.m, in: theme)
        pad = theme.space.m
        header = typography.points(.label) + theme.space.xs * 2 + 8
    }

    static func == (a: CodeBlockLook, b: CodeBlockLook) -> Bool { a.theme == b.theme && a.code == b.code }

    /// A block's height around a page `page` tall: its header, the divider, the page, and the outline under it.
    func height(page: CGFloat) -> CGFloat { ceil(header + border + page + border) }

    /// `rows` of `code` as a block's page shows them.
    @MainActor
    fileprivate func source(_ rows: [CodeRow], of code: MarkdownCode) -> CodeText {
        CodeText(
            rows: rows, style: self.code, inset: pad, minWidth: 0, trailing: pad, vertical: pad,
            wraps: code.kind == .text, kind: code.kind, language: code.language)
    }

    /// How wide text that wraps is in a page `page` wide: its room on the leading side is the text's own.
    fileprivate func textWidth(page: CGFloat) -> CGFloat { max(page - pad, 1) }

    /// The height of all of a block's page, `width` wide with its outline.
    @MainActor
    private func whole(_ code: MarkdownCode, width: CGFloat) -> CGFloat {
        switch code.kind {
        case .code: self.code.height(lines: code.lineCount) + pad * 2
        case .text:
            TextMeasurer<CodeText>().height(
                source(CodeRow.plain(code.code), of: code), width: textWidth(page: width - border * 2))
        }
    }

    /// The height of a folded block's page: whole lines, those that wrap by the lines they show.
    @MainActor
    private func folded(_ code: MarkdownCode, width: CGFloat) -> CGFloat {
        let lines = self.code.height(lines: CodeFold.shown)
        let shown: CGFloat
        switch code.kind {
        case .code: shown = lines
        case .text:
            let measurer = TextMeasurer<CodeText>()
            let first = Array(CodeRow.plain(code.code).prefix(CodeFold.shown + 1))
            _ = measurer.height(source(first, of: code), width: textWidth(page: width - border * 2))
            shown = min(measurer.cut(at: lines), lines)
        }
        return pad + shown + self.code.lineSpacing / 2
    }

    /// A code block's height, `width` wide: its page is its lines with room above and below, or, folded, its first lines cut
    /// between two; one that folds has a footer as tall as its header under a divider.
    @MainActor
    func height(_ code: MarkdownCode, width: CGFloat, fold: CodeFold? = nil) -> CGFloat {
        if let fold, !fold.isOpen { return height(page: folded(code, width: width) + footer) }
        let whole = whole(code, width: width)
        guard fold != nil else { return height(page: whole) }
        return height(page: whole + footer)
    }

    /// A footer's room, its divider included.
    private var footer: CGFloat { border + header }

    /// Where a block's page (its code, its drawing) goes: under the divider and inside the outline, so what scrolls
    /// sideways never covers it, and above its footer when it `folds`.
    func page(in rect: CGRect, folds: Bool = false) -> CGRect {
        let top = header + border
        return CGRect(
            x: rect.minX + border, y: rect.minY + top, width: max(rect.width - border * 2, 0),
            height: max(rect.height - top - border - (folds ? footer : 0), 0))
    }

    /// Its panel: the theme's shape in its raised fill, outlined, with the divider under the header, and one over the footer
    /// when it `folds`. A divider stops inside the outline: the line color is translucent, so a crossing would draw darker.
    func drawPanel(in rect: CGRect, folds: Bool = false, context: CGContext) {
        context.addPath(shape.path(in: rect).cgPath)
        context.setFillColor(fill)
        context.fillPath()
        context.addPath(shape.inset(by: border / 2).path(in: rect).cgPath)
        context.setStrokeColor(line)
        context.setLineWidth(border)
        context.strokePath()
        context.setFillColor(line)
        let dividers = [rect.minY + header] + (folds ? [rect.maxY - border - footer] : [])
        for y in dividers {
            context.fill(CGRect(x: rect.minX + border, y: y, width: max(rect.width - border * 2, 0), height: border))
        }
    }
}
