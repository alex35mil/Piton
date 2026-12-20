import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// What a row's parts do beyond showing: the window's actions, the session's, and each row's own state (what's expanded,
/// a full output fetched, a diff loaded). The list owns one per session view; a change to a row's state measures and draws
/// that row again (`changed`).
@MainActor
final class RowContext {
    let store: Store
    let session: SessionKey
    let images: ImageLibrary
    let highlighter: CodeHighlighter
    var actions: ActionHandler?
    var openInspector = OpenInspector.none
    /// The window's image viewer: a thumbnail opens it on its row of images (`ImageStrip`).
    var viewer: ImageViewerModel?
    /// The queue's and the pending messages' actions (`SessionView`'s): open one in the prompt box, change one, a pending
    /// message's status.
    var queue: QueueRowActions?
    /// The conversation's visible height, above the prompt box: an expanded tool run takes at most part of it. Set by the
    /// list wherever it changes (`ConversationTable.visibleHeightChanged`), before anything measures.
    private(set) var visibleHeight: CGFloat = 600
    /// The rows whose layout read the visible height: when it changes, these are measured again.
    private(set) var sizedByVisibleHeight: Set<RowID> = []
    /// A row's state changed: the list measures and draws it again.
    var changed: (@MainActor (RowID) -> Void)?

    /// What's expanded, by a part's key in its row.
    private(set) var expanded: Set<String> = []
    /// Diagrams showing their source, by row.
    private(set) var diagramSources: [RowID: Set<String>] = [:]
    /// A truncated call's full output, by call id.
    private(set) var fullOutput: [String: [ContentBlock]] = [:]
    /// An edit's diff, by call id and the status it was fetched at.
    private(set) var diffs: [String: (status: ToolStatus, loaded: DiffLoad)] = [:]
    /// How many times each row's own state changed: a layout made at another revision is out of date.
    private(set) var revisions: [RowID: Int] = [:]

    enum DiffLoad {
        case loading
        case rows([CodeRow])
        case failed(String)
    }

    init(store: Store, session: SessionKey, images: ImageLibrary) {
        self.store = store
        self.session = session
        self.images = images
        highlighter = CodeHighlighter(store)
    }

    func isExpanded(_ key: String) -> Bool { expanded.contains(key) }

    /// `row`'s room from the visible height (`share` of it), noting that its layout depends on it.
    func visibleRoom(_ share: CGFloat, row: RowID) -> CGFloat {
        sizedByVisibleHeight.insert(row)
        return visibleHeight * share
    }

    /// The visible height is now `height`: the rows sized by it, which are laid out anew (their revision moves on).
    func visibleHeightChanged(to height: CGFloat) -> Set<RowID> {
        guard height != visibleHeight else { return [] }
        visibleHeight = height
        let rows = sizedByVisibleHeight
        sizedByVisibleHeight = []
        for row in rows { revisions[row, default: 0] += 1 }
        return rows
    }

    func toggle(_ key: String, row: RowID) {
        if expanded.contains(key) { expanded.remove(key) } else { expanded.insert(key) }
        changed(row)
    }

    func expand(_ key: String, row: RowID) {
        guard !expanded.contains(key) else { return }
        expanded.insert(key)
        changed(row)
    }

    /// `row`'s own state changed: its revision moves on, and the list measures and draws it again.
    private func changed(_ row: RowID) {
        revisions[row, default: 0] += 1
        changed?(row)
    }

    /// A row's code blocks and diagrams.
    func embeds(_ row: RowID, style: RowStyle) -> MarkdownEmbeds {
        MarkdownEmbeds.blocks(
            theme: style.theme, typography: style.typography, highlighter: highlighter, openInspector: openInspector,
            showingSource: diagramSources[row] ?? []
        ) { [weak self] source, page in
            guard let self else { return }
            var shown = diagramSources[row] ?? []
            switch page {
            case .drawing: shown.remove(source)
            case .source: shown.insert(source)
            }
            diagramSources[row] = shown
            changed(row)
        }
    }

    func loadFullOutput(_ call: ToolItem, row: RowID) {
        actions?.run("Full output didn't load") { [weak self, store, session] in
            let result = try await store.toolOutput(session, callID: call.callID)
            self?.fullOutput[call.callID] = ContentBlock.blocks(of: result["content"] ?? result)
            self?.changed(row)
        }
    }

    /// An edit's diff: fetched when it first shows, and again when its call's status changes (until it finishes, it's
    /// against the file before the change).
    func diff(_ call: ToolItem, row: RowID) -> DiffLoad {
        if let kept = diffs[call.callID], kept.status == call.status { return kept.loaded }
        diffs[call.callID] = (call.status, .loading)
        Task { [weak self, store, session] in
            let loaded: DiffLoad
            do {
                loaded = .rows(CodeRow.diff(try await store.toolDiff(session, callID: call.callID).diff))
            } catch {
                loaded = .failed(String(describing: error))
            }
            guard let self, diffs[call.callID]?.status == call.status else { return }
            diffs[call.callID] = (call.status, loaded)
            changed(row)
        }
        return .loading
    }
}

/// The queue's actions, as `SessionView`'s prompt box keeps them: open a queued message in the box, change one, and a
/// pending message's status and menu.
@MainActor
struct QueueRowActions {
    let open: (QueuedMessage) -> Void
    let change: (QueueChange) -> Void
    let pending: (PendingMessage) -> PendingStatus
}

/// Builds each row's parts (`RowNode`) from its row, as the SwiftUI rows drew them: the same parts, fonts, colors, and
/// room, from the theme's tokens.
@MainActor
struct RowBuilder {
    let style: RowStyle
    let context: RowContext

