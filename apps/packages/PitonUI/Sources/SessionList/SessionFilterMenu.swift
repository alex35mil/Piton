import PitonKit
import SwiftUI

/// The values of one filter to check, each with how many sessions it would show: in the list a typed name opens, and on a
/// page of the button's dialog. The highlighted row has an Enter keycap while Enter would take it.
private struct SessionFilterRows: View {
    let list: SessionFilterList
    let model: SessionFilterModel
    /// The height there is for them; nil: they fill what they're given, and scroll in it.
    let room: CGFloat?
    let click: (SessionCriterion) -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        ScrollViewReader { proxy in
            FittedScroll(min: 0, max: height, indicators: false) {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(list.rows.enumerated()), id: \.element.id) { index, row in
                        let on = model.filter.has(row.criterion)
                        let highlighted = PhysicalKeys.present && index == list.index
                        Button {
                            click(row.criterion)
                        } label: {
                            PitonRow(
                                row.name, systemImage: on ? "checkmark.square.fill" : "square", selected: highlighted
                            ) {
                                // It takes no height: the row is as tall as the others.
                                if highlighted, !list.changed { PitonKeycap(KeyChord(.return)).frame(height: 0) }
                                if let color = flag(row.criterion) {
                                    Image(systemName: "flag.fill").foregroundStyle(color).accessibilityHidden(true)
                                }
                                Text("\(row.count)")
                                    .font(theme.typography.data(.caption))
                                    .foregroundStyle(theme.dim)
                            }
                            .text(RowText.filters)
                            .symbolColor(on ? theme.accent.fg : theme.dim)
                            .opacity(row.count == 0 && !on ? 0.6 : 1)
                        }
                        .buttonStyle(.plain)
                        .focusable(false)
                        .accessibilityAddTraits(on ? .isSelected : [])
                        .id(row.id)
                    }
                    if list.rows.isEmpty {
                        Text("No \(list.kind.name.lowercased()) with that name")
                            .font(theme.typography.content(.menuRow(.title)))
                            .foregroundStyle(theme.dim)
                            .padding(theme.space.m)
                    }
                }
                .padding(.vertical, theme.length("row.inset"))
            }
            .onChange(of: list.highlighted?.id) { _, id in if let id { proxy.scrollTo(id) } }
        }
    }

    private var height: CGFloat? {
        room.map { room in
            let rows = RowMetrics(theme: theme, text: RowText.filters).height(rows: theme.number("picker.rows.max"))
            return max(min(rows + 2 * theme.length("row.inset"), room), 0)
        }
    }

    /// A flag's own color, which tells it apart from a stage of the same name.
    private func flag(_ criterion: SessionCriterion) -> Color? {
        guard case .flag(.kind(let key)) = criterion else { return nil }
        return (model.flagKinds.first { $0.key == key }?.color).map { theme.color($0.token) }
    }
}

extension RowText {
    /// A menu's on the Mac and the iPad; on the iPhone a list's, for the finger.
    @MainActor fileprivate static var filters: RowText {
        switch PanelPresentation.current {
        case .floating: .menu
        case .sheet: .list
        }
    }
}

/// The list a filter's name opens as it's typed: beside the sidebar, so the sessions it leaves stay in sight; under the
/// field on the iPhone. The caret stays in the field.
struct SessionFilterPanel: View {
    let model: SessionFilterModel
    @Environment(\.theme) private var theme

    var body: some View {
        GeometryReader { window in
            if let list = model.list {
                let place = place(in: window)
                VStack(alignment: .leading, spacing: 0) {
                    SectionLabel(list.kind.name)
                        .padding(.horizontal, theme.space.m)
                        .padding(.top, theme.space.m)
                    SessionFilterRows(
                        list: list, model: model, room: window.size.height - place.minY - Self.chrome,
                        click: model.click)
                    PitonDivider(weight: .separator)
                    footer(list)
                }
                .menuSurface(width: place.width)
                .offset(x: place.minX, y: place.minY)
            }
        }
    }

    /// Its title's and footer's height, and a margin under it.
    private static let chrome: CGFloat = 96

