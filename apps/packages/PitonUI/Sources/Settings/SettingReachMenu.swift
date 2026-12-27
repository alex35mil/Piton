import PitonKit
import SwiftUI

/// A setting's scope at the end of its row: one icon saying where its value applies, which opens a menu of where it can
/// apply instead. Host and project settings: Shared (in the file dotfiles keep) or Local (this host only). Client
/// settings: every device, or this device's sections; other devices' values are listed, each removable. The icon is dim
/// while the value is the shared one, and lit when this row's differs. A setting no file sets has nothing to move
/// (`SettingReach`), so its icon is a mark, not a button, and its tooltip says why. The menu opens over the window below the icon, as a select's does (`WindowMenu`):
/// Piton's menu, with no system chrome around it.
struct SettingReachMenu: View {
    let store: Store
    let setting: Setting
    @State private var saving = false
    /// The icon's frame in the window: the menu opens below it.
    @State private var frame: CGRect = .zero
    /// The menu this icon opened, while it's the window's.
    @State private var shownID: UUID?
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        let reach = SettingReach(setting, on: ClientDevice.current)
        if reach.options.isEmpty && reach.elsewhere.isEmpty {
            icon(reach.current).nothingSetReach()
        } else {
            button(reach)
        }
    }

    private func icon(_ source: SettingReach.Source) -> some View {
        Group {
            if saving {
                PitonSpinner(.inline, tone: .muted, label: "Saving")
            } else {
                Self.symbol(source).view(size: size(source))
            }
        }
        .foregroundStyle(color(source))
        .frame(width: PitonSettingRow<EmptyView, EmptyView>.scopeWidth, height: 24)
        .background {
            if lit(source) {
                PitonShape(.s, in: theme).fill(color(source).opacity(0.14))
            }
        }
        .contentShape(Rectangle())
    }

    /// The dot of a value nothing sets, against the other icons.
    static let unsetScale: CGFloat = 0.35

    /// A small dot while nothing sets the value: quiet, and nothing to press.
    private func size(_ source: SettingReach.Source) -> CGFloat {
        let points = theme.typography.points(.settings(.text))
        return switch source {
        case .unset: points * Self.unsetScale
        case .file, .section: points
        }
    }

    private func button(_ reach: SettingReach) -> some View {
        Button {
            show(reach)
        } label: {
            icon(reach.current)
        }
        .buttonStyle(PitonButton(.bare, role: .quiet))
        .pitonTooltip(Self.name(reach.current))
        .accessibilityLabel("Applies to: \(Self.name(reach.current))")
        .disabled(saving)
        .onGeometryChange(for: CGRect.self) {
            $0.frame(in: .global)
        } action: {
            frame = $0
            if isShown { actions.menu?.anchor = $0 }
        }
    }

    private var isShown: Bool { shownID != nil && actions.menu?.id == shownID }

    private func show(_ reach: SettingReach) {
        let menu = WindowMenu(anchor: frame, side: .below, content: AnyView(menu(reach)))
        shownID = menu.id
        actions.menu = menu
    }

    private func close() {
        if isShown { actions.menu = nil }
        shownID = nil
    }

    private func menu(_ reach: SettingReach) -> some View {
        var entries = reach.options.map { option in
            MenuEntry(
                id: option.id, title: Self.name(option.source), subtitle: Self.detail(option.source),
                systemImage: Self.systemImage(option.source), section: .titled("Applies To"),
                chosen: option.source == reach.current, run: { choose(option.value, option.target) })
        }
        entries += reach.elsewhere.map { other in
            let name = Self.name(.section(other.section))
            // A broader section also covers this device, shadowed here: removing it changes the other devices it covers.
            let (title, group) =
                switch other.relation {
                case .broader: ("Remove \(name) Value", "Also Set, Overridden Here")
                case .otherDevices: ("Remove \(name) Value", "Set for Other Devices")
                }
            return MenuEntry(
                id: "elsewhere.\(other.section.rawValue)", title: title,
                subtitle: setting.valueType.text(other.value), systemImage: Self.systemImage(.section(other.section)),
                role: .danger, section: .titled(group), run: { choose(.null, other.removal) })
        }
        return PitonMenuList(
            entries: entries, title: setting.title, search: .never, width: .fitting(min: 220, max: 340),
            close: close)
    }

    private func choose(_ value: JSON, _ target: SettingTarget) {
        close()
        saving = true
        Task {
            _ = await store.setSetting(setting.scope, setting.key, to: value, target: target)
            saving = false
        }
    }

    private func lit(_ source: SettingReach.Source) -> Bool {
        switch source {
        case .unset, .file(.shared), .section(.default): false
        case .file(.local), .section(.mac), .section(.mobile), .section(.iphone), .section(.ipad): true
        }
    }

    private func color(_ source: SettingReach.Source) -> Color {
        switch source {
        case .unset, .file(.shared), .section(.default): theme.dim
        case .file(.local): theme.warning.fg
        case .section(.mac), .section(.mobile), .section(.iphone), .section(.ipad): theme.accent.fg
        }
    }

    /// Where a value applies, by its symbol: a filled card for the shared file, an outlined one for the local one, each
    /// device's own; a dot while nothing sets it, as on most rows.
    static func symbol(_ source: SettingReach.Source) -> PitonSymbol {
        .system(systemImage(source))
    }

    static func systemImage(_ source: SettingReach.Source) -> String {
        switch source {
        case .unset: "circle.fill"
        case .file(.shared): "inset.filled.rectangle.portrait"
        case .file(.local): "rectangle.portrait"
        case .section(.default): "macbook.and.iphone"
        case .section(.mac): "desktopcomputer"
        case .section(.mobile): "ipad.and.iphone"
        case .section(.iphone): "iphone"
        case .section(.ipad): "ipad"
        }
    }

    static func name(_ source: SettingReach.Source) -> String {
        switch source {
        case .unset: "Default"
        case .file(.shared): "Shared"
        case .file(.local): "Local"
        case .section(.default): "All Devices"
        case .section(.mac): "Mac"
        case .section(.mobile): "iPhone and iPad"
        case .section(.iphone): "iPhone"
        case .section(.ipad): "iPad"
        }
    }

    static func detail(_ source: SettingReach.Source) -> String? {
        switch source {
        case .unset: nil
        case .file(.shared): "In the file your dotfiles keep"
        case .file(.local): "On this host only"
        case .section(.default): "Same on every device"
        case .section(.mac), .section(.mobile), .section(.iphone), .section(.ipad): nil
        }
    }
}

