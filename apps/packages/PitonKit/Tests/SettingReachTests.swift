import Foundation
import Testing

@testable import PitonKit

private func setting(_ scope: SettingScope, _ location: SettingLocation, value: JSON = .string("x")) -> Setting {
    Setting(
        key: "k", scope: scope, value: value, location: location, valueType: .text, applies: .live, editable: true,
        place: SettingPlace(section: .general, subsection: "S", advanced: false), title: "K", description: nil,
        warning: nil)
}

/// A host or project setting moves between its shared and local file, keeping its value.
@Test func aFileSettingMovesBetweenItsFiles() {
    let reach = SettingReach(setting(.host, .file(placement: .local), value: .bool(true)), on: .mac)
    #expect(reach.current == .file(.local))
    #expect(reach.options.map(\.source) == [.file(.shared), .file(.local)])
    #expect(reach.options.map(\.target) == [.file(local: false), .file(local: true)])
    #expect(reach.options.allSatisfy { $0.value == .bool(true) })
    #expect(reach.elsewhere.isEmpty)
}

/// A setting no file sets has nothing to move: choosing a file would write the default into it.
@Test func anUnsetSettingOffersNoMove() {
    let file = SettingReach(setting(.project, .file(placement: nil)), on: .mac)
    #expect(file.current == .unset && file.options.isEmpty)
    let client = SettingReach(setting(.client, .devices(sections: [:], section: nil)), on: .iphone)
    #expect(client.current == .unset && client.options.isEmpty && client.elsewhere.isEmpty)
}

/// A client setting offers the sections that apply to this device, broadest first.
@Test func aClientSettingOffersThisDevicesSections() {
    let location = SettingLocation.devices(sections: [.default: .string("a")], section: .default)
    #expect(
        SettingReach(setting(.client, location), on: .mac).options.map(\.target) == [
            .section(.default), .section(.mac),
        ])
    #expect(
        SettingReach(setting(.client, location), on: .iphone).options.map(\.target) == [
            .section(.default), .section(.mobile), .section(.iphone),
        ])
    #expect(
        SettingReach(setting(.client, location), on: .ipad).options.map(\.source) == [
            .section(.default), .section(.mobile), .section(.ipad),
        ])
}

/// Values other sections set are listed, broadest first, each removable; the one in effect here isn't among them.
@Test func otherSectionsValuesAreListedAndRemovable() {
    let location = SettingLocation.devices(
        sections: [.default: .string("Iosevka"), .mac: .string("Berkeley Mono"), .iphone: .string("Fira Code")],
        section: .mac)
    let reach = SettingReach(setting(.client, location, value: .string("Berkeley Mono")), on: .mac)
    #expect(reach.current == .section(.mac))
    #expect(reach.elsewhere.map(\.section) == [.default, .iphone])
    #expect(reach.elsewhere.map(\.value) == [.string("Iosevka"), .string("Fira Code")])
    #expect(reach.elsewhere.map(\.removal) == [.section(.default), .section(.iphone)])
    // Every device also covers this Mac (shadowed here by the Mac's own); the iPhone's is another device's.
    #expect(reach.elsewhere.map(\.relation) == [.broader, .otherDevices])
}

/// On an iPhone, every device and iPhone and iPad are broader sections that also cover it; the Mac's is another's.
@Test func broaderSectionsAreToldFromOtherDevices() {
    let location = SettingLocation.devices(
        sections: [.default: .string("a"), .mobile: .string("b"), .mac: .string("c"), .iphone: .string("d")],
        section: .iphone)
    let reach = SettingReach(setting(.client, location, value: .string("d")), on: .iphone)
    #expect(reach.elsewhere.map(\.section) == [.default, .mac, .mobile])
    #expect(reach.elsewhere.map(\.relation) == [.broader, .otherDevices, .broader])
}
