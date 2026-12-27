import PitonKit
import SwiftUI

/// A chat's essential memory, to read and edit (designs: the Task's `designs/chat-polish.html`). Titled "Memory" with the
/// chat's name under it; the entries fill the body, each with where it came from (you, or the conversation: "source"
/// unfolds the exchange the agent saved it from) and edit and remove (shown on hover on the Mac); with none, an empty
/// state says what memory is for. Docked at the bottom, like a prompt box: the size against its budget (the warning's
/// color past it, with the daemon's warning above the list), the add field (↩ adds), and one sentence on when the agent
/// writes to it. Every change is the user's (`chat.memory_change`) and saved as it's made; the agent's write mode never
/// limits it. A panel over the window on the Mac and iPad (`PitonPanel`, as the floating panel), closed with its close
/// button, Esc, ⌘W, or a click outside; a sheet on the iPhone, with Done at its top.
struct MemoryEditorView: View {
    let store: Store
    let chat: ChatEntry
    let presentation: PanelPresentation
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
    /// The entry under the pointer (the Mac): its edit and remove show.
    @State private var hovered: UInt32?
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography

    enum SourceLoad: Equatable {
        case loading
        case loaded(MemoryExchange)
        case failed(String)
    }

    /// The panel's size in the window's `area`: narrower than the floating panel's, for a list of short entries.
    static func size(in area: CGSize) -> CGSize {
        CGSize(
            width: min(560, max(area.width - 64, 320)),
            height: min(620, max(area.height * 0.75, min(280, area.height - 32))))
    }

    /// Where rules for every agent go instead: said in the empty state, and under the list.
    private static let projectRules =
        "Rules for every agent in the project go in its policies or AGENTS.md: ask the chat to propose a change there."

    var body: some View {
        let padding = theme.length("panel.padding")
        VStack(alignment: .leading, spacing: 0) {
            header
            if let memory {
                if memory.entries.isEmpty {
                    VStack(spacing: theme.space.m) {
                        warning(memory)
                        PitonEmptyState(
                            "Nothing remembered yet", systemImage: "books.vertical",
                            hint: "This chat keeps its own notes about working with you here. Add one below, or ask "
                                + "the chat to remember something.\n\n" + Self.projectRules)
                    }
                    .padding(.horizontal, padding)
                } else {
                    ScrollView {
                        VStack(alignment: .leading, spacing: theme.space.s) {
                            warning(memory)
                            entries(memory)
                            Text(Self.projectRules)
                                .font(typography.content(.footnote))
                                .foregroundStyle(theme.dim)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .padding(padding)
                    }
                }
                footer(memory)
            } else if let failed {
                PitonBanner(failed, role: .danger, style: .row).padding(padding)
                Spacer(minLength: 0)
            } else {
                PitonSpinner(.standalone, tone: .muted, label: "Loading memory")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        // A dialog's surface (the panel draws it too; the iPhone's sheet needs its own).
        .background(theme.color("overlay.background"))
        .task { await load() }
    }

    /// "Memory", the chat's name under it, and how to close it: the close button over the window, Done on the iPhone's
    /// sheet.
    private var header: some View {
        PitonPanelHeader {
            VStack(alignment: .leading, spacing: 2) {
                Text("Memory")
                    .font(typography.content(.headline).weight(.semibold))
                    .foregroundStyle(theme.text)
                Text(chat.name)
                    .font(typography.content(.footnote))
                    .foregroundStyle(theme.dim)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            Spacer()
            switch presentation {
            case .floating:
                Button("Close", systemImage: "xmark", action: done)
                    .buttonStyle(PitonButton(.glyph, role: .quiet))
                    .glyphEdge()
            case .sheet:
                // A sheet's Done on touch: the top bar's trailing end.
                Button("Done", action: done)
                    .buttonStyle(PitonButton(.ghost, role: .accent))
            }
        }
    }

    @ViewBuilder private func warning(_ memory: MemoryView) -> some View {
        if let warning = memory.warning {
            PitonBanner(warning, role: .warning, style: .row)
        }
    }

    /// Docked under the list: the size, the add field, and the write mode, with the last change's failure.
    private func footer(_ memory: MemoryView) -> some View {
        let padding = theme.length("panel.padding")
        return VStack(alignment: .leading, spacing: 0) {
            PitonDivider()
            VStack(alignment: .leading, spacing: theme.space.s) {
                PitonMeter(
                    label: "Size", value: "\(memory.size) / \(memory.budget) tokens",
                    fraction: Double(memory.size) / Double(max(memory.budget, 1)),
                    zone: memory.size > memory.budget ? .warning : .normal
                )
                .padding(.horizontal, -theme.space.m)
                addField
                if let changeFailure {
                    Text(changeFailure).font(typography.data(.caption)).foregroundStyle(theme.danger.fg)
                }
                Text(memory.writeMode.sentence)
                    .font(typography.content(.footnote))
                    .foregroundStyle(theme.dim)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(.horizontal, padding)
            .padding(.top, theme.space.s)
            .padding(.bottom, padding)
        }
    }

    private func entries(_ memory: MemoryView) -> some View {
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
                Group {
                    Button("Edit", systemImage: "pencil") { editing = (entry.id, entry.text) }
                        .buttonStyle(PitonButton(.glyph, role: .quiet))
                        .disabled(busy)
                    Button("Remove", systemImage: "trash") { Task { await change(.remove(id: entry.id)) } }
                        .buttonStyle(PitonButton(.glyph, role: .quiet))
                        .disabled(busy)
                }
                .opacity(actionsShown(entry) ? 1 : 0)
            }
        }
        .padding(.vertical, theme.space.s)
        .contentShape(Rectangle())
        .onHover { hovered = $0 ? entry.id : (hovered == entry.id ? nil : hovered) }
    }

    /// An entry's edit and remove: on the Mac while the pointer is over it, always on touch.
    private func actionsShown(_ entry: MemoryEntry) -> Bool {
        #if os(macOS)
            hovered == entry.id
        #else
            true
        #endif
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

    /// The add field: ↩ or Add saves the entry.
    private var addField: some View {
        HStack(spacing: theme.space.s) {
            PitonTextField("Remember something\u{2026}", text: $adding)
                .onSubmit(add)
            Button("Add", action: add)
                .buttonStyle(PitonButton(.filled))
                .disabled(!canAdd)
        }
    }

    private var canAdd: Bool { !busy && !adding.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    private func add() {
        guard canAdd else { return }
        let text = adding
        Task {
            if await change(.add(text: text)) { adding = "" }
        }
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
    /// What it means for this chat, in one sentence under the add field. The chat's configuration sets it
    /// (`[chats.<kind>] memory.write_mode`); the user's own changes here never depend on it.
    var sentence: String {
        switch self {
        case .autonomous: "The chat saves what it finds worth keeping on its own."
        case .saveExplicit: "The chat saves what you tell it to remember, and asks before saving a guess."
        case .alwaysAsk: "The chat asks you before it saves anything."
        case .manual: "The chat never saves here: only you edit its memory."
        }
    }
}
