import Foundation

// Settings › Keyboard's edits, planned here and sent as one `keyboard.edit` batch. An edit changes lists of keys: an
// action's in a context, at one level (the blocks for one `device`, or for every device). It works out the keys the list
// should have, and writes the fewest lines that give them over what the action inherits there (its defaults, or a
// broader level's list): none when they're the same, `false` for each key turned off when nothing else changed, else a
// line per key. A line that's already right stays in its block; a new one goes in the last block with exactly the
// context and device, appended when there's none. The batch is simulated on a copy of the file and checked before it's
// sent: the keys do what was asked on every device the edit reaches, and nothing changed for its actions on the others.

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
}

/// Whether a binding may be recorded, checked for every device the edit reaches.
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
    /// Whether `sequence` may run `action` in `context` on `devices`. Another action's binding of an overlapping
    /// sequence (the same one, or one that starts the other) outside the context, or inside it, isn't asked about:
    /// that's shadowing.
    public func check(
        _ sequence: KeySequence, for action: AppAction, in context: KeymapContext, on devices: [ClientDevice]
    ) -> BindingCheck {
        if !context.isWithin(action.context) { return .outsideContext }
        let first = sequence.first
        if let use = context.refusal(first, for: action) { return .fieldKey(use) }
        var found: [KeymapPlace] = []
        var on: ClientDevice?
        for device in devices where action.devices.contains(device) {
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
                    guard case .action(let otherAction) = other.binding, otherAction != action,
                        other.context == context, other.sequence.overlaps(sequence)
                    else { continue }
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
    /// The device whose keys Settings shows: the shortcuts it edits are that device's.
    public let device: ClientDevice

    public init(file: [KeymapBlockWire], scope: KeymapScope, device: ClientDevice) {
        self.file = file
        self.scope = scope
        self.device =
            switch scope {
            case .allDevices: device
            case .device(let device): device
            }
    }

    /// Whether `sequence` may be recorded for `action` in `context`, in place of `old` when given, on the devices that
    /// edit reaches.
    public func check(
        _ sequence: KeySequence, for action: AppAction, in context: KeymapContext, replacing old: KeymapShortcut?
    ) -> BindingCheck {
        let change = Change(
            action: action, context: context, removing: old?.sequence, adding: sequence,
            list: old.map(Change.List.shown) ?? .scope)
        return Keymap(file: file, device: device).check(sequence, for: action, in: context, on: reach(change))
    }

    /// The shadowing `sequence` would be in on this device once recorded for `action` in `context`, in place of `old`
    /// when given; none when it can't be recorded as it is.
    public func shadows(
        _ sequence: KeySequence, for action: AppAction, in context: KeymapContext, replacing old: KeymapShortcut?
    ) -> [KeymapShadow] {
        let change = Change(
            action: action, context: context, removing: old?.sequence, adding: sequence,
            list: old.map(Change.List.shown) ?? .scope)
        guard let draft = try? simulate(change) else { return [] }
        return KeymapShortcuts(Keymap(file: draft.wire, device: device)).shadows(of: action, sequence, at: context)
    }

    /// Takes a key from the action: its default is turned off, the user's goes. A one-device key deleted with All Devices
    /// leaves the broader list, which then applies there.
    public func delete(_ shortcut: KeymapShortcut, of action: AppAction) throws(KeymapEditError) -> [KeymapBlockEdit] {
        switch shortcut.state {
        case .turnedOff: return []
        case .untouched, .added, .changed:
            return try plan(
                Change(
                    action: action, context: shortcut.context, removing: shortcut.sequence, adding: nil,
                    list: .shown(shortcut)))
        }
    }

    /// Puts a default back: a turned-off one runs the action again; a changed one's shortcut goes and the default
    /// comes back. `swapTo`: the action that has the default's sequence now gets the changed shortcut (Swap).
    public func reset(_ shortcut: KeymapShortcut, of action: AppAction, swapTo other: AppAction? = nil)
        throws(KeymapEditError) -> [KeymapBlockEdit]
    {
        switch shortcut.state {
        case .untouched, .added:
            return []
        case .turnedOff:
            return try plan(
                Change(
                    action: action, context: shortcut.context, removing: nil, adding: shortcut.sequence,
                    list: .shown(shortcut)))
        case .changed(let replacing):
            let change = Change(
                action: action, context: shortcut.context, removing: shortcut.sequence, adding: replacing,
                list: .shown(shortcut))
            guard let other else { return try plan(change) }
            return try plan(
                change,
                losses: [loss(of: other, replacing, at: shortcut.context, to: change, gives: shortcut.sequence)],
                swapping: other)
        }
    }

    /// Records `sequence` for `action` in `context`, replacing `old` (a shortcut there) when given, resolving conflicts
    /// with `choice`.
    public func record(
        _ sequence: KeySequence, for action: AppAction, in context: KeymapContext, replacing old: KeymapShortcut?,
        choice: KeymapConflictChoice?
    ) throws(KeymapEditError) -> [KeymapBlockEdit] {
        let change = Change(
            action: action, context: context, removing: old?.sequence, adding: sequence,
            list: old.map(Change.List.shown) ?? .scope)
        switch choice {
        case nil: return try plan(change)
        case .replace(let places):
            return try plan(
                change,
                losses: places.map { loss(of: $0.action, $0.sequence, at: $0.context, to: change, gives: nil) })
        case .swap(let place):
            return try plan(
                change,
                losses: [loss(of: place.action, place.sequence, at: place.context, to: change, gives: old?.sequence)],
                swapping: place.action)
        }
    }

    /// Whether Swap may be offered: the other action takes `old` with no new conflict on any device the edit reaches.
    public func canSwap(
        _ sequence: KeySequence, for action: AppAction, in context: KeymapContext, replacing old: KeymapShortcut,
        with place: KeymapPlace
    ) -> Bool {
        // The old key, in the other action's context, must be free of every action but the one giving it up: the
        // check a recording of it there would make.
        let change = Change(
            action: action, context: context, removing: old.sequence, adding: sequence, list: .shown(old))
        let keymap = Keymap(file: file, device: device)
        switch keymap.check(old.sequence, for: place.action, in: place.context, on: reach(change)) {
        case .ok: break
        case .conflicts(let places, _):
            guard places.allSatisfy({ $0.action == action }) else { return false }
        case .outsideContext, .systemKey, .fieldKey: return false
        }
        return (try? record(sequence, for: action, in: context, replacing: old, choice: .swap(place))) != nil
    }

    /// Resolves a conflict in the file: the other action loses its sequence.
    public func replace(_ conflict: KeymapConflict) throws(KeymapEditError) -> [KeymapBlockEdit] {
        try resolve(conflict, gives: nil)
    }

    /// Resolves a conflict in the file whose kept shortcut is a changed default: as Replace, and the other action gets
    /// that default's sequence (`replaced`) in its context.
    public func swap(_ conflict: KeymapConflict, replaced: KeySequence) throws(KeymapEditError) -> [KeymapBlockEdit] {
        try resolve(conflict, gives: replaced)
    }

    // MARK: Planning

    /// What an edit does to its action's keys in one context.
    private struct Change {
        /// Which list it edits.
        enum List {
            /// The scope's; with All Devices, also the narrower one the device has, so the key works there too.
            case scope
            /// The one this shown shortcut comes from: with All Devices, a narrower one when the device has it.
            case shown(KeymapShortcut)
        }

        let action: AppAction
        let context: KeymapContext
        let removing: KeySequence?
        let adding: KeySequence?
        let list: List

        var slots: [KeymapSlot] { KeymapSlot.all(of: action, at: context) }
    }

    /// A key another action gives up on the devices an edit reaches, and the one it gets for it (Swap).
    private struct Loss {
        let slots: [KeymapSlot]
        let sequence: KeySequence
        let gives: KeySequence?
    }

    private func loss(
        of action: AppAction, _ sequence: KeySequence, at context: KeymapContext, to change: Change,
        gives: KeySequence?
    ) -> Loss {
        // The same key is lost only for the rows the new binding takes; another one, for all of them.
        let taken = change.slots.compactMap(\.kind)
        let slots = KeymapSlot.all(of: action, at: context).filter { slot in
            guard sequence == change.adding, context == change.context, let kind = slot.kind else { return true }
            return taken.isEmpty || taken.contains(kind)
        }
        return Loss(slots: slots, sequence: sequence, gives: gives)
    }

    /// The levels `change` edits `slot`'s list at, broadest first.
    private func levels(_ slot: KeymapSlot, _ change: Change) -> [BlockDevice?] {
        switch scope {
        case .device: return [scope.blockDevice]
        case .allDevices:
            let list = Keymap(file: file, device: device).lists[slot] ?? nil
            switch change.list {
            case .scope: return list == nil ? [nil] : [nil, list]
            // A key that can't run here makes no list: it's edited in its own block.
            case .shown(let shortcut): return [list ?? shortcut.binding?.block.device]
            }
        }
    }

    /// The scope's devices where `slot`'s list at `level` applies: the ones without a narrower list of their own.
    private func reach(_ slot: KeymapSlot, at level: BlockDevice?) -> [ClientDevice] {
        scope.devices.filter { device in
            guard level.covers(device) else { return false }
            guard let list = Keymap(file: file, device: device).lists[slot] else { return true }
            return list.specificity(on: device) <= level.specificity(on: device)
        }
    }

    private func reach(_ change: Change) -> [ClientDevice] {
        let reached = change.slots.flatMap { slot in levels(slot, change).flatMap { reach(slot, at: $0) } }
        return scope.devices.filter(reached.contains)
    }

    private func plan(_ change: Change, losses: [Loss] = [], swapping: AppAction? = nil)
        throws(KeymapEditError) -> [KeymapBlockEdit]
    {
        try simulate(change, losses: losses, swapping: swapping).edits
    }

    /// The file with `change` made, checked on every device.
    private func simulate(_ change: Change, losses: [Loss] = [], swapping: AppAction? = nil)
        throws(KeymapEditError) -> KeymapDraft
    {
        var draft = KeymapDraft(file)
        var broadest: BlockDevice? = scope.blockDevice
        for slot in change.slots {
            let levels = levels(slot, change)
            // Every slot at one narrower level: the other actions lose their keys there.
            if !levels.contains(scope.blockDevice), let level = levels.first { broadest = level }
            for level in levels {
                var keys = draft.keys(slot, at: level, on: device)
                if let adding = change.adding {
                    if let old = change.removing, let index = keys.firstIndex(of: old) {
                        keys[index] = adding
                    } else {
                        keys.append(adding)
                    }
                    draft.clear(adding, for: slot, at: level, on: reach(slot, at: level))
                } else {
                    keys.removeAll { $0 == change.removing }
                    if keys.isEmpty, level != scope.blockDevice {
                        keys = draft.inherited(slot, at: level, on: device).filter { $0 != change.removing }
                    }
                }
                draft.write(slot, at: level, on: device, keys: keys)
            }
        }
        let reached = reach(change)
        lose(losses, at: broadest, on: reached, &draft)

        for device in reached {
            let keymap = Keymap(file: draft.wire, device: device)
            for slot in change.slots {
                if let adding = change.adding, !keymap.runs(slot, adding) {
                    throw .notHeld(adding, change.context, device)
                }
                if let old = change.removing, old != change.adding, keymap.keys(slot).contains(old) {
                    throw .notHeld(old, change.context, device)
                }
            }
        }
        // The action's other keys on this device are still there.
        let (before, after) = (Keymap(file: file, device: device), Keymap(file: draft.wire, device: device))
        for slot in change.slots {
            let lost = before.keys(slot).first { $0 != change.removing && !after.keys(slot).contains($0) }
            if let lost { throw .notHeld(lost, change.context, device) }
        }
        try verify(draft, slots: change.slots, losses: losses, on: reached, swapping: swapping)
        return draft
    }

    private func resolve(_ conflict: KeymapConflict, gives: KeySequence?) throws(KeymapEditError) -> [KeymapBlockEdit] {
        func remains(_ file: [KeymapBlockWire], on device: ClientDevice) -> Bool {
            KeymapShortcuts(Keymap(file: file, device: device)).conflicts.contains {
                $0.kept.isSame(as: conflict.kept) && $0.other.isSame(as: conflict.other)
            }
        }
        let (kept, other) = (conflict.kept, conflict.other)
        let taken = KeymapSlot.all(of: kept.action, at: kept.context).compactMap(\.kind)
        let slots = KeymapSlot.all(of: other.action, at: other.context).filter { slot in
            switch conflict.kind {
            case .prefix: true
            case .sameContext: slot.kind.map { taken.isEmpty || taken.contains($0) } ?? true
            }
        }
        let losses = [Loss(slots: slots, sequence: other.sequence, gives: gives)]
        let reached = scope.devices.filter { remains(file, on: $0) }
        var draft = KeymapDraft(file)
        lose(losses, at: scope.blockDevice, on: reached, &draft)
        for device in scope.devices where remains(draft.wire, on: device) { throw .conflictRemains(device) }
        try verify(draft, slots: [], losses: losses, on: reached, swapping: gives == nil ? nil : other.action)
        return draft.edits
    }

    /// Takes each loss's key on `reached` devices, from the list that has it (one broader than `level` is left as it is,
    /// and overridden at `level`), and gives the swapped one. On the scope's other devices the action keeps its keys,
    /// written in the device's own block when the edit would change them.
    private func lose(
        _ losses: [Loss], at level: BlockDevice?, on reached: [ClientDevice], _ draft: inout KeymapDraft
    ) {
        let before = KeymapDraft(file)
        for loss in losses {
            for slot in loss.slots {
                var done: Set<BlockDevice?> = []
                for device in reached {
                    var target = level
                    if let list = Keymap(file: file, device: device).lists[slot],
                        list.specificity(on: device) > level.specificity(on: device)
                    {
                        target = list
                    }
                    guard done.insert(target).inserted else { continue }
                    var keys = before.keys(slot, at: target, on: device).filter { $0 != loss.sequence }
                    if let gives = loss.gives {
                        if !keys.contains(gives) { keys.append(gives) }
                        draft.clear(gives, for: slot, at: target, on: reached)
                    } else if keys.isEmpty, before.hasList(slot, at: target) {
                        // Its last key of the user's: what it inherits applies again.
                        keys = draft.inherited(slot, at: target, on: device).filter { $0 != loss.sequence }
                    }
                    draft.write(slot, at: target, on: device, keys: keys)
                }
                for device in scope.devices where !reached.contains(device) {
                    let keys = Keymap(file: file, device: device).keys(slot)
                    guard Set(Keymap(file: draft.wire, device: device).keys(slot)) != Set(keys) else { continue }
                    draft.write(slot, at: KeymapScope.device(device).blockDevice, on: device, keys: keys)
                }
            }
        }
    }

    /// The losses hold on the devices the edit reaches, a Swap makes no conflict that wasn't there, nothing changed for
    /// the edit's actions on the scope's other devices, and no other action lost a key anywhere.
    private func verify(
        _ draft: KeymapDraft, slots: [KeymapSlot], losses: [Loss], on reached: [ClientDevice], swapping: AppAction?
    ) throws(KeymapEditError) {
        for device in scope.devices {
            let before = Keymap(file: file, device: device)
            let after = Keymap(file: draft.wire, device: device)
            let edited = Set((slots + losses.flatMap(\.slots)).map(\.action))
            for context in Set((slots + losses.flatMap(\.slots)).map(\.context)) {
                for kind in context.rows {
                    let actions = after.actions(at: context, kind: kind)
                    let lost = before.actions(at: context, kind: kind).first { sequence, action in
                        !edited.contains(action) && actions[sequence] != action
                    }
                    if let lost { throw .notHeld(lost.key, context, device) }
                }
            }
            guard reached.contains(device) else {
                for slot in slots + losses.flatMap(\.slots) {
                    let changed = Set(before.keys(slot)).symmetricDifference(after.keys(slot))
                    if let key = changed.first { throw .notHeld(key, slot.context, device) }
                }
                continue
            }
            for loss in losses {
                for slot in loss.slots {
                    if after.keys(slot).contains(loss.sequence) { throw .notHeld(loss.sequence, slot.context, device) }
                    if let gives = loss.gives, !after.runs(slot, gives) { throw .notHeld(gives, slot.context, device) }
                }
            }
            guard let swapping else { continue }
            let known = KeymapShortcuts(before).conflicts
            let new = KeymapShortcuts(after).conflicts.contains { conflict in
                (conflict.kept.action == swapping || conflict.other.action == swapping)
                    && !known.contains { $0.kept.isSame(as: conflict.kept) && $0.other.isSame(as: conflict.other) }
            }
            if new { throw .swapConflicts(swapping, device) }
        }
    }
}

extension KeymapContext {
    /// The rows a key can differ on here: each kind, or just any (nil).
    fileprivate var rows: [PickerRowKind?] { rowKinds.isEmpty ? [nil] : rowKinds.map { $0 } }
}

extension KeymapSlot {
    /// The rows it's for.
    fileprivate var rows: [PickerRowKind?] { kind.map { [$0] } ?? context.rows }
}

extension KeymapPlace {
    /// The same action on the same key in the same context, whatever block it's in.
    fileprivate func isSame(as other: KeymapPlace) -> Bool {
        action == other.action && sequence == other.sequence && context == other.context
    }
}

extension Keymap {
    /// The keys that run `slot`'s action at exactly its context, on some row it's for, in layer order.
    fileprivate func keys(_ slot: KeymapSlot) -> [KeySequence] {
        var out: [KeySequence] = []
        for (block, _) in layers where block.innermost == slot.context {
            for binding in block.bindings
            where binding.action == .action(slot.action) && !out.contains(binding.sequence)
                && !rows(slot, binding.sequence).isEmpty
            {
                out.append(binding.sequence)
            }
        }
        return out
    }

    /// Whether `sequence` runs `slot`'s action at exactly its context, on every row the slot is for.
    fileprivate func runs(_ slot: KeymapSlot, _ sequence: KeySequence) -> Bool {
        rows(slot, sequence).count == slot.rows.count
    }

    /// The rows `slot` is for where `sequence` runs its action.
    fileprivate func rows(_ slot: KeymapSlot, _ sequence: KeySequence) -> [PickerRowKind?] {
        slot.rows.filter { value(sequence, at: slot.context, kind: $0) == .action(slot.action) }
    }

    /// What every key bound to an action at exactly `context` runs there, on a row of `kind`.
    fileprivate func actions(at context: KeymapContext, kind: PickerRowKind?) -> [KeySequence: AppAction] {
        var out: [KeySequence: AppAction] = [:]
        for (block, _) in layers where block.innermost == context {
            for binding in block.bindings where out[binding.sequence] == nil {
                if case .action(let action) = value(binding.sequence, at: context, kind: kind) {
                    out[binding.sequence] = action
                }
            }
        }
        return out
    }

    /// Whether `sequence` can run `slot`'s action on `device` at all (`ownIssues`).
    fileprivate static func canRun(_ slot: KeymapSlot, _ sequence: KeySequence, on device: ClientDevice) -> Bool {
        let binding = ActiveBinding(
            sequence: sequence, scope: slot.kind.map(RowScope.kind) ?? .every, binding: .action(slot.action),
            context: slot.context, block: KeymapBlock(bindings: []), source: .defaults)
        return ownIssues(binding, device: device).allSatisfy(\.keepsBinding)
    }

    /// What `sequence` does at exactly `context` for a row of `kind`: the winning binding among the blocks whose innermost
    /// context is that one, by device, then order, without the ones that can't run (`ownIssues`). nil: nothing there
    /// binds it.
    private func value(_ sequence: KeySequence, at context: KeymapContext, kind: PickerRowKind?) -> KeyAction? {
        var best: (level: Int, action: KeyAction)?
        for (block, _) in layers where block.innermost == context {
            let level = block.device.specificity(on: device)
            for binding in block.bindings where binding.sequence == sequence && binding.scope.covers(kind) {
                if case .action(let action) = binding.action {
                    let slot = KeymapSlot(action: action, context: context, scope: binding.scope)
                    guard Self.canRun(slot, sequence, on: device) else { continue }
                }
                if best.map({ level >= $0.level }) ?? true { best = (level, binding.action) }
            }
        }
        return best?.action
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

    var wire: [KeymapBlockWire] { Self.wire(blocks) }

    static func wire(_ blocks: [Block]) -> [KeymapBlockWire] {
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

    // MARK: Lists

    /// The keys of `slot`'s list at `level`: what `device` would have with no narrower block, and the level's own lines
    /// that lose their key to another action or can't run on it (an edit keeps them).
    func keys(_ slot: KeymapSlot, at level: BlockDevice?, on device: ClientDevice) -> [KeySequence] {
        let running = keymap(at: level, on: device).keys(slot)
        let own = indices(slot.context, level).flatMap { index in
            sequences(index).filter { entries(index, $0, slot).contains(.action(slot.action)) }
        }
        return own.reduce(into: running) { if !$0.contains($1) { $0.append($1) } }
    }

    private func keymap(at level: BlockDevice?, on device: ClientDevice) -> Keymap {
        let blocks = blocks.filter {
            $0.readable && $0.device.covers(device)
                && $0.device.specificity(on: device) <= level.specificity(on: device)
        }
        return Keymap(file: Self.wire(blocks), device: device)
    }

    /// What `slot`'s action has at `level` without that level's own lines for it: its defaults, or a broader list.
    func inherited(_ slot: KeymapSlot, at level: BlockDevice?, on device: ClientDevice) -> [KeySequence] {
        var draft = self
        draft.remove(slot, at: level) { _, action in action == .action(slot.action) || action == .off }
        return draft.keys(slot, at: level, on: device)
    }

    /// Whether `level`'s blocks bind `slot`'s action.
    func hasList(_ slot: KeymapSlot, at level: BlockDevice?) -> Bool {
        indices(slot.context, level).contains { index in
            sequences(index).contains { entries(index, $0, slot).contains(.action(slot.action)) }
        }
    }

    /// Makes `slot`'s list at `level` be `keys`, in the fewest lines over what it inherits.
    mutating func write(
        _ slot: KeymapSlot, at level: BlockDevice?, on device: ClientDevice, keys: [KeySequence]
    ) {
        let inherited = inherited(slot, at: level, on: device)
        let own = KeyAction.action(slot.action)
        let added = keys.filter { !inherited.contains($0) }
        // With no key added, or none that can run here, nothing replaces what it inherits.
        if !added.contains(where: { Keymap.canRun(slot, $0, on: device) }) {
            remove(slot, at: level) { sequence, action in
                (action == own && !added.contains(sequence)) || (action == .off && keys.contains(sequence))
            }
            for sequence in inherited where !keys.contains(sequence) {
                turnOff(sequence, slot, at: level, on: device)
            }
            for sequence in added { put(sequence, slot, at: level) }
        } else {
            // A list of its own: it replaces what it inherits, so nothing there needs turning off.
            remove(slot, at: level) { sequence, action in
                (action == own && !keys.contains(sequence))
                    || (action == .off && (keys.contains(sequence) || inherited.contains(sequence)))
            }
            for sequence in keys { put(sequence, slot, at: level) }
        }
    }

    /// Takes `sequence` from every other action and `false` at `level`, and in the narrower blocks that only cover
    /// `devices`.
    mutating func clear(
        _ sequence: KeySequence, for slot: KeymapSlot, at level: BlockDevice?, on devices: [ClientDevice]
    ) {
        for narrower in [level] + BlockDevice.allCases.map({ $0 }) {
            let covered = Set(narrower.devices)
            guard narrower == level || (covered.isStrictSubset(of: level.devices) && covered.isSubset(of: devices))
            else { continue }
            remove(slot, at: narrower) { $0 == sequence && $1 != .action(slot.action) }
        }
    }

    /// The blocks at exactly `context` for exactly `level`.
    private func indices(_ context: KeymapContext, _ level: BlockDevice?) -> [Int] {
        blocks.indices.filter {
            blocks[$0].readable && blocks[$0].innermost == context && blocks[$0].device == level
        }
    }

    private func sequences(_ index: Int) -> [KeySequence] {
        blocks[index].bindings.compactMap { try? KeySequence(parsing: $0.0) }
    }

    /// What `sequence` does in block `index` for the rows `slot` is for.
    private func entries(_ index: Int, _ sequence: KeySequence, _ slot: KeymapSlot) -> [KeyAction] {
        (value(index, sequence)?.scoped ?? []).compactMap { scope, action in
            switch (slot.kind, scope) {
            case (nil, _), (.some, .every): action
            case (.some(let kind), .kind(let other)): kind == other ? action : nil
            }
        }
    }

    /// Removes what matches from `level`'s blocks, for the rows `slot` is for.
    private mutating func remove(
        _ slot: KeymapSlot, at level: BlockDevice?, where matches: (KeySequence, KeyAction) -> Bool
    ) {
        for index in indices(slot.context, level) {
            for sequence in sequences(index) {
                guard let current = value(index, sequence),
                    entries(index, sequence, slot).contains(where: { matches(sequence, $0) })
                else { continue }
                let next: KeyValue? =
                    if let kind = slot.kind {
                        current.setting(kind, to: nil)
                    } else {
                        switch current {
                        case .every: nil
                        case .perKind(let kinds): KeyValue.simplest(kinds.filter { !matches(sequence, $0.value) })
                        }
                    }
                set(index, sequence, next)
            }
        }
    }

    /// Binds `sequence` to `slot`'s action at `level`, unless a block there does already. A key another action has for one
    /// kind of row can't also be a page's: it's left, and the plan's check refuses the edit.
    private mutating func put(_ sequence: KeySequence, _ slot: KeymapSlot, at level: BlockDevice?) {
        let own = KeyAction.action(slot.action)
        if indices(slot.context, level).contains(where: { entries($0, sequence, slot).contains(own) }) { return }
        let index = scopeBlock(slot.context, level)
        let current = value(index, sequence)
        if let kind = slot.kind {
            set(index, sequence, current?.setting(kind, to: own) ?? KeyValue.simplest([kind: own]))
        } else if current == nil {
            set(index, sequence, .every(own))
        }
    }

    /// Writes `false` on `sequence` at `level`, for the rows where it runs `slot`'s action.
    private mutating func turnOff(
        _ sequence: KeySequence, _ slot: KeymapSlot, at level: BlockDevice?, on device: ClientDevice
    ) {
        let rows = keymap(at: level, on: device).rows(slot, sequence)
        guard !rows.isEmpty else { return }
        let index = scopeBlock(slot.context, level)
        if slot.kind == nil, rows.count == slot.rows.count {
            set(index, sequence, .every(.off))
            return
        }
        var next = value(index, sequence)
        for kind in rows.compactMap({ $0 }) {
            next = next?.setting(kind, to: .off) ?? KeyValue.simplest([kind: .off])
        }
        set(index, sequence, next)
    }

    // MARK: Blocks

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
}
