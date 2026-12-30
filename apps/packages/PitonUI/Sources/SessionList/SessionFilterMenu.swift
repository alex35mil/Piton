import PitonKit
import SwiftUI

/// A filter's values to check, each with how many sessions it would show. The highlighted one has Enter's key while Enter
/// would take it.
private struct SessionFilterRows: View {
    let list: SessionFilterList
    let kind: SessionCriterion.Kind
    let model: SessionFilterModel
    /// The height there is for them.
    let room: CGFloat
    @Environment(\.theme) private var theme

    var body: some View {
        ScrollViewReader { proxy in
            FittedScroll(min: 0, max: height, indicators: false) {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(list.rows.enumerated()), id: \.element.id) { index, row in
                        let highlighted = PhysicalKeys.present && index == list.index
                        Group {
                            switch row {
                            case .value(let choice): value(choice, highlighted: highlighted)
                            case .search(let text): search(text, highlighted: highlighted)
                            }
                        }
                        .buttonStyle(.plain)
                        .focusable(false)
                        .id(row.id)
                    }
                    // A page that typing opened has its search row instead.
                    if list.rows.isEmpty {
                        Text("No \(kind.name.lowercased()) with that name")
                            .font(theme.typography.content(.menuRow(.title)))
                            .foregroundStyle(theme.dim)
                            .padding(theme.space.m)
                    }
                }
                .padding(.vertical, theme.length("row.inset"))
            }
            .onChange(of: list.highlighted?.id) { _, id in proxy.scrollTo(id) }
        }
    }

    private func value(_ choice: SessionFilterChoices.Choice, highlighted: Bool) -> some View {
        let on = model.filter.has(choice.criterion)
        return Button {
            model.click(choice.criterion)
        } label: {
            PitonRow(choice.name, systemImage: on ? "checkmark.square.fill" : "square", selected: highlighted) {
                if let color = model.flagColor(choice.criterion).map(theme.color) {
                    Image(systemName: "flag.fill").foregroundStyle(color).accessibilityHidden(true)
                }
                Text("\(choice.count)")
                    .font(theme.typography.data(.caption))
                    .foregroundStyle(theme.dim)
                // It takes no height: the row is as tall as the others.
                if highlighted, !list.changed { PitonKeyHint(KeyChord(.return)).frame(height: 0) }
            }
            .text(RowText.filters(model.presentation))
            .symbolColor(on ? theme.accent.fg : theme.dim)
            .opacity(choice.count == 0 && !on ? 0.6 : 1)
        }
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    private func search(_ text: String, highlighted: Bool) -> some View {
        Button {
            model.searchAsText()
        } label: {
            PitonRow("Search sessions for “\(text)”", systemImage: "magnifyingglass", selected: highlighted) {
                if highlighted { PitonKeyHint(KeyChord(.return)).frame(height: 0) }
            }
            .text(RowText.filters(model.presentation))
        }
    }

    private var height: CGFloat {
        let rows = RowMetrics(theme: theme, text: RowText.filters(model.presentation)).height(
            rows: theme.number("picker.rows.max"))
        return max(min(rows + 2 * theme.length("row.inset"), room), 0)
    }
}

extension RowText {
    /// A menu's on the Mac and the iPad; on the iPhone a list's, for the finger.
    fileprivate static func filters(_ presentation: PanelPresentation) -> RowText {
        switch presentation {
        case .floating: .menu
        case .sheet: .list
        }
    }
}

extension View {
    /// The keys of a field over a list, on iOS: the arrows, Tab, Esc, and Delete go to `press` first, and to the text when
    /// it has no use for them.
    func fieldKeys(_ press: @escaping (KeyChord) -> Bool) -> some View {
        let handle = { (chord: KeyChord) -> KeyPress.Result in press(chord) ? .handled : .ignored }
        return tabNavigation(press)
            .onKeyPress(.upArrow) { handle(KeyChord(.up)) }
            .onKeyPress(.downArrow) { handle(KeyChord(.down)) }
            .onKeyPress(.escape) { handle(KeyChord(.escape)) }
            .onKeyPress(keys: [.delete]) { event in
                switch event.modifiers.intersection([.command, .option, .control, .shift]) {
                case []: handle(KeyChord(.delete))
                case .option: handle(KeyChord(.delete, [.option]))
                case .command: handle(KeyChord(.delete, [.command]))
                default: .ignored
                }
            }
    }
}

