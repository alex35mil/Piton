import PitonKit
import SwiftUI

/// A session widget: a tile with a small uppercase header (a warning mark when its facts are old, a trailing note,
/// and a mode mark when the widget has an extended form) over rows separated by hairlines. Built from `PitonTile`, so
/// it shares the session cards' look. A widget with two modes switches on a click anywhere in its header: the mark is a
/// chevron down while it's Default and bends into a flat line when Extended. While it's Default, a click anywhere else in
/// it extends it too, except on what takes clicks itself (a link, a button); Extended, its content keeps its clicks.
struct PitonWidget<Content: View>: View {
    let title: String
    /// The header's note: when the widget's facts are from (an age that ticks every minute), with an optional label before
    /// it (an account).
    var note: PitonWidgetNote?
    /// What's wrong with what the widget shows (a failed read made its facts old, an MCP server doesn't work): a warning
    /// mark beside the title, the details in its tooltip (a tap on touch).
    var problem: String?
    /// The widget's mode, when it has two: the header's chevron switches it.
    var extended: Binding<Bool>?
    @ViewBuilder var content: () -> Content
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            VStack(alignment: .leading, spacing: 0) {
                content()
            }
            .padding(.bottom, theme.space.xs)
            .modifier(ExtendsOnClick(extended: extended))
        }
        .pitonTile()
    }

    @ViewBuilder
    private var header: some View {
        // A header that switches the mode takes every click in it: its marks' tooltips show on hover alone on the Mac.
        let tap: TooltipTap = extended == nil ? .toggles : .containerClicks
        let row = HStack(spacing: theme.space.s) {
            SectionLabel(title)
            if let problem { ProblemMark(details: problem, tap: tap) }
            Spacer(minLength: theme.space.s)
            if let note {
                // Ages are relative to now: they tick every minute, not only when the widget's facts change.
                TimelineView(.periodic(from: .now, by: 60)) { context in
                    let text = note.text(now: context.date)
                    Text(text)
                        .font(theme.typography.data(.label))
                        .foregroundStyle(theme.dim)
                        .lineLimit(1)
                        .pitonTooltip(note.details(now: context.date), tap: tap)
                }
            }
            if let extended {
                // About as wide as the `chevron.down` symbol it replaced at the label's size (0.7 of the size), and
                // flatter: 0.3 tall, its arms rising about 41° (the symbol's 46–48° read too sharp at this size); a
                // stroke as light as the label's text beside it (heavier read brighter in the same color).
                let size = theme.typography.points(.label)
                ModeMark(flat: extended.wrappedValue ? 1 : 0)
                    .stroke(
                        theme.dim, style: StrokeStyle(lineWidth: size * 0.075, lineCap: .round, lineJoin: .round)
                    )
                    .frame(width: size * 0.7, height: size * 0.3)
                    .frame(width: theme.typography.points(.body))
            }
        }
        .padding(.leading, theme.space.m)
        .padding(.trailing, theme.space.s + 2)
        .padding(.vertical, theme.space.xs)
        .frame(minHeight: theme.length("control.icon.size"))
        if let extended {
            row
                .contentShape(Rectangle())
                .onTapGesture {
                    withAnimation(.snappy(duration: 0.2)) { extended.wrappedValue.toggle() }
                }
                .pointingCursor()
                .accessibilityElement(children: .combine)
                .accessibilityAddTraits(.isButton)
                .accessibilityHint(extended.wrappedValue ? "Shows less" : "Shows more")
        } else {
            row
        }
    }
}

extension EnvironmentValues {
    /// Whether a click on what's here is the widget's, to extend it (`ExtendsOnClick`).
    @Entry var widgetTakesClicks = false
}

/// A Default widget's content: a click on it extends the widget. The header says so to assistive technologies.
private struct ExtendsOnClick: ViewModifier {
    let extended: Binding<Bool>?

    func body(content: Content) -> some View {
        let extends = extended.map { !$0.wrappedValue } ?? false
        content
            .contentShape(Rectangle())
            .gesture(
                TapGesture().onEnded {
                    withAnimation(.snappy(duration: 0.2)) { extended?.wrappedValue = true }
                }, including: extends ? .all : .subviews
            )
            .pointingCursor(extends)
            .environment(\.widgetTakesClicks, extends)
    }
}

/// A widget header's note: when its facts are from, with an optional label before the age (an account). Shown as
/// `label · 2m ago`; its tooltip names the label and the time (`Updated 10:42`).
struct PitonWidgetNote {
    var label: String?
    let updated: Date

