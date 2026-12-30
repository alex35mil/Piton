import PitonKit
import SwiftUI

/// Work the Work widget names beside the session's own (a blocker, blocked work, an Epic's Task, a History item), and what
/// its row says and opens. A session counts while the list has it, so one that's archived or deleted meanwhile is none: the
/// row then shows the work's stage and opens the tracker.
struct LinkedWorkState {
    /// The listed session on it.
    let session: SessionEntry?
    /// Where it stands: its session's word as the list has it, but for a stopped one its stage; nil for open work nothing is
    /// known of.
    let word: String?
    let role: Role

    init(_ work: SessionContext.LinkedWork, listed: (SessionKey) -> SessionEntry?, labels: StatusLabels) {
        let session = work.session.flatMap(listed).flatMap { $0.isLeaving ? nil : $0 }
        self.session = session
        let stage = work.stage.map(labels.word)
        if let session {
            word = session.isStopped ? stage ?? labels.word(session) : labels.word(session)
            role = session.state.role
        } else {
            word = stage
            role = .quiet
        }
    }
}

extension SessionEntry {
    /// Its worker is being deleted, or couldn't be.
    fileprivate var isLeaving: Bool {
        switch state {
        case .deleting, .deleteFailed, .clearFailed: true
        case .creating, .live, .failed, .stopped: false
        }
    }
}

extension SessionState {
    /// The role of its word's chip: the list's color for it.
    var role: Role {
        switch self {
        case .live(let live):
            switch live.status {
            case .working: .accent
            case .needsInput: .warning
            case .stopping: .danger
            case .idle: .quiet
            }
        case .creating: .accent
        case .failed, .deleting, .deleteFailed, .clearFailed: .danger
        case .stopped: .quiet
        }
    }
}

/// A row for linked work: its reference and title, a note before its chip, and where it leads.
struct LinkedWorkRow<Note: View>: View {
    let work: SessionContext.LinkedWork
    /// After its title: a child's pull request.
    var more: String?
    /// The current item in History: lit as such, in place of its word.
    var current = false
    @ViewBuilder var note: () -> Note
    @Environment(ActionHandler.self) private var actions
    @Environment(\.statusLabels) private var labels
    @Environment(\.theme) private var theme

    var body: some View {
        let state = LinkedWorkState(work, listed: { actions.store.entry($0) }, labels: labels)
        let detail = [work.reference == nil ? nil : work.title, more].compactMap { $0 }.joined(separator: " · ")
        PitonWidgetRow(
            work.reference ?? work.title, detail: detail.isEmpty ? nil : detail, link: link(state.session), indent: true
        ) {
            HStack(spacing: theme.space.s) {
                note()
                if current {
                    PitonChip("Now", role: .accent)
                } else if let word = state.word {
                    PitonChip(word, role: state.role)
                }
            }
        }
    }

    private func link(_ session: SessionEntry?) -> PitonWidgetLink? {
        guard let session else { return work.url.map(PitonWidgetLink.outside) }
        return .inside(open: { actions.show(actions.screen(of: session.key)) }, page: work.url)
    }
}

extension LinkedWorkRow where Note == EmptyView {
    init(work: SessionContext.LinkedWork, more: String? = nil) {
        self.init(work: work, more: more) { EmptyView() }
    }
}