/// The filters' dialog by the field, which keeps the caret: beside the sidebar, so the sessions it leaves stay in sight; under
/// the field where the window has one column.
struct SessionFilterPanel: View {
    let model: SessionFilterModel
    @Environment(\.theme) private var theme

    var body: some View {
        GeometryReader { window in
            if let page = model.page {
                let place = place(in: window)
                switch model.presentation {
                // A press on what it's over closes it; the sidebar's own go on working.
                case .floating:
                    Color.clear.contentShape(Rectangle())
                        .onTapGesture { model.closeDialog() }
                        .padding(.leading, place.minX)
                        .accessibilityHidden(true)
                case .sheet: EmptyView()
                }
                SessionFilterPages(model: model, page: page, room: window.size.height - place.minY - Self.chrome)
                    .menuSurface(width: place.width)
                    .offset(x: place.minX, y: place.minY)
            }
        }
    }

    /// Its head's and footer's height, and a margin under it.
    private static let chrome: CGFloat = 96

    private func place(in window: GeometryProxy) -> CGRect {
        let frame = window.frame(in: .global)
        let field = model.place.offsetBy(dx: -frame.minX, dy: -frame.minY)
        switch model.presentation {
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
}

/// The dialog in a sheet, which the button opens where the window has one column, as a prompt box's settings are in theirs: a
/// row per filter with what's chosen in it, which pushes a page of its values to check. The pages are the model's
/// (`SessionFilterInput.Page`), so the keys go through them too.
struct SessionFilterSheet: View {
    let model: SessionFilterModel
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        NavigationStack(path: path) {
            PitonSheetPage(title: "Filters", done: model.closeDialog) {
                if model.filter.isOn {
                    Button("Clear") { model.clear() }
                        .buttonStyle(PitonButton(.ghost, role: .quiet))
                        .fixedSize()
                }
            } content: {
                filters
            }
            .modifier(SheetKeys(searches: false, press: model.press))
            .navigationDestination(for: SessionCriterion.Kind.self) { kind in
                SessionFilterValuesPage(model: model, kind: kind).pushedPage()
            }
        }
        .pitonSheet(height: .fraction(0.6))
    }

    /// The page the model is on; the system's way back is the model's.
    private var path: Binding<[SessionCriterion.Kind]> {
        Binding(
            get: { if case .values(let kind, _) = model.page { [kind] } else { [] } },
            set: { if $0.isEmpty { model.back() } })
    }

    private var filters: some View {
        let choices = model.choices(model.filter)
        return PitonSection(
            footer: actions.sessionList.filtered.map { "\($0.count.shown) of \($0.count.total) sessions" }
        ) {
            ForEach(SessionCriterion.Kind.allCases, id: \.self) { kind in
                PitonSettingRow(
                    kind.name, symbol: kind.symbol, navigation: choices.summary(kind)?.text ?? "Any"
                ) { model.open(kind) }
                .modifier(KeysRow(on: model.page == .filters(kind)))
            }
        }
    }
}

/// A filter's values in the sheet, each with how many sessions it would show.
private struct SessionFilterValuesPage: View {
    @Bindable var model: SessionFilterModel
    let kind: SessionCriterion.Kind
    /// The values as they were last: the page still shows as it slides away, when the model is on another.
    @State private var last: SessionFilterList?
    @FocusState private var searching: Bool
    @Environment(\.theme) private var theme

    private var open: SessionFilterList? {
        if case .values(kind, let list) = model.page { list } else { nil }
    }

