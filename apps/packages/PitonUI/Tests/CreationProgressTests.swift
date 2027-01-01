import Foundation
import Testing

@testable import PitonKit
@testable import PitonUI

/// A project that needs trust is a question, never the daemon's terminal commands; any other failure is its message.
@Test func aProjectThatNeedsTrustAsksInsteadOfFailing() {
    let needed = TrustNeeded(
        about: .repository, source: "/Users/me/Projects/app", repository: 1, asked: .firstTime, grants: [], added: [],
        resources: .init(pi: [], mcpServers: ["chat"]))
    let trust = FailedRunCard(.trustNeeded(needed), message: "answer with `piton trust allow`")
    #expect(trust == .trustQuestion(project: "app"))
    #expect(trust.retryTitle == "Review" && !trust.text.contains("piton trust"))

    let failed = FailedRunCard(.launch, message: "fnox isn't installed")
    #expect(failed == .error("fnox isn't installed"))
    #expect(failed.retryTitle == "Retry" && failed.text == "fnox isn't installed")
}

/// A start the user stopped is a failed run like any other: its message, and a retry.
@Test func aStoppedStartIsRetried() throws {
    let error = try JSONDecoder().decode(StepError.self, from: Data(#"{"kind": "stopped"}"#.utf8))
    #expect(error == .stopped)
    let card = FailedRunCard(error, message: "stopped before the session was ready")
    #expect(card == .error("stopped before the session was ready") && card.retryTitle == "Retry")
}