/// A setting's scope on its own page (`SettingPage`): where its value applies, as choices, and the values other device
/// sections set, each removable: what the row's menu (`SettingReachMenu`) offers, in full.
struct SettingReachSections: View {
    let store: Store
    let setting: Setting
    @State private var saving = false

    var body: some View {
        let reach = SettingReach(setting, on: ClientDevice.current)
        Group {
            // While no file sets the value there's nothing to move, so nothing to choose.
            if !reach.options.isEmpty {
                PitonSection("Applies To") {
                    ForEach(reach.options) { option in
                        let chosen = option.source == reach.current
                        PitonSettingRow(
                            SettingReachMenu.name(option.source), status: SettingReachMenu.detail(option.source),
                            symbol: SettingReachMenu.symbol(option.source),
                            trailing: .choice(chosen: chosen) {
                                if !chosen { send(option.value, option.target) }
                            })
                    }
                }
            }
            elsewhere("Also Set, Overridden Here", reach.elsewhere.filter { $0.relation == .broader })
            elsewhere("Set for Other Devices", reach.elsewhere.filter { $0.relation == .otherDevices })
        }
        .disabled(saving)
    }

    @ViewBuilder private func elsewhere(_ title: String, _ others: [SettingReach.Elsewhere]) -> some View {
        if !others.isEmpty {
            PitonSection(title) {
                ForEach(others) { other in
                    let source = SettingReach.Source.section(other.section)
                    PitonSettingRow(
                        SettingReachMenu.name(source), status: setting.valueType.text(other.value),
                        symbol: SettingReachMenu.symbol(source),
                        trailing: .control(
                            Button("Remove") { send(.null, other.removal) }
                                .buttonStyle(PitonButton(.outline, role: .danger, size: .s))
                                .accessibilityLabel("Remove \(SettingReachMenu.name(source)) Value")))
                }
            }
        }
    }

