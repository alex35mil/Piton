import Foundation
import PitonKit

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

extension ToolKind {
    /// What a call's line says after its name: a path, a command, an input, or a script's newest call.
    var headline: String? {
        switch self {
        case .read(let path, _), .edit(let path), .write(let path): path
        case .bash(let command): Self.firstLine(command)
        case .other(let input): input.map(Self.firstLine)
        case .codemode(_, let calls): calls.last.map { "\($0.name) \($0.args)" }
        }
    }

    private static func firstLine(_ text: String) -> String {
        text.split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? ""
    }
}

extension ToolStatus {
    /// What a tool call's card says of it.
    var label: String {
        switch self {
        case .pending: "Tool call · pending"
        case .running: "Tool call · running"
        case .done: "Tool result"
        case .error: "Tool error"
        case .rejected: "Rejected"
        case .aborted: "Aborted"
        }
    }
}

/// Tool calls as rows: a run of calls, each call's row and block, nested script calls, file changes, reviews.
extension RowBuilder {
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
    func toolRun(_ run: ToolRun, row: RowID) -> RowNode {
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
        let (padding, spacing) = (style.space.m, style.space.s)
        let body: RowNode
        if expanded {
            body = .scroll(
                "calls", max: context.visibleRoom(0.6, row: row),
                callRows(run.calls, row: row))
        } else {
            // With the header's, the whole collapsed block opens it.
            body = .line(
                "status", statusLine(run),
                tap: LineTap(leading: padding, bottom: padding, trailing: padding) { [context] in
                    context.expand(key, row: row)
                })
        }
        let look = CardLook(
            fill: style.raised, marker: marker, light: run.running)
        let toggle = LineTap.header(padding: padding, below: spacing) { [context] in context.toggle(key, row: row) }
        let block = RowNode.card(
            "tools", look, padding: padding,
            .stack([.line("tools.header", header, tap: toggle), body], spacing: spacing))
        let shown = run.previews
        // Under the block, so they're there while it's collapsed.
        return shown.isEmpty ? block : .stack([block] + shown.map(mockup), spacing: style.space.s)
    }

    /// A mockup the agent showed: a click opens the Review Panel on that revision.
    private func mockup(_ shown: ShownPreview) -> RowNode {
        let id = "mockup.\(shown.preview)"
        let padding = style.space.m
        let open: @MainActor () -> Void = { [context] in
            context.actions?.openReviewPanel(.revision(shown.ref), of: context.session)
        }
        var facts = [shown.revision > 1 ? "Revision \(shown.revision)" : nil].compactMap(\.self)
        if shown.variants.count > 1 { facts.append(shown.variants.joined(separator: ", ")) }
        let header: [LineItem] = [
            .symbol("text.and.command.interface.window", size: style.typography.points(.label), color: style.accent),
            .label(style.sectionLabel("Mockup", color: style.accent)), .spacer(min: 0),
            .chevron(.block, expanded: false, size: style.typography.points(.label)),
        ]
        let reach = LineTap.header(padding: padding, below: style.space.xs, action: open)
        let title = RowNode.line(
            "\(id).title",
            [.label(style.line(shown.title, font: style.callout, color: style.text), truncates: true)],
            tap: LineTap(leading: padding, bottom: facts.isEmpty ? padding : 0, trailing: padding, action: open))
        let about =
            facts.isEmpty
            ? nil
            : RowNode.line(
                "\(id).about",
                [
                    .label(
                        style.line(facts.joined(separator: " \u{b7} "), font: style.caption, color: style.secondary),
                        truncates: true)
                ],
                tap: LineTap(leading: padding, bottom: padding, trailing: padding, action: open))
        return .card(
            id, CardLook(fill: style.raised, marker: style.accent), padding: padding,
            .column(
                [.line("\(id).header", header, tap: reach, tooltip: "Open in Review Panel"), title, about],
                spacing: style.space.xs))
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

    /// An expanded block's calls: closed ones close together, and a hairline between two when either is open.
    private func callRows(_ calls: [ToolDisplay], row: RowID) -> RowNode {
        var parts: [RowNode] = []
        var previousOpen: Bool?
        for call in calls {
            let open = context.isExpanded(Self.callKey(call))
            if let previousOpen {
                if open || previousOpen {
                    // The same room on both sides: an open call's card ends with its own padding.
                    parts.append(
                        .inset(
                            .rule("divider.\(call.id)", color: style.hairline, center: nil, tooltip: nil),
                            top: previousOpen ? 0 : style.space.m, bottom: style.space.m))
                } else {
                    parts.append(.gap(style.space.xs))
                }
            }
            parts.append(callRow(call, row: row))
            previousOpen = open
        }
        return .stack(parts, spacing: 0)
    }

    /// The fold of one call in an expanded block.
    private static func callKey(_ call: ToolDisplay) -> String { "call.\(call.id)" }

    /// One call in an expanded block: its dot, tool, what it works on, its result and time; open, its full view.
    private func callRow(_ call: ToolDisplay, row: RowID) -> RowNode {
        let key = Self.callKey(call)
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
        let header = RowNode.line(key, line, tap: LineTap { [context] in context.toggle(key, row: row) })
        guard open else { return header }
        return .stack([header, callView(call, row: row)], spacing: style.space.xs)
    }

    /// A call's full view, by the view it declared, else by its kind.
    private func callView(_ call: ToolDisplay, row: RowID) -> RowNode {
        if let view = call.item.view {
            switch view {
            case .review(let findings, let signoff):
                return review(call: call, findings: findings, signoff: signoff, row: row)
            // Its card is under the block.
            case .preview: break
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
            id, CardLook(fill: style.raised, marker: color),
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
        let output = NSMutableAttributedString(
            attributedString: style.line(shown, font: style.output, color: color ?? style.secondary))
        output.addAttribute(.pitonCode, value: "", range: NSRange(location: 0, length: output.length))
        return .plain(PlainText(text: output, wraps: true))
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
        let spacing: CGFloat = 8
        // A long block always has a section under its header.
        let toggle: LineTap? =
            long ? .header(padding: style.space.m, below: spacing) { context.toggle(id, row: row) } : nil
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
        return callCard(id, status: tool.status, .stack(parts, spacing: spacing))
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
                            call.view.flatMap { view in
                                switch view {
                                case .review(let findings, let signoff):
                                    .inset(
                                        reviewReport(
                                            findings: findings, signoff: signoff, name: nil, key: "\(key).review",
                                            row: row),
                                        top: 4, leading: style.space.m, bottom: 4)
                                case .preview: nil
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
            id, CardLook(fill: style.raised, marker: color),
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
                ], tap: LineTap { [context] in context.toggle(findingKey, row: row) })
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
}
