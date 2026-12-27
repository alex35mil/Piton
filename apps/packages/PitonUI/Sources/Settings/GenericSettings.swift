import PitonKit
import SwiftUI

/// A section's settings as the daemon places them, before the section has a design of its own: one `PitonSection` per
/// subsection, each setting a row with the control its type takes, its scope, and Advanced settings folded. `content`
/// comes first: views of the section's own, whose keys (`drawn`) are left out of the rows.
struct GenericSettings<Content: View>: View {
    let store: Store
    let section: SettingsSection
    @ViewBuilder var content: () -> Content

    var body: some View {
        let places = SettingsPlaces(store.daemon?.settings ?? [], section: section, drawn: Self.drawn(section))
        PitonPage(settingsTitle(section, store), lead: section.lead) {
            SettingsFileError(store: store)
            content()
            GenericSubsections(store: store, section: section, places: places)
        }
    }

    /// The keys a section's own views draw, left out of its generic rows.
    static func drawn(_ section: SettingsSection) -> Set<String> {
        switch section {
        // The flags' editor has their order.
        case .sessions: [FlagEntries.orderKey]
        case .general, .connection, .appearance, .workspace, .keyboard, .projects, .chats, .workflows, .sandbox,
            .workers, .integrations,
            .pi,
            .logging:
            []
        }
    }
}

/// The subsections of `places`, each a section of setting rows under its title and caption. On a compact page, one that
/// is a session widget's is on that widget's page instead (`WidgetSettings`).
struct GenericSubsections: View {
    let store: Store
    let section: SettingsSection
    let places: SettingsPlaces
    @Environment(\.settingRowLayout) private var layout

    var body: some View {
        switch layout {
        case .regular: SubsectionList(store: store, section: section, subsections: places.subsections)
        case .compact:
            SubsectionList(
                store: store, section: section, subsections: places.subsections.filter { $0.widget == nil })
        }
    }
}

/// A session widget's own settings, on its page: the subsections the daemon says are its.
struct WidgetSettings: View {
    let store: Store
    let section: SettingsSection
    let widget: SessionWidget

    var body: some View {
        SubsectionList(
            store: store, section: section,
            subsections: SettingsPlaces(store.daemon?.settings ?? [], section: section).subsections
                .filter { $0.widget == widget.rawValue })
    }
}

private struct SubsectionList: View {
    let store: Store
    let section: SettingsSection
    let subsections: [SettingsPlaces.Subsection]

    var body: some View {
        ForEach(subsections) { subsection in
            PitonSection(subsection.title, caption: settingsCaption(section, subsection.title, store)) {
                ForEach(subsection.basic) { GenericSettingRow(store: store, setting: $0) }
            } advanced: {
                ForEach(subsection.advanced) { GenericSettingRow(store: store, setting: $0) }
            }
        }
    }
}

/// One setting as its type shows it: a toggle, a select, a text field saved on Return, a list's or map's editor
/// (`SettingEditor`). Its title, description, warning, pending restart, and scope come from the
/// daemon.
struct GenericSettingRow: View {
    let store: Store
    let setting: Setting
    @State private var saving = false

    var body: some View {
        switch setting.valueType {
        case .bool:
            PitonSettingRow(setting, store: store, trailing: .control(toggle))
        case .choice(let options):
            PitonSettingRow<EmptyView, SettingReachMenu>(setting, store: store, trailing: .select(select(options)))
        case .integer(let min, _, _, _):
            if let amount = setting.valueType.amount {
                PitonSettingRow(
                    setting, store: store,
                    trailing: .number(setting.title, value: number(unset: min), amount: amount),
                    resetTitle: "Reset to Default")
            }
        case .integerOrWord(let amount, let start, let numberTitle, let word):
            // Read when asked, not as drawn: the control checks the value now before writing a number typed earlier.
            let value: @MainActor () -> SettingNumberOrWord = {
                SettingNumberOrWord((store.daemon?.setting(setting.scope, setting.key) ?? setting).value)
            }
            PitonSettingRow(
                setting, store: store,
                trailing: .numberOrWord(
                    setting.title, value: Binding(get: value, set: { save($0.json(word: word)) }),
                    amount: amount, start: start, numberTitle: numberTitle, wordTitle: word.title),
                resetTitle: "Reset to Default")
        case .text, .commandLine, .duration:
            let text = setting.valueType.text(setting.value)
            PitonSettingRow(
                setting, store: store,
                trailing: .wide(
                    TextSettingField(text: text, unset: unset, parse: setting.valueType.parse(_:), save: save(_:)),
                    value: .text(text.isEmpty ? unset : text)))
        case .models:
            let control = SettingModelControl(setting, store: store, save: save(_:))
            PitonSettingRow(setting, store: store, trailing: .wide(control, value: .text(control.summary)))
        case .textList, .choiceList, .map, .modelProfiles, .textPairs, .sessionWidgets, .flags:
            SettingEditor(store: store, setting: setting)
        // A theme customization has a control of its own elsewhere: its value.
        case .token:
            PitonSettingRow<EmptyView, SettingReachMenu>(
                setting, store: store, trailing: .value(setting.valueType.text(setting.value)))
        }
    }

    /// What an empty value reads as: a setting without a value has no default to name.
    private var unset: String {
        switch setting.value {
        case .null: "Not Set"
        case .bool, .integer, .number, .string, .array, .object: "Default"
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

    func select(_ options: [SettingChoice]) -> SettingSelect {
        let value = setting.value.string ?? ""
        return SettingSelect(
            selection: Binding(get: { value }, set: { save(.string($0)) }),
            options: options.map {
                SelectOption(value: $0.name, title: $0.title, description: $0.description)
            },
            label: value.isEmpty ? unset : options.title(value), isEnabled: !saving)
    }

    private func save(_ value: JSON) {
        saving = true
        Task {
            await store.changeSetting(setting, to: value)
            saving = false
        }
    }
}

/// A text value edited in place and saved on Return (or Save), so a half-typed value never reaches the host.
struct TextSettingField: View {
    let text: String
    /// The placeholder while there's no value.
    let unset: String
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
            PitonTextField(unset, text: $draft, axis: .vertical, lines: 1...8, mono: true)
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
