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
    /// Where the field is in the window: a list opens beside it.
    var place: CGRect = .zero {
        didSet { if let menu = dialog?.menu, handler?.menu?.id == menu { handler?.menu?.anchor = place } }
    }
    /// The button's dialog, while it's open.
    var dialog: SessionFilterDialog?
    /// Where the lists and the dialog open: beside the sidebar, or, where the window has one column (an iPhone, a narrow
    /// iPad window), under the field and in a sheet. The window says which.
    var presentation = PanelPresentation.current {
        didSet { if presentation != oldValue { closeDialog() } }
    }

    init(handler: ActionHandler, preferences: SessionFilterPreferences) {
        self.handler = handler
        store = handler.store
        self.preferences = preferences
        filter = preferences.filter
    }

    /// What can be chosen in each filter, with `filter` on.
    func choices(_ filter: SessionFilter) -> SessionFilterChoices {
        SessionFilterChoices(
            store.projects, filter: filter, labels: store.statusLabels, flags: store.flagKinds,
            current: handler?.shownProject)
    }

    /// The values of `kind` for a page of the dialog.
    func values(_ kind: SessionCriterion.Kind) -> SessionFilterList {
        SessionFilterList(kind, filter: filter, choices: choices(filter))
    }

    var flagKinds: [SessionFlagKind] { store.flagKinds }

    /// The list of a filter's values, while its name is typed.
    var list: SessionFilterList? { focused ? input.list : nil }

    /// What the text offers instead of itself.
    var offers: [SessionFilterChoices.Choice] {
        focused && !input.typed.isEmpty ? input.offers(filter: filter, choices: choices) : []
    }

    // MARK: Changes

    /// Changes the filter, and keeps its values on this device.
    func change(_ change: (inout SessionFilter) -> Void) {
        var changed = filter
        change(&changed)
        guard changed != filter else { return }
        if changed.criteria != filter.criteria { preferences.keep(changed) }
        filter = changed
        handler?.sessionFilterChanged()
    }

    private func edit<Result>(_ edit: (inout SessionFilterInput, inout SessionFilter) -> Result) -> Result {
        var changed = input
        var result: Result?
        change { result = edit(&changed, &$0) }
        input = changed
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

    func take(_ criterion: SessionCriterion) { edit { $0.take(criterion, filter: &$1) } }

    func click(_ criterion: SessionCriterion) { edit { $0.click(criterion, filter: &$1) } }

    func clear(_ kind: SessionCriterion.Kind) { edit { $0.clear(kind, filter: &$1) } }

    func searchAsText() { edit { $0.searchAsText(filter: &$1, choices: choices) } }

    /// Closes the open list, what's checked kept.
    func closeList() { input.close() }

    /// Opens `kind`'s list in the field, as its name typed does.
    func open(_ kind: SessionCriterion.Kind) {
        edit { $0.open(kind, filter: &$1, choices: choices) }
        takeFocus()
    }

    /// The whole list again: no values, no text, and the dialog closed.
    func clear() {
        input = SessionFilterInput()
        change { $0 = SessionFilter() }
        closeDialog()
    }

    // MARK: Focus

    func takeFocus() { wantsFocus = true }

    func tookFocus() { wantsFocus = false }

    func focusChanged(to has: Bool) {
        guard has != focused else { return }
        focused = has
        if has {
            handler?.focus(.sidebar)
        } else if input.list != nil {
            closeList()
        }
    }

    // MARK: The dialog

    /// Opens the filters beside the field, or in a sheet on the iPhone.
    func openDialog() {
        handler?.tooltip = nil
        if input.list != nil { closeList() }
        let dialog = SessionFilterDialog(model: self)
        self.dialog = dialog
        switch presentation {
        case .sheet: break
        case .floating:
            let menu = WindowMenu(
                anchor: place, placement: .beside, content: AnyView(SessionFilterDialogView(dialog: dialog)),
                keys: dialog)
            dialog.menu = menu.id
            handler?.menu = menu
        }
    }

    func closeDialog() {
        if let menu = dialog?.menu, handler?.menu?.id == menu { handler?.menu = nil }
        dialog = nil
    }

    // MARK: Keys

    private static let keys: [(KeyChord, SessionFilterInput.Key)] = [
        (KeyChord(.up), .up), (KeyChord(.down), .down), (KeyChord(.tab), .tab), (KeyChord(.tab, [.shift]), .shiftTab),
        (KeyChord(.return), .enter), (KeyChord(.escape), .escape), (KeyChord(.delete), .deleteBackward),
    ]

    var chords: [KeyChord] {
        Self.keys.filter { input.takes($0.1, filter: filter, choices: choices) }.map(\.0)
    }

    func press(_ chord: KeyChord) -> Bool {
        guard let key = Self.keys.first(where: { $0.0 == chord })?.1 else { return false }
        return press(key)
    }

    @discardableResult
    func press(_ key: SessionFilterInput.Key) -> Bool {
        switch edit({ $0.press(key, filter: &$1, choices: choices) }) {
        case .done: return true
        case .moveRow(let offset): handler?.moveOutlinedRow(by: offset)
        case .openRow: handler?.openOutlinedRow()
        case .leave: handler?.leaveArea()
        case .ignored: return false
        }
        return true
    }
}