    func node(_ row: ConversationRow) -> RowNode {
        let id = row.id
        switch row {
        case .entry(let entry, let turnCopy):
            switch entry {
            case .user(let user): return userMessage(user, row: id)
            case .assistant(let message): return agentMessage(message, row: id)
            case .tools(let run): return toolRun(run, row: id)
            case .summary(let summary): return summaryCard(summary, row: id)
            case .notice(let notice): return banner(notice.text, role: Role(notice.level), id: "notice")
            case .run(let run): return runLine(run, copy: turnCopy)
            case .other(let other): return .line("other", [.label(style.sectionLabel(other.role))])
            case .rotation(let rotation): return rotationDivider(rotation)
            case .carryOver(let carried): return carryOver(carried, row: id)
            case .agentMessage(let item):
                return agentMessages(item.messages.map { ($0, nil) }, fallback: item.timestamp, key: "agent")
            }
        case .tail(let tail):
            return self.tail(tail, row: id)
        case .end:
            return .gap(max(style.space.l - style.spacing, 0))
        }
    }

    // MARK: Messages

    private func text(_ document: MarkdownDocument, tone: MarkdownStyle.Tone, row: RowID) -> RowTextSource {
        .markdown(
            MarkdownText(
                document: document, style: tone == .primary ? style.markdown : style.pendingMarkdown,
                embeds: context.embeds(row, style: style)))
    }

    private func time(_ stamp: Int64?) -> LineItem? {
        stamp.map { .label(style.line(MessageTime.header($0, now: .now), font: style.label, color: style.dim)) }
    }

    /// The user's message as a card: You, its time, how it was delivered, its copy at the corner on hover; its text and
    /// images.
    private func userMessage(_ user: UserDisplay, row: RowID) -> RowNode {
        var header: [LineItem] = [.label(style.sectionLabel("You", color: style.accent))]
        if let time = time(user.item.timestamp) { header.append(time) }
        switch user.item.delivery {
        case .steer?: header.append(.badge("Steered", role: .accent))
        case .followUp?: header.append(.badge("Follow-up", role: .info))
        case nil: break
        }
        header.append(.spacer(min: style.space.s))
        let text = user.text
        if !text.isEmpty { header.append(.copy(label: "Copy message", hover: true, text: { text })) }
        let images = user.images.map { ImageSource.session(context.session, $0.id) }
        return userCard(
            header: header, markdown: user.markdown, tone: .primary, refusal: nil, images: images, row: row,
            accent: style.accent, fill: 0.08, menu: nil)
    }

    /// The card a user's message is: sent, or pending (dimmed, its status in the header, its menu).
    private func userCard(
        header: [LineItem], markdown: MarkdownDocument?, tone: MarkdownStyle.Tone, refusal: String?,
        images: [ImageSource], row: RowID, accent: PlatformColor, fill: CGFloat,
        menu: (@MainActor () -> [MenuEntry])?, key: String = "user"
    ) -> RowNode {
        let content = RowNode.column(
            [
                .line("\(key).header", header),
                markdown.map { .text("\(key).text", text($0, tone: tone, row: row)) },
                refusal.map {
                    .text(
                        "\(key).refusal",
                        .plain(
                            PlainText(
                                text: style.line($0, font: style.footnote, color: style.color(.danger)), wraps: true)))
                },
                images.isEmpty ? nil : .images("\(key).images", images),
            ], spacing: 6)
        let look = CardLook(
            fill: accent.withAlphaComponent(fill), border: accent.withAlphaComponent(0.45), marker: accent,
            menu: menu, hover: true)
        return .card(key, look, padding: style.space.m, content)
    }

    /// An agent message: the robot, Agent, its time; its text; its error as a banner.
    private func agentMessage(_ message: AssistantDisplay, row: RowID) -> RowNode {
        var header: [LineItem] = [
            .robot(size: RowLayouts.robotSize(style), color: style.dim), .label(style.sectionLabel("Agent")),
        ]
        if let time = time(message.item.timestamp) { header.append(time) }
        return .inset(
            .column(
                [
                    .line("agent.header", header),
                    message.markdown.map { .text("agent.text", text($0, tone: .primary, row: row)) },
                    message.item.error.map { banner($0, role: .danger, id: "agent.error") },
                ], spacing: 8),
            top: 4, bottom: 4)
    }

    /// A message in the conversation as a row (`PitonBanner` `.row`).
    private func banner(_ message: String, role: Role, id: String) -> RowNode {
        let color = style.color(role)
        let icon = NativeBanner.icon(style)
        var look = CardLook(fill: style.tint(role), border: color.withAlphaComponent(0.25), marker: nil)
        look.squareLeading = true
        return .card(
            id, look, padding: 0,
            .bar(
                "\(id).bar", color: color, inset: 0,
                .inset(
                    .line(
                        "\(id).line",
                        [
                            .symbol(role.symbol, size: icon, color: color),
                            .label(NativeBanner.text(message, style: style), truncates: true, lines: 50),
                        ]), top: style.space.s, leading: style.space.m, bottom: style.space.s,
                    trailing: style.space.m)))
    }

    /// A run's end, led by its turn's copy when it has one.
    private func runLine(_ run: RunItem, copy: TurnCopy?) -> RowNode {
        let color: PlatformColor =
            switch run.outcome {
            case .done: style.dim
            case .aborted: style.color(.warning)
            case .failed: style.color(.danger)
            }
        var items: [LineItem] = []
        if let copy {
            let store = context.store
            let session = context.session
            items.append(
                .copy(label: "Copy response", hover: false) {
                    store.models[session]?.displays.last { $0.id == copy.message }.map { display in
                        switch display {
                        case .assistant(let message): message.item.text
                        case .user, .tool, .summary, .notice, .run, .other, .rotation, .carryOver, .agentMessage: ""
                        }
                    } ?? ""
                })
        }
        items.append(.label(style.line(run.text, font: style.caption, color: color), truncates: true))
        // As far below its message as a paragraph is from the one before, and further from what follows: both from the
        // gap between rows, so the top can be negative, reaching into the gap above (as SwiftUI's padding does).
        return .inset(
            .line("run", items), top: style.space.s + style.lineSpacing - style.spacing,
            bottom: max(style.space.xl - style.spacing, 0))
    }