    var body: some View {
        let list = open ?? last
        ScrollViewReader { proxy in
            Group {
                if let list, list.isLong {
                    PitonPage(kind.name) {
                        search
                    } content: {
                        values(list)
                    }
                } else {
                    PitonPage(kind.name) { if let list { values(list) } }
                }
            }
            .onChange(of: list?.highlighted?.id) { _, id in proxy.scrollTo(id) }
        }
        .modifier(SheetKeys(searches: list?.isLong == true, press: model.press))
        .onChange(of: open, initial: true) { _, open in if let open { last = open } }
        #if os(iOS)
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    if !model.filter.chosen(kind).isEmpty {
                        Button("Reset") { model.clear(kind) }
                        .buttonStyle(PitonButton(.ghost, role: .accent))
                        .fixedSize()
                    }
                }
                .sharedBackgroundVisibility(.hidden)
            }
        #endif
    }

    @ViewBuilder private func values(_ list: SessionFilterList) -> some View {
        if list.rows.isEmpty {
            Text("No \(kind.name.lowercased()) with that name")
                .font(theme.typography.content(.settings(.text)))
                .foregroundStyle(theme.dim)
                .frame(maxWidth: .infinity)
        } else {
            PitonSection {
                ForEach(Array(list.rows.enumerated()), id: \.element.id) { index, row in
                    self.row(row).modifier(KeysRow(on: index == list.index)).id(row.id)
                }
            }
        }
    }

    @ViewBuilder private func row(_ row: SessionFilterList.Row) -> some View {
        switch row {
        case .value(let choice):
            let on = model.filter.has(choice.criterion)
            let flag = model.flagColor(choice.criterion)
            PitonSettingRow(
                choice.name, symbol: flag == nil ? nil : .system("flag.fill"),
                trailing: SettingTrailing<EmptyView>.choice(chosen: on, detail: "\(choice.count)") {
                    model.click(choice.criterion)
                }
            )
            .symbolColor(flag.map(theme.color))
            .opacity(choice.count == 0 && !on ? 0.6 : 1)
            .accessibilityAddTraits(on ? .isSelected : [])
        case .search(let text):
            PitonSettingRow(
                "Search sessions for “\(text)”", symbol: .system("magnifyingglass"),
                trailing: SettingTrailing<EmptyView>.action(.accent) { model.searchAsText() })
        }
    }

    private var search: some View {
        PitonSearchField(placeholder: "Search", text: $model.query, focus: $searching, equals: true)
            .searchText()
            .onSubmit { if PhysicalKeys.present { model.press(.enter) } }
            .fieldKeys(model.press)
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.s)
            .pitonShape(.m, fill: theme.raised)
            .contentShape(Rectangle())
            .onTapGesture { searching = true }
            .task {
                // Touch alone: the list first, not a keyboard over it.
                guard PhysicalKeys.present else { return }
                await Task.yield()
                searching = true
            }
    }
}

/// The row of a sheet's section the keys are on, where there's a keyboard.
private struct KeysRow: ViewModifier {
    let on: Bool
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content.background(
            on && PhysicalKeys.present ? theme.color("row.selected.background") : .clear, in: PitonShape(.l, in: theme))
    }
}

extension SessionCriterion.Kind {
    fileprivate var symbol: PitonSymbol {
        switch self {
        case .project: .system("folder")
        case .agent: .robot
        case .stage: .system("circle.lefthalf.filled")
        case .flag: .system("flag")
        case .unread: .system("bell.badge")
        case .draft: .system("square.and.pencil")
        case .lastActivity: .system("clock")
        }
    }
}

extension SessionFilterModel {
    /// A flag's own color, which tells it apart from a stage of the same name.
    fileprivate func flagColor(_ criterion: SessionCriterion) -> String? {
        guard case .flag(.kind(let key)) = criterion else { return nil }
        return flagKinds.first { $0.key == key }?.color.token
    }
}

