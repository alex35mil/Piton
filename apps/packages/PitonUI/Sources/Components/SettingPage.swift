import SwiftUI

/// A setting's own page, which its compact row (`PitonSettingRow`) opens: everything the row has no room for. Its control
/// on a panel, at the page's width (a select's options as a list, the chosen one checked); its notes and description in full; where it applies, with other devices' values; and
/// Reset.
struct SettingPage<Control: View, Scope: View>: View {
    let row: PitonSettingRow<Control, Scope>
    @Environment(\.theme) private var theme

    var body: some View {
        PitonPage(row.title) {
            panel
            if let sections = row.scope?.sections { sections() }
            if let reset = row.reset {
                PitonSection {
                    PitonSettingRow(reset.title, trailing: .action(.danger, run: reset.run))
                }
            }
        }
    }

    /// The control and the notes, with the description under them; the description on the panel itself when there's
    /// neither.
    @ViewBuilder private var panel: some View {
        if hasControl || row.status != nil || !row.notes.isEmpty {
            PitonSection(footer: row.description) {
                control
                if row.status != nil || !row.notes.isEmpty {
                    VStack(alignment: .leading, spacing: theme.space.xs) {
                        if let status = row.status { SettingNoteView(note: .note(status, nil)) }
                        ForEach(row.notes, id: \.self) { SettingNoteView(note: $0) }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .settingRowFrame()
                }
            }
        } else if let description = row.description {
            PitonSection {
                SettingNoteView(note: .note(description, nil))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .settingRowFrame()
            }
        }
    }

    private var hasControl: Bool {
        switch row.trailing {
        case .control, .select, .wide, .value, .destination: true
        case .navigation, .page, .choice, .action, .none: false
        }
    }

    @ViewBuilder private var control: some View {
        switch row.trailing {
        case .control(let control):
            PitonSettingRow(row.title, trailing: .control(control))
        case .select(let select):
            SettingSelectChoices(select: select)
        case .wide(let control, _):
            control
                .environment(\.settingControlPlace, .page)
                .frame(maxWidth: .infinity, alignment: .leading)
                .settingRowFrame()
        case .value(let value):
            Text(value)
                .font(theme.typography.data(.settings(.detail)))
                .foregroundStyle(theme.text)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .settingRowFrame()
        case .destination(let value, let page):
            PitonSettingRow(row.title, trailing: .destination(value, page: page))
        // These rows act or open a page of their own; `none` has only its notes.
        case .navigation, .page, .choice, .action, .none:
            EmptyView()
        }
    }
}