    // MARK: Tool calls

    private func toolMarker(_ status: ToolStatus) -> PlatformColor {
        switch status {
        case .pending: style.dim
        case .running: style.accent
        case .done: style.color(.success)
        case .error: style.color(.danger)
        case .rejected: style.color(.warning)
        case .aborted: style.dim
        }
    }

    /// A run of tool calls as one block: its header (how many calls, how many failed, the chevron), then where it stands
    /// collapsed, or each call's row expanded, in a box that scrolls past most of the conversation's height.
    private func toolRun(_ run: ToolRun, row: RowID) -> RowNode {
        let key = "run"
        let expanded = context.isExpanded(key)
        let marker: PlatformColor =
            switch run.progress {
            case .running: style.accent
            case .finished: style.dim
            case .stopped: style.color(.warning)
            }
        var header: [LineItem] = [.label(style.sectionLabel("Tool calls")), .badge("\(run.calls.count)", role: .quiet)]
        if run.failed > 0 { header.append(.badge("\(run.failed)", role: .danger)) }
        header.append(.spacer(min: 0))
        header.append(.chevron(.block, expanded: expanded, size: style.typography.points(.label)))
        let toggle: @MainActor () -> Void = { [context] in context.toggle(key, row: row) }
        let body: RowNode
        if expanded {
            body = .scroll(
                "calls", max: context.visibleRoom(0.6, row: row),
                .stack(run.calls.map { callRow($0, row: row) }, spacing: style.space.xs))
        } else {
            body = .line("status", statusLine(run), tap: { [context] in context.expand(key, row: row) })
        }
        let look = CardLook(
            fill: style.raised, border: marker.withAlphaComponent(0.4), marker: marker, light: run.running)
        return .card(
            "tools", look, padding: style.space.m,
            .stack([.line("tools.header", header, tap: toggle), body], spacing: style.space.s))
    }

    /// The collapsed block's second line: the call running with its time, or how it ended.
    private func statusLine(_ run: ToolRun) -> [LineItem] {
        switch run.progress {
        case .running(let started):
            var items = toolLine(run.current)
            items.append(.spacer(min: style.space.s))
            if let started { items.append(.elapsed(since: started, font: style.caption, color: style.dim)) }
            return items
        case .finished(let summary):
            return ended(summary.text, color: style.dim, duration: summary.duration)
        case .stopped(let summary):
            return ended(
                (["Stopped"] + summary.clauses).joined(separator: " · "), color: style.color(.warning),
                duration: summary.duration)
        }
    }

    private func ended(_ text: String, color: PlatformColor, duration: Int64?) -> [LineItem] {
        var items: [LineItem] = [
            .label(style.line(text, font: style.footnote, color: color), truncates: true, lines: 2),
            .spacer(min: style.space.s),
        ]
        if let duration {
            items.append(
                .label(style.line(Durations.precise(milliseconds: duration), font: style.caption, color: style.dim)))
        }
        return items
    }

    /// A call's tool and what it works on, cut in the middle.
    private func toolLine(_ call: ToolDisplay) -> [LineItem] {
        var items: [LineItem] = [.label(style.line(call.item.name, font: style.data, color: style.text))]
        if let payload = call.item.kind.headline {
            items.append(
                .label(style.line(payload, font: style.data, color: style.secondary), truncates: true, middle: true))
        }
        return items
    }

    /// One call in an expanded block: its dot, tool, what it works on, its result and time; open, its full view.
    private func callRow(_ call: ToolDisplay, row: RowID) -> RowNode {
        let key = "call.\(call.id)"
        let open = context.isExpanded(key)
        let item = call.item
        var line: [LineItem] = [.dot(toolMarker(item.status), side: style.space.xs * 1.5)]
        line += toolLine(call)
        line.append(.spacer(min: style.space.s))
        switch item.status {
        case .pending, .running:
            if let started = item.startedAt {
                line.append(.elapsed(since: started, font: style.caption, color: style.dim))
            }
        case .done, .error, .rejected, .aborted:
            let time = item.durationMS.map { Durations.precise(milliseconds: $0) }
            let words = [item.summary, time].compactMap { $0 }.joined(separator: " \u{b7} ")
            if !words.isEmpty {
                let color = item.status == .error ? style.color(.danger) : style.dim
                line.append(.label(style.line(words, font: style.caption, color: color)))
            }
        }
        let header = RowNode.line(key, line, tap: { [context] in context.toggle(key, row: row) })
        guard open else { return header }
        return .stack([header, callView(call, row: row)], spacing: style.space.xs)
    }

    /// A call's full view, by the view it declared, else by its kind.
    private func callView(_ call: ToolDisplay, row: RowID) -> RowNode {
        if let view = call.item.view {
            switch view {
            case .review(let findings, let signoff):
                return review(call: call, findings: findings, signoff: signoff, row: row)
            }
        }
        switch call.item.kind {
        case .read(let path, _): return readBlock(call, path: path)
        case .bash(let command): return toolBlock(call, input: command, nested: [], limits: (1, 1), row: row)
        case .other(let input): return toolBlock(call, input: input ?? "", nested: [], limits: (1, 1), row: row)
        case .edit(let path), .write(let path): return fileChange(call, path: path, row: row)
        case .codemode(let code, let calls):
            return toolBlock(call, input: code, nested: calls, limits: (10, 5), row: row)
        }
    }