    func text(now: Date) -> String {
        [label, RelativeAge.ago(since: updated, now: now)].compactMap { $0 }.joined(separator: " · ")
    }

    func details(now: Date) -> String {
        [label, RelativeAge.updated(updated, now: now)].compactMap { $0 }.joined(separator: "\n")
    }
}

/// A widget's mode mark: a chevron pointing down (`flat` 0) whose arms straighten into a flat line (`flat` 1). Animating
/// `flat` bends one into the other, so it never disappears and reappears.
private struct ModeMark: Shape {
    var flat: CGFloat

    var animatableData: CGFloat {
        get { flat }
        set { flat = newValue }
    }

    func path(in rect: CGRect) -> Path {
        // The ends come down from the top and the tip up from the bottom, meeting at the middle.
        let ends = rect.minY + (rect.midY - rect.minY) * flat
        let tip = rect.maxY + (rect.midY - rect.maxY) * flat
        var path = Path()
        path.move(to: CGPoint(x: rect.minX, y: ends))
        path.addLine(to: CGPoint(x: rect.midX, y: tip))
        path.addLine(to: CGPoint(x: rect.maxX, y: ends))
        return path
    }
}

/// A widget's warning: a small mark in the warning color whose tooltip holds the details.
private struct ProblemMark: View {
    let details: String
    let tap: TooltipTap
    @Environment(\.theme) private var theme

    var body: some View {
        Image(systemName: "exclamationmark.triangle.fill")
            .font(theme.typography.data(.label))
            .foregroundStyle(theme.warning.fg)
            .pitonTooltip(details, tap: tap)
            .accessibilityLabel("Warning: \(details)")
    }
}

/// What a row says: text with an optional dim detail, text with a name as a badge at the row's end (`Base main`), or a
/// flow from one name to another as two badges (a branch into its target), names kept as written.
enum PitonWidgetLabel {
    case text(String, detail: String?)
    /// The text stays whole; a long name is what's cut.
    case named(String, name: String)
    case flow(from: String, to: String)

    /// The whole of it, for the tooltip when it's cut.
    var full: String {
        switch self {
        case .text(let label, let detail): [label, detail].compactMap { $0 }.joined(separator: " ")
        case .named(let label, let name): "\(label) \(name)"
        case .flow(let from, let to): "\(from) → \(to)"
        }
    }
}

/// Where a widget's row leads. Only a row that could lead either way says which: `outside` and `inside`.
enum PitonWidgetLink {
    /// A page, for a row that never leads anywhere else.
    case page(String)
    /// A page, marked with an arrow: rows beside it open in Piton.
    case outside(String)
    /// Something in Piton, with its page behind an arrow of its own when it has one.
    case inside(open: () -> Void, page: String?)
}

/// A row of a widget: an optional leading symbol, its label, and trailing content. An indented row starts one symbol's width
/// in, so its label lines up with the labels of rows that have a symbol; one with a symbol too nests a level deeper (a
/// History item's pull requests). A row with a link opens it (`PitonWidgetLink`); on the Mac the pointer turns into a hand over it. A label
/// cut off with … shows in full in a tooltip.
struct PitonWidgetRow<Trailing: View>: View {
    let label: PitonWidgetLabel
    var symbol: PitonSymbol?
    var link: PitonWidgetLink?
    var indent = false
    @ViewBuilder var trailing: () -> Trailing
    @Environment(\.theme) private var theme
    @Environment(\.widgetTakesClicks) private var widgetTakesClicks

    var body: some View {
        HStack(spacing: theme.space.s + 2) {
            if indent {
                Color.clear.frame(width: theme.typography.points(.body))
            }
            if let symbol {
                symbol.view(size: theme.typography.points(.body))
                    .foregroundStyle(theme.secondary)
                    .frame(width: theme.typography.points(.body))
            }
            labelView
                .lineLimit(1)
                .truncationMode(.middle)
                .tooltipWhenCut(label.full, tap: link == nil && !widgetTakesClicks ? .toggles : .containerTaps)
            switch label {
            case .named:
                // The label fills the row and ends with its name, at the trailing edge where a chip sits.
                EmptyView()
            case .text, .flow:
                // It takes what the label leaves: at the label's own priority it would take half of the room first.
                Spacer(minLength: 0).layoutPriority(-1)
            }
            // The trailing value (a status chip, a count) keeps its whole width: the label is what gets cut.
            trailing()
                .fixedSize()
                .layoutPriority(1)
            arrow.layoutPriority(1)
        }
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
        .frame(minHeight: theme.length("control.icon.size"))
        .contentShape(Rectangle())
        // Without a link, a click is the widget's.
        .gesture(
            TapGesture().onEnded {
                switch link {
                case .page(let page), .outside(let page): Browser.open(page)
                case .inside(let open, _): open()
                case nil: break
                }
            }, including: link == nil ? .subviews : .all
        )
        .pointingCursor(link != nil)
        .accessibilityAddTraits(link != nil ? .isLink : [])
    }

