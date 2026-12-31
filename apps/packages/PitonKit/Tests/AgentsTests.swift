import Foundation
import PitonBenchFixture
import Testing

@testable import PitonKit

private struct Fixture: Decodable {
    let agents: [ListedAgent]
    let composed: MessageText
    let references: [WrittenReference]
    let found: FoundSession
}

/// The daemon's own fixture: an agent of each kind, a message that references two, and where one is found.
@Test func agentsDecode() throws {
    let url = try #require(Bundle.module.url(forResource: "agents.json", withExtension: nil, subdirectory: "Fixtures"))
    let data = try Data(contentsOf: url)
    let fixture = try JSONDecoder().decode(Fixture.self, from: data)
    #expect(fixture.agents.map(\.address) == [.chat(1), .chat(4), .session(5), .session(87)])
    #expect(fixture.agents.map(\.kind) == [.projectChat, .parentChat, .thread, .session])
    #expect(fixture.agents.map(\.state) == [.idle, .stopped, .stopped, .working])
    #expect(fixture.agents[3].item?.reference == "#12" && fixture.agents[3].worker == "12-fix-login")
    let login = Reference.agent(.session(87), name: "#12 Fix login")
    let offline = Reference.agent(.chat(4), name: "Offline")
    #expect(
        fixture.composed
            == MessageText([.text("Ask "), .reference(login), .text(" and "), .reference(offline)]))
    #expect(fixture.references.map(\.reference) == [login, offline])
    #expect(
        fixture.found
            == FoundSession(
                session: 87, place: .archived, title: "Fix login",
                project: ProjectRef(id: 5, name: "kiddo", path: "/p/kiddo")))
    // Sent back as it came.
    let wire = try JSONDecoder().decode(JSON.self, from: data)["composed"]
    #expect(fixture.composed.json == wire)
    #expect(
        try JSONDecoder().decode(MessageText.self, from: JSONEncoder().encode(fixture.composed)) == fixture.composed)
}

@Test func agentRequestsAreTheDaemons() {
    #expect(
        Request.agentsList(.chat(4)).json(id: "1")
            == .object(["id": .string("1"), "type": .string("agents.list"), "chat": .integer(4)]))
    #expect(
        Request.agentFind(.session(87)).json(id: "2")
            == .object([
                "id": .string("2"), "type": .string("agent.find"),
                "agent": .object(["kind": .string("session"), "session": .integer(87)]),
            ]))
}