    private func callCard(_ id: String, status: ToolStatus, _ content: RowNode) -> RowNode {
        let color = toolMarker(status)
        return .card(
            id, CardLook(fill: style.raised, border: color.withAlphaComponent(0.4), marker: color),
            padding: style.space.m, content)
    }

    /// A call's status as its card's label says it, with a spinner while it runs.
    private func statusLabel(_ status: ToolStatus) -> [LineItem] {
        var items: [LineItem] = [.label(style.sectionLabel(status.label, color: toolMarker(status)))]
        if case .running = status { items.append(.spinner(side: style.typography.points(.label))) }
        return items
    }

    private func outputText(_ text: String, color: PlatformColor? = nil, lines: Int = 0) -> RowTextSource {
        var shown = text
        if lines > 0 {
            shown = text.split(separator: "\n", omittingEmptySubsequences: false).prefix(lines).joined(separator: "\n")
        }
        return .plain(
            PlainText(text: style.line(shown, font: style.output, color: color ?? style.secondary), wraps: true))
    }

    private func readBlock(_ call: ToolDisplay, path: String) -> RowNode {
        let id = "read.\(call.id)"
        var parts: [RowNode] = [
            .text(
                "\(id).path",
                .plain(PlainText(text: style.line(path, font: style.caption, color: style.secondary), wraps: true)))
        ]
        if call.item.status != .done, let preview = call.preview, !preview.isEmpty {
            parts.append(.text("\(id).preview", outputText(preview, lines: 4)))
        }
        return callCard(id, status: call.item.status, .stack(parts, spacing: style.space.xs))
    }

    /// A call's input and output, collapsed to its first input lines and last output lines when longer, expandable;
    /// a script's calls between them; its full output's images and a button to load it when truncated.
    private func toolBlock(
        _ call: ToolDisplay, input: String, nested: [NestedCall], limits: (input: Int, output: Int), row: RowID
    ) -> RowNode {
        let id = "block.\(call.id)"
        let expanded = context.isExpanded(id)
        let tool = call.item
        let full = context.fullOutput[tool.callID]
        let inputLines = lines(input)
        let outputLines = lines(full?.text() ?? call.preview ?? "")
        let long = inputLines.count > limits.input || outputLines.count > limits.output
        var header = statusLabel(tool.status)
        header.append(.label(style.line(tool.name, font: style.dataCallout, color: style.text)))
        header.append(.spacer(min: 0))
        if long { header.append(.chevron(.block, expanded: expanded, size: style.typography.points(.callout) * 2 / 3)) }
        let context = context
        let toggle: (@MainActor @Sendable () -> Void)? =
            long ? { @MainActor @Sendable in context.toggle(id, row: row) } : nil
        var parts: [RowNode] = [.line("\(id).header", header, tap: toggle)]
        if !inputLines.isEmpty {
            parts.append(
                section(
                    "\(id).input", expanded ? inputLines : Array(inputLines.prefix(limits.input)),
                    more: expanded ? 0 : inputLines.count - limits.input, moreFirst: false))
        }
        if !nested.isEmpty { parts.append(nestedCalls(nested, id: id, row: row)) }
        if !outputLines.isEmpty {
            parts.append(
                section(
                    "\(id).output", expanded ? outputLines : Array(outputLines.suffix(limits.output)),
                    more: expanded ? 0 : outputLines.count - limits.output, moreFirst: true))
        }
        if expanded {
            if let refs = full?.images, !refs.isEmpty {
                let session = context.session
                let sources: [ImageSource] = refs.map { ImageSource.session(session, $0.id) }
                parts.append(.images("\(id).images", sources))
            }
            if tool.truncated && full == nil {
                let load: @MainActor () -> Void = { context.loadFullOutput(tool, row: row) }
                parts.append(.button("\(id).full", title: "Show full output", role: .accent, action: load))
            }
        }
        return callCard(id, status: tool.status, .stack(parts, spacing: 8))
    }

    /// Lines in the code voice on the base surface, scrolling sideways, with a note of the lines left out.
    private func section(_ id: String, _ shown: [Substring], more: Int, moreFirst: Bool) -> RowNode {
        let note: (String) -> RowNode = { text in
            let font = PlatformFont.italic(style.caption)
            return .line("\(id).more", [.label(style.line(text, font: font, color: style.dim))])
        }
        let code = CodeText(
            rows: shown.map { .line(CodeLine(runs: [CodeRun(text: String($0))], number: nil, change: .none)) },
            style: CodeStyle.cached(theme: style.theme, typography: style.typography, size: .conversationCode(.output)),
            inset: 0, minWidth: 0, trailing: 0)
        return .box(
            id, padding: 10,
            .column(
                [
                    more > 0 && moreFirst ? note("…\(more) more \(more == 1 ? "line" : "lines")") : nil,
                    .text("\(id).code", .code(code)),
                    more > 0 && !moreFirst ? note("+\(more) \(more == 1 ? "line" : "lines")") : nil,
                ], spacing: 2))
    }

    private func lines(_ text: String) -> [Substring] {
        text.isEmpty ? [] : text.split(separator: "\n", omittingEmptySubsequences: false)
    }

