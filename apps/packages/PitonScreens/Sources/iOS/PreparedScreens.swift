#if os(iOS)
    import SwiftUI

    @testable import PitonKit
    @testable import PitonUI

    /// What the app Piton Screens shows (`mise run apps:screens`, docs/development.md): the screen its first argument names,
    /// or the screens there are, to press one. A screen's steps are written for the Mac's driver, so they're printed for
    /// whoever drives this one.
    public struct PreparedScreens: View {
        private enum Shown {
            case list
            case opening(Screen)
            case screen(OpenedScreen)
            case failed(String)
        }

        @State private var shown: Shown
        @Environment(\.theme) private var theme

        /// The ones that have a phone's layout.
        private static var screens: [Screen] { Screen.all.filter { $0.sizes[.phone] != nil } }

        public init(arguments: [String] = Array(CommandLine.arguments.dropFirst())) {
            // Whoever reads the output has each line as it's printed.
            setvbuf(stdout, nil, _IOLBF, 0)
            let screen: Shown =
                switch arguments.first {
                case nil: .list
                case .some(let name):
                    Self.screens.first { $0.name == name }.map(Shown.opening)
                        ?? .failed("No screen \(name) with a phone's layout. Open the app without a name for the list.")
                }
            _shown = State(initialValue: screen)
        }

        public var body: some View {
            switch shown {
            case .list: list
            case .opening(let screen):
                PitonSpinner(.standalone, tone: .accent, label: "Opening").task { await open(screen) }
            case .screen(let opened): opened.content.pitonTheme(opened.store.theme)
            case .failed(let why): Text(why).font(theme.typography.content(.body)).padding(theme.space.l)
            }
        }

        private var list: some View {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: theme.space.s) {
                    ForEach(Self.screens, id: \.name) { screen in
                        Button {
                            shown = .opening(screen)
                        } label: {
                            PitonRow(screen.name, description: screen.about, symbol: nil) { EmptyView() }
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(theme.space.m)
            }
            .background(theme.base)
            .pitonTheme(ThemeCache().theme())
        }

        private func open(_ screen: Screen) async {
            print("\(screen.name): \(screen.about)")
            for step in screen.steps { print("step: \(step)") }
            do {
                shown = .screen(try await OpenedScreen(screen, .phone))
            } catch {
                print("\(screen.name): \(error)")
                shown = .failed("\(error)")
            }
        }
    }
#endif
