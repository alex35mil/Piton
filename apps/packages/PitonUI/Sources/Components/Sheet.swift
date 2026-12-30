import SwiftUI

/// The first page of a settings-like sheet: its title in the system's bar between an optional button and Done, over a scrolling
/// column of sections. Its rows push pages (`PitonPage`), on the navigation stack around it (`pitonSheet(height:)`).
struct PitonSheetPage<Leading: View, Content: View>: View {
    let title: String
    let done: () -> Void
    /// Beside the title, across from Done.
    @ViewBuilder let leading: () -> Leading
    @ViewBuilder let content: () -> Content
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(spacing: 0) {
            #if os(macOS)
                // Only drawn there (`apps:render`): the Mac's sheets have no bar.
                PitonPanelHeader {
                    leading()
                    Text(title).font(theme.typography.content(.headline).weight(.semibold))
                    Spacer()
                    doneButton
                }
            #endif
            ScrollView {
                VStack(alignment: .leading, spacing: theme.space.l) { content() }
                    .padding(.horizontal, theme.space.xl)
                    .padding(.vertical, theme.space.m)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        .background(theme.surface(.base).ignoresSafeArea())
        #if os(iOS)
            .barTitle(title, phone: .inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { leading() }
                .sharedBackgroundVisibility(.hidden)
                ToolbarItem(placement: .confirmationAction) { doneButton }
                .sharedBackgroundVisibility(.hidden)
            }
        #endif
    }

    private var doneButton: some View {
        Button("Done", action: done)
            .buttonStyle(PitonButton(.ghost, role: .accent))
            // The bar offers it a symbol's width.
            .fixedSize()
    }
}

extension PitonSheetPage where Leading == EmptyView {
    init(title: String, done: @escaping () -> Void, @ViewBuilder content: @escaping () -> Content) {
        self.init(title: title, done: done, leading: { EmptyView() }, content: content)
    }
}

extension View {
    /// This navigation stack as a sheet of pages, the first a `PitonSheetPage`. Every page has the system's bar, and the sheet
    /// keeps its height from page to page: a bar that comes with a push, or a sheet that grows with one, jumps as the pages
    /// slide. The user can drag it to its full height.
    func pitonSheet(height: PresentationDetent) -> some View {
        environment(\.surfaceLevel, .base)
            // A pushed page's title is in the bar, beside its way back.
            .environment(\.pageTitlePlace, .navigationBar)
            .presentationDetents([height, .large])
    }
}