    /// The calls a script made: each one's mark, name, arguments, time, its error, and the view its result declared.
    private func nestedCalls(_ calls: [NestedCall], id: String, row: RowID) -> RowNode {
        .inset(
            .stack(
                calls.enumerated().map { index, call in
                    let key = "\(id).nested.\(index)"
                    let (symbol, color): (String, PlatformColor) =
                        switch call.status {
                        case .running: ("circle.dotted", style.accent)
                        case .done: ("checkmark", style.color(.success))
                        case .error: ("xmark", style.color(.danger))
                        case .cancelled: ("minus", style.dim)
                        case .rejected: ("hand.raised", style.color(.warning))
                        case .aborted: ("stop", style.dim)
                        }
                    var line: [LineItem] = [
                        .symbol(symbol, size: style.typography.points(.caption) * 0.75, color: color),
                        .label(style.line(call.name, font: style.caption, color: style.text)),
                        .label(style.line(call.args, font: style.caption, color: style.secondary), truncates: true),
                        .spacer(min: 0),
                    ]
                    if let ms = call.durationMS {
                        let time = ms < 1000 ? "\(ms) ms" : String(format: "%.1f s", Double(ms) / 1000)
                        line.append(.label(style.line(time, font: style.caption, color: style.dim)))
                    }
                    return RowNode.column(
                        [
                            .line(key, line),
                            call.error.map {
                                .inset(
                                    .text("\(key).error", outputText($0, color: style.color(.danger), lines: 3)),
                                    leading: style.space.m)
                            },
                            call.view.map { view in
                                switch view {
                                case .review(let findings, let signoff):
                                    .inset(
                                        reviewReport(
                                            findings: findings, signoff: signoff, name: nil, key: "\(key).review",
                                            row: row),
                                        top: 4, leading: style.space.m, bottom: 4)
                                }
                            },
                        ], spacing: 2)
                },
                spacing: 4),
            leading: 4, trailing: 4)
    }

    /// An `edit` or `write`: its path, and its diff from the core, its first rows until expanded.
    private func fileChange(_ call: ToolDisplay, path: String, row: RowID) -> RowNode {
        let id = "file.\(call.id)"
        let tool = call.item
        var header = statusLabel(tool.status)
        header.append(.label(style.line(tool.name, font: style.dataCallout, color: style.text)))
        let note: (String) -> RowNode = { text in
            .inset(
                .line("\(id).note", [.label(style.line(text, font: style.data, color: style.dim), truncates: true)]),
                top: 8, leading: 8, bottom: 8, trailing: 8)
        }
        let diff: RowNode
        switch context.diff(tool, row: row) {
        case .loading:
            diff = .inset(
                .line(
                    "\(id).loading",
                    [
                        .spinner(side: style.typography.points(.label)),
                        .label(style.line("Loading diff…", font: style.data, color: style.dim)),
                    ]),
                top: 8, leading: style.space.s, bottom: 8)
        case .rows(let rows):
            let expanded = context.isExpanded(id)
            let shown = expanded ? rows : Array(rows.prefix(20))
            let code = CodeText(
                rows: shown,
                style: CodeStyle.cached(
                    theme: style.theme, typography: style.typography, size: .conversationCode(.text)),
                inset: style.space.s, minWidth: 0, trailing: style.space.s, vertical: style.space.xs)
            diff = .column(
                [
                    .text("\(id).diff", .code(code)),
                    rows.count > 20
                        ? .inset(
                            .button(
                                "\(id).more", title: expanded ? "Show less" : "Show all \(rows.count) lines",
                                role: .quiet
                            ) {
                                [context] in context.toggle(id, row: row)
                            }, top: style.space.s, leading: style.space.s, bottom: style.space.s) : nil,
                ], spacing: 0)
        case .failed(let error):
            diff = note("Couldn't load the diff: \(error)")
        }
        var parts: [RowNode] = [
            .line("\(id).header", header),
            .text(
                "\(id).path",
                .plain(PlainText(text: style.line(path, font: style.caption, color: style.secondary), wraps: true))),
            .box("\(id).box", padding: 0, diff),
        ]
        if let preview = call.preview, !preview.isEmpty, tool.status != .done {
            parts.append(.text("\(id).preview", outputText(preview, lines: 4)))
        }
        return callCard(id, status: tool.status, .stack(parts, spacing: 8))
    }

    /// A review's report as a call's card.
    private func review(call: ToolDisplay, findings: [ReviewFinding], signoff: ReviewSignoff, row: RowID) -> RowNode {
        let id = "review.\(call.id)"
        let role: Role = signoff == .approved ? .success : .danger
        let color = style.color(role)
        return .card(
            id, CardLook(fill: style.raised, border: color.withAlphaComponent(0.4), marker: color),
            padding: style.space.m,
            .stack(
                [
                    .line("\(id).status", statusLabel(call.item.status)),
                    reviewReport(findings: findings, signoff: signoff, name: call.item.name, key: id, row: row),
                ], spacing: style.space.s))
    }

