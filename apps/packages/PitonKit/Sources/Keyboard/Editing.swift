import Foundation

// Settings › Keyboard's edits, planned here and sent as one `keyboard.edit` batch. Every operation is a list of
// assignments: make a sequence at a context, for some row kinds, run an action, run nothing, or run what the defaults
// give there. One assignment removes the sequence from every user block at exactly that context within the scope, then,
// when that alone doesn't do it, writes the value in the scope's block for the context (the last block with exactly
// that context and the scope's device, appended when there's none), which wins there. The batch is simulated on a copy
// of the file and checked before it's sent: every assignment holds on every device the scope covers, and a conflict it
// resolves is gone.

/// The devices Settings' edits are for: every device (blocks without `device`), or this one (its own section).
public enum KeymapScope: Sendable, Hashable {
    case allDevices
    case device(ClientDevice)

    /// The `device` of the blocks it writes.
    public var blockDevice: BlockDevice? {
        switch self {
        case .allDevices: nil
        case .device(let device):
            switch device {
            case .mac: .mac
            case .iphone: .iphone
            case .ipad: .ipad
            }
        }
    }

    /// The devices it changes.
    public var devices: [ClientDevice] {
        switch self {
        case .allDevices: ClientDevice.allCases
        case .device(let device): [device]
        }
    }

    /// Whether a block for `device` is one this scope may change: any block for every device, this device's own blocks
    /// for one.
    func owns(_ device: BlockDevice?) -> Bool {
        switch self {
        case .allDevices: true
        case .device: device == blockDevice
        }
    }
}

/// Whether a binding may be recorded, checked for every device the scope covers.
public enum BindingCheck: Sendable, Hashable {
    case ok
    /// The action can't run in that context.
    case outsideContext
    /// The system takes its first chord on `device`: the app never sees it. (A standard command's key is allowed: the
    /// binding takes it over, and the resolved keymap says so.)
    case systemKey(ClientDevice)
    /// Its first chord has no ⌘, ⌃, or ⌥ in a context that holds text, and the field uses it.
    case fieldKey(FieldUse)
    /// Other actions have the sequence in that very context, or a sequence it starts or that starts it, where it would
    /// apply: the user picks Swap, Replace, or Cancel. `device` is the first device it was found on.
    case conflicts([KeymapPlace], ClientDevice)
}

/// One block's changes in a `keyboard.edit` batch.
public struct KeymapBlockEdit: Sendable, Hashable {
    /// Which block: the last with exactly this context and device (appended when there's none), or the one at an index.
    public enum Target: Sendable, Hashable {
        case last
        case at(Int)
    }

    /// The context path as the block writes it, below the window.
    public let context: [KeymapContext]
    public let device: BlockDevice?
    public let target: Target
    public let changes: [KeymapChange]
}

/// Why a planned edit isn't sent.
public enum KeymapEditError: Error, Sendable, Hashable {
    /// After the edits, `sequence` in `context` still doesn't do what was asked on `device`.
    case notHeld(KeySequence, KeymapContext, ClientDevice)
    /// The conflict is still there on `device` after resolving it.
    case conflictRemains(ClientDevice)
    /// A Swap would give `action` a key that conflicts with another binding on `device`.
    case swapConflicts(AppAction, ClientDevice)
}

/// How a recording that met conflicts resolves them.
public enum KeymapConflictChoice: Sendable, Hashable {
    /// The other actions lose their sequences.
    case replace([KeymapPlace])
    /// The other action gets the shortcut being replaced, in its context.
    case swap(KeymapPlace)
}