    private func send(_ value: JSON, _ target: SettingTarget) {
        saving = true
        Task {
            _ = await store.setSetting(setting.scope, setting.key, to: value, target: target)
            saving = false
        }
    }
}

extension View {
    /// The scope column's mark for a value no file sets: what it says, for VoiceOver and in its tooltip.
    fileprivate func nothingSetReach() -> some View {
        let nothingSet = "Default value. Change it to choose where it applies."
        return accessibilityElement()
            .accessibilityLabel("Applies to: \(SettingReachMenu.name(.unset))")
            .accessibilityHint(nothingSet)
            // On touch, which has no hover, a tap shows it.
            .pitonTooltip(nothingSet, tap: .containerClicks)
    }
}

extension SettingRowScope where Icon == SettingReachMenu {
    /// A setting's scope: its icon's menu on a row, its sections on its page, when a file sets a value to move or
    /// remove.
    @MainActor init(_ setting: Setting, store: Store) {
        let reach = SettingReach(setting, on: ClientDevice.current)
        self.init(
            icon: { SettingReachMenu(store: store, setting: setting) },
            sections: reach.options.isEmpty && reach.elsewhere.isEmpty
                ? nil : { AnyView(SettingReachSections(store: store, setting: setting)) })
    }
}

/// One entry's scope on its own page: Shared or Local, as choices. Moving it goes back to the list, where it's then the
/// other file's entry.
private struct EntryReachSections: View {
    let placement: SettingPlacement
    let move: (SettingPlacement) -> (() -> Void)?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        PitonSection("Applies To") {
            ForEach([SettingPlacement.shared, .local], id: \.self) { file in
                let source = SettingReach.Source.file(file)
                let run = file == placement ? nil : move(file)
                PitonSettingRow(
                    SettingReachMenu.name(source),
                    status: run == nil && file != placement ? "Already set there" : SettingReachMenu.detail(source),
                    symbol: SettingReachMenu.symbol(source),
                    trailing: .choice(chosen: file == placement) {
                        guard let run else { return }
                        run()
                        dismiss()
                    })
            }
        }
    }
}

extension SettingRowScope where Icon == EntryReachMenu {
    /// An entry's scope: its icon's menu on a row, its choices on its page. No `placement`: a default entry no file sets.
    @MainActor init(
        entry title: String, placement: SettingPlacement?, move: @escaping (SettingPlacement) -> (() -> Void)?
    ) {
        self.init(
            icon: { EntryReachMenu(title: title, placement: placement, move: move) },
            sections: placement.map { placement in
                { AnyView(EntryReachSections(placement: placement, move: move)) }
            })
    }
}

