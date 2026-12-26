import PitonKit
import SwiftUI

/// The model control's open dialog: where it is (the overview, or one setting's list), the overview's highlight, and the
/// keys the menu list doesn't take. The overview has a row per agent (a cell per setting), then a chat's default, then
/// the profiles; a setting's list is a `PitonMenuList` of its options. One instance per opening; keyboard, pointer, and touch change the
/// same state.
///
/// Keys: on the overview ↑↓ move between rows, ←→ between an agent's cells, ↩ opens the cell's list, and on a profile
/// applies it and closes. In a list (the menu list's own keys) ↑↓ move, typing searches models, ↩ picks and returns to
/// the overview, ⌘↩ picks and closes; here, ← (with nothing typed) and Esc go back. Esc on the overview and ⌘W close.
@MainActor @Observable
final class ModelDialog: OverlayKeys {
    /// Where the dialog is.
    enum Place: Equatable {
        case overview
        case list(ModelMenu.Spot)
    }

    /// Where the overview's highlight is: an agent's cell, a chat's default, or a profile.
    enum Focus: Equatable {
        case cell(ModelMenu.Spot)
        case followedDefault
        case profile(String)
    }

    private(set) var place: Place
    /// The overview's highlight; kept while a list is open, so going back lands where it left.
    private(set) var focus: Focus = .cell(ModelMenu.Spot(agent: .main, setting: .model))
    /// The open list's search: ← goes back only while it's empty.
    var query = ""
    /// The prompt as it is now: nil while the list loads.
    var menu: ModelMenu? {
        didSet { clampFocus() }
    }
    /// The window menu showing it: the control compares it with the window's to know it's still open.
    @ObservationIgnored var menuID: UUID?
    @ObservationIgnored private let choose: (ModelPick) -> Void
    /// Has the chat follow the configured default.
    @ObservationIgnored private let follow: () -> Void
    @ObservationIgnored private let close: () -> Void

    init(
        place: Place, menu: ModelMenu?, choose: @escaping (ModelPick) -> Void, follow: @escaping () -> Void = {},
        close: @escaping () -> Void
    ) {
        self.place = place
        self.menu = menu
        self.choose = choose
        self.follow = follow
        self.close = close
        switch place {
        case .overview: break
        case .list(let spot): focus = .cell(spot)
        }
        clampFocus()
    }

    // MARK: The overview

    /// The overview's stops in order: each agent's cells by row, then a chat's default, then the profiles.
    private var rows: [[Focus]] {
        guard let menu else { return [] }
        let agents = menu.agents.map { agent in
            menu.settings(agent).map { Focus.cell(ModelMenu.Spot(agent: agent, setting: $0)) }
        }
        let followed: [[Focus]] = menu.followedDefault == nil ? [] : [[.followedDefault]]
        return agents + followed + menu.profiles.map { [Focus.profile($0.id)] }
    }

    private var row: Int { rows.firstIndex { $0.contains(focus) } ?? 0 }

    /// Moves the overview's highlight by rows (↑↓), keeping the cell's column where the next row has one.
    func moveRow(_ offset: Int) {
        let rows = rows
        guard !rows.isEmpty else { return }
        let column = rows[row].firstIndex(of: focus) ?? 0
        let next = rows[min(max(row + offset, 0), rows.count - 1)]
        focus = next[min(column, next.count - 1)]
    }

    /// Moves between an agent's cells (←→).
    func moveCell(_ offset: Int) {
        let cells = rows.isEmpty ? [] : rows[row]
        guard let index = cells.firstIndex(of: focus) else { return }
        focus = cells[min(max(index + offset, 0), cells.count - 1)]
    }

    /// Runs the highlighted overview stop: a cell opens its list; the default or a profile applies and closes.
    func activate(_ focus: Focus) {
        self.focus = focus
        switch focus {
        case .cell(let spot): open(spot)
        case .followedDefault:
            guard let option = menu?.followedDefault, option.unavailable == nil else { return }
            follow()
            close()
        case .profile(let id):
            guard let profile = menu?.profiles.first(where: { $0.id == id }), profile.unavailable == nil else { return }
            choose(.profile(name: profile.title, choice: profile.choice))
            close()
        }
    }

    func open(_ spot: ModelMenu.Spot) {
        focus = .cell(spot)
        query = ""
        place = .list(spot)
    }

    // MARK: A setting's list

    /// Picks an option: back to the overview, or (`closing`, ⌘↩) closed.
    func pick(_ option: ModelMenu.Option, closing: Bool) {
        choose(.models(option.choice))
        if closing { close() } else { back() }
    }

    func back() {
        query = ""
        place = .overview
    }

    /// Closes the dialog.
    func dismiss() { close() }

    // MARK: Keys

    var chords: [KeyChord] {
        switch place {
        case .overview:
            [KeyChord(.up), KeyChord(.down), KeyChord(.left), KeyChord(.right), KeyChord(.return), KeyChord(.escape)]
        case .list: [KeyChord(.escape)] + (query.isEmpty ? [KeyChord(.left)] : [])
        }
    }

    func press(_ chord: KeyChord) -> Bool {
        guard chords.contains(chord) else { return false }
        switch place {
        case .overview:
            switch chord {
            case KeyChord(.up): moveRow(-1)
            case KeyChord(.down): moveRow(1)
            case KeyChord(.left): moveCell(-1)
            case KeyChord(.right): moveCell(1)
            case KeyChord(.return): activate(focus)
            default: close()
            }
        case .list: back()
        }
        return true
    }

    func isFocused(_ focus: Focus) -> Bool {
        switch place {
        case .overview: self.focus == focus
        case .list: false
        }
    }

    // MARK: Private

    /// A highlight the prompt no longer has (a Titles cell after a retry, a profile gone) moves to the first stop.
    private func clampFocus() {
        let rows = rows
        guard !rows.isEmpty, !rows.contains(where: { $0.contains(focus) }) else { return }
        focus = rows[0][0]
    }
}
