import Foundation

/// Where a setting's value applies on this device, where it can move, and what other devices set: the model of a
/// settings row's scope menu.
///
/// A host or project setting lives in its scope's shared file (dotfiles) or its `.local` file (this host only). A client
/// setting is set per device section: every device, or the Mac, iPhone and iPad, or one of them. Moving only ever takes
/// a value that is set: a setting at its default has nothing to move, and writing the default into a file would stop a
/// later default from reaching it.
public struct SettingReach: Equatable, Sendable {
    /// Where the value in effect here comes from.
    public enum Source: Equatable, Sendable {
        /// No file sets it: the default applies.
        case unset
        /// A host or project setting, from one file of its pair.
        case file(SettingPlacement)
        /// A client setting, from one device section.
        case section(DeviceSection)
    }

    /// One place the value can apply: chosen, it's sent as `settings.set` with `value` and `target`.
    public struct Option: Equatable, Sendable, Identifiable {
        public let source: Source
        public let value: JSON
        public let target: SettingTarget

        public var id: String {
            switch source {
            case .unset: "unset"
            case .file(let placement): "file.\(placement.rawValue)"
            case .section(let section): "section.\(section.rawValue)"
            }
        }
    }

    /// A value another device section sets, which isn't the one in effect here, and how to remove it.
    public struct Elsewhere: Equatable, Sendable, Identifiable {
        /// How the section stands to this device.
        public enum Relation: Equatable, Sendable {
            /// A broader section that also covers this device (every device, or iPhone and iPad), shadowed here by a
            /// narrower one: removing it changes the other devices it covers, not this one.
            case broader
            /// A section for other devices only.
            case otherDevices
        }

        public let section: DeviceSection
        public let value: JSON
        public let relation: Relation

        public var id: DeviceSection { section }
        /// Removes this section's value (`null` removes only that section).
        public var removal: SettingTarget { .section(section) }
    }

    public let current: Source
    /// Where it can move, including where it is (`current`); empty when there's nothing to move.
    public let options: [Option]
    /// Other device sections' values, broadest first; empty for a host or project setting.
    public let elsewhere: [Elsewhere]

    public init(_ setting: Setting, on device: ClientDevice) {
        switch setting.location {
        // Each entry has its own file (`SettingEntries`): the setting as a whole has nothing to move.
        case .entries:
            elsewhere = []
            current = .unset
            options = []
        case .file(let placement):
            elsewhere = []
            switch placement {
            case nil:
                current = .unset
                options = []
            case .some(let placement):
                current = .file(placement)
                options = [SettingPlacement.shared, .local].map { placement in
                    let local =
                        switch placement {
                        case .shared: false
                        case .local: true
                        }
                    return Option(source: .file(placement), value: setting.value, target: .file(local: local))
                }
            }
        case .devices(let sections, let section):
            elsewhere = DeviceSection.allCases.compactMap { other in
                guard other != section, let value = sections[other] else { return nil }
                let relation: Elsewhere.Relation = device.sections.contains(other) ? .broader : .otherDevices
                return Elsewhere(section: other, value: value, relation: relation)
            }
            switch section {
            case nil:
                current = .unset
                options = []
            case .some(let section):
                current = .section(section)
                options = device.sections.map {
                    Option(source: .section($0), value: setting.value, target: .section($0))
                }
            }
        }
    }
}