    private func reviewReport(
        findings: [ReviewFinding], signoff: ReviewSignoff, name: String?, key: String, row: RowID
    ) -> RowNode {
        let blocking = findings.count { $0.severity == .blocking }
        let notes = findings.count - blocking
        var counts: [String] = []
        if blocking > 0 { counts.append("\(blocking) blocking") }
        if notes > 0 { counts.append("\(notes) \(notes == 1 ? "note" : "notes")") }
        var summary: [LineItem] = []
        if let name { summary.append(.label(style.line(name, font: style.dataCallout, color: style.text))) }
        summary.append(
            .badge(signoff == .approved ? "Approved" : "Blocked", role: signoff == .approved ? .success : .danger))
        summary.append(
            .label(
                style.line(
                    counts.isEmpty ? "no findings" : counts.joined(separator: " · "), font: style.caption,
                    color: style.secondary)))
        var parts: [RowNode] = [.line("\(key).summary", summary)]
        if findings.isEmpty {
            parts.append(
                .line("\(key).none", [.label(style.line("No findings.", font: style.callout, color: style.secondary))]))
        }
        for finding in findings {
            let findingKey = "\(key).finding.\(finding.id)"
            let open = context.isExpanded(findingKey)
            let header = RowNode.line(
                findingKey,
                [
                    .badge(
                        finding.severity == .blocking ? "Blocking" : "Note",
                        role: finding.severity == .blocking ? .danger : .quiet),
                    .label(style.line(finding.id, font: style.caption, color: style.dim)),
                    .label(
                        style.line(finding.title, font: style.callout, color: style.text), truncates: true, lines: 3),
                    .spacer(min: 0),
                    .chevron(.block, expanded: open, size: style.typography.points(.callout) * 2 / 3),
                ], tap: { [context] in context.toggle(findingKey, row: row) })
            guard open else {
                parts.append(header)
                continue
            }
            var fields: [(String, String)] = [
                ("Problem", finding.problem), ("Use case", finding.useCase), ("Impact", finding.impact),
                ("Resolution", finding.resolution),
            ]
            if let decision = finding.userDecision { fields.append(("Your decision", decision)) }
            parts.append(
                .stack(
                    [
                        header,
                        .inset(
                            .stack(
                                fields.map { label, text in
                                    .stack(
                                        [
                                            .line("\(findingKey).\(label)", [.label(style.sectionLabel(label))]),
                                            .text(
                                                "\(findingKey).\(label).text",
                                                .plain(
                                                    PlainText(
                                                        text: style.line(
                                                            text, font: style.callout, color: style.secondary),
                                                        wraps: true))),
                                        ], spacing: 2)
                                }, spacing: 4), leading: style.space.m),
                    ], spacing: 6))
        }
        return .stack(parts, spacing: style.space.s)
    }

    // MARK: Other entries

    /// A summary: a fold with its title and tokens; open, its text.
    private func summaryCard(_ summary: SummaryItem, row: RowID) -> RowNode {
        let key = "summary"
        let open = context.isExpanded(key)
        let title: String =
            switch summary.kind {
            case .compaction: "Compacted"
            case .branch: "Branch summary"
            }
        var header: [LineItem] = [
            .chevron(.disclosure, expanded: open, size: style.typography.points(.label) * 0.9),
            .label(style.sectionLabel(title)),
        ]
        if case .compaction(let tokens?) = summary.kind {
            let text: String =
                switch tokens.after {
                case let after?: "\(TokenCount.text(tokens.before)) → \(TokenCount.text(after)) tokens"
                case nil: "from \(TokenCount.text(tokens.before)) tokens"
                }
            header.append(.label(style.line(text, font: style.label, color: style.dim)))
        }
        let fold = RowNode.line("summary.header", header, tap: { [context] in context.toggle(key, row: row) })
        let body: RowNode? =
            open
            ? .text(
                "summary.text",
                .plain(
                    PlainText(text: style.line(summary.text, font: style.callout, color: style.secondary), wraps: true))
            )
            : nil
        return .card(
            "summary", CardLook(fill: style.raised.withAlphaComponent(0.6), border: nil), padding: style.space.m,
            .column([fold, body], spacing: 8))
    }

    /// Where a chat went on in a new session: the day and time between hairlines, why in a word, a sentence on hover.
    private func rotationDivider(_ rotation: RotationItem) -> RowNode {
        let started = Date(timeIntervalSince1970: TimeInterval(rotation.startedAt) / 1000)
        var items: [LineItem] = [.label(style.sectionLabel(RotationDivider.when(started), color: style.secondary))]
        let why: String? =
            switch rotation.reason {
            case .clear?: "cleared"
            case .tokenBudget?: "long conversation"
            case .idleGap?: "after a pause"
            case .pi?: "new conversation"
            case nil: nil
            }
        if let why {
            let color = rotation.reason == .clear ? style.accent : style.dim
            items.append(.label(style.line(why, font: style.caption, color: color)))
        }
        return .inset(
            .rule("rotation", color: style.hairline, center: items, tooltip: RotationDivider.sentence(rotation)),
            top: style.space.m, bottom: style.space.m)
    }

    /// What a chat's new session carried over: a fold; open, each exchange with a hairline at its side.
    private func carryOver(_ carried: CarryOverItem, row: RowID) -> RowNode {
        let key = "carried"
        let open = context.isExpanded(key)
        let fold = RowNode.line(
            "carried.header",
            [
                .chevron(.disclosure, expanded: open, size: style.typography.points(.label) * 0.9),
                .label(style.sectionLabel(CarryOverView.title(carried))),
            ], tap: { [context] in context.toggle(key, row: row) })
        var parts: [RowNode] = [fold]
        if open {
            for (index, exchange) in carried.exchanges.enumerated() {
                let line: (String, String) -> RowNode = { who, text in
                    .stack(
                        [
                            .line("carried.\(index).\(who)", [.label(style.sectionLabel(who))]),
                            .text(
                                "carried.\(index).\(who).text",
                                .plain(
                                    PlainText(
                                        text: style.line(text, font: style.callout, color: style.secondary), wraps: true
                                    ))),
                        ], spacing: 2)
                }
                parts.append(
                    .bar(
                        "carried.\(index)", color: style.hairline, inset: style.space.s,
                        .column(
                            [
                                exchange.user.isEmpty ? nil : line("You", exchange.user),
                                exchange.assistant.isEmpty ? nil : line("Agent", exchange.assistant),
                            ], spacing: style.space.xs)))
            }
        }
        return .card(
            "carried", CardLook(fill: style.raised.withAlphaComponent(0.6), border: nil), padding: style.space.m,
            .stack(parts, spacing: style.space.s))
    }

