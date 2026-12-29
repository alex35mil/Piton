import PitonKit
import SwiftUI

/// The Review Panel: what the session's agent showed, in all the room the conversation leaves, or over the whole
/// window (`ActionHandler.reviewPanelCovers`). Its first row is the window's top row, as the conversation's heading is
/// beside it: the mockup's name, its revision, and the panel's own buttons; the second has the variants and the sizes. Under
/// them are its two areas, the page and the comments. `RootView` places it.
struct PreviewPanelView: View {
    let model: PreviewPanelModel
    let covers: Bool
    @Environment(\.theme) private var theme
    @Environment(\.typography) private var typography
    @Environment(ActionHandler.self) private var actions
    /// The room of the page and the comments, without what an on-screen keyboard takes: the comments don't change places as one is typed.
    @State private var room = CGSize.zero

    private var panel: PreviewPanel { model.panel }

    var body: some View {
        VStack(spacing: 0) {
            topRow
            switch panel.state {
            // The sizes hold the row's place: the page's area doesn't move as the mockups come.
            case .loading: choices(nil)
            case .showing(let shown, _): choices(shown)
            case .failed, .gone: EmptyView()
            }
            PitonDivider()
            let place = commentsPlace
            // The page and the comments keep their views as they change places.
            let areas = stack(place)
            areas {
                // All the room the page has, whatever its size: its own edge says when it has the focus.
                content.frame(maxWidth: .infinity, maxHeight: .infinity)
                    .overlay { if model.isLoading { LoadingNotice() } }
                    .focusArea(.mockup, isEnabled: model.hasMockup, outlined: false)
                PreviewCommentsView(
                    model: model, place: place, room: room.height * PreviewCommentsPlace.mostOfHeight)
            }
            .background {
                Color.clear.ignoresSafeArea(.keyboard).onGeometryChange(for: CGSize.self) {
                    $0.size
                } action: {
                    room = $0
                }
            }
            PreviewPickBar(model: model)
        }
        .background(theme.base)
        .overlay(alignment: .leading) {
            if !covers {
                PitonDivider(axis: .vertical)
                    .overlay { PanelEdge() }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Review Panel")
        // Its bar takes clicks, never keyboard focus: each control has its key.
        .focusEffectDisabled()
    }

    private var commentsPlace: PreviewCommentsPlace {
        guard !model.showsCommentsFolded else { return .below }
        return PreviewCommentsPlace(
            in: room, at: panel.size, margin: Double(theme.space.l), covering: actions.reviewPanelBeside == nil)
    }

    private func stack(_ place: PreviewCommentsPlace) -> AnyLayout {
        switch place {
        case .beside: AnyLayout(HStackLayout(alignment: .top, spacing: 0))
        case .below: AnyLayout(VStackLayout(spacing: 0))
        }
    }

    // MARK: Bar

    private var topRow: some View {
        HStack(spacing: theme.space.s) {
            #if os(macOS)
                // The window has no title bar: covering it, this is its top row, past the traffic lights.
                if covers { Color.clear.frame(width: WindowHeader<EmptyView>.trafficLightsWidth, height: 1) }
            #endif
            // A long title gives way before the revision and the buttons do.
            title
            revision
            Spacer(minLength: 0)
            if panel.shown != nil {
                let on = model.commenting.isActive
                button(
                    on ? "Stop Commenting" : "Comment on Mockup", on ? "plus.bubble.fill" : "plus.bubble",
                    .reviewPanel(.comment), role: on ? .accent : .quiet
                )
                .disabled(!actions.canRun(.reviewPanel(.comment)))
            }
            if actions.reviewPanelBeside != nil {
                button(
                    covers ? "Beside Conversation" : "Whole Window",
                    covers ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right",
                    .reviewPanel(.toggleFullWindow))
            }
            button("Close Review Panel", "xmark", .toggleReviewPanel)
        }
        .padding(.leading, theme.space.l)
        .padding(.trailing, theme.space.s)
        #if os(macOS)
            // It drags the window, as the heading beside it does.
            .frame(height: WindowHeader<EmptyView>.height)
            .contentShape(Rectangle())
            .gesture(WindowDragGesture())
        #else
            .padding(.vertical, theme.space.s)
        #endif
        .focusable(false)
    }

    @ViewBuilder private var title: some View {
        if let shown = panel.shown {
            if panel.previews.count > 1 {
                PitonSelect(
                    selection: Binding(
                        get: { shown.preview.id }, set: { id in model.change { $0.show(preview: id) } }),
                    options: panel.previews.reversed().map { ($0.id, $0.title) }, look: .field)
            } else {
                heading(shown.preview.title)
            }
        } else {
            heading("Review Panel")
        }
    }

    private func heading(_ text: String) -> some View {
        Text(text)
            .font(typography.content(.headline).weight(.semibold))
            .foregroundStyle(theme.text)
            .lineLimit(1)
            .truncationMode(.tail)
            .accessibilityAddTraits(.isHeader)
    }

    /// The revision, once there are several, and the way to a newer one.
    @ViewBuilder private var revision: some View {
        if let shown = panel.shown, shown.preview.revisions.count > 1 {
            PitonSelect(
                selection: Binding(
                    get: { shown.revision.number }, set: { number in model.change { $0.show(revision: number) } }),
                options: .given(
                    shown.preview.revisions.reversed().map { revision in
                        SelectOption(
                            value: revision.number, title: "Revision \(revision.number)", subtitle: Self.age(revision))
                    }),
                label: .text("Revision \(shown.revision.number)"), look: .field
            )
            .fixedSize()
            if let newer = panel.newer {
                Button("Show Newest") { model.change { $0.show(revision: newer.number) } }
                    .buttonStyle(PitonButton(.filled, size: .s))
                    .fixedSize()
                    .pitonTooltip("Revision \(newer.number) is newer", tap: .containerTaps)
            }
        }
    }

    private static func age(_ revision: PreviewRevision) -> String {
        let at = Date(timeIntervalSince1970: Double(revision.at) / 1000)
        let age = RelativeAge.short(since: at, now: .now)
        return age == "now" ? "just now" : "\(age) ago"
    }

    /// The variants, once they're here, and the sizes, on one row: the variants side by side, or in a select where they
    /// don't fit.
    private func choices(_ shown: PreviewPanel.Shown?) -> some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: theme.space.m) {
                variants(shown, compact: false)
                Spacer(minLength: 0)
                sizes
            }
            HStack(spacing: theme.space.m) {
                variants(shown, compact: true)
                Spacer(minLength: 0)
                sizes
            }
            VStack(alignment: .leading, spacing: theme.space.s) {
                variants(shown, compact: true)
                sizes
            }
        }
        .padding(.horizontal, theme.space.l)
        .padding(.bottom, theme.space.s)
        .focusable(false)
    }

    @ViewBuilder private func variants(_ shown: PreviewPanel.Shown?, compact: Bool) -> some View {
        if let shown, shown.revision.variants.count > 1 {
            let names = shown.revision.variants.enumerated().map { ($0.offset, $0.element.name) }
            let chosen = Binding(get: { shown.variant }, set: { index in model.change { $0.show(variant: index) } })
            if compact {
                PitonSelect(selection: chosen, options: names, look: .field).fixedSize()
            } else {
                PitonSegmented(selection: chosen, options: names).fixedSize()
            }
        }
    }

    private var sizes: some View {
        PitonSegmented(
            selection: Binding(get: { panel.size }, set: { size in model.change { $0.size = size } }),
            options: PreviewSize.allCases.map { ($0, $0.title) }
        )
        .fixedSize()
    }

    private func button(_ title: String, _ symbol: String, _ action: AppAction, role: Role = .quiet) -> some View {
        Button(title, systemImage: symbol) { actions.perform(action) }
            .buttonStyle(PitonButton(.glyph, role: role))
            .pitonTooltip(actions.help(title, action), tap: .containerTaps)
    }

    // MARK: Mockup

    @ViewBuilder private var content: some View {
        switch panel.state {
        case .loading: Color.clear
        case .failed(_, let why): failure("The mockups didn't load", why)
        case .gone:
            PitonEmptyState(
                "This mockup isn't kept any more", systemImage: "rectangle.slash",
                hint: "A mockup is deleted with its session.")
        case .showing:
            switch model.page {
            case .loading: Color.clear
            case .failed(let why): failure("The mockup didn't load", why)
            // One view for both: the last page is on screen until the next one is.
            case .replacing(let page, let html), .loaded(let page, let html, _): mockup(page, html)
            }
        }
    }

    private func failure(_ title: String, _ why: String) -> some View {
        VStack(spacing: theme.space.m) {
            PitonEmptyState(title, systemImage: "exclamationmark.triangle", hint: why)
                .fixedSize(horizontal: false, vertical: true)
            Button("Try Again") { model.retry() }.buttonStyle(PitonButton(.outline))
        }
        .padding(theme.space.l)
    }

    /// The page at its size: the panel's own fills it, a device's sits in the middle of the canvas.
    private func mockup(_ page: PreviewPageRef, _ html: Data) -> some View {
        GeometryReader { geometry in
            let inset = panel.size == .panel ? 0 : theme.space.l
            let room = CGSize(
                width: max(geometry.size.width - 2 * inset, 0), height: max(geometry.size.height - 2 * inset, 0))
            let fit = panel.size.fit(in: room)
            PageView(
                page: page, html: html, fit: fit, entrance: model.entrance,
                focused: Binding(
                    get: { actions.mockupHoldsFocus }, set: { actions.mockupFocusChanged($0) }),
                failed: model.pageFailed,
                loaded: model.pageLoaded, pointing: model.commenting.isActive ? model.commenting.point : nil
            )
            .frame(width: fit.drawn.width, height: fit.drawn.height)
            .overlay { CommentPins(model: model).clipped() }
            .task(id: model.followed) { await model.follow(model.followed) }
            .onChange(of: fit.layout, initial: true) { _, layout in model.layout = layout }
            // The keys are the mockup's: its edge says so.
            .overlay {
                Rectangle()
                    .strokeBorder(
                        actions.showsFocus(.mockup, in: nil)
                            ? theme.accent.fg : panel.size == .panel ? .clear : theme.hairline,
                        lineWidth: theme.borderWidth
                    )
                    .allowsHitTesting(false)
            }
            .frame(width: geometry.size.width, height: geometry.size.height)
        }
        .background { if panel.size != .panel { GridBackground() } }
        #if os(iOS)
            .ignoresSafeArea(.container, edges: panel.size == .panel ? .bottom : [])
        #endif
    }
}

