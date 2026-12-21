import PitonKit
import SwiftUI
import UniformTypeIdentifiers

/// Fonts: the text and code fonts and the text size, over any theme, with a preview in them. The host keeps only a
/// font's name, per device section; each device has its own copy of the font (installed on the Mac, imported on iPhone
/// and iPad in Font Files), and a device without it draws the system font, which its row says.
struct FontSettings: View {
    let store: Store
    let daemon: DaemonState
    @State private var choosing: ThemeFont?
    @Environment(\.theme) private var theme

    /// The subsection the daemon places the fonts in: Font Files follows it.
    static let subsection = "Fonts"
    private static let sizeKey = "appearance.tokens.\"font.body.size\""

    var body: some View {
        let values = ClientValues(store: store, daemon: daemon)
        if let text = values.setting(ThemeFont.text.key) {
            PitonSection(placing: text, store: store) {
                fontRow(.text, text)
                if let code = values.setting(ThemeFont.code.key) {
                    fontRow(.code, code)
                }
                if let size = values.setting(Self.sizeKey) {
                    PitonSettingRow(size, store: store, trailing: .control(sizeControl(values)))
                }
                FontPreview()
                    .padding(theme.space.m)
            }
            .navigationDestination(item: $choosing) { font in
                FontList(choice: FontChoice(font), store: store)
            }
        }
    }

    private func fontRow(_ font: ThemeFont, _ setting: Setting) -> some View {
        let family = ThemeFont.family(setting.value)
        return PitonSettingRow<EmptyView, SettingReachMenu>(
            setting, store: store, notes: Self.missing(family),
            trailing: .navigation(family ?? "System") { choosing = font })
    }

    /// The note for a family this device doesn't have: it draws the system font instead.
    static func missing(_ family: String?) -> [SettingNote] {
        guard let family, !FontLibrary.isSystem(family), !FontLibrary.has(family) else { return [] }
        #if os(iOS)
            return [.note("Not on this device: shows as the system font. Import it in Font Files.", .warning)]
        #else
            return [.note("Not on this device: shows as the system font.", .warning)]
        #endif
    }

    /// The size's stepper, starting from the theme's until set, with a reset while it's set.
    private func sizeControl(_ values: ClientValues) -> some View {
        HStack(spacing: theme.space.s) {
            if values.integer(Self.sizeKey) != nil {
                PitonRowAction(title: "Reset to Theme's Size", systemImage: PitonRowAction.resetSymbol) {
                    values.write(Self.sizeKey, .null)
                }
            }
            PitonStepper(
                "Text Size",
                value: Binding(
                    get: { values.integer(Self.sizeKey) ?? Int(theme.number("font.body.size").rounded()) },
                    set: { values.write(Self.sizeKey, .integer(Int64($0))) }),
                in: 10...24, unit: "pt")
        }
    }
}

extension ThemeFont: Identifiable {
    public var id: String { key }
}

/// A tool call in the chosen fonts: what the conversation shows.
private struct FontPreview: View {
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            SectionLabel("Tool call", color: theme.accent.fg)
            Text("Let me check the issue.").font(theme.typography.content())
                .foregroundStyle(theme.text)
            Text("gh issue view 1052 --repo nolabs-ai/nono")
                .font(theme.typography.data())
                .foregroundStyle(theme.secondary)
        }
        .pitonCard()
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Preview")
    }
}

/// A font setting the font list chooses for: its key, the list's title, whether it's the code voice (the system font
/// is then the monospaced one), and what "System" writes.
struct FontChoice: Hashable, Identifiable {
    let key: String
    let title: String
    let monospaced: Bool
    /// "System": removing a Fonts row's value (the theme's font), or naming the device's own font in a customization,
    /// where removing it would remove the customization.
    let system: JSON

    var id: String { key }

    init(_ font: ThemeFont) {
        key = font.key
        switch font {
        case .text: (title, monospaced) = ("Text Font", false)
        case .code: (title, monospaced) = ("Code Font", true)
        }
        system = .null
    }

    /// A font family customization's: `token` is `font.mono.family` for the code voice.
    init(customization setting: Setting, token: String) {
        key = setting.key
        title = setting.title
        monospaced = token == "font.mono.family"
        system = .string(monospaced ? "system-mono" : "system")
    }
}

