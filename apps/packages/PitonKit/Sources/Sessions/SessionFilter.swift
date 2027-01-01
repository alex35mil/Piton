import Foundation

/// One value of one of the session list's filters: what a row has, and what the user chose.
public enum SessionCriterion: Codable, Sendable, Hashable {
    case project(Project)
    case agent(AgentActivity)
    case stage(WorkStage)
    case flag(FlagChoice)
    case unread(ReadState)
    case draft(DraftState)
    case lastActivity(ActivityAge)

    /// A project by its number, with its name for when nothing in the list is its any more.
    public struct Project: Codable, Sendable, Hashable {
        public let id: ProjectID
        public let name: String

        public init(_ project: ProjectRef) {
            id = project.id
            name = project.name
        }

        public static func == (a: Self, b: Self) -> Bool { a.id == b.id }
        public func hash(into hasher: inout Hasher) { hasher.combine(id) }
    }

    /// What a session's agent is doing, whatever word its card shows.
    public enum AgentActivity: String, Codable, Sendable, Hashable, CaseIterable {
        case needsInput, failed, working, idle, stopped
    }

    public enum FlagChoice: Codable, Sendable, Hashable {
        case any
        /// A kind of flag, by its key.
        case kind(String)
        case none
    }

    public enum ReadState: String, Codable, Sendable, Hashable, CaseIterable {
        case unread, read
    }

    public enum DraftState: String, Codable, Sendable, Hashable, CaseIterable {
        case present, absent
    }

    /// When a conversation last moved: since midnight, in the 7 days before, or earlier.
    public enum ActivityAge: String, Codable, Sendable, Hashable, CaseIterable {
        case today, thisWeek, older

        init(_ at: UInt64, now: Date, calendar: Calendar) {
            let date = Date(timeIntervalSince1970: TimeInterval(at) / 1000)
            let midnight = calendar.startOfDay(for: now)
            let week = calendar.date(byAdding: .day, value: -7, to: midnight) ?? midnight
            self = date >= midnight ? .today : date >= week ? .thisWeek : .older
        }
    }

    /// The filters, in the order they're listed.
    public enum Kind: Sendable, Hashable, CaseIterable {
        case project, agent, stage, flag, unread, draft, lastActivity

        public var name: String {
            switch self {
            case .project: "Project"
            case .agent: "Agent"
            case .stage: "Stage"
            case .flag: "Flag"
            case .unread: "Unread"
            case .draft: "Draft"
            case .lastActivity: "Last Activity"
            }
        }

        /// Another word that finds it: a card's word is a status, whichever of the two it says.
        var alias: String? {
            switch self {
            case .agent: "status"
            case .project, .stage, .flag, .unread, .draft, .lastActivity: nil
            }
        }
    }

    public var kind: Kind {
        switch self {
        case .project: .project
        case .agent: .agent
        case .stage: .stage
        case .flag: .flag
        case .unread: .unread
        case .draft: .draft
        case .lastActivity: .lastActivity
        }
    }

    /// Whether its name says it all, with no need of the filter's.
    public var standsAlone: Bool {
        switch self {
        case .unread, .draft, .flag(.any), .flag(.none): true
        case .project, .agent, .stage, .flag(.kind), .lastActivity: false
        }
    }

    /// Whether it and `other`, of the same filter, can't both be chosen: choosing one takes the other's place.
    func excludes(_ other: SessionCriterion) -> Bool {
        switch self {
        case .unread, .draft: true
        case .flag(.any): true
        case .flag(.kind), .flag(.none): other == .flag(.any)
        case .project, .agent, .stage, .lastActivity: false
        }
    }
}

/// What narrows the session list: the values chosen in each filter, and text to look for. A row stays when it has one of the
/// values chosen in every filter that has any, and every word of the text.
public struct SessionFilter: Sendable, Hashable {
    /// In the order they were chosen.
    public private(set) var criteria: [SessionCriterion]
    public var text: String

    public init(_ criteria: [SessionCriterion] = [], text: String = "") {
        self.criteria = criteria
        self.text = text
    }