    /// Messages from other agents: each a card with its sender (a link to its chat or session), kind, state, and time.
    private func agentMessages(_ messages: [(AgentMessage, WaitingMessageState?)], fallback: Int64?, key: String)
        -> RowNode
    {
        .stack(
            messages.map { message, state in
                let id = "\(key).\(message.id)"
                let symbol: String =
                    switch message.kind {
                    case .message, .question, .reply: "bubble.left.and.text.bubble.right"
                    case .notice: "bell"
                    }
                let kind: String =
                    switch message.kind {
                    case .message: "message"
                    case .question: "question"
                    case .reply: "answer"
                    case .notice: "notice"
                    }
                let role: Role =
                    switch message.kind {
                    case .question: .accent
                    case .message, .reply, .notice: .quiet
                    }
                var line: [LineItem] = [.symbol(symbol, size: style.typography.points(.label), color: style.dim)]
                let actions = context.actions
                if let chat = message.from.chat {
                    line.append(
                        .link(
                            style.sectionLabel(message.from.name, color: style.accent),
                            tooltip: "Open \(message.from.name)"
                        ) {
                            actions?.select(chat: chat)
                        })
                } else if let session = message.from.session {
                    line.append(
                        .link(
                            style.sectionLabel(message.from.name, color: style.accent),
                            tooltip: "Open \(message.from.name)"
                        ) {
                            actions?.select(session)
                        })
                } else {
                    line.append(.label(style.sectionLabel(message.from.name)))
                }
                line.append(.badge(kind, role: role))
                switch state {
                case .held?: line.append(.badge("waits for you", role: .warning))
                case .waiting?, .sending?: line.append(.badge("arriving", role: .quiet))
                case nil: break
                }
                line.append(.spacer(min: style.space.s))
                if let ms = message.sentAt.map(Int64.init) ?? fallback {
                    let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
                    let time =
                        Calendar.current.isDateInToday(date)
                        ? date.formatted(date: .omitted, time: .shortened)
                        : date.formatted(.dateTime.month(.abbreviated).day().hour().minute())
                    line.append(.label(style.line(time, font: style.caption, color: style.dim)))
                }
                return RowNode.card(
                    id, CardLook(fill: style.raised.withAlphaComponent(0.6), border: nil), padding: style.space.m,
                    .stack(
                        [
                            .line("\(id).header", line),
                            .text(
                                "\(id).text",
                                .plain(
                                    PlainText(
                                        text: style.line(message.text, font: style.callout, color: style.secondary),
                                        wraps: true))),
                        ], spacing: style.space.xs))
            }, spacing: style.space.s)
    }

    // MARK: What follows the entries

    private func tail(_ tail: TailContent, row: RowID) -> RowNode {
        var parts: [RowNode] = []
        // What the user sent that lands in the conversation (the agent was idle): the card it lands as, pending.
        for pending in tail.pending where pending.message.place == .conversation {
            parts.append(pendingUser(pending, row: row))
        }
        let queued = tail.pending.filter { $0.message.place == .queue }
        if !tail.queue.isEmpty || !queued.isEmpty {
            parts.append(queue(tail.queue, markdown: tail.queueMarkdown, pending: queued, row: row))
        }
        if !tail.waiting.isEmpty {
            parts.append(agentMessages(tail.waiting.map { ($0.message, $0.state) }, fallback: nil, key: "waiting"))
        }
        if let compaction = tail.compaction {
            let reason: String =
                switch compaction.reason {
                case .manual: "manual"
                case .threshold: "context near its limit"
                case .overflow: "context overflow"
                }
            parts.append(
                .line(
                    "compaction",
                    [
                        .spinner(side: style.typography.points(.label)),
                        .label(style.line("Compacting…", font: style.caption, color: style.secondary)),
                        .label(style.line(reason, font: style.caption, color: style.dim), truncates: true),
                    ]))
        } else if let run = tail.run {
            var items: [LineItem] = [
                .spinner(side: style.typography.points(.label)),
                .label(style.line("\(run.verb)…", font: style.caption, color: style.secondary), truncates: true),
            ]
            if case .thinking? = run.doing {
                items.append(.label(style.line("· thinking", font: style.caption, color: style.dim)))
            }
            parts.append(.line("run", items))
        }
        return .stack(parts, spacing: style.spacing)
    }

    /// A pending message's menu entries, each closing the window's menu as it runs. Worked out as the menu opens, not as
    /// the row was made: Edit is offered only while the prompt box holds nothing it would replace, which the box decides
    /// now.
    private func pendingMenu(_ pending: PendingMessage) -> @MainActor () -> [MenuEntry] {
        let context = context
        return {
            guard let actions = context.actions, let status = context.queue?.pending(pending) else { return [] }
            return status.closing(actions)
        }
    }

    private func pendingUser(_ pending: PendingMessage, row: RowID) -> RowNode {
        let status = context.queue?.pending(pending)
        var header: [LineItem] = [.label(style.sectionLabel("You", color: style.dim))]
        if let time = time(pending.message.at) { header.append(time) }
        if let status { header += pendingLabel(status) }
        header.append(.spacer(min: style.space.s))
        var menu: (@MainActor () -> [MenuEntry])?
        if let status, status.hasMenu {
            let entries = pendingMenu(pending)
            header.append(.menu(help: status.help, entries: entries))
            menu = entries
        }
        return userCard(
            header: header, markdown: pending.markdown, tone: .pending, refusal: status?.refusal,
            images: pending.imageSources, row: row, accent: style.dim, fill: 0.03, menu: menu,
            key: "pending.\(pending.id)")
    }

    private func pendingLabel(_ status: PendingStatus) -> [LineItem] {
        switch status.shown {
        case .sending: [.spinner(side: style.typography.points(.label))]
        case .notSent: [.label(style.line("Not sent", font: style.label, color: style.dim))]
        case .refused: [.label(style.line("Refused", font: style.label, color: style.color(.danger)))]
        }
    }

