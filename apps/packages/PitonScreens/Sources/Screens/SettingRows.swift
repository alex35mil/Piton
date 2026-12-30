import PitonKit
import SwiftUI

@testable import PitonUI

private let explained = "How wide the conversation gets before it stops growing with the window, in points."

private func rows(
    _ name: String, _ about: String, _ sizes: ScreenSizes, content: @escaping @MainActor () -> some View
) -> Screen {
    Screen("settings/rows/\(name)", about, sizes) { stage in
        NavigationStack { content() }.settingsWindow(stage.store)
    }
}

@MainActor
private var scope: SettingRowScope<Image> {
    SettingRowScope(
        icon: { Image(systemName: "globe") },
        sections: {
            AnyView(
                PitonSection("Applies To") {
                    PitonSettingRow(
                        "All Devices", status: "Same on every device", symbol: .system("macbook.and.iphone"),
                        trailing: .choice(chosen: true) {})
                    PitonSettingRow("iPhone", symbol: .system("iphone"), trailing: .choice(chosen: false) {})
                })
        })
}

@MainActor private let profile = SettingSelect(
    selection: .constant("standard"),
    options: [
        SelectOption(
            value: "strict", title: "Strict",
            description: "Only the project's own files, and no network but what a rule opens for it."),
        SelectOption(value: "standard", title: "Standard", description: "The project's files and the network."),
        SelectOption(value: "open", title: "Open"),
    ])

@MainActor
private var column: PitonSettingRow<PitonStepper, Image> {
    PitonSettingRow(
        "Max Width", description: explained, notes: [.restartPending],
        trailing: .wide(
            PitonStepper("Max Width", value: .constant(760), in: 400...1200, unit: "pt"), value: .text("760 pt")),
        reset: SettingReset {}, scope: scope)
}

@MainActor
private var color: PitonSettingRow<PitonColorWell, Image> {
    PitonSettingRow(
        "Accent", description: explained,
        trailing: .wide(PitonColorWell(value: "#7AA2F7", resolved: nil) { _ in }, value: .color("#7AA2F7", .blue)),
        scope: scope)
}

@MainActor
private var paths: PitonListEditor<EmptyView, EmptyView> {
    PitonListEditor(
        "Paths", description: "Each rule gives one folder an access level.",
        rows: ["~/Library/Caches/tool", "~/Projects/a-rather-long-folder-name/with/more", "/opt"].map {
            EditorRow(
                id: $0, text: $0, muted: $0 == "/opt", trailing: .selects([profile], value: "Read"), remove: {})
        },
        add: .draft(placeholder: "Path", commit: { _ in }, cancel: {}), scoped: false)
}

/// A list's rows, one lifted halfway to the next one's place.
private struct DraggedRows: View {
    @State private var reorder = RowReorder()
    @Environment(\.theme) private var theme
    private let order = ["Limits", "Work", "Diff"]

    var body: some View {
        PitonPage("Widgets") {
            PitonSection {
                ForEach(order, id: \.self) { id in
                    HStack(spacing: 0) {
                        RowReorderHandle(reorder: reorder, id: id, title: id, order: order, save: { _ in true })
                            .padding(.leading, theme.space.m)
                        PitonSettingRow(id, trailing: .page(nil) { AnyView(EmptyView()) })
                    }
                    .reordered(id, in: order, by: reorder)
                }
            }
        }
        .onAppear {
            for id in order { reorder.measured(id, height: 44) }
            reorder.drag("Limits", by: 30)
        }
    }
}

/// Settings rows and list editors with fixed values, and the pages they become on a phone.
let settingRowScreens: [Screen] = [
    rows("all", "Every kind of row", .both(645, 900, phone: 1100)) {
        PitonPage("Workspace", lead: "What the session list and a session show.") {
            PitonSection("Layout", caption: "config.client.toml") {
                column
                color
                PitonSettingRow(
                    "Pressed Opacity",
                    trailing: .wide(
                        PitonStepper(
                            "Pressed Opacity", value: .constant(0.65),
                            amount: SettingAmount(min: 0, max: 1, step: 0.05)),
                        value: .text("0.65")))
                PitonSettingRow(
                    "Keep Mac Awake", description: explained, status: "Will stay awake while sessions run",
                    trailing: .control(Toggle("On", isOn: .constant(true)).labelsHidden().toggleStyle(PitonToggle())))
                PitonSettingRow(
                    "Theme",
                    trailing: SettingTrailing<EmptyView>.select(
                        SettingSelect(selection: .constant(1), options: [(1, "Midnight")])))
                PitonSettingRow(
                    "A Setting With a Long Title", description: explained,
                    notes: [.warning("tailscale is enabled but isn't installed on this host")],
                    trailing: .wide(
                        PitonTextField("", text: .constant("")), value: .text("/opt/homebrew/bin/tailscale")))
                paths
                PitonSettingRow("Version", value: "0.4.2")
            } advanced: {
                PitonSettingRow("One", value: "1")
                PitonSettingRow("Two", value: "2")
            }
        }
    },
    rows("dragged", "A row dragged to another place", .phone(300)) { DraggedRows() },
    rows("setting", "A setting's page", .phone()) { SettingPage(row: column) },
    rows("color", "A color's page", .phone()) { SettingPage(row: color) },
    rows("select", "A select's page of options", .phone()) {
        SettingPage(
            row: PitonSettingRow<EmptyView, Image>(
                "Profile", description: "What a sandboxed session may do.", trailing: .select(profile),
                reset: SettingReset {}, scope: scope))
    },
    rows("list", "A list's page", .phone()) { ListEditorPage(editor: paths) },
    rows("list-add", "What a list can add", .phone()) {
        EditorChoicePage(
            title: "Add to Presets",
            entries: [
                MenuEntry(id: "node", title: "node", description: "npm, pnpm, bun, and Yarn caches", run: {}),
                MenuEntry(
                    id: "swift", title: "swift",
                    description: "SwiftPM's caches, clang's module cache, Xcode's DerivedData", run: {}),
            ])
    },
    rows("list-entry", "A list entry's page, its text editable", .phone()) {
        EditorEntryPage(
            row: EditorRow<Image>(
                id: "a", text: "~/Library/Caches/tool", name: .field(rename: { _ in true }),
                trailing: .selects([profile]), scope: scope, remove: {}))
    },
    rows("list-badge", "A list entry's page, its name a badge", .phone()) {
        EditorEntryPage(
            row: EditorRow<Image>(
                id: "mise", text: "mise",
                description: "mise's cache and install bookkeeping, never its installed tools", name: .badge,
                scope: scope, remove: {}))
    },
    rows("list-select", "A list entry's page, with a choice", .phone(700)) {
        EditorEntryPage(
            row: EditorRow<EmptyView>(
                id: "work", text: "Work", description: "The tracker item, its plan, and its pull requests",
                name: .badge,
                trailing: .selects([
                    SettingSelect(
                        title: "Starts", selection: .constant(true),
                        options: [
                            SelectOption(value: false, title: "Default"), SelectOption(value: true, title: "Extended"),
                        ])
                ]), remove: {}))
    },
    rows("list-pair", "A list entry's page, two texts", .phone(500)) {
        EditorEntryPage(
            row: EditorRow<EmptyView>(
                id: "0", text: "Brewing coffee", name: .pair(second: "Brewed coffee", change: { _, _ in true }),
                remove: {}))
    },
]
