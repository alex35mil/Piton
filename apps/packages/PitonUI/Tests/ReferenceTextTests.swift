#if os(macOS)
    import AppKit
    import SwiftUI
    import Testing

    @testable import PitonBenchFixture
    @testable import PitonKit
    @testable import PitonUI

    extension FieldTypingTests {
        /// References in the texts of a conversation and in a prompt box.
        @MainActor @Suite struct References {
            private static let login = Reference.file(path: "src/auth/login.rs")
            private static let written = WrittenReference(written: "[file: src/auth/login.rs]", reference: login)

            private func text(_ message: String) -> NSAttributedString {
                let theme = Theme(Theme.builtIn, appearance: .dark)
                let source = MarkdownText(
                    document: MarkdownDocument(message, references: [Self.written]),
                    style: MarkdownStyle(theme: theme, typography: theme.typography, tone: .primary),
                    embeds: MarkdownEmbeds(id: 0, sources: [], openCode: []) { _, _ in
                        .init(content: .init(make: { NSView() }, update: { _ in true }), height: 10, unfolded: 10)
                    })
                let output = NSMutableAttributedString()
                for piece in source.pieces(width: 600) { output.append(piece.make()) }
                return output
            }

            @Test func aCopyHasWhatTheAgentGot() {
                let text = text("Fix \(Self.written.written) now")
                #expect(text.string == "Fix \u{FFFC}\u{2060}auth/login.rs now")
                let all = NSRange(location: 0, length: text.length)
                #expect(CopiedText.plain(text, in: all) == "Fix [file: src/auth/login.rs] now")
                #expect(QuotedText.parts(of: text, in: all) == [.text("Fix [file: src/auth/login.rs] now")])
            }

            /// The symbol before the label is no character of the text to a search, as it isn't to the daemon's.
            @Test func aSearchPassesOverTheSymbol() {
                let text = text("in \(Self.written.written), in auth")
                func found(_ phrase: String) -> [String] {
                    TextMatch.all(.phrase(phrase), in: text).compactMap { match in
                        guard case .text(let range) = match else { return nil }
                        return (text.string as NSString).substring(with: range)
                    }
                }
                #expect(found("in auth") == ["in \u{FFFC}\u{2060}auth", "in auth"])
                #expect(found("login") == ["login"] && found("rs, in") == ["rs, in"])
                #expect(found("src/").isEmpty, "the chip doesn't show it")
            }

            private struct Screen: View {
                let actions: ActionHandler
                let viewer = ImageViewerModel()

                var body: some View {
                    SessionView(store: actions.store, session: 7, chrome: .none)
                        .windowOverlays(store: actions.store, isFront: true)
                        .environment(viewer).environment(actions)
                        .environment(\.theme, Theme(Theme.builtIn, appearance: .dark))
                }
            }

            private func views<V: NSView>(_ view: NSView, as type: V.Type) -> [V] {
                ((view as? V).map { [$0] } ?? []) + view.subviews.flatMap { views($0, as: type) }
            }

            /// Presses at the middle of character `index` and lets go at `release`'s, there when it's nil.
            private func click(
                _ text: NSTextView, at index: Int, release: Int? = nil, offer: ReferenceOffer?,
                _ find: (Int, NSTextStorage) -> Reference?
            ) throws {
                func event(_ type: NSEvent.EventType, at index: Int) throws -> NSEvent {
                    let window = try #require(text.window)
                    let screen = text.firstRect(
                        forCharacterRange: NSRange(location: index, length: 1), actualRange: nil)
                    let place = window.convertFromScreen(screen)
                    return try #require(
                        NSEvent.mouseEvent(
                            with: type, location: CGPoint(x: place.midX, y: place.midY), modifierFlags: [],
                            timestamp: 0,
                            windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)
                    )
                }
                let down = try event(.leftMouseDown, at: index)
                let up = try event(.leftMouseUp, at: release ?? index)
                text.press(text.reference(under: down, find), down, offer: offer) { up }
            }

            @Test func aClickInTheConversationOpensIt() async throws {
                let actions = handler()
                actions.store.sessions = [try liveSession(.idle)]
                guard case .object(var user) = LongConversation.user(id: 1, text: "Fix \(Self.written.written) now")
                else {
                    return
                }
                user["content"] = .array([
                    .object([
                        "type": .string("text"), "text": .string("Fix \(Self.written.written) now"),
                        "references": .array([Self.written.json]),
                    ])
                ])
                let snapshot = LongConversation.snapshot(
                    session: 7, seq: 0, items: [.object(user)], hasMore: false, title: "Fix login", status: .idle)
                var model = SessionModel(session: 7)
                try model.apply(try JSONDecoder().decode(Snapshot.self, from: JSONEncoder().encode(snapshot)))
                actions.store.models[7] = model
                actions.select(7)
                let window = await KeyWindow.showing(Screen(actions: actions), size: CGSize(width: 800, height: 700))
                await window.settle()
                let content = try #require(window.contentView)
                let message = try #require(views(content, as: TextKitView.self).first { $0.string.hasPrefix("Fix") })
                var opened: [Reference] = []
                var offered = true
                let list = try #require(views(content, as: ConversationScrollView.self).first)
                list.references = ReferenceOffer(
                    canOpen: { _ in offered }, open: { opened.append($0) }, actions: { nil })
                try click(message, at: 1, offer: message.references, ReferenceText.reference)
                try click(message, at: 8, release: 1, offer: message.references, ReferenceText.reference)
                #expect(opened.isEmpty)
                try click(message, at: 8, offer: message.references, ReferenceText.reference)
                #expect(opened == [Self.login])
                offered = false
                try click(message, at: 8, offer: message.references, ReferenceText.reference)
                #expect(opened.count == 1, "its session ended")
            }

            @Test func aClickOnAChipOpensItAndOnTheTextDoesnt() async throws {
                let window = KeyWindow(
                    contentRect: CGRect(x: 0, y: 0, width: 400, height: 200), styleMask: [.titled], backing: .buffered,
                    defer: false)
                window.isReleasedWhenClosed = false
                let scroll = PromptScrollView()
                window.contentView = scroll
                let text = scroll.text
                var opened: [Reference] = []
                var offered = true
                text.actions = PromptTextActions(
                    submit: {}, attach: { _ in }, press: { _ in false }, caret: { _ in },
                    references: ReferenceOffer(canOpen: { _ in offered }, open: { opened.append($0) }, actions: { nil })
                )
                text.show(
                    MessageText([.text("see "), .reference(Self.login), .text(" now")]),
                    style: PromptTextStyle(theme: Theme(Theme.builtIn, appearance: .dark), state: .enabled))
                await window.settle()
                let chip: (Int, NSTextStorage) -> Reference? = {
                    $1.attribute(.pitonChip, at: $0, effectiveRange: nil) as? Reference
                }
                try click(text, at: 1, offer: text.actions?.references, chip)
                #expect(opened.isEmpty)
                try click(text, at: 4, offer: text.actions?.references, chip)
                #expect(opened == [Self.login])
                offered = false
                try click(text, at: 4, offer: text.actions?.references, chip)
                #expect(opened.count == 1)
            }
        }
    }
#endif