extension Keymap {
    /// Whether `sequence` may run `action` in `context`, written for `scope`. Another action's binding of the same
    /// sequence only outside the context, or only inside it, isn't asked about: that's shadowing.
    public func check(
        _ sequence: KeySequence, for action: AppAction, in context: KeymapContext, scope: KeymapScope
    ) -> BindingCheck {
        if !context.isWithin(action.context) { return .outsideContext }
        let first = sequence.first
        if let use = context.refusal(first, for: action) { return .fieldKey(use) }
        var found: [KeymapPlace] = []
        var on: ClientDevice?
        for device in scope.devices where action.devices.contains(device) {
            switch device.owner(of: first) {
            case .system: return .systemKey(device)
            case .standard, nil: break
            }
            let keymap = Keymap(file: file, device: device)
            for inner in KeymapContext.allCases where inner.isWithin(context) {
                let path = inner.path
                let kinds: [PickerRowKind?] =
                    action.rowKinds.isEmpty
                    ? (inner.rowKinds.isEmpty ? [nil] : inner.rowKinds.map { $0 })
                    : action.rowKinds.filter { path.contains($0.context) }.map { $0 }
                for other in kinds.flatMap({ keymap.active(on: path, kind: $0) }) {
                    guard case .action(let otherAction) = other.binding, otherAction != action else { continue }
                    let exact = other.sequence == sequence && other.context == context
                    let prefix =
                        other.sequence.extends(sequence.chords) || sequence.extends(other.sequence.chords)
                    guard exact || prefix else { continue }
                    let place = KeymapPlace(other, action: otherAction)
                    if !found.contains(place) { found.append(place) }
                    on = on ?? device
                }
            }
        }
        if let on { return .conflicts(found, on) }
        return .ok
    }
}

/// Plans Settings' edits on the host's blocks for one scope.
public struct KeymapEditor: Sendable {
    public let file: [KeymapBlockWire]
    public let scope: KeymapScope

    public init(file: [KeymapBlockWire], scope: KeymapScope) {
        self.file = file
        self.scope = scope
    }

    /// Turns a default off, or removes one of the user's (a default it took comes back).
    public func delete(_ shortcut: KeymapShortcut, of action: AppAction) throws(KeymapEditError) -> [KeymapBlockEdit] {
        let goal: Assignment.Goal =
            switch shortcut.state {
            case .untouched: .nothing
            case .added, .changed, .turnedOff: .defaults
            }
        return try plan([Assignment(shortcut.sequence, at: shortcut.context, for: action.rowKinds, goal)])
    }

    /// Puts a default back: a turned-off one runs the action again; a changed one's shortcut goes and the default
    /// comes back. `swapTo`: the action that has the default's sequence now gets the changed shortcut (Swap).
    public func reset(_ shortcut: KeymapShortcut, of action: AppAction, swapTo other: AppAction? = nil)
        throws(KeymapEditError) -> [KeymapBlockEdit]
    {
        let kinds = action.rowKinds
        switch shortcut.state {
        case .untouched, .added:
            return []
        case .turnedOff:
            return try plan([Assignment(shortcut.sequence, at: shortcut.context, for: kinds, .run(action))])
        case .changed(let replacing):
            var assignments = [
                Assignment(shortcut.sequence, at: shortcut.context, for: kinds, .defaults),
                Assignment(replacing, at: shortcut.context, for: kinds, .run(action)),
            ]
            if let other {
                assignments.append(
                    Assignment(shortcut.sequence, at: shortcut.context, for: other.rowKinds, .run(other)))
            }
            return try plan(assignments)
        }
    }

    /// Records `sequence` for `action` in `context`, replacing `old` when given, resolving conflicts with `choice`.
    public func record(
        _ sequence: KeySequence, for action: AppAction, in context: KeymapContext, replacing old: KeymapShortcut?,
        choice: KeymapConflictChoice?
    ) throws(KeymapEditError) -> [KeymapBlockEdit] {
        var assignments: [Assignment] = []
        if let old, old.sequence != sequence || old.context != context {
            switch old.state {
            case .untouched:
                assignments.append(Assignment(old.sequence, at: old.context, for: action.rowKinds, .nothing))
            case .added, .changed:
                assignments.append(Assignment(old.sequence, at: old.context, for: action.rowKinds, .defaults))
            case .turnedOff:
                break
            }
        }
        switch choice {
        case nil: break
        case .replace(let places):
            for place in places where place.sequence != sequence || place.context != context {
                assignments.append(Assignment(place.sequence, at: place.context, for: place.action.rowKinds, .nothing))
            }
        case .swap(let place):
            if place.sequence != sequence || place.context != context {
                assignments.append(Assignment(place.sequence, at: place.context, for: place.action.rowKinds, .nothing))
            }
            if let old {
                assignments.append(
                    Assignment(old.sequence, at: place.context, for: place.action.rowKinds, .run(place.action)))
            }
        }
        // Last, so a merge never drops it.
        assignments.append(Assignment(sequence, at: context, for: action.rowKinds, .run(action)))
        switch choice {
        case .swap(let place): return try plan(assignments, swapping: place.action)
        case .replace, nil: return try plan(assignments)
        }
    }

