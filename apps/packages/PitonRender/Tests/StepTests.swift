import Foundation
import Testing

@testable import PitonKit
@testable import PitonScreens
@testable import piton_render

/// What `--do` takes, and what it says about the rest.
struct StepTests {
    @Test func stepsReadAsTheyreWritten() throws {
        let steps: [(String, Step)] = [
            ("click 120,40", .click(.single, .point(CGPoint(x: 120, y: 40)))),
            ("double-click New Session", .click(.double, .element("New Session"))),
            ("right-click 1.5,2", .click(.right, .point(CGPoint(x: 1.5, y: 2)))),
            // A label with a comma is a label.
            ("click Fix login, idle", .click(.single, .element("Fix login, idle"))),
            ("hover Actions", .hover(.element("Actions"))),
            ("scroll -200", .scroll(-200, nil)),
            ("scroll 200 on 400,300", .scroll(200, .point(CGPoint(x: 400, y: 300)))),
            ("key command+j u", .key(KeySequence([KeyChord(.j, [.command]), KeyChord(.u)]))),
            ("type  two  spaces", .type(" two  spaces")),
            ("wait 300", .wait(.milliseconds(300))),
            ("resize 900x700", .resize(CGSize(width: 900, height: 700))),
            ("sidebar 420", .sidebar(420)),
            ("shot open", .shot("open")),
        ]
        for (text, step) in steps {
            #expect(try Step(parsing: text) == step)
            #expect(step.description == text)
        }
    }

    @Test func aWrongStepSaysWhatsWrong() {
        #expect(throws: Step.Problem.unknown("clik")) { try Step(parsing: "clik 1,2") }
        #expect(throws: Step.Problem.key("cmd+k", .unknownName("cmd"))) { try Step(parsing: "key cmd+k") }
        for text in [
            "click", "scroll", "scroll far", "type", "wait soon", "wait 0", "resize 900", "resize 0x700", "sidebar",
            "shot", "shot a/b",
        ] {
            #expect(throws: Step.Problem.self) { try Step(parsing: text) }
        }
    }

    @Test func argumentsAreReadInAnyOrder() throws {
        let options = try RenderOptions(parsing: [
            "settings/", "--layout", "phone", "--do", "key tab", "window/idle", "--appearance", "dark", "--size",
            "400x300",
            "--do", "shot a", "--out", "x",
        ])
        #expect(options.screens == ["settings/", "window/idle"] && options.layouts == [.phone])
        #expect(options.appearances == [.dark] && options.size == CGSize(width: 400, height: 300))
        #expect(options.steps == [.key(KeySequence(KeyChord(.tab))), .shot("a")] && options.out == "x")
        #expect(try RenderOptions(parsing: []).appearances == [.light, .dark])
        #expect(throws: RenderOptions.Problem.unknownFlag("--theme")) { try RenderOptions(parsing: ["--theme"]) }
        #expect(throws: RenderOptions.Problem.missingValue("--do")) { try RenderOptions(parsing: ["--do"]) }
    }
}
