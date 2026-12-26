#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    @MainActor
    struct InlineTextTests {
        @Test func namesInBackticksAreCode() {
            #expect(
                PitonInlineText.parts("Let the agent use `deploy_preview`?") == [
                    .text("Let the agent use "), .code("deploy_preview"), .text("?"),
                ])
            #expect(PitonInlineText.parts("`a` and `b`") == [.code("a"), .text(" and "), .code("b")])
            #expect(PitonInlineText.parts("5` long") == [.text("5` long")], "a mark without its pair is the text's")
            #expect(PitonInlineText.plain("Edit `a.ts`?") == "Edit a.ts?")
        }

        /// A word's cap keeps its text and the room around it, however little its row offers.
        @Test func aKeycapIsNeverSqueezed() {
            func width(in offered: CGFloat) -> CGFloat {
                NSHostingController(rootView: PitonKeycap(KeyChord(.space)))
                    .sizeThatFits(in: CGSize(width: offered, height: 100)).width
            }
            #expect(width(in: 30) == width(in: 500))
        }
    }
#endif