/// Every family this device has, each in its own face, the system font first; a search field narrows the list.
/// Choosing one writes it to the section in effect here, and goes back.
struct FontList: View {
    let choice: FontChoice
    let store: Store
    @State private var families: [String] = []
    @State private var query = ""
    @FocusState private var focused: Bool
    @Environment(\.dismiss) private var dismiss
    @Environment(\.theme) private var theme

    var body: some View {
        PitonPage(choice.title) {
            PitonSearchField(placeholder: "Search fonts", text: $query, focus: $focused, equals: true)
                .fieldSurface(focused: focused)
        } content: {
            VStack(spacing: 0) {
                if query.isEmpty { row(nil) }
                ForEach(filtered, id: \.self) { row($0) }
            }
            .padding(.vertical, theme.space.xs)
            .pitonShape(.l, fill: theme.raised)
        }
        .onAppear { families = FontLibrary.availableFamilies() }
    }

    private var chosen: String? {
        store.daemon?.setting(.client, choice.key).flatMap { ThemeFont.family($0.value) }
    }

    private var filtered: [String] {
        query.isEmpty ? families : families.filter { $0.localizedCaseInsensitiveContains(query) }
    }

    /// A family's row (nil: the system font), in its own face, checked when it's the one chosen.
    private func row(_ family: String?) -> some View {
        let selected = family == chosen || (family == nil && chosen.map(FontLibrary.isSystem) ?? true)
        return Button {
            Task { await store.setClientSetting(choice.key, to: family.map(JSON.string) ?? choice.system) }
            dismiss()
        } label: {
            PitonRow(family ?? "System", selected: selected) {
                if selected {
                    Image(systemName: "checkmark").foregroundStyle(theme.accent.fg)
                }
            }
            .font(face(family))
        }
        .buttonStyle(.plain)
    }

    private func face(_ family: String?) -> Font {
        switch family {
        case nil: .system(.body, design: choice.monospaced ? .monospaced : .default)
        case .some(let family): .custom(family, size: theme.typography.points(.body), relativeTo: .body)
        }
    }
}

#if os(iOS)
    /// Font Files (iPhone and iPad): fonts the user owns that aren't installed here (Berkeley Mono, say), imported from
    /// their .otf or .ttf files into this app on this device only.
    struct FontFilesSection: View {
        @State private var imported: [String] = []
        @State private var importing = false
        @State private var problem: String?

        static let title = "Font Files"

        var body: some View {
            PitonSection(
                Self.title,
                description:
                    "For fonts you own that aren't on this device: they're copied into Piton here, and no other device gets them.",
                anchor: Self.title
            ) {
                if let problem {
                    PitonSettingRow("Couldn't Import", notes: [.warning(problem)])
                }
                PitonSettingRow(
                    "Imported Fonts", description: imported.isEmpty ? nil : imported.joined(separator: ", "),
                    value: imported.isEmpty ? "None" : "\(imported.count)")
                PitonSettingRow(
                    "Import Font Files",
                    trailing: .control(
                        Button("Import…") { importing = true }.buttonStyle(PitonButton(.outline, size: .s))))
                if !imported.isEmpty {
                    PitonSettingRow(
                        "Remove Imported Fonts", description: "Fonts in use stay until the app restarts.",
                        trailing: .control(
                            Button("Remove") {
                                FontLibrary.removeImported()
                                imported = []
                            }
                            .buttonStyle(PitonButton(.outline, role: .danger, size: .s))))
                }
            }
            .onAppear { imported = FontLibrary.importedFamilies() }
            .fileImporter(isPresented: $importing, allowedContentTypes: [.font], allowsMultipleSelection: true) {
                result in
                switch result {
                case .success(let urls):
                    do throws(FontLibrary.ImportError) {
                        _ = try FontLibrary.importFiles(urls)
                        imported = FontLibrary.importedFamilies()
                        problem = nil
                    } catch {
                        switch error {
                        case .notAFont(let file): problem = "\(file) isn't a font file."
                        case .storage(let file, let code): problem = "Couldn't import \(file) (error \(code))."
                        }
                    }
                case .failure:
                    problem = "Couldn't open the files."
                }
            }
        }
    }
#endif
