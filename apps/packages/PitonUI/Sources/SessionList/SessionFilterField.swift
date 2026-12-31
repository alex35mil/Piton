import PitonKit
import SwiftUI

/// The session list's filter in one window: what narrows the list (`SessionFilter`, its values remembered on this device),
/// and the field and the dialog that choose it. While the field has the caret, its keys come before the window's.
@MainActor @Observable
final class SessionFilterModel: OverlayKeys {
    @ObservationIgnored private weak var handler: ActionHandler?
    private let store: Store
    @ObservationIgnored private let preferences: SessionFilterPreferences
    private(set) var filter: SessionFilter
    private(set) var input = SessionFilterInput()
    /// Whether the field has the caret, as it last said.
    private(set) var focused = false
    /// The field is to take the caret, once it's on screen.
    private(set) var wantsFocus = false
    /// Where the field is in the window: the dialog opens beside it.
    var place: CGRect = .zero
    /// Whether the dialog is in a sheet: else it's by the field, or closed.
    private var inSheet = false
    /// The sheet's modal id.
    let sheetID = UUID()
    /// The open sheet, by its modal id.
    var sheet: UUID? { inSheet ? sheetID : nil }
    /// Where the button opens the dialog: beside the sidebar, or, where the window has one column (an iPhone, a narrow iPad
    /// window), in a sheet; what's typed opens it under the field there. The window says which.
    var presentation = PanelPresentation.current {
        didSet { if presentation != oldValue { closeDialog() } }
    }

    init(handler: ActionHandler, preferences: SessionFilterPreferences) {
        self.handler = handler
        store = handler.store
        self.preferences = preferences
        filter = preferences.filter
        host = preferences.host
        following = Task { [weak self, weak store] in
            for await host in Observations({ store?.daemon?.hostID }) {
                guard !Task.isCancelled, let self else { return }
                if let host { self.reached(host) }
            }
        }
    }

    deinit { following?.cancel() }

    /// The host the filter's projects are of; nil until one says who it is.
    @ObservationIgnored private var host: String?
    @ObservationIgnored private var following: Task<Void, Never>?

    /// The store reached `host`. Projects chosen on another go from the filter: their numbers are others' here.
    func reached(_ host: String) {
        guard host != self.host else { return }
        let other = self.host != nil
        self.host = host
        if other { change { $0.leaveHost() } }
        preferences.keep(filter, host: host)
    }

    /// What can be chosen in each filter, with `filter` on.
    func choices(_ filter: SessionFilter) -> SessionFilterChoices {
        SessionFilterChoices(
            store.projects, filter: filter, labels: store.statusLabels, flags: store.flagKinds,
            current: handler?.shownProject.flatMap { store.project(at: $0) }?.id)
    }

    var flagKinds: [SessionFlagKind] { store.flagKinds }

    /// The open dialog's page.
    var page: SessionFilterInput.Page? { input.page }

    // MARK: Changes

    /// Changes the filter, and keeps its values on this device.
    func change(_ change: (inout SessionFilter) -> Void) {
        var changed = filter
        change(&changed)
        guard changed != filter else { return }
        if changed.criteria != filter.criteria { preferences.keep(changed, host: host) }
        filter = changed
        handler?.sessionFilterChanged()
    }

    private func edit<Result>(_ edit: (inout SessionFilterInput, inout SessionFilter) -> Result) -> Result {
        var changed = input
        var result: Result?
        change { result = edit(&changed, &$0) }
        input = changed
        if input.page == nil { inSheet = false }
        // `change` ran it.
        return result!
    }

    func type(_ text: String) {
        guard text != input.typed else { return }
        // The iPad's on-screen Tab types one.
        if text == input.typed + "\t" {
            press(.tab)
            return
        }
        edit { $0.type(text, filter: &$1, choices: choices) }
    }

    func click(_ criterion: SessionCriterion) { edit { $0.click(criterion, filter: &$1) } }

    func clear(_ kind: SessionCriterion.Kind) { edit { $0.clear(kind, filter: &$1) } }

    func searchAsText() { edit { $0.searchAsText(filter: &$1) } }

    /// Opens `kind`'s page, and the field for words that narrow it, unless the page is in a sheet, which has a field of its own.
    func open(_ kind: SessionCriterion.Kind) {
        edit { $0.open(kind, filter: &$1, choices: choices) }
        if sheet == nil, focused || PhysicalKeys.present || presentation == .sheet { takeFocus() }
    }