    /// Whether Swap may be offered: the other action takes `old` with no new conflict on any device the scope covers.
    public func canSwap(
        _ sequence: KeySequence, for action: AppAction, in context: KeymapContext, replacing old: KeymapShortcut,
        with place: KeymapPlace
    ) -> Bool {
        // The old key, in the other action's context, must be free of every action but the one giving it up: the
        // check a recording of it there would make (`check` covers every device the scope does).
        let keymap = Keymap(file: file, device: scope.devices.first ?? .mac)
        switch keymap.check(old.sequence, for: place.action, in: place.context, scope: scope) {
        case .ok: break
        case .conflicts(let places, _):
            guard places.allSatisfy({ $0.action == action }) else { return false }
        case .outsideContext, .systemKey, .fieldKey: return false
        }
        return (try? record(sequence, for: action, in: context, replacing: old, choice: .swap(place))) != nil
    }

    /// Resolves a conflict in the file: the other action loses its sequence (the kept one runs there again when both
    /// are one sequence in one context).
    public func replace(_ conflict: KeymapConflict) throws(KeymapEditError) -> [KeymapBlockEdit] {
        try plan(Self.replacing(conflict), resolving: [conflict])
    }

    /// Resolves a conflict in the file whose kept shortcut is a changed default: as Replace, and the other action gets
    /// that default's sequence (`replaced`) in its context.
    public func swap(_ conflict: KeymapConflict, replaced: KeySequence) throws(KeymapEditError) -> [KeymapBlockEdit] {
        let other = conflict.other
        return try plan(
            Self.replacing(conflict) + [
                Assignment(replaced, at: other.context, for: other.action.rowKinds, .run(other.action))
            ], resolving: [conflict], swapping: other.action)
    }

    static func replacing(_ conflict: KeymapConflict) -> [Assignment] {
        let (kept, other) = (conflict.kept, conflict.other)
        if kept.sequence == other.sequence && kept.context == other.context {
            return [Assignment(kept.sequence, at: kept.context, for: kept.action.rowKinds, .run(kept.action))]
        }
        return [Assignment(other.sequence, at: other.context, for: other.action.rowKinds, .nothing)]
    }

    // MARK: Planning

    /// One goal for a sequence at a context, for some rows (none: every row).
    struct Assignment: Sendable, Hashable {
        enum Goal: Sendable, Hashable {
            case run(AppAction)
            /// Runs nothing: `false` where something would.
            case nothing
            /// Runs what the defaults give there: the user's bindings go, written over only where a block outside the
            /// scope would still bind it.
            case defaults
        }

        let sequence: KeySequence
        let context: KeymapContext
        let kinds: [PickerRowKind]
        let goal: Goal

        init(_ sequence: KeySequence, at context: KeymapContext, for kinds: [PickerRowKind], _ goal: Goal) {
            self.sequence = sequence
            self.context = context
            // Only the kinds of rows this context has.
            self.kinds = kinds.filter { context.rowKinds.contains($0) }
            self.goal = goal
        }

        /// The rows it's checked on.
        var checked: [PickerRowKind?] {
            if !kinds.isEmpty { return kinds.map { $0 } }
            return context.rowKinds.isEmpty ? [nil] : context.rowKinds.map { $0 }
        }
    }

    /// The block edits for `assignments`, checked on every device the scope covers: each holds, the conflicts in
    /// `resolving` are gone, and the action a Swap gives a key (`swapping`) is in no conflict it wasn't in before.
    func plan(
        _ assignments: [Assignment], resolving: [KeymapConflict] = [], swapping: AppAction? = nil
    ) throws(KeymapEditError) -> [KeymapBlockEdit] {
        var draft = KeymapDraft(file)
        for assignment in assignments { draft.assign(assignment, scope: scope) }
        // The last assignment for each sequence and context is what the batch must leave.
        var last: [String: Assignment] = [:]
        for assignment in assignments { last["\(assignment.sequence) \(assignment.context.rawValue)"] = assignment }
        let wire = draft.wire
        for device in scope.devices {
            let keymap = Keymap(file: wire, device: device)
            let defaults = Keymap(file: [], device: device)
            for assignment in last.values {
                for kind in assignment.checked {
                    let now = KeymapDraft.value(keymap, assignment.sequence, at: assignment.context, kind: kind)
                    let base = KeymapDraft.value(defaults, assignment.sequence, at: assignment.context, kind: kind)
                    guard KeymapDraft.holds(assignment.goal, now, defaults: base) else {
                        throw .notHeld(assignment.sequence, assignment.context, device)
                    }
                }
            }
            if !resolving.isEmpty {
                let after = KeymapShortcuts(keymap).conflicts
                for conflict in resolving
                where after.contains(where: {
                    KeymapDraft.same($0.kept, conflict.kept) && KeymapDraft.same($0.other, conflict.other)
                }) {
                    throw .conflictRemains(device)
                }
            }
            if let swapping {
                let before = KeymapShortcuts(Keymap(file: file, device: device)).conflicts
                let new = KeymapShortcuts(keymap).conflicts.filter { conflict in
                    (conflict.kept.action == swapping || conflict.other.action == swapping)
                        && !before.contains {
                            KeymapDraft.same($0.kept, conflict.kept) && KeymapDraft.same($0.other, conflict.other)
                        }
                }
                if !new.isEmpty { throw .swapConflicts(swapping, device) }
            }
        }
        return draft.edits
    }
}

