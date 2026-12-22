import PitonKit
import SwiftUI

/// A section's settings as the daemon places them, before the section has a design of its own: one `PitonSection` per
/// subsection, each setting a row with the control its type takes, its scope, and Advanced settings folded. `content`
/// comes first: views the section already has (Workspace's layout and widgets), whose keys are left out of the rows.
struct GenericSettings<Content: View>: View {
    let store: Store
    let section: SettingsSection
    @ViewBuilder var content: () -> Content
    @Environment(\.theme) private var theme

    var body: some View {
        let places = SettingsPlaces(store.daemon?.settings ?? [], section: section, drawn: Self.drawn(section))
        PitonPage(settingsTitle(section, store), lead: section.lead) {
            if let error = store.daemon?.settingsError {
                PitonBanner(error, role: .danger, systemImage: "exclamationmark.triangle")
                Text("The host keeps its last good values until the file is fixed.")
                    .font(theme.typography.content(.settings(.detail)))
                    .foregroundStyle(theme.dim)
            }
            content()
            GenericSubsections(store: store, section: section, places: places)
            // A section whose settings the host doesn't list yet (Chats' are set in the files for now): say where they
            // are, rather than an empty page.
            if places.subsections.isEmpty, Content.self == EmptyView.self {
                PitonEmptyState(
                    "Set in the configuration files for now", systemImage: "doc.text",
                    hint: "These settings come to Settings in a later version. Piton's docs list them."
                )
                .frame(maxWidth: .infinity)
                .padding(.top, 40)
            }
        }
    }

    /// The keys a section's own views draw, left out of its generic rows.
    static func drawn(_ section: SettingsSection) -> Set<String> {
        switch section {
        case .workspace:
            [LayoutPreferences.columnMaxWidthKey, LayoutPreferences.sessionCardsKey, SessionWidgetPreferences.key]
        case .general, .connection, .theme, .keyboard, .sessions, .chats, .sandbox, .workers, .integrations, .pi,
            .logging:
            []
        }
    }
}

/// The subsections of `places`, each a section of setting rows under its title and caption.
struct GenericSubsections: View {
    let store: Store
    let section: SettingsSection
    let places: SettingsPlaces

    var body: some View {
        ForEach(places.subsections) { subsection in
            PitonSection(subsection.title, caption: settingsCaption(section, subsection.title, store)) {
                ForEach(subsection.basic) { GenericSettingRow(store: store, setting: $0) }
            } advanced: {
                ForEach(subsection.advanced) { GenericSettingRow(store: store, setting: $0) }
            }
        }
    }
}

/// One setting as its type shows it: a toggle, a select, a text field saved on Return, a list's or map's editor
/// (`SettingEditor`), or its value read only. Its title, description, warning, pending restart, and scope come from the
/// daemon.
struct GenericSettingRow: View {
    let store: Store
    let setting: Setting
    @State private var saving = false

    var body: some View {
        switch (setting.editable, setting.valueType) {
        case (true, .bool):
            PitonSettingRow(setting, store: store, trailing: .control(toggle))
        case (true, .choice(let options)):
            PitonSettingRow<EmptyView, SettingReachMenu>(setting, store: store, trailing: .select(select(options)))
        case (true, .integer(let min, _, _, _)):
            if let amount = setting.valueType.amount {
                PitonSettingRow(
                    setting, store: store,
                    trailing: .number(setting.title, value: number(unset: min), amount: amount))
            }
        case (true, .text), (true, .duration):
            let text = setting.valueType.text(setting.value)
            PitonSettingRow(
                setting, store: store,
                trailing: .wide(
                    TextSettingField(text: text, parse: setting.valueType.parse(_:), save: save(_:)),
                    value: .text(text.isEmpty ? "Default" : text)))
        case (true, .textList), (true, .choiceList), (true, .map):
            SettingEditor(store: store, setting: setting)
        // A setting with a control of its own elsewhere (the session's widgets, a theme customization), or read only:
        // its value.
        case (false, _), (true, .sessionWidgets), (true, .token):
            PitonSettingRow<EmptyView, SettingReachMenu>(
                setting, store: store, trailing: .value(setting.valueType.text(setting.value)))
        }
    }

    private var toggle: some View {
        Toggle(setting.title, isOn: Binding(get: { setting.value == .bool(true) }, set: { save(.bool($0)) }))
            .toggleStyle(PitonToggle())
            .labelsHidden()
            .disabled(saving)
    }

    /// The whole number set, or `unset`. Each step is saved, and quick ones add up, so its control stays enabled while
    /// one is being saved.
    private func number(unset: Int) -> Binding<Int> {
        Binding(
            get: {
                switch setting.value {
                case .integer(let value): Int(value)
                case .null, .bool, .number, .string, .array, .object: unset
                }
            },
            set: { save(.integer(Int64($0))) })
    }

    private func select(_ options: [SettingChoice]) -> SettingSelect {
        let value = setting.value.string ?? ""
        return SettingSelect(
            selection: Binding(get: { value }, set: { save(.string($0)) }),
            options: options.map {
                SelectOption(value: $0.name, title: $0.name.capitalized, description: $0.description)
            },
            label: value.capitalized, isEnabled: !saving)
    }

    private func save(_ value: JSON) {
        saving = true
        Task {
            _ = await store.setSetting(setting.scope, setting.key, to: value)
            saving = false
        }
    }
}

/// A text value edited in place and saved on Return (or Save), so a half-typed value never reaches the host.
struct TextSettingField: View {
    let text: String
    let parse: (String) -> JSON?
    let save: (JSON) -> Void
    @State private var draft = ""
    @Environment(\.theme) private var theme
    @Environment(\.settingControlPlace) private var place

    /// Room for a path or a command beside the title on a row; the page's width on a setting's page.
    private var width: CGFloat? {
        switch place {
        case .row: 280
        case .page: nil
        }
    }

    var body: some View {
        HStack(spacing: theme.space.s) {
            PitonTextField("Default", text: $draft, axis: .vertical, lines: 1...8, mono: true)
                .onSubmit(commit)
            Button("Save", action: commit)
                .buttonStyle(PitonButton(.outline, size: .s))
                .disabled(draft == text || parse(draft) == nil)
        }
        .frame(width: width)
        .onAppear { draft = text }
        .onChange(of: text) { _, new in draft = new }
    }

    private func commit() {
        if draft != text, let value = parse(draft) { save(value) }
    }
}