    /// The arrow out of Piton: a mark where the whole row leads out, a button of its own where the row opens in Piton. A row
    /// that opens in Piton and has no page keeps its room, so the values line up.
    @ViewBuilder
    private var arrow: some View {
        let mark = Image(systemName: "arrow.up.right")
            .font(theme.typography.data(.widget(.value)))
            .frame(width: theme.typography.points(.body))
        switch link {
        case .page, nil: EmptyView()
        case .outside: mark.foregroundStyle(theme.dim).accessibilityHidden(true)
        case .inside(_, let page?):
            Button {
                Browser.open(page)
            } label: {
                // As tall as the row, and to its edge: easy to hit.
                mark.padding(.vertical, theme.space.s).padding(.trailing, theme.space.m)
            }
            .buttonStyle(PitonButton(.bare, role: .quiet))
            .pitonTooltip("Open on Tracker", tap: .containerTaps)
            .accessibilityLabel("Open on Tracker")
            .padding(.vertical, -theme.space.s)
            .padding(.trailing, -theme.space.m)
        case .inside(_, nil): mark.hidden()
        }
    }

    @ViewBuilder
    private var labelView: some View {
        switch label {
        case .text(let text, let detail):
            HStack(spacing: theme.space.xs + 2) {
                Text(text)
                    .font(theme.typography.content(.widget(.text)))
                    .foregroundStyle(theme.text)
                if let detail {
                    // Words, read from their start: a name with a telling end (a branch) is a badge, cut in its middle.
                    Text(detail)
                        .truncationMode(.tail)
                        .font(theme.typography.data(.widget(.value)))
                        .foregroundStyle(theme.dim)
                }
            }
        case .named(let text, let name):
            HStack(spacing: theme.space.s) {
                Text(text)
                    .font(theme.typography.content(.widget(.text)))
                    .foregroundStyle(theme.text)
                    .fixedSize()
                Spacer(minLength: 0)
                PitonBadge(name, lettering: .verbatim)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        case .flow(let from, let to):
            // Both names share the room (`SourceTargetLayout`): a long target (an Epic's umbrella branch) is cut too,
            // rather than squeezing the source to an empty badge.
            SourceTargetLayout(spacing: theme.space.xs) {
                PitonBadge(from, lettering: .verbatim)
                Text("→").font(theme.typography.content(.widget(.text))).foregroundStyle(theme.text)
                PitonBadge(to, lettering: .verbatim)
            }
        }
    }
}

/// A source, an arrow, and a target in one line. Uncut when they fit. When they don't, the source keeps its whole width
/// if it can and the target takes the rest, but a target never gets less than `targetShare` of the room: a long source
/// is cut to what's left. A target shorter than its share stays whole. Neither name is squeezed to nothing.
private struct SourceTargetLayout: Layout {
    var spacing: CGFloat
    /// The least of the room the target keeps when both can't fit.
    var targetShare: CGFloat = 0.4

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let widths = self.widths(proposal.width, subviews)
        let height = subviews.map { $0.sizeThatFits(.unspecified).height }.max() ?? 0
        return CGSize(width: widths.reduce(0, +) + spacing * CGFloat(max(subviews.count - 1, 0)), height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        for (subview, width) in zip(subviews, widths(bounds.width, subviews)) {
            subview.place(
                at: CGPoint(x: x, y: bounds.midY), anchor: .leading,
                proposal: ProposedViewSize(width: width, height: bounds.height))
            x += width + spacing
        }
    }

    /// Each subview's width: the source, the arrow, the target.
    private func widths(_ available: CGFloat?, _ subviews: Subviews) -> [CGFloat] {
        let ideal = subviews.map { $0.sizeThatFits(.unspecified).width }
        guard subviews.count == 3, let available else { return ideal }
        let (source, arrow, target) = (ideal[0], ideal[1], ideal[2])
        let room = max(available - arrow - spacing * 2, 0)
        guard source + target > room else { return ideal }
        let targetWidth = min(target, max(room - source, room * targetShare))
        return [max(room - targetWidth, 0), arrow, targetWidth]
    }
}

extension PitonWidgetRow where Trailing == EmptyView {
    init(
        _ text: String, detail: String? = nil, symbol: PitonSymbol? = nil, link: PitonWidgetLink? = nil,
        indent: Bool = false
    ) {
        self.init(.text(text, detail: detail), symbol: symbol, link: link, indent: indent) { EmptyView() }
    }