/// Says that the mockup is loading, once that takes a while: most are here before a spinner would be more than a flash.
private struct LoadingNotice: View {
    @State private var isLate = false

    var body: some View {
        ZStack {
            if isLate { PitonSpinner(.standalone, tone: .accent, label: "Loading").transition(.opacity) }
        }
        .allowsHitTesting(false)
        .task {
            do { try await Task.sleep(for: .milliseconds(500)) } catch { return }
            withAnimation(.easeOut(duration: 0.15)) { isLate = true }
        }
    }
}

/// The panel's leading edge: dragged, it resizes the conversation beside it; double-clicked, that's as wide as without the
/// panel again.
private struct PanelEdge: View {
    @Environment(ActionHandler.self) private var actions
    /// The conversation's width as the drag started.
    @State private var start: Double?

    var body: some View {
        Color.clear
            .frame(width: 10)
            .contentShape(Rectangle())
            #if os(macOS)
                .pointerStyle(.columnResize)
            #endif
            .gesture(
                DragGesture(minimumDistance: 1, coordinateSpace: .global)
                    .onChanged { drag in
                        guard let from = start ?? actions.reviewPanelBeside?.conversation else { return }
                        start = from
                        actions.resizeBesidePanel(to: from + drag.translation.width)
                    }
                    .onEnded { _ in start = nil }
            )
            .simultaneousGesture(
                TapGesture(count: 2).onEnded { actions.resizeBesidePanel(to: nil) }
            )
            .accessibilityHidden(true)
    }
}

/// Opens and closes the Review Panel from a session's heading, once its agent showed something; a dot says there's
/// something the user hasn't opened yet.
struct PreviewsButton: View {
    let session: SessionKey
    @Environment(\.theme) private var theme
    @Environment(ActionHandler.self) private var actions

    var body: some View {
        if let previews = actions.store.entry(session)?.previews {
            Button("Review Panel", systemImage: "text.and.command.interface.window") {
                actions.perform(.toggleReviewPanel)
            }
            .buttonStyle(PitonButton(.glyph, role: .quiet))
            .overlay(alignment: .topTrailing) {
                if previews.unseen {
                    Circle()
                        .fill(theme.accent.fg)
                        .frame(width: theme.space.s, height: theme.space.s)
                        .padding(theme.space.s)
                        .allowsHitTesting(false)
                }
            }
            .focusable(false)
            .fixedSize()
            .pitonTooltip(
                actions.help(
                    previews.unseen ? "New mockup in Review Panel" : "Review Panel", .toggleReviewPanel),
                tap: .containerTaps
            )
            .accessibilityLabel(previews.unseen ? "Review Panel, new mockup" : "Review Panel")
        }
    }
}
