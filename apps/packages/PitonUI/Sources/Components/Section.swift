import SwiftUI

/// Rows on a panel with hairline separators between them: the settings building block. Above the panel, an optional
/// header with a faint caption after it (a subsection's table, `[integrations.tailscale]`) and a description line;
/// below it, an optional footer. `advanced` rows wait behind a disclosure at the bottom of the same panel, folded;
/// with no `rows`, they show unfolded, without it. The panel is one surface step above where the section
/// sits (`surfaceLevel`), and its rows sit on that step, so a panel inside a row draws one more step up. On the top step
/// (a dialog's surface), where there's no step left, the panel stays on it, outlined with the hairline. With
/// `headerRole(_:)`, the header takes a role's color and symbol: a warning above what's at stake.
///
/// The hairlines between rows are inset on both sides by the rows' margin; with `dividers: .underTitle(leading)`, they
/// start at `leading` instead, where rows with a symbol start their title (the phone's section list).
struct PitonSection<Rows: View, Advanced: View>: View {
    /// Where the hairlines between rows start.
    enum Dividers {
        /// At the rows' margin.
        case margin
        /// At a title after a symbol: this far from the panel's edge.
        case underTitle(CGFloat)
    }

    var header: String?
    var caption: String?
    var description: String?
    var footer: String?
    var dividers = Dividers.margin
    var role: Role?
    @ViewBuilder var rows: () -> Rows
    @ViewBuilder var advanced: () -> Advanced
    @State private var unfolded = false
    @Environment(\.theme) private var theme
    @Environment(\.surfaceLevel) private var level

    init(
        _ header: String? = nil, caption: String? = nil, description: String? = nil, footer: String? = nil,
        @ViewBuilder rows: @escaping () -> Rows, @ViewBuilder advanced: @escaping () -> Advanced
    ) {
        self.header = header
        self.caption = caption
        self.description = description
        self.footer = footer
        self.rows = rows
        self.advanced = advanced
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            if header != nil || description != nil {
                VStack(alignment: .leading, spacing: 2) {
                    if let header {
                        HStack(alignment: .firstTextBaseline, spacing: theme.space.s) {
                            HStack(alignment: .firstTextBaseline, spacing: theme.space.xs) {
                                if let role {
                                    Image(systemName: role.symbol)
                                }
                                Text(header)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            .font(theme.typography.content(.settings(.header)).weight(.semibold))
                            .foregroundStyle(role?.colors(theme).fg ?? theme.secondary)
                            if let caption {
                                Text(caption)
                                    .font(theme.typography.data(.settings(.caption)))
                                    .foregroundStyle(theme.dim)
                                    .opacity(0.75)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                        }
                    }
                    if let description {
                        Text(description)
                            .font(theme.typography.content(.settings(.detail)))
                            .foregroundStyle(theme.dim)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                // Lined up with the rows' text inside the panel (`settingRowFrame`'s leading margin).
                .padding(.horizontal, theme.space.m)
            }
            panel
            if let footer {
                Text(footer)
                    .font(theme.typography.content(.settings(.detail)))
                    .foregroundStyle(theme.dim)
                    .padding(.horizontal, theme.space.m)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private var panel: some View {
        Group(subviews: rows()) { basic in
            Group(subviews: advanced()) { more in
                VStack(spacing: 0) {
                    separated(basic)
                    switch (basic.isEmpty, more.isEmpty) {
                    case (_, true): EmptyView()
                    case (true, false): separated(more)
                    case (false, false):
                        divider
                        disclosure
                        if unfolded {
                            divider
                            separated(more)
                        }
                    }
                }
            }
        }
        .animation(.easeOut(duration: 0.15), value: unfolded)
        .environment(\.surfaceLevel, level.next)
        .pitonShape(.l, fill: fill, border: outline)
    }

    /// The panel's fill: a step up; on the top step (a dialog), the dialog's own surface.
    private var fill: Color {
        switch level {
        case .base, .raised: theme.surface(level.next)
        case .overlay: theme.color("overlay.background")
        }
    }

    /// The panel's outline: on the page, `section.border.color` (its own fill by default, so the panel reads by its
    /// fill, as the system's grouped lists); a step further up, its own fill; on the top step, where it can't step up,
    /// the hairline.
    private var outline: Color {
        switch level {
        case .base: theme.color("section.border.color")
        case .raised: theme.surface(level.next)
        case .overlay: theme.hairline
        }
    }

    private func separated(_ subviews: SubviewsCollection) -> some View {
        // By the row, not its place: a row above that comes or goes must not close the page another row has open.
        ForEach(Array(subviews.enumerated()), id: \.element.id) { index, subview in
            if index > 0 { divider }
            subview
        }
    }

    /// A hairline between rows, short of both edges.
    private var divider: some View {
        let leading =
            switch dividers {
            case .margin: theme.space.m
            case .underTitle(let leading): leading
            }
        return PitonDivider(weight: .separator)
            .padding(.leading, leading)
            .padding(.trailing, theme.space.m)
    }

    private var disclosure: some View {
        PitonDisclosure(
            isExpanded: $unfolded, size: .settings(.detail),
            insets: EdgeInsets(
                top: theme.space.s, leading: theme.space.m, bottom: theme.space.s, trailing: theme.space.m)
        ) {
            // Across the panel, so the whole row takes the click.
            Text("Advanced").frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

extension PitonSection where Advanced == EmptyView {
    init(
        _ header: String? = nil, caption: String? = nil, description: String? = nil, footer: String? = nil,
        @ViewBuilder rows: @escaping () -> Rows
    ) {
        self.init(
            header, caption: caption, description: description, footer: footer, rows: rows,
            advanced: { EmptyView() })
    }
}

extension PitonSection {
    /// The same section, its hairlines starting where `dividers` says.
    func dividers(_ dividers: Dividers) -> PitonSection {
        var section = self
        section.dividers = dividers
        return section
    }

    /// The same section, its header in `role`'s color after the role's symbol.
    func headerRole(_ role: Role) -> PitonSection {
        var section = self
        section.role = role
        return section
    }
}
