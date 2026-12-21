import SwiftUI

/// Where a settings page's title is: drawn by the page, at the top of its head (the Mac's on the traffic lights' row, the
/// iPhone's above the lead), or in the system's navigation bar above it, where the container has one (the iPad's
/// settings mode, beside its sidebar).
enum PageTitlePlace {
    case page, navigationBar
}

extension EnvironmentValues {
    /// Where the pages below put their titles.
    @Entry var pageTitlePlace = PageTitlePlace.page
}

/// One subsection a page can scroll to: its id (the section's `pageAnchor`) and its title, for a sidebar's rows or the
/// page's chips.
struct PageAnchor: Hashable, Identifiable {
    let id: String
    let title: String
}

/// A settings page: a head Piton draws (its title, an optional lead, optionally the subsections as chips that jump to
/// each, and an optional accessory under them that stays while the page scrolls: a search and its filters), over a
/// scrolling column of sections on the base surface. The head gains a hairline once content scrolls
/// under it. `selection` names a subsection to scroll to; as the reader scrolls, the page sets it to the subsection at
/// the top, so a sidebar highlights where the reader is. On iOS the navigation bar keeps only its back button: the page
/// draws its own title.
struct PitonPage<Content: View, Accessory: View>: View {
    let title: String
    var lead: String?
    var anchors: [PageAnchor]
    var selection: Binding<String?>?
    var chips: Bool
    @ViewBuilder var accessory: () -> Accessory
    @ViewBuilder var content: () -> Content
    @State private var scrolled = false
    /// Where the content's pin marker (`pagePin`) is, in the page's scroll space: `pinned` shows under the head once
    /// it's above the page's top.
    @State private var pinTop: CGFloat?
    /// What stays in sight once the content scrolls past its place (`pagePin` marks the place).
    var pinned: AnyView?
    /// A scroll the page was asked for, while it runs: the subsections it passes aren't the reader's.
    @State private var requested: String?
    /// The last subsection the page reported from scrolling, so reporting it doesn't scroll back to it.
    @State private var reported: String?
    @Environment(\.theme) private var theme
    @Environment(\.pageTitlePlace) private var titlePlace

    init(
        _ title: String, lead: String? = nil, anchors: [PageAnchor] = [], selection: Binding<String?>? = nil,
        chips: Bool = false, @ViewBuilder accessory: @escaping () -> Accessory,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.title = title
        self.lead = lead
        self.anchors = anchors
        self.selection = selection
        self.chips = chips
        self.accessory = accessory
        self.content = content
    }

    var body: some View {
        ScrollViewReader { proxy in
            VStack(spacing: 0) {
                head(proxy)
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
                }
                .coordinateSpace(.named(PageSpace.name))
                .onPreferenceChange(PagePinKey.self) { pinTop = $0 }
                // Once the pin's place has scrolled above the page's top, `pinned` stays there, over the content.
                .overlay(alignment: .top) {
                    if let pinned, let pinTop, pinTop < 0 {
                        VStack(spacing: 0) {
                            pinned
                                .frame(maxWidth: Self.maxWidth, alignment: .leading)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.horizontal, theme.space.xl)
                                .padding(.vertical, theme.space.s)
                                .background(theme.surface(.base))
                            PitonDivider()
                        }
                    }
                }
                // A field's keyboard goes as the page scrolls (Return in a field also ends editing): with no keyboard key
                // to hide it, an iPhone's would stay up.
                .scrollDismissesKeyboard(.interactively)
                .onScrollGeometryChange(for: Bool.self) {
                    $0.contentOffset.y + $0.contentInsets.top > 1
                } action: {
                    scrolled = $1
                }
                .onPreferenceChange(AnchorOffsets.self) { offsets in
                    guard requested == nil, let selection else { return }
                    // The last subsection whose top has reached the page's top (a little slack), else the first.
                    let top =
                        anchors.last { (offsets[$0.id] ?? .infinity) <= Self.slack }?.id ?? anchors.first?.id
                    guard let top, top != selection.wrappedValue else { return }
                    reported = top
                    selection.wrappedValue = top
                }
            }
            .onChange(of: selection?.wrappedValue) { _, target in
                guard let target, target != reported else { return }
                scroll(to: target, proxy)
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
    }

