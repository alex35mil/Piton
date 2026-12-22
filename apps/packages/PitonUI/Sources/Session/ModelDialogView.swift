import PitonKit
import SwiftUI

/// The model dialog as the window's menu: the overview (a row per agent with a cell per setting, then a chat's default,
/// the profiles, and the highlighted one's breakdown), or a setting's list, a `PitonMenuList` with a back chevron and,
/// for models, a search field. The overview's keys are `ModelDialog`'s (the window hands them over); a list's are the menu list's own. The
/// pointer and touch act on the same state.
struct ModelDialogView: View {
    let dialog: ModelDialog
    @Environment(\.theme) private var theme
    @Environment(\.windowMenuRoom) private var windowRoom

    var body: some View {
        if let menu = dialog.menu {
            switch dialog.place {
            case .overview: overview(menu).menuSurface(width: width)
            case .list(let spot): list(menu, spot)
            }
        }
    }

    /// The menu's width, from the theme's bounds: the overview's agent rows need the room.
    private var width: CGFloat {
        min(max(theme.length("menu.width.min"), 360), theme.length("menu.width.max"))
    }

    // MARK: The overview

    private func overview(_ menu: ModelMenu) -> some View {
        let profiles = menu.profiles
        let followed = menu.followedDefault
        let breakdown = highlighted(menu)
        let metrics = RowMetrics(theme: theme, text: .menu)
        // The breakdown under the list takes about three rows and a half of the room beside the control.
        let chrome = breakdown == nil ? 0 : 3.5 * metrics.row
        // The theme's rows are the profiles': the two titles and the agents' rows come on top, so a few two-line profiles
        // show without scrolling.
        let fixed = Double(menu.agents.count + 2)
        let rows = metrics.height(rows: theme.number("menu.rows.max") + fixed) + 2 * theme.length("row.inset")
        return VStack(alignment: .leading, spacing: 0) {
            FittedScroll(min: 0, max: min(rows, max(metrics.height(rows: 2), windowRoom - chrome))) {
                VStack(alignment: .leading, spacing: 0) {
                    sectionTitle("Agents")
                    ForEach(menu.agents, id: \.self) { agent in agentRow(menu, agent) }
                    if followed != nil || !profiles.isEmpty {
                        sectionTitle("Profiles").padding(.top, theme.space.s)
                        if let followed { optionRow(followed, .followedDefault) }
                        ForEach(profiles) { profile in optionRow(profile, .profile(profile.id)) }
                    }
                }
                .padding(.vertical, theme.length("row.inset"))
            }
            if let breakdown { self.breakdown(breakdown) }
        }
    }

    /// The highlighted default's or profile's breakdown.
    private func highlighted(_ menu: ModelMenu) -> [(agent: ModelMenu.Agent, text: String)]? {
        if let followed = menu.followedDefault, dialog.isFocused(.followedDefault) {
            return menu.breakdown(followed.choice, unset: ModelMenu.piDefault)
        }
        return menu.profiles.first { dialog.isFocused(.profile($0.id)) }
            .map { menu.breakdown($0.choice, unset: menu.profileUnset) }
    }

    /// A section's title: the agents', the profiles'.
    private func sectionTitle(_ text: String) -> some View {
        SectionLabel(text)
            .padding(.horizontal, theme.space.m)
            .padding(.top, theme.space.s)
            .padding(.bottom, theme.length("row.inset"))
    }

    private func agentRow(_ menu: ModelMenu, _ agent: ModelMenu.Agent) -> some View {
        let settings = menu.settings(agent)
        let selected = settings.contains { dialog.isFocused(.cell(ModelMenu.Spot(agent: agent, setting: $0))) }
        return HStack(spacing: theme.space.s) {
            Text(agent.title)
                .font(theme.typography.content(.menuRow(.title)))
                .foregroundStyle(theme.secondary)
                .frame(width: theme.typography.points(.menuRow(.title)) * 5.5, alignment: .leading)
            ForEach(ModelMenu.Setting.allCases, id: \.self) { setting in
                if settings.contains(setting) {
                    cell(menu, ModelMenu.Spot(agent: agent, setting: setting))
                } else {
                    // Keeps the columns lined up: Titles has no level.
                    Color.clear.frame(width: levelWidth, height: 1)
                }
            }
        }
        .padding(.horizontal, theme.length("row.padding.horizontal") - theme.space.xs)
        .padding(.vertical, theme.space.xs)
        .stateLayers(selected ? .read("row.selected", from: theme) : StateLayers(), radius: theme.length("row.radius"))
        .padding(.horizontal, theme.length("row.inset"))
    }