/// The keys of the dialog in a sheet, which is outside the window's hidden shortcuts: its content takes the focus itself, as a
/// menu does, on a page without a search field.
private struct SheetKeys: ViewModifier {
    let searches: Bool
    let press: (KeyChord) -> Bool
    @FocusState private var focused: Bool

    func body(content: Content) -> some View {
        content
            .focusable(!searches && PhysicalKeys.present)
            .focusEffectDisabled()
            .focused($focused)
            .fieldKeys(press)
            .onKeyPress(.return) { press(KeyChord(.return)) ? .handled : .ignored }
            .task(id: searches) {
                guard !searches, PhysicalKeys.present else { return }
                // The content joins the sheet's window a moment after it appears.
                try? await Task.sleep(for: .milliseconds(60))
                focused = true
            }
    }
}

/// The dialog's pages by the field. Saved presets would come first on the page of every filter.
private struct SessionFilterPages: View {
    let model: SessionFilterModel
    let page: SessionFilterInput.Page
    /// The height there is for a page's values.
    let room: CGFloat
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            switch page {
            case .filters(let highlighted): filters(highlighted)
            case .values(let kind, let list):
                head(kind)
                SessionFilterRows(list: list, kind: kind, model: model, room: room)
            }
            PitonDivider(weight: .separator)
            footer
        }
    }

    private func filters(_ highlighted: SessionCriterion.Kind) -> some View {
        let choices = model.choices(model.filter)
        return VStack(alignment: .leading, spacing: 0) {
            ForEach(SessionCriterion.Kind.allCases, id: \.self) { kind in
                let summary = choices.summary(kind)
                Button {
                    model.open(kind)
                } label: {
                    PitonRow(kind.name, selected: PhysicalKeys.present && kind == highlighted) {
                        Text(summary?.text ?? "Any")
                            .font(theme.typography.content(.menuRow(.detail)))
                            .foregroundStyle(summary == nil ? theme.dim : theme.accent.fg)
                            .lineLimit(1)
                        Image(systemName: "chevron.right")
                            .font(.system(size: theme.typography.points(.caption), weight: .semibold))
                            .foregroundStyle(theme.dim)
                    }
                    .text(RowText.filters(model.presentation))
                }
                .buttonStyle(.plain)
                .focusable(false)
            }
        }
        .padding(.vertical, theme.length("row.inset"))
    }

    /// The way back to every filter, named after the one it's on.
    private func head(_ kind: SessionCriterion.Kind) -> some View {
        HStack(spacing: theme.space.s) {
            Button {
                model.back()
            } label: {
                HStack(spacing: theme.space.s) {
                    Image(systemName: "chevron.left")
                        .font(.system(size: theme.typography.points(.caption), weight: .semibold))
                        .foregroundStyle(theme.dim)
                    Text(kind.name).foregroundStyle(theme.text)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(PitonButton(.bare, role: .quiet))
            .accessibilityLabel("Back to All Filters")
            Spacer(minLength: 0)
            if !model.filter.chosen(kind).isEmpty {
                Button("Reset") { model.clear(kind) }.buttonStyle(PitonButton(.bare))
            }
        }
        .focusable(false)
        .font(theme.typography.content(.menuRow(.title)))
        .padding(.horizontal, theme.space.m)
        .padding(.top, theme.space.m)
        .padding(.bottom, theme.space.xs)
    }

    private var footer: some View {
        HStack(spacing: theme.space.m) {
            if PhysicalKeys.present {
                switch page {
                case .filters: PitonKeyHint(KeyChord(.escape), "close")
                case .values:
                    PitonKeyHint(KeyChord(.tab), "check")
                    PitonKeyHint(KeyChord(.escape), "back")
                }
            }
            Spacer(minLength: 0)
            HStack(spacing: theme.space.s) {
                Button("Clear") { model.clear() }
                    .buttonStyle(PitonButton(.ghost, role: .quiet, size: .s))
                    .disabled(!model.filter.isOn)
                Button("Done") { model.closeDialog() }.buttonStyle(PitonButton(.filled, size: .s))
            }
        }
        .focusable(false)
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
    }
}
