import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit

/// A project the fake host opens; `firstOpen` when Piton has never worked in it.
private func opened(_ path: String, firstOpen: Bool = false) throws -> ProjectOpen {
    return try JSON.object([
        "state": .string("ready"),
        "project": .object([
            "id": .integer(Int64(ProjectRef.at(path).id)), "path": .string(path),
            "name": .string(ProjectRef.at(path).name),
            "host": .string("h"), "workflows": .string("ready"), "tracker": .string("available"),
            "first_open": .bool(firstOpen),
            "defaults": .object([
                "checkout": .object(["kind": .string("source")]), "runtime": .string("host"),
                "choice": .object([
                    "reviewers": .array([.object(["kind": .string("follow"), "thinking": .string("high")])])
                ]),
                "gates": .object(["plan": .bool(true), "submit": .bool(false), "ship": .bool(true)]),
            ]),
        ]),
    ]).decode(ProjectOpen.self)
}

private func trustNeeded(_ path: String, about: String) throws -> ProjectOpen {
    try JSON.object([
        "state": .string("trust_needed"),
        "needed": .object([
            "about": .string(about), "source": .string(path), "repository": .integer(1),
            "asked": .string("first_time"),
            "grants": .array([.string("sandbox.presets \"rust\"")]), "added": .array([]),
            "resources": .object(["pi": .array([]), "mcp_servers": .array([])]),
        ]),
    ]).decode(ProjectOpen.self)
}

@MainActor
private final class Opened {
    var outcomes: [FlowOutcome] = []
    /// The prompts the flow opened, in order.
    var chosen: [ChosenPrompt] {
        outcomes.compactMap { outcome in
            switch outcome {
            case .prompt(let prompt): prompt
            case .projectChat: nil
            }
        }
    }
    /// Each prompt as its session and text, the way most checks read it.
    var prompts: [(NewSession, String)] { chosen.map { ($0.session, $0.text) } }
    var decided: [TrustDecision] = []
    /// What each answer was about.
    var sources: [String] = []
}

/// A value a fake host's answer reads that the test sets after making the host.
@MainActor
private final class Later<Value> {
    var value: Value
    init(_ value: Value) { self.value = value }
}

@MainActor
private func steps(
    _ answer: @escaping @MainActor (String) throws -> ProjectOpen, _ log: Opened, startsOnProjects: Bool = true
) -> NewSessionFlow {
    NewSessionFlow(
        host: .init(
            open: { try answer($0) },
            decideTrust: { _, needed, decision in
                log.decided.append(decision)
                log.sources.append(needed.source)
            },
            workers: { _ in [] }),
        selected: "/p/app", startsOnProjects: startsOnProjects, open: { log.outcomes.append($0) })
}

/// A folder above the project asks first, then the project; each answer is for its own question, and cancelling the second
/// opens nothing.
@Test @MainActor func aFolderAboveAsksBeforeTheProject() async throws {
    let log = Opened()
    let questions = Later([("/p", "folder"), ("/p/app", "repository")])
    let flow = steps(
        { project in
            guard let next = questions.value.first else { return try opened(project) }
            return try trustNeeded(next.0, about: next.1)
        }, log)
    func asked() -> TrustNeeded? {
        guard case .trust(_, let needed)? = flow.step else { return nil }
        return needed
    }
    await flow.go(.defaults)
    #expect(asked()?.about == .folder && asked()?.source == "/p")
    questions.value.removeFirst()
    await flow.answered(.declined)
    #expect(asked()?.about == .repository && asked()?.source == "/p/app")
    await flow.answered(nil)
    #expect(asked() == nil && log.outcomes.isEmpty)
    await flow.go(.defaults)
    questions.value.removeFirst()
    await flow.answered(.trusted)
    #expect(asked() == nil && log.outcomes.count == 1)
    #expect(log.decided == [.declined, .trusted] && log.sources == ["/p", "/p/app"])
}

/// A project Piton has never worked in, chosen for a new session, opens its chat; the tracker and an explicit prompt
/// still go where they're asked.
@Test @MainActor func aProjectNeverWorkedInOpensItsChat() async throws {
    let log = Opened()
    await steps({ try opened($0, firstOpen: true) }, log).go(.defaults)
    #expect(log.outcomes == [.projectChat(project: .at("/p/app"))])
    await steps({ try opened($0, firstOpen: true) }, log).go(.prompt(.newWorker))
    #expect(log.chosen.count == 1, "an explicit prompt opens the prompt")
    let tracker = steps({ try opened($0, firstOpen: true) }, log)
    await tracker.go(.tracker)
    guard case .tracker? = tracker.step else {
        Issue.record("not the tracker step: \(String(describing: tracker.step))")
        return
    }
    // Worked in before: the prompt, as always.
    await steps({ try opened($0) }, log).go(.defaults)
    #expect(log.chosen.count == 2)
}

