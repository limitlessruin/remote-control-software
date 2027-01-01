import CoreGraphics
import Foundation
import RcsFFI

/// Bidirectional keyboard mapping between Apple keycodes and USB HID Usage Page 0x07.
/// Matches `crates/rcs-protocol/src/lib.rs` (`win_vk_to_hid` / `hid_to_win_vk`) 100%.
public enum HidKeyMapper {
    // USB HID Usage Page 0x07 modifier codes
    public static let hidLeftControl: UInt16 = 0xE0
    public static let hidLeftShift: UInt16 = 0xE1
    public static let hidLeftAlt: UInt16 = 0xE2
    public static let hidLeftGUI: UInt16 = 0xE3
    public static let hidRightControl: UInt16 = 0xE4
    public static let hidRightShift: UInt16 = 0xE5
    public static let hidRightAlt: UInt16 = 0xE6
    public static let hidRightGUI: UInt16 = 0xE7

    #if os(macOS)
    /// What a Mac keyboard adds to the event of a function or arrow key.
    public static func functionFlags(hid: UInt16) -> CGEventFlags {
        switch hid {
        case 0x3A...0x45: .maskSecondaryFn
        case 0x4F...0x52: [.maskSecondaryFn, .maskNumericPad]
        default: []
        }
    }
    #endif

    /// macOS virtual keycode (Carbon kVK_*) -> USB HID Usage Page 0x07.
    private static let macToHidTable: [UInt16: UInt16] = [
        // Letters A-Z
        0x00: 0x04, // A
        0x0B: 0x05, // B
        0x08: 0x06, // C
        0x02: 0x07, // D
        0x0E: 0x08, // E
        0x03: 0x09, // F
        0x05: 0x0A, // G
        0x04: 0x0B, // H
        0x22: 0x0C, // I
        0x26: 0x0D, // J
        0x28: 0x0E, // K
        0x25: 0x0F, // L
        0x2E: 0x10, // M
        0x2D: 0x11, // N
        0x1F: 0x12, // O
        0x23: 0x13, // P
        0x0C: 0x14, // Q
        0x0F: 0x15, // R
        0x01: 0x16, // S
        0x11: 0x17, // T
        0x20: 0x18, // U
        0x09: 0x19, // V
        0x0D: 0x1A, // W
        0x07: 0x1B, // X
        0x10: 0x1C, // Y
        0x06: 0x1D, // Z

        // Top-row digits 1-9, 0
        0x12: 0x1E, // 1
        0x13: 0x1F, // 2
        0x14: 0x20, // 3
        0x15: 0x21, // 4
        0x17: 0x22, // 5
        0x16: 0x23, // 6
        0x1A: 0x24, // 7
        0x1C: 0x25, // 8
        0x19: 0x26, // 9
        0x1D: 0x27, // 0

        // Control & punctuation
        0x24: 0x28, // Return / Enter
        0x35: 0x29, // Escape
        0x33: 0x2A, // Delete (Backspace)
        0x30: 0x2B, // Tab
        0x31: 0x2C, // Space
        0x1B: 0x2D, // -_
        0x18: 0x2E, // =+
        0x21: 0x2F, // [{
        0x1E: 0x30, // ]}
        0x2A: 0x31, // \|
        0x29: 0x33, // ;:
        0x27: 0x34, // '"
        0x32: 0x35, // `~
        0x2B: 0x36, // ,<
        0x2F: 0x37, // .>
        0x2C: 0x38, // /?
        0x39: 0x39, // CapsLock

        // Function keys F1-F12
        0x7A: 0x3A, // F1
        0x78: 0x3B, // F2
        0x63: 0x3C, // F3
        0x76: 0x3D, // F4
        0x60: 0x3E, // F5
        0x61: 0x3F, // F6
        0x62: 0x40, // F7
        0x64: 0x41, // F8
        0x65: 0x42, // F9
        0x6D: 0x43, // F10
        0x67: 0x44, // F11
        0x6F: 0x45, // F12

        // Navigation cluster
        0x72: 0x49, // Help / Insert
        0x73: 0x4A, // Home
        0x74: 0x4B, // PageUp
        0x75: 0x4C, // Forward Delete
        0x77: 0x4D, // End
        0x79: 0x4E, // PageDown
        0x7C: 0x4F, // RightArrow
        0x7B: 0x50, // LeftArrow
        0x7D: 0x51, // DownArrow
        0x7E: 0x52, // UpArrow

        // Numpad
        0x47: 0x53, // Clear / NumLock
        0x4B: 0x54, // Keypad /
        0x43: 0x55, // Keypad *
        0x4E: 0x56, // Keypad -
        0x45: 0x57, // Keypad +
        0x4C: 0x58, // Keypad Enter
        0x53: 0x59, // Keypad 1
        0x54: 0x5A, // Keypad 2
        0x55: 0x5B, // Keypad 3
        0x56: 0x5C, // Keypad 4
        0x57: 0x5D, // Keypad 5
        0x58: 0x5E, // Keypad 6
        0x59: 0x5F, // Keypad 7
        0x5B: 0x60, // Keypad 8
        0x5C: 0x61, // Keypad 9
        0x52: 0x62, // Keypad 0
        0x41: 0x63, // Keypad .

        // Modifiers
        0x3B: 0xE0, // Left Control
        0x38: 0xE1, // Left Shift
        0x3A: 0xE2, // Left Option / Alt
        0x37: 0xE3, // Left Command / GUI
        0x3E: 0xE4, // Right Control
        0x3C: 0xE5, // Right Shift
        0x3D: 0xE6, // Right Option / Alt
        0x36: 0xE7, // Right Command / GUI
    ]

