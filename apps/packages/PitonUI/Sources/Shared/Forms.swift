import SwiftUI

/// A list of rows on the theme's surfaces: the canvas behind, rows in the panel color, instead of the system's grouped
/// background (near-black on iOS in dark), which no theme reaches. With `selection`, rows are selectable as in
/// `List(selection:)`. Only the project history uses it, until its redesign (#768).
struct PitonList<Selection: Hashable, Content: View>: View {
    let selection: Binding<Selection?>?
    @ViewBuilder let content: () -> Content
    @Environment(\.theme) private var theme

    init(selection: Binding<Selection?>, @ViewBuilder content: @escaping () -> Content) {
        self.selection = selection
        self.content = content
    }

    var body: some View {
        list
            .themedForm()
    }

    @ViewBuilder private var list: some View {
        if let selection {
            List(selection: selection) { rows }
        } else {
            List { rows }
        }
    }

    private var rows: some View {
        Group { content() }
            .listRowBackground(theme.raised)
    }
}

extension PitonList where Selection == Never {
    init(@ViewBuilder content: @escaping () -> Content) {
        self.selection = nil
        self.content = content
    }
}