/// The flow goes where it's asked, whatever the project: the tracker step, or a prompt in the checkout asked for.
@Test @MainActor func theFlowGoesWhereItsAsked() async throws {
    let log = Opened()
    let toTracker = steps({ try opened($0) }, log)
    await toTracker.go(.tracker)
    guard case .tracker(let project)? = toTracker.step else {
        Issue.record("not the tracker step: \(String(describing: toTracker.step))")
        return
    }
    #expect(project.project.path == "/p/app")
    // An item's prompt opens in a new worker; Esc (back) returns to the projects with the project still selected.
    #expect(toTracker.back())
    #expect(toTracker.steps == [.project] && toTracker.selected == "/p/app")
    #expect(!toTracker.back(), "on the projects, back is the flow's close")

    let prompting = steps({ try opened($0) }, log)
    await prompting.go(.defaults)
    #expect(log.prompts.last?.0.checkout == .source)
    #expect(log.prompts.last?.0.runtime == .host)
    #expect(log.prompts.last?.0.choice.reviewer == .follow(.high))
    await prompting.go(.prompt(.source))
    #expect(log.prompts.last?.0.checkout == .source && log.prompts.last?.1 == "")
    await prompting.go(.prompt(.newWorker))
    #expect(log.prompts.last?.0.checkout == .newWorker)
    #expect(prompting.steps == [.project], "a prompt opens, no step")
}

@Test @MainActor func trustIsAskedBeforeAnythingElse() async throws {
    let log = Opened()
    let trusted = Later(false)
    let flow = steps({ trusted.value ? try opened($0) : try trustNeeded($0, about: "repository") }, log)
    await flow.go(.tracker)
    guard case .trust(let project, _)? = flow.step else {
        Issue.record("not the trust question: \(flow.step)")
        return
    }
    #expect(project == "/p/app")
    #expect(log.prompts.isEmpty, "no prompt before the decision")
    // Cancelled: back to the projects, nothing decided.
    await flow.answered(nil)
    #expect(flow.steps == [.project] && log.decided.isEmpty)
    // Decided: the flow goes on where it was going.
    await flow.go(.tracker)
    trusted.value = true
    await flow.answered(.trusted)
    #expect(log.decided == [.trusted])
    if case .tracker? = flow.step {} else { Issue.record("not on to the tracker: \(String(describing: flow.step))") }
}

/// A flow that skipped ahead to the project on screen (⌥⌘N) has that project's step as its root: Esc there closes it,
/// never showing the projects it skipped.
@Test @MainActor func aFlowThatSkippedTheProjectsClosesFromItsFirstStep() async throws {
    let log = Opened()
    let flow = steps({ try opened($0) }, log, startsOnProjects: false)
    #expect(flow.steps.isEmpty, "nothing shown while the project opens")
    await flow.go(.tracker)
    guard case .tracker? = flow.step else {
        Issue.record("not the tracker step: \(String(describing: flow.step))")
        return
    }
    #expect(!flow.back(), "the root: Esc closes the flow")
    // Change Project: the projects over the tracker step; back returns to it.
    flow.changeProject()
    #expect(flow.step == .project && flow.steps.count == 2)
    // Another project chosen there: its tracker over the projects; back goes the way the user came.
    flow.selected = "/p/site"
    await flow.go(.tracker)
    guard case .tracker(let site)? = flow.step else {
        Issue.record("not the second tracker step: \(String(describing: flow.step))")
        return
    }
    #expect(site.project.path == "/p/site")
    #expect(flow.back() && flow.step == .project)
    #expect(flow.back())
    if case .tracker(let app)? = flow.step {
        #expect(app.project.path == "/p/app")
    } else {
        Issue.record("not back on app")
    }
    #expect(!flow.back())
}

/// Cancelling the trust question of a flow that skipped the projects leaves nothing to show: the flow closes, the
/// projects never appear.
@Test @MainActor func cancellingTrustOnASkippedToProjectClosesTheFlow() async throws {
    let log = Opened()
    let flow = steps({ try trustNeeded($0, about: "repository") }, log, startsOnProjects: false)
    await flow.go(.tracker)
    guard case .trust? = flow.step else {
        Issue.record("not the trust question: \(String(describing: flow.step))")
        return
    }
    await flow.answered(nil)
    #expect(flow.steps.isEmpty, "no step left: the flow closes")
    #expect(log.chosen.isEmpty && log.decided.isEmpty)
}