    private func place(in window: GeometryProxy) -> CGRect {
        let frame = window.frame(in: .global)
        let field = model.place.offsetBy(dx: -frame.minX, dy: -frame.minY)
        switch PanelPresentation.current {
        case .floating:
            let width: CGFloat = 300
            return CGRect(
                x: min(field.maxX + theme.space.xs + 2, window.size.width - width - theme.space.s), y: field.minY,
                width: width, height: 0)
        case .sheet:
            return CGRect(
                x: field.minX + SessionListInsets.side, y: field.maxY + theme.space.xs,
                width: field.width - 2 * SessionListInsets.side, height: 0)
        }
    }

    private func footer(_ list: SessionFilterList) -> some View {
        HStack(spacing: theme.space.s) {
            if PhysicalKeys.present {
                key(KeyChord(.tab), "check")
                key(KeyChord(.return), list.changed ? "done" : "select")
            } else {
                Button("Done") { model.closeList() }.buttonStyle(PitonButton(.filled, size: .s))
            }
            Spacer(minLength: 0)
            Button {
                model.searchAsText()
            } label: {
                HStack(spacing: theme.space.xs) {
                    if PhysicalKeys.present { PitonKeycap(KeyChord(.escape)) }
                    Text("Search as Text")
                }
            }
            .buttonStyle(PitonButton(.hover, role: .quiet))
        }
        .focusable(false)
        .font(theme.typography.content(.menuRow(.detail)))
        .foregroundStyle(theme.secondary)
        .lineLimit(1)
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
    }

    private func key(_ chord: KeyChord, _ what: String) -> some View {
        HStack(spacing: theme.space.xs) {
            PitonKeycap(chord)
            Text(what)
        }
        .fixedSize()
    }
}

/// The button's dialog: every filter with what's chosen in it, and a page of each one's values. Its keys are the typed
/// list's; Enter and Esc on a page go back to the filters.
@MainActor @Observable
final class SessionFilterDialog: OverlayKeys {
    enum Page {
        case filters
        case values(SessionFilterList)
    }

    let model: SessionFilterModel
    private(set) var page = Page.filters
    /// The filter the keys are on, on the first page.
    private(set) var index = 0
    /// The window menu showing it; none in a sheet.
    @ObservationIgnored var menu: UUID?

    init(model: SessionFilterModel) { self.model = model }

    static let kinds = SessionCriterion.Kind.allCases

    func open(_ kind: SessionCriterion.Kind) {
        index = Self.kinds.firstIndex(of: kind) ?? 0
        page = .values(model.values(kind))
    }

    func back() { page = .filters }

    /// What's typed to find a value.
    var query: String {
        get { if case .values(let list) = page { list.query } else { "" } }
        set { edit { list, _ in if list.query != newValue { list.narrow(newValue) } } }
    }

    func click(_ criterion: SessionCriterion) { edit { $0.click(criterion, &$1) } }

    private func edit(_ edit: (inout SessionFilterList, inout SessionFilter) -> Void) {
        guard case .values(var list) = page else { return }
        model.change { edit(&list, &$0) }
        page = .values(list)
    }

    var chords: [KeyChord] {
        switch page {
        case .filters: [KeyChord(.up), KeyChord(.down), KeyChord(.return)]
        case .values:
            [
                KeyChord(.up), KeyChord(.down), KeyChord(.tab), KeyChord(.tab, [.shift]), KeyChord(.return),
                KeyChord(.escape),
            ]
        }
    }

    func press(_ chord: KeyChord) -> Bool {
        guard chords.contains(chord) else { return false }
        switch page {
        case .filters:
            switch chord {
            case KeyChord(.up): index = max(index - 1, 0)
            case KeyChord(.down): index = min(index + 1, Self.kinds.count - 1)
            default: open(Self.kinds[index])
            }
        case .values:
            switch chord {
            case KeyChord(.up): edit { list, _ in list.move(by: -1) }
            case KeyChord(.down): edit { list, _ in list.move(by: 1) }
            case KeyChord(.tab): edit { $0.tab(&$1) }
            case KeyChord(.tab, [.shift]): edit { $0.shiftTab(&$1) }
            case KeyChord(.return):
                edit { $0.enter(&$1) }
                back()
            default: back()
            }
        }
        return true
    }
}

