import Foundation
import PitonKit
import Testing

@testable import PitonUI

/// What the worker deletion's confirmation says.
struct DeleteWorkerTests {
    private func check(
        fate: String, chat: String? = nil, leftovers: String = "[]", children: String = "[]"
    ) throws -> WorkerDeleteCheck {
        let chat = chat.map { #""chat":{"chat":3,"name":"\#($0)"},"# } ?? ""
        let json = """
            {"worker":{"name":"fix-login","path":"/Users/me/app.workers/fix-login","label":"Fix login"},\(chat)
             "sessions":[{"key":7,"title":"Fix login","fate":"\(fate)"}],"leftovers":\(leftovers),"children":\(children),"seen":{}}
            """
        return try JSONDecoder().decode(WorkerDeleteCheck.self, from: Data(json.utf8))
    }

    @Test func saysWhatHappensToTheSessionAsking() throws {
        let worker = "“Fix login” and its clone, app.workers/fix-login, are deleted."
        let stops = try check(fate: "stops")
        #expect(
            stops.message(asking: 7, deletingSessions: false)
                == "\(worker) This session stops, and its conversation moves to the project's History.")
        #expect(
            stops.message(asking: 7, deletingSessions: true)
                == "\(worker) This session is deleted with its conversation.")
        #expect(stops.message(asking: nil, deletingSessions: false) == worker, "no session asked")
        #expect(
            try check(fate: "removed").message(asking: 7, deletingSessions: false)
                == "\(worker) This session has no conversation yet and is removed.")
    }

    @Test func aParentsChatIsKeptWhateverHappensToTheSessions() throws {
        let check = try check(fate: "stops", chat: "Login rework")
        for deleting in [false, true] {
            #expect(
                check.message(asking: nil, deletingSessions: deleting)
                    .hasSuffix("The chat “Login rework” moves to the project's History, where you can restore it."))
        }
    }

    /// What turns the button from Delete to Delete Anyway.
    @Test func anUnusualDeletionStandsOut() throws {
        #expect(try !check(fate: "stops").affectsMore(than: 7), "only the session asking")
        #expect(try check(fate: "stops").affectsMore(than: 8), "another session")
        #expect(try check(fate: "stops", leftovers: #"["Uncommitted changes:"]"#).affectsMore(than: 7))
        let child = #"[{"worker":{"name":"a","path":"/a"},"unfinished":false,"sessions":[],"leftovers":[]}]"#
        #expect(try check(fate: "stops", children: child).affectsMore(than: 7))
    }

    @Test func otherSessionsSayWhatHappensToThem() {
        #expect(WorkerDeleteCheck.Fate.stops.note(deleting: false) == "running, stops")
        #expect(WorkerDeleteCheck.Fate.stops.note(deleting: true) == "running, deleted")
        #expect(WorkerDeleteCheck.Fate.archived.note(deleting: false) == "moves to History")
        #expect(WorkerDeleteCheck.Fate.archived.note(deleting: true) == "deleted")
        #expect(WorkerDeleteCheck.Fate.removed.note(deleting: true) == "empty, removed")
    }
}
