#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    /// Tests that type into a field, one at a time across all of them: a field taking the focus in one window takes it
    /// from another test's. A suite of them is an extension of this one.
    @MainActor
    @Suite(.serialized)
    enum FieldTypingTests {
        /// Says it's key without being shown: SwiftUI takes the focus from a field in a window that isn't.
        final class KeyWindow: NSWindow {
            override var isKeyWindow: Bool { true }
            override var canBecomeKey: Bool { true }

            /// `view` in a window of `size`, laid out.
            static func showing(_ view: some View, size: CGSize) async -> KeyWindow {
                let host = NSHostingView(rootView: view)
                host.frame = CGRect(origin: .zero, size: size)
                let window = KeyWindow(
                    contentRect: host.frame, styleMask: [.titled], backing: .buffered, defer: false)
                window.isReleasedWhenClosed = false
                window.contentView = host
                await window.settle()
                return window
            }

            /// Give SwiftUI successive layout passes to install deferred views and move the caret. Require a
            /// stable responder and geometry across frames, not just the first layout with no work pending.
            func settle() async {
                // Other suites can occupy the main actor for seconds at startup. Count actual layout
                // opportunities even when the first suspension alone outlasts the deadline.
                let deadline = ContinuousClock.now + .seconds(2)
                var passes = 0
                var stable = 0
                var previous = layout()
                repeat {
                    try? await Task.sleep(for: .milliseconds(12))
                    passes += 1
                    let current = layout()
                    stable = previous == current && contentView?.needsLayout == false ? stable + 1 : 0
                    if stable == 3 { return }
                    previous = current
                } while passes < 8 || ContinuousClock.now < deadline
                Issue.record("The window didn't settle")
            }

            private struct Layout: Equatable {
                let responder: ObjectIdentifier?
                let selection: NSRange?
                let frames: [CGRect]
            }

            private func layout() -> Layout {
                contentView?.layoutSubtreeIfNeeded()
                return Layout(
                    responder: firstResponder.map(ObjectIdentifier.init),
                    selection: (firstResponder as? NSTextView)?.selectedRange(),
                    frames: [contentView?.bounds ?? .zero] + fields.map { $0.convert($0.bounds, to: nil) })
            }

            /// The editable fields, from the leading edge.
            var fields: [NSTextField] {
                func all(_ view: NSView) -> [NSTextField] {
                    if let field = view as? NSTextField, field.isEditable { return [field] }
                    return view.subviews.flatMap(all)
                }
                func leading(_ field: NSTextField) -> CGFloat { field.convert(field.bounds, to: nil).minX }
                return contentView.map(all)?.sorted { leading($0) < leading($1) } ?? []
            }

            /// Replaces the field's text, as typing over it does; the field keeps the focus.
            func type(_ text: String, into field: NSTextField) async throws {
                if field.currentEditor() == nil { #expect(makeFirstResponder(field)) }
                let editor = try #require(field.currentEditor() as? NSTextView)
                editor.selectAll(nil)
                editor.insertText(text, replacementRange: editor.selectedRange())
                await settle()
            }

            /// Return in the field being edited.
            func submit(_ field: NSTextField) async throws {
                try #require(field.currentEditor() as? NSTextView).insertNewline(nil)
                await settle()
            }

            /// Presses the button named `label` as VoiceOver does (the one at `index` of them, from the top); false when
            /// it's disabled.
            func press(_ label: String, at index: Int = 0) async throws -> Bool {
                let buttons = await elements(label).filter { $0.accessibilityRole?() == .button }
                try #require(buttons.indices.contains(index), "no \(label) button at \(index)")
                guard buttons[index].isAccessibilityEnabled?() == true else { return false }
                let pressed = buttons[index].accessibilityPerformPress?() ?? false
                await settle()
                return pressed
            }

            /// Runs `action` of the view named `label` as VoiceOver does; false when it hasn't that action.
            func perform(_ action: String, on label: String) async throws -> Bool {
                let element = try #require(await elements(label).first, "no \(label)")
                let actions = (element.accessibilityCustomActions?() ?? nil) ?? []
                guard let found = actions.first(where: { $0.name == action }) else { return false }
                let done = found.handler?() ?? false
                await settle()
                return done
            }

            /// Runs `action` of the view named `label`, then reads that view's value every few milliseconds: each
            /// different one it had, in order.
            func values(on label: String, after action: String) async throws -> [String] {
                let element = try #require(await elements(label).first, "no \(label)")
                let actions = (element.accessibilityCustomActions?() ?? nil) ?? []
                let found = try #require(actions.first { $0.name == action })
                var values: [String] = []
                _ = found.handler?()
                for _ in 0..<150 {
                    contentView?.layoutSubtreeIfNeeded()
                    let shown = find(label).first as? NSObject
                    if let value = shown?.value(forKey: "accessibilityValueDescription") as? String,
                        value != values.last
                    {
                        values.append(value)
                    }
                    try await Task.sleep(for: .milliseconds(3))
                }
                return values
            }

            /// Whether there's a view named `label`.
            func has(_ label: String) async -> Bool { await !elements(label).isEmpty }

            /// Where the button named `label` is on the screen; nil when there's none.
            func frame(of label: String) async -> CGRect? {
                await elements(label).first { $0.accessibilityRole?() == .button }?.accessibilityFrame?()
            }

            /// Whether `text` is in a view's label or value.
            func shows(_ text: String) async -> Bool {
                _ = await elements(text)
                func shows(_ element: AnyObject) -> Bool {
                    // A plain text says itself as its value, which SwiftUI's elements answer by name only.
                    let value = (element as? NSObject)?.value(forKey: "accessibilityValue") as? String
                    if [element.accessibilityLabel?(), value].contains(where: { $0?.contains(text) == true }) {
                        return true
                    }
                    let children = (element.accessibilityChildren?() ?? nil) ?? []
                    return children.contains { shows($0 as AnyObject) }
                }
                return contentView.map(shows) ?? false
            }

            /// The views named `label`, from the top.
            private func elements(_ label: String) async -> [AnyObject] {
                // SwiftUI describes its views only once an assistive app asks.
                // An assistive app sets this attribute through the old informal protocol, and NSAccessibilityProtocol has
                // no property for it: sent by name, as the declared method is deprecated.
                NSApplication.shared.perform(
                    NSSelectorFromString("accessibilitySetValue:forAttribute:"), with: true as NSNumber,
                    with: "AXEnhancedUserInterface")
                // A missing label is also an assertion: give a late element the whole observation window.
                let deadline = ContinuousClock.now + .milliseconds(180)
                repeat {
                    contentView?.layoutSubtreeIfNeeded()
                    let matches = find(label)
                    if !matches.isEmpty { return matches }
                    try? await Task.sleep(for: .milliseconds(10))
                } while ContinuousClock.now < deadline
                return find(label)
            }

            private func find(_ label: String) -> [AnyObject] {
                // SwiftUI's elements answer the accessibility messages without declaring the protocol.
                func find(_ element: AnyObject) -> [AnyObject] {
                    if element.accessibilityLabel?() == label { return [element] }
                    let children = (element.accessibilityChildren?() ?? nil) ?? []
                    return children.flatMap { find($0 as AnyObject) }
                }
                return contentView.map(find) ?? []
            }

            func leaveField() async {
                makeFirstResponder(nil)
                await settle()
            }
        }
    }
#endif
