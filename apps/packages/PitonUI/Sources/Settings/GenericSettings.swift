import PitonKit
import SwiftUI

/// A section's settings as the daemon places them, before the section has a design of its own: one `PitonSection` per
/// subsection, each setting a row with the control its type takes, its scope, and Advanced settings folded. `content`
/// comes first: views the section already has (Workspace's layout and widgets), whose keys are left out of the rows.
struct GenericSettings<Content: View>: View {
    let store: Store
    let section: SettingsSection
    @Binding var subsection: String?
    var chips = false
    @ViewBuilder var content: () -> Content
    @Environment(\.theme) private var theme

    var body: some View {
        let places = SettingsPlaces(store.daemon?.settings ?? [], section: section, drawn: Self.drawn(section))
        PitonPage(
            settingsTitle(section, store), lead: section.lead,
            anchors: SettingsPage.anchors(section, store: store, connection: .none), selection: $subsection,
            chips: chips
        ) {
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
        .settingsProblems(store)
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
            PitonSection(
                subsection.title, caption: settingsCaption(section, subsection.title, store), anchor: subsection.title
            ) {
                ForEach(subsection.basic) { GenericSettingRow(store: store, setting: $0) }
            } advanced: {
                ForEach(subsection.advanced) { GenericSettingRow(store: store, setting: $0) }
            }
        }
    }
}

/// One setting as its type shows it: a toggle, a select, a text field saved on Return, a map's rows, or its value read
/// only. Its title, description, warning, pending restart, and scope come from the daemon.
struct GenericSettingRow: View {
    let store: Store
    let setting: Setting
    @State private var saving = false
    @Environment(\.theme) private var theme

    var body: some View {
        switch (setting.editable, setting.valueType) {
        case (true, .bool):
            PitonSettingRow(setting, store: store, trailing: .control(toggle))
        case (true, .choice(let options)):
            PitonSettingRow(setting, store: store, trailing: .control(select(options)))
        case (true, .integer(let min, let max, let step, let unit)):
            PitonSettingRow(
                setting, store: store, trailing: .control(stepper(min: min, max: max, step: step, unit: unit)))
        case (true, .text), (true, .duration), (true, .textList), (true, .choiceList):
            VStack(alignment: .leading, spacing: 0) {
                PitonSettingRow(setting, store: store, trailing: .control(EmptyView()))
                TextSettingField(
                    text: setting.valueType.text(setting.value), parse: setting.valueType.parse(_:), save: save(_:)
                )
                .padding([.horizontal, .bottom], theme.space.m)
            }
        case (true, .map(let values)):
            VStack(alignment: .leading, spacing: 0) {
                PitonSettingRow(setting, store: store, trailing: .control(EmptyView()))
                MapSettingField(rows: SettingValueType.mapRows(setting.value), values: values, save: save(_:))
                    .padding([.horizontal, .bottom], theme.space.m)
            }
        // A setting with a control of its own elsewhere (the session's widgets), or read only: its value.
        case (false, _), (true, .sessionWidgets):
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

    /// A whole number within its range; unset, it starts from the range's start. Each step is saved.
    private func stepper(min: Int, max: Int, step: Int, unit: String?) -> some View {
        PitonStepper(
            setting.title,
            value: Binding(
                get: {
                    switch setting.value {
                    case .integer(let value): Int(value)
                    case .null, .bool, .number, .string, .array, .object: min
                    }
                },
                set: { save(.integer(Int64($0))) }),
            in: min...max, step: step, unit: unit
        )
        .disabled(saving)
    }

    private func select(_ options: [String]) -> some View {
        PitonSelect(
            selection: Binding(get: { setting.value.string ?? "" }, set: { save(.string($0)) }),
            options: options.map { ($0, $0.capitalized) }
        )
        .disabled(saving)
    }

    private func save(_ value: JSON) {
        saving = true
        Task {
            _ = await store.setSetting(setting.scope, setting.key, to: value)
            saving = false
        }
    }
}

/// A map edited as rows, each a key field and a value select, with Add and Remove; saved as a whole with Save, so a
/// half-typed key never reaches the host.
struct MapSettingField: View {
    let rows: [MapRow]
    let values: [String]
    let save: (JSON) -> Void
    @State private var draft: [MapRow] = []
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs) {
            ForEach($draft) { $row in
                HStack(spacing: theme.space.s) {
                    PitonTextField("Path, host, or name", text: $row.key, mono: true)
                    PitonSelect(selection: $row.value, options: values.map { ($0, $0) })
                    Button("Remove \(row.key)", systemImage: "minus") {
                        draft.removeAll { $0.id == row.id }
                    }
                    .buttonStyle(PitonButton(.icon, role: .danger, size: .s))
                }
            }
            HStack {
                Button("Add") { draft.append(MapRow(key: "", value: values.first ?? "")) }
                    .buttonStyle(PitonButton(.ghost, size: .s))
                Spacer()
                Button("Save", action: commit)
                    .buttonStyle(PitonButton(.outline, size: .s))
                    .disabled(value == nil || draft == rows)
            }
        }
        .onAppear { draft = rows }
        .onChange(of: rows) { _, new in draft = new }
    }

    private var value: JSON? { SettingValueType.mapValue(draft, values: values) }

    private func commit() {
        if let value { save(value) }
    }
}

/// A text value edited in place and saved on Return (or Save), so a half-typed value never reaches the host.
struct TextSettingField: View {
    let text: String
    let parse: (String) -> JSON?
    let save: (JSON) -> Void
    @State private var draft = ""
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(alignment: .top, spacing: theme.space.s) {
            PitonTextField("Default", text: $draft, axis: .vertical, lines: 1...8, mono: true)
                .onSubmit(commit)
            Button("Save", action: commit)
                .buttonStyle(PitonButton(.outline, size: .s))
                .disabled(draft == text || parse(draft) == nil)
        }
        .onAppear { draft = text }
        .onChange(of: text) { _, new in draft = new }
    }

    private func commit() {
        if draft != text, let value = parse(draft) { save(value) }
    }
}
