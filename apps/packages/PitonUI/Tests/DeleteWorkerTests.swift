import Foundation
import PitonKit
import Testing

@testable import PitonUI

private let nothing =
    #"{"changes":{"state":"listed","first":[],"total":0},"commits":{"state":"listed","first":[],"total":0}}"#

private func session(_ key: Int, now: String = "idle", fate: String = "archived", unsent: Bool = false) -> String {
    #"{"key":\#(key),"title":"S\#(key)","now":"\#(now)","fate":"\#(fate)","unsent":\#(unsent)}"#
}

private func deleteCheck(
    sessions: [String] = [session(7)], chat: String? = nil, chatFate: String = "history", leftovers: String = nothing,
    children: String = "[]"
) throws -> WorkerDeleteCheck {
    let chat = chat.map { #""chat":{"chat":3,"name":"Epic","now":"\#($0)","fate":"\#(chatFate)"},"# } ?? ""
    let json = """
        {"worker":{"name":"fix-login","path":"/p/app.workers/fix-login","label":"Fix login"},\(chat)
         "sessions":[\(sessions.joined(separator: ","))],"leftovers":\(leftovers),"children":\(children),"seen":{}}
        """
    return try JSONDecoder().decode(WorkerDeleteCheck.self, from: Data(json.utf8))
}

/// What the worker deletion's confirmation says.
struct DeleteWorkerTests {
    /// What turns the button from Delete to Delete Anyway.
    @Test func anUnusualDeletionStandsOut() throws {
        #expect(try !deleteCheck().needsAttention)
        #expect(
            try !deleteCheck(sessions: [session(7), session(8, now: "stopped")]).needsAttention,
            "several sessions, none busy")
        for busy in ["starting", "working", "needs_input", "stopping"] {
            #expect(try deleteCheck(sessions: [session(7), session(8, now: busy)]).needsAttention, "\(busy)")
        }
        let flagged = session(8).replacing(
            #""fate""#,
            with:
                #""flag":{"key":"on_hold","kind":{"name":"On Hold","color":"gray","priority":"low"},"note":"merge"},"fate""#
        )
        #expect(try deleteCheck(sessions: [session(7), flagged]).needsAttention, "one the user meant to come back to")
        let typed = try deleteCheck(sessions: [session(7), session(8, now: "stopped", fate: "removed", unsent: true)])
        #expect(typed.needsAttention, "a prompt that was never sent")
        #expect(typed.sessions.map(\.warnings.count) == [0, 1])
        #expect(try !deleteCheck(sessions: [], chat: "idle").needsAttention)
        #expect(try deleteCheck(sessions: [], chat: "working").needsAttention, "a busy chat")
        let unreadable = nothing.replacing(
            #""changes":{"state":"listed","first":[],"total":0}"#,
            with: #""changes":{"state":"unreadable","message":"index corrupt"}"#)
        #expect(try deleteCheck(leftovers: unreadable).needsAttention, "work there may be")
        let lost = nothing.replacing(
            #""commits":{"state":"listed","first":[],"total":0}"#,
            with: #""commits":{"state":"listed","first":[{"hash":"abc1234","subject":"Add OAuth"}],"total":1}"#)
        #expect(try deleteCheck(leftovers: lost).needsAttention, "an unpushed commit")

        // Children's workers count only for what's in them.
        let child = { (unfinished: Bool, now: String, chat: String, leftovers: String) in
            """
            {"worker":{"name":"a","path":"/a"},"unfinished":\(unfinished),"sessions":[\(session(21, now: now))],
             "chat":{"chat":9,"name":"A","now":"\(chat)","fate":"history"},"leftovers":\(leftovers)}
            """
        }
        let finished = child(false, "idle", "stopped", nothing)
        #expect(try !deleteCheck(children: "[\(finished),\(finished)]").needsAttention, "all finished")
        for unusual in [
            child(true, "idle", "stopped", nothing), child(false, "working", "stopped", nothing),
            child(false, "idle", "needs_input", nothing), child(false, "idle", "stopped", lost),
            child(false, "idle", "stopped", unreadable),
        ] {
            #expect(try deleteCheck(children: "[\(finished),\(unusual)]").needsAttention, "\(unusual)")
        }
    }

    /// Color is for what needs attention: a finished worker's row has none.
    @Test func sessionsSayWhatTheyAreAndBecome() throws {
        let becomes = { (now: String, fate: String, deleting: Bool) in
            try deleteCheck(sessions: [session(7, now: now, fate: fate)]).sessions[0].becomes(deleting: deleting)
        }
        #expect(try becomes("idle", "archived", false) == Becomes(text: "idle → archived", role: .quiet))
        #expect(try becomes("stopped", "archived", false) == Becomes(text: "stopped → archived", role: .quiet))
        #expect(try becomes("working", "archived", false) == Becomes(text: "working → archived", role: .warning))
        #expect(
            try becomes("needs_input", "archived", false) == Becomes(text: "waiting for you → archived", role: .warning)
        )
        #expect(try becomes("idle", "archived", true) == Becomes(text: "idle → deleted", role: .danger))
        #expect(try becomes("stopped", "removed", true) == Becomes(text: "empty → removed", role: .quiet))
        #expect(try becomes("starting", "removed", false) == Becomes(text: "starting → removed", role: .warning))
        #expect(
            try deleteCheck(chat: "idle").chat?.becomes == Becomes(text: "open → archived", role: .quiet))
        #expect(
            try deleteCheck(chat: "idle", chatFate: "stays").chat?.becomes
                == Becomes(text: "open → stays in list", role: .quiet), "the worker was nobody's")
    }

    /// A parent's lost work names the child it's in, and counts what the host didn't list.
    @Test func lostWorkIsGatheredFromEveryWorker() throws {
        let own = """
            {"changes":{"state":"listed","first":[{"path":"b.md","change":"renamed","from":"a.md"}],"total":300},
             "commits":{"state":"listed","first":[],"total":0}}
            """
        let childs = """
            {"review":{"number":12,"work":"rebase"},"changes":{"state":"unreadable","message":"index corrupt"},
             "commits":{"state":"listed","first":[{"hash":"abc1234","subject":"Add OAuth"}],"total":1}}
            """
        let child = """
            [{"worker":{"name":"oauth","path":"/o","label":"OAuth"},"reference":"#13","unfinished":true,
              "sessions":[],"leftovers":\(childs)}]
            """
        let lost = LostWork(try deleteCheck(leftovers: own, children: child))
        #expect(lost.caption == "Work that will be lost")
        #expect(lost.files.total == 300 && lost.files.rows.count == 1)
        guard case .data("a.md → b.md") = lost.files.rows[0].title else {
            Issue.record("\(lost.files.rows[0].title)")
            return
        }
        #expect(lost.files.rows[0].details.isEmpty, "the worker's own")
        #expect(lost.commits.rows[0].note == "commit abc1234")
        #expect(lost.commits.rows[0].details.map(\.text) == ["#13 OAuth"])
        #expect(lost.unsure.map(\.note) == ["unpublished rebase", "can't tell"])
        let unreadable = nothing.replacing(
            #""changes":{"state":"listed","first":[],"total":0}"#,
            with: #""changes":{"state":"unreadable","message":"index corrupt"}"#)
        #expect(LostWork(try deleteCheck(leftovers: unreadable)).caption == "Work that may be lost")
    }

    /// A yes covers what a working agent goes on changing in the listed files, so the dialog says it.
    @Test func aWorkingAgentsFurtherEditsAreNamed() throws {
        let changed = nothing.replacing(
            #""changes":{"state":"listed","first":[],"total":0}"#,
            with: #""changes":{"state":"listed","first":[{"path":"a.md","change":"changed"}],"total":1}"#)
        let edits = { (now: String, leftovers: String) in
            LostWork(try deleteCheck(sessions: [session(7, now: now)], leftovers: leftovers)).edits
        }
        #expect(try edits("working", changed).map(\.note) == ["an agent is still working"])
        #expect(try edits("idle", changed).isEmpty)
        #expect(try edits("needs_input", changed).isEmpty)
        #expect(try edits("working", nothing).isEmpty, "no file is listed")
        #expect(LostWork(try deleteCheck(chat: "working", leftovers: changed)).edits.count == 1, "a parent's chat")
    }
}

/// The dialog's steps, with the host's answers scripted.
@MainActor
struct DeleteWorkerFlowTests {
    @MainActor private final class Host {
        var checks: [Result<WorkerDeleteReply, Connection.RequestError>] = []
        var deletions: [Result<WorkerDeleteOutcome, Connection.RequestError>] = []
        var closed = 0
        var reports: [String] = []

        func flow() -> DeleteWorkerFlow {
            DeleteWorkerFlow(
                fetch: { try self.checks.removeFirst().get() },
                send: { _, _ in try self.deletions.removeFirst().get() },
                close: { self.closed += 1 }, report: { title, message in self.reports.append("\(title): \(message)") })
        }
    }

    @Test func aConfirmedDeletionClosesTheDialog() async throws {
        let (host, check) = (Host(), try deleteCheck())
        host.checks = [.success(.ready(check))]
        host.deletions = [.success(.accepted)]
        let flow = host.flow()
        #expect(flow.step == .checking(.asked))
        await flow.start()
        #expect(flow.step == .confirm(check, changed: false))
        await flow.delete()
        #expect(host.closed == 1)
        #expect(host.reports.isEmpty)
    }

    @Test func oneAlreadyGoingOrGoneCloses() async {
        for reply in [WorkerDeleteReply.deleting, .gone] {
            let host = Host()
            host.checks = [.success(reply)]
            await host.flow().start()
            #expect(host.closed == 1)
        }
    }

    @Test func aChangedWorkerIsAskedAboutAgain() async throws {
        let (host, check) = (Host(), try deleteCheck())
        let now = try deleteCheck(sessions: [session(7), session(8)])
        host.checks = [.success(.ready(check)), .success(.ready(now))]
        host.deletions = [.success(.changed)]
        let flow = host.flow()
        await flow.start()
        await flow.delete()
        #expect(flow.step == .confirm(now, changed: true))
        #expect(host.closed == 0)
    }

    @Test func failuresSayWhatIsKnown() async throws {
        let (host, check) = (Host(), try deleteCheck())
        host.checks = [.failure(.notSent), .success(.ready(check)), .success(.ready(check))]
        host.deletions = [.success(.refused("mise isn't installed")), .failure(.notSent)]
        let flow = host.flow()
        await flow.start()
        #expect(flow.step == .uncheckable("The connection to Piton dropped."))
        await flow.again()
        await flow.delete()
        #expect(flow.step == .refused("mise isn't installed"))
        await flow.again()
        await flow.delete()
        #expect(flow.step == .refused("The connection to Piton dropped."), "it never went out")
    }

    /// The host may have started it: nothing says it wasn't deleted until the host answers.
    @Test func anUnansweredDeletionStaysUnknown() async throws {
        let (host, check) = (Host(), try deleteCheck())
        host.checks = [.success(.ready(check)), .failure(.notSent), .success(.gone)]
        host.deletions = [.failure(.unconfirmed)]
        let flow = host.flow()
        await flow.start()
        await flow.delete()
        #expect(flow.step == .unanswered)
        await flow.again()
        #expect(flow.step == .unanswered)
        await flow.again()
        #expect(host.closed == 1)
    }

    /// Hidden while the request was on its way: a failure is told in its own dialog, and nothing else is closed.
    @Test func aHiddenDialogReportsOnlyFailures() async throws {
        let check = try deleteCheck()
        let outcomes: [(Result<WorkerDeleteOutcome, Connection.RequestError>, String?)] = [
            (.success(.accepted), nil),
            (.success(.refused("no")), "Worker wasn't deleted: no"),
            (.success(.changed), "Worker wasn't deleted: It changed"),
            (.failure(.unconfirmed), "Was the worker deleted?: The connection dropped"),
        ]
        for (outcome, report) in outcomes {
            let host = Host()
            host.checks = [.success(.ready(check))]
            host.deletions = [outcome]
            let flow = host.flow()
            await flow.start()
            flow.hide()
            await flow.delete()
            #expect(host.closed == 0)
            #expect(host.reports.count == (report == nil ? 0 : 1))
            if let report { #expect(host.reports.first?.hasPrefix(report) == true) }
        }
    }
}