    init(_ label: PitonWidgetLabel, symbol: PitonSymbol? = nil, link: PitonWidgetLink? = nil, indent: Bool = false) {
        self.init(label, symbol: symbol, link: link, indent: indent) { EmptyView() }
    }
}

extension PitonWidgetRow {
    init(
        _ text: String, detail: String? = nil, symbol: PitonSymbol? = nil, link: PitonWidgetLink? = nil,
        indent: Bool = false,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.init(.text(text, detail: detail), symbol: symbol, link: link, indent: indent, trailing: trailing)
    }

    init(
        _ label: PitonWidgetLabel, symbol: PitonSymbol? = nil, link: PitonWidgetLink? = nil, indent: Bool = false,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.label = label
        self.symbol = symbol
        self.link = link
        self.indent = indent
        self.trailing = trailing
    }
}

/// The line between a widget's rows: the panel's row separator, short of both edges, as a settings section's.
struct PitonWidgetDivider: View {
    @Environment(\.theme) private var theme

    var body: some View {
        PitonDivider(weight: .separator)
            .padding(.horizontal, theme.space.m)
    }
}

/// A widget's value in a small rounded chip, in a role's tint: a status, a state.
struct PitonChip: View {
    let text: String
    var role: Role = .quiet

    init(_ text: String, role: Role = .quiet) {
        self.text = text
        self.role = role
    }

    var body: some View {
        PitonBadge(text, role: role)
    }
}

/// A labeled bar: what's used of something, with its value on the right.
struct PitonMeter: View {
    let label: String
    let value: String
    /// 0...1; nil: no bar (nothing known).
    let fraction: Double?
    var zone: SessionContext.Zone = .normal
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.xs + 2) {
            HStack {
                Text(label).font(theme.typography.content(.widget(.text))).foregroundStyle(theme.secondary)
                Spacer(minLength: theme.space.s)
                Text(value).font(theme.typography.data(.widget(.value))).foregroundStyle(theme.text).lineLimit(1)
            }
            if let fraction {
                GeometryReader { geometry in
                    ZStack(alignment: .leading) {
                        Capsule().fill(theme.hairline)
                        Capsule()
                            .fill(color)
                            .frame(width: geometry.size.width * min(max(fraction, 0), 1))
                    }
                }
                .frame(height: theme.space.xs + 1)
            }
        }
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
    }

    /// The host's zone for the value (the widgets' `zones`): normal draws the bar neutral (`meter.normal.color`), so only a
    /// warning or danger zone gets a color, its role's fill (a bar is a filled shape, not text).
    private var color: Color {
        switch zone {
        case .normal: theme.color("meter.normal.color")
        case .warning: theme.warning.fill
        case .danger: theme.danger.fill
        }
    }
}

/// A row of equal tags, each a symbol and a short value, with its details in a tooltip.
struct PitonTags<Tag: Identifiable>: View {
    let tags: [Tag]
    let symbol: (Tag) -> String
    let title: (Tag) -> String
    let details: (Tag) -> String
    var tint: (Tag) -> Color? = { _ in nil }
    @Environment(\.theme) private var theme

    var body: some View {
        PitonFillRow(spacing: theme.space.s) {
            ForEach(tags) { tag in
                TagView(symbol: symbol(tag), title: title(tag), details: details(tag), tint: tint(tag))
            }
        }
        .padding(.horizontal, theme.space.s + 2)
        .padding(.vertical, theme.space.s)
    }

    private struct TagView: View {
        let symbol: String
        let title: String
        let details: String
        let tint: Color?
        @Environment(\.theme) private var theme

        var body: some View {
            HStack(spacing: theme.space.xs + 2) {
                Image(systemName: symbol)
                Text(title).lineLimit(1)
            }
            .font(theme.typography.content(.widget(.note)))
            .foregroundStyle(tint ?? theme.secondary)
            .padding(.horizontal, theme.space.xs)
            .padding(.vertical, theme.space.s)
            // As tall as the row's tallest: symbols differ by a point or so.
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            // A step into the widget's card, as a field on a panel: relative to the surface, not the page's color.
            .pitonShape(
                .m, fill: theme.color("field.raised.background"),
                border: theme.color("field.raised.border.color")
            )
            // A click is the widget's, which extends and says it all.
            .pitonTooltip(details, tap: .containerTaps)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(title): \(details)")
        }
    }
}