    /// From a filter's page to all of them.
    func back() { edit { $0.back(filter: &$1) } }

    /// What narrows a page the button opened, for the sheet's own field.
    var query: String {
        get { if case .values(let kind, _) = page { String(input.typed.dropFirst(kind.name.count + 1)) } else { "" } }
        set { if case .values(let kind, _) = page { type("\(kind.name.lowercased()) \(newValue)") } }
    }

    /// The whole list again: no values, no text, and the dialog closed.
    func clear() {
        input = SessionFilterInput()
        inSheet = false
        change { $0 = SessionFilter() }
    }

    // MARK: Focus

    func takeFocus() { wantsFocus = true }

    func tookFocus() { wantsFocus = false }

    func focusChanged(to has: Bool) {
        guard has != focused else { return }
        focused = has
        if has {
            handler?.focus(.sidebar)
        } else if sheet == nil {
            closeDialog()
        }
    }

    /// The field left the screen (Settings, a hidden sidebar): the dialog by it goes too, though by touch alone the caret was
    /// never in the field.
    func fieldGone() {
        focusChanged(to: false)
        if sheet == nil { closeDialog() }
    }

    // MARK: The dialog

    /// The button: opens the dialog on every filter, or closes it there.
    func toggleDialog() {
        handler?.tooltip = nil
        if case .filters = page { return closeDialog() }
        edit { $0.openFilters(filter: &$1) }
        switch presentation {
        case .sheet: inSheet = true
        // Touch alone: no keyboard over it before the user wants one.
        case .floating: if PhysicalKeys.present { takeFocus() }
        }
    }

    /// Closes the dialog, what's checked kept.
    func closeDialog() { edit { $0.dismiss(filter: &$1) } }

    // MARK: Keys

    private static let keys: [(KeyChord, SessionFilterInput.Key)] = [
        (KeyChord(.up), .up), (KeyChord(.down), .down), (KeyChord(.tab), .tab), (KeyChord(.tab, [.shift]), .shiftTab),
        (KeyChord(.return), .enter), (KeyChord(.escape), .escape), (KeyChord(.delete), .deleteBackward),
        // With text in the field it's the text's own: it deletes a word.
        (KeyChord(.delete, [.option]), .deleteBackward), (KeyChord(.delete, [.command]), .deleteAll),
    ]

    var chords: [KeyChord] {
        Self.keys.filter { takes($0.1) && input.takes($0.1, filter: filter, choices: choices) }.map(\.0)
            + (page == nil ? [] : [Self.close])
    }

    /// A sheet's own field has only a page's search in it: ⌘⌫ deletes that.
    private func takes(_ key: SessionFilterInput.Key) -> Bool { key != .deleteAll || sheet == nil }

    /// ⌘W closes the open dialog, before it's the window's.
    private static let close = KeyChord(.w, [.command])

    func press(_ chord: KeyChord) -> Bool {
        if chord == Self.close, page != nil {
            closeDialog()
            return true
        }
        guard let key = Self.keys.first(where: { $0.0 == chord })?.1, takes(key) else { return false }
        return press(key)
    }

    @discardableResult
    func press(_ key: SessionFilterInput.Key) -> Bool {
        let typed = input.typed
        switch edit({ $0.press(key, filter: &$1, choices: choices) }) {
        case .done:
            // A filter's name came into the field: the caret goes after it.
            if focused, input.typed != typed { takeFocus() }
        case .moveRow(let offset): handler?.moveOutlinedRow(by: offset)
        case .openRow: handler?.openOutlinedRow()
        case .leave: handler?.leaveArea()
        case .ignored: return false
        }
        return true
    }
}

/// The field over the session list: a tag per filter with a value, then the text, then the button for all the filters.
/// Under it, while the list is narrowed, how much of it shows and what's hidden.
struct SessionFilterField: View {
    @Bindable var model: SessionFilterModel
    @Environment(ActionHandler.self) private var actions
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @FocusState private var focused: Bool
    /// The field's own text: it differs from the model's for a moment when what's typed is a key (`type`).
    @State private var text = ""

