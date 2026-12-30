import PitonKit
import SwiftUI

@testable import PitonUI

private let hostAddress = HostAddress(host: "alex-mac.tail1234.ts.net", port: 7357)

/// A page of Settings on its own, in a stack for what it pushes.
private func page(
    _ name: String, _ about: String, _ sizes: ScreenSizes, content: @escaping @MainActor (Screen.Stage) -> some View
) -> Screen {
    Screen("settings/\(name)", about, sizes) { stage in
        NavigationStack { content(stage) }.settingsWindow(stage.store)
    }
}

/// A section's page: the Mac's as its host, the phone's as a client's.
private func section(_ section: SettingsSection) -> Screen {
    page(section.rawValue, "The \(section.rawValue) section", .both(645, 900, phone: 1100)) { stage in
        SettingsPage(section: section, store: stage.store, connection: place(stage))
    }
}

@MainActor
private func place(_ stage: Screen.Stage) -> ConnectionPlace {
    #if os(macOS)
        if stage.layout == .mac { return .mac(connection(.thisMac)) }
    #endif
    return .device(HostAddressSetting(hostAddress, save: { _ in }))
}

#if os(macOS)
    /// The Mac's connection, on a Mac whose setup as a host is done.
    @MainActor
    private func connection(_ route: HostRoute) -> MacConnection {
        MacConnection(
            route: route, lastAddress: hostAddress, hostSetup: HostSetup(runner: FixtureSetup(.ready)), apply: { _ in })
    }

    /// What only the Mac's Settings have.
    private let macSettingsScreens = [
        Screen("settings/window", "The Mac's Settings window", .mac(860, 800), chrome: .window) {
            MacSettings(store: $0.store, connection: connection(.thisMac))
        },
        page("connection-client", "Connection on a Mac that uses another's Piton", .mac(645, 700)) { stage in
            SettingsPage(
                section: .connection, store: stage.store,
                connection: .mac(connection(hostAddress.map(HostRoute.remote(address:)) ?? .thisMac)))
        },
    ]
#else
    private let macSettingsScreens: [Screen] = []
#endif

/// The Settings window, every section's page, and the pages they push.
let settingsScreens: [Screen] =
    macSettingsScreens + SettingsSection.allCases.map(section) + [
        page("host-address", "The host's address on a phone", .phone(500)) { _ in
            HostAddressPage(setting: HostAddressSetting(hostAddress, save: { _ in }))
        },
        page("text-tokens", "Appearance › Text", .both(645, 700)) {
            TokenAreaPage(store: $0.store, area: "Text", shown: .constant(nil)).pushedPage()
        },
        page("control-tokens", "Appearance › Controls", .both(645, 700)) {
            TokenAreaPage(store: $0.store, area: "Controls", shown: .constant(nil)).pushedPage()
        },
        page("role-colors", "Appearance › Role Colors", .both(645, 800)) {
            TokenAreaPage(store: $0.store, area: "Role Colors", shown: .constant(nil)).pushedPage()
        },
        page("run-verbs", "A list whose entries are pairs", .both(645, 300, phone: 500)) { stage in
            PitonPage("Run Verbs") {
                PitonSection {
                    if let setting = stage.store.daemon?.setting(.host, "workspace.runs.verbs.custom") {
                        SettingEditor(store: stage.store, setting: setting)
                    }
                }
            }
        },
        page("command", "A command line's row", .both(645, 200, phone: 200)) { stage in
            PitonPage("Pi") {
                PitonSection("Command") {
                    if let setting = stage.store.daemon?.setting(.host, "pi.args") {
                        GenericSettingRow(store: stage.store, setting: setting)
                    }
                }
            }
        },
        page("widget", "The Limits widget's own page", .phone(600)) { stage in
            EditorEntryPage(
                row: EditorRow<EmptyView>(
                    id: "limits", text: "Limits", description: "The account's 5-hour and weekly limits", name: .badge,
                    details: AnyView(WidgetSettings(store: stage.store, section: .workspace, widget: .limits)),
                    remove: {}))
        },
    ]
