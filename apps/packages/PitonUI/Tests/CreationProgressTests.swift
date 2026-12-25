import Testing

@testable import PitonKit
@testable import PitonUI

/// A project that needs trust is a question, never the daemon's terminal commands; any other failure is its message.
@Test func aProjectThatNeedsTrustAsksInsteadOfFailing() {
    let needed = TrustNeeded(
        source: "/Users/me/Projects/app", grants: [], added: [], resources: .init(pi: [], mcpServers: ["chat"]))
    let trust = FailedRunCard(.trustNeeded(needed), message: "answer with `piton trust allow`")
    #expect(trust == .trustQuestion(project: "app"))
    #expect(trust.retryTitle == "Review" && !trust.text.contains("piton trust"))

    let failed = FailedRunCard(.launch, message: "fnox isn't installed")
    #expect(failed == .error("fnox isn't installed"))
    #expect(failed.retryTitle == "Retry" && failed.text == "fnox isn't installed")
}