/// The field over the session list: a tag per filter with a value, then the text, then the button for all the filters.
/// Under it, the values a text could mean, and while the list is narrowed, how much of it shows and what's hidden.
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
                text: $text, focus: $focused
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
                    } else if let chord, !focused, model.filter.criteria.isEmpty {
                        PitonKeycap(chord)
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
            offers
            if let filtered = actions.sessionList.filtered { count(filtered) }
        }
        .padding(.horizontal, SessionListInsets.side)
        .padding(.bottom, theme.space.xs)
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
        .onChange(of: model.dialog != nil) { _, open in
            switch model.presentation {
            case .sheet: if open { focused = false }
            case .floating: break
            }
        }
        // A click beside the dialog closed it.
        .onChange(of: actions.menu?.id) { _, open in
            if let menu = model.dialog?.menu, menu != open { model.dialog = nil }
        }
        .onDisappear { model.focusChanged(to: false) }
    }

    /// By touch nothing is highlighted, so the keyboard's key only ends the typing.
    private func submit() {
        guard PhysicalKeys.present else {
            focused = false
            return
        }
        let choosing = model.list != nil
        model.press(.enter)
        // iOS ends the typing with the key; the caret stays for the next filter, as on the Mac.
        if choosing { model.takeFocus() }
    }

    /// The key that puts the caret here, where there's a keyboard.
    private var chord: KeyChord? {
        PhysicalKeys.present ? actions.keymap.menuChord(for: .filterSidebar, on: KeymapContext.app.path) : nil
    }

    private var funnel: some View {
        let on = !model.filter.criteria.isEmpty
        return Button {
            model.openDialog()
        } label: {
            Label {
                Text("Filters")
            } icon: {
                FunnelMark(size: theme.control.iconGlyph)
            }
        }
        .buttonStyle(PitonButton(.glyph, role: on || model.dialog != nil ? .accent : .quiet))
        // Open, the dialog says it.
        .pitonTooltip(model.dialog == nil ? "Filters" : nil, tap: .containerTaps)
        .accessibilityLabel("Filters")
        .accessibilityValue(on ? "On" : "Off")
    }

    @ViewBuilder private var offers: some View {
        let offers = model.offers
        if !offers.isEmpty {
            PitonFlow(spacing: theme.space.xs + 1, lineSpacing: theme.space.xs + 1) {
                ForEach(offers) { offer in
                    PitonTag(
                        name: offer.criterion.standsAlone ? nil : offer.criterion.kind.name, value: offer.name,
                        form: .offered
                    ) {
                        model.take(offer.criterion)
                    } trailing: {
                        Text("\(offer.count)").font(typography.data(.caption)).foregroundStyle(theme.dim)
                        if PhysicalKeys.present, offer.id == offers.first?.id { PitonKeycap(KeyChord(.tab)) }
                    }
                }
            }
        }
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
