import PitonKit
import SwiftUI

/// A prompt box's settings in a sheet, where its row has no room for them (`PromptSettingsButton`): each agent's model and
/// thinking level and the profiles, where a new session runs, and the gates, a switch each. A setting's row shows its value and
/// pushes a page with its options (`ChoicePage`); choosing one goes back. A change applies at once.
///
/// Every page has the system's bar, this first one too, and the sheet keeps its height from page to page: a bar that comes with a
/// push, or a sheet that grows with one, jumps as the pages slide. The user can drag it to its full height.
struct PromptSettingsSheet: View {
    let settings: PromptSettings
    /// The model's list, which whoever opens the sheet has read by then: rows that come late would move the others.
    let models: ModelsRead
    let done: () -> Void
    @Environment(\.theme) private var theme

    private static let title = "Prompt Settings"

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                #if os(macOS)
                    // Only drawn there (`apps:render`): the Mac's sheets have no bar.
                    PitonPanelHeader {
                        Text(Self.title).font(theme.typography.content(.headline).weight(.semibold))
                        Spacer()
                        doneButton
                    }
                #endif
                ScrollView {
                    VStack(alignment: .leading, spacing: theme.space.l) {
                        ModelPages(setting: settings.model, read: models)
                        if let place = settings.place { self.place(place) }
                        if let gates = settings.gates { self.gates(gates) }
                    }
                    .padding(.horizontal, theme.space.xl)
                    .padding(.vertical, theme.space.m)
                }
                .scrollBounceBehavior(.basedOnSize)
            }
            .background(theme.surface(.base).ignoresSafeArea())
            #if os(iOS)
                .barTitle(Self.title, phone: .inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) { doneButton }
                    .sharedBackgroundVisibility(.hidden)
                }
            #endif
        }
        .environment(\.surfaceLevel, .base)
        // A pushed page's title is in the bar, beside its way back.
        .environment(\.pageTitlePlace, .navigationBar)
        .presentationDetents([height, .large])
    }

    private var doneButton: some View {
        Button("Done", action: done)
            .buttonStyle(PitonButton(.ghost, role: .accent))
            // The bar offers it a symbol's width.
            .fixedSize()
    }

    /// About as tall as what it has, by its sections: measured, it would change as it opens.
    private var height: PresentationDetent {
        switch (settings.place, settings.gates) {
        case (.some, _): .fraction(0.7)
        case (nil, .some): .fraction(0.6)
        case (nil, nil): .medium
        }
    }

    private func place(_ place: SessionPlaceSetting) -> some View {
        let runtime = place.runtime.wrappedValue
        return PitonSection {
            choiceRow(
                "Checkout", symbol: .system(SessionPlaceSetting.checkoutSymbol), selection: place.checkout,
                options: place.checkouts)
            choiceRow("Runtime", symbol: .system(runtime.symbol), selection: place.runtime, options: place.runtimes)
                .symbolRole(runtime.role ?? .quiet)
        }
    }

    private func choiceRow<Value: Hashable>(
        _ title: String, symbol: PitonSymbol, selection: Binding<Value>, options: [(Value, String)]
    ) -> PitonSettingRow<EmptyView, EmptyView> {
        PitonSettingRow(
            title, symbol: symbol,
            trailing: .page(options.first { $0.0 == selection.wrappedValue }?.1) {
                AnyView(
                    ChoicePage(
                        title: title,
                        sections: [
                            .init(
                                choices: options.map { value, name in
                                    .init(id: name, title: name, chosen: value == selection.wrappedValue) {
                                        selection.wrappedValue = value
                                    }
                                })
                        ]))
            })
    }

    private func gates(_ setting: GatesSetting) -> some View {
        PitonSection("Approval Needed For") {
            ForEach(Gates.Gate.allCases, id: \.self) { gate in
                PitonSettingRow(
                    GatesControl.name(gate), description: gate.covers, symbol: .system(gate.symbol),
                    trailing: .control(
                        GateSwitch(gate: gate, asks: setting.gates[gate]) {
                            var gates = setting.gates
                            gates[gate].toggle()
                            setting.change(gates)
                        }))
            }
        }
    }
}

/// The models of a prompt's settings as rows that push their pages: what the model dialog has (`ModelMenu`), for touch. Main's
/// model and level are rows of their own; another agent's are behind one, as is the choice of a profile or a chat's default.
private struct ModelPages: View {
    let setting: ModelSetting
    let read: ModelsRead

    var body: some View {
        PitonSection {
            row("Model", symbol: .robot, value: read.shown?.model, .init(agent: .main, setting: .model))
            row(
                "Thinking", symbol: .system("brain"), value: read.shown?.level.map(ModelMenu.title),
                .init(agent: .main, setting: .thinking))
            // While another list loads (the runtime changed), its rows stay where they are.
            if let menu = read.lastMenu {
                ForEach(menu.agents.filter { $0 != .main }, id: \.self) { agent in
                    others(agent, menu)
                }
                if menu.followedDefault != nil || !menu.profiles.isEmpty { profiles(menu) }
            }
        }
    }

    /// A setting's row, which pushes its options.
    private func row(
        _ title: String, symbol: PitonSymbol?, value: String?, _ spot: ModelMenu.Spot
    ) -> some View {
        PitonSettingRow(title, symbol: symbol, trailing: .page(value) { AnyView(page(title, spot)) })
    }