/// One entry's scope at the end of its row, for a setting whose entries each keep their own file: Shared (a filled card)
/// or Local (an outlined one), and a menu to move the entry to the other file; the dot of a default no file sets. `move` is nil when it can't move (the
/// other file has the same entry).
struct EntryReachMenu: View {
    let title: String
    let placement: SettingPlacement?
    let move: (SettingPlacement) -> (() -> Void)?
    @State private var frame: CGRect = .zero
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        if let placement {
            button(placement)
        } else {
            SettingReachMenu.symbol(.unset).view(
                size: theme.typography.points(.settings(.text)) * SettingReachMenu.unsetScale
            )
            .foregroundStyle(theme.dim)
            .frame(width: PitonSettingRow<EmptyView, EmptyView>.scopeWidth, height: 24)
            .contentShape(Rectangle())
            .nothingSetReach()
        }
    }

    private func button(_ placement: SettingPlacement) -> some View {
        let source = SettingReach.Source.file(placement)
        return Button(action: show) {
            SettingReachMenu.symbol(source).view(size: theme.typography.points(.settings(.text)))
                .foregroundStyle(placement == .local ? theme.warning.fg : theme.dim)
                .frame(width: PitonSettingRow<EmptyView, EmptyView>.scopeWidth, height: 24)
                .background {
                    if placement == .local {
                        PitonShape(.s, in: theme).fill(theme.warning.fg.opacity(0.14))
                    }
                }
                .contentShape(Rectangle())
        }
        .buttonStyle(PitonButton(.bare, role: .quiet))
        .pitonTooltip(SettingReachMenu.name(source))
        .accessibilityLabel("\(title) applies to: \(SettingReachMenu.name(source))")
        .onGeometryChange(for: CGRect.self) {
            $0.frame(in: .global)
        } action: {
            frame = $0
        }
    }

    private func show() {
        let entries = [SettingPlacement.shared, .local].map { file in
            let source = SettingReach.Source.file(file)
            let run = file == placement ? nil : move(file)
            return MenuEntry(
                id: file.rawValue, title: SettingReachMenu.name(source),
                subtitle: run == nil && file != placement ? "Already set there" : SettingReachMenu.detail(source),
                systemImage: SettingReachMenu.systemImage(source), section: .titled("Applies To"),
                chosen: file == placement,
                run: {
                    actions.menu = nil
                    run?()
                })
        }
        let list = PitonMenuList(
            entries: entries, title: title, search: .never, width: .fitting(min: 220, max: 340),
            close: { actions.menu = nil })
        actions.menu = WindowMenu(anchor: frame, side: .below, content: AnyView(list))
    }
}

/// The notes under a setting's label: its warning and a pending restart, from the daemon.
struct SettingRowNotes {
    let notes: [SettingNote]

    init(_ setting: Setting) {
        var notes: [SettingNote] = []
        if let warning = setting.warning { notes.append(.warning(warning)) }
        switch setting.applies {
        case .restart(pending: true): notes.append(.restartPending)
        case .restart(pending: false), .live: break
        }
        self.notes = notes
    }
}

extension PitonSettingRow where Scope == SettingReachMenu {
    /// A setting's row: its title, description, warning, and pending restart from the daemon, with its scope.
    /// `description` replaces the daemon's; `status` is what it's doing now (keep-awake); `notes` adds what only this
    /// device knows (a font it doesn't have). Its page has Reset while a file sets it; `resetTitle` puts it on a regular
    /// row too, and `reset` replaces what it does.
    init(
        _ setting: Setting, store: Store, description: String? = nil, status: String? = nil,
        notes extra: [SettingNote] = [], trailing: SettingTrailing<Control>, resetTitle: String? = nil,
        reset: (() -> Void)? = nil
    ) {
        let notes = SettingRowNotes(setting).notes + extra
        let elsewhere = SettingReach(setting, on: ClientDevice.current).elsewhere.map {
            (symbol: SettingReachMenu.symbol(.section($0.section)), value: setting.valueType.text($0.value))
        }
        var action = SettingReset(setting, store: store)
        if let resetTitle, let set = action {
            action = SettingReset(title: resetTitle, onRow: true, run: set.run)
        }
        if let reset, let set = action {
            action = SettingReset(title: set.title, onRow: set.onRow, run: reset)
        }
        self.init(
            setting.title, description: description ?? setting.description, status: status, notes: notes,
            elsewhere: elsewhere, trailing: trailing, reset: action, scope: SettingRowScope(setting, store: store))
    }
}

extension SettingReset {
    /// Removes the value in effect here (`SettingReach.reset`); nil when there's none to remove.
    @MainActor init?(_ setting: Setting, store: Store) {
        guard let target = SettingReach(setting, on: ClientDevice.current).reset else { return nil }
        self.init {
            Task { await store.setSetting(setting.scope, setting.key, to: .null, target: target) }
        }
    }
}