    private var levelWidth: CGFloat { theme.typography.points(.menuRow(.title)) * 7.5 }

    /// An agent's setting: its value, a chevron saying it opens its list. The highlighted one is outlined in the accent.
    private func cell(_ menu: ModelMenu, _ spot: ModelMenu.Spot) -> some View {
        let value = menu.value(spot)
        let focused = dialog.isFocused(.cell(spot))
        return Button {
            dialog.activate(.cell(spot))
        } label: {
            HStack(spacing: theme.space.xs) {
                Text(value.text)
                    .italic(value.inherited)
                    .foregroundStyle(value.inherited ? theme.secondary : theme.text)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Image(systemName: "chevron.right")
                    .font(.system(size: theme.typography.points(.menuRow(.detail)), weight: .semibold))
                    .foregroundStyle(theme.dim)
            }
            .font(theme.typography.content(.menuRow(.title)))
            .padding(.horizontal, theme.space.s)
            .padding(.vertical, theme.space.xs)
            .pitonShape(
                .s, fill: focused ? theme.accent.fg.opacity(0.08) : theme.text.opacity(0.05),
                border: focused ? theme.accent.fg.opacity(0.6) : .clear
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .frame(maxWidth: spot.setting == .thinking ? levelWidth : .infinity)
        .accessibilityLabel("\(spot.agent.title) \(spot.setting.title): \(value.text)")
    }

    /// A whole choice's row: a chat's default, or a profile.
    private func optionRow(_ profile: ModelMenu.Option, _ focus: ModelDialog.Focus) -> some View {
        Button {
            dialog.activate(focus)
        } label: {
            PitonRow(
                profile.title, subtitle: profile.unavailable ?? profile.subtitle,
                selected: dialog.isFocused(focus)
            ) {
                if profile.chosen { MenuCheck() }
            }
            .text(.menu)
            .opacity(profile.unavailable == nil ? 1 : theme.control.disabled)
        }
        .buttonStyle(.plain)
    }

    /// The highlighted choice: each agent and what it sets for it.
    private func breakdown(_ lines: [(agent: ModelMenu.Agent, text: String)]) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            PitonDivider()
            Grid(alignment: .leading, horizontalSpacing: theme.space.m, verticalSpacing: 2) {
                ForEach(lines, id: \.agent) { line in
                    GridRow {
                        SectionLabel(line.agent.title)
                        Text(line.text)
                            .font(theme.typography.content(.menuRow(.detail)))
                            .foregroundStyle(theme.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
            }
            .padding(.horizontal, theme.space.m)
            .padding(.vertical, theme.space.s)
        }
    }

    // MARK: A setting's list

    /// A setting's options as a menu list: ↩ or a click picks and returns to the overview, ⌘↩ picks and closes.
    private func list(_ menu: ModelMenu, _ spot: ModelMenu.Spot) -> some View {
        @Bindable var dialog = dialog
        let options = menu.options(spot)
        let entries = options.map { option in
            MenuEntry(
                id: option.id, title: option.title, subtitle: option.subtitle, chosen: option.chosen,
                run: { dialog.pick(option, closing: false) })
        }
        let search: PitonMenuList.MenuSearch =
            switch spot.setting {
            case .model: .always
            case .thinking: .never
            }
        return PitonMenuList(
            entries: entries, title: "\(spot.agent.title) \(spot.setting.title)", back: { dialog.back() },
            search: search, query: $dialog.query, height: .select, width: .fixed(width),
            commit: { entry in
                guard let option = options.first(where: { $0.id == entry.id }) else { return }
                dialog.pick(option, closing: true)
            },
            // The list's own Esc: the dialog's, back to the overview.
            close: { dialog.back() }
        )
        // A new list: its highlight starts on its chosen option.
        .id(spot)
    }
}
