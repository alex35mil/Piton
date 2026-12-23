#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    extension FieldTypingTests {
        /// The number control's field: when what's typed reaches the value, and what replaces it.
        @MainActor
        struct StepperTests {
            @Observable final class Model {
                var value = 12.0
                /// What the control wrote.
                var writes: [Double] = []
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

            private func show(_ model: Model, live: Bool) async throws -> (window: KeyWindow, field: NSTextField) {
                let window = await KeyWindow.showing(
                    Control(model: model, live: live), size: CGSize(width: 300, height: 80))
                return (window, try #require(window.fields.first))
            }

            @Test func aTypedNumberIsTakenOnLeavingTheField() async throws {
                let model = Model()
                let (window, field) = try await show(model, live: false)
                try await window.type("20", into: field)
                #expect(field.currentEditor() != nil && model.writes.isEmpty, "not while it's typed")
                await window.leaveField()
                #expect(model.writes == [20])
            }

            /// Reset after Return, which keeps the focus: the number typed isn't written back on leaving the field.
            @Test func aValueChangedElsewhereReplacesWhatWasTyped() async throws {
                let model = Model()
                let (window, field) = try await show(model, live: false)
                try await window.type("20", into: field)
                try await window.submit(field)
                #expect(model.writes == [20])
                model.value = 12
                await window.settle()
                #expect(field.currentEditor() != nil, "still edited")
                await window.leaveField()
                #expect(model.value == 12 && model.writes == [20])
            }

            /// A port typed and not submitted is there for the button that saves it.
            @Test func aLiveNumberIsTakenAsItsTyped() async throws {
                let model = Model()
                let (window, field) = try await show(model, live: true)
                try await window.type("8000", into: field)
                #expect(model.value == 8000)
                #expect(field.currentEditor() != nil, "still edited")
            }
        }
    }
#endif