    /// A page of what the list has: its progress or its failure until it's there.
    @ViewBuilder private func listed(_ title: String, @ViewBuilder options: (ModelMenu) -> some View) -> some View {
        switch read.load {
        case .idle, .loading:
            PitonPage(title) {
                PitonSpinner(.standalone, tone: .muted, label: "Loading").frame(maxWidth: .infinity)
            }
        case .failed(let message):
            PitonPage(title) {
                PitonBanner(message, role: .danger, style: .row)
                Button("Try Again") { _ = read.ask(true) }.buttonStyle(PitonButton(.outline))
            }
        case .loaded: if let menu = read.menu { options(menu) }
        }
    }

    private func page(_ title: String, _ spot: ModelMenu.Spot) -> some View {
        let searched =
            switch spot.setting {
            case .model: true
            case .thinking: false
            }
        return listed(title) { menu in
            ChoicePage(
                title: title, searched: searched,
                sections: [
                    .init(
                        choices: menu.options(spot).map { option in
                            choice(option) { setting.choose(.models(option.choice)) }
                        })
                ])
        }
    }

    /// An agent beside Main: its one setting's options, or a page with a row for each.
    private func others(_ agent: ModelMenu.Agent, _ menu: ModelMenu) -> some View {
        let settings = menu.settings(agent)
        let model = ModelMenu.Spot(agent: agent, setting: .model)
        let symbol = PitonSymbol.system(agent.symbol)
        return Group {
            if settings.count == 1 {
                row(agent.title, symbol: symbol, value: menu.value(model).text, model)
            } else {
                PitonSettingRow(
                    agent.title, symbol: symbol,
                    trailing: .page(menu.value(model).text) {
                        AnyView(
                            PitonPage(agent.title) {
                                PitonSection {
                                    ForEach(settings, id: \.self) { setting in
                                        let spot = ModelMenu.Spot(agent: agent, setting: setting)
                                        row(setting.title, symbol: nil, value: menu.value(spot).text, spot)
                                    }
                                }
                            })
                    })
            }
        }
    }

    private func profiles(_ menu: ModelMenu) -> some View {
        let followed = menu.followedDefault
        let chosen = followed?.chosen == true ? followed : menu.profiles.first(where: \.chosen)
        return PitonSettingRow(
            "Profile", symbol: .system("square.stack"),
            trailing: .page(chosen?.title ?? "None") {
                AnyView(listed("Profile", options: profilesPage))
            })
    }

    private func profilesPage(_ menu: ModelMenu) -> some View {
        ChoicePage(
            title: "Profile",
            sections: [
                .init(choices: menu.followedDefault.map { [choice($0) { setting.chat?.follow() }] } ?? []),
                .init(
                    choices: menu.profiles.map { profile in
                        choice(profile) { setting.choose(.profile(name: profile.title, choice: profile.choice)) }
                    }),
            ])
    }

    private func choice(_ option: ModelMenu.Option, choose: @escaping () -> Void) -> ChoicePage.Choice {
        .init(
            id: option.id, title: option.title, detail: option.unavailable ?? option.subtitle, chosen: option.chosen,
            enabled: option.unavailable == nil, choose: choose)
    }
}

extension ModelMenu.Agent {
    fileprivate var symbol: String {
        switch self {
        case .main: "sparkles"
        case .reviewer: "eye"
        case .titles: "textformat"
        }
    }
}

/// One of a setting's values, on a page of its own: the options as rows, the chosen one checked. Choosing one goes back, as the
/// system's own lists do.
struct ChoicePage: View {
    struct Choice: Identifiable {
        let id: String
        let title: String
        var detail: String?
        let chosen: Bool
        var enabled = true
        let choose: () -> Void
    }

    /// Options on a panel of their own.
    struct Choices {
        let choices: [Choice]
    }

    let title: String
    /// Whether it has a search field: a list that can be long.
    var searched = false
    let sections: [Choices]
    @State private var query = ""
    @FocusState private var searching: Bool
    @Environment(\.dismiss) private var dismiss
    @Environment(\.theme) private var theme

    var body: some View {
        Group {
            if searched {
                PitonPage(title) {
                    PitonSearchField(placeholder: "Search", text: $query, focus: $searching, equals: true)
                        .padding(.horizontal, theme.space.m)
                        .padding(.vertical, theme.space.s)
                        .pitonShape(.m, fill: theme.raised)
                        .contentShape(Rectangle())
                        .onTapGesture { searching = true }
                } content: {
                    panels
                }
            } else {
                PitonPage(title) { panels }
            }
        }
    }

    @ViewBuilder private var panels: some View {
        let shown = sections.map { found($0.choices) }.filter { !$0.isEmpty }
        ForEach(shown.indices, id: \.self) { index in
            PitonSection {
                ForEach(shown[index]) { choice in
                    PitonSettingRow(
                        choice.title, description: choice.detail,
                        trailing: SettingTrailing<EmptyView>.choice(chosen: choice.chosen) {
                            // The checked one too: it may be only what a default comes to, and choosing it fixes it.
                            choice.choose()
                            dismiss()
                        }
                    )
                    .disabled(!choice.enabled)
                    .opacity(choice.enabled ? 1 : theme.control.disabled)
                }
            }
        }
        if shown.isEmpty {
            Text("No matches")
                .font(theme.typography.content(.settings(.text)))
                .foregroundStyle(theme.dim)
                .frame(maxWidth: .infinity)
        }
    }

    private func found(_ choices: [Choice]) -> [Choice] {
        query.isEmpty
            ? choices
            : FuzzyMatch.rank(choices, query: query, title: \.title, keywords: { [$0.detail].compactMap { $0 } })
    }
}
