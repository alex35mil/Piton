#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    /// The number control's field: when what's typed reaches the value, and what replaces it.
    @MainActor
    @Suite(.serialized)
    struct StepperTests {
        @Observable final class Model {
            var value = 12.0
            /// What the control wrote.
            var writes: [Double] = []
        }

        /// Says it's key without being shown: SwiftUI takes the focus from a field in a window that isn't.
        private final class KeyWindow: NSWindow {
            override var isKeyWindow: Bool { true }
            override var canBecomeKey: Bool { true }
        }

        private struct Control: View {
            let model: Model
            let live: Bool

            var body: some View {
                PitonStepper(
                    "Number",
                    value: Binding(
                        get: { model.value },
                        set: {
                            model.writes.append($0)
                            model.value = $0
                        }),
                    amount: SettingAmount(min: 1, max: 65535, step: 1), live: live)
            }
        }

        private func show(_ model: Model, live: Bool) async throws -> (window: NSWindow, field: NSTextField) {
            let host = NSHostingView(rootView: Control(model: model, live: live))
            host.frame = CGRect(x: 0, y: 0, width: 300, height: 80)
            let window = KeyWindow(contentRect: host.frame, styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = host
            await settle(window)
            return (window, try #require(Self.field(in: host)))
        }

        private static func field(in view: NSView) -> NSTextField? {
            if let field = view as? NSTextField, field.isEditable { return field }
            return view.subviews.lazy.compactMap(field(in:)).first
        }

        private func settle(_ window: NSWindow) async {
            for _ in 0..<8 {
                window.contentView?.layoutSubtreeIfNeeded()
                try? await Task.sleep(for: .milliseconds(20))
            }
        }

        /// Replaces the field's text, as typing over it does; the field keeps the focus.
        private func type(_ text: String, into field: NSTextField, _ window: NSWindow) async throws {
            #expect(window.makeFirstResponder(field))
            let editor = try #require(field.currentEditor() as? NSTextView)
            editor.selectAll(nil)
            editor.insertText(text, replacementRange: editor.selectedRange())
            await settle(window)
        }

        @Test func aTypedNumberIsTakenOnLeavingTheField() async throws {
            let model = Model()
            let (window, field) = try await show(model, live: false)
            try await type("20", into: field, window)
            #expect(field.currentEditor() != nil && model.writes.isEmpty, "not while it's typed")
            window.makeFirstResponder(nil)
            await settle(window)
            #expect(model.writes == [20])
        }

        /// Reset after Return, which keeps the focus: the number typed isn't written back on leaving the field.
        @Test func aValueChangedElsewhereReplacesWhatWasTyped() async throws {
            let model = Model()
            let (window, field) = try await show(model, live: false)
            try await type("20", into: field, window)
            let editor = try #require(field.currentEditor() as? NSTextView)
            editor.insertNewline(nil)
            await settle(window)
            #expect(model.writes == [20])
            model.value = 12
            await settle(window)
            #expect(field.currentEditor() != nil, "still edited")
            window.makeFirstResponder(nil)
            await settle(window)
            #expect(model.value == 12 && model.writes == [20])
        }

        /// A port typed and not submitted is there for the button that saves it.
        @Test func aLiveNumberIsTakenAsItsTyped() async throws {
            let model = Model()
            let (window, field) = try await show(model, live: true)
            try await type("8000", into: field, window)
            #expect(model.value == 8000)
            #expect(field.currentEditor() != nil, "still edited")
        }
    }
#endif
