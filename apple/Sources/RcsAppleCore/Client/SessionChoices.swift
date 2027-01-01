import Foundation
import RcsFFI

/// What was chosen for one computer during a session, for the next one.
struct SessionChoices: Codable, Equatable {
    var resolution: String?
    var bitrate: Chosen?
    var maxHeight: Chosen?

    /// Counts only while the setting on the device page is the one it replaced.
    struct Chosen: Codable, Equatable {
        var value: UInt32
        var insteadOf: UInt32
    }

    static func load(_ key: String, from defaults: UserDefaults = .standard) -> SessionChoices {
        defaults.data(forKey: name(key)).flatMap { try? JSONDecoder().decode(Self.self, from: $0) } ?? Self()
    }

    func save(_ key: String, to defaults: UserDefaults = .standard) {
        defaults.set(try? JSONEncoder().encode(self), forKey: Self.name(key))
    }

    private static func name(_ key: String) -> String { "rcs.choices." + key }

    static func current(_ chosen: Chosen?, setting: UInt32) -> UInt32 {
        chosen.flatMap { $0.insteadOf == setting ? $0.value : nil } ?? setting
    }

    var ffiResolution: FfiResolution {
        get {
            let parts = (resolution ?? "").split(separator: " ")
            guard parts.count == 3, let width = UInt32(parts[1]), let height = UInt32(parts[2]) else { return .original }
            let size = FfiSize(width: width, height: height)
            return parts[0] == "shape" ? .shape(size: size) : .listed(size: size)
        }
        set {
            switch newValue {
            case .original: resolution = nil
            case .shape(let size): resolution = "shape \(size.width) \(size.height)"
            case .listed(let size): resolution = "listed \(size.width) \(size.height)"
            }
        }
    }
}