    /// Whether it narrows anything.
    public var isOn: Bool { !criteria.isEmpty || !words.isEmpty }

    /// The words looked for.
    public var words: [String] { text.split(whereSeparator: \.isWhitespace).map(String.init) }

    /// The filters with a value chosen, in the order they first got one.
    public var kinds: [SessionCriterion.Kind] {
        criteria.map(\.kind).reduce(into: []) { kinds, kind in if !kinds.contains(kind) { kinds.append(kind) } }
    }

    public func chosen(_ kind: SessionCriterion.Kind) -> [SessionCriterion] { criteria.filter { $0.kind == kind } }

    public func has(_ criterion: SessionCriterion) -> Bool { criteria.contains(criterion) }

    /// Chooses `criterion`, or lets go of it.
    public mutating func toggle(_ criterion: SessionCriterion) {
        if has(criterion) {
            criteria.removeAll { $0 == criterion }
        } else {
            criteria.removeAll { $0.kind == criterion.kind && criterion.excludes($0) }
            criteria.append(criterion)
        }
    }

    /// Makes `chosen` the values of `kind`.
    mutating func set(_ kind: SessionCriterion.Kind, to chosen: [SessionCriterion]) {
        let place = criteria.firstIndex { $0.kind == kind } ?? criteria.endIndex
        criteria.removeAll { $0.kind == kind }
        criteria.insert(contentsOf: chosen, at: min(place, criteria.endIndex))
    }

    public mutating func clear(_ kind: SessionCriterion.Kind) { criteria.removeAll { $0.kind == kind } }

    /// Lets go of the last value of the last filter that has any.
    mutating func removeLast() {
        guard let last = kinds.last.flatMap({ chosen($0).last }) else { return }
        toggle(last)
    }

    /// Without the values that only the host they were chosen on has: its projects.
    public mutating func leaveHost() {
        criteria.removeAll { $0.kind == .project }
    }

    /// Whether a row with these facts stays.
    func keeps(_ facts: SessionListFacts) -> Bool { misses(facts).isEmpty && facts.has(words) }

    /// The filters a row with these facts has none of the chosen values of.
    fileprivate func misses(_ facts: SessionListFacts) -> [SessionCriterion.Kind] {
        kinds.filter { kind in !chosen(kind).contains(where: facts.criteria.contains) }
    }
}

/// What the filters can know of one row of the session list.
struct SessionListFacts: Sendable, Hashable {
    let row: SessionListRow
    let project: ProjectRef
    /// Every value it has. A row that can't have a filter's (a draft's agent) has none of them, so that filter hides it.
    let criteria: Set<SessionCriterion>
    /// What a text is looked for in.
    let texts: [String]
    let unread: Bool
    let needsInput: Bool

