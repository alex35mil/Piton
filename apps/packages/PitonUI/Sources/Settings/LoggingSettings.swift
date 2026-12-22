import PitonKit
import SwiftUI

/// The Logging section's page: on the Mac, the host's level and files, then the host's logging settings (its default
/// level, the daemon's log, the socket); on an iPhone or iPad, this device's own logging first, then the host's
/// settings once the host has reported them.
struct LoggingPage: View {
    let store: Store

    static let host = "Host"

    /// Whether this device switches the host's live level here: the Mac does.
    private static var hasHostControls: Bool {
        #if os(macOS)
            true
        #else
            false
        #endif
    }

    var body: some View {
        let places = SettingsPlaces(store.daemon?.settings ?? [], section: .logging)
        PitonPage("Logging", lead: SettingsSection.logging.lead) {
            #if os(iOS)
                PitonSection("This Device") {
                    LoggingSettings(scope: .device)
                }
            #endif
            // On the Mac the host's live level is here whatever the host reported; elsewhere the panel waits for its
            // settings.
            if Self.hasHostControls || places.subsection(Self.host) != nil {
                PitonSection(
                    Self.host, caption: settingsCaption(.logging, Self.host, store)
                ) {
                    #if os(macOS)
                        LoggingSettings(scope: .host(store))
                    #endif
                    if let host = places.subsection(Self.host) {
                        ForEach(host.basic) { GenericSettingRow(store: store, setting: $0) }
                    }
                } advanced: {
                    if let host = places.subsection(Self.host) {
                        ForEach(host.advanced) { GenericSettingRow(store: store, setting: $0) }
                    }
                }
            }
        }
    }
}

/// The live logging controls: the level and the log files. On the phone it's local and works while disconnected. On the
/// Mac it switches the daemon's host level (Mac app, daemon, phone-log collector) until it expires or the daemon
/// restarts; the level it returns to is the Default Level row below it (`[debugging] log_level`).
public struct LoggingSettings: View {
    public enum Scope {
        /// This device's own capture (the phone).
        case device
        /// The Mac's host level, through the daemon.
        case host(Store)
    }

    private enum Selection: String, CaseIterable, Identifiable {
        case info = "Info"
        case hour = "Debug for one hour"
        case manual = "Debug until disabled"
        var id: Self { self }
    }

    private enum Action {
        case configure(LoggingPolicy)
        case clear
    }

    private enum Activity: Equatable {
        case ready
        case saving
        case failed(String)
    }

    let scope: Scope
    @State private var devicePolicy: LoggingPolicy = .info
    @State private var activity: Activity = .ready

    public init(scope: Scope) {
        self.scope = scope
    }

    /// The policy shown: the daemon's (nil while not connected) or this device's.
    private var policy: LoggingPolicy? {
        switch scope {
        case .device: devicePolicy
        case .host(let store): store.daemon?.logging.policy
        }
    }

    public var body: some View {
        PitonSettingRow<EmptyView, EmptyView>(
            "Level", description: levelDescription, notes: notes, trailing: .select(level))
        PitonSettingRow(
            "Log Files",
            description:
                "Info keeps essential events in Apple logs and bounded files; Debug adds detailed traces. Files are capped at 10 MB. No message contents or credentials are recorded. Clearing doesn't change the level or remove copies collected on the Mac.",
            trailing: .control(
                Button("Clear…") { change(.clear) }
                    .buttonStyle(PitonButton(.outline, role: .danger, size: .s)))
        )
        .task {
            switch scope {
            case .host: return
            case .device: break
            }
            while !Task.isCancelled {
                devicePolicy = AppLogging.shared.policy
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }

    private var level: SettingSelect {
        SettingSelect(
            selection: selection, options: Selection.allCases.map { SelectOption(value: $0, title: $0.rawValue) },
            isEnabled: !disabled, saving: activity == .saving)
    }

    private var notes: [SettingNote] {
        switch activity {
        case .failed(let message): [.warning(message)]
        case .ready, .saving: []
        }
    }

    private var disabled: Bool {
        switch (activity, policy) {
        case (.saving, _), (_, nil): true
        case (.ready, .some), (.failed, .some): false
        }
    }

    /// What the level applies to, plus when a timed Debug ends.
    private var levelDescription: String {
        let scopeText =
            switch scope {
            case .device:
                "Applies to this device, even while disconnected. Switch the Mac to Debug as well to collect these files automatically when the paired device is reachable."
            case .host(let store):
                switch store.daemon?.logging.default {
                case nil:
                    "Not connected to Piton."
                case .some(let mode):
                    "Applies to this Mac's app, daemon, and phone-log collector, until it expires or the daemon restarts; then it's the Default Level, \(mode.rawValue.capitalized). No sessions restart."
                }
            }
        switch policy {
        case .info, .debug(.manual), nil:
            return scopeText
        case .debug(.until(let deadline)):
            let time = Date(timeIntervalSince1970: Double(deadline) / 1000).formatted(date: .omitted, time: .shortened)
            return "Returns to the default at \(time). " + scopeText
        }
    }

    private var selection: Binding<Selection> {
        Binding(
            get: {
                switch policy {
                case .info, nil: .info
                case .debug(.until): .hour
                case .debug(.manual): .manual
                }
            },
            set: { selected in
                let next: LoggingPolicy =
                    switch selected {
                    case .info: .info
                    case .hour: .forOneHour()
                    case .manual: .debug(expiration: .manual)
                    }
                change(.configure(next))
            })
    }

    private func change(_ action: Action) {
        activity = .saving
        Task {
            activity = await perform(action)
            devicePolicy = AppLogging.shared.policy
        }
    }

    private func perform(_ action: Action) async -> Activity {
        switch (action, scope) {
        case (.configure(let policy), .host(let store)):
            do {
                try await store.setHostLogging(policy)
                return .ready
            } catch {
                return .failed(String(describing: error))
            }
        case (.configure(let policy), .device):
            return await storage { () async throws(AppLogging.LoggingError) in
                try await AppLogging.shared.setPolicy(policy)
            }
        case (.clear, .host), (.clear, .device):
            return await storage { () async throws(AppLogging.LoggingError) in try await AppLogging.shared.clear() }
        }
    }

    private func storage(_ body: () async throws(AppLogging.LoggingError) -> Void) async -> Activity {
        do throws(AppLogging.LoggingError) {
            try await body()
            return .ready
        } catch {
            switch error {
            case .storage(let code): return .failed("Couldn't update log files (error \(code)).")
            case .hostControlled: return .failed("Logging on this Mac is switched through Piton.")
            }
        }
    }
}