/// The dialog's content, over the window or in the iPhone's sheet. A page is as wide as the others, so nothing moves from
/// one to the next. Saved presets would come first on its first page.
struct SessionFilterDialogView: View {
    @Bindable var dialog: SessionFilterDialog
    @Environment(\.theme) private var theme
    @Environment(\.windowMenuRoom) private var room
    @Environment(ActionHandler.self) private var actions
    @FocusState private var searching: Bool

    private var model: SessionFilterModel { dialog.model }

    var body: some View {
        switch PanelPresentation.current {
        case .floating: content.menuSurface(width: 300)
        // Under the sheet's grabber, which takes the touches around it.
        case .sheet: content.padding(.top, theme.space.xl).background(theme.overlay)
        }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 0) {
            switch dialog.page {
            case .filters:
                switch PanelPresentation.current {
                case .floating: EmptyView()
                case .sheet:
                    Text("Filters")
                        .font(theme.typography.content(.headline))
                        .foregroundStyle(theme.text)
                        .padding(.horizontal, theme.space.l)
                        .padding(.vertical, theme.space.s)
                }
                filters
                switch PanelPresentation.current {
                case .floating: EmptyView()
                case .sheet: Spacer(minLength: 0)
                }
            case .values(let list): values(list)
            }
            PitonDivider(weight: .separator)
            footer
        }
    }

    private var filters: some View {
        let choices = model.choices(model.filter)
        return VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(SessionFilterDialog.kinds.enumerated()), id: \.element) { index, kind in
                let summary = choices.summary(kind)
                Button {
                    dialog.open(kind)
                } label: {
                    PitonRow(kind.name, selected: PhysicalKeys.present && index == dialog.index) {
                        Text(summary?.text ?? "Any")
                            .font(theme.typography.content(.menuRow(.detail)))
                            .foregroundStyle(summary == nil ? theme.dim : theme.accent.fg)
                            .lineLimit(1)
                        Image(systemName: "chevron.right")
                            .font(.system(size: theme.typography.points(.caption), weight: .semibold))
                            .foregroundStyle(theme.dim)
                    }
                    .text(RowText.filters)
                }
                .buttonStyle(.plain)
                .focusable(false)
            }
        }
        .padding(.vertical, theme.length("row.inset"))
    }

    @ViewBuilder private func values(_ list: SessionFilterList) -> some View {
        HStack(spacing: theme.space.s) {
            Button("Back", systemImage: "chevron.left") { dialog.back() }
                .labelStyle(.iconOnly)
                .buttonStyle(PitonButton(.bare, role: .quiet))
            Text(list.kind.name).foregroundStyle(theme.text)
            Spacer(minLength: 0)
            if !model.filter.chosen(list.kind).isEmpty {
                Button("Reset") { model.change { $0.clear(list.kind) } }.buttonStyle(PitonButton(.bare))
            }
        }
        .focusable(false)
        .font(theme.typography.content(.menuRow(.title)))
        .padding(.horizontal, theme.space.m)
        .padding(.top, theme.space.m)
        .padding(.bottom, theme.space.xs)
        if list.isLong {
            PitonSearchField(
                placeholder: "Find \(list.kind.name.lowercased())", text: $dialog.query, focus: $searching, equals: true
            )
            .searchText()
            .fieldSurface(focused: searching)
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.xs)
            .task {
                // Touch alone: the list first, not a keyboard over it.
                guard PhysicalKeys.present else { return }
                await Task.yield()
                searching = true
            }
        }
        SessionFilterRows(list: list, model: model, room: listRoom, click: dialog.click)
    }

    private var listRoom: CGFloat? {
        switch PanelPresentation.current {
        case .floating: room - 150
        case .sheet: nil
        }
    }

    private var footer: some View {
        HStack(spacing: theme.space.s) {
            if let count = actions.sessionList.filtered?.count {
                Text("\(count.shown) of \(count.total)")
                    .font(theme.typography.data(.caption))
                    .foregroundStyle(theme.dim)
            }
            Spacer(minLength: 0)
            Button("Clear") { model.clear() }
                .buttonStyle(PitonButton(.ghost, role: .quiet, size: .s))
                .disabled(!model.filter.isOn)
            Button("Done") { model.closeDialog() }.buttonStyle(PitonButton(.filled, size: .s))
        }
        .focusable(false)
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
    }
}
