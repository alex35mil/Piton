import Foundation

// What Settings › Keyboard shows for each action: its shortcuts on this device, each one's state against the defaults,
// the conflicts between user bindings (two actions on one key in one context, or a sequence that starts another), and
// the shadowing a deeper context does over an outer one (allowed, and only said). The views draw these and send
// intents; the edits are `KeymapEditor`'s.

/// How a shortcut stands against the app's defaults.
public enum ShortcutState: Sendable, Hashable {
    /// A default, still running the action where the defaults put it (the file may list it beside a key of the user's).
    case untouched
    /// A default that no longer runs the action there: turned off with `false`, or taken by another action in the
    /// same context. The field shows nothing; Reset brings it back.
    case turnedOff
    /// One the user added.
    case added
    /// One of the user's in place of a default the action no longer has (`replacing`, in the same context): Reset puts
    /// that default back.
    case changed(replacing: KeySequence)
}

/// What a shortcut's one row action is.
public enum ShortcutRowAction: Sendable, Hashable {
    /// Turns it off (a default) or removes it (the user's).
    case delete
    /// Puts the default back: `sequence` is the default's.
    case reset(KeySequence)
}

/// One shortcut of an action, as a row shows it.
public struct KeymapShortcut: Sendable, Hashable {
    /// The keys, or for a turned-off default the default's keys (the field shows them empty).
    public let sequence: KeySequence
    /// The context it's bound in: the action's own or one inside it.
    public let context: KeymapContext
    public let state: ShortcutState
    /// The binding in effect (nil for a turned-off default).
    public let binding: ActiveBinding?
    /// What's wrong with it on its own (not bound, or bound taking over a standard command).
    public let issues: [KeymapIssue]

    /// Its row action, with ⌥ held (or a swipe) for a changed default's Delete.
    public func rowAction(alternate: Bool) -> ShortcutRowAction {
        switch state {
        case .untouched, .added: .delete
        case .turnedOff: .reset(sequence)
        case .changed(let replacing): alternate ? .delete : .reset(replacing)
        }
    }

    /// Whether it's anything but an untouched default: what the Changed chip shows.
    public var isChanged: Bool {
        switch state {
        case .untouched: false
        case .turnedOff, .added, .changed: true
        }
    }
}

/// Where a binding is: its action, sequence, context, and the rows it's for.
public struct KeymapPlace: Sendable, Hashable {
    public let action: AppAction
    public let sequence: KeySequence
    public let context: KeymapContext
    public let scope: RowScope
    /// Its block in the file; nil for a default.
    public let block: Int?
    public let device: BlockDevice?

    init(_ binding: ActiveBinding, action: AppAction) {
        self.action = action
        sequence = binding.sequence
        context = binding.context
        scope = binding.scope
        switch binding.source {
        case .defaults: block = nil
        case .file(let index): block = index
        }
        device = binding.block.device
    }
}

/// Two actions the user's bindings put on one key in one context, where only one can run. In different contexts it's
/// shadowing.
public struct KeymapConflict: Sendable, Hashable {
    public enum Kind: Sendable, Hashable {
        /// One sequence, one context and device level: the later block wins.
        case sameContext
        /// One sequence starts the other: the later one is kept, the other isn't bound.
        case prefix
    }

    public let kind: Kind
    /// The binding in effect.
    public let kept: KeymapPlace
    /// The one that loses.
    public let other: KeymapPlace
}

/// A binding in a context over another action's binding of an overlapping sequence (the same one, or one that starts the
/// other) outside it: the deeper one runs there, the outer one everywhere else. Allowed; Settings says so on both rows.
public struct KeymapShadow: Sendable, Hashable {
    public let inner: KeymapPlace
    public let outer: KeymapPlace
}

/// The keymap as Settings › Keyboard shows it on one device.
public struct KeymapShortcuts: Sendable {
    public let keymap: Keymap
    public let conflicts: [KeymapConflict]
    public let shadows: [KeymapShadow]
    /// What a default turned off by another action at its context now runs, by (default action, sequence, context).
    private let takenBy: [Taken: AppAction]
    /// Each context's path resolved once: every question here is about one of them.
    private let resolvedPaths: [KeymapContext: [Keymap.Entry]]
    /// The built-in actions' shortcuts, once they're worked out (`listed`).
    private var lists: [AppAction: [KeymapShortcut]] = [:]

    private struct Taken: Hashable {
        let action: AppAction
        let sequence: KeySequence
        let context: KeymapContext
    }

