import PitonKit
import SwiftUI

/// A chat's essential memory, to read and edit: its size against its budget (with the daemon's warning past it), one
/// line on what memory is, each entry with where it came from (you, or the conversation: "source" unfolds the exchange
/// the agent saved it from), edit and remove per entry, an add field, and when the agent writes to it. Every change is the user's (`chat.memory_change`); the agent's write mode never limits it.
struct MemoryEditorView: View {
    let store: Store
    let chat: ChatEntry
    let done: () -> Void
    @State private var memory: MemoryView?
    @State private var failed: String?
    /// The entry being edited, and its text.
    @State private var editing: (id: UInt32, text: String)?
    @State private var adding = ""
    /// The entries whose source exchange is unfolded, and what each read found.
    @State private var sources: [UInt32: SourceLoad] = [:]
    @State private var busy = false
    /// Why the last change failed: cleared when the next one starts.
    @State private var changeFailure: String?
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    enum SourceLoad: Equatable {
        case loading
        case loaded(MemoryExchange)
        case failed(String)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            PitonDivider()
            ScrollView {
                VStack(alignment: .leading, spacing: theme.space.m) {
                    if let memory {
                        meter(memory)
                        if let warning = memory.warning {
                            PitonBanner(warning, role: .warning, style: .row)
                        }
                        Text(
                            "This chat's own notes about working with you. The chat also loads the project's policies "
                                + "and AGENTS.md, which every agent in the project follows: for a project rule, ask the "
                                + "chat to propose a change there."
                        )
                        .font(typography.content(.footnote))
                        .foregroundStyle(theme.dim)
                        .fixedSize(horizontal: false, vertical: true)
                        entries(memory)
                        addField
                        writeMode(memory)
                    } else if let failed {
                        PitonBanner(failed, role: .danger, style: .row)
                    } else {
                        PitonSpinner(.standalone, tone: .muted, label: "Loading memory")
                    }
                    if let changeFailure, memory != nil {
                        Text(changeFailure).font(typography.data(.caption)).foregroundStyle(theme.danger.fg)
                    }
                }
                .padding(theme.space.l)
            }
        }
        .frame(minWidth: 420, idealWidth: 560, minHeight: 360, idealHeight: 560)
        .background(theme.color("overlay.background"))
        .task { await load() }
    }

    private var header: some View {
        HStack(spacing: theme.space.s) {
            ChatSymbol(scope: chat.scope)
            Text("\(chat.name) \u{00b7} Memory")
                .font(typography.content(.headline))
                .foregroundStyle(theme.text)
                .lineLimit(1)
            Spacer()
            Button("Close", action: done)
                .buttonStyle(PitonButton(.ghost, role: .quiet))
                .keyboardShortcut(.cancelAction)
        }
        .padding(.horizontal, theme.space.l)
        .padding(.vertical, theme.space.m)
    }

    /// The memory's size against its budget; past it, the bar takes the warning's color.
    private func meter(_ memory: MemoryView) -> some View {
        PitonMeter(
            label: "Size", value: "\(memory.size) / \(memory.budget) tokens",
            fraction: Double(memory.size) / Double(max(memory.budget, 1)),
            zone: memory.size > memory.budget ? .warning : .normal
        )
        .pitonCard()
    }

    @ViewBuilder private func entries(_ memory: MemoryView) -> some View {
        if memory.entries.isEmpty {
            Text("Nothing remembered yet.")
                .font(typography.content(.callout))
                .foregroundStyle(theme.secondary)
        }
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(memory.entries.enumerated()), id: \.element.id) { index, entry in
                if index > 0 { PitonDivider() }
                row(entry)
            }
        }
    }

    private func row(_ entry: MemoryEntry) -> some View {
        HStack(alignment: .top, spacing: theme.space.s) {
            VStack(alignment: .leading, spacing: theme.space.xs) {
                if let editing, editing.id == entry.id {
                    PitonTextField(
                        "Entry", text: Binding(get: { editing.text }, set: { self.editing = (entry.id, $0) }),
                        axis: .vertical, lines: 1...6)
                } else {
                    Text(entry.text)
                        .font(typography.content(.callout))
                        .foregroundStyle(theme.text)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
                source(entry)
                if case .session = entry.source, let load = sources[entry.id] {
                    exchange(load)
                }
            }
            Spacer(minLength: theme.space.s)
            if let editing, editing.id == entry.id {
                Button("Save") { Task { await change(.replace(id: entry.id, text: editing.text)) } }
                    .buttonStyle(PitonButton(.filled))
                    .disabled(busy || editing.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                Button("Cancel") { self.editing = nil }
                    .buttonStyle(PitonButton(.ghost, role: .quiet))
            } else {
                Button("Edit", systemImage: "pencil") { editing = (entry.id, entry.text) }
                    .buttonStyle(PitonButton(.glyph, role: .quiet))
                    .disabled(busy)
                Button("Remove", systemImage: "trash") { Task { await change(.remove(id: entry.id)) } }
                    .buttonStyle(PitonButton(.glyph, role: .quiet))
                    .disabled(busy)
            }
        }
        .padding(.vertical, theme.space.s)
    }

    /// Where an entry came from: you, or the conversation with its date and a toggle that unfolds the exchange.
    @ViewBuilder private func source(_ entry: MemoryEntry) -> some View {
        let date = Date(timeIntervalSince1970: TimeInterval(entry.at) / 1000)
            .formatted(date: .abbreviated, time: .omitted)
        switch entry.source {
        case .user:
            Text("You \u{00b7} \(date)").font(typography.data(.caption)).foregroundStyle(theme.dim)
        case .session:
            HStack(spacing: theme.space.xs) {
                Text("From conversation \u{00b7} \(date) \u{00b7}")
                Button(sources[entry.id] == nil ? "source" : "hide source") { toggleSource(entry) }
                    .buttonStyle(.plain)
                    .underline()
                    .foregroundStyle(theme.secondary)
            }
            .font(typography.data(.caption))
            .foregroundStyle(theme.dim)
        }
    }

    @ViewBuilder private func exchange(_ load: SourceLoad) -> some View {
        switch load {
        case .loading:
            PitonSpinner(.inline, tone: .muted, label: "Loading the exchange")
        case .failed(let message):
            Text(message).font(typography.data(.caption)).foregroundStyle(theme.danger.fg)
        case .loaded(let exchange):
            VStack(alignment: .leading, spacing: theme.space.xs) {
                SectionLabel(
                    "You \u{00b7} "
                        + Date(timeIntervalSince1970: TimeInterval(exchange.at) / 1000)
                        .formatted(date: .abbreviated, time: .shortened))
                Text(exchange.user)
                if !exchange.assistant.isEmpty {
                    SectionLabel("Agent")
                    Text(exchange.assistant)
                }
            }
            .font(typography.content(.footnote))
            .foregroundStyle(theme.secondary)
            .textSelection(.enabled)
            .padding(.leading, theme.space.s)
            .overlay(alignment: .leading) { Rectangle().fill(theme.hairline).frame(width: theme.markerWidth) }
        }
    }

    private var addField: some View {
        HStack(spacing: theme.space.s) {
            PitonTextField("Add an entry\u{2026}", text: $adding, axis: .vertical, lines: 1...4)
            Button("Add") {
                let text = adding
                Task {
                    if await change(.add(text: text)) { adding = "" }
                }
            }
            .buttonStyle(PitonButton(.outline))
            .disabled(busy || adding.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
    }

    /// When the agent writes to it. The chat's configuration sets it; the user's own changes here never depend on it.
    private func writeMode(_ memory: MemoryView) -> some View {
        HStack(spacing: theme.space.xs) {
            Text("Agent writes:").foregroundStyle(theme.secondary)
            Text(memory.writeMode.label).foregroundStyle(theme.text)
        }
        .font(typography.content(.footnote))
    }

    private func load() async {
        do {
            memory = try await store.chatMemory(chat.chat)
        } catch {
            failed = String(describing: error)
        }
    }

    /// One change as the user; the memory after it. False when it failed (its reason shows).
    @discardableResult
    private func change(_ change: MemoryChange) async -> Bool {
        busy = true
        changeFailure = nil
        defer { busy = false }
        do {
            memory = try await store.changeChatMemory(chat.chat, change)
        } catch {
            changeFailure = String(describing: error)
            return false
        }
        editing = nil
        return true
    }

    private func toggleSource(_ entry: MemoryEntry) {
        if sources[entry.id] != nil {
            sources[entry.id] = nil
            return
        }
        sources[entry.id] = .loading
        Task {
            do {
                if let exchange = try await store.chatMemorySource(chat.chat, entry: entry.id) {
                    sources[entry.id] = .loaded(exchange)
                } else {
                    sources[entry.id] = .failed("This entry isn't from the conversation.")
                }
            } catch {
                sources[entry.id] = .failed("The exchange can't be read: \(error)")
            }
        }
    }
}

extension MemoryWriteMode {
    /// How the editor names it.
    var label: String {
        switch self {
        case .autonomous: "On its own"
        case .saveExplicit: "When asked"
        case .alwaysAsk: "After asking you"
        case .manual: "Never (you edit it)"
        }
    }
}
