// Finds each hosting view's ViewGraph by reflection, and says which graph attributes are the bodies of changed views.
// Private: the path `_base.viewGraph.viewGraph`, and the name of a body's attribute (`...BodyAccessor<Module.View>...`).
import Foundation
import SwiftUI

#if canImport(UIKit)
    import UIKit
    typealias HostView = UIView
#else
    import AppKit
    typealias HostView = NSView
#endif

@_silgen_name("piton_redraw_graph")
func redrawGraph(_ viewGraph: UnsafeMutableRawPointer, _ counts: UnsafeMutablePointer<Int32>) -> Bool

/// What the current patch changed, as `Module.Type`.
nonisolated(unsafe) private var changed: [String] = []
/// The names of the attribute types seen, `nil` for one that's no body.
nonisolated(unsafe) private var bodyNames: [UnsafeRawPointer: String?] = [:]

/// Which of the changed types' bodies an attribute of `type` is, or -1.
@_cdecl("piton_changed_type")
public func changedType(_ type: UnsafeRawPointer) -> Int32 {
    let name: String?
    if let known = bodyNames[type] {
        name = known
    } else {
        let full = _typeName(unsafeBitCast(type, to: Any.Type.self), qualified: true)
        name = full.contains("BodyAccessor<") ? full : nil
        bodyNames[type] = name
    }
    guard let name else { return -1 }
    let index = changed.firstIndex { type in
        // A private view's name has where it's declared in it: `Module.(unknown context at $1abc).View`.
        let parts = type.split(separator: ".", maxSplits: 1)
        return ["<\(type)", "<\(parts[0]).(unknown context"].contains { name.contains($0) }
            && [".\(parts[1])>", ".\(parts[1])<"].contains { name.contains($0) }
    }
    return Int32(index ?? -1)
}

/// What an erased body returns.
@_cdecl("piton_value_type") public func valueType() -> UnsafeRawPointer {
    unsafeBitCast(DebugReplaceableView.self as Any.Type, to: UnsafeRawPointer.self)
}

@MainActor private func viewGraph(in value: Any, depth: Int) -> AnyObject? {
    if String(describing: type(of: value)) == "ViewGraph" { return value as AnyObject }
    guard depth > 0 else { return nil }
    var level: Mirror? = Mirror(reflecting: value)
    while let current = level {
        for child in current.children
        where ["_base", "base", "viewGraph", "_viewGraph", "some"].contains(child.label ?? "") {
            if let found = viewGraph(in: child.value, depth: depth - 1) { return found }
        }
        level = current.superclassMirror
    }
    return nil
}

@MainActor private func hosts(in view: HostView) -> [HostView] {
    // A subclass of a hosting view counts too.
    let classes = sequence(first: type(of: view) as AnyClass, next: { class_getSuperclass($0) })
    let own = classes.contains { NSStringFromClass($0).contains("HostingView") } ? [view] : []
    return own + view.subviews.flatMap { hosts(in: $0) }
}

@MainActor private func roots() -> [HostView] {
    #if canImport(UIKit)
        UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap(\.windows)
    #else
        NSApplication.shared.windows.compactMap(\.contentView)
    #endif
}

/// Runs the bodies of `types` again wherever they're on screen. Answers how many of each ran.
@MainActor private func redraw(_ types: [String]) -> [String: Any] {
    changed = types
    var counts = [Int32](repeating: 0, count: types.count)
    for view in roots().flatMap({ hosts(in: $0) }) {
        guard let graph = viewGraph(in: view, depth: 5) else { continue }
        guard redrawGraph(Unmanaged.passUnretained(graph).toOpaque(), &counts) else {
            return ["kind": "failed", "reason": "this version of SwiftUI can't be hot reloaded"]
        }
        #if canImport(UIKit)
            view.setNeedsLayout()
        #else
            view.needsLayout = true
        #endif
    }
    return ["kind": "loaded", "bodies": Dictionary(uniqueKeysWithValues: zip(types, counts.map(Int.init)))]
}

@_cdecl("piton_redraw") public func pitonRedraw(_ types: UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>? {
    let types = String(cString: types).split(separator: "\n").map(String.init)
    let said = MainActor.assumeIsolated {
        (try? JSONSerialization.data(withJSONObject: redraw(types))) ?? Data("{}".utf8)
    }
    return strdup(String(decoding: said, as: UTF8.self))
}