    private static let hidToMacTable: [UInt16: UInt16] = {
        var reverse: [UInt16: UInt16] = [:]
        reverse.reserveCapacity(macToHidTable.count)
        for (macCode, hid) in macToHidTable {
            reverse[hid] = macCode
        }
        return reverse
    }()

    /// Swaps Command (GUI) and Control HID usages when controlling a Windows host from Apple hardware.
    public static func applyModifierSwap(hid: UInt16, swapCommandAndControl: Bool) -> UInt16 {
        guard swapCommandAndControl else { return hid }
        switch hid {
        case hidLeftGUI: return hidLeftControl
        case hidLeftControl: return hidLeftGUI
        case hidRightGUI: return hidRightControl
        case hidRightControl: return hidRightGUI
        default: return hid
        }
    }

    public static func macKeyCodeToHid(_ keyCode: UInt16, swapCommandAndControl: Bool = false) -> UInt16? {
        guard let hid = macToHidTable[keyCode] else { return nil }
        return applyModifierSwap(hid: hid, swapCommandAndControl: swapCommandAndControl)
    }

    public static func hidToMacKeyCode(_ hid: UInt16, swapCommandAndControl: Bool = false) -> UInt16? {
        let mapped = applyModifierSwap(hid: hid, swapCommandAndControl: swapCommandAndControl)
        return hidToMacTable[mapped]
    }
}

/// The keys and mouse buttons the remote host currently sees as pressed.
public struct HeldInputs {
    private var held: [FfiInputEvent] = []

    public init() {}

    /// Returns whether to send the event. A release is left out if nothing was pressed, for example
    /// because it was already sent when the window lost focus.
    public mutating func update(_ event: FfiInputEvent) -> Bool {
        guard let press = Self.press(of: event) else { return true }
        if press == event {
            if !held.contains(press) { held.append(press) }
            return true
        }
        guard let index = held.firstIndex(of: press) else { return false }
        held.remove(at: index)
        return true
    }

    /// Forgets the matching inputs and returns their releases, the last pressed first.
    public mutating func release(where matches: (FfiInputEvent) -> Bool = { _ in true }) -> [FfiInputEvent] {
        let due = held.filter(matches)
        held.removeAll(where: matches)
        return due.reversed().compactMap { press in
            switch press {
            case let .key(hidUsage, _): return .key(hidUsage: hidUsage, pressed: false)
            case let .mouseButton(button, _): return .mouseButton(button: button, pressed: false)
            default: return nil
            }
        }
    }

    public static func isOrdinaryKey(_ event: FfiInputEvent) -> Bool {
        guard case let .key(hidUsage, _) = event else { return false }
        return !(HidKeyMapper.hidLeftControl...HidKeyMapper.hidRightGUI).contains(hidUsage)
    }

    private static func press(of event: FfiInputEvent) -> FfiInputEvent? {
        switch event {
        case let .key(hidUsage, _): return .key(hidUsage: hidUsage, pressed: true)
        case let .mouseButton(button, _): return .mouseButton(button: button, pressed: true)
        default: return nil
        }
    }
}

extension HidKeyMapper {
    /// Whether a modifier key is down, from `NSEvent.modifierFlags.rawValue` of a change of that
    /// key. `nil` if the key is no modifier that can be held.
    public static func isModifierDown(macKeyCode: UInt16, flags: UInt) -> Bool? {
        // The general flag stays set while the same modifier on the other side is held. The bits
        // below 0x10000 tell the sides apart (NX_DEVICE… in IOLLEvent.h).
        let (general, own, other): (UInt, UInt, UInt)
        switch macKeyCode {
        case 0x3B: (general, own, other) = (1 << 18, 0x0001, 0x2000)
        case 0x3E: (general, own, other) = (1 << 18, 0x2000, 0x0001)
        case 0x38: (general, own, other) = (1 << 17, 0x0002, 0x0004)
        case 0x3C: (general, own, other) = (1 << 17, 0x0004, 0x0002)
        case 0x3A: (general, own, other) = (1 << 19, 0x0020, 0x0040)
        case 0x3D: (general, own, other) = (1 << 19, 0x0040, 0x0020)
        case 0x37: (general, own, other) = (1 << 20, 0x0008, 0x0010)
        case 0x36: (general, own, other) = (1 << 20, 0x0010, 0x0008)
        default: return nil
        }
        // Events made by other apps may lack the bits of the sides.
        return flags & general != 0 && (flags & own != 0 || flags & other == 0)
    }
}
