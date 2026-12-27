#if os(macOS)
    import AppKit
    import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    extension FieldTypingTests {
        /// The list editor's pairs: a draft's two fields, and a row's two fields changed together.
        @MainActor
        struct ListEditorTests {
            @Observable final class Model {
                var texts = ["", ""]
                var saves = 0
            }

            private struct Draft: View {
                @Bindable var model: Model

                var body: some View {
                    HStack {
                        EditorDraftFields(
                            placeholders: ["first", "second"], texts: $model.texts, save: { model.saves += 1 })
                    }
                }
            }

            private static let size = CGSize(width: 500, height: 120)

            /// Return in a new pair's first field moves to the second; the pair is saved once both have text.
            @Test func aPairsDraftIsSavedOnceBothFieldsHaveText() async throws {
                let model = Model()
                let window = await KeyWindow.showing(Draft(model: model), size: Self.size)
                let fields = window.fields
                try #require(fields.count == 2)
                try await window.type("Brewing", into: fields[0])
                try await window.submit(fields[0])
                #expect(model.saves == 0 && fields[1].currentEditor() != nil, "on to the second field")
                try await window.type("Brewed", into: fields[1])
                try await window.submit(fields[1])
                #expect(model.saves == 1 && model.texts == ["Brewing", "Brewed"])
            }

            /// Add's draft: one text or two.
            @Test func addDraftsOneFieldOrTwo() throws {
                var added: [String] = []
                let single = try #require(
                    EditorDraft(.draft(placeholder: "Item", commit: { added = [$0] }, cancel: {})))
                single.commit(["one"])
                #expect(single.placeholders == ["Item"] && added == ["one"])
                let pair = try #require(EditorDraft(.pair(first: "a", second: "b", commit: { added = [$0, $1] })))
                pair.commit(["one", "two"])
                #expect(pair.placeholders == ["a", "b"] && added == ["one", "two"])
                #expect(!pair.isComplete(["one", " "]))
                let stacked = try #require(
                    EditorDraft(
                        .stacked(first: "a", second: "b", commit: { added = [$0, $1] }, cancel: {})))
                #expect(
                    stacked.isComplete(["one", ""]) && !stacked.isComplete([" ", "two"]), "the second is optional")
                #expect(EditorDraft(.none) == nil && EditorDraft(.menu([])) == nil)
            }

            /// Return in either field of a pair's row submits both texts; a refused change puts both back.
            @Test func aPairsRowIsChangedAsAWhole() async throws {
                final class Changes { var sent: [[String]] = [] }
                let changes = Changes()
                let editor = PitonListEditor<EmptyView, EmptyView>(
                    "Pairs",
                    rows: [
                        EditorRow(
                            id: "0", text: "Brewing",
                            name: .pair(
                                second: "Brewed",
                                change: { first, second in
                                    changes.sent.append([first, second])
                                    return false
                                }), remove: {})
                    ],
                    add: .none, scoped: false)
                let store = Store(
                    endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: .mac,
                    unsent: .memory)
                let window = await KeyWindow.showing(
                    editor.environment(ActionHandler(store: store)), size: Self.size)
                let fields = window.fields
                try #require(fields.count == 2)
                #expect(fields.map(\.stringValue) == ["Brewing", "Brewed"])
                try await window.type("Roasting", into: fields[0])
                try await window.type("Roasted", into: fields[1])
                #expect(changes.sent.isEmpty, "not while it's typed")
                try await window.submit(fields[1])
                #expect(changes.sent == [["Roasting", "Roasted"]])
                await window.leaveField()
                #expect(fields.map(\.stringValue) == ["Brewing", "Brewed"], "refused: what the file has")
            }
        }
    }
#endif