    func has(_ words: [String]) -> Bool {
        words.allSatisfy { word in
            texts.contains { $0.range(of: word, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
        }
    }

    /// `parents`: the texts of the groups around it.
    init(_ session: SessionEntry, project: ProjectRef, in parents: [String], now: Date, calendar: Calendar) {
        self.init(
            .session(session.key), of: session, project: project,
            lastActivity: session.messageAt ?? session.createdAt, texts: [session.displayTitle] + parents, now: now,
            calendar: calendar)
    }

    /// A chat matches as its session does; one that never ran has only its project and its name.
    init(_ chat: ChatEntry, project: ProjectRef, in parents: [String], now: Date, calendar: Calendar) {
        let reference: String? = if case .parent(_, let item) = chat.subject { item.reference } else { nil }
        let texts = [chat.name, reference].compactMap { $0 } + parents
        guard let session = chat.session else {
            self.init(
                row: .chat(chat.chat), project: project, criteria: [.project(.init(project))],
                texts: texts + [project.name], unread: false, needsInput: false)
            return
        }
        self.init(
            .chat(chat.chat), of: session, project: project,
            lastActivity: chat.messageAt ?? session.createdAt, texts: texts, now: now, calendar: calendar)
    }

    init(_ draft: Draft, project: ProjectRef, now: Date, calendar: Calendar) {
        let item: SessionItem? = if case .newSession(let session) = draft.target { session.item } else { nil }
        self.init(
            row: .draft(draft.key), project: project,
            criteria: [
                .project(.init(project)), .draft(.present),
                .lastActivity(.init(draft.updatedAt, now: now, calendar: calendar)),
            ],
            texts: [draft.text.firstLine, item?.title, item?.reference, project.name].compactMap { $0 },
            unread: false, needsInput: false)
    }

    private init(
        _ row: SessionListRow, of session: SessionEntry, project: ProjectRef, lastActivity: UInt64, texts: [String],
        now: Date, calendar: Calendar
    ) {
        let agent = session.activity
        var criteria: Set<SessionCriterion> = [
            .project(.init(project)), .agent(agent), .unread(session.unread ? .unread : .read),
            .draft(session.draft == nil ? .absent : .present),
            .lastActivity(.init(lastActivity, now: now, calendar: calendar)),
        ]
        if let stage = session.stage { criteria.insert(.stage(stage)) }
        if let flag = session.flag {
            criteria.formUnion([.flag(.any), .flag(.kind(flag.key))])
        } else {
            criteria.insert(.flag(.none))
        }
        let worker: String? = if case .worker(let name) = session.checkout { name } else { nil }
        self.init(
            row: row, project: project, criteria: criteria,
            texts: texts
                + [
                    project.name, worker, session.item?.reference, session.flag?.name,
                    session.flag?.kind?.short, session.flag?.note,
                ].compactMap { $0 },
            unread: session.unread, needsInput: agent == .needsInput)
    }

    private init(
        row: SessionListRow, project: ProjectRef, criteria: Set<SessionCriterion>, texts: [String], unread: Bool,
        needsInput: Bool
    ) {
        self.row = row
        self.project = project
        self.criteria = criteria
        self.texts = texts
        self.unread = unread
        self.needsInput = needsInput
    }
}

extension SessionEntry {
    /// What its agent is doing, for the filter.
    fileprivate var activity: SessionCriterion.AgentActivity {
        switch state {
        case .live(let live):
            switch live.status {
            case .needsInput: .needsInput
            case .working: .working
            case .idle: .idle
            case .stopping: .stopped
            }
        case .creating: .working
        case .failed, .deleteFailed, .clearFailed: .failed
        case .stopped, .deleting: .stopped
        }
    }
}

/// What can be chosen in each filter: the values, their names, and how many rows each would leave.
public struct SessionFilterChoices: Sendable {
    public struct Choice: Sendable, Hashable, Identifiable {
        public let criterion: SessionCriterion
        public let name: String
        /// How many rows have it, of those the other filters and the text keep.
        public let count: Int

        public var id: SessionCriterion { criterion }
    }

    private let filter: SessionFilter
    private let counts: [SessionCriterion: Int]
    private let projects: [ProjectID: ProjectRef]
    private let labels: StatusLabels
    private let flags: [SessionFlagKind]
    private let current: ProjectID?

    /// `current`: the project of what's open, listed first.
    init(
        _ facts: [SessionListFacts], filter: SessionFilter, labels: StatusLabels, flags: [SessionFlagKind],
        current: ProjectID?
    ) {
        self.filter = filter
        self.labels = labels
        self.flags = flags
        self.current = current
        projects = Dictionary(facts.map { ($0.project.id, $0.project) }, uniquingKeysWith: { first, _ in first })
        let words = filter.words
        // Each row once: it counts for a value when it's kept by every filter but that value's own.
        counts = facts.reduce(into: [:]) { counts, row in
            let misses = filter.misses(row)
            guard misses.count <= 1, row.has(words) else { return }
            for criterion in row.criteria where misses.allSatisfy({ $0 == criterion.kind }) {
                counts[criterion, default: 0] += 1
            }
        }
    }

    public func count(_ criterion: SessionCriterion) -> Int { counts[criterion] ?? 0 }

    /// The values of `kind`, in the order a list opens with. A chosen one stays in it when nothing has it any more (a
    /// project without sessions, a removed flag): it can still be let go.
    public func choices(_ kind: SessionCriterion.Kind) -> [Choice] {
        values(kind).map { Choice(criterion: $0, name: name($0), count: count($0)) }
    }

    /// What's chosen in a filter, for its tag and its row: the first two values, and how many more.
    public struct Summary: Sendable, Hashable {
        public let text: String
        /// Whether the values say it all, with no need of the filter's name.
        public let standsAlone: Bool
    }

    public func summary(_ kind: SessionCriterion.Kind) -> Summary? {
        let chosen = filter.chosen(kind)
        guard !chosen.isEmpty else { return nil }
        let names = chosen.prefix(2).map(name).joined(separator: ", ")
        return Summary(
            text: chosen.count > 2 ? "\(names) +\(chosen.count - 2)" : names,
            standsAlone: chosen.allSatisfy(\.standsAlone))
    }

    public func name(_ criterion: SessionCriterion) -> String {
        switch criterion {
        case .project(let project): projects[project.id]?.name ?? project.name
        case .agent(.needsInput): labels.needsInput
        case .agent(.failed): "Failed"
        case .agent(.working): labels.working
        case .agent(.idle): labels.idle
        case .agent(.stopped): labels.stopped
        case .stage(let stage): labels.word(stage)
        case .flag(.any): "Any Flag"
        case .flag(.none): "No Flag"
        case .flag(.kind(let key)): flags.first { $0.key == key }?.name ?? "Removed Flag"
        case .unread(.unread): "Unread"
        case .unread(.read): "Read"
        case .draft(.present): "Has Draft"
        case .draft(.absent): "No Draft"
        case .lastActivity(.today): "Today"
        case .lastActivity(.thisWeek): "This Week"
        case .lastActivity(.older): "Older"
        }
    }

    private func path(_ criterion: SessionCriterion) -> String {
        criterion.project.flatMap { projects[$0]?.path } ?? ""
    }

    private func values(_ kind: SessionCriterion.Kind) -> [SessionCriterion] {
        switch kind {
        case .project:
            let chosen = filter.chosen(.project)
            let listed = projects.values.map { SessionCriterion.project(.init($0)) }
            let all = listed + chosen.filter { !listed.contains($0) }
            // The chosen ones, the open session's, those with a match, then by name.
            let rank = { (criterion: SessionCriterion) in
                if chosen.contains(criterion) { return 0 }
                if let current, criterion.project == current { return 1 }
                return count(criterion) > 0 ? 2 : 3
            }
            return all.sorted { a, b in
                let (first, second) = (rank(a), rank(b))
                guard first == second else { return first < second }
                switch name(a).localizedStandardCompare(name(b)) {
                case .orderedAscending: return true
                case .orderedDescending: return false
                // Two of the same name: by path.
                case .orderedSame: return path(a) < path(b)
                }
            }
        case .agent: return SessionCriterion.AgentActivity.allCases.map(SessionCriterion.agent)
        // Starting isn't one to look for: it's gone once the workflow starts, and the agent is working then.
        case .stage:
            return [.planning, .implementing, .blocked, .ready, .shipped, .canceled].map(SessionCriterion.stage)
        case .flag:
            let offered = flags.map { SessionCriterion.flag(.kind($0.key)) }
            let gone = filter.chosen(.flag).filter { chosen in
                if case .flag(.kind) = chosen { !offered.contains(chosen) } else { false }
            }
            return [.flag(.any)] + offered + gone + [.flag(.none)]
        case .unread: return SessionCriterion.ReadState.allCases.map(SessionCriterion.unread)
        case .draft: return SessionCriterion.DraftState.allCases.map(SessionCriterion.draft)
        case .lastActivity: return SessionCriterion.ActivityAge.allCases.map(SessionCriterion.lastActivity)
        }
    }
}

extension SessionCriterion {
    fileprivate var project: ProjectID? {
        switch self {
        case .project(let project): project.id
        case .agent, .stage, .flag, .unread, .draft, .lastActivity: nil
        }
    }
}