    private func head(_ proxy: ScrollViewProxy) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: theme.space.xs) {
                #if os(macOS)
                    // The window has no title bar: the title sits on the traffic lights' row, which drags the window.
                    WindowHeader {
                        // At the row's foot, so the lead under it reads with it.
                        VStack(spacing: 0) {
                            Spacer(minLength: 0)
                            HStack(spacing: 0) {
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
                if chips, anchors.count > 1 {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: theme.space.xs) {
                            ForEach(anchors) { anchor in
                                Button(anchor.title) {
                                    reported = nil
                                    selection?.wrappedValue = anchor.id
                                    scroll(to: anchor.id, proxy)
                                }
                                .buttonStyle(PitonButton(.outline, role: .quiet, size: .s))
                            }
                        }
                    }
                    .padding(.top, theme.space.xs)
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

    private func scroll(to id: String, _ proxy: ScrollViewProxy) {
        requested = id
        withAnimation(.easeOut(duration: 0.2)) { proxy.scrollTo(id, anchor: .top) }
        Task {
            try? await Task.sleep(for: .milliseconds(350))
            requested = nil
            reported = id
        }
    }

    /// Wide enough for a label and its control side by side, never a line too long to read.
    private static var maxWidth: CGFloat { 720 }
    /// How far below the page's top a subsection still counts as reached: its header's padding.
    private static var slack: CGFloat { 24 }
}

extension PitonPage where Accessory == EmptyView {
    init(
        _ title: String, lead: String? = nil, anchors: [PageAnchor] = [], selection: Binding<String?>? = nil,
        chips: Bool = false, @ViewBuilder content: @escaping () -> Content
    ) {
        self.init(
            title, lead: lead, anchors: anchors, selection: selection, chips: chips, accessory: { EmptyView() },
            content: content)
    }
}

/// The page's scroll space: anchored sections report their top in it.
enum PageSpace {
    static let name = "piton.page"
}

/// The top of the content's pin marker (`pagePin`), in the page's scroll space.
private struct PagePinKey: PreferenceKey {
    static let defaultValue: CGFloat? = nil

    static func reduce(value: inout CGFloat?, nextValue: () -> CGFloat?) {
        value = value ?? nextValue()
    }
}

extension PitonPage {
    /// The same page, with `view` staying in sight under its head once the content scrolls past the view marked
    /// `pagePin()` (the same view, drawn in its place in the content).
    func pinned(_ view: some View) -> PitonPage {
        var page = self
        page.pinned = AnyView(view)
        return page
    }
}

/// Each anchored section's top in the page's scroll space.
struct AnchorOffsets: PreferenceKey {
    static let defaultValue: [String: CGFloat] = [:]

    static func reduce(value: inout [String: CGFloat], nextValue: () -> [String: CGFloat]) {
        value.merge(nextValue()) { $1 }
    }
}

extension View {
    /// This view's place in a page's content is where the page's `pinned` view stays in sight from, once scrolled past
    /// (one per page).
    func pagePin() -> some View {
        background {
            GeometryReader { geometry in
                Color.clear.preference(key: PagePinKey.self, value: geometry.frame(in: .named(PageSpace.name)).minY)
            }
        }
    }

    /// This view is the page's subsection `id`: the page scrolls to it, and reports it once its top reaches the page's
    /// top.
    @ViewBuilder func pageAnchor(_ id: String?) -> some View {
        if let id {
            self
                .id(id)
                .background {
                    GeometryReader { geometry in
                        Color.clear.preference(
                            key: AnchorOffsets.self, value: [id: geometry.frame(in: .named(PageSpace.name)).minY])
                    }
                }
        } else {
            self
        }
    }
}