/// The workers step as a flow's root (it skipped ahead to the project on screen): Esc there closes the flow.
@Test @MainActor func aWorkersRootClosesTheFlow() async throws {
    let log = Opened()
    let flow = steps({ try opened($0) }, log, startsOnProjects: false)
    await flow.go(.existingWorker)
    guard case .workers? = flow.step else {
        Issue.record("not the workers step: \(String(describing: flow.step))")
        return
    }
    #expect(!flow.back(), "the root: Esc closes the flow")
    #expect(flow.steps.count == 1)
}

/// A flow that skipped the projects and failed to open its project shows the failure on the projects.
@Test @MainActor func aFailedOpeningShowsTheProjects() async throws {
    let log = Opened()
    struct Refused: Error {}
    let flow = steps({ _ in throw Refused() }, log, startsOnProjects: false)
    await flow.go(.tracker)
    #expect(flow.steps == [.project] && flow.error != nil)
}

@Test @MainActor func anItemOpensItsPromptInANewWorker() async throws {
    let log = Opened()
    let flow = steps({ try opened($0) }, log)
    await flow.go(.tracker)
    let item = try JSON.object([
        "id": .string("github:o/r#12"), "reference": .string("#12"), "title": .string("Fix login"),
        "url": .string("u"), "kind": .object(["kind": .string("unclassified")]),
        "status": .object(["state": .string("unset")]), "created_at": .string("t"),
        "prompt": .string("#12 Fix login "),
    ]).decode(TrackerItem.self)
    flow.chose(item: item, sending: .now)
    let (session, text) = try #require(log.prompts.last)
    #expect(session.checkout == .source && session.runtime == .host)
    #expect(session.gates == Gates(plan: true, submit: false, ship: true), "the project's configured gates")
    #expect(session.item?.reference == "#12")
    #expect(text == "#12 Fix login ", "the host's prompt, as is")
    #expect(log.chosen.last?.sending == .now, "Start sends it at once")
    // Edit Prompt: the same prompt, sent when the user submits it.
    flow.chose(item: item, sending: .afterEditing)
    #expect(log.chosen.last?.sending == .afterEditing && log.chosen.last?.text == "#12 Fix login ")
    // An empty prompt is never sent at once: there's nothing to send.
    flow.emptyPrompt()
    #expect(log.chosen.last?.sending == .afterEditing)
}

/// On the tracker step, a new session in an item's worker: an empty prompt in that worker.
@Test @MainActor func aNewSessionInAnItemsWorker() async throws {
    let log = Opened()
    let flow = steps({ try opened($0) }, log)
    await flow.go(.tracker)
    flow.newSession(inWorker: "12-fix-login")
    let (session, text) = try #require(log.prompts.last)
    #expect(session.checkout == .worker("12-fix-login") && session.item == nil && text == "")
}

/// On the tracker step, an empty prompt instead of an item: in a new worker.
@Test @MainActor func anEmptySessionFromTheTrackerStep() async throws {
    let log = Opened()
    let flow = steps({ try opened($0) }, log)
    await flow.go(.tracker)
    flow.emptyPrompt()
    let (session, text) = try #require(log.prompts.last)
    #expect(session.checkout == .newWorker && session.item == nil && text == "")
}

/// The flow closed (Esc) while the host was still answering an opening: nothing opens, and no question is asked.
@Test @MainActor func closingWhileAnOpeningIsInFlightOpensNothing() async throws {
    let log = Opened()
    let opening = Later<NewSessionFlow?>(nil)
    let flow = NewSessionFlow(
        host: .init(
            open: { path in
                // The user closes the flow while the host is answering.
                opening.value?.close()
                return try opened(path)
            },
            decideTrust: { _, _, _ in }, workers: { _ in [] }),
        selected: "/p/app", open: { log.outcomes.append($0) })
    opening.value = flow
    await flow.go(.tracker)
    #expect(log.outcomes.isEmpty, "no prompt after the close")
    #expect(flow.steps == [.project])
    // A trust question arriving late isn't asked either.
    let asking = NewSessionFlow(
        host: .init(
            open: { path in
                opening.value?.close()
                return try trustNeeded(path, about: "repository")
            },
            decideTrust: { _, _, _ in }, workers: { _ in [] }),
        selected: "/p/app", open: { log.outcomes.append($0) })
    opening.value = asking
    await asking.go(.tracker)
    #expect(asking.steps == [.project])
}