/// A copy of the file the planner edits as the daemon will, recording each block's changes.
private struct KeymapDraft {
    struct Block {
        let context: [KeymapContext]
        let device: BlockDevice?
        let wireContext: [String]
        let wireDevice: String?
        var bindings: [(String, KeymapBlockWire.BindingWire)]
        /// Whether this app can read the block (a known context and device).
        let readable: Bool

        var innermost: KeymapContext { context.last ?? .app }
    }

    var blocks: [Block]
    let original: Int
    /// The blocks changed, in the order they were first changed, each with its changes in order.
    var changed: [(index: Int, changes: [KeymapChange])] = []

    init(_ file: [KeymapBlockWire]) {
        blocks = file.map { wire in
            let parsed = wire.parsed().block
            return Block(
                context: parsed?.context ?? [], device: parsed?.device, wireContext: wire.context,
                wireDevice: wire.device, bindings: wire.bindings, readable: parsed != nil)
        }
        original = file.count
    }

    var wire: [KeymapBlockWire] {
        blocks.map { KeymapBlockWire(context: $0.wireContext, device: $0.wireDevice, bindings: $0.bindings) }
    }

    var edits: [KeymapBlockEdit] {
        changed.map { index, changes in
            let block = blocks[index]
            return KeymapBlockEdit(
                context: block.context, device: block.device, target: index < original ? .at(index) : .last,
                changes: changes)
        }
    }

    mutating func assign(_ assignment: KeymapEditor.Assignment, scope: KeymapScope) {
        let (sequence, context) = (assignment.sequence, assignment.context)
        // 1. Out of every block at exactly this context the scope owns.
        for index in blocks.indices
        where blocks[index].readable && blocks[index].innermost == context && scope.owns(blocks[index].device) {
            guard let current = value(index, sequence) else { continue }
            var next: KeyValue? = current
            if assignment.kinds.isEmpty {
                next = nil
            } else {
                for kind in assignment.kinds { next = next?.setting(kind, to: nil) }
            }
            if next != current { set(index, sequence, next) }
        }
        // 2. Written in the scope's block where that isn't enough on every device.
        var targets: [PickerRowKind?: KeyAction] = [:]
        var held = true
        for device in scope.devices {
            let keymap = Keymap(file: wire, device: device)
            let defaults = Keymap(file: [], device: device)
            for kind in assignment.checked {
                let now = Self.value(keymap, sequence, at: context, kind: kind)
                let base = Self.value(defaults, sequence, at: context, kind: kind)
                if !Self.holds(assignment.goal, now, defaults: base) { held = false }
                if targets[kind] == nil {
                    targets[kind] =
                        switch assignment.goal {
                        case .run(let action): .action(action)
                        case .nothing: .off
                        case .defaults: base ?? .off
                        }
                }
            }
        }
        if held { return }
        let index = scopeBlock(context, scope.blockDevice)
        let current = value(index, sequence)
        var next: KeyValue?
        if assignment.checked == [nil] {
            next = targets[nil].map { .every($0) }
        } else if assignment.kinds.isEmpty, Set(targets.values).count == 1, let only = targets.values.first {
            next = .every(only)
        } else {
            next = current
            for kind in assignment.checked.compactMap({ $0 }) {
                guard let target = targets[kind] else { continue }
                next = next.map { $0.setting(kind, to: target) } ?? KeyValue.simplest([kind: target])
            }
        }
        if next != current { set(index, sequence, next) }
    }

