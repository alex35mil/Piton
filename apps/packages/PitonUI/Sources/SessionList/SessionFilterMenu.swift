import PitonKit
import SwiftUI

/// A filter's values to check, each with how many sessions it would show. The highlighted one has Enter's key while Enter
/// would take it.
private struct SessionFilterRows: View {
    let list: SessionFilterList
    let kind: SessionCriterion.Kind
    let model: SessionFilterModel
    /// The height there is for them; nil: they fill what they're given, and scroll in it.
    let room: CGFloat?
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
                if let color = flag(choice.criterion) {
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

    private var height: CGFloat? {
        room.map { room in
            let rows = RowMetrics(theme: theme, text: RowText.filters(model.presentation)).height(
                rows: theme.number("picker.rows.max"))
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

/// The dialog in a sheet, which the button opens where the window has one column.
struct SessionFilterSheet: View {
    let model: SessionFilterModel
    @Environment(\.theme) private var theme

    var body: some View {
        if let page = model.page {
            SessionFilterPages(model: model, page: page, room: nil)
                // Under the sheet's grabber, which takes the touches around it.
                .padding(.top, theme.space.xl)
                .background(theme.overlay)
                .modifier(SheetKeys(searches: searches(page), press: model.press))
        }
    }

    /// Whether the page has a search field, which has the keys then.
    private func searches(_ page: SessionFilterInput.Page) -> Bool {
        switch page {
        case .filters: false
        case .values(_, let list): list.isLong
        }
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

/// The dialog's pages, by the field or in a sheet. Saved presets would come first on the page of every filter.
private struct SessionFilterPages: View {
    @Bindable var model: SessionFilterModel
    let page: SessionFilterInput.Page
    /// The height there is for a page's values; nil: in a sheet, whose height they fill.
    let room: CGFloat?
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions
    @FocusState private var searching: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            switch page {
            case .filters(let highlighted):
                if model.sheet != nil {
                    Text("Filters")
                        .font(theme.typography.content(.headline))
                        .foregroundStyle(theme.text)
                        .padding(.horizontal, theme.space.l)
                        .padding(.vertical, theme.space.s)
                }
                filters(highlighted)
                if model.sheet != nil { Spacer(minLength: 0) }
            case .values(let kind, let list):
                head(kind)
                if model.sheet != nil, list.isLong { search(kind) }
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

    private func search(_ kind: SessionCriterion.Kind) -> some View {
        PitonSearchField(
            placeholder: "Find \(kind.name.lowercased())", text: $model.query, focus: $searching, equals: true
        )
        .searchText()
        .onSubmit { if PhysicalKeys.present { model.press(.enter) } }
        .fieldKeys(model.press)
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

    private var footer: some View {
        HStack(spacing: theme.space.m) {
            if model.sheet != nil {
                if let count = actions.sessionList.filtered?.count {
                    Text("\(count.shown) of \(count.total)")
                        .font(theme.typography.data(.caption))
                        .foregroundStyle(theme.dim)
                }
            } else if PhysicalKeys.present {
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