    public init(_ keymap: Keymap) {
        self.keymap = keymap
        let resolvedPaths = Dictionary(
            uniqueKeysWithValues: KeymapContext.allCases.map { ($0, keymap.resolved(on: $0.path)) })
        func active(_ context: KeymapContext, _ kind: PickerRowKind?) -> [ActiveBinding] {
            Keymap.active(resolvedPaths[context] ?? [], kind: kind)
        }
        var conflicts: [KeymapConflict] = []
        var shadows: [KeymapShadow] = []
        var takenBy: [Taken: AppAction] = [:]
        // Every binding of every layer that applies on this device, with where it is.
        struct Entry {
            let binding: ActiveBinding
            let action: AppAction?
            let order: Int
        }
        var entries: [Entry] = []
        var order = 0
        for (block, source) in keymap.layers {
            for b in block.bindings {
                let active = ActiveBinding(
                    sequence: b.sequence, scope: b.scope, binding: b.action, context: block.innermost, block: block,
                    source: source)
                let action: AppAction? =
                    switch b.action {
                    case .action(let action): action
                    case .off: nil
                    }
                entries.append(Entry(binding: active, action: action, order: order))
                order += 1
            }
        }
        func meet(_ a: RowScope, _ b: RowScope) -> Bool {
            switch (a, b) {
            case (.every, _), (_, .every): true
            case (.kind(let x), .kind(let y)): x == y
            }
        }
        func level(_ device: BlockDevice?) -> Int { device.specificity(on: keymap.device) }
        func isUser(_ entry: Entry) -> Bool {
            switch entry.binding.source {
            case .defaults: false
            case .file: true
            }
        }
        // Only bindings that would run where they are: refused ones (outside context, system key, field key) are issues
        // of their own.
        let live = entries.filter { entry in
            entry.action != nil
                && Keymap.ownIssues(entry.binding, device: keymap.device).allSatisfy(\.keepsBinding)
        }
        // Same context: for each sequence, context, scope, and device level, the user's bindings to different actions;
        // the last one wins, every other one conflicts with it. A user binding over a default there is a change, not a
        // conflict: the default shows turned off.
        var seen: Set<[Int]> = []
        for a in live where isUser(a) {
            for b in live
            where b.order < a.order && isUser(b) && b.binding.sequence == a.binding.sequence
                && b.binding.context == a.binding.context
                && level(b.binding.block.device) == level(a.binding.block.device)
                && meet(a.binding.scope, b.binding.scope) && b.action != a.action
            {
                // `a` is later; it's kept unless an even later binding at the same place took the key again.
                let later = live.contains { c in
                    c.order > a.order && c.binding.sequence == a.binding.sequence
                        && c.binding.context == a.binding.context
                        && level(c.binding.block.device) == level(a.binding.block.device)
                        && meet(a.binding.scope, c.binding.scope)
                }
                if later { continue }
                guard seen.insert([a.order, b.order]).inserted, let ka = a.action, let kb = b.action else { continue }
                conflicts.append(
                    KeymapConflict(
                        kind: .sameContext, kept: KeymapPlace(a.binding, action: ka),
                        other: KeymapPlace(b.binding, action: kb)))
            }
        }
        // Prefixes, and shadowing: on each focus path, the active bindings, per kind.
        // One per pair of actions: a context's kinds of row may run different ones on a key.
        struct ShadowKey: Hashable {
            let inner: KeySequence
            let innerAction: AppAction
            let context: KeymapContext
            let outer: KeySequence
            let outerAction: AppAction
            let outerContext: KeymapContext
        }
        var shadowSeen: Set<ShadowKey> = []
        for context in KeymapContext.allCases {
            let kinds: [PickerRowKind?] = context.rowKinds.isEmpty ? [nil] : context.rowKinds.map { $0 }
            let resolved = resolvedPaths[context] ?? []
            for entry in resolved {
                guard
                    case .prefixClash(let winner) = entry.issues.first(where: {
                        if case .prefixClash = $0 { true } else { false }
                    }),
                    case .action(let lost) = entry.binding.binding
                else { continue }
                guard
                    let kept = resolved.first(where: {
                        $0.binding.sequence == winner && meet($0.binding.scope, entry.binding.scope)
                    }), case .action(let keptAction) = kept.binding.binding,
                    kept.binding.context == entry.binding.context
                else { continue }
                // At least one of them is the user's: defaults never clash (a test checks).
                guard kept.binding.source != .defaults || entry.binding.source != .defaults else { continue }
                let conflict = KeymapConflict(
                    kind: .prefix, kept: KeymapPlace(kept.binding, action: keptAction),
                    other: KeymapPlace(entry.binding, action: lost))
                if !conflicts.contains(conflict) { conflicts.append(conflict) }
            }
            for kind in kinds {
                guard let parent = context.parent else { continue }
                let outerKind: PickerRowKind? = parent.rowKinds.isEmpty ? nil : kind
                let outside = active(parent, outerKind)
                for active in active(context, kind) where active.context == context {
                    guard case .action(let inner) = active.binding else { continue }
                    // What the same sequence, or one that starts the other, runs just outside this context.
                    for outer in outside where outer.sequence.overlaps(active.sequence) {
                        guard case .action(let outerAction) = outer.binding, outerAction != inner else { continue }
                        let key = ShadowKey(
                            inner: active.sequence, innerAction: inner, context: context, outer: outer.sequence,
                            outerAction: outerAction, outerContext: outer.context)
                        guard shadowSeen.insert(key).inserted else { continue }
                        shadows.append(
                            KeymapShadow(
                                inner: KeymapPlace(active, action: inner),
                                outer: KeymapPlace(outer, action: outerAction)))
                    }
                }
            }
        }
        // Defaults taken at their own context by another action: what they run now.
        for (block, source) in keymap.layers where source == .defaults {
            for b in block.bindings {
                guard case .action(let action) = b.action else { continue }
                let kind: PickerRowKind? =
                    switch b.scope {
                    case .every: nil
                    case .kind(let kind): kind
                    }
                let now = active(block.innermost, kind).first { $0.sequence == b.sequence }?.binding
                if case .action(let now) = now, now != action {
                    takenBy[Taken(action: action, sequence: b.sequence, context: block.innermost)] = now
                }
            }
        }
        self.conflicts = conflicts
        self.shadows = shadows
        self.takenBy = takenBy
        self.resolvedPaths = resolvedPaths
    }

