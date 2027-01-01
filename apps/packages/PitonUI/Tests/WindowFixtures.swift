import Foundation
import PitonBenchFixture

@testable import PitonKit
@testable import PitonUI

/// A window's handler over a store that never connects.
@MainActor
func handler(device: ClientDevice = .mac) -> ActionHandler {
    ActionHandler(
        store: Store(
            endpoint: .remote(url: URL(string: "ws://127.0.0.1:1")!), client: "tests", device: device,
            unsent: .memory))
}

extension PromptSettings {
    /// A live session's, whose model isn't known yet.
    static var testing: PromptSettings {
        PromptSettings(model: ModelSetting(source: .live(7), project: nil, choice: .defaults, choose: { _ in }))
    }
}

extension PreviewPanelSplit {
    /// Beside each other with room for both: the conversation at 860, the panel at 700.
    static let roomy = PreviewPanelSplit(in: 1560, own: 860, most: 860, chosen: nil)
}

/// A stopped session, as the host lists it.
func stoppedSession(_ fields: [String: JSON] = [:]) throws -> SessionEntry {
    try sessionEntry(fields.merging(["state": .string("stopped")]) { $1 })
}

func liveSession(_ status: SessionStatus, _ fields: [String: JSON] = [:]) throws -> SessionEntry {
    try sessionEntry(
        fields.merging([
            "state": .string("live"), "status": .string(status.rawValue), "active_at": .integer(7),
            "clients": .integer(0),
        ]) { $1 })
}

/// A session in a worker with `fields` (its state among them) over the usual ones.
func sessionEntry(_ fields: [String: JSON]) throws -> SessionEntry {
    let session: [String: JSON] = [
        "key": .integer(7), "kind": .string("session"), "project": ProjectRef.at("/p/app").json,
        "runtime": .string("sandbox"),
        "reviewers": .array([.object(["kind": .string("follow")])]),
        "gates": .object(["plan": .bool(false), "submit": .bool(true), "ship": .bool(true)]),
        "created_at": .integer(7), "updated_at": .integer(7),
        "title": .string("Fix login"),
        "workspace": .string("/p/app.workers/fix"),
        "checkout": .object(["kind": .string("worker"), "name": .string("fix")]),
    ]
    return try JSON.object(session.merging(fields) { $1 }).decode(SessionEntry.self)
}
