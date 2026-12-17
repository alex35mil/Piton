import SwiftUI

/// Rows on a panel with hairline separators between them: the settings building block. Above the panel, an optional
/// header with a faint caption after it (a subsection's table, `[integrations.tailscale]`) and a description line;
/// below it, an optional footer. `advanced` rows wait behind a disclosure at the bottom of the same panel, folded, with
/// their count; with no `rows`, they show unfolded, without it. The panel is one surface step above where the section
/// sits (`surfaceLevel`), and its rows sit on that step, so a panel inside a row draws one more step up. `anchor` makes it
/// a subsection a page scrolls to.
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
    var anchor: String?
    var dividers = Dividers.margin
    @ViewBuilder var rows: () -> Rows
    @ViewBuilder var advanced: () -> Advanced
    @State private var unfolded = false
    @Environment(\.theme) private var theme
    @Environment(\.surfaceLevel) private var level

    init(
        _ header: String? = nil, caption: String? = nil, description: String? = nil, footer: String? = nil,
        anchor: String? = nil, @ViewBuilder rows: @escaping () -> Rows, @ViewBuilder advanced: @escaping () -> Advanced
    ) {
        self.header = header
        self.caption = caption
        self.description = description
        self.footer = footer
        self.anchor = anchor
        self.rows = rows
        self.advanced = advanced
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            if header != nil || description != nil {
                VStack(alignment: .leading, spacing: 2) {
                    if let header {
                        HStack(alignment: .firstTextBaseline, spacing: theme.space.s) {
                            Text(header)
                                .font(theme.typography.content(.settings(.header)).weight(.semibold))
                                .foregroundStyle(theme.secondary)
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
                .padding(.horizontal, theme.space.xs)
            }
            panel
            if let footer {
                Text(footer)
                    .font(theme.typography.content(.settings(.detail)))
                    .foregroundStyle(theme.dim)
                    .padding(.horizontal, theme.space.xs)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .pageAnchor(anchor)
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
                        disclosure(count: more.count)
                        if unfolded {
                            divider
                            separated(more)
                        }
                    }
                }
            }
        }
        .environment(\.surfaceLevel, level.next)
        .pitonShape(.l, fill: theme.surface(level.next))
    }

    private func separated(_ subviews: SubviewsCollection) -> some View {
        ForEach(Array(subviews.enumerated()), id: \.offset) { index, subview in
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
        return PitonDivider()
            .padding(.leading, leading)
            .padding(.trailing, theme.space.m)
    }

    private func disclosure(count: Int) -> some View {
        Button {
            withAnimation(.easeOut(duration: 0.15)) { unfolded.toggle() }
        } label: {
            HStack(spacing: theme.space.xs) {
                Image(systemName: "chevron.right")
                    .font(.system(size: theme.typography.points(.settings(.caption)), weight: .semibold))
                    .rotationEffect(.degrees(unfolded ? 90 : 0))
                Text("Advanced")
                Spacer(minLength: theme.space.s)
                Text("\(count)").monospacedDigit()
            }
            .font(theme.typography.content(.settings(.detail)))
            .foregroundStyle(theme.dim)
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.s)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityValue(unfolded ? "Expanded" : "Collapsed")
    }
}

extension PitonSection where Advanced == EmptyView {
    init(
        _ header: String? = nil, caption: String? = nil, description: String? = nil, footer: String? = nil,
        anchor: String? = nil, @ViewBuilder rows: @escaping () -> Rows
    ) {
        self.init(
            header, caption: caption, description: description, footer: footer, anchor: anchor, rows: rows,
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
}
