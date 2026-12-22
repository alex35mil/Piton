import SwiftUI

/// Where a settings page's title is: drawn by the page, at the top of its head (the Mac's on the traffic lights' row, the
/// iPhone's above the lead), or in the system's navigation bar above it, where the container has one (the iPad's
/// settings mode, beside its sidebar).
enum PageTitlePlace {
    case page, navigationBar
}

/// Where a page is in its navigation stack: a pushed one has a way back.
enum PagePlace {
    case root, pushed
}

extension EnvironmentValues {
    /// Where the pages below put their titles.
    @Entry var pageTitlePlace = PageTitlePlace.page
    @Entry var pagePlace = PagePlace.root
    /// A problem the pages below show over their content, whichever of them is pushed.
    @Entry var pageProblem: PageProblem?
}

/// Something that went wrong, as a banner over a page until it's dismissed.
struct PageProblem {
    let message: String
    let dismiss: () -> Void
}

/// A settings page: a head Piton draws (its title, an optional lead, and an optional accessory under them that stays
/// while the page scrolls: a search and its filters, a switch), over a scrolling column of sections on the base surface.
/// The head gains a hairline once content scrolls under it. On iOS the navigation bar keeps only its back button: the
/// page draws its own title. The Mac's window has no bar, so a pushed page (`pushedPage`) draws its back button beside
/// its title. On a compact width, the page's settings rows take the compact layout (`SettingRowLayout`).
struct PitonPage<Content: View, Accessory: View>: View {
    let title: String
    var lead: String?
    @ViewBuilder var accessory: () -> Accessory
    @ViewBuilder var content: () -> Content
    @State private var scrolled = false
    @Environment(\.theme) private var theme
    @Environment(\.pageTitlePlace) private var titlePlace
    @Environment(\.pagePlace) private var place
    @Environment(\.pageProblem) private var problem
    @Environment(\.horizontalSizeClass) private var width
    @Environment(\.dismiss) private var dismiss

    init(
        _ title: String, lead: String? = nil, @ViewBuilder accessory: @escaping () -> Accessory,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.title = title
        self.lead = lead
        self.accessory = accessory
        self.content = content
    }

    var body: some View {
        VStack(spacing: 0) {
            head
            ScrollView {
                VStack(alignment: .leading, spacing: theme.space.xl) {
                    content()
                }
                .frame(maxWidth: Self.maxWidth, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, theme.space.xl)
                .padding(.top, theme.space.s)
                .padding(.bottom, theme.space.xxl)
                .environment(\.surfaceLevel, .base)
                .environment(\.settingRowLayout, SettingRowLayout(width: width))
            }
            // A field's keyboard goes as the page scrolls (Return in a field also ends editing): with no keyboard key
            // to hide it, an iPhone's would stay up.
            .scrollDismissesKeyboard(.interactively)
            .onScrollGeometryChange(for: Bool.self) {
                $0.contentOffset.y + $0.contentInsets.top > 1
            } action: {
                scrolled = $1
            }
        }
        .background(theme.surface(.base).ignoresSafeArea())
        #if os(iOS)
            // The page draws its own title on the phone: the bar keeps only its back button.
            .barTitle(navigationTitle, phone: .inline)
        #else
            // The window has no title bar: the head's top row takes its place, under the traffic lights.
            .ignoresSafeArea(.container, edges: .top)
        #endif
        .safeAreaInset(edge: .top, spacing: 0) {
            if let problem {
                PitonBanner(problem.message, role: .danger, dismiss: problem.dismiss)
                    .padding(.horizontal, theme.space.l)
                    .padding(.vertical, theme.space.s)
                    .background(theme.base)
            }
        }
    }

    private var head: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: theme.space.xs) {
                #if os(macOS)
                    // The window has no title bar: the title sits on the traffic lights' row, which drags the window.
                    WindowHeader {
                        // At the row's foot, so the lead under it reads with it.
                        VStack(spacing: 0) {
                            Spacer(minLength: 0)
                            HStack(spacing: theme.space.s) {
                                switch place {
                                case .root: EmptyView()
                                case .pushed: back
                                }
                                titleText
                                Spacer(minLength: 0)
                            }
                        }
                    }
                #else
                    switch titlePlace {
                    case .page: titleText
                    case .navigationBar: EmptyView()
                    }
                #endif
                if let lead {
                    Text(lead)
                        .font(theme.typography.content(.settings(.detail)))
                        .foregroundStyle(theme.dim)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if Accessory.self != EmptyView.self {
                    accessory()
                        .padding(.top, theme.space.xs)
                }
            }
            .frame(maxWidth: Self.maxWidth, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, theme.space.xl)
            #if os(iOS)
                .padding(.top, theme.space.l)
            #endif
            .padding(.bottom, theme.space.m)
            PitonDivider().opacity(scrolled ? 1 : 0)
        }
        .background(theme.surface(.base))
    }

    private var back: some View {
        Button {
            dismiss()
        } label: {
            Image(systemName: "chevron.left")
                .font(.system(size: theme.typography.points(.settings(.text)), weight: .semibold))
                .foregroundStyle(theme.secondary)
                // The title's height, and room to hit.
                .padding(.trailing, theme.space.xs)
                .frame(minHeight: theme.typography.points(.settings(.title)) * 1.25)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Back")
    }

    /// The navigation bar's title: the page's where the bar carries it, else none (the page draws its own).
    private var navigationTitle: String {
        switch titlePlace {
        case .page: ""
        case .navigationBar: title
        }
    }

    private var titleText: some View {
        Text(title)
            .font(theme.typography.content(.settings(.title)).weight(.semibold))
            .foregroundStyle(theme.text)
            .accessibilityAddTraits(.isHeader)
    }

    /// Wide enough for a label and its control side by side, never a line too long to read.
    private static var maxWidth: CGFloat { 720 }
}

extension PitonPage where Accessory == EmptyView {
    init(_ title: String, lead: String? = nil, @ViewBuilder content: @escaping () -> Content) {
        self.init(title, lead: lead, accessory: { EmptyView() }, content: content)
    }
}

extension View {
    /// This page is pushed on a navigation stack: on the Mac it draws its own way back, in place of the system's button,
    /// which would sit in a title bar the window doesn't have.
    func pushedPage() -> some View {
        environment(\.pagePlace, .pushed)
            #if os(macOS)
                .navigationBarBackButtonHidden()
            #endif
    }
}