    var body: some View {
        let choices = model.choices(model.filter)
        VStack(alignment: .leading, spacing: theme.space.s) {
            PitonTagField(
                placeholder: model.filter.criteria.isEmpty ? "Filter" : "",
                text: $text, focus: $focused, press: model.takeFocus
            ) {
                ForEach(model.filter.kinds, id: \.self) { kind in
                    if let summary = choices.summary(kind) {
                        PitonTag(name: summary.standsAlone ? nil : kind.name, value: summary.text) {
                            model.open(kind)
                        } remove: {
                            model.clear(kind)
                        }
                    }
                }
            } trailing: {
                HStack(spacing: 0) {
                    if !model.input.typed.isEmpty {
                        Button("Clear Text", systemImage: "xmark.circle.fill") { model.type("") }
                            .labelStyle(.iconOnly)
                            .buttonStyle(PitonButton(.bare, role: .quiet))
                            .padding(.horizontal, theme.space.xs)
                    } else if let chord, model.filter.criteria.isEmpty {
                        // A press on it is the field's.
                        PitonKeyHint(chord).padding(.trailing, theme.space.xs).allowsHitTesting(false)
                    }
                    funnel
                }
                .focusable(false)
            }
            .searchText()
            // The on-screen keyboard's key; a hardware one's comes through the window.
            .onSubmit { submit() }
            // On iOS the field sees these before the window's hidden shortcuts; the Mac's key monitor has them first.
            .fieldKeys(model.press)
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                model.place = $0.insetBy(dx: -SessionListInsets.side, dy: 0)
            }
            if let filtered = actions.sessionList.filtered { count(filtered) }
        }
        .padding(.horizontal, SessionListInsets.side)
        .onChange(of: model.wantsFocus, initial: true) { _, wants in
            guard wants else { return }
            model.tookFocus()
            Task {
                // The field joins the window a moment after it appears.
                await Task.yield()
                focused = true
                await TextEditing.caretToEnd()
            }
        }
        .onChange(of: text) { _, typed in
            model.type(typed)
            text = model.input.typed
        }
        .onChange(of: model.input.typed, initial: true) { _, typed in text = typed }
        .onChange(of: focused) { _, now in model.focusChanged(to: now) }
        // The focus went to another area, or another session opened.
        .onChange(of: actions.focusedArea(in: nil) == .sidebar) { _, has in if !has { focused = false } }
        // The sheet has the keys, and the on-screen keyboard goes.
        .onChange(of: model.sheet != nil) { _, open in if open { focused = false } }
        .onDisappear { model.fieldGone() }
    }

    /// By touch nothing is highlighted, so the keyboard's key only ends the typing.
    private func submit() {
        guard PhysicalKeys.present else {
            focused = false
            return
        }
        let choosing = model.page != nil
        model.press(.enter)
        // iOS ends the typing with the key; the caret stays for the next filter, as on the Mac.
        if choosing { model.takeFocus() }
    }

    /// The key that puts the caret here, and then opens every filter, where there's a keyboard.
    private var chord: KeyChord? {
        PhysicalKeys.present ? actions.keymap.menuChord(for: .filterSidebar, on: KeymapContext.app.path) : nil
    }

    private var funnel: some View {
        let on = !model.filter.criteria.isEmpty
        return Button {
            model.toggleDialog()
        } label: {
            Label {
                Text("Filters")
            } icon: {
                FunnelMark(size: theme.control.iconGlyph)
            }
        }
        .buttonStyle(PitonButton(.glyph, role: on || model.page != nil ? .accent : .quiet))
        // Open, the dialog says it.
        .pitonTooltip(model.page == nil ? "Filters" : nil, tap: .containerTaps)
        .accessibilityLabel("Filters")
        .accessibilityValue(on ? "On" : "Off")
    }

    /// `3 of 19`, the hidden ones the user may want to know of, and Clear.
    private func count(_ filtered: SessionListContent.Filtered) -> some View {
        HStack(spacing: theme.space.s) {
            Text("\(filtered.count.shown) of \(filtered.count.total)")
                .lineLimit(1)
                .accessibilityLabel("\(filtered.count.shown) of \(filtered.count.total) shown")
            if filtered.hiddenUnread > 0 || filtered.hiddenNeedingInput > 0 {
                HStack(spacing: theme.space.xs) {
                    UnreadCount(count: filtered.hiddenUnread)
                    if filtered.hiddenNeedingInput > 0 {
                        PitonBadge("\(filtered.hiddenNeedingInput)", role: .warning)
                            .accessibilityLabel("\(filtered.hiddenNeedingInput) need input")
                    }
                    Text("hidden").lineLimit(1)
                }
            }
            Spacer(minLength: 0)
            Button("Clear") { model.clear() }
                .buttonStyle(PitonButton(.bare))
                .focusable(false)
        }
        .font(typography.data(.caption))
        .foregroundStyle(theme.dim)
    }
}