    /// The queue: "Queued · N" (or "Paused") and a rule, then each message's card, then those on their way into it.
    private func queue(
        _ messages: [QueuedMessage], markdown: [QueuedMessageID: MarkdownDocument], pending: [PendingMessage],
        row: RowID
    ) -> RowNode {
        let paused = messages.contains { $0.state == .paused }
        let color = paused ? style.theme.platformColor("queued.paused.color") : style.dim
        var parts: [RowNode] = [
            .line(
                "queue.divider",
                [
                    .label(
                        style.sectionLabel(
                            "\(paused ? "Paused" : "Queued") · \(messages.count + pending.count)", color: color)),
                    .hairline(style.hairline),
                ])
        ]
        for message in messages {
            parts.append(queuedCard(message, markdown: markdown[message.id], row: row))
        }
        for pending in pending {
            let status = context.queue?.pending(pending)
            var header: [LineItem] = [lane(pending.lane)]
            if let status { header += pendingLabel(status) }
            header.append(.spacer(min: style.space.s))
            var menu: (@MainActor () -> [MenuEntry])?
            if let status, status.hasMenu {
                let entries = pendingMenu(pending)
                header.append(.menu(help: status.help, entries: entries))
                menu = entries
            }
            parts.append(
                queuedShape(
                    "queued.pending.\(pending.id)", header: header, markdown: pending.markdown,
                    refusal: status?.refusal,
                    images: pending.imageSources, row: row, menu: menu, opacity: 1))
        }
        return .stack(parts, spacing: style.spacing)
    }

    private func lane(_ lane: Delivery) -> LineItem {
        switch lane {
        case .steer: .badge("Steer", role: .accent)
        case .followUp: .badge("Follow-up", role: .info)
        }
    }

    private func queuedCard(_ message: QueuedMessage, markdown: MarkdownDocument?, row: RowID) -> RowNode {
        let status: String =
            switch message.state {
            case .waiting, .editing: message.lane == .steer ? "next turn" : "after this run"
            case .paused: "paused"
            case .sending: "sending"
            }
        var header: [LineItem] = [lane(message.lane), .label(style.line(status, font: style.label, color: style.dim))]
        header.append(.spacer(min: style.space.s))
        let entries: @MainActor () -> [MenuEntry] = { [context] in Self.queueEntries(message, context: context) }
        switch message.state {
        case .editing:
            header.append(
                .marked(
                    "bubble.and.pencil", size: style.glyphSymbol, color: style.dim,
                    tooltip: "Being edited in the prompt box"))
        case .waiting, .paused:
            header.append(.menu(help: "Actions", entries: entries))
        case .sending:
            break
        }
        return queuedShape(
            "queued.\(message.id)", header: header, markdown: markdown, refusal: nil,
            images: message.images.map { .session(context.session, $0.image) }, row: row,
            menu: message.changeable ? entries : nil, opacity: message.state == .sending ? 0.6 : 1)
    }

    /// A queued message's menu, each entry closing the window's menu as it runs.
    private static func queueEntries(_ message: QueuedMessage, context: RowContext) -> [MenuEntry] {
        guard let queue = context.queue, let actions = context.actions else { return [] }
        let other = message.lane == .steer ? "Switch to Follow-up" : "Switch to Steer"
        var entries = [MenuEntry(id: "edit", title: "Edit", systemImage: "pencil") { queue.open(message) }]
        if message.sendable {
            entries.append(
                MenuEntry(id: "send", title: "Send Now", systemImage: "arrow.up") { queue.change(.sendNow(message.id)) }
            )
        }
        entries.append(
            MenuEntry(id: "switch", title: other, systemImage: "arrow.left.arrow.right") {
                queue.change(.switchLane(message.id))
            })
        entries.append(
            MenuEntry(id: "remove", title: "Remove", systemImage: "trash", role: .danger) {
                queue.change(.remove(message.id))
            })
        return entries.map { entry in
            MenuEntry(id: entry.id, title: entry.title, systemImage: entry.systemImage, role: entry.role) {
                actions.menu = nil
                entry.run()
            }
        }
    }

    /// A message waiting for the agent: its lane and status, its menu, its text dimmed, its images, in a dashed outline.
    private func queuedShape(
        _ id: String, header: [LineItem], markdown: MarkdownDocument?, refusal: String?, images: [ImageSource],
        row: RowID, menu: (@MainActor () -> [MenuEntry])?, opacity: CGFloat
    ) -> RowNode {
        .card(
            id,
            CardLook(
                fill: nil, border: style.theme.platformColor("queued.border.color"), dashed: true, menu: menu,
                opacity: opacity),
            padding: style.space.m,
            .column(
                [
                    .line("\(id).header", header),
                    markdown.map { .text("\(id).text", text($0, tone: .pending, row: row)) },
                    refusal.map {
                        .text(
                            "\(id).refusal",
                            .plain(
                                PlainText(
                                    text: style.line($0, font: style.footnote, color: style.color(.danger)), wraps: true
                                )))
                    },
                    images.isEmpty ? nil : .images("\(id).images", images),
                ], spacing: 6))
    }
}

extension ToolRun {
    /// Whether a call in it is running: its card's light sweeps.
    var running: Bool {
        switch progress {
        case .running: true
        case .finished, .stopped: false
        }
    }
}

extension PlatformFont {
    /// The same font, italic.
    static func italic(_ font: PlatformFont) -> PlatformFont {
        #if os(macOS)
            NSFontManager.shared.convert(font, toHaveTrait: .italicFontMask)
        #else
            font.fontDescriptor.withSymbolicTraits(.traitItalic).map { UIFont(descriptor: $0, size: font.pointSize) }
                ?? font
        #endif
    }
}
