// swift-tools-version: 6.2

import PackageDescription

let package = Package(
    name: "Piton",
    platforms: [
        .macOS("27.0"),
        .iOS("27.0"),
    ],
    products: [
        .library(name: "PitonKit", targets: ["PitonKit"]),
        .library(name: "PitonUI", targets: ["PitonUI"]),
        // For the app Piton Screens only.
        .library(name: "PitonScreens", targets: ["PitonScreens"]),
    ],
    targets: [
        // Protocol types, daemon connection, session store. No UI frameworks.
        .target(
            name: "PitonKit",
            path: "packages/PitonKit/Sources",
            // The built-in theme as the daemon resolves it, written by the daemon's tests (`fixtures`).
            resources: [.copy("Resources/built-in-theme.json"), .copy("Resources/settings-sections.json")]
        ),
        .testTarget(
            name: "PitonKitTests",
            dependencies: ["PitonKit", "PitonBenchFixture"],
            path: "packages/PitonKit/Tests",
            // Protocol fixtures written by the daemon's tests (`fixtures` in cli/src/session/view.rs).
            resources: [.copy("Fixtures")]
        ),
        // SwiftUI views shared by the iOS and macOS apps.
        .target(
            name: "PitonUI",
            dependencies: ["PitonKit", "Mermaid"],
            path: "packages/PitonUI/Sources",
            // The agent's robot icon's Apache 2.0 notice (Material Design Icons), shipped with it.
            resources: [.copy("Components/Robot-LICENSE.md")]
        ),
        // Mermaid diagrams: parse, lay out, and draw with Core Graphics. Vendored from beautiful-mermaid-swift (MIT) and
        // owned here; its own style, in Swift 5 mode. Its notices ship with it.
        .target(
            name: "Mermaid",
            dependencies: ["ElkSwift"],
            path: "packages/Mermaid/Sources",
            resources: [.copy("LICENSE"), .copy("NOTICES.md")],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        // The Mermaid renderer's layout engine: elk-swift (EPL-2.0), vendored unmodified; its notices ship with it. Its
        // warnings are silenced: it stays as upstream wrote it, so they aren't ours to fix.
        .target(
            name: "ElkSwift",
            path: "packages/ElkSwift/Sources",
            resources: [.copy("LICENSE"), .copy("NOTICES.md")],
            swiftSettings: [.swiftLanguageMode(.v5), .unsafeFlags(["-suppress-warnings"])]
        ),
        .testTarget(
            name: "MermaidTests",
            dependencies: ["Mermaid"],
            path: "packages/Mermaid/Tests"
        ),
        // PitonUI's window logic that needs no window: the action handler's keys. The conversation's row layout is checked
        // over the bench's long conversation.
        .testTarget(
            name: "PitonUITests",
            dependencies: ["PitonUI", "PitonKit", "PitonBenchFixture"],
            path: "packages/PitonUI/Tests"
        ),
        // The conversation bench (`mise run apps:bench`, docs/development.md): never part of an app.
        // The fixed long conversation it serves, also applied by PitonKit's performance tests.
        .target(
            name: "PitonBenchFixture",
            dependencies: ["PitonKit"],
            path: "packages/PitonBench/Fixture"
        ),
        // The app's window on that conversation, measured through each phase (macOS only).
        .executableTarget(
            name: "piton-bench",
            dependencies: ["PitonKit", "PitonUI", "PitonBenchFixture"],
            path: "packages/PitonBench/Bench"
        ),
        // The app's screens in prepared states, over an in-process daemon with fixed data (docs/development.md): never part of
        // Piton. A debug build: it reaches PitonKit's and PitonUI's internals, as the tests do.
        .target(
            name: "PitonScreens",
            dependencies: ["PitonKit", "PitonUI", "PitonBenchFixture"],
            path: "packages/PitonScreens/Sources"
        ),
        // Those screens drawn to PNGs, and driven (`mise run apps:render`, macOS only).
        .executableTarget(
            name: "piton-render",
            dependencies: ["PitonKit", "PitonUI", "PitonScreens"],
            path: "packages/PitonRender/Sources"
        ),
        .testTarget(
            name: "PitonRenderTests",
            dependencies: ["piton-render", "PitonScreens"],
            path: "packages/PitonRender/Tests"
        ),
    ],
    swiftLanguageModes: [.v6]
)