    /// The same, with every built-in action's shortcuts worked out: for the page, which asks for all of them several times
    /// each time it draws. An edit's check asks for few or none.
    public func listed() -> KeymapShortcuts {
        var listed = self
        listed.lists = Dictionary(
            uniqueKeysWithValues: AppAction.builtIn.map { ($0, Self.shortcuts(for: $0, in: resolvedPaths)) })
        return listed
    }

    /// What's active at `context` for a row of `kind`, from the paths resolved once.
    public func active(at context: KeymapContext, kind: PickerRowKind?) -> [ActiveBinding] {
        Keymap.active(resolvedPaths[context] ?? [], kind: kind)
    }

    /// An action's shortcuts on this device: at its context and each one inside it, defaults first in their order
    /// (turned-off ones where they were), then the user's.
    public func shortcuts(for action: AppAction) -> [KeymapShortcut] {
        lists[action] ?? Self.shortcuts(for: action, in: resolvedPaths)
    }

    private static func shortcuts(for action: AppAction, in resolvedPaths: [KeymapContext: [Keymap.Entry]])
        -> [KeymapShortcut]
    {
        var out: [KeymapShortcut] = []
        for context in KeymapContext.allCases where context.isWithin(action.context) {
            let defaults = Self.defaults(of: action, at: context)
            // What runs the action here now, one per sequence, with its issues.
            var current: [(ActiveBinding, [KeymapIssue])] = []
            var sequences: Set<KeySequence> = []
            for entry in resolvedPaths[context] ?? []
            where entry.binding.binding == .action(action) && entry.binding.context == context {
                guard sequences.insert(entry.binding.sequence).inserted else { continue }
                current.append((entry.binding, entry.issues))
            }
            let running = Set(current.map(\.0.sequence))
            let turnedOff = defaults.filter { !running.contains($0) }
            let added = current.filter { !defaults.contains($0.0.sequence) }
            for sequence in defaults {
                if let (binding, issues) = current.first(where: { $0.0.sequence == sequence }) {
                    out.append(
                        KeymapShortcut(
                            sequence: sequence, context: context, state: .untouched, binding: binding, issues: issues))
                }
            }
            // A turned-off default pairs with an added shortcut, in order: that one is changed from it.
            for (index, (binding, issues)) in added.enumerated() {
                let state: ShortcutState =
                    index < turnedOff.count ? .changed(replacing: turnedOff[index]) : .added
                out.append(
                    KeymapShortcut(
                        sequence: binding.sequence, context: context, state: state, binding: binding, issues: issues))
            }
            for sequence in turnedOff.dropFirst(added.count) {
                out.append(
                    KeymapShortcut(sequence: sequence, context: context, state: .turnedOff, binding: nil, issues: []))
            }
        }
        return out
    }

    /// The conflicts a shortcut of `action` is in, kept or not.
    public func conflicts(of action: AppAction, _ sequence: KeySequence, at context: KeymapContext) -> [KeymapConflict]
    {
        conflicts.filter { conflict in
            [conflict.kept, conflict.other].contains { place in
                place.action == action && place.sequence == sequence && place.context == context
            }
        }
    }

    /// The shadowing a shortcut of `action` is in, either side.
    public func shadows(of action: AppAction, _ sequence: KeySequence, at context: KeymapContext) -> [KeymapShadow] {
        shadows.filter { shadow in
            [shadow.inner, shadow.outer].contains { place in
                place.action == action && place.sequence == sequence && place.context == context
            }
        }
    }

    /// What a default of `action` turned off at `context` runs now, when another action took it there.
    public func takenBy(_ action: AppAction, _ sequence: KeySequence, at context: KeymapContext) -> AppAction? {
        takenBy[Taken(action: action, sequence: sequence, context: context)]
    }

    /// The default sequences of `action` bound exactly at `context`, in order.
    static func defaults(of action: AppAction, at context: KeymapContext) -> [KeySequence] {
        var out: [KeySequence] = []
        for block in Keymap.defaults where block.innermost == context {
            for binding in block.bindings where binding.action == .action(action) && !out.contains(binding.sequence) {
                out.append(binding.sequence)
            }
        }
        return out
    }
}