    /// The last block with exactly `context`'s path and `device`, appended when there's none.
    mutating func scopeBlock(_ context: KeymapContext, _ device: BlockDevice?) -> Int {
        let path = Array(context.path.dropFirst())
        let written = path.map(\.rawValue)
        if let index = blocks.indices.last(where: {
            blocks[$0].wireContext == written && blocks[$0].wireDevice == device?.rawValue
        }) {
            return index
        }
        blocks.append(
            Block(
                context: path, device: device, wireContext: written, wireDevice: device?.rawValue, bindings: [],
                readable: true))
        return blocks.count - 1
    }

    /// `sequence`'s value in block `index`, when it has one this app reads.
    func value(_ index: Int, _ sequence: KeySequence) -> KeyValue? {
        let block = blocks[index]
        guard let (_, wire) = block.bindings.first(where: { (try? KeySequence(parsing: $0.0)) == sequence }) else {
            return nil
        }
        func action(_ wire: KeymapBlockWire.ActionWire) -> KeyAction? {
            switch wire {
            case .off: .off
            case .action(let name): AppAction(rawValue: name).map(KeyAction.action)
            }
        }
        switch wire {
        case .off: return .every(.off)
        case .action(let name): return AppAction(rawValue: name).map { .every(.action($0)) }
        case .perKind(let kinds):
            var parsed: [PickerRowKind: KeyAction] = [:]
            for (name, wire) in kinds {
                guard let kind = PickerRowKind(rawValue: name), block.innermost.rowKinds.contains(kind),
                    let value = action(wire)
                else { continue }
                parsed[kind] = value
            }
            return KeyValue.simplest(parsed)
        }
    }

    /// Sets `sequence` in block `index` to `value` (nil: removed), and records the change.
    mutating func set(_ index: Int, _ sequence: KeySequence, _ value: KeyValue?) {
        let position = blocks[index].bindings.firstIndex { (try? KeySequence(parsing: $0.0)) == sequence }
        switch (position, value) {
        case (let position?, let value?): blocks[index].bindings[position].1 = Self.wire(value)
        case (nil, let value?): blocks[index].bindings.append((sequence.description, Self.wire(value)))
        case (let position?, nil): blocks[index].bindings.remove(at: position)
        case (nil, nil): break
        }
        let change = KeymapChange(sequence, value)
        if let at = changed.firstIndex(where: { $0.index == index }) {
            changed[at].changes.removeAll { $0.sequence == sequence }
            changed[at].changes.append(change)
        } else {
            changed.append((index, [change]))
        }
    }

    static func wire(_ value: KeyValue) -> KeymapBlockWire.BindingWire {
        switch value {
        case .every(.off): .off
        case .every(.action(let action)): .action(action.rawValue)
        case .perKind(let kinds):
            .perKind(
                Dictionary(
                    uniqueKeysWithValues: kinds.map { kind, action in
                        let wire: KeymapBlockWire.ActionWire =
                            switch action {
                            case .off: .off
                            case .action(let action): .action(action.rawValue)
                            }
                        return (kind.rawValue, wire)
                    }))
        }
    }

    /// What `sequence` does at exactly `context` on the keymap's device for a row of `kind`: the winning binding among
    /// the blocks whose innermost context is that one, by device, then order. nil: nothing there binds it.
    static func value(_ keymap: Keymap, _ sequence: KeySequence, at context: KeymapContext, kind: PickerRowKind?)
        -> KeyAction?
    {
        var best: (rank: (Int, Int), action: KeyAction)?
        var order = 0
        for (block, _) in keymap.layers {
            defer { order += 1 }
            guard block.innermost == context else { continue }
            let specificity = block.device.specificity(on: keymap.device)
            for binding in block.bindings where binding.sequence == sequence && binding.scope.covers(kind) {
                let rank = (specificity, order)
                if best.map({ rank >= $0.rank }) ?? true { best = (rank, binding.action) }
            }
        }
        return best?.action
    }

    static func holds(_ goal: KeymapEditor.Assignment.Goal, _ now: KeyAction?, defaults: KeyAction?) -> Bool {
        switch goal {
        case .run(let action): now == .action(action)
        case .nothing: now == nil || now == .off
        case .defaults: now == defaults || (defaults == nil && now == .off)
        }
    }

    static func same(_ a: KeymapPlace, _ b: KeymapPlace) -> Bool {
        a.action == b.action && a.sequence == b.sequence && a.context == b.context
    }
}
