#if os(macOS)
    import AppKit
    @testable import PitonKit
    import SwiftUI
    import Testing

    @testable import PitonUI

    extension FieldTypingTests {
        /// The controls under a prompt box's text: the one button at their end, the key that stops the agent, and the settings,
        /// on the row or behind one button.
        @MainActor @Suite struct PromptControls {
            @MainActor @Observable final class Box {
                var working = true
                var editing = false
                var settings = PromptSettings.testing
                var sent: [SendMode] = []
                var stopped = 0
                /// How long a press on Stop may be meant for the button before it.
                var pressMeantForAnother = Duration.zero
                let actions: ActionHandler
                let draft: PromptDraft
                let images: DraftImages

                init(_ text: MessageText = "", images attached: [DraftImage] = [], device: ClientDevice = .mac) {
                    actions = handler(device: device)
                    draft = PromptDraft(target: .session(7), save: { _, _, _, _ in nil }, sendTarget: { _, _ in })
                    draft.edit(text)
                    images = DraftImages(store: actions.store, draft: draft, attached: attached)
                }
            }

            struct Screen: View {
                let box: Box
                @State private var viewer = ImageViewerModel()

                var body: some View {
                    VStack {
                        Spacer(minLength: 0)
                        PromptBox(
                            store: box.actions.store, place: .session(7), draft: box.draft, images: box.images,
                            placeholder: "Message",
                            send: .live(
                                working: box.working,
                                send: { mode, _ in
                                    box.sent.append(mode)
                                    box.draft.edit("")
                                }, stop: { box.stopped += 1 },
                                editing: box.editing ? QueueEditing(lane: .steer) {} : nil, editLast: nil),
                            settings: box.settings)
                    }
                    .windowOverlays(store: box.actions.store, isFront: true)
                    .environment(viewer)
                    .environment(\.pressMeantForAnother, box.pressMeantForAnother)
                    .keyDispatch(box.actions).environment(box.actions)
                }
            }

            private func showing(_ box: Box, width: CGFloat = 700) async -> KeyWindow {
                await KeyWindow.showing(Screen(box: box), size: CGSize(width: width, height: 600))
            }

            private static let image = DraftImage(id: "a", mimeType: "image/png", size: 1)
            private static let stop = KeyChord(.c, [.control])

            // MARK: The button

            @Test func anEmptyBoxStopsAndOneWithSomethingSteers() async throws {
                let box = Box()
                let window = await showing(box)
                #expect(await window.has("Stop"))
                #expect(await !window.has("Steer"))
                box.draft.edit("  \n")
                await window.settle()
                #expect(await window.has("Stop"), "blank text isn't sent")
                for text: MessageText in ["now", MessageText([.reference(.file(path: "a.swift"))])] {
                    box.draft.edit(text)
                    await window.settle()
                    #expect(await window.has("Steer"))
                    #expect(await !window.has("Stop"))
                }
                box.draft.edit("")
                box.editing = true
                await window.settle()
                #expect(await window.has("Steer"), "saving a queued message empty removes it")
                box.editing = false
                box.working = false
                await window.settle()
                #expect(await window.has("Send"))
                #expect(await !window.has("Stop"))
            }

            @Test func anImageAloneSteers() async throws {
                let window = await showing(Box(images: [Self.image]))
                #expect(await window.has("Steer"))
                #expect(await !window.has("Stop"))
            }

            /// Sending empties the box, and Stop is where Steer was.
            @Test func aDoublePressOnSteerDoesntStop() async throws {
                let box = Box("now")
                box.pressMeantForAnother = .seconds(60)
                let window = await showing(box)
                #expect(try await window.press("Steer"))
                #expect(box.sent == [.steer])
                _ = try await window.press("Stop")
                #expect(box.stopped == 0)
                box.pressMeantForAnother = .zero
                await window.settle()
                _ = try await window.press("Stop")
                #expect(box.stopped == 1)
            }

            /// The agent starts working once the message is there, a moment after Send.
            @Test func aDoublePressOnSendDoesntStop() async throws {
                let box = Box("go")
                box.working = false
                box.pressMeantForAnother = .seconds(60)
                let window = await showing(box)
                #expect(try await window.press("Send"))
                box.working = true
                await window.settle()
                _ = try await window.press("Stop")
                #expect(box.sent == [.prompt] && box.stopped == 0)
            }

            @Test func theMenuFollowsUpAndStopsKeepingTheDraft() async throws {
                let box = Box("draft")
                let window = await showing(box)
                #expect(try await window.press("More"))
                #expect(await window.shows("Steer now"))
                #expect(try await window.press("Stop, \(KeyEquivalents.display(KeySequence(Self.stop)))"))
                #expect(box.stopped == 1 && box.actions.menu == nil)
                #expect(box.draft.text == "draft" && box.sent.isEmpty)
                #expect(try await window.press("More"))
                #expect(
                    try await window.press(
                        "Follow up after, \(KeyEquivalents.display(KeySequence(KeyChord(.return, [.option]))))"))
                #expect(box.sent == [.followUp])
            }

            // MARK: The key

            /// The window on a session with `status`, which no daemon is there to stop: trying to shows why it didn't.
            private func onSession(_ status: SessionStatus) throws -> ActionHandler {
                let actions = handler()
                actions.store.sessions = [try liveSession(status)]
                actions.selected = .session(7)
                return actions
            }

            private func triedToStop(_ actions: ActionHandler) async throws -> Bool {
                for _ in 0..<20 where actions.dialog == nil { try await Task.sleep(for: .milliseconds(5)) }
                return actions.dialog != nil
            }

            @Test(arguments: [KeymapContext.prompt, .conversation, .app]) func controlCStops(from: KeymapContext)
                async throws
            {
                let actions = try onSession(.working)
                actions.focused = from
                #expect(actions.canRun(.stopAgent))
                #expect(actions.press(Self.stop) == .run(.stopAgent))
                #expect(try await triedToStop(actions))
            }

            @Test func anIdleAgentHasNothingToStop() async throws {
                let actions = try onSession(.idle)
                actions.focused = .prompt
                #expect(!actions.canRun(.stopAgent))
                #expect(actions.press(Self.stop) == .run(.stopAgent), "the key is still taken")
                #expect(try await !triedToStop(actions))
            }

            /// Held since it said no to a question, whose keys went back to the box.
            @Test func aHeldKeyDoesntStop() async throws {
                let actions = try onSession(.working)
                actions.focused = .prompt
                #expect(actions.press(Self.stop, held: true) == .run(.stopAgent))
                #expect(try await !triedToStop(actions))
                #expect(actions.press(Self.stop) == .run(.stopAgent))
                #expect(try await triedToStop(actions))
            }

            /// Real presses: the event says it repeats.
            @Test func aHeldKeyDoesntStopFromTheKeyboard() async throws {
                let box = Box("draft")
                let actions = box.actions
                actions.store.sessions = [try liveSession(.working)]
                actions.selected = .session(7)
                let window = await showing(box)
                for other in NSApp.windows where other !== window { other.makeFirstResponder(nil) }
                for _ in 0..<50 where actions.focused != .prompt {
                    window.makeFirstResponder(window.promptText)
                    await window.settle()
                }
                func press(again: Bool) async throws {
                    NSApplication.shared.sendEvent(
                        try #require(
                            NSEvent.keyEvent(
                                with: .keyDown, location: .zero, modifierFlags: .control, timestamp: 0,
                                windowNumber: window.windowNumber, context: nil, characters: "\u{3}",
                                charactersIgnoringModifiers: "c", isARepeat: again, keyCode: 8)))
                    await window.settle()
                }
                try await press(again: true)
                #expect(try await !triedToStop(actions))
                try await press(again: false)
                #expect(try await triedToStop(actions))
                #expect(box.draft.text == "draft")
            }

            @Test func anExpandedPromptStaysAsItStops() async throws {
                let box = Box("draft")
                let actions = box.actions
                actions.store.sessions = [try liveSession(.working)]
                actions.selected = .session(7)
                let window = await showing(box)
                actions.perform(.toggleFullWindowPrompt, on: KeymapContext.prompt.path)
                await window.settle()
                #expect(actions.expandedPrompt != nil)
                actions.perform(.stopAgent, on: KeymapContext.prompt.path)
                #expect(try await triedToStop(actions))
                #expect(actions.expandedPrompt != nil && box.draft.text == "draft")
            }

            @Test func thePaletteHasItWhileTheAgentWorks() async throws {
                for (status, listed) in [(SessionStatus.working, true), (.idle, false)] {
                    let box = Box()
                    box.actions.store.sessions = [try liveSession(status)]
                    box.actions.selected = .session(7)
                    let window = await showing(box)
                    box.actions.palette = KeymapContext.prompt.path
                    await window.settle()
                    let palette = try #require(box.actions.activePicker?.model)
                    palette.query = "stop agent"
                    await window.settle()
                    #expect(await window.shows("Stop Agent") == listed)
                }
            }

            // MARK: The settings

            private static func settings(_ runtime: SessionRuntime, gates: Bool = true) -> PromptSettings {
                let opus = ModelOption(provider: "a", id: "opus", name: "Claude Opus", thinking: [.off, .high])
                return PromptSettings(
                    model: ModelSetting(
                        source: .live(7), project: nil, choice: .defaults, current: (opus, .high), choose: { _ in }),
                    place: SessionPlaceSetting(
                        checkout: .constant(.newWorker), runtime: .constant(runtime), workers: ["fix"]),
                    gates: gates ? GatesSetting(gates: .defaults, change: { _, _ in }) : nil)
            }

            @Test func theLayoutFollowsTheDeviceAndTheBoxsWidth() {
                for width: CGFloat? in [nil, 360, 900] {
                    #expect(PromptControlsLayout(device: .mac, width: width) == .row)
                    #expect(PromptControlsLayout(device: .iphone, width: width) == .touch)
                }
                #expect(PromptControlsLayout(device: .ipad, width: nil) == .row)
                #expect(PromptControlsLayout(device: .ipad, width: 700) == .row)
                #expect(PromptControlsLayout(device: .ipad, width: 380) == .touch)
            }

            /// Every button is at least 44 by 44, and none touches the next.
            @Test func theIPhonesButtonsAreBigEnoughAndApart() async throws {
                let box = Box("draft", device: .iphone)
                box.settings = Self.settings(.host)
                let window = await showing(box, width: 375)
                func check(_ labels: [String]) async throws {
                    var end = -CGFloat.infinity
                    for label in labels {
                        let frame = try #require(await window.frame(of: label), "\(label)")
                        #expect(frame.width >= 44 && frame.height >= 44, "\(label): \(frame)")
                        #expect(frame.minX >= end + 4, "\(label) is too close to the one before it")
                        end = frame.maxX
                    }
                }
                try await check(["Attach images", "Prompt settings", "Steer", "More"])
                box.draft.edit("")
                await window.settle()
                try await check(["Attach images", "Prompt settings", "Stop"])
                box.working = false
                await window.settle()
                try await check(["Attach images", "Prompt settings", "Send"])
            }

            @Test func theMacKeepsItsRow() async throws {
                let box = Box()
                box.settings = Self.settings(.sandbox)
                let window = await showing(box, width: 375)
                #expect(await window.has("Gates"))
                #expect(await !window.has("Prompt settings"))
                #expect(try #require(await window.frame(of: "Stop")).height == 28)
            }

            /// The keys open the menus beside the settings button, without the sheet.
            @Test func theKeysOpenTheSettingsMenus() async throws {
                let box = Box(device: .iphone)
                box.settings = Self.settings(.sandbox)
                let window = await showing(box, width: 390)
                let actions = box.actions
                for action in [AppAction.openGates, .openModels] {
                    actions.perform(action, on: KeymapContext.prompt.path)
                    await window.settle()
                    #expect(actions.menu != nil && actions.promptSettingsSheet == nil, "\(action)")
                    actions.menu = nil
                    await window.settle()
                }
            }

            /// Another place's list loads (the runtime changed): no row goes and comes back under the finger.
            @Test func theRowsStayWhileAnotherListLoads() async throws {
                let actions = handler(device: .iphone)
                let opus = ModelOption(provider: "a", id: "opus", name: "Opus", thinking: [.off])
                let list = ModelList(providers: ["a"], models: [opus], defaults: .init(model: opus.ref, thinking: .off))
                let setting = ModelSetting(source: .live(7), project: nil, choice: .defaults, choose: { _ in })
                let menu = ModelMenu(source: .live(7), choice: .defaults, list: list, model: opus, thinking: .off)
                let window = await KeyWindow.showing(
                    PromptSettingsSheet(
                        settings: PromptSettings(model: setting),
                        models: ModelsRead(
                            load: .loading, shown: nil, menu: nil, lastMenu: menu, ask: { _ in .loading }), done: {}
                    ).environment(actions), size: CGSize(width: 390, height: 600))
                #expect(await window.shows("Reviewer"))
            }

            /// The model that shows as chosen may be only what a default comes to: choosing it says so.
            @Test func choosingTheCheckedModelFixesIt() async throws {
                let actions = handler(device: .iphone)
                let opus = ModelOption(provider: "a", id: "opus", name: "Claude Opus", thinking: [.off, .high])
                var picked: [ModelPick] = []
                let page = ChoicePage(
                    title: "Model",
                    sections: [
                        .init(choices: [
                            .init(id: "opus", title: "Claude Opus", chosen: true) {
                                picked.append(.models(ModelChoice(model: .exact(opus.ref))))
                            }
                        ])
                    ])
                let window = await KeyWindow.showing(
                    NavigationStack { page }.environment(actions), size: CGSize(width: 390, height: 600))
                #expect(try await window.press("Claude Opus, Chosen"))
                #expect(picked == [.models(ModelChoice(model: .exact(opus.ref)))])
            }

            /// The sheet has what the box's row has, and nothing it hasn't.
            @Test func theSheetHasWhatTheRowHas() async throws {
                func sheet(_ settings: PromptSettings) async -> KeyWindow {
                    let actions = handler(device: .iphone)
                    return await KeyWindow.showing(
                        ModelListReader(store: actions.store, setting: settings.model) { read in
                            PromptSettingsSheet(settings: settings, models: read, done: {})
                        }
                        .environment(actions),
                        size: CGSize(width: 390, height: 700))
                }
                let new = await sheet(Self.settings(.host))
                #expect(await new.shows("Claude Opus"))
                for title in ["Model", "Thinking", "Checkout", "Runtime", "Plan", "Submit", "Ship"] {
                    #expect(await new.shows(title), "\(title)")
                }
                let chat = await sheet(.testing)
                #expect(await chat.shows("Model"))
                for title in ["Checkout", "Runtime", "Plan"] { #expect(await !chat.shows(title), "\(title)") }
            }
        }
    }
#endif
