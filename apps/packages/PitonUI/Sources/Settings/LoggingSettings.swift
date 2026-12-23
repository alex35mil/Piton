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
        PitonPage(settingsTitle(.logging, store), lead: SettingsSection.logging.lead) {
            SettingsFileError(store: store)
            #if os(iOS)
                PitonSection("This Device") {
                    LoggingLevelRow(capture: .device)
                    LogFilesRow(capture: .device)
                }
            #endif
            // On the Mac the host's live level is here whatever the host reported; elsewhere the panel waits for its
            // settings.
            if Self.hasHostControls || places.subsection(Self.host) != nil {
                PitonSection(
                    Self.host, caption: settingsCaption(.logging, Self.host, store)
                ) {
                    #if os(macOS)
                        LoggingLevelRow(capture: .host(store))
                        LogFilesRow(capture: .host(store))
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

/// Whose logging the live rows switch.
enum LoggingCapture {
    /// This device's own (the phone's), which works while disconnected.
    case device
    /// The Mac's host level (Mac app, daemon, phone-log collector), through the daemon, until it expires or the daemon
    /// restarts; the level it returns to is the Default Level setting (`[logging] default_level`).
    case host(Store)

    /// The live rows have no scope; the Host panel's settings below them do.
    var rowScope: SettingRowScope<BlankScopeIcon>? {
        switch self {
        case .device: nil
        case .host: .blank
        }
    }
}

/// Where a live row's last change stands.
private enum LoggingChange: Equatable {
    case ready
    case saving
    case failed(String)

    var notes: [SettingNote] {
        switch self {
        case .failed(let message): [.warning(message)]
        case .ready, .saving: []
        }
    }

    /// What a change to this app's own log storage came to.
    @MainActor static func storing(_ body: () async throws(AppLogging.LoggingError) -> Void) async -> LoggingChange {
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

/// The level in effect, switched at once: Info, or Debug for an hour or until disabled. Its status says when a timed
/// Debug ends.
struct LoggingLevelRow: View {
    private enum Level: Hashable {
        case info, hour, manual
    }

    let capture: LoggingCapture
    @State private var devicePolicy: LoggingPolicy = .info
    @State private var change = LoggingChange.ready

    var body: some View {
        PitonSettingRow<EmptyView, BlankScopeIcon>(
            "Level", description: description, status: status, notes: change.notes, trailing: .select(select),
            scope: capture.rowScope
        )
        .task {
            switch capture {
            case .host: return
            case .device: break
            }
            // A timed Debug ends by itself.
            while !Task.isCancelled {
                devicePolicy = AppLogging.shared.policy
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }

    /// The policy shown: the daemon's (nil while not connected) or this device's.
    private var policy: LoggingPolicy? {
        switch capture {
        case .device: devicePolicy
        case .host(let store): store.daemon?.logging.policy
        }
    }

    private var description: String {
        switch capture {
        case .device:
            "What this device records, connected or not; to collect it on the Mac, set the Mac to Debug too"
        case .host:
            "What this Mac's app, daemon, and phone-log collector record, until the daemon restarts"
        }
    }

    private var status: String? {
        switch capture {
        case .device: Self.status(devicePolicy, returnsTo: .info)
        case .host(let store):
            store.daemon.map { Self.status($0.logging.policy, returnsTo: $0.logging.default) }
                ?? "Not connected to Piton"
        }
    }

    /// When a timed Debug ends, and the level after it; nil for a level that stays.
    static func status(_ policy: LoggingPolicy, returnsTo level: HostLogging.Mode) -> String? {
        switch policy {
        case .info, .debug(.manual): return nil
        case .debug(.until(let deadline)):
            let time = Date(timeIntervalSince1970: Double(deadline) / 1000).formatted(date: .omitted, time: .shortened)
            return "Back to \(level.rawValue.capitalized) at \(time)"
        }
    }

    private var select: SettingSelect {
        SettingSelect(
            selection: selection,
            options: [
                SelectOption(value: .info, title: "Info", description: "Essential events and failures"),
                SelectOption(
                    value: .hour, title: "Debug for 1 Hour", description: "Adds detailed traces, then goes back"),
                SelectOption(
                    value: .manual, title: "Debug Until Disabled",
                    description: "Adds detailed traces until you switch back"),
            ],
            label: policy == nil ? "Unknown" : nil, isEnabled: policy != nil && change != .saving,
            saving: change == .saving)
    }

    private var selection: Binding<Level?> {
        Binding(
            get: {
                switch policy {
                case .info: .info
                case .debug(.until): .hour
                case .debug(.manual): .manual
                case nil: nil
                }
            },
            set: { level in
                switch level {
                case .info: send(.info)
                case .hour: send(.forOneHour())
                case .manual: send(.debug(expiration: .manual))
                case nil: break
                }
            })
    }

    private func send(_ policy: LoggingPolicy) {
        change = .saving
        Task {
            switch capture {
            case .host(let store):
                do {
                    try await store.setHostLogging(policy)
                    change = .ready
                } catch {
                    change = .failed(String(describing: error))
                }
            case .device:
                change = await .storing { () async throws(AppLogging.LoggingError) in
                    try await AppLogging.shared.setPolicy(policy)
                }
                devicePolicy = AppLogging.shared.policy
            }
        }
    }
}

/// This app's own log files, and clearing them: the level stays, and so do the daemon's files and copies collected on
/// the Mac.
struct LogFilesRow: View {
    let capture: LoggingCapture
    @State private var change = LoggingChange.ready

    var body: some View {
        PitonSettingRow(
            "Log Files", description: description, notes: change.notes,
            trailing: .control(
                Button("Clear", action: clear)
                    .buttonStyle(PitonButton(.outline, role: .danger, size: .s))
                    .disabled(change == .saving)),
            scope: capture.rowScope)
    }

    private var description: String {
        switch capture {
        case .device: "10 MB at most, without message contents or credentials; copies already on the Mac stay"
        case .host: "The app's own files, 10 MB at most, without message contents or credentials; the daemon's stay"
        }
    }

    private func clear() {
        change = .saving
        Task {
            change = await .storing { () async throws(AppLogging.LoggingError) in try await AppLogging.shared.clear() }
        }
    }
}
